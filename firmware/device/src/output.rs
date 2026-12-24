//! The audio output: PCM from the player into a staging queue, and from
//! there through a two-half DMA ring to I2S1 and the CS43198, as
//! `neo-playback`'s [`Sink`].
//!
//! The DAC powers up once at boot, as stock's playback overlay opens it
//! (mod33 0x03089e2e), but a wait at a time ([`Rising`]): boot starts it
//! before the panel, steps it between its own stages, and the engine
//! finishes it, so its 181 ms of waits pass while the panel, the eMMC,
//! the card and the library come up. No start runs before it ends. A
//! start follows the overlay's track start (mod33 0x03088e92: I2S reset,
//! DAC rate, volume, I2S open, DMA, transmit) with the DAC muted
//! ([`dac::mute`]) and the ring fed silence, and unmutes [`SETTLE_MS`]
//! later, while the engine goes on ([`Output::service`]). Stock waits
//! 80 ms between the DMA and the bit clock; nothing it guards is
//! documented, and DESIGN.md, "Audio output", gives the bound used here.
//! Stop mutes first, then is the overlay's close (0x0308a926).
//!
//! Only a change of rate and a pause of [`PARK_MS`] with the screen dark
//! stop the clocks; the pause keeps what is staged, and the output starts
//! again on silence when the screen lights. A stream in another width or
//! channel count at the same rate joins the one before it in the ring
//! ([`Sink::change`]); before a change of rate the last 2 ms queued fade
//! out (`Staging::end_here`), so the stop starts from silence.
//!
//! DMA channel 5 loops over two descriptors, the two halves of the ring
//! (`crates/hal/src/dma_irq.rs`), and the DMAC's block interrupt, the most
//! urgent on core 0, refills the half that just played from the staging
//! queue ([`refill`], `neo_playback::output`). A half lasts about 2.9 ms
//! (128 frames to 48 kHz, 256 to 96 kHz, 512 above), so a pause, a
//! resume or a skip, which fade there, starts to be heard within two
//! halves. The engine keeps [`TARGET_MS`] staged, which covers what
//! can hold it off (the thread's longest lock); before a program reload,
//! when core 1's PCM must all move out first, it takes up to its 64 KiB
//! (85 ms at 96 kHz and 24 bits), so the reload stays gapless.
//!
//! The ring holds I2S FIFO words, always 24-bit ones, a sample a word,
//! left-justified: 16-bit samples fill the top 16 bits. Mono is written
//! to both channels. A rate the DAC cannot take (it runs at 32, 44.1, 48,
//! 88.2, 96, 176.4 and 192 kHz; core 1 raises 8 to 24 kHz and 64 and
//! 128 kHz to one of them) is consumed without output and shown on the
//! screen.
//!
//! Volume is the DAC's: a step reaches it at once, over I2C, and so does
//! the balance, which trims the two channels' volumes. Core 1 applies the
//! EQ, ReplayGain and the limiter before the PCM gets here
//! (`neo_playback::dsp`, `core1/runtime/eq.c`, `core1/runtime/limit.c`).
//!
//! While the Bluetooth module plays, it takes the same I2S stream and the
//! DAC is powered down and held in reset, as stock's playback overlay
//! holds GPIO2.1 high while a link is up (mod33 0x0308a1ca,
//! `ref/analysis/bluetooth.md`). Back on the headphone jack, the output stops
//! and the DAC powers up again before the next start ([`Output::route`]).
//!
//! The output gain changes only with the DAC's outputs powered down
//! ([`dac::GAIN_CHANGE`]), so a change holds the ring as a pause does
//! until it plays silence, mutes, runs the change's 20 ms of waits on the
//! thread, and unmutes and lets the ring ramp back up. The power-up writes
//! the low gain; a high one follows it the same way, before any start.

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, Ordering};

use neo_hal::board as pins;
use neo_hal::dac::{self, Balance, Filter, Gain, Sequence, Settings, Step, Volume};
use neo_hal::dma::{self, Descriptor};
use neo_hal::gpio::{Direction, Function, Level};
use neo_hal::i2s::{self, Rate};
use neo_hal::{Bus, dma_irq, i2c, nvic};
use neo_link::Format;
use neo_playback::Sink;
use neo_playback::output::{self as feed, FADE_MS, Feed, Staging, Want, Width};
use neo_playback::settings::Look;

use crate::board::{self, Board};

const STAGING_WORDS: usize = 16 * 1024;
/// The largest half: 512 frames of two words.
const HALF_MAX: usize = 1024;
/// What the engine keeps staged.
pub const TARGET_MS: u32 = 20;
/// A start with less than both halves staged waits this long for more.
/// Both halves are enough: the ring plays silence for [`SETTLE_MS`] and
/// more stages meanwhile.
const SHORT_START_MS: u32 = 20;
/// From the bit clock's start to the unmute: the DAC's filters fill with
/// the silence fed meanwhile, 39.5 frames at most, 1.23 ms at 32 kHz, and
/// its clock switch takes 150 us; the rest is margin. Stock waits 80 ms
/// between the DMA and the bit clock (mod33 0x03088fe8).
const SETTLE_MS: u32 = 4;

static STAGED: Staging<STAGING_WORDS> = Staging::new();

/// GPIO2.1 high: the DAC held in reset while the Bluetooth module plays
/// (mod33 0x0308a1ca).
const HOLD_RESET: &[pins::Step] = &[
    pins::Step::Mux(pins::DAC_RESET, Function::Gpio),
    pins::Step::Dir(pins::DAC_RESET, Direction::Out),
    pins::Step::Drive(pins::DAC_RESET, Level::High),
];

/// The interpolation filter until the settings give one.
const BOOT_FILTER: Filter = Filter::FastLowLatency;

/// The DAC's power-up under way: stock's open ([`dac::POWER_UP`]) a wait
/// at a time. Each wait is kept whole: the next steps run at least its
/// length plus a millisecond later on the 1 ms tick, so none is shorter
/// than stock's, only later.
pub struct Rising {
    sequence: Sequence<'static>,
    /// `board::now_ms` from which the next steps may run.
    due: u32,
    /// The filter its filter step wrote, once it ran.
    filter: Option<Filter>,
    /// How it ended: at its last step or at a failed transfer.
    outcome: Option<Result<(), i2c::Error>>,
}

impl Rising {
    /// Opens I2C0 and runs the steps up to the first wait.
    pub fn begin(bus: &mut Board, pclk_hz: u32) -> Self {
        i2c::init(bus, pclk_hz);
        let mut rising = Self::again();
        rising.poll(bus);
        rising
    }

    /// The power-up from its start, on a bus already open.
    fn again() -> Self {
        Self {
            sequence: Sequence::new(dac::POWER_UP),
            due: board::now_ms(),
            filter: None,
            outcome: None,
        }
    }

    /// Runs the next steps if their wait has passed: for boot, between
    /// its stages.
    pub fn poll(&mut self, bus: &mut Board) {
        self.poll_with(bus, BOOT_FILTER);
    }

    fn poll_with(&mut self, bus: &mut Board, filter: Filter) {
        if self.outcome.is_some() || (board::now_ms().wrapping_sub(self.due) as i32) < 0 {
            return;
        }
        let settings = Settings {
            filter,
            ..Settings::default()
        };
        let had = self.sequence.passed(Step::Filter);
        let step = self.sequence.advance(bus, settings);
        if !had && self.sequence.passed(Step::Filter) {
            self.filter = Some(filter);
        }
        match step {
            Ok(Some(ms)) => self.due = board::now_ms().wrapping_add(ms + 1),
            Ok(None) => self.outcome = Some(Ok(())),
            Err(error) => self.outcome = Some(Err(error)),
        }
    }
}

/// What the engine asks of the refill, a [`Want`]: to play (0, so it lives
/// in .bss), or a hold.
/// The gain the interrupt puts on the words, Q24 ([`feed::Level`]).
static LEVEL: AtomicI32 = AtomicI32::new(0);
/// The output changed: its level counts from the first word, not by a ramp
/// from the other's.
static ROUTED: AtomicBool = AtomicBool::new(false);
static WANT: AtomicU8 = AtomicU8::new(Want::Play as u8);
/// Words in the two halves that came from the queue, not padding.
static IN_RING: AtomicU32 = AtomicU32::new(0);
/// A refill ran out while a stream played.
static SHORT: AtomicBool = AtomicBool::new(false);
/// The refill writes silence and leaves the queue alone: while the DAC
/// settles after a start.
static GATE: AtomicBool = AtomicBool::new(false);
/// The channel runs and the ring is the interrupt's.
pub static LIVE: AtomicBool = AtomicBool::new(false);
/// Refills since boot: a clock change waits for the next (`power`).
pub static REFILLS: AtomicU32 = AtomicU32::new(0);
/// The screen is off: a long pause parks the output (the thread's).
pub static DARK: AtomicBool = AtomicBool::new(false);

/// The ring and the refill's state: the engine's while the channel is
/// stopped, the interrupt's while it runs.
struct Ring {
    words: [u32; 2 * HALF_MAX],
    items: [Descriptor; 2],
    /// Words per half.
    half: usize,
    feed: Option<Feed>,
    /// Queue words in each half.
    real: [u32; 2],
    bus: Option<Board>,
    level: feed::Level,
}

struct Shared(UnsafeCell<MaybeUninit<Ring>>);

// SAFETY: the engine touches the ring only while the channel is stopped
// (no block interrupt can come), the interrupt only while it runs.
unsafe impl Sync for Shared {}

/// Filled by [`Output::new`]: an `Option<Feed>`'s `None` is not all zero,
/// and module 0 has no initialised data but its entry vector.
static RING: Shared = Shared(UnsafeCell::new(MaybeUninit::uninit()));

/// The ring, once [`Output::new`] has filled it.
///
/// # Safety
///
/// As for [`Shared`]: the caller is the context that owns it now.
unsafe fn ring() -> &'static mut Ring {
    // SAFETY: filled before the DMA, the only way to the interrupt, starts.
    unsafe { (*RING.0.get()).assume_init_mut() }
}

/// The DMAC's block interrupt: refills the half that just played.
pub fn refill() {
    // SAFETY: the channel runs (it raised this), so the ring is ours.
    let ring = unsafe { ring() };
    let Some(mut bus) = ring.bus else { return };
    dma_irq::acknowledge(&mut bus);
    if !LIVE.load(Ordering::Acquire) {
        return;
    }
    REFILLS.store(
        REFILLS.load(Ordering::Relaxed).wrapping_add(1),
        Ordering::Release,
    );
    let half = ring.half;
    let Some(feed) = ring.feed.as_mut() else {
        return;
    };
    let at = (dma::source(&mut bus).wrapping_sub(ring.words.as_ptr() as u32) / 4) as usize;
    let done = usize::from(at < half);
    let words = &mut ring.words[done * half..(done + 1) * half];
    let filled = if GATE.load(Ordering::Acquire) {
        words.fill(0);
        Default::default()
    } else {
        const PAUSE: u8 = Want::Pause as u8;
        const MUTE: u8 = Want::Mute as u8;
        let want = match WANT.load(Ordering::Acquire) {
            PAUSE => Want::Pause,
            MUTE => Want::Mute,
            _ => Want::Play,
        };
        let filled = feed.fill(words, &STAGED, want);
        let level = LEVEL.load(Ordering::Relaxed);
        if ROUTED.swap(false, Ordering::Relaxed) {
            ring.level = feed::Level::at(level);
        }
        ring.level.apply(words, feed.width(), level);
        filled
    };
    ring.real[done] = filled.words as u32;
    IN_RING.store(ring.real[0] + ring.real[1], Ordering::Release);
    if filled.short {
        SHORT.store(true, Ordering::Release);
    }
}

/// The spectrum of what is heard now, at `rate`: 512 samples of both
/// channels together at 22 to 24 kHz, a quarter of a second at most of the
/// sound around the DMA. It reads the queue beside the engine and the
/// interrupt and changes nothing.
pub fn spectrum(rate: u32) -> [u8; neo_core::spectrum::BANDS] {
    use neo_core::spectrum::{SAMPLES, analyse};
    // Frames a sample: 2 up to 48 kHz, 4 up to 96, 8 up to 192.
    let step = half_frames(rate) / 64;
    let word = STAGED.around(SAMPLES * step * WPF);
    let mut samples: [i32; SAMPLES] = core::array::from_fn(|n| {
        // Two frames averaged, against the worst of the folding.
        (0..2)
            .flat_map(|k| {
                let at = (n * step + k * step / 2) * WPF;
                [at, at + 1]
            })
            .map(|at| word(at) as i32 >> 18)
            .sum()
    });
    analyse(&mut samples)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Stopped,
    /// The clocks run, the DAC is muted and the ring plays silence; at
    /// this millisecond the DAC unmutes and the ring takes the queue.
    Settling(u32),
    Running,
}

/// From a [`Want::Mute`] to silence in the ring: the rest of the half playing and
/// the half already queued (2.9 ms each at most), then the next one's 2 ms
/// ramp, 7.8 ms in all; 2 ms of silence before the DAC mutes.
const HOLD_MS: u32 = 10;
/// A pause this long with the screen dark parks the output: the DAC
/// muted, the bit clock and the DMA stopped, the staged sound kept for the
/// resume (unit 4p).
const PARK_MS: u32 = 2000;

/// I2S words per frame: two 24-bit words, whatever the stream.
const WPF: usize = Width::Word24.words_per_frame();

/// The DAC rate for a stream, if it plays.
fn mode(format: Format) -> Option<Rate> {
    Rate::ALL.into_iter().find(|r| r.hz() == format.rate)
}

/// Frames in a half at `rate`: about 2.9 ms.
fn half_frames(rate: u32) -> usize {
    if rate <= 48_000 {
        128
    } else if rate <= 96_000 {
        256
    } else {
        512
    }
}

pub struct Output {
    bus: Board,
    format: Option<Format>,
    mode: Option<Rate>,
    dac_up: bool,
    /// The power-up, until it ends.
    rising: Option<Rising>,
    run: Run,
    paused: bool,
    /// When the pause began.
    paused_at: u32,
    /// A refill ran short and no flush or format change came since: the
    /// next write is an underrun.
    dry: bool,
    waited_ms: u32,
    target_words: usize,
    /// What a start needs staged: both halves of the ring.
    start_words: usize,
    /// Offer the whole queue ([`Sink::reserve`]).
    deep: bool,
    volume: Volume,
    /// The volume of the output not playing: the DAC's while Bluetooth
    /// plays, the Bluetooth headphones' while the DAC does.
    other: Volume,
    balance: Balance,
    filter: Filter,
    /// The gain asked for, and the one the DAC has.
    gain: Gain,
    dac_gain: Gain,
    pub underruns: u32,
    /// The DAC did not answer when it powered up.
    pub dac_failed: bool,
    /// The Bluetooth module plays the stream; the DAC is down.
    bluetooth: bool,
}

impl Output {
    /// Call once, before the engine runs.
    pub fn new(bus: Board, rising: Rising) -> Self {
        // SAFETY: called once from `run`, before any context uses the ring.
        // .bss is zero, which is the rest of an idle ring (words, items,
        // half, real), so only the options are written, in place.
        unsafe {
            let ring = (*RING.0.get()).as_mut_ptr();
            (&raw mut (*ring).feed).write(None);
            (&raw mut (*ring).bus).write(None);
            (&raw mut (*ring).level).write(feed::Level::FULL);
        }
        LEVEL.store(feed::Level::gain(0), Ordering::Relaxed);
        Self {
            bus,
            format: None,
            mode: None,
            dac_up: false,
            rising: Some(rising),
            run: Run::Stopped,
            paused: false,
            paused_at: 0,
            dry: false,
            waited_ms: 0,
            target_words: 0,
            start_words: 0,
            deep: false,
            volume: Volume::DEFAULT,
            other: Volume::DEFAULT,
            balance: Balance::CENTRE,
            filter: BOOT_FILTER,
            gain: Gain::Low,
            dac_gain: Gain::Low,
            underruns: 0,
            dac_failed: false,
            bluetooth: false,
        }
    }

    /// Goes on with the DAC's power-up; once it ends, the DAC takes the
    /// filter and the gain asked for meanwhile. A failed power-up counts as up, so the
    /// next transfer tries again, as before.
    fn raise(&mut self) {
        let Some(rising) = self.rising.as_mut() else {
            return;
        };
        rising.poll_with(&mut self.bus, self.filter);
        let Some(done) = rising.outcome else {
            return;
        };
        let held = rising.filter;
        self.rising = None;
        self.dac_up = true;
        if done.is_err() {
            self.dac_failed = true;
        } else {
            if held != Some(self.filter) {
                let _ = dac::set_filter(&mut self.bus, self.filter);
            }
            self.regain();
        }
    }

    /// The stream to the Bluetooth module (true) or to the DAC. To the
    /// module, the DAC mutes and is held in reset, as stock holds it;
    /// back, the output stops and the DAC powers up again, and the next
    /// start sets its rate and volume.
    pub fn route(&mut self, bluetooth: bool) {
        if bluetooth == self.bluetooth {
            return;
        }
        self.bluetooth = bluetooth;
        core::mem::swap(&mut self.volume, &mut self.other);
        self.level();
        ROUTED.store(true, Ordering::Relaxed);
        if bluetooth {
            if self.dac_up {
                let _ = dac::mute(&mut self.bus, true);
            }
            self.rising = None;
            self.dac_up = false;
            pins::run(&mut self.bus, HOLD_RESET);
        } else {
            self.halt();
            self.dac_gain = Gain::Low;
            self.rising = Some(Rising::again());
        }
    }

    /// The volumes to keep: the DAC's, then the Bluetooth headphones'.
    pub fn volumes(&self) -> (u8, u8) {
        let (now, other) = (self.volume.level(), self.other.level());
        if self.bluetooth {
            (other, now)
        } else {
            (now, other)
        }
    }

    /// Takes the kept volumes.
    pub fn set_volumes(&mut self, dac: u8, bluetooth: u8) {
        let (now, other) = if self.bluetooth {
            (bluetooth, dac)
        } else {
            (dac, bluetooth)
        };
        self.other = Volume::new(other).unwrap_or(self.other);
        self.set_volume(now);
    }

    /// The gain on the words: Bluetooth's volume, else none.
    fn level(&self) {
        let steps = if self.bluetooth {
            self.volume.register()
        } else {
            0
        };
        LEVEL.store(feed::Level::gain(steps), Ordering::Relaxed);
    }

    pub fn volume(&self) -> Volume {
        self.volume
    }

    /// The DAC's interpolation filter.
    pub fn set_filter(&mut self, filter: Filter) {
        self.filter = filter;
        if self.dac_up {
            let _ = dac::set_filter(&mut self.bus, filter);
        }
    }

    /// The DAC's filter, output gain and balance from the settings.
    pub fn set_look(&mut self, look: &Look) {
        self.set_filter(Filter::ALL[usize::from(look.dac_filter.min(4))]);
        self.set_gain(look.dac_gain_high);
        self.set_balance(look.balance);
    }

    /// The output gain, high or low.
    pub fn set_gain(&mut self, high: bool) {
        self.gain = if high { Gain::High } else { Gain::Low };
        if self.dac_up {
            self.regain();
        }
    }

    /// Changes the DAC's gain to the one asked for: the ring held until it
    /// plays silence and the DAC muted around [`dac::GAIN_CHANGE`]. A
    /// start that settles unmutes when it ends, as ever.
    fn regain(&mut self) {
        if self.gain == self.dac_gain {
            return;
        }
        let bus = &mut self.bus;
        let playing = self.run == Run::Running;
        if playing {
            WANT.store(Want::Mute as u8, Ordering::Release);
            bus.delay_ms(HOLD_MS);
        }
        let _ = dac::mute(bus, true);
        let _ = dac::set_gain(bus, self.gain);
        self.dac_gain = self.gain;
        if playing {
            let _ = dac::mute(bus, false);
            self.want();
        }
    }

    fn want(&self) {
        let want = if self.paused { Want::Pause } else { Want::Play };
        WANT.store(want as u8, Ordering::Release);
    }

    /// -12 (left louder) to 12 dB between the channels.
    pub fn set_balance(&mut self, offset: i8) {
        self.balance = Balance::from_offset(offset);
        if self.dac_up {
            let _ = dac::set_volume(&mut self.bus, self.volume, self.balance);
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

    fn frame_bytes(&self) -> u64 {
        self.format.map_or(4, |f| u64::from(f.frame_bytes()))
    }

    /// Once per engine run: starts the output once enough is staged, and
    /// the bit clock once the DMA has settled.
    pub fn service(&mut self) {
        self.raise();
        match self.run {
            Run::Running => {
                if SHORT.swap(false, Ordering::AcqRel) {
                    self.dry = true;
                }
                if self.paused
                    && DARK.load(Ordering::Relaxed)
                    && board::now_ms().wrapping_sub(self.paused_at) >= PARK_MS
                {
                    self.park();
                }
            }
            Run::Settling(at) => {
                if board::now_ms().wrapping_sub(at) as i32 >= 0 {
                    GATE.store(false, Ordering::Release);
                    let _ = dac::mute(&mut self.bus, false);
                    self.run = Run::Running;
                }
            }
            Run::Stopped => {
                let held = STAGED.len();
                // Parked and lit again: on silence, so a resume is heard
                // within a half.
                let parked = self.paused && DARK.load(Ordering::Relaxed);
                let ready = self.dac_up || self.bluetooth;
                if !ready || parked || held == 0 || self.mode.is_none() {
                    return;
                }
                self.waited_ms += 1;
                if held >= self.start_words || self.waited_ms >= SHORT_START_MS {
                    self.start();
                }
            }
        }
    }

    /// Starts the clocks and the DMA on silence with the DAC muted; the
    /// DAC unmutes and the ring takes the queue once it has settled.
    fn start(&mut self) {
        let Some(rate) = self.mode else {
            return;
        };
        let bus = &mut self.bus;
        let _ = dac::mute(bus, true);
        i2s::hold_reset(bus);
        let _ = dac::set_rate(bus, rate);
        let _ = dac::set_volume(bus, self.volume, self.balance);
        i2s::start(bus, rate, i2s::Width::Bits24);
        // SAFETY: the channel is stopped, so the ring is the engine's.
        let ring = unsafe { ring() };
        let half = ring.half;
        ring.words[..2 * half].fill(0);
        ring.real = [0; 2];
        IN_RING.store(0, Ordering::Release);
        SHORT.store(false, Ordering::Release);
        GATE.store(true, Ordering::Release);
        ring.bus = Some(*bus);
        let items_address = ring.items.as_ptr() as u32;
        dma_irq::ring(
            &mut ring.items,
            ring.words.as_ptr() as u32,
            half as u32,
            items_address,
        );
        LIVE.store(true, Ordering::Release);
        if dma_irq::start(bus, &ring.items[0], items_address).is_err() {
            LIVE.store(false, Ordering::Release);
            return;
        }
        i2s::start_tx(bus);
        self.run = Run::Settling(board::now_ms().wrapping_add(SETTLE_MS));
    }

    /// Mutes the DAC and stops the bit clock and the DMA. What is staged
    /// stays: after a long pause the next start plays it, the ring's
    /// halves holding only the pause's silence.
    fn park(&mut self) {
        if self.run != Run::Stopped {
            let _ = dac::mute(&mut self.bus, true);
            // A refill that comes now leaves the ring alone.
            LIVE.store(false, Ordering::Release);
            i2s::stop_tx(&mut self.bus);
            dma_irq::stop(&mut self.bus);
            nvic::clear_pending(&mut self.bus, nvic::DMAC);
            self.run = Run::Stopped;
        }
    }

    /// [`Output::park`], and drops what was staged.
    fn halt(&mut self) {
        self.park();
        STAGED.reset();
        IN_RING.store(0, Ordering::Release);
        (self.dry, self.waited_ms) = (false, 0);
    }

    /// Stops the clocks and the DMA and drops what is staged: after a USB
    /// DAC session, whose stream the player does not play on.
    pub fn idle(&mut self) {
        self.halt();
    }

    /// Mutes, stops and powers the DAC down: before power off.
    pub fn shut_down(&mut self) {
        if self.dac_up {
            let _ = dac::set_volume(&mut self.bus, Volume::MUTED, Balance::CENTRE);
        }
        self.halt();
        if self.dac_up || self.rising.take().is_some() {
            let _ = dac::power_down(&mut self.bus);
            i2s::hold_reset(&mut self.bus);
            self.dac_up = false;
        }
    }
}

impl Sink for Output {
    fn configure(&mut self, format: Format) {
        let rate = mode(format);
        let joins = rate.is_some() && rate == self.mode;
        self.format = Some(format);
        if joins {
            return;
        }
        self.halt();
        self.mode = rate;
        if rate.is_some() {
            let per_ms = format.rate as usize * WPF / 1000;
            self.target_words = per_ms * TARGET_MS as usize;
            // SAFETY: halted above, so the ring is the engine's.
            let ring = unsafe { ring() };
            ring.half = half_frames(format.rate) * WPF;
            self.start_words = (2 * ring.half).min(self.target_words);
            ring.feed = Some(Feed::new(Width::Word24, format.rate, &STAGED));
            ring.real = [0; 2];
        }
    }

    /// The clocks stay for the same rate; another fades out first.
    fn change(&mut self, next: Format) -> bool {
        if self.mode.is_some() && mode(next) == self.mode {
            return true;
        }
        STAGED.end_here();
        false
    }

    fn space(&self) -> usize {
        if self.mode.is_none() {
            return 4096;
        }
        let target = if self.deep {
            STAGING_WORDS
        } else {
            self.target_words
        };
        let room = target.saturating_sub(STAGED.len());
        room.min(STAGED.free()) / WPF * self.frame_bytes() as usize
    }

    fn write(&mut self, pcm: &[u8]) {
        let Some(format) = self.format.filter(|_| self.mode.is_some()) else {
            return;
        };
        if self.dry {
            self.underruns += 1;
            self.dry = false;
        }
        let bytes = format.frame_bytes() as usize;
        let frames = pcm.len() / bytes;
        // Word `i` is sample `i` of a stereo frame run, and of a mono one
        // sample `i / 2`, on both channels.
        let mono = usize::from(format.channels != 2);
        // Bytes per sample, 2 or 3; a 16-bit sample is the top of a word.
        let size = usize::from(format.bits / 8);
        STAGED.push(WPF * frames, |i| {
            let at = (i >> mono) * size;
            let s = &pcm[at..at + size];
            let low = if size == 3 { u32::from(s[0]) << 8 } else { 0 };
            low | u32::from(s[size - 2]) << 16 | u32::from(s[size - 1]) << 24
        });
        self.waited_ms = 0;
    }

    fn pending(&self) -> usize {
        if self.mode.is_none() {
            return 0;
        }
        let words = STAGED.len() + IN_RING.load(Ordering::Acquire) as usize;
        words / WPF * self.frame_bytes() as usize
    }

    /// A pause fades out and holds, with the DMA running on silence, so
    /// a resume is heard within a half too; after [`PARK_MS`] with the
    /// screen dark the output parks, and starts on silence again when the
    /// screen lights.
    fn pause(&mut self, paused: bool) {
        if paused && !self.paused {
            self.paused_at = board::now_ms();
        }
        self.paused = paused;
        self.want();
    }

    /// While the fade runs, and until the half it ends in has been filled.
    fn fading(&self) -> bool {
        self.run == Run::Running && board::now_ms().wrapping_sub(self.paused_at) < FADE_MS + HOLD_MS
    }

    /// Ramps down what plays and drops the rest; the DMA runs on, so what
    /// is written next starts within a half.
    fn flush(&mut self) {
        if self.run == Run::Stopped {
            STAGED.reset();
        } else {
            STAGED.flush();
        }
        SHORT.store(false, Ordering::Release);
        (self.dry, self.waited_ms) = (false, 0);
    }

    fn reserve(&mut self, deep: bool) {
        self.deep = deep;
    }

    fn set_volume(&mut self, volume: u8) {
        let Some(volume) = Volume::new(volume) else {
            return;
        };
        self.volume = volume;
        self.level();
        if self.dac_up {
            let _ = dac::set_volume(&mut self.bus, volume, self.balance);
        }
    }
}
