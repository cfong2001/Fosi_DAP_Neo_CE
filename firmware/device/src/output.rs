//! The audio output: PCM from the player into a DMA ring that feeds I2S1
//! and the CS43198, as `neo-playback`'s [`Sink`].
//!
//! The DAC and I2S start in the order of stock's playback overlay, as the
//! milestone tone did: the DAC open (mod33 0x03089e2e), then the track
//! start (mod33 0x03088e92: I2S reset, DAC rate, volume, I2S open, DMA,
//! 80 ms, transmit); stop is the overlay's close (0x0308a926). DMA channel
//! 5 loops over a closed chain of descriptors that tile [`RING_WORDS`]
//! words in data RAM (crates/hal/src/dma.rs).
//!
//! The ring holds I2S FIFO words: 16-bit frames as one word, left in the
//! low half; 24-bit samples as one word each, left-justified. Mono is
//! written to both channels. [`Output::service`] runs once per tick: it
//! reads where the DMA is, zeroes the words it has read so a late refill
//! plays silence rather than old audio, and counts an underrun when the
//! DMA ran dry and more PCM followed. A rate I2S cannot clock (it runs at
//! 44.1, 48, 88.2, 96, 176.4 and 192 kHz) is consumed without output and
//! shown on the screen.
//!
//! Volume is the DAC's. The player applies the EQ and ReplayGain before
//! the PCM gets here (`neo_playback::dsp`).

use core::cell::UnsafeCell;

use neo_hal::dac::{self, Balance, Filter, Settings, Volume};
use neo_hal::dma::{self, Descriptor};
use neo_hal::i2s::{self, Rate, Width};
use neo_hal::{Bus, i2c};
use neo_link::Format;
use neo_playback::Sink;

use crate::board::Board;

const BLOCKS: usize = 8;
const BLOCK_WORDS: u32 = 2048;
pub const RING_WORDS: usize = BLOCKS * BLOCK_WORDS as usize;
/// Words written before the DMA starts, so a start does not run dry.
const PREFILL_WORDS: u64 = RING_WORDS as u64 / 2;
/// Words kept free, so the writer never reaches the block the DMA reads.
const GUARD_WORDS: u64 = BLOCK_WORDS as u64;
/// A start with less than the prefill waits this long for more PCM.
const SHORT_START_MS: u32 = 20;
/// Stock's wait between starting the DMA and the bit clock (mod33 0x03088fe8).
const DMA_SETTLE_MS: u32 = 80;

struct Buffers {
    ring: [u32; RING_WORDS],
    items: [Descriptor; BLOCKS],
}

struct Shared(UnsafeCell<Buffers>);

// SAFETY: only `Output`, made once in `run`, touches the buffers.
unsafe impl Sync for Shared {}

const EMPTY: Descriptor = Descriptor {
    source: 0,
    destination: 0,
    next: 0,
    control: 0,
    words: 0,
    status: 0,
};

/// All zero, so it lives in .bss.
static BUFFERS: Shared = Shared(UnsafeCell::new(Buffers {
    ring: [0; RING_WORDS],
    items: [EMPTY; BLOCKS],
}));

/// The I2S mode for a stream, if I2S can clock it.
fn mode(format: Format) -> Option<(Rate, Width)> {
    let rate = Rate::ALL.into_iter().find(|r| r.hz() == format.rate)?;
    let width = if format.bits == 16 {
        Width::Bits16
    } else {
        Width::Bits24
    };
    Some((rate, width))
}

pub struct Output {
    buffers: &'static mut Buffers,
    bus: Board,
    pclk_hz: u32,
    format: Option<Format>,
    mode: Option<(Rate, Width)>,
    dac_up: bool,
    running: bool,
    paused: bool,
    /// Ring words written and read by the DMA, since the last start.
    written: u64,
    played: u64,
    /// The DMA ran past `written`; the next write is an underrun.
    dry: bool,
    waited_ms: u32,
    volume: Volume,
    filter: Filter,
    pub underruns: u32,
    /// The DAC did not answer when the output started.
    pub dac_failed: bool,
}

impl Output {
    /// Call once: it takes the ring and descriptors.
    pub fn new(bus: Board, pclk_hz: u32) -> Self {
        // SAFETY: called once from `run`, so this is the only reference.
        let buffers = unsafe { &mut *BUFFERS.0.get() };
        Self {
            buffers,
            bus,
            pclk_hz,
            format: None,
            mode: None,
            dac_up: false,
            running: false,
            paused: false,
            written: 0,
            played: 0,
            dry: false,
            waited_ms: 0,
            volume: Volume::DEFAULT,
            filter: Filter::FastLowLatency,
            underruns: 0,
            dac_failed: false,
        }
    }

    pub fn volume(&self) -> Volume {
        self.volume
    }

    /// The DAC's interpolation filter, now and at each power-up.
    pub fn set_filter(&mut self, filter: Filter) {
        self.filter = filter;
        if self.dac_up {
            let _ = dac::set_filter(&mut self.bus, filter);
        }
    }

    /// Frames written and not yet played.
    pub fn pending_frames(&self) -> u64 {
        self.pending() as u64 / self.frame_bytes()
    }

    /// The stream's format, and whether I2S plays it.
    pub fn format(&self) -> Option<(Format, bool)> {
        self.format.map(|f| (f, self.mode.is_some()))
    }

    fn words_per_frame(&self) -> u64 {
        self.mode
            .map_or(1, |(_, width)| u64::from(width.words_per_frame()))
    }

    fn frame_bytes(&self) -> u64 {
        self.format.map_or(4, |f| u64::from(f.frame_bytes()))
    }

    /// Follows the DMA once per tick; starts it once enough is written.
    pub fn service(&mut self) {
        if self.running {
            let ring = self.buffers.ring.as_ptr() as u32;
            let at = (dma::source(&mut self.bus).wrapping_sub(ring) / 4) as u64 % RING_WORDS as u64;
            let now = self.played % RING_WORDS as u64;
            let advanced = (at + RING_WORDS as u64 - now) % RING_WORDS as u64;
            for k in 0..advanced {
                self.buffers.ring[((now + k) % RING_WORDS as u64) as usize] = 0;
            }
            self.played += advanced;
            if self.played >= self.written {
                self.dry = true;
            }
            return;
        }
        let held = self.written - self.played;
        if self.paused || held == 0 || self.mode.is_none() {
            return;
        }
        self.waited_ms += 1;
        if held >= PREFILL_WORDS || self.waited_ms >= SHORT_START_MS {
            self.start();
        }
    }

    /// Powers up the DAC if needed and starts the DMA and bit clock on the
    /// words held, moved to the front of the ring.
    fn start(&mut self) {
        let Some((rate, width)) = self.mode else {
            return;
        };
        let bus = &mut self.bus;
        if !self.dac_up {
            i2c::init(bus, self.pclk_hz);
            self.dac_up = true;
            if dac::power_up(
                bus,
                Settings {
                    filter: self.filter,
                    ..Settings::default()
                },
            )
            .is_err()
            {
                self.dac_failed = true;
            }
        }
        i2s::hold_reset(bus);
        let _ = dac::set_rate(bus, rate);
        let _ = dac::set_volume(bus, self.volume, Balance::CENTRE);
        i2s::start(bus, rate, width);
        let held = (self.written - self.played) as usize;
        let from = (self.played % RING_WORDS as u64) as usize;
        self.buffers.ring.rotate_left(from);
        self.buffers.ring[held..].fill(0);
        (self.played, self.written, self.dry) = (0, held as u64, false);
        let buffers = &mut *self.buffers;
        let items_address = buffers.items.as_ptr() as u32;
        dma::ring(
            &mut buffers.items,
            buffers.ring.as_ptr() as u32,
            BLOCK_WORDS,
            items_address,
        );
        if dma::start(bus, &buffers.items[0], items_address).is_err() {
            return;
        }
        bus.delay_ms(DMA_SETTLE_MS);
        i2s::start_tx(bus);
        self.running = true;
    }

    /// Stops the bit clock and the DMA, keeping what is unplayed.
    fn halt(&mut self) {
        if !self.running {
            return;
        }
        i2s::stop_tx(&mut self.bus);
        dma::stop(&mut self.bus);
        self.running = false;
        self.service_stopped();
    }

    /// After a stop, where the DMA stopped is what has been played.
    fn service_stopped(&mut self) {
        let ring = self.buffers.ring.as_ptr() as u32;
        let at = (dma::source(&mut self.bus).wrapping_sub(ring) / 4) as u64 % RING_WORDS as u64;
        let now = self.played % RING_WORDS as u64;
        self.played += (at + RING_WORDS as u64 - now) % RING_WORDS as u64;
        if self.played > self.written {
            self.played = self.written;
        }
        self.waited_ms = 0;
    }

    /// Mutes, stops and powers the DAC down: before power off.
    pub fn shut_down(&mut self) {
        if self.dac_up {
            let _ = dac::set_volume(&mut self.bus, Volume::MUTED, Balance::CENTRE);
        }
        self.halt();
        if self.dac_up {
            let _ = dac::power_down(&mut self.bus);
            i2s::hold_reset(&mut self.bus);
            self.dac_up = false;
        }
    }
}

impl Sink for Output {
    fn configure(&mut self, format: Format) {
        self.halt();
        self.format = Some(format);
        self.mode = mode(format);
        (self.played, self.written, self.dry, self.waited_ms) = (0, 0, false, 0);
        self.buffers.ring.fill(0);
    }

    fn space(&self) -> usize {
        if self.mode.is_none() {
            return 4096;
        }
        let held = if self.dry {
            0
        } else {
            self.written - self.played
        };
        let free = (RING_WORDS as u64).saturating_sub(held + GUARD_WORDS);
        (free / self.words_per_frame() * self.frame_bytes()) as usize
    }

    fn write(&mut self, pcm: &[u8]) {
        let Some(format) = self.format.filter(|_| self.mode.is_some()) else {
            return;
        };
        if self.dry {
            // The DMA is playing zeros past `written`: carry on a little
            // ahead of it.
            self.underruns += 1;
            self.written = self.played + u64::from(BLOCK_WORDS / 4);
            self.dry = false;
        }
        let ring = &mut self.buffers.ring;
        let mut at = self.written;
        let mut put = |word: u32| {
            ring[(at % RING_WORDS as u64) as usize] = word;
            at += 1;
        };
        let stereo = format.channels == 2;
        for frame in pcm.chunks_exact(format.frame_bytes() as usize) {
            if format.bits == 16 {
                let left = u32::from(u16::from_le_bytes([frame[0], frame[1]]));
                let right = if stereo {
                    u32::from(u16::from_le_bytes([frame[2], frame[3]]))
                } else {
                    left
                };
                put(left | right << 16);
            } else {
                let sample =
                    |b: &[u8]| u32::from(b[0]) << 8 | u32::from(b[1]) << 16 | u32::from(b[2]) << 24;
                let left = sample(&frame[..3]);
                put(left);
                put(if stereo { sample(&frame[3..6]) } else { left });
            }
        }
        self.written = at;
        self.waited_ms = 0;
    }

    fn pending(&self) -> usize {
        if self.mode.is_none() || self.dry {
            return 0;
        }
        ((self.written - self.played) / self.words_per_frame() * self.frame_bytes()) as usize
    }

    fn pause(&mut self, paused: bool) {
        if paused && !self.paused {
            self.halt();
        }
        self.paused = paused;
    }

    fn flush(&mut self) {
        self.halt();
        (self.played, self.written, self.dry, self.waited_ms) = (0, 0, false, 0);
        self.buffers.ring.fill(0);
    }

    fn set_volume(&mut self, volume: u8) {
        let Some(volume) = Volume::new(volume) else {
            return;
        };
        self.volume = volume;
        if self.dac_up {
            let _ = dac::set_volume(&mut self.bus, volume, Balance::CENTRE);
        }
    }
}
