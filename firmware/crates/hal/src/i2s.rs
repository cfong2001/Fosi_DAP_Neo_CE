//! I2S1, the PCM link to the DAC, and the audio PLL that clocks it.
//!
//! [`start`] is stock's I2S open (module 0, 0x03055dcc) as the playback
//! overlay calls it: I2S1 on pin group 2 (GPIO1.0 to 1.3), master, at the
//! track's rate (mod33 0x03088f98). [`start_tx`] and [`stop_tx`] are
//! 0x0305094e and 0x03050a00. All three are checked against stock at seven
//! rates and both widths in `tests/stock_oracle.rs`.
//!
//! The ACODEC block's PLL makes MCLK for each rate family; I2S1 divides it
//! to a 64-bit-clock frame. The PLL rows are stock's and match NeoPod's
//! table (`board/dac.c`) and the SDK's three PLL targets (40.96, 56.448 and
//! 61.44 MHz from 24 MHz), where MCLK is 256 or 128 times the rate.
//!
//! The DAC has no 64 or 128 kHz mode and nothing under 32 kHz (ASP_SPRATE,
//! DS1156F2 7.1.7), so core 1 raises those streams by an integer factor
//! to one of these rates (`core1/runtime/raise.c`). Stock's own 64 and
//! 128 kHz rows clock LRCK at 128 kHz and tell the DAC 32 kHz; they are
//! not used.

use neo_hal_regs::{Bus, Reg, acodec, cru, grf, i2s1, masked_write};

use crate::clock::{self, MicroDelay};
use crate::gpio::{self, Function, Pin};

/// SCLK, LRCK, SDO and MCLK, in the order stock muxes them.
pub const PINS: [Pin; 4] = [
    Pin::new(1, 0),
    Pin::new(1, 2),
    Pin::new(1, 1),
    Pin::new(1, 3),
];
/// Stock's interrupt control word (0x03050aa4).
const INTERRUPTS: u32 = 0x01F0_0100;
/// Transmit DMA on with a watermark of 16 words.
const DMA_TX: u32 = 0x110;
const FRAME_CLOCKS: u32 = 64;
/// Polls of the FIFO clear bit before giving up on it.
const CLEAR_POLLS: u32 = 10_000;

/// The sample rates the CS43198 takes (DS1156F2 7.1.7, ASP_SPRATE) up to
/// 192 kHz, core 1's limit: 32 kHz and the 44.1 and 48 kHz families.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    Hz32000,
    Hz44100,
    Hz48000,
    Hz88200,
    Hz96000,
    Hz176400,
    Hz192000,
}

struct Row {
    hz: u32,
    /// CS43198 register 0x01000B, ASP_SPRATE (stock 0x03060d9c).
    dac_code: u8,
    /// ACODEC PLLCFG1, 2, 3 and PLLCFG4 bits 7:4 (stock 0x03050aa4).
    pll: [u8; 4],
    /// MCLK / BCLK - 1.
    mdiv: u8,
}

const ROWS: [Row; 7] = [
    // Stock's 32 kHz row (0x03055dcc with 32000): the SDK's 40.96 MHz PLL
    // target, MCLK 8.192 MHz, 256 times the rate.
    Row {
        hz: 32_000,
        dac_code: 0,
        pll: [0x00, 0x60, 0x32, 0x08],
        mdiv: 3,
    },
    Row {
        hz: 44_100,
        dac_code: 1,
        pll: [0x06, 0x24, 0x19, 0x03],
        mdiv: 3,
    },
    Row {
        hz: 48_000,
        dac_code: 2,
        pll: [0x00, 0x30, 0x19, 0x0A],
        mdiv: 3,
    },
    Row {
        hz: 88_200,
        dac_code: 3,
        pll: [0x06, 0x24, 0x19, 0x03],
        mdiv: 1,
    },
    Row {
        hz: 96_000,
        dac_code: 4,
        pll: [0x00, 0x30, 0x19, 0x09],
        mdiv: 3,
    },
    Row {
        hz: 176_400,
        dac_code: 5,
        pll: [0x04, 0x49, 0x19, 0x03],
        mdiv: 1,
    },
    Row {
        hz: 192_000,
        dac_code: 6,
        pll: [0x00, 0x30, 0x19, 0x09],
        mdiv: 1,
    },
];

impl Rate {
    pub const ALL: [Rate; 7] = [
        Rate::Hz32000,
        Rate::Hz44100,
        Rate::Hz48000,
        Rate::Hz88200,
        Rate::Hz96000,
        Rate::Hz176400,
        Rate::Hz192000,
    ];

    const fn row(self) -> &'static Row {
        &ROWS[self as usize]
    }

    pub const fn hz(self) -> u32 {
        self.row().hz
    }

    pub const fn dac_code(self) -> u8 {
        self.row().dac_code
    }

    /// The master clock the PLL row and divider imply.
    pub const fn mclk_hz(self) -> u32 {
        self.hz() * FRAME_CLOCKS * (self.row().mdiv as u32 + 1)
    }
}

/// Bits per sample on the link. 16-bit samples travel as one FIFO word per
/// frame, left in the low half; 24-bit samples as one 32-bit word per
/// channel, left-justified. Stock plays everything as 24-bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Bits16,
    Bits24,
}

impl Width {
    pub const fn bits(self) -> u32 {
        match self {
            Width::Bits16 => 16,
            Width::Bits24 => 24,
        }
    }

    pub const fn words_per_frame(self) -> u32 {
        match self {
            Width::Bits16 => 1,
            Width::Bits24 => 2,
        }
    }

    /// TXCR and RXCR: stock's 0x000F for 16 bits, else 0x401F.
    const fn format(self) -> u32 {
        match self {
            Width::Bits16 => 0x000F,
            Width::Bits24 => 0x401F,
        }
    }
}

/// Opens I2S1 as transmit master at `rate`, with the FIFOs cleared and
/// transmit still stopped.
pub fn start(bus: &mut impl MicroDelay, rate: Rate, width: Width) {
    for pin in PINS {
        gpio::mux(bus, pin, Function::Alt1);
    }
    bus.write(grf::IOMUX_CON, masked_write(1 << 13, 0));
    for line in clock::I2S1_GATES {
        clock::gate(bus, line, true);
    }
    // The ACODEC clock select, then I2S1's clock source and divider, as
    // stock's four write-enable words (0x03052652, 0x03052078, 0x0305204c).
    bus.write(cru::MODE, masked_write(1 << 5, 1 << 5));
    bus.write(cru::CLKSEL3, masked_write(1 << 15, 1 << 15));
    bus.write(cru::CLKSEL3, masked_write(0x7F, 4));
    bus.write(cru::CLKSEL3, masked_write(0x3 << 8, 0));
    bus.write(cru::CLKSEL3, masked_write(1 << 12, 0));
    for line in clock::I2S1_BUS_GATES {
        clock::gate(bus, line, true);
    }
    clock::reset_settled(bus, clock::I2S1_RESET, false);

    bus.write(i2s1::XFER, 0);
    bus.write(i2s1::CLR, 1);
    for _ in 0..CLEAR_POLLS {
        if bus.read(i2s1::CLR) == 0 {
            break;
        }
    }
    bus.write(i2s1::TXCR, width.format());
    bus.write(i2s1::RXCR, width.format());
    for line in clock::I2S1_GATES {
        clock::gate(bus, line, true);
    }
    start_pll(bus, &rate.row().pll);
    bus.write(
        i2s1::CKR,
        i2s1::CKR_MDIV.bits(rate.row().mdiv as u32)
            | i2s1::CKR_RSD.bits(FRAME_CLOCKS - 1)
            | i2s1::CKR_TSD.bits(FRAME_CLOCKS - 1),
    );
    bus.write(i2s1::INTCR, INTERRUPTS);
}

/// The PLL held in reset with its output off, the new dividers, then
/// power, release, 5 ms to lock and the output back on (SDK rockcodec.h
/// names the bits).
fn start_pll(bus: &mut impl Bus, row: &[u8; 4]) {
    const OUTDIV_ON: u32 = 1 << 2;
    const CLKIN_SELECT: u32 = 0x3 << 3;
    const CLKIN_S: u32 = 2 << 3;
    const POWER_DOWN: u32 = 1 << 0;
    const RESET: u32 = 1 << 2;
    let [cfg0, cfg1, cfg2, cfg3, cfg4, cfg5] = acodec::PLLCFG;
    set_bits(bus, cfg0, OUTDIV_ON, 0);
    set_bits(bus, cfg5, RESET, RESET);
    set_bits(bus, cfg0, CLKIN_SELECT, CLKIN_S);
    bus.write(cfg1, row[0] as u32);
    bus.write(cfg2, row[1] as u32);
    bus.write(cfg3, row[2] as u32);
    set_bits(bus, cfg4, 0xF << 4, (row[3] as u32) << 4);
    set_bits(bus, cfg5, POWER_DOWN, 0);
    set_bits(bus, cfg5, RESET, 0);
    bus.delay_ms(5);
    set_bits(bus, cfg0, OUTDIV_ON, OUTDIV_ON);
}

/// Lets the DMA fill the FIFO and starts the bit clock.
pub fn start_tx(bus: &mut impl Bus) {
    set_bits(bus, i2s1::DMACR, DMA_TX, DMA_TX);
    set_bits(bus, i2s1::XFER, 1, 1);
}

pub fn stop_tx(bus: &mut impl Bus) {
    set_bits(bus, i2s1::XFER, 1, 0);
}

/// Holds I2S1 in reset, as stock does before each track (mod33 0x03088e96).
pub fn hold_reset(bus: &mut impl MicroDelay) {
    clock::reset_settled(bus, clock::I2S1_RESET, true);
}

fn set_bits(bus: &mut impl Bus, reg: Reg, mask: u32, bits: u32) {
    bus.modify(reg, |value| value & !mask | bits);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mclk_is_a_standard_multiple_of_the_rate() {
        for rate in Rate::ALL {
            let ratio = rate.mclk_hz() / rate.hz();
            assert!(ratio == 128 || ratio == 256, "{rate:?}");
            assert!(rate.mclk_hz() <= 24_576_000);
        }
        assert_eq!(Rate::Hz44100.mclk_hz(), 11_289_600);
        assert_eq!(Rate::ALL.map(Rate::dac_code), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(Rate::Hz32000.mclk_hz(), 8_192_000);
    }
}
