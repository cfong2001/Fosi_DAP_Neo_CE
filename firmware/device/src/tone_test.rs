//! The tone test: each press of OK either plays a sine through the DAC at
//! the next mode in [`MODES`] or powers the audio path down again.
//!
//! Start and stop put the neo-hal drivers in the order stock's playback
//! overlay uses them: the DAC open (mod33 0x03089e2e), then the track
//! start (mod33 0x03088e92: I2S reset, DAC rate, volume, I2S open, DMA,
//! 80 ms, transmit), and on stop the overlay's close (0x0308a926). The
//! ring sits in data RAM: with it in HIGH_RAM, which shares its SRAM with
//! the code, NeoPod saw underruns at 192 kHz (DESIGN.md, Lessons).

use core::cell::UnsafeCell;

use neo_hal::dac::{self, Balance, Settings, Volume};
use neo_hal::dma::{self, Descriptor};
use neo_hal::i2s::{self, Rate, Width};
use neo_hal::{Bus, i2c, tone};
use neo_hal_regs::mmio::Mmio;

/// Every rate at both widths, in the order presses step through them.
pub const MODES: [(Rate, Width); 12] = {
    let mut modes = [(Rate::Hz44100, Width::Bits16); 12];
    let mut index = 0;
    while index < 12 {
        let width = if index % 2 == 0 {
            Width::Bits16
        } else {
            Width::Bits24
        };
        modes[index] = (Rate::ALL[index / 2], width);
        index += 1;
    }
    modes
};

const BLOCKS: usize = 4;
/// 1200 or 2400 frames a block: a whole number of 100, 200 and 400-frame
/// tone periods at either width.
const BLOCK_WORDS: u32 = 2400;
const RING_WORDS: usize = BLOCKS * BLOCK_WORDS as usize;
/// Stock's wait between starting the DMA and the bit clock (mod33 0x03088fe8).
const DMA_SETTLE_MS: u32 = 80;

struct Buffers {
    ring: [u32; RING_WORDS],
    items: [Descriptor; BLOCKS],
}

struct Shared(UnsafeCell<Buffers>);

// SAFETY: only `Player`, made once in `run`, touches the buffers.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Playing mode `index` of [`MODES`].
    Playing(usize),
    Stopped,
    /// The DAC did not answer or refused a write; the path is powered down.
    NoDac,
}

pub struct Player {
    buffers: &'static mut Buffers,
    next: usize,
    playing: bool,
    pub volume: Volume,
}

impl Player {
    /// Call once: it takes the ring and descriptors.
    pub fn new() -> Self {
        // SAFETY: called once from `run`, so this is the only reference.
        let buffers = unsafe { &mut *BUFFERS.0.get() };
        Self {
            buffers,
            next: 0,
            playing: false,
            volume: Volume::DEFAULT,
        }
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    /// Starts the next mode if silent, else stops.
    pub fn toggle(&mut self, bus: &mut Mmio, pclk_hz: u32) -> Event {
        if self.playing {
            self.stop(bus);
            return Event::Stopped;
        }
        let index = self.next;
        self.next = (index + 1) % MODES.len();
        let (rate, width) = MODES[index];
        if self.start(bus, pclk_hz, rate, width).is_err() {
            self.stop(bus);
            return Event::NoDac;
        }
        Event::Playing(index)
    }

    fn start(&mut self, bus: &mut Mmio, pclk_hz: u32, rate: Rate, width: Width) -> Result<(), ()> {
        // Set first, so a failure part way is cleaned up by `stop`.
        self.playing = true;
        i2c::init(bus, pclk_hz);
        dac::power_up(bus, Settings::default()).map_err(drop)?;
        i2s::hold_reset(bus);
        dac::set_rate(bus, rate).map_err(drop)?;
        dac::set_volume(bus, self.volume, Balance::CENTRE).map_err(drop)?;
        i2s::start(bus, rate, width);
        // Stock writes the two channel registers again here (0x03060ee6);
        // dac_write sends the same 0x07 and 0x0F that set_rate just sent.
        let buffers = &mut *self.buffers;
        tone::fill(&mut buffers.ring, rate, width);
        let items_address = buffers.items.as_ptr() as u32;
        dma::ring(
            &mut buffers.items,
            buffers.ring.as_ptr() as u32,
            BLOCK_WORDS,
            items_address,
        );
        dma::start(bus, &buffers.items[0], items_address).map_err(drop)?;
        bus.delay_ms(DMA_SETTLE_MS);
        i2s::start_tx(bus);
        Ok(())
    }

    /// Mute, stop the bit clock and the DMA, then power the DAC down. A DAC
    /// that stopped answering still gets its pins put in the off state.
    pub fn stop(&mut self, bus: &mut Mmio) {
        if !self.playing {
            return;
        }
        let _ = dac::set_volume(bus, Volume::MUTED, Balance::CENTRE);
        i2s::stop_tx(bus);
        dma::stop(bus);
        let _ = dac::power_down(bus);
        i2s::hold_reset(bus);
        self.playing = false;
    }

    /// One wheel step while playing; returns the new level.
    pub fn step_volume(&mut self, bus: &mut Mmio, up: bool) -> u8 {
        self.volume = self.volume.step(up);
        let _ = dac::set_volume(bus, self.volume, Balance::CENTRE);
        self.volume.level()
    }
}

/// The number the screen shows for a mode: the rate in hundreds of hertz,
/// then the bit depth. 176424 is 176.4 kHz at 24 bits.
pub fn mode_number(index: usize) -> i32 {
    let (rate, width) = MODES[index];
    (rate.hz() / 100 * 100 + width.bits()) as i32
}
