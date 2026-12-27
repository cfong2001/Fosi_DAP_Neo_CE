//! The 240 x 320 panel, a Sitronix ST7789V on the VOP's 8080 bus.
//!
//! The VOP (TRM chapter 15) owns the bus: GPIO0.16-23 carry the data, 24 WR,
//! 25 DC and 15 CS, all on pad function 1, with RD (GPIO0.12) held high as
//! a GPIO and the reset on GPIO2.15. A write to `VOP.CMD` is one command
//! byte (DC low); a write to `VOP.DATA` is one data byte, or through the
//! FIFO with a split mode two or four bytes. [`Panel::start`] is stock's Neo
//! driver init (module 4, 0x0307cd22) after the bus timing, with one reset
//! pulse of stock's three and the datasheet's waits (about 132 ms, where
//! stock's are 890), and [`Panel::window`] is its SetWindow (0x0307c832). Stock's
//! panel ID probe (0x0307c98a) bit-bangs the bus to read an ID it only
//! stores, so it is left out. ref/analysis/vop_display.md has the trace.
//!
//! Pixels reach the panel two ways. [`Panel::draw`] and [`Panel::fill`]
//! write one pixel per `VOP.DATA` word (two bus bytes, high first) from the
//! CPU, as stock's DMATranfer does row by row. [`Panel::send`] sets the
//! window once and has DMAC channel 0 feed the VOP's FIFO from RAM, two
//! pixels a word, with stock's VOP channel setup (DmaStart 0x0305ff74 with
//! module 0's config at 0x0306e1a4: request line 14, 32-bit bursts of 16).
//! The channel's priority (0) is below the audio channel's (2) and it
//! raises no interrupt, so audio keeps the DMAC first.
//!
//! The TRM says the VOP takes a command or a new mode only while idle
//! (`VOP.STATUS` bit 0 clear); every entry point here that starts a bus
//! sequence waits for that first ([`Panel::idle`]). Stock does not wait.

#[cfg(feature = "city")]
use core::sync::atomic::{AtomicBool, Ordering};

use neo_hal_regs::{Bus, dmac, vop};

use crate::board::{PANEL_READ, PANEL_RESET, PANEL_SELECT};
use crate::gpio::{self, Direction, Function, Level, Pin};

pub const WIDTH: u16 = 240;
pub const HEIGHT: u16 = 320;

const FIRST_BUS_PIN: u8 = 16;
const LAST_BUS_PIN: u8 = 25;

/// One panel command, its parameter bytes and the least wait after it.
pub struct Command {
    pub code: u8,
    pub params: &'static [u8],
    pub delay_ms: u32,
}

const fn cmd(code: u8, params: &'static [u8]) -> Command {
    Command {
        code,
        params,
        delay_ms: 0,
    }
}

/// Stock's Neo panel init (module 4, 0x0307ce64..0x0307d064), in order,
/// with the datasheet's waits ([`SLEEP_OUT_MS`]) in place of stock's
/// 120 ms after sleep out and 10 ms after memory write. Memory write takes
/// no wait: the datasheet sets none.
/// C6 0x11 is the ST7789V's 57 Hz refresh; with B2's porches of 5 lines
/// its formula gives 10 MHz / (330 x 522) = 58 Hz. The `panel-119hz`
/// feature sends 0 instead, the ST7789V's fastest: 119 Hz by its table,
/// 10 MHz / (330 x 250) = 121 Hz by the formula.
pub const INIT: &[Command] = &[
    Command {
        code: 0x11,
        params: &[],
        delay_ms: SLEEP_OUT_MS,
    }, // sleep out
    cmd(0x36, &[0x00]), // memory access: portrait, RGB
    cmd(0x3A, &[0x05]), // 16-bit pixels
    cmd(0x21, &[]),     // inversion on
    cmd(0xB2, &[0x05, 0x05, 0x00, 0x33, 0x33]),
    cmd(0xB7, &[0x64]),
    cmd(0xBB, &[0x2A]),
    cmd(0xC0, &[0x2C]),
    cmd(0xC2, &[0x01]),
    cmd(0xC3, &[0x13]),
    cmd(0xC4, &[0x20]),
    cmd(
        0xC6,
        if cfg!(feature = "panel-119hz") {
            &[0x00]
        } else {
            &[0x11]
        },
    ),
    cmd(0xD0, &[0xA4, 0xA1]),
    cmd(0xD6, &[0xA1]),
    cmd(
        0xE0,
        &[
            0xD0, 0x06, 0x06, 0x0E, 0x0D, 0x06, 0x2F, 0x3A, 0x47, 0x08, 0x15, 0x14, 0x2C, 0x33,
        ],
    ),
    cmd(
        0xE1,
        &[
            0xD0, 0x06, 0x06, 0x0E, 0x0D, 0x06, 0x2F, 0x3B, 0x47, 0x08, 0x15, 0x14, 0x2C, 0x33,
        ],
    ),
    cmd(0x29, &[]), // display on
    cmd(0x2C, &[]), // memory write
];

// The panel's waits, from the ST7789V datasheet (v1.3, 2014/03), each
// doubled for margin. Stock waits about 890 ms here (two reset pulses,
// 50 + 150 + 30 + 10 + 50 + 150 + 120 + 200 ms, then 120 ms after sleep out
// and 10 ms after memory write); nothing in stock's trace
// (ref/analysis/vop_display.md) gives a reason for its second pulse.

/// RESX low: table 9 asks at least tRW = 10 us (a pulse under 5 us is
/// rejected as a spike). Doubled, 20 us, which the 1 ms tick rounds up.
const RESET_LOW_MS: u32 = 1;
/// After RESX rises: table 9 gives tRT, the reset cancel, 5 ms when the
/// reset comes in sleep-in mode, and 120 ms before sleep out when it comes
/// in sleep-out mode (notes 6 and 7). This image sends sleep in before every
/// switch-off and before the update path's restart ([`Panel::sleep`]), but
/// stock's installer may restart the player with the panel awake, so boot
/// keeps the 120 ms case. Boot steps the DAC's power-up through it
/// ([`Panel::reset`]), so the wait costs only the first frame.
pub const RESET_CANCEL_MS: u32 = 120;
/// After sleep out: section 9.1.12 asks 5 ms before the next command.
/// Doubled.
pub const SLEEP_OUT_MS: u32 = 10;
/// Sections 9.1.11 and 9.1.12: sleep in waits 120 ms after sleep out.
/// Doubled. [`Panel::sleep_after`] keeps it.
pub const SLEEP_IN_AFTER_MS: u32 = 240;

/// Waits at least `ms`. [`Bus::delay_ms`] counts SysTick wraps after
/// clearing the flag, so its first millisecond can end at once: `n` lasts
/// between `n - 1` and `n` ms, and one more makes `ms` a floor.
fn wait_at_least(bus: &mut impl Bus, ms: u32) {
    bus.delay_ms(ms + 1);
}

const COLUMNS: u8 = 0x2A;
const ROWS: u8 = 0x2B;
const MEMORY_WRITE: u8 = 0x2C;
const DISPLAY_OFF: u8 = 0x28;
const SLEEP_IN: u8 = 0x10;
const SLEEP_OUT: u8 = 0x11;
const DISPLAY_ON: u8 = 0x29;

/// `VOP.CON` for commands: bus writes straight from the registers.
const BYPASS: u32 = 0x800;
/// Split modes: one `VOP.DATA` word as two bus bytes (a pixel, high byte
/// first) or four (two pixels, the lower halfword first).
const SPLIT_TWO: u32 = 1;
const SPLIT_FOUR: u32 = 3;

/// The VOP's write strobe, in VOP clocks (the core clock, as stock counts
/// it). The VOP treats a zero field as one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    /// CS falling to WR falling.
    pub csrw: u32,
    /// WR low.
    pub rwpw: u32,
    /// WR rising to CS rising.
    pub rwcs: u32,
}

/// The ST7789V's 8080 write limits (datasheet table 4), in ns: chip select
/// setup, WR low, chip select and data hold, WR high, and the write cycle.
const TCS_NS: u32 = 15;
const TWRL_NS: u32 = 15;
const TCSH_NS: u32 = 10;
const TWRH_NS: u32 = 15;
const TWC_NS: u32 = 66;

#[inline(always)]
fn clocks_for(ns: u32, hz: u32) -> u32 {
    (u64::from(ns) * u64::from(hz)).div_ceil(1_000_000_000) as u32
}

impl Timing {
    /// Stock's choice at `hz` (0x03053e50, run after every clock change):
    /// with q = hz / 8 MHz, CS setup and hold q / 8 and WR low q / 6.
    #[inline(always)]
    pub fn stock(hz: u32) -> Self {
        let q = hz / 8_000_000;
        let csrw = if q / 8 > 0x3F { 0xF } else { q / 8 };
        Self {
            csrw,
            rwpw: (q / 6).clamp(1, 0x3F),
            rwcs: (q / 8).clamp(1, 0x1F),
        }
    }

    /// The shortest strobe the ST7789V allows at `hz`: each phase at least
    /// its limit, and the WR low phase widened until the cycle reaches 66 ns.
    #[inline(always)]
    pub fn datasheet(hz: u32) -> Self {
        let csrw = clocks_for(TCS_NS, hz).max(1);
        let rwcs = clocks_for(TCSH_NS, hz)
            .max(clocks_for(TWRH_NS, hz).saturating_sub(csrw))
            .max(1);
        let rwpw = clocks_for(TWRL_NS, hz)
            .max(clocks_for(TWC_NS, hz).saturating_sub(csrw + rwcs))
            .max(1);
        Self { csrw, rwpw, rwcs }
    }

    /// Whether every phase and the cycle meet the datasheet at `hz`.
    #[inline(always)]
    pub fn meets_datasheet(self, hz: u32) -> bool {
        let [c, p, s] = self.phases();
        c >= clocks_for(TCS_NS, hz)
            && p >= clocks_for(TWRL_NS, hz)
            && s >= clocks_for(TCSH_NS, hz)
            && c + s >= clocks_for(TWRH_NS, hz)
            && self.clocks() >= clocks_for(TWC_NS, hz)
    }

    /// This firmware's default: stock's own timing where it meets the
    /// datasheet, otherwise each phase the longer of stock's and the
    /// datasheet's. Never faster than stock, never under the datasheet.
    #[inline(always)]
    pub fn safe(hz: u32) -> Self {
        let stock = Self::stock(hz);
        if stock.meets_datasheet(hz) {
            return stock;
        }
        let floor = Self::datasheet(hz);
        let [c, p, s] = stock.phases();
        Self {
            csrw: c.max(floor.csrw),
            rwpw: p.max(floor.rwpw),
            rwcs: s.max(floor.rwcs),
        }
    }

    /// The build's choice: [`Timing::safe`], or with the `fast-panel`
    /// feature [`Timing::datasheet`].
    #[inline(always)]
    pub fn for_clock(hz: u32) -> Self {
        if cfg!(feature = "fast-panel") {
            Self::datasheet(hz)
        } else {
            Self::safe(hz)
        }
    }

    #[inline(always)]
    fn phases(self) -> [u32; 3] {
        [self.csrw.max(1), self.rwpw.max(1), self.rwcs.max(1)]
    }

    /// VOP clocks per bus write.
    #[inline(always)]
    pub fn clocks(self) -> u32 {
        self.phases().iter().sum()
    }

    pub fn word(self) -> u32 {
        self.csrw << 12 | self.rwpw << 5 | self.rwcs
    }
}

/// Stock's VOP channel: control word (32-bit transfers in bursts of 16,
/// source incrementing, destination fixed, memory to peripheral, source on
/// AHB master 2, no interrupt) and configuration (priority 0, software
/// source handshake; request line 14 for the destination).
const DMA_CONTROL: u32 = 0x0210_D924;
const DMA_CONFIG: u32 = 0x0000_0800;
const DMA_CONFIG_HI: u32 = 0x0000_7007;
const CHANNEL: u32 = 1;
const WRITE_ENABLE: u32 = CHANNEL << 8;
/// The block-size field's limit, as for the audio channel.
pub const MAX_WORDS: u32 = crate::dma::MAX_BLOCK_WORDS;
/// Polls of [`Panel::idle`]: at a few cycles each, over 10 ms even at
/// 200 MHz, against 1.2 ms for the largest transfer at the slowest timing.
pub const IDLE_POLLS: u32 = 200_000;
/// Polls after the channel when the status tells nothing: about 5 us at
/// 200 MHz, and 64 bytes take the bus 4.4 us.
#[cfg(feature = "city")]
const REST_POLLS: u32 = 200;
/// Whether `VOP.STATUS` was found to tell nothing.
#[cfg(feature = "city")]
static DEAF: AtomicBool = AtomicBool::new(false);

/// Whether [`Panel::idle`] gave up on `VOP.STATUS`: worth to know of a player.
#[cfg(feature = "city")]
pub fn deaf() -> bool {
    DEAF.load(Ordering::Relaxed)
}

/// The panel after [`Panel::start`]. Copied only so that the guard
/// (device `guard`) can put it to sleep before a reset.
#[derive(Clone, Copy)]
pub struct Panel(());

/// A panel out of reset that has not had [`INIT`] yet.
#[must_use]
pub struct Reset(());

impl Reset {
    /// Sends stock's bypass and [`INIT`], with the datasheet's waits.
    pub fn init(self, bus: &mut impl Bus) -> Panel {
        bus.write(vop::CON, BYPASS);
        let panel = Panel(());
        for command in INIT {
            panel.command(bus, command.code, command.params);
            if command.delay_ms > 0 {
                wait_at_least(bus, command.delay_ms);
            }
        }
        split(bus, SPLIT_TWO);
        panel
    }
}

impl Panel {
    /// Sets the bus timing, puts the bus pins on the VOP, gives the panel
    /// one reset pulse and sends [`INIT`], with the datasheet's waits.
    /// Stock resets first and again after the pins (three pulses in all);
    /// here the one pulse comes once the bus is driven, as stock's last.
    pub fn start(bus: &mut impl Bus, timing: Timing) -> Self {
        let reset = Self::reset(bus, timing);
        wait_at_least(bus, RESET_CANCEL_MS);
        reset.init(bus)
    }

    /// [`Panel::start`] up to the reset's release. The caller waits at least
    /// [`RESET_CANCEL_MS`] plus a tick, doing other work, and then calls
    /// [`Reset::init`].
    pub fn reset(bus: &mut impl Bus, timing: Timing) -> Reset {
        bus.write(vop::TIMING, timing.word());
        gpio::mux(bus, PANEL_READ, Function::Gpio);
        gpio::direction(bus, PANEL_READ, Direction::Out);
        gpio::drive(bus, PANEL_READ, Level::High);
        for index in FIRST_BUS_PIN..=LAST_BUS_PIN {
            gpio::mux(bus, Pin::new(0, index), Function::Alt1);
        }
        gpio::mux(bus, PANEL_SELECT, Function::Alt1);

        gpio::mux(bus, PANEL_RESET, Function::Gpio);
        gpio::direction(bus, PANEL_RESET, Direction::Out);
        gpio::drive(bus, PANEL_RESET, Level::Low);
        wait_at_least(bus, RESET_LOW_MS);
        gpio::drive(bus, PANEL_RESET, Level::High);
        Reset(())
    }

    /// Waits until DMA channel 0 and the VOP have finished. Stock never
    /// reads `VOP.STATUS`, so in case the hardware's differs from the TRM's
    /// the wait gives up after [`IDLE_POLLS`] and goes on as stock would.
    ///
    /// With `city` it gives up once. If the channel had finished by then, the
    /// status means something else on this player and is not asked again: each
    /// wait then ends [`REST_POLLS`] after the channel, by when the VOP has
    /// put its last words on the bus.
    pub fn idle(&self, bus: &mut impl Bus) {
        for _ in 0..IDLE_POLLS {
            if !self.busy(bus) {
                #[cfg(feature = "city")]
                if DEAF.load(Ordering::Relaxed) {
                    for _ in 0..REST_POLLS {
                        bus.read(vop::STATUS);
                    }
                }
                return;
            }
        }
        #[cfg(feature = "city")]
        if bus.read(dmac::CH_EN) & CHANNEL == 0 {
            DEAF.store(true, Ordering::Relaxed);
        }
    }

    /// Waits for the bus to go idle, then times it for a system core at
    /// `hz`: around a clock change, as stock (0x03053e50).
    pub fn retime(&self, bus: &mut impl Bus, hz: u32) {
        self.idle(bus);
        bus.write(vop::TIMING, Timing::for_clock(hz).word());
    }

    /// Whether a transfer is still moving: the channel enabled, or the VOP
    /// still putting bytes on the bus.
    pub fn busy(&self, bus: &mut impl Bus) -> bool {
        #[cfg(feature = "city")]
        if DEAF.load(Ordering::Relaxed) {
            return bus.read(dmac::CH_EN) & CHANNEL != 0;
        }
        bus.read(dmac::CH_EN) & CHANNEL != 0
            || bus.read(vop::STATUS) & vop::STATUS_WORKING.mask() != 0
    }

    /// One command and its parameter bytes. The VOP must be idle.
    pub fn command(&self, bus: &mut impl Bus, code: u8, params: &[u8]) {
        bus.write(vop::CMD, code.into());
        for &byte in params {
            bus.write(vop::DATA, byte.into());
        }
    }

    /// Stock's SetWindow: column and row address, then memory write, with
    /// the VOP left on its FIFO with two bytes a word. The VOP must be idle.
    pub fn window(&self, bus: &mut impl Bus, x0: u16, y0: u16, x1: u16, y1: u16) {
        bus.write(vop::CON, BYPASS);
        let [a, b] = [x0, x1].map(u16::to_be_bytes);
        self.command(bus, COLUMNS, &[a[0], a[1], b[0], b[1]]);
        let [a, b] = [y0, y1].map(u16::to_be_bytes);
        self.command(bus, ROWS, &[a[0], a[1], b[0], b[1]]);
        bus.write(vop::CMD, MEMORY_WRITE.into());
        bus.write(vop::CON, SPLIT_TWO << 1);
    }

    /// Fills a rectangle with one RGB565 colour. The rectangle must fit.
    pub fn fill(&self, bus: &mut impl Bus, x: u16, y: u16, width: u16, height: u16, colour: u16) {
        let count = usize::from(width) * usize::from(height);
        self.draw(
            bus,
            x,
            y,
            width,
            height,
            core::iter::repeat_n(colour, count),
        );
    }

    /// Writes RGB565 pixels into a rectangle from the CPU, row by row from
    /// its top left. The rectangle must fit; `pixels` should cover it.
    pub fn draw(
        &self,
        bus: &mut impl Bus,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        pixels: impl IntoIterator<Item = u16>,
    ) {
        self.open(bus, x, y, width, height);
        for colour in pixels {
            bus.write(vop::DATA, colour.into());
        }
    }

    /// Starts DMA of a rectangle's pixels, rows packed one after another,
    /// from `address`; returns at once. The memory must stay as it is until
    /// [`Panel::idle`]. `address` is word-aligned and the pixel count even.
    pub fn send(&self, bus: &mut impl Bus, x: u16, y: u16, width: u16, height: u16, address: u32) {
        let count = u32::from(width) * u32::from(height);
        assert!(address & 3 == 0 && count % 2 == 0 && count / 2 <= MAX_WORDS);
        self.open(bus, x, y, width, height);
        split(bus, SPLIT_FOUR);
        // The pixels' stores come before the channel's start.
        #[cfg(not(feature = "city"))]
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        #[cfg(feature = "city")]
        core::sync::atomic::fence(Ordering::SeqCst);
        start_dma(bus, address, count / 2);
    }

    fn open(&self, bus: &mut impl Bus, x: u16, y: u16, width: u16, height: u16) {
        assert!(width > 0 && height > 0 && x + width <= WIDTH && y + height <= HEIGHT);
        self.idle(bus);
        self.window(bus, x, y, x + width - 1, y + height - 1);
    }

    /// Stock's Standby (module 4, 0x0307c7b8): display off and sleep in,
    /// then the 5 ms the panel needs before power goes.
    pub fn sleep(&self, bus: &mut impl Bus) {
        self.idle(bus);
        bus.write(vop::CON, BYPASS);
        bus.write(vop::CMD, DISPLAY_OFF.into());
        bus.write(vop::CMD, SLEEP_IN.into());
        split(bus, SPLIT_TWO);
        bus.delay_ms(5);
    }

    /// Out of [`Panel::sleep`] (unit 4p): sleep out, the datasheet's wait,
    /// display on. The panel's memory kept its pixels through the sleep.
    pub fn wake(&self, bus: &mut impl Bus) {
        self.idle(bus);
        bus.write(vop::CON, BYPASS);
        bus.write(vop::CMD, SLEEP_OUT.into());
        wait_at_least(bus, SLEEP_OUT_MS);
        bus.write(vop::CMD, DISPLAY_ON.into());
        split(bus, SPLIT_TWO);
    }

    /// [`Panel::sleep`], `awake_ms` at least after [`Panel::start`] or [`Panel::wake`]
    /// returned, held back until [`SLEEP_IN_AFTER_MS`] have passed.
    pub fn sleep_after(&self, bus: &mut impl Bus, awake_ms: u32) {
        if awake_ms < SLEEP_IN_AFTER_MS {
            wait_at_least(bus, SLEEP_IN_AFTER_MS - awake_ms);
        }
        self.sleep(bus);
    }
}

/// Stock's SetSplit (0x0306d2a0).
fn split(bus: &mut impl Bus, mode: u32) {
    bus.modify(vop::CON, |con| {
        con & !vop::CON_SPLIT.mask() | vop::CON_SPLIT.bits(mode)
    });
}

/// Stock's DmaStart (0x0305ff74) for channel 0 in its no-callback form,
/// with the VOP config: one block of `words` from `address` to `VOP.DATA`.
pub fn start_dma(bus: &mut impl Bus, address: u32, words: u32) {
    bus.read(dmac::CH_EN);
    bus.read(dmac::CH_EN_HI);
    bus.write(dmac::CLEAR_TFR, CHANNEL);
    bus.write(dmac::CLEAR_TFR_HI, 0);
    bus.write(dmac::MASK_TFR, WRITE_ENABLE);
    bus.write(dmac::MASK_TFR_HI, 0);
    bus.write(dmac::SAR0, address);
    bus.write(dmac::SAR0_HI, 0);
    bus.write(dmac::DAR0, vop::DATA.address());
    bus.write(dmac::DAR0_HI, 0);
    bus.write(dmac::CFG0, DMA_CONFIG);
    bus.write(dmac::CFG0_HI, DMA_CONFIG_HI);
    bus.write(dmac::CTL0, DMA_CONTROL);
    bus.write(dmac::CTL0_HI, words);
    bus.write(dmac::LLP0, 0);
    bus.write(dmac::LLP0_HI, 0);
    bus.write(dmac::DMA_CFG, 1);
    bus.write(dmac::DMA_CFG_HI, 0);
    let enabled = bus.read(dmac::CH_EN);
    let enabled_hi = bus.read(dmac::CH_EN_HI);
    bus.write(dmac::CH_EN, enabled | WRITE_ENABLE | CHANNEL);
    bus.write(dmac::CH_EN_HI, enabled_hi);
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLOCKS: [u32; 8] = [
        24_000_000,
        48_000_000,
        96_000_000,
        100_000_000,
        150_000_000,
        200_000_000,
        205_714_285,
        300_000_000,
    ];

    fn ns(clocks: u32, hz: u32) -> f64 {
        f64::from(clocks) * 1e9 / f64::from(hz)
    }

    #[test]
    fn every_choice_meets_the_datasheet() {
        for hz in CLOCKS {
            for t in [
                Timing::datasheet(hz),
                Timing::safe(hz),
                Timing::for_clock(hz),
            ] {
                let [c, p, s] = t.phases();
                assert!(ns(c, hz) >= 15.0 && ns(p, hz) >= 15.0 && ns(s, hz) >= 10.0);
                assert!(
                    ns(c + s, hz) >= 15.0 && ns(t.clocks(), hz) >= 66.0,
                    "{t:?} at {hz}"
                );
                assert!(t.meets_datasheet(hz));
            }
        }
    }

    #[test]
    fn the_default_is_never_faster_than_stock() {
        for hz in CLOCKS {
            let (stock, safe) = (Timing::stock(hz), Timing::safe(hz));
            assert!(safe.clocks() >= stock.clocks());
            assert!(Timing::datasheet(hz).clocks() <= safe.clocks());
        }
        // At the crystal stock already meets the datasheet and is kept.
        assert_eq!(Timing::safe(24_000_000), Timing::stock(24_000_000));
        // At 200 MHz stock's 50 ns cycle is under the 66 ns limit.
        assert_eq!(Timing::stock(200_000_000).clocks(), 10);
        assert_eq!(Timing::safe(200_000_000).clocks(), 15);
        assert_eq!(Timing::datasheet(200_000_000).clocks(), 14);
        // At the lossless profile's 205.7 MHz: stock 10 clocks, 48.6 ns;
        // this 14, 68.1 ns.
        assert_eq!(Timing::stock(205_714_285).clocks(), 10);
        assert_eq!(Timing::safe(205_714_285).clocks(), 14);
    }
}
