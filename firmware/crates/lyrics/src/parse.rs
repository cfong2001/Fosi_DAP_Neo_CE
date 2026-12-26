//! The streaming parser: bytes in, lines into the caller's table.

use crate::{BREAK_WEIGHT, Encoding, Format, LINE_BYTES, Line, Lyrics, MAX_AT};

/// Marks a plain line until [`Parser::finish`] knows the source has no
/// time tag.
const UNTIMED: u32 = 1 << 31;
const MAX_TIME: u32 = UNTIMED - 1;
/// Time tags kept for one line.
const STAMPS: usize = 16;
/// The longest tag looked at; a longer one is text.
const TAG: usize = 24;

const CR: u32 = b'\r' as u32;
const LF: u32 = b'\n' as u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// At the start of a line, or after its tags.
    Start,
    Tag,
    Text,
}

/// SYLT's fields, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Encoding,
    Language(u8),
    Format,
    Content,
    Descriptor,
    Text,
    Stamp(u8),
    /// Not in milliseconds: nothing more is read.
    Stop,
}

/// Reads a source a chunk at a time ([`Parser::feed`]), then
/// [`Parser::finish`] completes the table.
#[derive(Clone, Debug)]
pub struct Parser {
    format: Format,
    declared: Option<Encoding>,
    /// The encoding, once known.
    enc: Option<Encoding>,
    /// It came from a byte order mark.
    bom: bool,
    /// Offset of the next byte.
    pos: u32,
    /// Bytes held while looking for a byte order mark.
    head: [u8; 3],
    head_len: u8,
    /// The first byte of a UTF-16 unit.
    half: Option<u8>,
    /// UTF-8 validation: continuation bytes due, and no error yet.
    need: u8,
    valid: bool,
    // One LRC line.
    state: State,
    tag: [u8; TAG],
    tag_len: u8,
    tag_at: u32,
    has_text: bool,
    text_at: u32,
    text_end: u32,
    weight: u32,
    stamps: [u32; STAMPS],
    count: u8,
    meta: bool,
    after_cr: bool,
    // The whole source.
    offset: i32,
    timed: bool,
    cumulative: u32,
    // SYLT.
    field: Field,
    sylt_enc: Encoding,
    sylt_bytes: u32,
    prev_zero: bool,
    stamp: u32,
    len: usize,
    dropped: u32,
}

impl Parser {
    /// A parser for `format`; `declared` is the encoding a tag gives (a
    /// byte order mark still wins), `None` to tell UTF-8 from Latin-1.
    pub fn new(format: Format, declared: Option<Encoding>) -> Self {
        Parser {
            format,
            declared,
            enc: None,
            bom: false,
            pos: 0,
            head: [0; 3],
            head_len: 0,
            half: None,
            need: 0,
            valid: true,
            state: State::Start,
            tag: [0; TAG],
            tag_len: 0,
            tag_at: 0,
            has_text: false,
            text_at: 0,
            text_end: 0,
            weight: 0,
            stamps: [0; STAMPS],
            count: 0,
            meta: false,
            after_cr: false,
            offset: 0,
            timed: false,
            cumulative: 0,
            field: Field::Encoding,
            sylt_enc: Encoding::Latin1,
            sylt_bytes: 0,
            prev_zero: false,
            stamp: 0,
            len: 0,
            dropped: 0,
        }
    }

    /// The next bytes of the source.
    pub fn feed(&mut self, bytes: &[u8], lines: &mut [Line]) {
        for &b in bytes {
            let at = self.pos;
            self.pos = self.pos.saturating_add(1);
            match (self.format, self.enc) {
                (Format::Sylt, _) => self.sylt(b, at, lines),
                (Format::Lrc, Some(enc)) => self.encoded(enc, b, at, lines),
                (Format::Lrc, None) => self.detect(b, lines),
            }
        }
    }

    /// Ends the source: the last line, then the table in time order.
    pub fn finish(mut self, lines: &mut [Line]) -> Lyrics {
        if self.format == Format::Sylt {
            let len = self.len.min(lines.len());
            sort(&mut lines[..len]);
            return Lyrics {
                len,
                synced: true,
                encoding: self.sylt_enc,
                total: 0,
                dropped: self.dropped,
            };
        }
        if self.enc.is_none() {
            let enc = self.declared.unwrap_or(Encoding::Utf8);
            self.enc = Some(enc);
            self.replay(enc, lines);
        }
        let end = self.pos;
        if self.state != State::Start || self.count > 0 || self.meta {
            self.end_line(end, lines);
        }
        let mut encoding = self.enc.unwrap_or_default();
        if encoding == Encoding::Utf8
            && !self.bom
            && self.declared.is_none()
            && (!self.valid || self.need > 0)
        {
            encoding = Encoding::Latin1;
        }
        let len = self.len.min(lines.len());
        let lines = &mut lines[..len];
        if !self.timed {
            for l in lines.iter_mut() {
                l.time &= !UNTIMED;
            }
            return Lyrics {
                len,
                synced: false,
                encoding,
                total: self.cumulative,
                dropped: self.dropped,
            };
        }
        let mut kept = 0;
        for i in 0..len {
            let l = lines[i];
            if l.time & UNTIMED == 0 {
                let time = (i64::from(l.time) - i64::from(self.offset)).clamp(0, MAX_TIME.into());
                lines[kept] = Line {
                    time: time as u32,
                    ..l
                };
                kept += 1;
            }
        }
        sort(&mut lines[..kept]);
        Lyrics {
            len: kept,
            synced: true,
            encoding,
            total: 0,
            dropped: self.dropped,
        }
    }

    fn push(&mut self, line: Line, lines: &mut [Line]) {
        match lines.get_mut(self.len) {
            Some(slot) => {
                *slot = line;
                self.len += 1;
            }
            None => self.dropped += 1,
        }
    }

    /// Holds the first bytes until a byte order mark is ruled in or out.
    fn detect(&mut self, b: u8, lines: &mut [Line]) {
        self.head[usize::from(self.head_len)] = b;
        self.head_len += 1;
        let bom = match &self.head[..usize::from(self.head_len)] {
            [0xEF, 0xBB, 0xBF] => Some(Encoding::Utf8),
            [0xFF, 0xFE] => Some(Encoding::Utf16Le),
            [0xFE, 0xFF] => Some(Encoding::Utf16Be),
            [0xEF] | [0xEF, 0xBB] | [0xFF] | [0xFE] => return,
            _ => None,
        };
        match bom {
            Some(enc) => {
                (self.enc, self.bom, self.head_len) = (Some(enc), true, 0);
            }
            None => {
                let enc = self.declared.unwrap_or(Encoding::Utf8);
                self.enc = Some(enc);
                self.replay(enc, lines);
            }
        }
    }

    /// Passes on the bytes [`Self::detect`] held.
    fn replay(&mut self, enc: Encoding, lines: &mut [Line]) {
        let n = usize::from(self.head_len);
        self.head_len = 0;
        let start = self.pos - n as u32;
        for i in 0..n {
            self.encoded(enc, self.head[i], start + i as u32, lines);
        }
    }

    fn encoded(&mut self, enc: Encoding, b: u8, at: u32, lines: &mut [Line]) {
        if enc.wide() {
            let Some(first) = self.half.take() else {
                self.half = Some(b);
                return;
            };
            let (hi, lo) = if enc == Encoding::Utf16Le {
                (b, first)
            } else {
                (first, b)
            };
            let unit = u32::from(u16::from_be_bytes([hi, lo]));
            let continued = (0xDC00..0xE000).contains(&unit);
            return self.unit(unit, at - 1, 2, continued, lines);
        }
        self.check_utf8(b);
        let continued = enc == Encoding::Utf8 && b & 0xC0 == 0x80;
        self.unit(u32::from(b), at, 1, continued, lines);
    }

    fn check_utf8(&mut self, b: u8) {
        if self.need > 0 {
            if b & 0xC0 == 0x80 {
                self.need -= 1;
                return;
            }
            self.valid = false;
            self.need = 0;
        }
        self.need = match b {
            0x00..=0x7F => 0,
            0xC2..=0xDF => 1,
            0xE0..=0xEF => 2,
            0xF0..=0xF4 => 3,
            _ => {
                self.valid = false;
                0
            }
        };
    }

    /// One code unit (a byte, or a UTF-16 unit) at `at`, `width` bytes
    /// wide; `continued` when it continues a character.
    fn unit(&mut self, u: u32, at: u32, width: u32, continued: bool, lines: &mut [Line]) {
        if self.after_cr {
            self.after_cr = false;
            if u == LF {
                return;
            }
        }
        if u == CR || u == LF {
            self.after_cr = u == CR;
            return self.end_line(at, lines);
        }
        match self.state {
            State::Start => {
                if space(u) {
                    return;
                }
                if u == u32::from(b'[') {
                    (self.state, self.tag_len, self.tag_at) = (State::Tag, 0, at);
                    return;
                }
                self.begin_text(at);
                self.text(u, at, width, continued);
            }
            State::Tag => {
                if u == u32::from(b']') {
                    return self.close_tag(at + width);
                }
                if u < 0x80 && usize::from(self.tag_len) < TAG {
                    self.tag[usize::from(self.tag_len)] = u as u8;
                    self.tag_len += 1;
                    return;
                }
                // Not a tag: text from its bracket.
                self.tag_as_text(at);
                self.text(u, at, width, continued);
            }
            State::Text => self.text(u, at, width, continued),
        }
    }

    fn begin_text(&mut self, at: u32) {
        (self.state, self.has_text, self.text_at, self.text_end) = (State::Text, true, at, at);
    }

    /// The bracket and what followed it, up to `end`, were text after all.
    fn tag_as_text(&mut self, end: u32) {
        self.begin_text(self.tag_at);
        self.text_end = end;
        self.weight += u32::from(self.tag_len) + 1;
    }

    fn text(&mut self, u: u32, at: u32, width: u32, continued: bool) {
        if !space(u) {
            self.text_end = at + width;
        }
        if !continued {
            self.weight += 1;
        }
    }

    /// A `]` at `end - 1` closes the tag.
    fn close_tag(&mut self, end: u32) {
        let tag = &self.tag[..usize::from(self.tag_len)];
        if let Some(ms) = parse_time(tag) {
            if usize::from(self.count) < STAMPS {
                self.stamps[usize::from(self.count)] = ms;
                self.count += 1;
            }
            self.state = State::Start;
            return;
        }
        let key = tag.iter().position(|&c| c == b':').map(|n| &tag[..n]);
        match key {
            Some(key) if !key.is_empty() && key.iter().all(u8::is_ascii_alphabetic) => {
                if key.eq_ignore_ascii_case(b"offset") {
                    self.offset = parse_offset(&tag[key.len() + 1..]).unwrap_or(self.offset);
                }
                self.meta = true;
                self.state = State::Start;
            }
            _ => {
                self.tag_as_text(end);
                self.weight += 1;
            }
        }
    }

    /// The line ends at `at`.
    fn end_line(&mut self, at: u32, lines: &mut [Line]) {
        if self.state == State::Tag {
            self.tag_as_text(at);
        }
        let (text_at, len) = if self.has_text {
            (self.text_at, (self.text_end - self.text_at) as usize)
        } else {
            (0, 0)
        };
        if text_at > MAX_AT {
            self.dropped += u32::from(self.count.max(1));
        } else if self.count > 0 {
            for i in 0..usize::from(self.count) {
                let time = self.stamps[i].min(MAX_TIME);
                self.push(Line::new(time, text_at, len), lines);
            }
            self.timed = true;
        } else if !self.meta && !self.timed {
            let weight = self.cumulative.min(MAX_TIME) | UNTIMED;
            self.push(Line::new(weight, text_at, len), lines);
            self.cumulative = self
                .cumulative
                .saturating_add(self.weight + BREAK_WEIGHT)
                .min(MAX_TIME);
        }
        self.state = State::Start;
        (self.count, self.meta, self.has_text, self.weight) = (0, false, false, 0);
    }

    /// One byte of a SYLT frame's body.
    fn sylt(&mut self, b: u8, at: u32, lines: &mut [Line]) {
        let wide = self.sylt_enc.wide();
        match self.field {
            Field::Encoding => {
                self.sylt_enc = Encoding::from_id3(b);
                self.field = Field::Language(0);
            }
            Field::Language(n) if n < 2 => self.field = Field::Language(n + 1),
            Field::Language(_) => self.field = Field::Format,
            Field::Format => {
                // 2: milliseconds; 1 counts MPEG frames, which this reader
                // does not convert.
                self.field = if b == 2 { Field::Content } else { Field::Stop };
            }
            Field::Content => {
                self.field = Field::Descriptor;
                (self.sylt_bytes, self.prev_zero) = (0, false);
            }
            Field::Descriptor | Field::Text => {
                self.sylt_bytes += 1;
                let end = if wide {
                    let pair = self.sylt_bytes.is_multiple_of(2);
                    let end = pair && self.prev_zero && b == 0;
                    self.prev_zero = !pair && b == 0;
                    end
                } else {
                    b == 0
                };
                if !end {
                    return;
                }
                let terminator = if wide { 2 } else { 1 };
                if self.field == Field::Text {
                    self.text_end = at + 1 - terminator;
                    (self.field, self.stamp) = (Field::Stamp(0), 0);
                } else {
                    self.field = Field::Text;
                    self.text_at = at + 1;
                }
                (self.sylt_bytes, self.prev_zero) = (0, false);
            }
            Field::Stamp(n) => {
                self.stamp = self.stamp << 8 | u32::from(b);
                if n < 3 {
                    self.field = Field::Stamp(n + 1);
                    return;
                }
                let text_at = self.text_at;
                if text_at > MAX_AT {
                    self.dropped += 1;
                } else {
                    let len = (self.text_end - text_at) as usize;
                    let line = Line::new(self.stamp.min(MAX_TIME), text_at, len.min(LINE_BYTES));
                    self.push(line, lines);
                }
                self.field = Field::Text;
                self.text_at = at + 1;
                (self.sylt_bytes, self.prev_zero) = (0, false);
            }
            Field::Stop => {}
        }
    }
}

fn space(u: u32) -> bool {
    u == u32::from(b' ') || u == u32::from(b'\t') || u == 0xFEFF || u == 0xA0 || u == 0x3000
}

/// A stable insertion sort by time: lines with one stamp keep the file's
/// order. Sources are almost always in order already.
fn sort(lines: &mut [Line]) {
    for i in 1..lines.len() {
        let l = lines[i];
        let mut j = i;
        while j > 0 && lines[j - 1].time > l.time {
            lines[j] = lines[j - 1];
            j -= 1;
        }
        lines[j] = l;
    }
}

fn digits(b: &[u8]) -> Option<u32> {
    if b.is_empty() || b.len() > 5 || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(b.iter().fold(0, |v, &d| v * 10 + u32::from(d - b'0')))
}

/// A time tag's milliseconds: `mm:ss`, then optionally `.` or `:` and a
/// fraction of a second (its first three digits count). `None` for a
/// time past `u32::MAX` milliseconds (71,582 minutes).
pub fn parse_time(tag: &[u8]) -> Option<u32> {
    let colon = tag.iter().position(|&c| c == b':')?;
    let minutes = digits(&tag[..colon])?;
    let rest = &tag[colon + 1..];
    let sep = rest.iter().position(|&c| c == b'.' || c == b':');
    let (secs, frac) = match sep {
        Some(n) => (&rest[..n], Some(&rest[n + 1..])),
        None => (rest, None),
    };
    if secs.len() > 2 {
        return None;
    }
    let seconds = digits(secs).filter(|&s| s < 60)?;
    let mut ms = 0;
    if let Some(frac) = frac {
        if frac.is_empty() || !frac.iter().all(u8::is_ascii_digit) {
            return None;
        }
        for (i, scale) in [100, 10, 1].into_iter().enumerate() {
            ms += frac.get(i).map_or(0, |&d| u32::from(d - b'0') * scale);
        }
    }
    minutes
        .checked_mul(60_000)?
        .checked_add(seconds * 1000 + ms)
}

/// `[offset:...]`'s value: milliseconds with an optional sign.
fn parse_offset(v: &[u8]) -> Option<i32> {
    let v = v.trim_ascii();
    let (negative, v) = match v.split_first() {
        Some((b'-', rest)) => (true, rest),
        Some((b'+', rest)) => (false, rest),
        _ => (false, v),
    };
    let n = digits(v)? as i32;
    Some(if negative { -n } else { n })
}
