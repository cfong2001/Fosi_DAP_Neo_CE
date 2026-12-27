//! The playlist's bytes as lines: chunked reads, the UTF-8 sniff with its
//! Windows-1252 fallback, BOM skipping, and CE's line and space rules.

use crate::{LINE_CAP, Library, Line, ReadError};

const CHUNK: usize = 512;

/// Windows-1252 at 0x80..0x9F (U+FFFD where it assigns nothing).
const CP1252_HIGH: [u16; 32] = [
    0x20AC, 0xFFFD, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0xFFFD, 0x017D, 0xFFFD, 0xFFFD, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0xFFFD, 0x017E, 0x0178,
];

pub enum LineEnd {
    Line,
    Eof,
}

pub struct Decoder<'a, L: Library> {
    library: &'a mut L,
    file: Option<L::File>,
    size: u64,
    offset: u64,
    utf8: bool,
    failed: bool,
    chunk: [u8; CHUNK],
    chunk_start: u64,
    chunk_len: usize,
}

impl<'a, L: Library> Decoder<'a, L> {
    pub fn new(library: &'a mut L, file: L::File) -> Self {
        let size = library.size(&file);
        let mut decoder = Self {
            library,
            file: Some(file),
            size,
            offset: 0,
            utf8: false,
            failed: false,
            chunk: [0; CHUNK],
            chunk_start: 0,
            chunk_len: 0,
        };
        decoder.utf8 = decoder.sniff_utf8();
        if decoder.utf8
            && (0..3)
                .map(|at| decoder.byte(at))
                .eq([0xEF, 0xBB, 0xBF].map(Some))
        {
            decoder.offset = 3;
        }
        decoder
    }

    pub fn library(&mut self) -> &mut L {
        self.library
    }

    pub fn close(mut self) {
        if let Some(file) = self.file.take() {
            self.library.close(file);
        }
    }

    fn byte(&mut self, at: u64) -> Option<u8> {
        if at >= self.size || self.failed {
            return None;
        }
        let cached = at - self.chunk_start.min(at);
        if at < self.chunk_start || cached >= self.chunk_len as u64 {
            let want = (self.size - at).min(CHUNK as u64) as usize;
            let file = self.file.as_mut()?;
            match self.library.read(file, at, &mut self.chunk[..want]) {
                Ok(got) if got > 0 && got <= want => {
                    self.chunk_start = at;
                    self.chunk_len = got;
                }
                _ => {
                    self.failed = true;
                    return None;
                }
            }
        }
        Some(self.chunk[(at - self.chunk_start) as usize])
    }

    fn sniff_utf8(&mut self) -> bool {
        let mut at = 0;
        while let Some(lead) = self.byte(at) {
            let len = seq_len(lead);
            if len == 0 {
                return false;
            }
            for i in 1..len {
                match self.byte(at + i as u64) {
                    Some(next) if continuation_ok(lead, i, next) => {}
                    _ => return false,
                }
            }
            at += len as u64;
        }
        true
    }

    /// The next code point, or `None` at the end or on a read error.
    fn next_cp(&mut self) -> Option<u32> {
        let lead = self.byte(self.offset)?;
        self.offset += 1;
        if !self.utf8 {
            return Some(match lead {
                0x80..=0x9F => u32::from(CP1252_HIGH[usize::from(lead - 0x80)]),
                _ => u32::from(lead),
            });
        }
        let len = seq_len(lead);
        let mut cp = if len == 1 {
            u32::from(lead)
        } else {
            u32::from(lead & (0x7F >> len))
        };
        for _ in 1..len {
            let next = self.byte(self.offset)?;
            self.offset += 1;
            cp = (cp << 6) | u32::from(next & 0x3F);
        }
        Some(cp)
    }

    /// Reads one line, trimmed of leading and trailing white space.
    pub fn line(&mut self, out: &mut Line) -> Result<LineEnd, ReadError> {
        out.len = 0;
        out.overflowed = false;
        if self.failed {
            return Err(ReadError);
        }
        if self.offset >= self.size {
            return Ok(LineEnd::Eof);
        }
        let mut len = 0;
        let mut content_end = 0;
        let mut stopped = false;
        while self.offset < self.size {
            let Some(cp) = self.next_cp() else {
                return Err(ReadError);
            };
            if is_break(cp, self.utf8) {
                if cp == u32::from(b'\r') && self.byte(self.offset) == Some(b'\n') {
                    self.offset += 1;
                }
                break;
            }
            if stopped || (len == 0 && is_space(cp)) {
                continue;
            }
            // A NUL ends the text, as it does for CE's C strings.
            let Some(c) = char::from_u32(cp).filter(|&c| c != '\0') else {
                stopped = true;
                continue;
            };
            let width = c.len_utf8();
            if len + width > LINE_CAP {
                out.overflowed = true;
                stopped = true;
                continue;
            }
            c.encode_utf8(&mut out.bytes[len..]);
            len += width;
            if !is_space(cp) {
                content_end = len;
            }
        }
        if self.failed {
            return Err(ReadError);
        }
        out.len = content_end;
        Ok(LineEnd::Line)
    }
}

fn seq_len(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 0,
    }
}

fn continuation_ok(lead: u8, index: usize, next: u8) -> bool {
    let range = match (index, lead) {
        (1, 0xE0) => 0xA0..=0xBF,
        (1, 0xED) => 0x80..=0x9F,
        (1, 0xF0) => 0x90..=0xBF,
        (1, 0xF4) => 0x80..=0x8F,
        _ => 0x80..=0xBF,
    };
    range.contains(&next)
}

fn is_space(cp: u32) -> bool {
    matches!(cp, 0x20 | 0x09..=0x0D | 0x85 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029
        | 0x202F | 0x205F | 0x3000)
}

fn is_break(cp: u32, utf8: bool) -> bool {
    cp == 0x0A || cp == 0x0D || (utf8 && matches!(cp, 0x85 | 0x2028 | 0x2029))
}
