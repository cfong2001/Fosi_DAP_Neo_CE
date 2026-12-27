//! The Cirrus CS43198 DAC: power-up, volume, mute, filter, sample rate and
//! power-down, over I2C0 at address byte 0x66.
//!
//! Every sequence is a stock routine step for step, recorded under
//! emulation and compared in `tests/stock_oracle.rs`:
//! [`POWER_UP`] is the playback overlay's DAC open (module 33,
//! 0x03089e5c..0x03089ef4, which calls DAC start 0x03051a46 and its init
//! 0x0305175e), [`set_volume`] is 0x03060efa, [`set_filter`] 0x03060e92,
//! [`set_rate`] 0x03060d9c and [`POWER_DOWN`] the overlay's close
//! (0x0308a94e..0x0308a9ce, which calls 0x03051736). Register meanings are
//! in ref/analysis/dac_audio_path.md and ref/analysis/dac_init_table.txt.
//!
//! [`POWER_UP`] writes PCM path signal control 0x090003 = 0xAC and class H
//! control 0x0B0000 = 0x1F, as stock's executed init does
//! (`tests/stock/dac_power_up.txt`). The 73-pair table at 0x0306ddac
//! (ref/analysis/dac_init_table.txt) lists 0xA8 and 0x1E, the datasheet's
//! defaults, but only 0x03051718 reads it and nothing calls that routine.
//! 0xAC adds PCM_AMUTEBEQA (auto-mute only when both channels are silent);
//! 0x1F adds EXT_VCPFILT, the external VCP_FILT supply the amplifier
//! enable brings up, which the datasheet wants 8 ms after the bit (stock
//! waits 80 ms). DESIGN.md, "Audio output", has the detail.
//!
//! Two differences from stock. Stock kicks the watchdog (0x030611e0)
//! between the reset pulse and DAC start; this firmware never starts the
//! watchdog, so it leaves that out. Stock gives up on the DAC for good
//! after two failed transfers (patches/dac_fix); here each call returns the
//! first failure and the next call tries again.

use neo_hal_regs::Bus;

use crate::board::{self, AMP_ENABLE, DAC_ENABLE_B, DAC_MUTE, DAC_RESET};
use crate::clock::MicroDelay;
use crate::gpio::{Direction::Out, Function::Gpio, Level::High, Level::Low};
use crate::i2c;
use crate::i2s::Rate;

/// The address byte on the wire (7-bit address 0x33), hard-coded in stock
/// dac_write and dac_read.
pub const ADDRESS: u8 = 0x66;
/// The register map's auto-increment byte, sent after the 24-bit map.
const INCREMENT: u8 = 0x01;
/// The two PCM volume registers, channel B then A. 0xFF mutes.
pub const VOLUME_B: u32 = 0x09_0001;
pub const VOLUME_A: u32 = 0x09_0002;
pub const FILTER: u32 = 0x09_0000;
/// Analog output control 1 (DS1156F2 7.5.1): OUT_FS and +1dB_EN, which
/// "must only be updated when PDN_HP is set".
pub const GAIN: u32 = 0x08_0000;
/// Power down control (7.1.10) and its PDN_HP bit: the outputs off.
pub const POWER: u32 = 0x02_0000;
pub const PDN_HP: u8 = 0x10;
/// PCM path signal control 1 (DS1156F2 7.5.5).
const SIGNAL: u32 = 0x09_0003;
/// Stock's value: ramp down on a filter change, soft ramp, auto-mute
/// when both channels are silent.
const SIGNAL_PLAYING: u8 = 0xAC;
/// PCM_SZC bits 5:4: soft ramp moves about 1 dB/ms (4.2.1), so a mute
/// from -35 dB would take 90 ms; 00 changes at once.
const SIGNAL_SOFT: u8 = 0x30;
const SIGNAL_MUTE: u8 = 0x03;
const RATE: u32 = 0x01_000B;
const MUTED: u8 = 0xFF;

/// One step of a stock DAC routine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// A stock GPIO helper call on a DAC pin.
    Pin(board::Step),
    /// dac_write(map, value).
    Write(u32, u8),
    /// dac_read(map), whose value stock only logs.
    Read(u32),
    /// Stock's read-modify-write of the power control register: read, wait
    /// 100 us twice, write the value with `bits` cleared (0x03051912).
    Clear(u32, u8),
    /// The same with `bits` set.
    Set(u32, u8),
    Ms(u32),
    /// The PCM filter register, from [`Settings::filter`].
    Filter,
    /// The headphone gain register, from [`Settings::gain`].
    Gain,
}

/// The CS43198's five interpolation filters, in stock's mode order
/// (settings byte 0x030232A0 + 0x2E3). Datasheet DS1156F2 7.5.2: bit 7 slow
/// roll-off, bit 6 linear phase, bit 5 NOS, bit 1 the DC high-pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    FastLowLatency,
    FastLinearPhase,
    SlowLowLatency,
    SlowLinearPhase,
    NonOversampling,
}

impl Filter {
    pub const ALL: [Filter; 5] = [
        Filter::FastLowLatency,
        Filter::FastLinearPhase,
        Filter::SlowLowLatency,
        Filter::SlowLinearPhase,
        Filter::NonOversampling,
    ];

    pub const fn register(self) -> u8 {
        match self {
            Filter::FastLowLatency => 0x02,
            Filter::FastLinearPhase => 0x42,
            Filter::SlowLowLatency => 0x82,
            Filter::SlowLinearPhase => 0xC2,
            Filter::NonOversampling => 0x22,
        }
    }
}

/// Headphone amplifier gain (settings byte +0x2E4), stock's two values of
/// analog output control 1. High is OUT_FS 1.73 V with +1dB_EN, 2 Vrms
/// with HV_EN set, as [`POWER_UP`] sets it. Low's OUT_FS 01 is reserved in
/// the CS43198 datasheet (DS1156F2 7.5.1); the CS43131's, the same
/// register, gives 1 V there. Stock uses it, so it stays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gain {
    #[default]
    Low,
    High,
}

impl Gain {
    pub const fn register(self) -> u8 {
        match self {
            Gain::Low => 0x10,
            Gain::High => 0x31,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub filter: Filter,
    pub gain: Gain,
}

/// Stock's volume level, 0 (muted) to 120.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Volume(u8);

impl Volume {
    pub const MAX: u8 = 120;
    pub const MUTED: Volume = Volume(0);
    /// Stock's default (SAVEINFO +0x12).
    pub const DEFAULT: Volume = Volume(50);

    pub const fn new(level: u8) -> Option<Self> {
        if level <= Self::MAX {
            Some(Self(level))
        } else {
            None
        }
    }

    pub const fn level(self) -> u8 {
        self.0
    }

    /// One level up or down, held inside 0 to [`Self::MAX`].
    pub fn step(self, up: bool) -> Self {
        Self(if up {
            (self.0 + 1).min(Self::MAX)
        } else {
            self.0.saturating_sub(1)
        })
    }

    /// The PCM volume register, in 0.5 dB steps of attenuation: four coarse
    /// levels, then -57.5 dB at level 5 up to 0 dB at 120 (0x03060f6a).
    pub const fn register(self) -> u8 {
        match self.0 {
            0 => MUTED,
            1 => 0xC8,
            2 => 0xB1,
            3 => 0x9D,
            4 => 0x89,
            level => 0x78 - level,
        }
    }
}

/// Stock's channel balance, 0 to 24 with 12 centred (SAVEINFO +0x2E8).
/// dac_write trims the two volume registers by its distance from 12, half
/// a dB a step each way: below 12 channel A (left) is louder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Balance(u8);

impl Balance {
    pub const CENTRE: Balance = Balance(12);

    pub const fn new(value: u8) -> Option<Self> {
        if value <= 24 { Some(Self(value)) } else { None }
    }

    /// From -12 (left louder) to 12 (right louder), 0 centred: the
    /// difference between the channels in dB, but near full volume, where
    /// the louder channel cannot rise.
    pub fn from_offset(offset: i8) -> Self {
        Self((offset.clamp(-12, 12) + 12) as u8)
    }

    /// The register values for channels B and A, as dac_write computes
    /// them (0x03060c56..0x03060cea): one channel gets the trim added, the
    /// other loses it unless that would reach zero, and mute stays mute.
    pub fn trim(self, value: u8) -> (u8, u8) {
        if value == MUTED {
            return (MUTED, MUTED);
        }
        let toward_a = 12u8.saturating_sub(self.0);
        let toward_b = self.0.saturating_sub(12);
        let less = |value: u8, by: u8| if value > by { value - by } else { value };
        if toward_a != 0 {
            (value + toward_a, less(value, toward_a))
        } else {
            (less(value, toward_b), value + toward_b)
        }
    }
}

use Step::{Clear, Ms, Pin, Read, Set, Write};
use board::Step::{Dir, Drive, Mux};

/// The DAC open: reset pulse, power and amplifier pins, then stock's DAC
/// start and init with the volume muted, ending with the amplifier on.
#[rustfmt::skip]
pub const POWER_UP: &[Step] = &[
    Pin(Mux(DAC_RESET, Gpio)), Pin(Dir(DAC_RESET, Out)), Pin(Drive(DAC_RESET, High)),
    Pin(Mux(AMP_ENABLE, Gpio)), Pin(Dir(AMP_ENABLE, Out)), Pin(Drive(AMP_ENABLE, Low)),
    Pin(Mux(DAC_ENABLE_B, Gpio)), Pin(Dir(DAC_ENABLE_B, Out)), Pin(Drive(DAC_ENABLE_B, High)),
    Ms(2), Ms(1), Ms(8),
    Pin(Mux(DAC_RESET, Gpio)), Pin(Dir(DAC_RESET, Out)), Pin(Drive(DAC_RESET, Low)),
    // DAC start, 0x03051a46.
    Write(0x0B_0000, 0x1F), Ms(80),
    Pin(Mux(AMP_ENABLE, Gpio)), Pin(Dir(AMP_ENABLE, Out)), Pin(Drive(AMP_ENABLE, High)),
    // Init, 0x0305175e.
    Write(0x02_0052, 0x02), Read(0x0F_0000), Write(0x0F_0010, 0xE7),
    Write(0x02_0000, 0xF6), Read(0x02_0000), Write(0x01_000C, 0x04),
    Write(0x04_0010, 0x01), Write(0x04_0011, 0x00), Write(0x04_0012, 0x08),
    Write(0x04_0013, 0x00), Write(0x04_0014, 0x1F), Write(0x04_0015, 0x00),
    Write(0x04_0016, 0x3F), Write(0x04_0017, 0x00), Write(0x04_0018, 0x0C),
    Write(0x04_0019, 0x0A), Write(0x05_0000, 0x00), Write(0x05_0001, 0x00),
    Write(0x05_000A, 0x07), Write(0x05_000B, 0x0F),
    Step::Filter, Write(VOLUME_B, MUTED), Write(VOLUME_A, MUTED),
    Write(SIGNAL, SIGNAL_PLAYING), Write(0x09_0004, 0x00), Write(0x0B_0000, 0x1F), Ms(80),
    Step::Gain, Write(0x0D_0000, 0x04), Write(0x0D_0001, 0x00),
    Read(0x0F_0000), Read(0x0F_0001), Write(0x0F_0010, 0x87), Write(0x0F_0011, 0x07),
    Read(0x0F_0000), Write(0x01_0006, 0x04), Write(0x01_000D, 0x02),
    Write(0x01_0010, 0x99), Write(0x18_0000, 0x45), Write(0x01_0010, 0x00),
    Clear(0x02_0000, 0x40), Write(0x01_0010, 0x99), Write(0x08_0032, 0x20),
    Clear(0x02_0000, 0x10), Ms(10),
    Write(0x08_0032, 0x00), Write(0x01_0010, 0x00), Write(0x09_0004, 0x00),
    Pin(Mux(AMP_ENABLE, Gpio)), Pin(Dir(AMP_ENABLE, Out)), Pin(Drive(AMP_ENABLE, High)),
];

/// The DAC close: mute and amplifier pins, stock's shutdown writes, then
/// the DAC held in reset with its supply enable off.
#[rustfmt::skip]
pub const POWER_DOWN: &[Step] = &[
    Pin(Mux(DAC_MUTE, Gpio)), Pin(Dir(DAC_MUTE, Out)), Pin(Drive(DAC_MUTE, High)),
    Pin(Mux(AMP_ENABLE, Gpio)), Pin(Dir(AMP_ENABLE, Out)), Pin(Drive(AMP_ENABLE, Low)),
    Write(0x0F_0010, 0x00), Write(0x02_0000, 0x10), Write(0x0F_0000, 0xFF), Write(0x02_0000, 0x40),
    Pin(Mux(DAC_RESET, Gpio)), Pin(Dir(DAC_RESET, Out)), Pin(Drive(DAC_RESET, High)),
    Pin(Mux(DAC_ENABLE_B, Gpio)), Pin(Dir(DAC_ENABLE_B, Out)), Pin(Drive(DAC_ENABLE_B, Low)),
];

const MUTE_PIN: [Step; 3] = [
    Pin(Mux(DAC_MUTE, Gpio)),
    Pin(Dir(DAC_MUTE, Out)),
    Pin(Drive(DAC_MUTE, High)),
];
const UNMUTE_PIN: [Step; 3] = [
    Pin(Mux(DAC_MUTE, Gpio)),
    Pin(Dir(DAC_MUTE, Out)),
    Pin(Drive(DAC_MUTE, Low)),
];

/// Runs stock steps, stopping at the first transfer that fails.
pub fn run(
    bus: &mut impl MicroDelay,
    steps: &[Step],
    settings: Settings,
) -> Result<(), i2c::Error> {
    for &step in steps {
        match step {
            Ms(ms) => bus.delay_ms(ms),
            step => run_step(bus, step, settings)?,
        }
    }
    Ok(())
}

fn run_step(bus: &mut impl MicroDelay, step: Step, settings: Settings) -> Result<(), i2c::Error> {
    match step {
        Pin(pin) => board::run(bus, &[pin]),
        Write(map, value) => write(bus, map, value)?,
        Read(map) => {
            read(bus, map)?;
        }
        Clear(map, bits) | Set(map, bits) => {
            let value = read(bus, map)? & !bits;
            bus.delay_us(100);
            bus.delay_us(100);
            write(
                bus,
                map,
                if let Set(..) = step {
                    value | bits
                } else {
                    value
                },
            )?;
        }
        Ms(ms) => bus.delay_ms(ms),
        Step::Filter => write(bus, FILTER, settings.filter.register())?,
        Step::Gain => write(bus, GAIN, settings.gain.register())?,
    }
    Ok(())
}

/// Stock steps run a wait at a time, so the caller can do other work
/// through the waits ([`POWER_UP`] waits 181 ms in all). The steps and
/// their order are [`run`]'s; only who waits changes.
pub struct Sequence<'a> {
    steps: &'a [Step],
    next: usize,
}

impl<'a> Sequence<'a> {
    pub const fn new(steps: &'a [Step]) -> Self {
        Self { steps, next: 0 }
    }

    /// Runs the steps up to the next wait and returns its length in ms,
    /// consecutive waits added together, or `None` once every step ran.
    /// The caller must let that long pass before the next call. A failed
    /// transfer is returned and the sequence goes on after it next time.
    pub fn advance(
        &mut self,
        bus: &mut impl MicroDelay,
        settings: Settings,
    ) -> Result<Option<u32>, i2c::Error> {
        let mut wait = 0;
        while let Some(&step) = self.steps.get(self.next) {
            if let Ms(ms) = step {
                wait += ms;
                self.next += 1;
                continue;
            }
            if wait > 0 {
                return Ok(Some(wait));
            }
            self.next += 1;
            run_step(bus, step, settings)?;
        }
        Ok((wait > 0).then_some(wait))
    }

    /// Whether `step` already ran.
    pub fn passed(&self, step: Step) -> bool {
        self.steps[..self.next].contains(&step)
    }
}

pub fn power_up(bus: &mut impl MicroDelay, settings: Settings) -> Result<(), i2c::Error> {
    run(bus, POWER_UP, settings)
}

/// Runs every step even past a failed transfer, so a DAC that stopped
/// answering still ends held in reset with its supply off, and returns the
/// first failure.
pub fn power_down(bus: &mut impl MicroDelay) -> Result<(), i2c::Error> {
    let mut first = Ok(());
    for step in POWER_DOWN {
        let done = run(bus, core::slice::from_ref(step), Settings::default());
        first = first.and(done);
    }
    first
}

/// Sets both channels. Level 0 writes mute and then raises the mute pin;
/// any other level lowers the pin first, as stock does while playing.
pub fn set_volume(
    bus: &mut impl MicroDelay,
    volume: Volume,
    balance: Balance,
) -> Result<(), i2c::Error> {
    let (b, a) = balance.trim(volume.register());
    let writes = [Write(VOLUME_B, b), Write(VOLUME_A, a)];
    if volume == Volume::MUTED {
        run(bus, &writes, Settings::default())?;
        run(bus, &MUTE_PIN, Settings::default())
    } else {
        run(bus, &UNMUTE_PIN, Settings::default())?;
        run(bus, &writes, Settings::default())
    }
}

/// Mutes both channels at once (PCM_MUTE_A and B with PCM_SZC immediate),
/// or unmutes at once and then gives soft ramp back to volume changes.
/// The output mutes this way around every change of its clocks, while
/// the words it plays are silence, so neither edge is heard.
pub fn mute(bus: &mut impl MicroDelay, muted: bool) -> Result<(), i2c::Error> {
    let quick = SIGNAL_PLAYING & !SIGNAL_SOFT;
    if muted {
        write(bus, SIGNAL, quick | SIGNAL_MUTE)
    } else {
        write(bus, SIGNAL, quick)?;
        write(bus, SIGNAL, SIGNAL_PLAYING)
    }
}

/// A change of output gain, with the DAC muted and silence playing. OUT_FS
/// and +1dB_EN "must only be updated when PDN_HP is set" (DS1156F2 7.5.1):
/// PDN_HP set, then the 8 ms the external VCP_FILT power-down needs after
/// the acknowledge (4.3, figure 4-7); the gain; then the pop-free power-up
/// (5.6.1) as [`POWER_UP`] ends it, its two settings, PDN_HP cleared, the
/// turn-on time (12 ms at most, table 3-5) and the settings back.
#[rustfmt::skip]
pub const GAIN_CHANGE: &[Step] = &[
    Set(POWER, PDN_HP), Ms(8),
    Step::Gain, Write(0x01_0010, 0x99), Write(0x08_0032, 0x20),
    Clear(POWER, PDN_HP), Ms(12),
    Write(0x08_0032, 0x00), Write(0x01_0010, 0x00),
];

/// Runs [`GAIN_CHANGE`] for `gain`: 20 ms of waits.
pub fn set_gain(bus: &mut impl MicroDelay, gain: Gain) -> Result<(), i2c::Error> {
    run(
        bus,
        GAIN_CHANGE,
        Settings {
            gain,
            ..Settings::default()
        },
    )
}

pub fn set_filter(bus: &mut impl MicroDelay, filter: Filter) -> Result<(), i2c::Error> {
    write(bus, FILTER, filter.register())
}

/// Tells the DAC the sample rate family and speed, after stock's two
/// channel configuration writes.
pub fn set_rate(bus: &mut impl MicroDelay, rate: Rate) -> Result<(), i2c::Error> {
    write(bus, 0x05_000A, 0x07)?;
    write(bus, 0x05_000B, 0x0F)?;
    write(bus, RATE, rate.dac_code())
}

/// The frame stock's dac_write sends: the 24-bit map big-endian, the
/// auto-increment byte, then the value.
pub fn write(bus: &mut impl Bus, map: u32, value: u8) -> Result<(), i2c::Error> {
    let [_, high, middle, low] = map.to_be_bytes();
    i2c::write(bus, ADDRESS, &[high, middle, low, INCREMENT, value])
}

pub fn read(bus: &mut impl Bus, map: u32) -> Result<u8, i2c::Error> {
    let [_, high, middle, low] = map.to_be_bytes();
    i2c::read(bus, ADDRESS, &[high, middle, low, INCREMENT])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_spans_stocks_levels() {
        assert_eq!(Volume::new(121), None);
        assert_eq!(Volume::DEFAULT.register(), 0x46);
        assert_eq!(Volume::new(120).unwrap().register(), 0);
        assert_eq!(Volume::MUTED.step(false), Volume::MUTED);
        assert_eq!(Volume::new(120).unwrap().step(true).level(), 120);
    }

    #[test]
    fn balance_trims_like_dac_write() {
        assert_eq!(Balance::CENTRE.trim(0x46), (0x46, 0x46));
        assert_eq!(Balance::new(0).unwrap().trim(0xC8), (0xD4, 0xBC));
        assert_eq!(Balance::new(24).unwrap().trim(0x05), (0x05, 0x11));
        assert_eq!(Balance::new(0).unwrap().trim(MUTED), (MUTED, MUTED));
    }
}
