//! Core-0 drivers for the Fosi DAP Neo, written against [`Bus`] so the same
//! code drives the real registers and the recording fake in host tests.
//!
//! Each driver replays the register sequence of the stock DP3_V137 routine
//! it replaces; `tests/stock_oracle.rs` compares the two. Where this code
//! departs from stock, the module says so and why.

#![no_std]

pub use neo_hal_regs::{Bus, Reg, SharedMemory};

pub mod adc;
pub mod backlight;
pub mod battery;
pub mod board;
pub mod card;
pub mod clock;
pub mod core1;
pub mod dac;
pub mod dma;
pub mod dma_irq;
pub mod font;
pub mod gpio;
pub mod i2c;
pub mod i2s;
pub mod jack;
pub mod keys;
pub mod mmc;
pub mod nvic;
pub mod package;
pub mod panel;
pub mod rtc;
pub mod test_card;
pub mod text;
pub mod tone;
pub mod uart;
pub mod watchdog;

#[cfg(test)]
extern crate std;
