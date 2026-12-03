//! The settings file: what it writes reads back, and what it cannot use
//! stays at its default.

use neo_playback::Repeat;
use neo_playback::dsp::{Preamp, RgMode};
use neo_playback::settings::{MAX_BYTES, Path, ScopeKind, Settings};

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
    s.last = Path::new("/Music/Artist Ä/日本語/02 - Café.flac");
    s.last_frame = 1_234_567;
    s.order_seed = 0xDEAD_BEEF;
    s.order_first = Path::new("/Music/First.flac");
    s.look.lyrics = true;
    s.look.focus = false;
    let mut file = [b'#'; 1024];
    let len = s.write(&mut file).unwrap();
    assert!(file[len..].iter().all(|&b| b == b'\n'));
    assert!(file.starts_with(b"neo-settings 1\nvolume 77\n"));
    assert_eq!(Settings::parse(&file), s);
    assert_eq!(Settings::parse(&file[..len]), s);
    // Paths at the limit, and the longest text, fit MAX_BYTES.
    s.last = Path::new(&"é".repeat(400));
    s.playlist = s.last;
    s.order_first = s.last;
    s.eq.gains = [-120; 31];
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
    assert!(
        !Settings::parse(b"neo-settings 1\nlyrics maybe\n")
            .look
            .lyrics
    );
}
