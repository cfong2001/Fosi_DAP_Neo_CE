//! The drivers against stock DP3_V137's own routines, recorded under Unicorn
//! by `firmware/tests/stock_oracle.py` into `tests/stock/`.
//!
//! Board init, key init, the key scan, the wheel decoder and the backlight
//! must match stock access for access: same registers, values and order,
//! and the same delays. The panel's bus differs by design (GPIO instead of
//! stock's VOP; see `src/panel.rs`), so its check decodes both recordings
//! into panel bytes and pin changes, requires those to match, and accounts
//! for every access left over on either side.

use std::fs;

use neo_hal::{Bus, Reg, backlight, board, clock::Clocks, keys, panel::Panel};
use neo_hal_regs::fake::{Event, Recorder};
use neo_hal_regs::gpio2;

/// A fixture: register values to start from, then the recorded lines.
struct Fixture {
    recorder: Recorder,
    lines: Vec<String>,
}

fn fixture(name: &str) -> Fixture {
    let path = format!("{}/tests/stock/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut recorder = Recorder::new();
    let mut lines = Vec::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols[0] == "set" {
            recorder.set(Reg::at(hex(cols[1])), hex(cols[2]));
        } else {
            // Drop the register name the recorder appends for readers.
            let keep = if matches!(cols[0], "r" | "w") {
                3
            } else {
                cols.len()
            };
            lines.push(cols[..keep].join(" "));
        }
    }
    Fixture { recorder, lines }
}

fn hex(text: &str) -> u32 {
    u32::from_str_radix(text.trim_start_matches("0x"), 16).expect("hex")
}

fn events(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

fn assert_same(name: &str, stock: &[String], ours: &[String]) {
    for (index, (s, o)) in stock.iter().zip(ours).enumerate() {
        assert_eq!(
            s, o,
            "{name}: access {index} differs (stock first, then ours)"
        );
    }
    assert_eq!(
        stock.len(),
        ours.len(),
        "{name}: stock made {} accesses, ours {}",
        stock.len(),
        ours.len()
    );
}

fn exact(name: &str, run: impl FnOnce(&mut Recorder)) {
    let mut f = fixture(name);
    run(&mut f.recorder);
    assert_same(name, &f.lines, &events(&f.recorder.text()));
}

#[test]
fn board_init_matches_stock() {
    exact("board_init", |bus| board::run(bus, board::INIT));
}

#[test]
fn key_init_matches_stock() {
    exact("key_init", |bus| {
        keys::init(bus);
    });
}

#[test]
fn backlight_matches_stock() {
    // The fixture's pclk (24 MHz) and setting index 2.
    exact("backlight_on", |bus| {
        backlight::on(bus, 24_000_000, backlight::LOW_PERCENT[2])
    });
    exact("backlight_off", backlight::off);
}

#[test]
fn key_scan_matches_stock() {
    let f = fixture("key_scan");
    let mut cases = f.lines.split(|line| line.starts_with("case")).skip(1);
    for pins in [0, 1 << 14, 1 << 5, 1 << 5 | 1 << 14] {
        let case = cases.next().expect("one case per pin combination");
        let (mask, reads) = case.split_last().unwrap();
        let mut bus = Recorder::new();
        bus.set(gpio2::EXT_PORT, pins);
        let keys = keys::scan(&mut bus);
        assert_same(&format!("key_scan {pins:#x}"), reads, &events(&bus.text()));
        assert_eq!(
            *mask,
            format!("mask {:#06x}", keys.stock_mask()),
            "pins {pins:#x}"
        );
    }
}

#[test]
fn wheel_matches_stock_step_for_step() {
    let f = fixture("wheel");
    let mut bus = Recorder::new();
    let mut wheel = keys::init(&mut bus);
    for line in &f.lines {
        let v: Vec<u32> = line
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect();
        bus.set(gpio2::EXT_PORT, v[0] << 12 | v[1] << 13);
        keys::poll_wheel(&mut bus, &mut wheel);
        let ours = [wheel.rising as u32, wheel.falling as u32, wheel.total];
        assert_eq!(ours, [v[2], v[3], v[4]], "after a={} b={}", v[0], v[1]);
    }
}

/// What a panel recording means: pin changes, bus bytes, delays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panelled {
    Mux(u8, u8, u32),
    Dir(u8, u8, bool),
    Level(u8, u8, bool),
    Pull(u8, u8, bool),
    Command(u8),
    Data(u8),
    Delay(u32),
    Vop(u32, u32),
}

const GRF: u32 = 0x5001_0000;
const GPIO: [u32; 3] = [0x4016_0000, 0x4017_0000, 0x5003_0000];
const WR: u32 = 1 << 24;
const DC: u32 = 1 << 25;
const BUS_SIGNALS: u32 = 0xFF << 16 | WR | DC;

/// Decodes one recording. A WR rising edge on GPIO0 while WR is an output
/// latches a byte, as the panel sees it; stock's VOP writes are decoded by
/// register.
fn decode(start: &Recorder, lines: &[String]) -> Vec<Panelled> {
    let mut dr = GPIO.map(|base| start.get(Reg::at(base)));
    let mut ddr = GPIO.map(|base| start.get(Reg::at(base + 4)));
    let mut out = Vec::new();
    for line in lines {
        let cols: Vec<&str> = line.split_whitespace().collect();
        match cols[0] {
            "d" => out.push(Panelled::Delay(cols[1].parse().unwrap())),
            "w" => {
                let (address, value) = (hex(cols[1]), hex(cols[2]));
                let port = GPIO
                    .iter()
                    .position(|&base| address & !0xFF == base)
                    .map(|p| p as u8);
                match (address, port) {
                    (0x6007_0000..=0x6007_00FF, _) => match address & 0xFF {
                        0x28 => out.push(Panelled::Command(value as u8)),
                        0x2C => out.push(Panelled::Data(value as u8)),
                        offset => out.push(Panelled::Vop(offset, value)),
                    },
                    (GRF..=0x5001_005F, _) => {
                        let offset = address - GRF;
                        let (port, group, pull) = (
                            (offset / 0x20) as u8,
                            (offset % 0x10 / 4) as u8,
                            offset % 0x20 >= 0x10,
                        );
                        let width = if pull { 1 } else { 2 };
                        for slot in 0..8u8 {
                            let shift = width * slot as u32;
                            let field = ((1 << width) - 1) << shift;
                            if value >> 16 & field != 0 {
                                let pin = group * 8 + slot;
                                let bits = (value & field) >> shift;
                                out.push(if pull {
                                    Panelled::Pull(port, pin, bits != 0)
                                } else {
                                    Panelled::Mux(port, pin, bits)
                                });
                            }
                        }
                    }
                    (_, Some(p)) if address & 0xFF == 4 => {
                        changed(ddr[p as usize], value, |pin, on| {
                            out.push(Panelled::Dir(p, pin, on))
                        });
                        ddr[p as usize] = value;
                    }
                    (_, Some(p)) if address & 0xFF == 0 => {
                        let old = dr[p as usize];
                        let signals = if p == 0 { BUS_SIGNALS } else { 0 };
                        changed(old & !signals, value & !signals, |pin, on| {
                            out.push(Panelled::Level(p, pin, on))
                        });
                        if p == 0 && ddr[0] & WR != 0 && old & WR == 0 && value & WR != 0 {
                            let byte = (value >> 16) as u8;
                            out.push(if value & DC != 0 {
                                Panelled::Data(byte)
                            } else {
                                Panelled::Command(byte)
                            });
                        }
                        dr[p as usize] = value;
                    }
                    _ => panic!("unexpected panel access {line}"),
                }
            }
            _ => {}
        }
    }
    out
}

fn changed(old: u32, new: u32, mut report: impl FnMut(u8, bool)) {
    for pin in 0..32u8 {
        if (old ^ new) >> pin & 1 != 0 {
            report(pin, new >> pin & 1 != 0);
        }
    }
}

#[test]
fn panel_init_sends_stocks_bytes_with_stocks_reset_timing() {
    let f = fixture("lcd_init");
    let stock = decode(&f.recorder, &f.lines);
    let mut bus = fixture("lcd_init").recorder;
    Panel::start(&mut bus);
    let ours = decode(&fixture("lcd_init").recorder, &events(&bus.text()));

    // Reset (GPIO2.15) and RD (GPIO0.12) changes, delays and bytes, in order.
    let shared = |e: &Panelled| match *e {
        Panelled::Mux(p, n, _)
        | Panelled::Dir(p, n, _)
        | Panelled::Level(p, n, _)
        | Panelled::Pull(p, n, _) => (p, n) == (2, 15) || (p, n) == (0, 12),
        Panelled::Vop(..) => false,
        _ => true,
    };
    let (stock_shared, stock_rest): (Vec<_>, Vec<_>) = stock.iter().copied().partition(shared);
    let (ours_shared, ours_rest): (Vec<_>, Vec<_>) = ours.iter().copied().partition(shared);
    assert_eq!(stock_shared, ours_shared);
    assert!(
        stock_shared
            .iter()
            .filter(|e| matches!(e, Panelled::Command(_) | Panelled::Data(_)))
            .count()
            >= 60
    );

    // What is left is the bus itself: stock muxes GPIO0.15-25 to the VOP and
    // sets the VOP's mode; ours muxes them to GPIO and makes them outputs.
    let bus_pin = |p: u8, n: u8| p == 0 && (15..=25).contains(&n);
    for e in &stock_rest {
        assert!(
            matches!(*e, Panelled::Mux(p, n, 1) if bus_pin(p, n))
                || matches!(e, Panelled::Vop(0, _)),
            "stock only: {e:?}"
        );
    }
    for e in &ours_rest {
        assert!(
            matches!(*e, Panelled::Mux(p, n, 0) | Panelled::Dir(p, n, true) if bus_pin(p, n)),
            "ours only: {e:?}"
        );
    }
    assert_eq!(
        stock_rest
            .iter()
            .filter(|e| matches!(e, Panelled::Mux(..)))
            .count(),
        11
    );
    assert_eq!(
        ours_rest
            .iter()
            .filter(|e| matches!(e, Panelled::Mux(..)))
            .count(),
        11
    );
}

#[test]
fn boot_clock_words_decode_to_a_tick() {
    let mut bus = Recorder::new();
    let clocks = Clocks::from_words(neo_hal::clock::ClockWords::read(&mut bus));
    assert_eq!(clocks.core_hz, 24_000_000);
    neo_hal::clock::start_tick(&mut bus, clocks.core_hz);
    assert!(
        bus.events
            .contains(&Event::Write(neo_hal_regs::syst::RVR, 23_999))
    );
    bus.delay_ms(1);
}

#[test]
fn adc_matches_stock() {
    use neo_hal::adc;
    use neo_hal_regs::saradc;
    let mut f = fixture("adc");
    let bus = &mut f.recorder;
    adc::init(bus);
    let mut ours = vec!["case init".to_string()];
    ours.extend(events(&bus.text()));
    bus.events.clear();
    adc::start(bus, adc::LADDER_CHANNEL);
    ours.push("case start 1".into());
    ours.extend(events(&bus.text()));
    bus.events.clear();
    // The fixture's reading, and the done bit the conversion sets.
    bus.set(saradc::DATA, 37);
    bus.set(
        saradc::CTRL,
        bus.get(saradc::CTRL) | saradc::CTRL_DONE.mask(),
    );
    assert!(adc::done(bus));
    bus.events.clear();
    assert_eq!(adc::take(bus), 37);
    ours.push("case isr 37".into());
    ours.extend(events(&bus.text()));
    assert_same("adc", &f.lines, &ours);
}
