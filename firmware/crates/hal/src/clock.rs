//! Clock gates, resets, the boot clock and the SysTick time base.
//!
//! Milestone 1 keeps the clocks the loader left. It reads them back to time
//! delays and the backlight PWM, as NeoPod does on the same hardware
//! (`board/clock_switch.c`, `logic/pll.c`).

use neo_hal_regs::{Bus, cru, masked_write, scb, syst};

const CRYSTAL_HZ: u32 = 24_000_000;

/// A CRU clock gate or reset line, numbered as stock numbers them: register
/// `id / 16`, bit `id % 16`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line(pub u8);

/// PWM0's clock gate and reset (stock 0x03061078).
pub const PWM0_GATE: Line = Line(0x90);
pub const PWM0_RESET: Line = Line(0x17);

impl Line {
    fn split(self) -> (usize, u32) {
        ((self.0 / 16) as usize, 1 << (self.0 % 16))
    }
}

/// Opens or closes a clock gate (stock 0x030525ac). Gate bits mean "off".
/// Stock handles gate register 7 with a read-modify-write; no line here
/// uses it, so it is refused rather than guessed.
pub fn gate(bus: &mut impl Bus, line: Line, clock_on: bool) {
    let (index, bit) = line.split();
    assert!(
        index != 7,
        "gate register 7 needs stock's read-modify-write"
    );
    bus.write(
        cru::CLKGATE[index],
        masked_write(bit, if clock_on { 0 } else { bit }),
    );
}

/// Holds or releases a reset line (stock 0x0305261c).
pub fn reset(bus: &mut impl Bus, line: Line, held: bool) {
    let (index, bit) = line.split();
    bus.write(
        cru::SOFTRST[index],
        masked_write(bit, if held { bit } else { 0 }),
    );
}

/// The CRU words that set the core and peripheral clocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockWords {
    pub mode: u32,
    pub clksel0: u32,
    pub clksel1: u32,
    pub pll_con0: u32,
    pub pll_con1: u32,
}

impl ClockWords {
    pub fn read(bus: &mut impl Bus) -> Self {
        Self {
            mode: bus.read(cru::MODE),
            clksel0: bus.read(cru::CLKSEL0),
            clksel1: bus.read(cru::CLKSEL1),
            pll_con0: bus.read(cru::PLL_CON0),
            pll_con1: bus.read(cru::PLL_CON1),
        }
    }

    /// The core clock, or `None` when the words do not describe one this
    /// SoC can run (a zero divider, or outside 1 to 400 MHz).
    pub fn core_hz(&self) -> Option<u32> {
        let hz = if cru::MODE_ON_PLL.get(self.mode) == 0 {
            CRYSTAL_HZ / (cru::MODE_CRYSTAL_DIV.get(self.mode) + 1)
        } else {
            let fbdiv = cru::PLL_CON0_FBDIV.get(self.pll_con0) as u64;
            let refdiv = cru::PLL_CON1_REFDIV.get(self.pll_con1) as u64;
            let post1 = cru::PLL_CON0_POSTDIV1.get(self.pll_con0) as u64;
            let post2 = cru::PLL_CON1_POSTDIV2.get(self.pll_con1) as u64;
            if refdiv == 0 || post1 == 0 || post2 == 0 {
                return None;
            }
            let pll = CRYSTAL_HZ as u64 * fbdiv / refdiv / post1 / post2;
            u32::try_from(pll / (cru::CLKSEL0_CORE_DIV.get(self.clksel0) as u64 + 1)).ok()?
        };
        (1_000_000..=400_000_000).contains(&hz).then_some(hz)
    }
}

/// The clocks a driver needs, decoded once at boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clocks {
    pub core_hz: u32,
    pub pclk_hz: u32,
}

impl Clocks {
    /// Unknown words fall back to the 24 MHz crystal, NeoPod's choice: too
    /// long a delay is safe, too short a panel reset is not.
    pub fn from_words(words: ClockWords) -> Self {
        let core_hz = words.core_hz().unwrap_or(CRYSTAL_HZ);
        Self {
            core_hz,
            pclk_hz: core_hz >> cru::CLKSEL1_PCLK_SHIFT.get(words.clksel1),
        }
    }
}

/// Starts SysTick on the core clock with a 1 ms period. COUNTFLAG then times
/// `Bus::delay_ms`, and the tick wakes `wfi` even with interrupts masked, so
/// no handler is needed.
pub fn start_tick(bus: &mut impl Bus, core_hz: u32) {
    bus.write(syst::CSR, 0);
    bus.write(syst::RVR, core_hz / 1000 - 1);
    bus.write(syst::CVR, 0);
    bus.write(scb::ICSR, scb::ICSR_PENDSTCLR.mask());
    bus.write(
        syst::CSR,
        syst::CSR_ENABLE.mask() | syst::CSR_TICKINT.mask() | syst::CSR_CLKSOURCE.mask(),
    );
}

/// Clears a pending tick so the next `wfi` waits for the next one.
pub fn clear_tick(bus: &mut impl Bus) {
    bus.write(scb::ICSR, scb::ICSR_PENDSTCLR.mask());
}

#[cfg(test)]
mod tests {
    use super::*;
    use neo_hal_regs::fake::{Event, Recorder};

    fn words(mode: u32, clksel0: u32, con0: u32, con1: u32) -> ClockWords {
        ClockWords {
            mode,
            clksel0,
            clksel1: 1 << 8,
            pll_con0: con0,
            pll_con1: con1,
        }
    }

    #[test]
    fn decodes_the_crystal_and_the_pll() {
        assert_eq!(words(0, 0, 0, 0).core_hz(), Some(24_000_000));
        assert_eq!(words(1 << 8, 0, 0, 0).core_hz(), Some(12_000_000));
        // NeoPod's 96 and 200 MHz rows: refdiv 6, fbdiv 120 or 100, postdivs 1 and 5 or 2.
        assert_eq!(
            words(1, 0, 1 << 12 | 120, 5 << 6 | 6).core_hz(),
            Some(96_000_000)
        );
        assert_eq!(
            words(1, 1, 1 << 12 | 100, 2 << 6 | 6).core_hz(),
            Some(100_000_000)
        );
        assert_eq!(words(1, 0, 0, 0).core_hz(), None);
        let clocks = Clocks::from_words(words(1, 0, 1 << 12 | 120, 5 << 6 | 6));
        assert_eq!(
            clocks,
            Clocks {
                core_hz: 96_000_000,
                pclk_hz: 48_000_000
            }
        );
        assert_eq!(Clocks::from_words(words(1, 0, 0, 0)).core_hz, 24_000_000);
    }

    #[test]
    fn gates_and_resets_match_stock_words() {
        let mut bus = Recorder::new();
        gate(&mut bus, PWM0_GATE, true);
        reset(&mut bus, PWM0_RESET, true);
        gate(&mut bus, PWM0_GATE, false);
        assert_eq!(
            bus.events,
            [
                Event::Write(cru::CLKGATE[9], 0x0001_0000),
                Event::Write(cru::SOFTRST[1], 0x0080_0080),
                Event::Write(cru::CLKGATE[9], 0x0001_0001),
            ]
        );
    }
}
