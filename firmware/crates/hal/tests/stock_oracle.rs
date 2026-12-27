//! The drivers against stock DP3_V137's own routines, recorded under Unicorn
//! by `firmware/tests/stock_oracle.py` into `tests/stock/`.
//!
//! Board init, key init, the key scan, the wheel decoder and the backlight
//! must match stock access for access: same registers, values and order,
//! and the same delays. So must the panel's init, window, standby, bus
//! timing and VOP DMA start; its pixel paths are checked by the panel
//! memory they leave, against stock's row-by-row DMATranfer. So must the
//! boot clock switch, and every fixture was recorded with the clock record
//! that switch leaves.

use std::fs;

use neo_hal::clock::{self, Clocks, LOSSLESS};
use neo_hal::panel::{Panel, Timing};
use neo_hal::{Bus, Reg, backlight, board, keys};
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
    // The fixture's pclk (the lossless profile's) and setting index 2.
    exact("backlight_on", |bus| {
        backlight::on(bus, LOSSLESS.clocks().pclk_hz, backlight::LOW_PERCENT[2])
    });
    exact("backlight_off", backlight::off);
}

/// The boot start is stock's but for the duty: the whole period low, dark,
/// for the main loop to fade in from (unit 4h).
#[test]
fn backlight_starts_as_stock_but_dark() {
    let mut f = fixture("backlight_on");
    let pclk_hz = LOSSLESS.clocks().pclk_hz;
    backlight::Backlight::start(&mut f.recorder, pclk_hz);
    let period = pclk_hz / backlight::PWM_HZ;
    let stock: Vec<String> = f
        .lines
        .iter()
        .map(|line| {
            if line.starts_with("w 0x400f0008 ") {
                format!("w 0x400f0008 {period:#010x}")
            } else {
                line.clone()
            }
        })
        .collect();
    assert_same("backlight_on", &stock, &events(&f.recorder.text()));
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
    keys::init(&mut bus);
    let (a, b) = keys::levels(&mut bus);
    let mut wheel = keys::Wheel::new(a, b);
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

fn ours(bus: &mut Recorder, case: String, run: impl FnOnce(&mut Recorder)) -> Vec<String> {
    bus.events.clear();
    run(bus);
    let mut lines = vec![case];
    lines.extend(events(&bus.text()));
    lines
}

fn panel() -> Panel {
    Panel::start(&mut Recorder::new(), Timing::stock(24_000_000))
}

/// Stock's panel init but for the reset and the waits (unit 4h): stock's
/// bus pins block as it is, then one reset pulse where stock gives three
/// (low 20 us and 120 ms after, rounded to the tick), then stock's bypass
/// and every command and data byte in order, with 10 ms after sleep out in
/// place of 200 + 120 ms and no wait after memory write in place of 10 ms
/// (crates/hal/src/panel.rs gives each wait's datasheet source).
#[test]
fn panel_init_is_stocks_after_the_bus_timing_but_for_the_reset_and_waits() {
    let mut f = fixture("lcd_init");
    let timing = Timing::safe(LOSSLESS.clocks().system_hz);
    Panel::start(&mut f.recorder, timing);
    let ours = events(&f.recorder.text());
    assert_eq!(ours[0], format!("w 0x60070008 {:#010x}", timing.word()));
    let at = |line: &str| f.lines.iter().position(|l| l == line).unwrap();
    let pins = at("w 0x50010004 0x03000000")..=at("w 0x50010004 0xc0004000");
    let bypass = at("w 0x60070000 0x00000800");
    let mut want: Vec<String> = f.lines[pins].to_vec();
    want.extend(
        [
            "w 0x50010044 0xc0000000",
            "r 0x50030004 0x80000001",
            "w 0x50030004 0x80008001",
            "r 0x50030000 0x80000001",
            "w 0x50030000 0x80000001",
            "d 2",
            "r 0x50030000 0x80000001",
            "w 0x50030000 0x80008001",
            "d 121",
        ]
        .map(String::from),
    );
    for line in &f.lines[bypass..] {
        match line.as_str() {
            "d 200" | "d 10" => {}
            "d 120" => want.push("d 11".into()),
            _ => want.push(line.clone()),
        }
    }
    assert_same("lcd_init", &want, &ours[1..]);
}

#[test]
fn bus_timing_is_stocks_at_every_clock() {
    let f = fixture("vop_timing");
    let mut ours = Vec::new();
    let lossless = LOSSLESS.clocks().system_hz;
    for hz in [24, 48, 96, 150, 200]
        .map(|mhz| mhz * 1_000_000)
        .into_iter()
        .chain([lossless])
    {
        ours.push(format!("case {hz}"));
        ours.push(format!("w 0x60070008 {:#010x}", Timing::stock(hz).word()));
    }
    assert_same("vop_timing", &f.lines, &ours);
}

#[test]
fn window_is_stocks_set_window() {
    let mut f = fixture("lcd_window");
    let panel = panel();
    let mut lines = Vec::new();
    for [x0, y0, x1, y1] in [[0, 0, 239, 319], [16, 40, 223, 63]] {
        lines.extend(ours(
            &mut f.recorder,
            format!("case {x0} {y0} {x1} {y1}"),
            |bus| panel.window(bus, x0, y0, x1, y1),
        ));
    }
    assert_same("lcd_window", &f.lines, &lines);
}

#[test]
fn sleep_is_stocks_standby_once_idle() {
    let mut f = fixture("lcd_standby");
    let standby: Vec<String> = f
        .lines
        .iter()
        .skip(1)
        .take_while(|line| !line.starts_with("case"))
        .cloned()
        .collect();
    let panel = panel();
    let lines = ours(&mut f.recorder, String::new(), |bus| panel.sleep(bus));
    // The idle check (the channel, the VOP), stock's standby, the 5 ms.
    assert!(lines[1].starts_with("r 0x600003a0") && lines[2].starts_with("r 0x60070024"));
    assert_eq!(lines.last().unwrap(), "d 5");
    assert_same("lcd_standby", &standby, &lines[3..lines.len() - 1]);
}

#[test]
fn display_dma_is_stocks_vop_channel_start() {
    let mut f = fixture("vop_dma");
    let mut lines = Vec::new();
    for words in [1920, 120] {
        lines.extend(ours(
            &mut f.recorder,
            format!("case start 0 0x03010000 {words}"),
            |bus| neo_hal::panel::start_dma(bus, 0x0301_0000, words),
        ));
        // The block done: the controller clears the channel's enable.
        f.recorder.set(neo_hal_regs::dmac::CH_EN, 0);
    }
    assert_same("vop_dma", &f.lines, &lines);
}

/// The panel's memory after a recording, as the VOP and an ST7789V would
/// leave it: CMD is a command byte; DATA is one byte with no split, two
/// (high first) with split two, four (each halfword high first, the lower
/// one first) with split four; enabling DMA channel 0 sends its block of
/// words from `memory` as DATA words.
fn panel_memory(lines: &[String], memory: &[(u32, u16)]) -> Vec<u16> {
    let mut frame = vec![0u16; 240 * 320];
    let (mut con, mut sar, mut words) = (0, 0, 0);
    let (mut code, mut params) = (0u8, Vec::new());
    let mut window = [0u16, 0, 239, 319];
    let (mut at, mut high) = ((0u16, 0u16), None);
    let mut byte = |b: u8, command: bool| {
        if command {
            (code, high) = (b, None);
            params.clear();
            if b == 0x2C {
                at = (window[0], window[1]);
            }
            return;
        }
        match code {
            0x2A | 0x2B => {
                params.push(b);
                if params.len() == 4 {
                    let i = if code == 0x2A { 0 } else { 1 };
                    window[i] = u16::from_be_bytes([params[0], params[1]]);
                    window[i + 2] = u16::from_be_bytes([params[2], params[3]]);
                }
            }
            0x2C => match high.take() {
                None => high = Some(b),
                Some(h) => {
                    frame[at.1 as usize * 240 + at.0 as usize] = u16::from_be_bytes([h, b]);
                    at = if at.0 < window[2] {
                        (at.0 + 1, at.1)
                    } else {
                        (window[0], at.1 + 1)
                    };
                }
            },
            _ => {}
        }
    };
    let data = |byte: &mut dyn FnMut(u8, bool), con: u32, value: u32| {
        let halves = [value as u16, (value >> 16) as u16];
        match con >> 1 & 3 {
            0 => byte(value as u8, false),
            1 => halves[0]
                .to_be_bytes()
                .into_iter()
                .for_each(|b| byte(b, false)),
            _ => halves
                .iter()
                .flat_map(|h| h.to_be_bytes())
                .for_each(|b| byte(b, false)),
        }
    };
    for line in lines {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols[0] != "w" {
            continue;
        }
        let (address, value) = (hex(cols[1]), hex(cols[2]));
        match address {
            0x6007_0000 => con = value,
            0x6007_0028 => byte(value as u8, true),
            0x6007_002C => data(&mut byte, con, value),
            0x6000_0000 => sar = value,
            0x6000_001C => words = value,
            0x6000_03A0 if value & 0x101 == 0x101 => {
                let pixel = |a: u32| memory.iter().find(|m| m.0 == a).unwrap().1;
                for i in 0..words {
                    let a = sar + 4 * i;
                    let word = u32::from(pixel(a)) | u32::from(pixel(a + 2)) << 16;
                    data(&mut byte, con, word);
                }
            }
            _ => {}
        }
    }
    frame
}

#[test]
fn draw_and_send_leave_stocks_pixels() {
    let f = fixture("lcd_draw");
    let base = 0x0301_0000;
    let pixels: Vec<u16> = (0..12u16)
        .map(|i| 0xF800u16.wrapping_add(0x0841 * i))
        .collect();
    let memory: Vec<(u32, u16)> = (0..12u32)
        .map(|i| (base + 2 * i, pixels[i as usize]))
        .collect();
    let stock = panel_memory(&f.lines, &memory);
    assert_eq!(stock[5 * 240 + 2], 0xF800);
    assert_eq!(stock.iter().filter(|&&p| p != 0).count(), 12);

    let panel = panel();
    let mut bus = Recorder::new();
    panel.draw(&mut bus, 2, 5, 4, 3, pixels.iter().copied());
    assert_eq!(panel_memory(&events(&bus.text()), &memory), stock);

    let mut bus = Recorder::new();
    panel.send(&mut bus, 2, 5, 4, 3, base);
    assert_eq!(panel_memory(&events(&bus.text()), &memory), stock);
}

/// Answers each read with the value stock read at the same step, so the
/// PLL reports lock when it did for stock.
struct Replay<'a> {
    stock: &'a [String],
    recorder: Recorder,
}

impl Bus for Replay<'_> {
    fn read(&mut self, reg: Reg) -> u32 {
        let step = self.recorder.events.len();
        if let Some(line) = self.stock.get(step) {
            let cols: Vec<&str> = line.split(' ').collect();
            if cols[0] == "r" && hex(cols[1]) == reg.address() {
                self.recorder.set(reg, hex(cols[2]));
            }
        }
        self.recorder.read(reg)
    }
    fn write(&mut self, reg: Reg, value: u32) {
        self.recorder.write(reg, value)
    }
    fn delay_ms(&mut self, ms: u32) {
        self.recorder.delay_ms(ms)
    }
}

#[test]
fn boot_clocks_are_stocks_lossless_switch() {
    let f = fixture("clock_apply");
    let (record, stock) = f.lines.split_last().unwrap();
    let mut bus = Replay {
        stock,
        recorder: f.recorder,
    };
    let clocks = clock::apply(&mut bus, LOSSLESS);
    assert_same("clock_apply", stock, &events(&bus.recorder.text()));
    // Stock's record: the PLL at +0x00, the system core's stclk and hclk
    // at +0x14 and +0x18, core 1's at +0x20 and +0x24, pclk at +0x2c.
    let hz: Vec<u32> = record
        .split(' ')
        .skip(1)
        .map(|n| n.parse().unwrap())
        .collect();
    let Clocks {
        pll_hz,
        system_hz,
        system_stclk_hz,
        pclk_hz,
        calc_hz,
        calc_stclk_hz,
    } = clocks;
    assert_eq!(
        [hz[0], hz[5], hz[6], hz[8], hz[9], hz[11]],
        [
            pll_hz,
            system_stclk_hz,
            system_hz,
            calc_stclk_hz,
            calc_hz,
            pclk_hz
        ]
    );
    // The tick runs from the same core clock stock's does, every 1 ms
    // rather than stock's 10.
    let mut bus = Recorder::new();
    clock::start_tick(&mut bus, clocks.system_hz);
    assert!(
        bus.events
            .contains(&Event::Write(neo_hal_regs::syst::RVR, 205_713))
    );
}

#[test]
fn lower_profiles_are_stocks_changes_from_lossless() {
    use neo_hal::clock::{AAC, FLOOR, MP3, OGG};
    for (name, profile) in [
        ("clock_floor", FLOOR),
        ("clock_mp3", MP3),
        ("clock_aac", AAC),
        ("clock_ogg", OGG),
    ] {
        let f = fixture(name);
        let (record, stock) = f.lines.split_last().unwrap();
        let mut bus = Replay {
            stock,
            recorder: f.recorder,
        };
        let clocks = clock::apply(&mut bus, profile);
        assert_same(name, stock, &events(&bus.recorder.text()));
        let hz: Vec<u32> = record
            .split(' ')
            .skip(1)
            .map(|n| n.parse().unwrap())
            .collect();
        assert_eq!(
            [hz[0], hz[5], hz[6], hz[8], hz[9], hz[11]],
            [
                clocks.pll_hz,
                clocks.system_stclk_hz,
                clocks.system_hz,
                clocks.calc_stclk_hz,
                clocks.calc_hz,
                clocks.pclk_hz
            ],
            "{name}"
        );
    }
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
