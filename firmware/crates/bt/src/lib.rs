//! The Bluetooth module's serial protocol and the link's state, as stock
//! DP3_V137 drives the module (`ref/analysis/bluetooth.md`).
//!
//! The module talks in short ASCII frames on UART1 at 115,200 baud.
//! Commands are `C`, a letter, two ASCII digits, then data; replies have
//! no terminator, so [`frame`] finds each one's length from its letters.
//! [`Bt`] keeps the link: it powers the module, waits for its banner,
//! reconnects to the saved device, queries the link, follows the replies,
//! scans and pairs, switches the module's audio with playback, and powers
//! the module off when no link comes. It does no I/O itself: a [`Port`]
//! sends, powers and reads the clock's milliseconds for it.

#![no_std]

/// Bytes in a device address.
pub const ADDRESS: usize = 6;
/// Bytes of a device name kept.
pub const NAME: usize = 24;
/// Devices a scan lists at most.
pub const FOUND: usize = 8;
/// Bytes of replies held until they make whole frames.
pub const RX: usize = 96;

/// Module 21's wait for the banner: 5,000 polls a millisecond apart
/// (0x0307d1b6).
pub const BANNER_MS: u32 = 5_000;
/// The poll's first connect to the saved device: 300 ticks of 10 ms after
/// the power-on (0x030657ac).
pub const RECONNECT_MS: u32 = 3_000;
/// A connect with no link after 400 ticks is sent again (0x03065860).
pub const RETRY_MS: u32 = 4_000;
/// The link query: every 100 ticks without a link, every 500 with one
/// (0x030658ae).
pub const QUERY_MS: u32 = 1_000;
pub const QUERY_LINKED_MS: u32 = 5_000;
/// Part of a frame older than this is dropped.
pub const STALE_MS: u32 = 200;
/// The module's audio level while it streams (`CY0` 0x1E, 0x03065fd4).
pub const STREAM_LEVEL: u8 = 0x1E;

/// A device: its address and as much of its name as fits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Device {
    pub address: [u8; ADDRESS],
    name: [u8; NAME],
    len: u8,
}

impl Device {
    /// `name` cut to [`NAME`] bytes at a character boundary; bytes that
    /// are not UTF-8 end it.
    pub fn new(address: [u8; ADDRESS], name: &[u8]) -> Self {
        let text = match core::str::from_utf8(name) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&name[..e.valid_up_to()]).unwrap_or(""),
        };
        let mut end = text.len().min(NAME);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut d = Device {
            address,
            ..Device::default()
        };
        d.name[..end].copy_from_slice(&text.as_bytes()[..end]);
        d.len = end as u8;
        d
    }

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..usize::from(self.len)]).unwrap_or("")
    }
}

/// A reply from the module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply<'a> {
    /// `CV1` and a version digit, after power-on.
    Banner(u8),
    /// `CQO` (or `CQo`), two digits of length, the address and the name.
    Connected([u8; ADDRESS], &'a [u8]),
    /// `CQS`, `CQL`, `CQI` or `CT`: no link.
    Disconnected,
    /// `CS`, two digits of length, the address and the name: a scan found
    /// a device.
    Found([u8; ADDRESS], &'a [u8]),
    /// `CSEN`: the scan ended.
    ScanEnd,
    /// `CHOK`, `CLOK`, `CHER`, `CLER`: a connect was taken or refused.
    Result(bool),
    /// `CA`, `CB`: the headphones asked for the next or previous track.
    Next,
    Previous,
    /// `CP`, `CC`: the headphones asked to play or pause.
    PlayPause,
}

/// What [`frame`] found at the start of a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    /// A whole reply and its length.
    Reply(Reply<'a>, usize),
    /// The start of a reply: wait for more.
    Partial,
    /// Bytes that start no reply this parser knows.
    Skip(usize),
}

fn digits(b: &[u8]) -> Option<usize> {
    match b {
        [t @ b'0'..=b'9', u @ b'0'..=b'9', ..] => {
            Some(usize::from(t - b'0') * 10 + usize::from(u - b'0'))
        }
        _ => None,
    }
}

/// A length-prefixed reply: `head` bytes, then the length's two digits at
/// `head - 2`, then that many bytes, an address and a name.
fn sized(buf: &[u8], head: usize) -> Result<([u8; ADDRESS], &[u8], usize), Frame<'_>> {
    let Some(n) = digits(&buf[head - 2..]) else {
        return Err(Frame::Skip(2));
    };
    if n < ADDRESS {
        return Err(Frame::Skip(head));
    }
    let Some(body) = buf.get(head..head + n) else {
        return Err(Frame::Partial);
    };
    let mut address = [0; ADDRESS];
    address.copy_from_slice(&body[..ADDRESS]);
    Ok((address, &body[ADDRESS..], head + n))
}

/// The reply at the start of `buf`, as stock's parser (0x03065910) and
/// module 81 read them.
pub fn frame(buf: &[u8]) -> Frame<'_> {
    let reply = |r, n| Frame::Reply(r, n);
    match buf {
        [] | [b'C'] => Frame::Partial,
        [b'C', b'V', ..] if buf.len() < 4 => Frame::Partial,
        [b'C', b'V', _, v, ..] => reply(Reply::Banner(*v), 4),
        [b'C', b'Q'] => Frame::Partial,
        [b'C', b'Q', b'O' | b'o', ..] if buf.len() < 5 => Frame::Partial,
        [b'C', b'Q', b'O' | b'o', ..] => match sized(buf, 5) {
            Ok((a, name, n)) => reply(Reply::Connected(a, name), n),
            Err(f) => f,
        },
        [b'C', b'Q', b'S' | b'L' | b'I', ..] => reply(Reply::Disconnected, 3),
        [b'C', b'T', ..] => reply(Reply::Disconnected, 2),
        [b'C', b'S', ..] if buf.len() < 4 => Frame::Partial,
        [b'C', b'S', b'E', b'N', ..] => reply(Reply::ScanEnd, 4),
        [b'C', b'S', ..] => match sized(buf, 4) {
            Ok((a, name, n)) => reply(Reply::Found(a, name), n),
            Err(f) => f,
        },
        [b'C', b'H' | b'L', ..] if buf.len() < 4 => Frame::Partial,
        [b'C', b'H' | b'L', b'O', b'K', ..] => reply(Reply::Result(true), 4),
        [b'C', b'H' | b'L', b'E', b'R', ..] => reply(Reply::Result(false), 4),
        [b'C', b'A', ..] => reply(Reply::Next, 2),
        [b'C', b'B', ..] => reply(Reply::Previous, 2),
        [b'C', b'P' | b'C', ..] => reply(Reply::PlayPause, 2),
        [b'C', ..] => Frame::Skip(2),
        _ => Frame::Skip(buf.iter().position(|&b| b == b'C').unwrap_or(buf.len())),
    }
}

/// A five-byte command: `C`, its letter, `00`, a zero byte (0x03065772).
pub const fn command(letter: u8) -> [u8; 5] {
    [b'C', letter, b'0', b'0', 0]
}

/// A connect to `address`: `CL06` (pair or connect) or `CH06`.
pub fn connect(letter: u8, address: &[u8; ADDRESS]) -> [u8; 10] {
    let mut f = [b'C', letter, b'0', b'6', 0, 0, 0, 0, 0, 0];
    f[4..].copy_from_slice(address);
    f
}

/// The module's audio on at [`STREAM_LEVEL`] or off: `CY0` and the level.
pub const fn stream(on: bool) -> [u8; 5] {
    [b'C', b'Y', b'0', if on { STREAM_LEVEL } else { 0 }, 0]
}

/// The link as the interface shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Link {
    /// The module is off.
    #[default]
    Off,
    /// Powered, waiting for the banner.
    Starting,
    /// On, no link and none being made.
    Idle,
    /// A connect is under way.
    Connecting,
    Connected,
}

/// What the module does for the link.
pub trait Port {
    fn send(&mut self, frame: &[u8]);
    /// The module's power pin, and the UART with it.
    fn power(&mut self, on: bool);
}

/// What a step asks of the player and the settings, as bits.
pub mod event {
    /// The saved device or the on state changed: write the settings.
    pub const SAVE: u8 = 1;
    /// The link came or went: route the audio again.
    pub const ROUTE: u8 = 2;
    pub const NEXT: u8 = 4;
    pub const PREVIOUS: u8 = 8;
    pub const PLAY_PAUSE: u8 = 16;
}

#[derive(Clone, Copy, Debug)]
pub struct Bt {
    pub link: Link,
    /// The device it reconnects to: the last one connected.
    pub device: Option<Device>,
    /// What the scan found, and whether it goes on.
    found: [Device; FOUND],
    found_len: u8,
    pub scanning: bool,
    /// The module plays the I2S stream.
    pub streaming: bool,
    /// A pair was asked for: its connect saves the device.
    pairing: bool,
    rx: [u8; RX],
    rx_len: u8,
    rx_at: u32,
    /// When the link took its state; when the link was last queried; when
    /// it last had a device, or the module came on.
    since: u32,
    queried: u32,
    linked_at: u32,
}

fn after(now: u32, then: u32, ms: u32) -> bool {
    now.wrapping_sub(then) >= ms
}

impl Bt {
    pub const OFF: Bt = Bt {
        link: Link::Off,
        device: None,
        found: [Device {
            address: [0; ADDRESS],
            name: [0; NAME],
            len: 0,
        }; FOUND],
        found_len: 0,
        scanning: false,
        streaming: false,
        pairing: false,
        rx: [0; RX],
        rx_len: 0,
        rx_at: 0,
        since: 0,
        queried: 0,
        linked_at: 0,
    };

    pub fn on(&self) -> bool {
        self.link != Link::Off
    }

    /// The devices the scan found, in the order they answered.
    pub fn found(&self) -> &[Device] {
        &self.found[..usize::from(self.found_len)]
    }

    fn enter(&mut self, link: Link, now: u32) -> u8 {
        let was = self.link == Link::Connected;
        self.link = link;
        self.since = now;
        if link != Link::Connected {
            self.streaming = false;
        }
        if was != (link == Link::Connected) {
            event::ROUTE
        } else {
            0
        }
    }

    /// Powers the module and waits for its banner.
    pub fn power_on(&mut self, now: u32, port: &mut impl Port) {
        let device = self.device;
        *self = Bt::OFF;
        self.device = device;
        port.power(true);
        self.enter(Link::Starting, now);
        (self.queried, self.linked_at) = (now, now);
    }

    /// Powers the module off, as stock's auto-off does.
    pub fn power_off(&mut self, port: &mut impl Port) -> u8 {
        port.power(false);
        self.scanning = false;
        self.rx_len = 0;
        self.enter(Link::Off, 0)
    }

    fn send_connect(&mut self, now: u32, port: &mut impl Port) {
        if let Some(d) = self.device {
            port.send(&connect(b'L', &d.address));
            self.enter(Link::Connecting, now);
        }
    }

    /// Takes the replies in `rx`, then runs the timers: the reconnect and
    /// its retries, the link query, the module's audio for `playing`, and
    /// the auto-off after `auto_off_ms` without a link (0: never).
    /// [`event`] bits.
    pub fn step(
        &mut self,
        now: u32,
        rx: &[u8],
        playing: bool,
        auto_off_ms: u32,
        port: &mut impl Port,
    ) -> u8 {
        if self.link == Link::Off {
            return 0;
        }
        let mut events = self.take(now, rx);
        match self.link {
            Link::Off => return events,
            Link::Starting => {
                if after(now, self.since, BANNER_MS) {
                    return events | self.power_off(port);
                }
                return events;
            }
            Link::Idle if self.device.is_some() && !self.scanning => {
                if after(now, self.since, RECONNECT_MS) {
                    self.send_connect(now, port);
                }
            }
            Link::Connecting if !self.scanning && after(now, self.since, RETRY_MS) => {
                self.send_connect(now, port);
            }
            Link::Connected => self.linked_at = now,
            _ => {}
        }
        let every = if self.link == Link::Connected {
            QUERY_LINKED_MS
        } else {
            QUERY_MS
        };
        if !self.scanning && after(now, self.queried, every) {
            port.send(&command(b'Q'));
            self.queried = now;
        }
        let want = self.link == Link::Connected && playing;
        if want != self.streaming {
            port.send(&stream(want));
            self.streaming = want;
        }
        if auto_off_ms > 0
            && self.link != Link::Connected
            && after(now, self.linked_at, auto_off_ms)
        {
            events |= self.power_off(port);
        }
        events
    }

    /// Adds `rx` to what was held and follows every whole reply.
    fn take(&mut self, now: u32, rx: &[u8]) -> u8 {
        if !rx.is_empty() {
            if self.rx_len > 0 && after(now, self.rx_at, STALE_MS) {
                self.rx_len = 0;
            }
            self.rx_at = now;
        }
        let mut events = 0;
        let mut rest = rx;
        loop {
            let held = usize::from(self.rx_len);
            let n = rest.len().min(RX - held);
            self.rx[held..held + n].copy_from_slice(&rest[..n]);
            rest = &rest[n..];
            let mut len = held + n;
            let mut at = 0;
            while at < len {
                let (used, reply) = match frame(&self.rx[at..len]) {
                    Frame::Reply(r, used) => (used, Some(r)),
                    Frame::Skip(used) => (used, None),
                    Frame::Partial if len - at == RX => (RX, None),
                    Frame::Partial => break,
                };
                if let Some(r) = reply.map(own) {
                    events |= self.follow(now, r);
                }
                at += used;
            }
            self.rx.copy_within(at..len, 0);
            len -= at;
            self.rx_len = len as u8;
            if rest.is_empty() {
                return events;
            }
        }
    }

    fn follow(&mut self, now: u32, r: Owned) -> u8 {
        match r {
            Owned::Banner => {
                if self.link == Link::Starting {
                    self.enter(Link::Idle, now);
                    self.queried = now;
                }
                0
            }
            Owned::Connected(d) => {
                let save = self.pairing || self.device != Some(d);
                self.pairing = false;
                self.device = Some(d);
                let e = if self.link == Link::Connected {
                    0
                } else {
                    self.enter(Link::Connected, now)
                };
                self.linked_at = now;
                e | if save { event::SAVE } else { 0 }
            }
            Owned::Disconnected if self.link == Link::Connected => self.enter(Link::Idle, now),
            Owned::Disconnected => 0,
            Owned::Found(d) => {
                let n = usize::from(self.found_len);
                if self.scanning
                    && n < FOUND
                    && !self.found().iter().any(|f| f.address == d.address)
                {
                    self.found[n] = d;
                    self.found_len += 1;
                }
                0
            }
            Owned::ScanEnd => {
                self.scanning = false;
                0
            }
            Owned::Result(false) if self.pairing => {
                self.pairing = false;
                0
            }
            Owned::Result(_) => {
                // Ask at once whether the link came.
                self.queried = now.wrapping_sub(QUERY_LINKED_MS);
                0
            }
            Owned::Next => event::NEXT,
            Owned::Previous => event::PREVIOUS,
            Owned::PlayPause => event::PLAY_PAUSE,
        }
    }

    /// Starts a scan (`CS00`) with an empty list, or stops one (`CP00`).
    pub fn scan(&mut self, on: bool, port: &mut impl Port) {
        if matches!(self.link, Link::Off | Link::Starting) || on == self.scanning {
            return;
        }
        if on {
            self.found_len = 0;
        }
        port.send(&command(if on { b'S' } else { b'P' }));
        self.scanning = on;
    }

    /// Pairs with the scan's device `i`: the scan stops and `CL06` goes to
    /// it; it becomes the saved device once it connects.
    pub fn pair(&mut self, i: usize, now: u32, port: &mut impl Port) {
        let Some(&d) = self.found().get(i) else {
            return;
        };
        self.scan(false, port);
        if self.link == Link::Connected {
            port.send(&command(b'T'));
        }
        self.device = Some(d);
        self.pairing = true;
        self.send_connect(now, port);
    }

    /// Connects to the saved device now.
    pub fn reconnect(&mut self, now: u32, port: &mut impl Port) {
        if matches!(self.link, Link::Idle | Link::Connecting) {
            self.send_connect(now, port);
        }
    }

    /// Drops the link (`CT00`) and the saved device.
    pub fn forget(&mut self, now: u32, port: &mut impl Port) -> u8 {
        if self.device.is_none() {
            return 0;
        }
        self.device = None;
        self.pairing = false;
        let mut e = event::SAVE;
        if matches!(self.link, Link::Connecting | Link::Connected) {
            port.send(&command(b'T'));
            e |= self.enter(Link::Idle, now);
        }
        e
    }
}

/// A reply with its bytes copied out of the receive buffer.
enum Owned {
    Banner,
    Connected(Device),
    Disconnected,
    Found(Device),
    ScanEnd,
    Result(bool),
    Next,
    Previous,
    PlayPause,
}

fn own(r: Reply) -> Owned {
    match r {
        Reply::Banner(_) => Owned::Banner,
        Reply::Connected(a, n) => Owned::Connected(Device::new(a, n)),
        Reply::Disconnected => Owned::Disconnected,
        Reply::Found(a, n) => Owned::Found(Device::new(a, n)),
        Reply::ScanEnd => Owned::ScanEnd,
        Reply::Result(ok) => Owned::Result(ok),
        Reply::Next => Owned::Next,
        Reply::Previous => Owned::Previous,
        Reply::PlayPause => Owned::PlayPause,
    }
}

#[cfg(test)]
mod tests;
