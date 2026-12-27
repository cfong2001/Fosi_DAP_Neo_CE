//! Lyrics for Now Playing: a sidecar `.lrc` file, or text a tag holds
//! (ID3v2 USLT or SYLT, a Vorbis comment `LYRICS`, MP4 `©lyr`).
//!
//! The source is read in bounded chunks through a [`Parser`], which keeps
//! no text: each line becomes a [`Line`] in the caller's table, its start
//! time and where its text is in the source. A seek or a frame finds the
//! line playing by binary search ([`Lyrics::find`]), and the text of the
//! few lines on screen is read again and decoded when they change
//! ([`decode`]).
//!
//! LRC: one or more time tags `[mm:ss]`, `[mm:ss.x]`, `[mm:ss.xx]` or
//! `[mm:ss.xxx]` (a colon before the fraction too) start a line; ID tags
//! (`[ar:...]`) are skipped and `[offset:±ms]` moves every line earlier
//! by that much. A file with no time tag is plain text: its lines then
//! take the track's length in proportion to their characters, so they
//! scroll with the position. Text is UTF-8, UTF-16 with a byte order
//! mark, or Latin-1 (any UTF-8 file that is not valid UTF-8); a tag may
//! declare its encoding. SYLT is ID3's own synchronised form, with
//! millisecond timestamps.

#![no_std]

mod decode;
mod parse;

pub use decode::decode;
pub use parse::{Parser, parse_time};

/// Lines a table holds on the device.
pub const LINES: usize = 512;
/// Bytes of a source the device reads: lyrics past them are left out.
pub const MAX_FILE: u32 = 64 * 1024;
/// Bytes of a line's text that are kept: 255 Latin-1 or 127 UTF-16 units.
pub const LINE_BYTES: usize = 255;
/// A line's text must start in the first 16 MiB of its source.
pub const MAX_AT: u32 = (1 << 24) - 1;
/// What [`read`] reads at a time.
pub const CHUNK: usize = 512;
/// What a line break weighs, in characters, when plain text is spread
/// over the track.
pub const BREAK_WEIGHT: u32 = 8;

/// How the text is encoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Encoding {
    #[default]
    Utf8,
    Latin1,
    /// Little-endian unless a line starts with a byte order mark.
    Utf16Le,
    Utf16Be,
}

impl Encoding {
    /// ID3v2's text encoding byte: 0 Latin-1, 1 UTF-16 with a byte order
    /// mark, 2 UTF-16 big-endian, 3 UTF-8.
    pub fn from_id3(byte: u8) -> Encoding {
        match byte {
            0 => Encoding::Latin1,
            1 => Encoding::Utf16Le,
            2 => Encoding::Utf16Be,
            _ => Encoding::Utf8,
        }
    }

    fn wide(self) -> bool {
        matches!(self, Encoding::Utf16Le | Encoding::Utf16Be)
    }
}

/// What the source is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// LRC, or plain text.
    Lrc,
    /// An ID3v2 SYLT frame's body.
    Sylt,
}

/// One line: when it starts and where its text is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Line {
    /// Milliseconds from the track's start; for plain text, the weight of
    /// the text before it.
    pub time: u32,
    /// The text's offset in the source (24 bits) and length (8).
    span: u32,
}

impl Line {
    pub fn new(time: u32, at: u32, len: usize) -> Self {
        Line {
            time,
            span: at << 8 | len.min(LINE_BYTES) as u32,
        }
    }

    /// Where the text starts in the source.
    pub fn at(&self) -> u32 {
        self.span >> 8
    }

    /// The text's length in bytes, at most [`LINE_BYTES`].
    pub fn len(&self) -> usize {
        (self.span & 0xFF) as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What a parse found: the table's first `len` lines, in time order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lyrics {
    pub len: usize,
    /// Timed lines; else plain text spread over the track.
    pub synced: bool,
    pub encoding: Encoding,
    /// Plain text: the weight of all of it.
    pub total: u32,
    /// Lines the table had no room for.
    pub dropped: u32,
}

impl Lyrics {
    /// The line playing `position_ms` into a track of `duration_ms`:
    /// `None` before the first timed line.
    pub fn find(&self, lines: &[Line], position_ms: u32, duration_ms: u32) -> Option<usize> {
        let lines = lines.get(..self.len)?;
        let key = if self.synced {
            position_ms
        } else if duration_ms == 0 {
            0
        } else {
            (u64::from(position_ms.min(duration_ms)) * u64::from(self.total)
                / u64::from(duration_ms)) as u32
        };
        lines.partition_point(|l| l.time <= key).checked_sub(1)
    }

    /// When line `i` of `lines` starts, rounded up so that [`find`](Self::find)
    /// gives it there.
    pub fn start(&self, lines: &[Line], i: usize, duration_ms: u32) -> u32 {
        let time = lines.get(i).map_or(0, |l| l.time);
        if self.synced || self.total == 0 {
            return time;
        }
        (u64::from(time) * u64::from(duration_ms)).div_ceil(u64::from(self.total)) as u32
    }
}

/// Parses `size` bytes of a source, read [`CHUNK`] bytes at a time by
/// `read(offset, buffer)` (which returns the bytes read, 0 at the end),
/// into `lines`.
pub fn read(
    format: Format,
    declared: Option<Encoding>,
    size: u32,
    lines: &mut [Line],
    mut read: impl FnMut(u32, &mut [u8]) -> usize,
) -> Lyrics {
    let mut parser = Parser::new(format, declared);
    let mut buf = [0u8; CHUNK];
    let mut at = 0;
    while at < size {
        let want = (size - at).min(CHUNK as u32) as usize;
        let n = read(at, &mut buf[..want]).min(want);
        if n == 0 {
            break;
        }
        parser.feed(&buf[..n], lines);
        at += n as u32;
    }
    parser.finish(lines)
}
