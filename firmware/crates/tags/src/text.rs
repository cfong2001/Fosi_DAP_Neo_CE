//! Text fields and the decoders and number parsers tags need.

use core::fmt;

/// UTF-8 text of at most `N` bytes.
#[derive(Clone)]
pub struct Text<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Default for Text<N> {
    fn default() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }
}

impl<const N: usize> Text<N> {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Replaces the text, cut at a character boundary to fit.
    pub(crate) fn set(&mut self, value: &str) {
        self.len = 0;
        for c in value.chars() {
            if self.len + c.len_utf8() > N {
                break;
            }
            self.len += c.encode_utf8(&mut self.bytes[self.len..]).len();
        }
    }
}

impl<const N: usize> fmt::Debug for Text<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

/// Writes `chars` into `out` as UTF-8, as many as fit, and returns them.
pub(crate) fn collect(chars: impl Iterator<Item = char>, out: &mut [u8]) -> &str {
    let mut len = 0;
    for c in chars {
        if c == '\0' {
            break;
        }
        if len + c.len_utf8() > out.len() {
            break;
        }
        len += c.encode_utf8(&mut out[len..]).len();
    }
    core::str::from_utf8(&out[..len]).unwrap_or("")
}

pub(crate) fn latin1(bytes: &[u8]) -> impl Iterator<Item = char> + '_ {
    bytes.iter().map(|&b| char::from(b))
}

/// UTF-16 in the given byte order; an unpaired surrogate reads as U+FFFD.
pub(crate) fn utf16(bytes: &[u8], big_endian: bool) -> impl Iterator<Item = char> + '_ {
    let units = bytes.chunks_exact(2).map(move |p| {
        if big_endian {
            u16::from_be_bytes([p[0], p[1]])
        } else {
            u16::from_le_bytes([p[0], p[1]])
        }
    });
    char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}'))
}

/// UTF-16 with an optional byte-order mark (little-endian without one).
pub(crate) fn utf16_bom(bytes: &[u8]) -> impl Iterator<Item = char> + '_ {
    match bytes {
        [0xFE, 0xFF, rest @ ..] => utf16(rest, true),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, false),
        _ => utf16(bytes, false),
    }
}

/// UTF-8, with invalid sequences as U+FFFD.
pub(crate) fn utf8(bytes: &[u8]) -> impl Iterator<Item = char> + '_ {
    bytes.utf8_chunks().flat_map(|chunk| {
        let bad = (!chunk.invalid().is_empty()).then_some('\u{FFFD}');
        chunk.valid().chars().chain(bad)
    })
}

/// `3`, `3/12`, ` 03 / 12 `: the leading number and an optional total.
pub(crate) fn number_pair(value: &str) -> (Option<u32>, Option<u32>) {
    let mut parts = value.splitn(2, '/');
    let lead = |s: Option<&str>| {
        let s = s?.trim();
        let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        s[..digits].parse::<u32>().ok()
    };
    (lead(parts.next()), lead(parts.next()))
}

/// A decimal like `-6.50 dB` or `0.988` scaled by 10^`places`, digits
/// beyond those dropped.
pub(crate) fn decimal(value: &str, places: u32) -> Option<i64> {
    let s = value.trim();
    let (negative, s) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    let int_len = s.bytes().take_while(u8::is_ascii_digit).count();
    let rest = &s[int_len..];
    let frac = rest.strip_prefix('.').unwrap_or("");
    let frac_len = frac.bytes().take_while(u8::is_ascii_digit).count();
    if int_len == 0 && frac_len == 0 || int_len > 9 {
        return None;
    }
    let mut v: i64 = s[..int_len].parse().unwrap_or(0);
    for i in 0..places as usize {
        let digit = frac
            .as_bytes()
            .get(i)
            .filter(|_| i < frac_len)
            .map_or(0, |d| i64::from(d - b'0'));
        v = v * 10 + digit;
    }
    Some(if negative { -v } else { v })
}
