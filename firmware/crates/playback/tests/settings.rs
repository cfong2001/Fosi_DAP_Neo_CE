//! The settings file: what it writes reads back, and what it cannot use
//! stays at its default.

use neo_eq::presets::{self, Bank, Choice, Name, SLOTS};
use neo_playback::Repeat;
use neo_playback::dsp::Design;
use neo_playback::dsp::{Cross, Preamp, RgMode};
use neo_playback::settings::{BtDevice, MAX_BYTES, Path, ScopeKind, Settings, UsbMode};

#[test]
fn every_setting_reads_back_and_the_file_keeps_its_length() {
    let mut s = Settings {
        volume: 77,
        ..Settings::default()
    };
    s.eq.enabled = true;
    s.eq.gains[0] = 60;
    s.eq.gains[30] = -120;
    s.eq.preamp = Preamp::Fixed(-45);
    s.rg.mode = RgMode::Album;
    s.rg.preamp = 30;
    s.rg.clip_protect = false;
    s.scope = ScopeKind::Playlist;
    s.playlist = Path::new("/Lists/Road trip.m3u8");
    s.shuffle = true;
    s.repeat = Repeat::One;
    s.jack_pause = false;
    s.usb_mode = UsbMode::Dac;
    s.usb_eq = true;
    s.last = Path::new("/Music/Artist Ä/日本語/02 - Café.flac");
    s.last_frame = 1_234_567;
    s.order_seed = 0xDEAD_BEEF;
    s.order_first = Path::new("/Music/First.flac");
    s.look.lyrics = true;
    s.look.motion = false;
    s.look.visualizer = false;
    s.look.menu = 1;
    s.look.player = 0;
    s.look.focus = false;
    s.look.dac_gain_high = true;
    s.look.balance = -7;
    s.crossfeed = Cross::Medium;
    s.look.bluetooth = true;
    s.look.clock_24h = false;
    s.bt_device = Some(BtDevice {
        address: [0x11, 0x22, 0x33, 0xAA, 0xBB, 0xCC],
        name: Name::new("Café buds"),
    });
    let mut file = [b'#'; 1024];
    let len = s.write(&mut file).unwrap();
    assert!(file[len..].iter().all(|&b| b == b'\n'));
    assert!(file.starts_with(b"neo-settings 1\nvolume 77\n"));
    let text = core::str::from_utf8(&file[..len]).unwrap();
    assert!(text.contains("\nbluetooth on\nclock 12h\nbt-device 11:22:33:AA:BB:CC Café buds\n"));
    assert_eq!(Settings::parse(&file), s);
    assert_eq!(Settings::parse(&file[..len]), s);
    // Paths at the limit, and the longest text, fit MAX_BYTES.
    s.last = Path::new(&"é".repeat(400));
    s.playlist = s.last;
    s.order_first = s.last;
    s.eq.gains = [-120; 31];
    s.eq_preset = Name::new(&"é".repeat(20));
    s.bt_device.as_mut().unwrap().name = Name::new(&"é".repeat(20));
    for slot in 0..SLOTS {
        s.eq_bank.add(Choice::Card, &[-120; 31]);
        let c = s.eq_bank.slots[slot].as_mut().unwrap();
        c.name = Name::new(&format!("{slot}{}", "é".repeat(20)));
    }
    let mut big = [0u8; MAX_BYTES];
    assert!(s.write(&mut big).is_some());
    assert_eq!(Settings::parse(&big), s);
    assert!(s.write(&mut [0u8; 64]).is_none());
}

#[test]
fn unknown_or_bad_lines_keep_defaults() {
    let d = Settings::default();
    assert_eq!(Settings::parse(b""), d);
    assert_eq!(Settings::parse(b"neo-settings 2\nvolume 10\n"), d);
    let s = Settings::parse(
        b"neo-settings 1\r\nvolume 300\r\ncolour blue\r\neq on\r\neq-gains 1 2 3\r\n\
          replaygain loud\r\nrepeat all\r\nlast-frame x\r\neq-preamp -999\r\n",
    );
    assert_eq!(s.volume, d.volume);
    assert!(s.eq.enabled);
    assert_eq!(s.eq.gains, d.eq.gains, "a short gain list is ignored");
    assert_eq!(s.eq.preamp, Preamp::Fixed(-240));
    assert_eq!(s.rg, d.rg);
    assert_eq!(s.repeat, Repeat::All);
    assert_eq!(s.last_frame, 0);
    assert!(!s.look.lyrics, "lyrics are off by default");
    assert!(Settings::parse(b"neo-settings 1\nlyrics on\n").look.lyrics);
    assert!(s.look.motion && s.look.visualizer, "both on by default");
    let still = Settings::parse(b"neo-settings 1\nmotion off\nvisualizer off\n").look;
    assert!(!still.motion && !still.visualizer);
    assert_eq!(
        (s.look.menu, s.look.player),
        (0, 2),
        "dark menus, theater player"
    );
    let look = |f: &[u8]| {
        let l = Settings::parse(f).look;
        (l.menu, l.player)
    };
    assert_eq!(look(b"neo-settings 1\nmenu light\nplayer dark\n"), (1, 0));
    assert_eq!(
        look(b"neo-settings 1\nmenu plaid\n"),
        (0, 2),
        "an unknown name keeps the default"
    );
    // Files from before: `theme` set both, `theater` the player's.
    assert_eq!(look(b"neo-settings 1\ntheme light\ntheater on\n"), (1, 2));
    assert_eq!(look(b"neo-settings 1\ntheme light\ntheater off\n"), (1, 1));
    assert_eq!(look(b"neo-settings 1\ntheme dark\ntheater off\n"), (0, 0));
    assert!(
        !Settings::parse(b"neo-settings 1\nlyrics maybe\n")
            .look
            .lyrics
    );
}

#[test]
fn custom_presets_and_the_preset_name_read_back() {
    let mut s = Settings::default();
    let rock = presets::gains(11);
    let mut edited = rock;
    edited[3] = -35;
    let slot = s.eq_bank.add(Choice::BuiltIn(11), &edited).unwrap();
    s.eq_bank.add(Choice::Card, &[5; 31]).unwrap();
    s.eq_bank.add(Choice::Card, &[9; 31]).unwrap();
    s.eq_bank.remove(1);
    let reused = s.eq_bank.add(Choice::Off, &[-7; 31]).unwrap();
    assert_eq!(reused, 1, "a freed slot is reused");
    s.eq.enabled = true;
    s.eq.gains = edited;
    s.eq_preset = Name::new("Rock edit");
    let mut file = [0u8; MAX_BYTES];
    let len = s.write(&mut file).unwrap();
    let text = core::str::from_utf8(&file[..len]).unwrap();
    assert!(text.contains("\neq-preset Rock edit\n"), "{text}");
    assert!(text.contains("\neq-custom-2 Custom 1: -7 -7 "), "{text}");
    assert!(text.contains("\neq-custom-3 Custom 2: 9 9 "), "{text}");
    let back = Settings::parse(&file);
    assert_eq!(back, s);
    assert_eq!(back.eq_bank.len(), 3);
    assert_eq!(
        back.eq_bank
            .choose(true, &back.eq.gains, Some(back.eq_preset.as_str())),
        Choice::Custom(slot)
    );
    // A second write of what was read is the same file.
    let mut again = [0u8; MAX_BYTES];
    assert_eq!(back.write(&mut again), Some(len));
    assert_eq!(file, again);
}

#[test]
fn an_older_file_sounds_the_same() {
    // Written before custom presets: no eq-preset, no eq-custom lines.
    let gains = "60 55 48 40 30 20 10 5 -10 -15 -20 -18 -12 -5 3 5 12 20 30 25 15 8 -20 -35 -50 -30 10 40 60 80 -40";
    let old = format!("neo-settings 1\nvolume 40\neq on\neq-gains {gains}\neq-preamp -35\n");
    let s = Settings::parse(old.as_bytes());
    assert!(s.eq.enabled);
    assert_eq!(s.eq.gains[29], 80);
    assert_eq!(s.eq.preamp, Preamp::Fixed(-35));
    assert_eq!(s.eq_bank, Bank::EMPTY);
    assert_eq!(s.eq_preset.as_str(), "");
    assert_eq!(s.eq_bank.choose(true, &s.eq.gains, None), Choice::Card);
    // The same design, so the same sound, after a round trip.
    let mut file = [0u8; MAX_BYTES];
    s.write(&mut file).unwrap();
    let back = Settings::parse(&file);
    for rate in [44100, 48000, 96000] {
        let (a, b) = (Design::new(&s.eq, rate), Design::new(&back.eq, rate));
        assert_eq!(a.bands, b.bands);
        assert_eq!(a.preamp, b.preamp);
    }
    // An old file's built-in shapes that match no preset now read as the
    // card's own curve; flat with EQ off stays off.
    let off = Settings::parse(b"neo-settings 1\neq off\n");
    assert_eq!(
        off.eq_bank.choose(off.eq.enabled, &off.eq.gains, None),
        Choice::Off
    );
}

#[test]
fn bad_custom_lines_are_ignored() {
    let s = Settings::parse(
        b"neo-settings 1\neq-custom-0 A: 1\neq-custom-9 B: 1\neq-custom-2 : 1 2\n\
          eq-custom-3 Short: 1 2 3\neq-custom-4 No colon 1 2 3\neq-customs-1 C: 1\n",
    );
    assert_eq!(s.eq_bank, Bank::EMPTY);
    let line = format!("neo-settings 1\neq-custom-8 Loud: {}\n", "999 ".repeat(31));
    let s = Settings::parse(line.as_bytes());
    assert_eq!(s.eq_bank.slots[7].unwrap().gains, [120; 31], "gains clamp");
    assert_eq!(s.eq_bank.slots[7].unwrap().name.as_str(), "Loud");
}

#[test]
fn the_dac_gain_and_balance_read_back_and_an_older_file_keeps_low_and_centre() {
    let old = Settings::parse(b"neo-settings 1\nvolume 40\ndac-filter 2\n");
    assert!(
        !old.look.dac_gain_high,
        "an older file keeps stock's low gain"
    );
    assert_eq!(old.look.balance, 0, "and the channels centred");
    let s = Settings::parse(b"neo-settings 1\ndac-gain high\nbalance 12\n");
    assert!(s.look.dac_gain_high);
    assert_eq!(s.look.balance, 12);
    let bad = Settings::parse(b"neo-settings 1\ndac-gain loud\nbalance -13\nbalance x\n");
    assert_eq!(bad.look, Settings::default().look);
    let mut file = [0u8; MAX_BYTES];
    let len = s.write(&mut file).unwrap();
    let text = core::str::from_utf8(&file[..len]).unwrap();
    assert!(text.contains("\ndac-gain high\nbalance 12\n"), "{text}");
}

#[test]
fn the_crossfeed_reads_back_and_is_off_by_default() {
    assert_eq!(Settings::parse(b"neo-settings 1\n").crossfeed, Cross::Off);
    for (name, cross) in ["off", "light", "medium", "strong"].iter().zip(Cross::ALL) {
        let line = format!("crossfeed {name}\n");
        let s = Settings::parse(format!("neo-settings 1\n{line}").as_bytes());
        assert_eq!(s.crossfeed, cross);
        let mut file = [0u8; MAX_BYTES];
        let len = s.write(&mut file).unwrap();
        assert!(core::str::from_utf8(&file[..len]).unwrap().contains(&line));
    }
    let bad = Settings::parse(b"neo-settings 1\ncrossfeed loud\n");
    assert_eq!(bad.crossfeed, Cross::Off);
}

#[test]
fn bluetooth_and_clock_default_off_and_24_hour_and_bad_devices_are_dropped() {
    let s = Settings::parse(b"neo-settings 1\n");
    assert!(!s.look.bluetooth && s.look.clock_24h && s.bt_device.is_none());
    for bad in [
        "11:22:33:44:55",
        "11:22:33:44:55:66:77 x",
        "11:22:33:44:55:GG x",
    ] {
        let text = format!("neo-settings 1\nbt-device {bad}\n");
        assert!(
            Settings::parse(text.as_bytes()).bt_device.is_none(),
            "{bad}"
        );
    }
    let s = Settings::parse(b"neo-settings 1\nbt-device 01:02:03:04:05:06\n");
    assert_eq!(s.bt_device.unwrap().address, [1, 2, 3, 4, 5, 6]);
}

#[test]
fn the_usb_mode_defaults_to_the_disk_and_ignores_what_it_cannot_read() {
    let s = Settings::default();
    assert_eq!(s.usb_mode, UsbMode::Disk);
    assert!(!s.usb_eq);
    let read = |text: &str| Settings::parse(text.as_bytes());
    let file = "neo-settings 1\nusb-mode dac\nusb-eq on\n";
    assert_eq!(read(file).usb_mode, UsbMode::Dac);
    assert!(read(file).usb_eq);
    // A file from before the keys, and bad values, keep the defaults.
    assert_eq!(read("neo-settings 1\nvolume 40\n").usb_mode, UsbMode::Disk);
    assert_eq!(
        read("neo-settings 1\nusb-mode dsc\nusb-eq maybe\n"),
        read("neo-settings 1\n")
    );
    // Written as plain words in the file.
    let mut out = [0u8; 1024];
    let s = Settings {
        usb_mode: UsbMode::Dac,
        ..Settings::default()
    };
    let len = s.write(&mut out).unwrap();
    let text = core::str::from_utf8(&out[..len]).unwrap();
    assert!(text.contains("\nusb-mode dac\nusb-eq off\n"));
}

/// The city's world: a number and two sliders, which a listener may write by
/// hand.
#[cfg(feature = "map")]
#[test]
fn the_world_reads_back_and_takes_what_it_can() {
    let mut s = Settings::default();
    assert_eq!(s.look.world, (0, 0, 0), "the card's own world");
    s.look.world = (u32::MAX, -100, 35);
    let mut file = [b'#'; 1024];
    let len = s.write(&mut file).unwrap();
    let text = core::str::from_utf8(&file[..len]).unwrap();
    assert!(text.contains("\nworld 4294967295\nwarmth -100\nrain 35\n"));
    assert_eq!(Settings::parse(&file), s);
    for (lines, world) in [
        ("world 2026", (2026, 0, 0)),
        ("world 7\nwarmth 300\nrain -101", (7, 100, -100)),
        ("world -1\nwarmth hot\nrain", (0, 0, 0)),
        ("world 4294967296\nrain 5", (0, 0, 5)),
    ] {
        let file = format!("neo-settings 1\n{lines}\n");
        assert_eq!(
            Settings::parse(file.as_bytes()).look.world,
            world,
            "{lines}"
        );
    }
}
