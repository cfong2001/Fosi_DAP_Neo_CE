extern crate std;

use std::vec::Vec;

use super::*;

#[derive(Default)]
struct Rig {
    sent: Vec<Vec<u8>>,
    powered: Option<bool>,
}

impl Port for Rig {
    fn send(&mut self, frame: &[u8]) {
        self.sent.push(frame.to_vec());
    }

    fn power(&mut self, on: bool) {
        self.powered = Some(on);
    }
}

impl Rig {
    fn take(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.sent)
    }
}

const HEADPHONES: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];

/// `CQO`, the length, the address and the name, as stock's parser takes
/// them (tests/stock/bt_poll.txt).
fn connected(name: &str) -> Vec<u8> {
    let mut f = std::format!("CQO{:02}", 6 + name.len()).into_bytes();
    f.extend_from_slice(&HEADPHONES);
    f.extend_from_slice(name.as_bytes());
    f
}

fn found(address: [u8; 6], name: &str) -> Vec<u8> {
    let mut f = std::format!("CS{:02}", 6 + name.len()).into_bytes();
    f.extend_from_slice(&address);
    f.extend_from_slice(name.as_bytes());
    f
}

#[test]
fn frames_match_stocks() {
    // tests/stock/bt_poll.txt and bt_supervisor.txt.
    assert_eq!(&command(b'Q'), b"CQ00\0");
    assert_eq!(
        connect(b'L', &HEADPHONES),
        [b'C', b'L', b'0', b'6', 0x11, 0x22, 0x33, 0x44, 0x55, 0x66]
    );
    assert_eq!(stream(true), [b'C', b'Y', b'0', 0x1E, 0]);
    assert_eq!(stream(false), [b'C', b'Y', b'0', 0, 0]);
}

#[test]
fn replies_parse_as_stocks_parser_reads_them() {
    let f = connected("Headphones");
    assert_eq!(
        frame(&f),
        Frame::Reply(Reply::Connected(HEADPHONES, b"Headphones"), f.len())
    );
    let mut lower = f.clone();
    lower[2] = b'o';
    assert!(matches!(
        frame(&lower),
        Frame::Reply(Reply::Connected(..), _)
    ));
    assert_eq!(frame(&f[..8]), Frame::Partial);
    for r in [&b"CQS"[..], b"CQL", b"CQI"] {
        assert_eq!(frame(r), Frame::Reply(Reply::Disconnected, 3));
    }
    assert_eq!(frame(b"CT"), Frame::Reply(Reply::Disconnected, 2));
    assert_eq!(frame(b"CV15"), Frame::Reply(Reply::Banner(b'5'), 4));
    assert_eq!(frame(b"CV1"), Frame::Partial);
    assert_eq!(frame(b"CSEN"), Frame::Reply(Reply::ScanEnd, 4));
    assert_eq!(frame(b"CLOK"), Frame::Reply(Reply::Result(true), 4));
    assert_eq!(frame(b"CHER"), Frame::Reply(Reply::Result(false), 4));
    assert_eq!(frame(b"CA"), Frame::Reply(Reply::Next, 2));
    assert_eq!(frame(b"CB"), Frame::Reply(Reply::Previous, 2));
    assert_eq!(frame(b"CP"), Frame::Reply(Reply::PlayPause, 2));
    assert_eq!(frame(b"xyCQS"), Frame::Skip(2));
    assert_eq!(frame(b"CQOx9"), Frame::Skip(2));
}

fn started(rig: &mut Rig) -> Bt {
    let mut bt = Bt::OFF;
    bt.device = Some(Device::new(HEADPHONES, b"Headphones"));
    bt.power_on(0, rig);
    assert_eq!(rig.powered, Some(true));
    bt.step(10, b"CV15", false, 0, rig);
    assert_eq!(bt.link, Link::Idle);
    bt
}

#[test]
fn no_banner_powers_off_as_stock() {
    let mut rig = Rig::default();
    let mut bt = Bt::OFF;
    bt.power_on(0, &mut rig);
    bt.step(BANNER_MS - 1, b"", false, 0, &mut rig);
    assert_eq!(bt.link, Link::Starting);
    bt.step(BANNER_MS, b"", false, 0, &mut rig);
    assert_eq!((bt.link, rig.powered), (Link::Off, Some(false)));
}

#[test]
fn reconnects_queries_and_routes() {
    let mut rig = Rig::default();
    let mut bt = started(&mut rig);
    // The query a second apart; the connect three seconds after the banner.
    bt.step(1_010, b"", false, 0, &mut rig);
    assert_eq!(rig.take(), [b"CQ00\0".to_vec()]);
    bt.step(3_010, b"", false, 0, &mut rig);
    assert_eq!(rig.take()[0], connect(b'L', &HEADPHONES).to_vec());
    assert_eq!(bt.link, Link::Connecting);
    // Not connected yet: the reply keeps the retry's clock.
    bt.step(4_000, b"CQS", false, 0, &mut rig);
    bt.step(7_010, b"", false, 0, &mut rig);
    assert!(rig.take().contains(&connect(b'L', &HEADPHONES).to_vec()));
    // The reply arrives in two pieces.
    let f = connected("Headphones");
    assert_eq!(bt.step(7_100, &f[..6], false, 0, &mut rig), 0);
    let e = bt.step(7_110, &f[6..], true, 0, &mut rig);
    assert_eq!(e, event::ROUTE);
    assert_eq!(bt.link, Link::Connected);
    assert_eq!(bt.device.unwrap().name(), "Headphones");
    // Playing: the module's audio comes on.
    assert!(rig.take().contains(&stream(true).to_vec()));
    // Five seconds between queries once connected.
    bt.step(11_000, b"", true, 0, &mut rig);
    assert!(rig.take().is_empty());
    bt.step(12_200, b"", true, 0, &mut rig);
    assert_eq!(rig.take(), [b"CQ00\0".to_vec()]);
    // Paused: off.
    bt.step(12_300, b"", false, 0, &mut rig);
    assert_eq!(rig.take(), [stream(false).to_vec()]);
    // The headphones went: routed back, and reconnected later.
    assert_eq!(bt.step(13_000, b"CT", false, 0, &mut rig), event::ROUTE);
    assert_eq!(bt.link, Link::Idle);
}

#[test]
fn headphone_keys_become_events() {
    let mut rig = Rig::default();
    let mut bt = started(&mut rig);
    assert_eq!(
        bt.step(20, b"CACBCP", false, 0, &mut rig),
        event::NEXT | event::PREVIOUS | event::PLAY_PAUSE
    );
}

#[test]
fn auto_off_without_a_link() {
    let mut rig = Rig::default();
    let mut bt = started(&mut rig);
    bt.step(299_999, b"", false, 300_000, &mut rig);
    assert!(bt.on());
    bt.step(300_000, b"", false, 300_000, &mut rig);
    assert_eq!((bt.link, rig.powered), (Link::Off, Some(false)));
}

#[test]
fn scan_pair_and_forget() {
    let mut rig = Rig::default();
    let mut bt = Bt::OFF;
    bt.power_on(0, &mut rig);
    bt.step(10, b"CV15", false, 0, &mut rig);
    bt.scan(true, &mut rig);
    assert_eq!(rig.take(), [b"CS00\0".to_vec()]);
    let speaker = [1, 2, 3, 4, 5, 6];
    let mut replies = found(speaker, "Speaker");
    replies.extend(found(HEADPHONES, "Headphones"));
    replies.extend(found(speaker, "Speaker"));
    replies.extend_from_slice(b"CSEN");
    bt.step(500, &replies, false, 0, &mut rig);
    let names: Vec<&str> = bt.found().iter().map(|d| d.name()).collect();
    assert_eq!(names, ["Speaker", "Headphones"]);
    assert!(!bt.scanning);
    bt.pair(1, 600, &mut rig);
    assert_eq!(rig.take(), [connect(b'L', &HEADPHONES).to_vec()]);
    let e = bt.step(900, &connected("Headphones"), false, 0, &mut rig);
    assert_eq!(e, event::ROUTE | event::SAVE);
    let e = bt.forget(1_000, &mut rig);
    assert_eq!(e, event::ROUTE | event::SAVE);
    assert_eq!(rig.take(), [b"CT00\0".to_vec()]);
    assert_eq!((bt.device, bt.link), (None, Link::Idle));
    // No device: no reconnect, only queries.
    bt.step(10_000, b"", false, 0, &mut rig);
    assert_eq!(rig.take(), [b"CQ00\0".to_vec()]);
}

#[test]
fn names_cut_at_a_character() {
    let d = Device::new(HEADPHONES, "Écouteurs sans fil très longs".as_bytes());
    assert_eq!(d.name(), "Écouteurs sans fil trè");
    assert_eq!(Device::new(HEADPHONES, b"ok\xFFbad").name(), "ok");
}
