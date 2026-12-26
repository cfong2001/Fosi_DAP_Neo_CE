//! A panel bus whose `VOP.STATUS` says "working" for ever: one wait gives up,
//! and the ones after it end with the DMA channel.
#![cfg(feature = "city")]

use neo_hal::panel::{IDLE_POLLS, Panel, Timing};
use neo_hal_regs::{Bus, Reg, dmac, vop};

/// Counts reads. The channel runs for `left` more of them.
#[derive(Default)]
struct Stuck {
    reads: u32,
    left: u32,
}

impl Bus for Stuck {
    fn read(&mut self, reg: Reg) -> u32 {
        self.reads += 1;
        self.left = self.left.saturating_sub(1);
        if reg.address() == vop::STATUS.address() {
            return u32::MAX;
        }
        u32::from(reg.address() == dmac::CH_EN.address() && self.left > 0)
    }
    fn write(&mut self, _: Reg, _: u32) {}
    fn delay_ms(&mut self, _: u32) {}
}

#[test]
fn a_status_that_never_clears_costs_one_wait() {
    let mut bus = Stuck::default();
    let panel = Panel::start(&mut bus, Timing::for_clock(200_000_000));
    // Still moving when it gives up: that says nothing of the status.
    (bus.reads, bus.left) = (0, 3 * IDLE_POLLS);
    panel.idle(&mut bus);
    assert!(bus.reads >= IDLE_POLLS && bus.left > 0);
    (bus.reads, bus.left) = (0, 0);
    panel.idle(&mut bus);
    assert!(bus.reads >= IDLE_POLLS);
    // From here on the channel alone counts, and a rest after it.
    (bus.reads, bus.left) = (0, 1_000);
    assert!(panel.busy(&mut bus));
    panel.idle(&mut bus);
    assert!((1_100..2_000).contains(&bus.reads), "{} reads", bus.reads);
    assert!(!panel.busy(&mut bus));
}
