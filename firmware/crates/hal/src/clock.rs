//! Clock gates, resets, both cores' clocks and the SysTick time base.
//!
//! Stock sets the core clocks in module 0, which this image replaces, so
//! nothing else sets them: the cores start on the TRM's reset clocks,
//! 12 MHz for core 0. Boot [`apply`]s [`LOSSLESS`] before any driver that
//! times itself from a clock, and every such driver takes its rate from
//! the [`Clocks`] that returns, as stock's take theirs from its clock
//! record (0x030064e0).

use neo_hal_regs::{Bus, Reg, cru, grf, masked_write, scb, syst};
use neo_link::{Codec, Format};

pub const CRYSTAL_HZ: u32 = 24_000_000;

/// A CRU clock gate or reset line, numbered as stock numbers them: register
/// `id / 16`, bit `id % 16`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line(pub u8);

/// PWM0's clock gate and reset (stock 0x03061078).
pub const PWM0_GATE: Line = Line(0x90);
pub const PWM0_RESET: Line = Line(0x17);
/// I2C0's clock gate and reset (stock bus select 0x0306021c).
pub const I2C0_GATE: Line = Line(0x83);
pub const I2C0_RESET: Line = Line(0x1A);
/// The I2S1 path's clock gates, in stock's order (0x03055dcc), and its reset.
pub const I2S1_GATES: [Line; 2] = [Line(0x0E), Line(0x96)];
pub const I2S1_BUS_GATES: [Line; 4] = [Line(0x10), Line(0x12), Line(0x13), Line(0x82)];
pub const I2S1_RESET: Line = Line(0x04);

/// The clock gates at boot, one word a register (write enables in the high
/// half, a set bit is off). Stock's own words (module 1, 0x0307d442): they
/// stop the clocks of what the player does not use, and of what a driver
/// opens when it starts. Stock also stops core 1's memories, its bus and
/// the mailbox there and opens them before each decoder (0x0306ccdc);
/// here those stay open, so their write enables are left out.
const BOOT_GATES: [u32; 10] = [
    0x7FFB_1FA0,
    0xFFFF_CF9F,
    0x0007_0007,
    0x0200_0200,
    0x08F0_08F0,
    0x07EF_0606,
    0xFFFF_EC00,
    0xFFFF_4000,
    0xFFFF_FCFE,
    0x01FB_0000,
];

/// Stops every clock the player does not use, before any driver starts.
pub fn stop_unused(bus: &mut impl Bus) {
    let mut at = cru::CLKGATE[0].address();
    for word in &BOOT_GATES {
        bus.write(Reg::at(at), *word);
        at += 4;
    }
}

/// A wait shorter than a millisecond, which [`Bus`] cannot express.
pub trait MicroDelay: Bus {
    /// Waits at least `us` microseconds.
    fn delay_us(&mut self, us: u32);
}

/// Rounds up to whole SysTick milliseconds. Every wait here is a minimum
/// a chip needs, so a longer one is safe.
#[cfg(target_os = "none")]
impl MicroDelay for neo_hal_regs::mmio::Mmio {
    fn delay_us(&mut self, us: u32) {
        self.delay_ms(us.div_ceil(1000));
    }
}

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

/// [`reset`] and then stock's 5 us settling wait: stock's reset helper
/// (0x0305261c) ends in it. Milestone 1's PWM reset predates this and
/// skips the wait.
pub fn reset_settled(bus: &mut impl MicroDelay, line: Line, held: bool) {
    reset(bus, line, held);
    bus.delay_us(5);
}

/// The system PLL in integer mode: 24 MHz / refdiv x fbdiv / postdiv1 /
/// postdiv2. [`Pll::new`] keeps to what stock's divider search tries
/// (0x03051ad0, 0x03051b0c): refdiv 6, 4, 3, 2 or 1 (table 0x0306e1b4),
/// fbdiv 20 to 1,600, each post-divider 1 to 7, and the VCO from 400 MHz
/// to 1.6 GHz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pll {
    refdiv: u32,
    fbdiv: u32,
    postdiv1: u32,
    postdiv2: u32,
}

impl Pll {
    pub const fn new(refdiv: u32, fbdiv: u32, postdiv1: u32, postdiv2: u32) -> Self {
        assert!(matches!(refdiv, 1..=4 | 6) && 20 <= fbdiv && fbdiv <= 1600);
        assert!(1 <= postdiv1 && postdiv1 <= 7 && 1 <= postdiv2 && postdiv2 <= 7);
        let vco = (CRYSTAL_HZ / refdiv) as u64 * fbdiv as u64;
        assert!(400_000_000 <= vco && vco <= 1_600_000_000);
        Self {
            refdiv,
            fbdiv,
            postdiv1,
            postdiv2,
        }
    }

    /// Off: both cores run from the crystal.
    const OFF: Self = Self {
        refdiv: 1,
        fbdiv: 1,
        postdiv1: 1,
        postdiv2: 1,
    };

    #[inline(always)]
    pub const fn hz(self) -> u32 {
        CRYSTAL_HZ / self.refdiv * self.fbdiv / self.postdiv1 / self.postdiv2
    }
}

/// Both cores' clocks as the CRU makes them: the PLL, then one divider
/// for each clock (TRM 3.7.2). Each divider is 1 to 8; pclk is hclk / 1,
/// 2, 4 or 8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pll: Pll,
    system: u32,
    system_stclk: u32,
    pclk_shift: u32,
    calc: u32,
    calc_stclk: u32,
}

/// The clocks a [`Profile`] gives, in Hz. Stock's clock record
/// (0x030064e0) holds the same six.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clocks {
    pub pll_hz: u32,
    /// The system core, its AHB and the VOP (hclk).
    pub system_hz: u32,
    /// The system core's SysTick reference.
    pub system_stclk_hz: u32,
    /// The APB peripherals: I2C, PWM, the watchdog.
    pub pclk_hz: u32,
    /// Core 1, the calculation core, and its AHB.
    pub calc_hz: u32,
    /// Core 1's SysTick reference.
    pub calc_stclk_hz: u32,
}

/// The CRU words a [`Profile`] implies, write-enable halves included, as
/// [`apply`] writes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockWords {
    pub pll_con0: u32,
    pub pll_con1: u32,
    pub clksel0: u32,
    pub clksel1: u32,
}

impl Profile {
    /// `system`, `system_stclk`, `calc` and `calc_stclk` divide;
    /// `pclk_shift` shifts hclk right.
    pub const fn new(
        pll: Pll,
        system: u32,
        system_stclk: u32,
        pclk_shift: u32,
        calc: u32,
        calc_stclk: u32,
    ) -> Self {
        assert!(1 <= system && system <= 8 && 1 <= system_stclk && system_stclk <= 8);
        assert!(1 <= calc && calc <= 8 && 1 <= calc_stclk && calc_stclk <= 8);
        assert!(pclk_shift <= 3);
        Self {
            pll,
            system,
            system_stclk,
            pclk_shift,
            calc,
            calc_stclk,
        }
    }

    // Inlined, so a caller with a constant profile folds it (unit 4p).
    #[inline(always)]
    pub const fn clocks(self) -> Clocks {
        let pll_hz = self.pll.hz();
        let system_hz = pll_hz / self.system;
        let calc_hz = pll_hz / self.calc;
        Clocks {
            pll_hz,
            system_hz,
            system_stclk_hz: system_hz / self.system_stclk,
            pclk_hz: system_hz >> self.pclk_shift,
            calc_hz,
            calc_stclk_hz: calc_hz / self.calc_stclk,
        }
    }

    /// PLL_CON0 and CLKSEL0 are written whole, which clears the bypass bit
    /// and selects the PLL for both cores; PLL_CON1 sets integer mode.
    #[inline(always)]
    pub const fn words(self) -> ClockWords {
        let pll = self.pll;
        let con1 = cru::PLL_CON1_REFDIV.mask()
            | cru::PLL_CON1_POSTDIV2.mask()
            | cru::PLL_CON1_INTEGER.mask();
        ClockWords {
            pll_con0: masked_write(
                0xFFFF,
                cru::PLL_CON0_FBDIV.bits(pll.fbdiv) | cru::PLL_CON0_POSTDIV1.bits(pll.postdiv1),
            ),
            pll_con1: masked_write(
                con1,
                cru::PLL_CON1_REFDIV.bits(pll.refdiv)
                    | cru::PLL_CON1_POSTDIV2.bits(pll.postdiv2)
                    | cru::PLL_CON1_INTEGER.mask(),
            ),
            clksel0: masked_write(
                0xFFFF,
                cru::CLKSEL0_SYSTEM_DIV.bits(self.system - 1)
                    | cru::CLKSEL0_SYSTEM_STCLK_DIV.bits(self.system_stclk - 1)
                    | cru::CLKSEL0_CALC_STCLK_DIV.bits(self.calc_stclk - 1)
                    | cru::CLKSEL0_CALC_DIV.bits(self.calc - 1),
            ),
            clksel1: masked_write(
                cru::CLKSEL1_PCLK_SHIFT.mask(),
                cru::CLKSEL1_PCLK_SHIFT.bits(self.pclk_shift),
            ),
        }
    }
}

/// What stock runs for every lossless file and at its cap. Its solver
/// (0x03066efc) asks 480 MHz for the PLL and core 1, 200 MHz for the
/// system core and its stclk, and 80 MHz for pclk (clock table rows 19
/// and 35). One PLL cannot give both 200 and 480 MHz, so its apply
/// (0x03066c36) runs the PLL at 1.44 GHz and divides: the system core
/// 205.7 MHz, pclk 51.4 MHz, core 1 480 MHz.
/// `tests/stock/clock_apply.txt` records it.
pub const LOSSLESS: Profile = Profile::new(Pll::new(6, 360, 1, 1), 7, 1, 2, 3, 1);

/// Stock's solver floor (clock table row 1, what it runs with no row
/// asked): the PLL, both cores and the system core's stclk at 96 MHz,
/// pclk 48 MHz. `tests/stock/clock_floor.txt` records stock's change to it
/// from [`LOSSLESS`].
pub const FLOOR: Profile = Profile::new(Pll::new(6, 120, 1, 5), 1, 1, 1, 1, 1);
/// Stock's MP3 row above 128 kbit/s (row 6): the PLL and core 1 at
/// 200 MHz, the system core 100 MHz, pclk 50 MHz (`clock_mp3.txt`).
pub const MP3: Profile = Profile::new(Pll::new(6, 100, 1, 2), 2, 1, 1, 1, 1);
/// Stock's AAC and WMA rows (rows 7 to 13): the PLL and core 1 at
/// 300 MHz, the system core 150 MHz, pclk 75 MHz (`clock_aac.txt`).
pub const AAC: Profile = Profile::new(Pll::new(6, 150, 1, 2), 2, 1, 1, 1, 1);
/// Stock's Ogg rows (14 to 16): the PLL and core 1 at 400 MHz, the system
/// core 100 MHz, pclk 50 MHz (`clock_ogg.txt`).
pub const OGG: Profile = Profile::new(Pll::new(6, 100, 1, 1), 4, 1, 1, 1, 1);

/// The PLL off and everything on the 24 MHz crystal, for a player that is
/// paused with its screen asleep. Stock has the code (0x03051bdc) and no
/// caller of it was found.
pub const REST: Profile = Profile::new(Pll::OFF, 1, 1, 0, 1, 1);

/// [`REST`], then every profile stock's solver gives that this image runs,
/// from the least clock to the most (the two cores' clocks summed): a
/// stream takes the first whose clocks meet what is asked of both cores.
pub const PROFILES: [Profile; 6] = [REST, FLOOR, MP3, AAC, OGG, LOSSLESS];

/// Core 1's cost per channel-sample of a codec's hardest test stream, in
/// instructions, as `core1/harness/emu.py` counts them (unit 4p measured
/// each): `u32::MAX` for the codecs that always get the top profile, since
/// one stream can cost far more than another (APE's extra high level is
/// 978 MIPS at 44.1 kHz, DSD256 106 MIPS whatever the rate published).
pub const fn cost(codec: Codec) -> u32 {
    match codec {
        Codec::Wav => 8,
        Codec::Flac => 140,
        Codec::Alac => 250,
        Codec::Wma => 320,
        Codec::Mp3 => 400,
        Codec::Vorbis => 470,
        Codec::Opus => 500,
        Codec::Aac => 920,
        Codec::Ape | Codec::Dsd => u32::MAX,
    }
}

/// Core 1's cost per channel-sample of one EQ band (emu.py's EQ runs
/// measure 14 to 16).
pub const EQ_BAND_COST: u32 = 16;
/// Core 1's clock over its measured load, in halves: the measured worst
/// case times 2.5. The emulator counts one instruction a cycle; the chip
/// waits on its SRAMs, and decoding comes in bursts the PCM ring evens out.
pub const HEADROOM_HALVES: u32 = 5;

/// The core-1 clock a stream needs: the dearest codec its program
/// carries (`codecs`, a mask of [`Codec::bit`]), at the stream's rate and
/// channels, through filters worth `bands` EQ bands.
pub fn calc_need_hz(codecs: u32, format: Format, bands: u32) -> u32 {
    let mut per = 0;
    for (bit, &cost) in COSTS.iter().enumerate() {
        if codecs >> bit & 1 != 0 {
            per = per.max(cost);
        }
    }
    // Saturating: anything past u32 is past every profile.
    let per = per.saturating_add(EQ_BAND_COST * bands);
    let samples = u32::from(format.channels) * format.rate;
    per.saturating_mul(samples).saturating_mul(HEADROOM_HALVES) / 2
}

/// [`cost`] by codec number.
const COSTS: [u32; Codec::ALL.len()] = {
    let mut costs = [0; Codec::ALL.len()];
    let mut i = 0;
    while i < costs.len() {
        costs[Codec::ALL[i] as usize] = cost(Codec::ALL[i]);
        i += 1;
    }
    costs
};

/// Each of [`PROFILES`]' core-1 clock.
const CALC_HZ: [u32; PROFILES.len()] = {
    let mut hz = [0; PROFILES.len()];
    let mut i = 0;
    while i < hz.len() {
        hz[i] = PROFILES[i].clocks().calc_hz;
        // Only the last runs the system core at stock's top clock.
        assert!(
            (PROFILES[i].clocks().system_hz >= LOSSLESS.clocks().system_hz)
                == (i == PROFILES.len() - 1)
        );
        i += 1;
    }
    hz
};

/// The index in [`PROFILES`] of the first from `least` whose core 1 runs
/// at `calc_hz` or more; the last when none does.
pub fn pick(least: usize, calc_hz: u32) -> usize {
    (least..PROFILES.len() - 1)
        .find(|&i| CALC_HZ[i] >= calc_hz)
        .unwrap_or(PROFILES.len() - 1)
}
/// PLL_CON2 while the PLL is reprogrammed, as stock writes it: one
/// output power-down bit, FRAC 0.
const CON2_PROGRAM: u32 = 1 << 27;
/// What stock sets there to switch the PLL's outputs off (0x03051bdc).
const CON2_OFF: u32 = 0x0D00_0000;
/// GRF.INTER_CON0's extra SRAM response cycle (TRM 12.3.1): the system
/// SRAMs' bits, which stock sets from a 180 MHz system core, and
/// HIGHRAM's, from a 300 MHz core 1 (0x03051ce2).
const SYSTEM_RAM_CYCLE: u32 = 0x3040;
const SYSTEM_RAM_CYCLE_HZ: u32 = 180_000_000;
const HIGHRAM_CYCLE: u32 = 0xC000;
const HIGHRAM_CYCLE_HZ: u32 = 300_000_000;
/// Polls of the lock bit before switching anyway, as stock (0x03051d28).
const LOCK_POLLS: u32 = 240_000;

/// Moves both cores to `profile` with stock's register sequence for a PLL
/// above 24 MHz (0x03051c4c): back to the crystal if on the PLL, the PLL
/// reset and reprogrammed, the SRAMs' response cycle set for the new
/// clocks, then once it locks the dividers and the switch. Stock also
/// retimes the VOP in the middle, which here is the panel's
/// (`panel::Timing::stock`), and holds core 1 and the DMA around it;
/// at boot neither runs yet.
#[inline(always)]
pub fn apply(bus: &mut impl Bus, profile: Profile) -> Clocks {
    let clocks = profile.clocks();
    let words = profile.words();
    let on_pll = cru::MODE_ON_PLL.mask();
    if bus.read(cru::MODE) & on_pll != 0 {
        bus.write(cru::MODE, masked_write(on_pll, 0));
        bus.write(cru::CLKSEL0, masked_write(0xFFFF, 0));
        bus.write(
            cru::CLKSEL1,
            masked_write(cru::CLKSEL1_PCLK_SHIFT.mask(), 0),
        );
    }
    let reset = cru::PLL_CON1_RESET_MODE.mask();
    let down = cru::PLL_CON1_POWER_DOWN.mask();
    if clocks.pll_hz == CRYSTAL_HZ {
        // Stock 0x03051bdc: the PLL's outputs and the PLL off, and no
        // extra SRAM cycle.
        bus.modify(cru::PLL_CON2, |con2| con2 | CON2_OFF);
        bus.write(cru::PLL_CON1, masked_write(down, down));
        bus.write(grf::INTER_CON0, masked_write(SYSTEM_RAM_CYCLE, 0));
        bus.write(grf::INTER_CON0, masked_write(HIGHRAM_CYCLE, 0));
        return clocks;
    }
    bus.write(cru::PLL_CON1, masked_write(reset, reset));
    bus.write(cru::PLL_CON1, masked_write(down, down));
    bus.write(cru::PLL_CON2, CON2_PROGRAM);
    bus.write(cru::PLL_CON0, words.pll_con0);
    bus.write(cru::PLL_CON1, words.pll_con1);
    bus.modify(cru::PLL_CON2, |con2| {
        con2 & cru::PLL_CON2_POWER_DOWNS.mask()
    });
    bus.write(cru::PLL_CON1, masked_write(down, 0));
    let cycle =
        |hz: u32, from: u32, bits: u32| masked_write(bits, if hz >= from { bits } else { 0 });
    let system = cycle(clocks.system_hz, SYSTEM_RAM_CYCLE_HZ, SYSTEM_RAM_CYCLE);
    bus.write(grf::INTER_CON0, system);
    bus.write(
        grf::INTER_CON0,
        cycle(clocks.calc_hz, HIGHRAM_CYCLE_HZ, HIGHRAM_CYCLE),
    );
    for _ in 0..LOCK_POLLS {
        settle();
        if bus.read(cru::PLL_CON1) & cru::PLL_CON1_LOCK.mask() != 0 {
            break;
        }
    }
    bus.write(cru::CLKSEL0, words.clksel0);
    settle();
    bus.write(cru::CLKSEL1, words.clksel1);
    settle();
    bus.write(cru::MODE, masked_write(on_pll, on_pll));
    clocks
}

/// Stock's shortest wait (0x03056bcc with 1): two turns of a loop. Not
/// `spin_loop`, whose `yield` the emulator stops at, as at `halt`.
fn settle() {
    for turn in 0..2u32 {
        core::hint::black_box(turn);
    }
}

/// Starts SysTick on the system core's clock with a 1 ms period.
/// COUNTFLAG then times `Bus::delay_ms`, and the tick wakes `wfi` even
/// with interrupts masked, so no handler is needed.
pub fn start_tick(bus: &mut impl Bus, system_hz: u32) {
    bus.write(syst::CSR, 0);
    bus.write(syst::RVR, system_hz / 1000 - 1);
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
    use neo_hal_regs::Reg;
    use neo_hal_regs::fake::{Event, Recorder};
    use std::vec::Vec;

    /// A recorder whose PLL reports lock, as the PLL does once powered.
    #[derive(Default)]
    struct Locking(Recorder);

    impl Bus for Locking {
        fn read(&mut self, reg: Reg) -> u32 {
            if reg == cru::PLL_CON1 {
                self.0.set(reg, self.0.get(reg) | cru::PLL_CON1_LOCK.mask());
            }
            self.0.read(reg)
        }
        fn write(&mut self, reg: Reg, value: u32) {
            self.0.write(reg, value)
        }
        fn delay_ms(&mut self, ms: u32) {
            self.0.delay_ms(ms)
        }
    }

    #[test]
    fn lossless_is_stocks_clock_record() {
        // Stock's record after its solver ran for a FLAC (0x030064e0).
        assert_eq!(
            LOSSLESS.clocks(),
            Clocks {
                pll_hz: 1_440_000_000,
                system_hz: 205_714_285,
                system_stclk_hz: 205_714_285,
                pclk_hz: 51_428_571,
                calc_hz: 480_000_000,
                calc_stclk_hz: 480_000_000,
            }
        );
        assert_eq!(
            LOSSLESS.words(),
            ClockWords {
                pll_con0: 0xFFFF_1168,
                pll_con1: 0x11FF_1046,
                clksel0: 0xFFFF_2006,
                clksel1: 0x0300_0200,
            }
        );
    }

    #[test]
    fn a_slower_profile_drops_the_response_cycles() {
        // 600 MHz / 6 and / 3: under both thresholds.
        let slow = Profile::new(Pll::new(4, 100, 1, 1), 6, 1, 1, 3, 1);
        let mut bus = Locking::default();
        let clocks = apply(&mut bus, slow);
        assert_eq!(
            (clocks.system_hz, clocks.calc_hz),
            (100_000_000, 200_000_000)
        );
        let grf: Vec<u32> = bus
            .0
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Write(reg, value) if *reg == grf::INTER_CON0 => Some(*value),
                _ => None,
            })
            .collect();
        assert_eq!(grf, [0x3040_0000, 0xC000_0000]);
    }

    #[test]
    fn leaves_the_pll_before_reprogramming_it() {
        let mut bus = Locking::default();
        bus.0.set(cru::MODE, 1);
        apply(&mut bus, LOSSLESS);
        assert_eq!(
            bus.0.events[..4],
            [
                Event::Read(cru::MODE, 1),
                Event::Write(cru::MODE, 0x0001_0000),
                Event::Write(cru::CLKSEL0, 0xFFFF_0000),
                Event::Write(cru::CLKSEL1, 0x0300_0000),
            ]
        );
    }

    fn format(rate: u32, channels: u8, bits: u8) -> Format {
        Format {
            rate,
            channels,
            bits,
        }
    }

    #[test]
    fn profiles_run_from_the_least_clock_to_the_most() {
        let sums: Vec<u32> = PROFILES
            .iter()
            .map(|p| p.clocks().system_hz / 1000 + p.clocks().calc_hz / 1000)
            .collect();
        assert!(sums.windows(2).all(|w| w[0] < w[1]), "{sums:?}");
        assert_eq!(PROFILES.last(), Some(&LOSSLESS));
    }

    #[test]
    fn core_1_gets_its_worst_case_with_headroom() {
        let mp3 = Codec::Mp3.bit();
        let flac = Codec::Flac.bit();
        // 400 x 2 x 44,100 x 2.5: 88.2 MHz.
        assert_eq!(calc_need_hz(mp3, format(44_100, 2, 16), 0), 88_200_000);
        assert_eq!(PROFILES[pick(1, 88_200_000)], FLOOR);
        assert_eq!(
            PROFILES[pick(1, calc_need_hz(flac, format(44_100, 2, 16), 0))],
            FLOOR
        );
        // 192 kHz FLAC: 134 MHz; with 31 bands at 96 kHz, 305 MHz.
        assert_eq!(
            PROFILES[pick(1, calc_need_hz(flac, format(192_000, 2, 24), 0))],
            MP3
        );
        assert_eq!(
            PROFILES[pick(1, calc_need_hz(flac, format(96_000, 2, 24), 31))],
            OGG
        );
        // 192 kHz FLAC with 31 bands: 610 MHz, past every profile.
        assert_eq!(
            PROFILES[pick(1, calc_need_hz(flac, format(192_000, 2, 24), 31))],
            LOSSLESS
        );
        // HE-AAC at 48 kHz: 221 MHz, stock's own AAC row.
        let mp4 = Codec::Aac.bit() | Codec::Alac.bit();
        assert_eq!(
            PROFILES[pick(1, calc_need_hz(mp4, format(48_000, 2, 16), 0))],
            AAC
        );
        for top in [Codec::Ape, Codec::Dsd] {
            let need = calc_need_hz(top.bit(), format(44_100, 2, 16), 0);
            assert_eq!(PROFILES[pick(1, need)], LOSSLESS);
        }
        assert_eq!(PROFILES[pick(1, 0)], FLOOR);
        assert_eq!(PROFILES[pick(PROFILES.len() - 1, 0)], LOSSLESS);
        assert_eq!(PROFILES[pick(0, 0)], REST);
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
