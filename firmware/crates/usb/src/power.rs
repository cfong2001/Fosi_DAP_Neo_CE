//! The controller's clocks, resets and PHY, as stock's USB open and close
//! in module 0 set them (tests/stock_usb.py records both).
//!
//! Stock's open also sets the controller's interrupt handler at vector 21
//! (IRQ 5) and enables the line once the core is up. This driver is
//! polled, so it does neither, and the vector keeps the image's fault
//! handler. The PHY register bits are not traced: the values are stock's.

use neo_hal::clock::{self, Line, MicroDelay};
use neo_hal_regs::{Bus, grf};

use crate::otg;

/// The controller's two clock gates: CLKGATE0 bit 7 and CLKGATE6 bit 10.
pub const GATES: [Line; 2] = [Line(0x07), Line(0x6A)];
/// Its reset lines, SOFTRST0 bits 1, 2 and 0, in stock's order.
pub const RESETS: [Line; 3] = [Line(1), Line(2), Line(0)];

/// The PHY on (stock 0x03052950 with 0): GRF.UOC_CON2, UOC_CON1,
/// USBPHY_CON6, UOC_CON1.
const PHY_ON: [(usize, u32); 4] = [
    (UOC + 2, 0x0001_0000),
    (UOC + 1, 0x000E_0002),
    (6, 0x0004_0004),
    (UOC + 1, 0x0001_0000),
];
/// The PHY off (stock 0x03052950 with 1).
const PHY_OFF: [(usize, u32); 4] = [
    (UOC + 1, 0x0001_0001),
    (UOC + 1, 0x000E_0004),
    (UOC + 2, 0x0001_0001),
    (6, 0x0004_0000),
];
/// The PHY's settings once it is on (stock 0x0305298e): USBPHY_CON2,
/// CON1, CON3, CON0.
const PHY_SETTINGS: [(usize, u32); 4] = [
    (2, 0x0C00_0C00),
    (1, 0xE01F_0003),
    (3, 0x001C_0014),
    (0, 0x0007_0004),
];
/// Indexes at and above this one are GRF.UOC_CON registers.
const UOC: usize = 16;

fn phy(bus: &mut impl Bus, writes: &[(usize, u32)]) {
    for &(index, value) in writes {
        let reg = if index >= UOC {
            grf::UOC_CON[index - UOC]
        } else {
            grf::USBPHY_CON[index]
        };
        bus.write(reg, value);
    }
}

/// True while the USB connector has power (GRF.STATUS bit 1, stock
/// 0x030535bc). A charger and a computer look the same here; only a bus
/// reset tells a computer apart.
pub fn vbus(bus: &mut impl Bus) -> bool {
    bus.read(grf::STATUS) & grf::STATUS_USB_POWER.mask() != 0
}

/// Powers the controller and its PHY and initialises the core as a device
/// at `speed`, connected to the bus (stock 0x030669d8 then 0x03067de0).
pub fn up(bus: &mut impl MicroDelay, speed: otg::Speed) -> Result<(), otg::Timeout> {
    for gate in GATES {
        clock::gate(bus, gate, true);
    }
    for line in RESETS {
        clock::reset_settled(bus, line, false);
    }
    bus.delay_us(5);
    phy(bus, &PHY_ON);
    bus.delay_us(200);
    bus.delay_ms(10);
    phy(bus, &PHY_SETTINGS);
    otg::init(bus, speed)
}

/// Disconnects from the bus and powers the PHY and the controller down
/// (stock 0x03066a4e).
pub fn down(bus: &mut impl MicroDelay) {
    otg::disconnect(bus);
    phy(bus, &PHY_OFF);
    for line in RESETS {
        clock::reset_settled(bus, line, true);
    }
    for gate in GATES {
        clock::gate(bus, gate, false);
    }
}
