//! The Cortex-M3 interrupt controller: priority grouping, a vector's
//! priority, and its line's enable and pending bits.
//!
//! Each function makes the accesses of the stock routine named on it,
//! checked against recordings in `tests/stock_nvic.rs`. Lines are named by
//! vector number, as stock's helpers take them: an external line `n` is
//! vector `16 + n`.

use neo_hal_regs::{Bus, nvic, scb};

/// The DMAC's line, IRQ 6 (`dmac_int`, int6 in the TRM): stock's audio
/// refill clears, enables and disables it (0x0306510a..0x03065144).
pub const DMAC: u8 = 0x16;
/// The core-1 mailbox's line, IRQ 9: stock's B2A receiver 0x0306cb8e
/// (registered at 0x0306cdbe).
pub const MAILBOX: u8 = 0x19;
pub const PEND_SV: u8 = 14;
pub const SYS_TICK: u8 = 15;

/// Stock's grouping (module 1 0x0307dad8): PRIGROUP 5, so bits 7:6 of a
/// priority decide preemption and bits 5:0 only order pending vectors.
const AIRCR_GROUPING: u32 = 0x05FA_0500;

/// Writes stock's priority grouping.
pub fn group(bus: &mut impl Bus) {
    bus.write(scb::AIRCR, AIRCR_GROUPING);
}

/// Sets `vector`'s priority, 0 the most urgent, as module 1 0x0307dad8
/// does for each vector from 4: a read-modify-write of its byte in SHPR
/// (vectors 4..15) or IPR. `priority` is shifted into the byte unmasked,
/// as stock does.
pub fn set_priority(bus: &mut impl Bus, vector: u8, priority: u32) {
    let shift = u32::from(vector & 3) * 8;
    let reg = if vector < 16 {
        scb::SHPR[usize::from(vector - 4) / 4]
    } else {
        nvic::IPR[usize::from(vector - 16) / 4]
    };
    let value = bus.read(reg) & !(0xFF << shift) | priority << shift;
    bus.write(reg, value);
}

/// Bit and word of an external line.
fn line(vector: u8) -> (usize, u32) {
    let irq = vector - 16;
    (usize::from(irq / 32), 1 << (irq % 32))
}

/// Clears the line's pending bit (0x03056d8e).
pub fn clear_pending(bus: &mut impl Bus, vector: u8) {
    let (word, bit) = line(vector);
    bus.write(nvic::ICPR[word], bit);
}

/// Enables the line (0x03056c88).
pub fn enable(bus: &mut impl Bus, vector: u8) {
    let (word, bit) = line(vector);
    bus.write(nvic::ISER[word], bit);
}

/// Disables the line (0x03056ce4).
pub fn disable(bus: &mut impl Bus, vector: u8) {
    let (word, bit) = line(vector);
    bus.write(nvic::ICER[word], bit);
}

/// Raises the line from software, so its handler runs as soon as the
/// priority allows. Stock has no such helper; ISPR mirrors ICPR.
pub fn pend(bus: &mut impl Bus, vector: u8) {
    let (word, bit) = line(vector);
    bus.write(nvic::ISPR[word], bit);
}

/// Pends PendSV from software (ICSR.PENDSVSET), so its handler runs as
/// soon as the priority allows. Zero bits of an ICSR write do nothing.
pub fn pend_sv(bus: &mut impl Bus) {
    bus.write(scb::ICSR, scb::ICSR_PENDSVSET.mask());
}
