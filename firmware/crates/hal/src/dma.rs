//! DMAC channel 5, which feeds I2S1's transmit FIFO from a ring in RAM.
//!
//! [`start`] programs the channel in the order of stock's DMA setup
//! (module 0, 0x0305ff74, called by the playback overlay at mod33
//! 0x0308a8f6) in its no-callback form, and [`stop`] uses stock's suspend
//! (0x030600f2) and resume (0x03060130) around a channel disable. Both are
//! checked against stock in `tests/stock_oracle.rs`.
//!
//! One difference: stock moves one block, takes the completion interrupt
//! and programs the next. Here the channel follows a closed chain of
//! [`Descriptor`]s that tile the ring, so the hardware loops over the ring
//! with no interrupt and the CPU only has to stay ahead of [`source`].
//! NeoPod plays this way on the Neo (`board/dmac.c`, `logic/dma_loop.c`).
//! The descriptor chain sets the two linked-list enables in the control
//! word and LLP; every other register value is stock's.

use neo_hal_regs::{Bus, dmac, i2s1};

/// Stock's control word for this channel (module 0 data, 0x03005784):
/// 32-bit transfers in bursts of 8, source incrementing, destination
/// fixed, memory to peripheral.
const CONTROL: u32 = 0x0090_9124;
const LLP_DESTINATION: u32 = 1 << 27;
const LLP_SOURCE: u32 = 1 << 28;
/// Channel configuration: stock's priority, software source handshake and
/// I2S TX request line (0x0305ff74).
const CONFIG: u32 = 0x0000_0840;
const CONFIG_HI: u32 = 0x0000_1007;
const CHANNEL: u32 = 1 << 5;
const WRITE_ENABLE: u32 = CHANNEL << 8;
/// Stock's limit for the FIFO to drain once suspended (0x030600f6).
const SUSPEND_POLLS: u32 = 800;
const DISABLE_POLLS: u32 = 10_000;
/// NeoPod's largest block; the block-size field holds up to 4095.
pub const MAX_BLOCK_WORDS: u32 = 4088;

/// One linked-list item, as the controller reads it from RAM.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Descriptor {
    pub source: u32,
    pub destination: u32,
    /// The next item's address.
    pub next: u32,
    pub control: u32,
    /// The block size in words; the controller writes completion back here.
    pub words: u32,
    pub status: u32,
}

pub const DESCRIPTOR_BYTES: u32 = core::mem::size_of::<Descriptor>() as u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Busy;

/// Fills `items` so that each moves one block of `block_words` from the
/// ring at `ring_address` to the I2S FIFO and the last links back to the
/// first. `items_address` is where `items` lives.
pub fn ring(items: &mut [Descriptor], ring_address: u32, block_words: u32, items_address: u32) {
    assert!((1..=MAX_BLOCK_WORDS).contains(&block_words) && !items.is_empty());
    let count = items.len() as u32;
    for (index, item) in (0..count).zip(items.iter_mut()) {
        *item = Descriptor {
            source: ring_address + 4 * index * block_words,
            destination: i2s1::TXDR.address(),
            next: items_address + (index + 1) % count * DESCRIPTOR_BYTES,
            control: CONTROL | LLP_DESTINATION | LLP_SOURCE,
            words: block_words,
            status: 0,
        };
    }
}

/// Starts the channel on the chain whose first item is `first`, stored at
/// `first_address`. Refuses if the channel is already running.
pub fn start(bus: &mut impl Bus, first: &Descriptor, first_address: u32) -> Result<(), Busy> {
    if bus.read(dmac::CH_EN) & CHANNEL != 0 {
        return Err(Busy);
    }
    bus.read(dmac::CH_EN_HI);
    bus.write(dmac::CLEAR_TFR, CHANNEL);
    bus.write(dmac::CLEAR_TFR_HI, 0);
    // Masked: nothing here takes the DMAC interrupt.
    bus.write(dmac::MASK_TFR, WRITE_ENABLE);
    bus.write(dmac::MASK_TFR_HI, 0);
    bus.write(dmac::SAR5, first.source);
    bus.write(dmac::SAR5_HI, 0);
    bus.write(dmac::DAR5, first.destination);
    bus.write(dmac::DAR5_HI, 0);
    bus.write(dmac::CFG5, CONFIG);
    bus.write(dmac::CFG5_HI, CONFIG_HI);
    bus.write(dmac::CTL5, first.control);
    bus.write(dmac::CTL5_HI, first.words);
    bus.write(dmac::LLP5, first_address);
    bus.write(dmac::LLP5_HI, 0);
    bus.write(dmac::DMA_CFG, 1);
    bus.write(dmac::DMA_CFG_HI, 0);
    let enabled = bus.read(dmac::CH_EN);
    let enabled_hi = bus.read(dmac::CH_EN_HI);
    bus.write(dmac::CH_EN, enabled | WRITE_ENABLE | CHANNEL);
    bus.write(dmac::CH_EN_HI, enabled_hi);
    Ok(())
}

/// Suspends the channel until its FIFO drains, disables it, then clears
/// the suspend so the next [`start`] runs. Stock's resume skips that last
/// write once the channel is off; NeoPod makes it unconditionally.
pub fn stop(bus: &mut impl Bus) {
    if bus.read(dmac::CH_EN) & CHANNEL != 0 {
        bus.modify(dmac::CFG5, |value| value | dmac::CFG5_SUSPEND.mask());
        for _ in 0..SUSPEND_POLLS {
            if bus.read(dmac::CFG5) & dmac::CFG5_FIFO_EMPTY.mask() != 0 {
                break;
            }
        }
        bus.write(dmac::CH_EN, WRITE_ENABLE);
        for _ in 0..DISABLE_POLLS {
            if bus.read(dmac::CH_EN) & CHANNEL == 0 {
                break;
            }
        }
    }
    bus.modify(dmac::CFG5, |value| value & !dmac::CFG5_SUSPEND.mask());
}

/// The address the channel reads next.
pub fn source(bus: &mut impl Bus) -> u32 {
    bus.read(dmac::SAR5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_tiles_the_buffer_and_closes() {
        let mut items = [Descriptor::default(); 3];
        ring(&mut items, 0x0301_0000, 100, 0x0300_8000);
        assert_eq!(
            items.map(|item| item.source),
            [0x0301_0000, 0x0301_0190, 0x0301_0320]
        );
        assert_eq!(
            items.map(|item| item.next),
            [0x0300_8018, 0x0300_8030, 0x0300_8000]
        );
        assert!(
            items
                .iter()
                .all(|item| item.control == 0x1890_9124 && item.words == 100)
        );
    }
}
