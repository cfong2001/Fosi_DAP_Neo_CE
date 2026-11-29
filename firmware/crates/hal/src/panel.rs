//! The 240 x 320 panel on its 8080-style bus.
//!
//! Stock drives this bus through the SoC's display controller (VOP, pins
//! muxed to function 1) from module 4's Neo panel driver, 0x0307cd22.
//! This driver keeps stock's reset timing and command bytes but drives the
//! bus pins as GPIO0 outputs, as NeoPod does (`board/display.c`): stock
//! programs the VOP's clock and timing elsewhere in module 0, untraced, and
//! NeoPod has shown on a Neo that the bit-banged bus brings the panel up from
//! a cold module 0. Stock bit-bangs the same pins itself to read the panel
//! ID (0x0307c98a). That probe only stores the ID, so it is left out.
//!
//! Bus: data GPIO0.16-23, WR GPIO0.24 (latched on its rising edge), DC
//! GPIO0.25 (high for data), RD GPIO0.12 held high, CS GPIO0.15 held low,
//! reset GPIO2.15 (analysis/neopod_xref.md A8, A10, B3).
//!
//! Once started the panel owns GPIO0's output register: it writes the whole
//! word from a shadow, so other GPIO0 outputs must be set before `start`.

use neo_hal_regs::Bus;

use crate::board::{PANEL_READ, PANEL_RESET, PANEL_SELECT};
use crate::gpio::{self, Direction, Function, Level, Pin};

pub const WIDTH: u16 = 240;
pub const HEIGHT: u16 = 320;

const DATA_SHIFT: u32 = 16;
const WR: u32 = 1 << 24;
const DC: u32 = 1 << 25;
/// RD 12, CS 15, data 16-23, WR 24, DC 25: the bus outputs on GPIO0.
const BUS_PINS: u32 = 1 << 12 | 1 << 15 | 0xFF << DATA_SHIFT | WR | DC;
const RD: u32 = 1 << 12;
const FIRST_BUS_PIN: u8 = 16;
const LAST_BUS_PIN: u8 = 25;

/// One panel command, its parameter bytes and the wait after it.
pub struct Command {
    pub code: u8,
    pub params: &'static [u8],
    pub delay_ms: u32,
}

const fn cmd(code: u8, params: &'static [u8]) -> Command {
    Command {
        code,
        params,
        delay_ms: 0,
    }
}

/// Stock's Neo panel init (module 4, 0x0307ce64..0x0307d064), in order.
pub const INIT: &[Command] = &[
    Command {
        code: 0x11,
        params: &[],
        delay_ms: 120,
    }, // sleep out
    cmd(0x36, &[0x00]), // memory access: portrait, RGB
    cmd(0x3A, &[0x05]), // 16-bit pixels
    cmd(0x21, &[]),     // inversion on
    cmd(0xB2, &[0x05, 0x05, 0x00, 0x33, 0x33]),
    cmd(0xB7, &[0x64]),
    cmd(0xBB, &[0x2A]),
    cmd(0xC0, &[0x2C]),
    cmd(0xC2, &[0x01]),
    cmd(0xC3, &[0x13]),
    cmd(0xC4, &[0x20]),
    cmd(0xC6, &[0x11]),
    cmd(0xD0, &[0xA4, 0xA1]),
    cmd(0xD6, &[0xA1]),
    cmd(
        0xE0,
        &[
            0xD0, 0x06, 0x06, 0x0E, 0x0D, 0x06, 0x2F, 0x3A, 0x47, 0x08, 0x15, 0x14, 0x2C, 0x33,
        ],
    ),
    cmd(
        0xE1,
        &[
            0xD0, 0x06, 0x06, 0x0E, 0x0D, 0x06, 0x2F, 0x3B, 0x47, 0x08, 0x15, 0x14, 0x2C, 0x33,
        ],
    ),
    cmd(0x29, &[]), // display on
    Command {
        code: 0x2C,
        params: &[],
        delay_ms: 10,
    }, // memory write
];

const COLUMNS: u8 = 0x2A;
const ROWS: u8 = 0x2B;
const MEMORY_WRITE: u8 = 0x2C;
const DISPLAY_OFF: u8 = 0x28;
const SLEEP_IN: u8 = 0x10;

/// The panel after `start`: the GPIO0 word with every bus pin idle.
pub struct Panel {
    shadow: u32,
}

impl Panel {
    /// Resets the panel and sends [`INIT`], with stock's timing.
    pub fn start(bus: &mut impl Bus) -> Self {
        reset_pin(bus);
        bus.delay_ms(50);
        gpio::drive(bus, PANEL_RESET, Level::Low);
        bus.delay_ms(150);
        gpio::drive(bus, PANEL_RESET, Level::High);
        bus.delay_ms(30);

        gpio::mux(bus, PANEL_READ, Function::Gpio);
        gpio::direction(bus, PANEL_READ, Direction::Out);
        gpio::drive(bus, PANEL_READ, Level::High);
        let panel = Self::claim_bus(bus);

        gpio::mux(bus, PANEL_RESET, Function::Gpio);
        gpio::direction(bus, PANEL_RESET, Direction::Out);
        gpio::drive(bus, PANEL_RESET, Level::Low);
        bus.delay_ms(10);
        gpio::drive(bus, PANEL_RESET, Level::High);
        bus.delay_ms(50);
        gpio::drive(bus, PANEL_RESET, Level::Low);
        bus.delay_ms(150);
        gpio::drive(bus, PANEL_RESET, Level::High);
        bus.delay_ms(120);
        // Stock sets the VOP's mode here, then waits 200 ms.
        bus.delay_ms(200);

        for command in INIT {
            panel.command(bus, command.code, command.params);
            if command.delay_ms > 0 {
                bus.delay_ms(command.delay_ms);
            }
        }
        panel
    }

    /// Where stock muxes the bus pins to the VOP, this muxes them to GPIO,
    /// idles them (WR and RD high, CS low) and makes them outputs.
    fn claim_bus(bus: &mut impl Bus) -> Self {
        for index in FIRST_BUS_PIN..=LAST_BUS_PIN {
            gpio::mux(bus, Pin::new(0, index), Function::Gpio);
        }
        gpio::mux(bus, PANEL_SELECT, Function::Gpio);
        let port = PANEL_SELECT.port();
        let shadow = (bus.read(gpio::data_register(port)) & !BUS_PINS) | RD;
        bus.write(gpio::data_register(port), shadow | WR);
        bus.modify(gpio::direction_register(port), |ddr| ddr | BUS_PINS);
        Self { shadow }
    }

    fn send(&self, bus: &mut impl Bus, byte: u8, data: bool) {
        let word = self.shadow | (byte as u32) << DATA_SHIFT | if data { DC } else { 0 };
        let port = gpio::data_register(PANEL_SELECT.port());
        // Two writes with WR low give the data its setup time; WR rising latches it.
        bus.write(port, word);
        bus.write(port, word);
        bus.write(port, word | WR);
    }

    pub fn command(&self, bus: &mut impl Bus, code: u8, params: &[u8]) {
        self.send(bus, code, false);
        for &byte in params {
            self.send(bus, byte, true);
        }
    }

    /// Fills a rectangle with one RGB565 colour. The rectangle must fit.
    pub fn fill(&self, bus: &mut impl Bus, x: u16, y: u16, width: u16, height: u16, colour: u16) {
        let count = usize::from(width) * usize::from(height);
        self.draw(
            bus,
            x,
            y,
            width,
            height,
            core::iter::repeat_n(colour, count),
        );
    }

    /// Writes RGB565 pixels into a rectangle, row by row from its top left.
    /// The rectangle must fit; `pixels` should cover it.
    pub fn draw(
        &self,
        bus: &mut impl Bus,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        pixels: impl IntoIterator<Item = u16>,
    ) {
        assert!(width > 0 && height > 0 && x + width <= WIDTH && y + height <= HEIGHT);
        let [x0, x1] = [x, x + width - 1].map(u16::to_be_bytes);
        let [y0, y1] = [y, y + height - 1].map(u16::to_be_bytes);
        self.command(bus, COLUMNS, &[x0[0], x0[1], x1[0], x1[1]]);
        self.command(bus, ROWS, &[y0[0], y0[1], y1[0], y1[1]]);
        self.command(bus, MEMORY_WRITE, &[]);
        for colour in pixels {
            let [high, low] = colour.to_be_bytes();
            self.send(bus, high, true);
            self.send(bus, low, true);
        }
    }

    /// Turns the display off and puts the panel to sleep, before power off.
    pub fn sleep(&self, bus: &mut impl Bus) {
        self.command(bus, DISPLAY_OFF, &[]);
        self.command(bus, SLEEP_IN, &[]);
        bus.delay_ms(5);
    }
}

fn reset_pin(bus: &mut impl Bus) {
    gpio::mux(bus, PANEL_RESET, Function::Gpio);
    gpio::direction(bus, PANEL_RESET, Direction::Out);
    gpio::drive(bus, PANEL_RESET, Level::High);
}
