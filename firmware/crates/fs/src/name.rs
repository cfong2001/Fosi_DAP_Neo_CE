//! Entry names: UTF-16 as stored, compared without regard to letter case.

use core::fmt::{self, Write};

/// A file name of at most 255 UTF-16 units.
#[derive(Clone)]
pub struct Name {
    units: [u16; Name::MAX],
    len: u8,
}

/// Code page 437 at 0x80..=0xFF, how Windows and Linux show 8.3 bytes.
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

impl Name {
    pub const MAX: usize = 255;

    pub(crate) const fn empty() -> Self {
        Self {
            units: [0; Name::MAX],
            len: 0,
        }
    }

    pub(crate) fn from_units(units: &[u16]) -> Option<Self> {
        let mut name = Self::empty();
        name.set_units(units).then_some(name)
    }

    /// Sets the name to `units`, in place; false (and no change) when they
    /// are more than [`Name::MAX`].
    pub(crate) fn set_units(&mut self, units: &[u16]) -> bool {
        let Some(to) = self.units.get_mut(..units.len()) else {
            return false;
        };
        to.copy_from_slice(units);
        self.len = units.len() as u8;
        true
    }

    /// Sets an empty name to an 8.3 name as shown: `NAME.EXT`, with the
    /// base or extension in lower case when the entry's NT flags (0x08,
    /// 0x10) say so.
    pub(crate) fn set_short(&mut self, short: &[u8; 11], lower_base: bool, lower_ext: bool) {
        for (c, part) in short_chars(short) {
            let lower = if part == Part::Base {
                lower_base
            } else {
                lower_ext
            };
            let c = if lower { c.to_ascii_lowercase() } else { c };
            for &unit in c.encode_utf16(&mut [0; 2]).iter() {
                self.units[usize::from(self.len)] = unit;
                self.len += 1;
            }
        }
    }

    pub fn units(&self) -> &[u16] {
        &self.units[..usize::from(self.len)]
    }

    /// The name's characters; an unpaired surrogate reads as U+FFFD.
    pub fn chars(&self) -> impl Iterator<Item = char> + '_ {
        char::decode_utf16(self.units().iter().copied()).map(|c| c.unwrap_or('\u{FFFD}'))
    }

    /// The name in UTF-8, cut at a character boundary if `buf` is short.
    pub fn to_utf8<'a>(&self, buf: &'a mut [u8]) -> &'a str {
        let mut len = 0;
        for c in self.chars() {
            if len + c.len_utf8() > buf.len() {
                break;
            }
            len += c.encode_utf8(&mut buf[len..]).len();
        }
        core::str::from_utf8(&buf[..len]).unwrap_or("")
    }

    /// Equal to `other` once both are mapped to upper case.
    pub fn eq_ignore_case(&self, other: &str) -> bool {
        self.chars().map(fold).eq(other.chars().map(fold))
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.chars().try_for_each(|c| f.write_char(c))
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{self}\"")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Base,
    Ext,
}

/// The characters of `NAME.EXT` with which part each belongs to.
fn short_chars(short: &[u8; 11]) -> impl Iterator<Item = (char, Part)> + '_ {
    let base_len = short[..8]
        .iter()
        .rposition(|&b| b != b' ')
        .map_or(0, |i| i + 1);
    let ext_len = short[8..]
        .iter()
        .rposition(|&b| b != b' ')
        .map_or(0, |i| i + 1);
    let base = short[..base_len].iter().enumerate().map(|(i, &b)| {
        // 0x05 stands for a leading 0xE5, which marks deleted entries.
        (if i == 0 && b == 0x05 { 0xE5 } else { b }, Part::Base)
    });
    let dot = (ext_len > 0).then_some((b'.', Part::Ext));
    let ext = short[8..8 + ext_len].iter().map(|&b| (b, Part::Ext));
    base.chain(dot).chain(ext).map(|(b, part)| (oem(b), part))
}

fn oem(b: u8) -> char {
    if b < 0x80 {
        char::from(b)
    } else {
        CP437
            .chars()
            .nth(usize::from(b - 0x80))
            .unwrap_or('\u{FFFD}')
    }
}

/// Whether `other` names this 8.3 entry, ignoring case.
pub(crate) fn short_matches(short: &[u8; 11], other: &str) -> bool {
    short_chars(short)
        .map(|(c, _)| fold(c))
        .eq(other.chars().map(fold))
}

/// Simple upper-case mapping: a character whose upper case is several
/// characters stays as it is.
fn fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_uppercase();
    }
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}
