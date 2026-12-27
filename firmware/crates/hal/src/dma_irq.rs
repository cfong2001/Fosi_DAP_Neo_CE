//! DMAC channel 5 looping over a ring of blocks, as [`crate::dma`], with
//! the block-complete interrupt on: the DMAC's line (vector
//! [`crate::nvic::DMAC`]) rises each time the channel finishes a block, so
//! the CPU refills the block just played while the next one plays.
//!
//! Stock moves one block per transfer and takes the transfer-complete
//! interrupt on the same line (0x0306510a..0x03065144). A closed chain has
//! no transfer end, so here each descriptor sets the control word's
//! interrupt enable and the channel's block interrupt is unmasked; the
//! channel is otherwise started exactly as [`dma::start`] does (stock's
//! setup), and stopped as [`dma::stop`].

use neo_hal_regs::{Bus, dmac};

use crate::dma::{self, Busy, Descriptor};

/// The control word's interrupt enable.
const INT_EN: u32 = 1;
const CHANNEL: u32 = 1 << 5;
const WRITE_ENABLE: u32 = CHANNEL << 8;

/// [`dma::ring`] with each block's interrupt enabled.
pub fn ring(items: &mut [Descriptor], ring_address: u32, block_words: u32, items_address: u32) {
    dma::ring(items, ring_address, block_words, items_address);
    for item in items {
        item.control |= INT_EN;
    }
}

/// Clears and unmasks the channel's block interrupt, then starts it as
/// [`dma::start`] does.
pub fn start(bus: &mut impl Bus, first: &Descriptor, first_address: u32) -> Result<(), Busy> {
    bus.write(dmac::CLEAR_BLOCK, CHANNEL);
    bus.write(dmac::MASK_BLOCK, WRITE_ENABLE | CHANNEL);
    dma::start(bus, first, first_address)
}

/// Acknowledges a block interrupt, from its handler.
pub fn acknowledge(bus: &mut impl Bus) {
    bus.write(dmac::CLEAR_BLOCK, CHANNEL);
}

/// Masks the block interrupt and stops the channel as [`dma::stop`] does.
pub fn stop(bus: &mut impl Bus) {
    bus.write(dmac::MASK_BLOCK, WRITE_ENABLE);
    dma::stop(bus);
    acknowledge(bus);
}

#[cfg(test)]
mod tests {
    use super::*;
    use neo_hal_regs::fake::{Event, Recorder};

    #[test]
    fn blocks_interrupt_and_start_is_stocks() {
        let mut items = [Descriptor::default(); 2];
        ring(&mut items, 0x0301_0000, 256, 0x0300_8000);
        assert!(items.iter().all(|i| i.control == 0x1890_9125));
        let mut ours = Recorder::new();
        start(&mut ours, &items[0], 0x0300_8000).unwrap();
        let mut plain = Recorder::new();
        dma::start(&mut plain, &items[0], 0x0300_8000).unwrap();
        let events = ours.take_events();
        assert_eq!(
            events[..2],
            [
                Event::Write(dmac::CLEAR_BLOCK, 0x20),
                Event::Write(dmac::MASK_BLOCK, 0x2020)
            ]
        );
        assert_eq!(events[2..], plain.take_events()[..]);
    }
}
