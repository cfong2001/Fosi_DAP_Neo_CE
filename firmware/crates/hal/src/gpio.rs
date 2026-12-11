//! GPIO pins and the GRF pin multiplexer.
//!
//! Each call is one stock helper's register access, so a sequence of calls
//! reproduces stock's writes exactly: mux 0x030526f8, pull 0x03060fdc,
//! direction 0x03056098, level 0x030560d2, read 0x030560f2. Direction and
//! level are read-modify-writes, as in stock.

use neo_hal_regs::{Bus, Reg, gpio0, gpio1, gpio2, grf, masked_write};

/// One pad: port 0 to 2, pin 0 to 31.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    port: u8,
    index: u8,
}

impl Pin {
    pub const fn new(port: u8, index: u8) -> Self {
        assert!(port < 3 && index < 32);
        Self { port, index }
    }

    pub const fn port(self) -> u8 {
        self.port
    }

    pub const fn index(self) -> u8 {
        self.index
    }

    const fn bit(self) -> u32 {
        1 << self.index
    }
}

/// The pad function selected in the GRF. `Gpio` is function 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Function {
    Gpio = 0,
    Alt1 = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    In,
    Out,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Low,
    High,
}

const IOMUX: [[Reg; 4]; 3] = [grf::GPIO0_IOMUX, grf::GPIO1_IOMUX, grf::GPIO2_IOMUX];
const PULL: [[Reg; 4]; 3] = [grf::GPIO0_PULL, grf::GPIO1_PULL, grf::GPIO2_PULL];
const DR: [Reg; 3] = [gpio0::DR, gpio1::DR, gpio2::DR];
const DDR: [Reg; 3] = [gpio0::DDR, gpio1::DDR, gpio2::DDR];
const EXT_PORT: [Reg; 3] = [gpio0::EXT_PORT, gpio1::EXT_PORT, gpio2::EXT_PORT];

/// The port's output-level register, for drivers that own a whole port.
pub const fn data_register(port: u8) -> Reg {
    DR[port as usize]
}

/// The port's direction register.
pub const fn direction_register(port: u8) -> Reg {
    DDR[port as usize]
}

pub fn mux(bus: &mut impl Bus, pin: Pin, function: Function) {
    let shift = 2 * (pin.index % 8) as u32;
    let reg = IOMUX[pin.port as usize][(pin.index / 8) as usize];
    bus.write(reg, masked_write(0x3 << shift, (function as u32) << shift));
}

/// Turns the pad's pull on or off.
pub fn pull(bus: &mut impl Bus, pin: Pin, enabled: bool) {
    let bit = 1 << (pin.index % 8);
    let reg = PULL[pin.port as usize][(pin.index / 8) as usize];
    bus.write(reg, masked_write(bit, if enabled { bit } else { 0 }));
}

pub fn direction(bus: &mut impl Bus, pin: Pin, direction: Direction) {
    set_bit(
        bus,
        DDR[pin.port as usize],
        pin.bit(),
        direction == Direction::Out,
    );
}

pub fn drive(bus: &mut impl Bus, pin: Pin, level: Level) {
    set_bit(bus, DR[pin.port as usize], pin.bit(), level == Level::High);
}

/// The pad's level, whatever its direction or function.
pub fn read(bus: &mut impl Bus, pin: Pin) -> Level {
    if bus.read(EXT_PORT[pin.port as usize]) & pin.bit() != 0 {
        Level::High
    } else {
        Level::Low
    }
}

fn set_bit(bus: &mut impl Bus, reg: Reg, bit: u32, set: bool) {
    bus.modify(reg, |value| if set { value | bit } else { value & !bit });
}

#[cfg(test)]
mod tests {
    use super::*;
    use neo_hal_regs::fake::{Event, Recorder};

    #[test]
    fn mux_and_pull_use_write_enable_words() {
        let mut bus = Recorder::new();
        mux(&mut bus, Pin::new(2, 6), Function::Gpio);
        mux(&mut bus, Pin::new(0, 9), Function::Alt1);
        pull(&mut bus, Pin::new(1, 11), true);
        assert_eq!(
            bus.events,
            [
                Event::Write(grf::GPIO2_IOMUX[0], 0x3000_0000),
                Event::Write(grf::GPIO0_IOMUX[1], 0x000C_0004),
                Event::Write(grf::GPIO1_PULL[1], 0x0008_0008),
            ]
        );
    }

    #[test]
    fn direction_and_level_keep_other_bits() {
        let mut bus = Recorder::new();
        bus.set(gpio2::DR, 0x8000_0001);
        drive(&mut bus, Pin::new(2, 6), Level::High);
        drive(&mut bus, Pin::new(2, 0), Level::Low);
        assert_eq!(bus.get(gpio2::DR), 0x8000_0040);
        bus.set(gpio2::EXT_PORT, 1 << 5);
        assert_eq!(read(&mut bus, Pin::new(2, 5)), Level::High);
        assert_eq!(read(&mut bus, Pin::new(2, 14)), Level::Low);
    }
}
