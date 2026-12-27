//! A line's text, from its bytes in the source to what the screen shows.

use crate::Encoding;

/// Decodes one line's bytes into `out` as UTF-8: a byte order mark at its
/// start sets UTF-16's byte order, UTF-8 that is not valid reads as
/// Latin-1, control characters go, enhanced LRC's word tags (`<mm:ss.xx>`)
/// go, and so does space at either end. Text that does not fit is cut at
/// a character.
pub fn decode<'o>(raw: &[u8], encoding: Encoding, out: &'o mut [u8]) -> &'o str {
    let mut w = Writer { out, len: 0 };
    match encoding {
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let (little, body) = match raw {
                [0xFF, 0xFE, rest @ ..] => (true, rest),
                [0xFE, 0xFF, rest @ ..] => (false, rest),
                _ => (encoding == Encoding::Utf16Le, raw),
            };
            let units = body.chunks_exact(2).map(|p| {
                if little {
                    u16::from_le_bytes([p[0], p[1]])
                } else {
                    u16::from_be_bytes([p[0], p[1]])
                }
            });
            for c in char::decode_utf16(units) {
                if !w.put(c.unwrap_or('\u{FFFD}')) {
                    break;
                }
            }
        }
        Encoding::Utf8 | Encoding::Latin1 => {
            let body = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
            let text = match core::str::from_utf8(body) {
                _ if encoding == Encoding::Latin1 => None,
                Ok(s) => Some(s),
                // A line cut at LINE_BYTES inside its last character.
                Err(e) if e.error_len().is_none() && raw.len() >= crate::LINE_BYTES => {
                    core::str::from_utf8(&body[..e.valid_up_to()]).ok()
                }
                Err(_) => None,
            };
            match text {
                Some(s) => {
                    for c in s.chars() {
                        if !w.put(c) {
                            break;
                        }
                    }
                }
                None => {
                    for &b in body {
                        if !w.put(char::from(b)) {
                            break;
                        }
                    }
                }
            }
        }
    }
    let n = strip_word_tags(&mut w.out[..w.len]);
    let text = &w.out[..n];
    let start = text.iter().position(|&b| b != b' ').unwrap_or(n);
    let end = text
        .iter()
        .rposition(|&b| b != b' ')
        .map_or(start, |e| e + 1);
    core::str::from_utf8(&text[start..end]).unwrap_or("")
}

struct Writer<'o> {
    out: &'o mut [u8],
    len: usize,
}

impl Writer<'_> {
    /// Adds `c` as the screen shows it; false once it does not fit.
    fn put(&mut self, c: char) -> bool {
        let c = match c {
            '\t' => ' ',
            '\u{FEFF}' => return true,
            c if c.is_control() => return true,
            c => c,
        };
        let mut tmp = [0u8; 4];
        let enc = c.encode_utf8(&mut tmp).as_bytes();
        let Some(dst) = self.out.get_mut(self.len..self.len + enc.len()) else {
            return false;
        };
        dst.copy_from_slice(enc);
        self.len += enc.len();
        true
    }
}

/// Removes `<mm:ss.xx>` tags in place; returns the length left.
fn strip_word_tags(b: &mut [u8]) -> usize {
    let (mut read, mut write) = (0, 0);
    while read < b.len() {
        if b[read] == b'<'
            && let Some(len) = word_tag(&b[read..])
        {
            read += len;
            continue;
        }
        b[write] = b[read];
        write += 1;
        read += 1;
    }
    write
}

/// The length of the word tag `b` starts with, if it starts with one.
fn word_tag(b: &[u8]) -> Option<usize> {
    let close = b.iter().take(16).position(|&c| c == b'>')?;
    crate::parse_time(&b[1..close])?;
    Some(close + 1)
}
