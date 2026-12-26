//! Natural sort for library names, ported from CE's sort keys
//! (`ref/patches/sort_keys/sort_keys.md`, reference `host_ref.py`).
//!
//! A name is a slice of UTF-16 code units. It sorts by its key, a sequence of
//! key units built like this:
//!
//! 1. The name ends at its first NUL. Leading and trailing spaces are ignored.
//! 2. One leading "The" (folded, any case) plus at least one space is
//!    dropped when more follows, along with the spaces after it.
//! 3. ASCII letters fold to upper case. Latin-1 letters fold to their
//!    unaccented upper-case base, with Æ to AE, ß to SS and Œ to OE.
//!    Combining marks U+0300 to U+036F are dropped. Other units stay as
//!    they are.
//! 4. A run of ASCII digits becomes [`MARK`], the count of significant
//!    digits, then those digits. Runs therefore order by value, after the
//!    end of a key and before any letter.
//!
//! Keys compare unit by unit, and a key that ends first sorts first.

use core::cmp::Ordering;

/// Starts a digit run in a key. Below every letter, above end of key.
pub const MARK: u32 = 0x0001;

const SPACE: u16 = 0x20;

/// The key of `name`, one key unit at a time.
pub fn key(name: &[u16]) -> Key<'_> {
    let name = match name.iter().position(|&unit| unit == 0) {
        Some(nul) => &name[..nul],
        None => name,
    };
    let start = name
        .iter()
        .position(|&unit| unit != SPACE)
        .unwrap_or(name.len());
    let end = name
        .iter()
        .rposition(|&unit| unit != SPACE)
        .map_or(start, |last| last + 1);
    let content = &name[start..end];
    Key {
        units: &content[article_len(content)..],
        pending: Pending::None,
    }
}

/// Orders two names by their keys.
pub fn compare(a: &[u16], b: &[u16]) -> Ordering {
    key(a).cmp(key(b))
}

/// Iterator over the key units of one name. Built by [`key`].
#[derive(Clone, Debug)]
pub struct Key<'a> {
    units: &'a [u16],
    pending: Pending<'a>,
}

/// Key units owed from the last name unit read.
#[derive(Clone, Copy, Debug)]
enum Pending<'a> {
    None,
    Second(u16),
    Count(u32, &'a [u16]),
    Digits(&'a [u16]),
}

impl Iterator for Key<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        match self.pending {
            Pending::None => {}
            Pending::Second(unit) => {
                self.pending = Pending::None;
                return Some(unit.into());
            }
            Pending::Count(count, digits) => {
                self.pending = Pending::Digits(digits);
                return Some(count);
            }
            Pending::Digits(digits) => {
                if let Some((&first, rest)) = digits.split_first() {
                    self.pending = if rest.is_empty() {
                        Pending::None
                    } else {
                        Pending::Digits(rest)
                    };
                    return Some(first.into());
                }
            }
        }
        loop {
            let (&unit, rest) = self.units.split_first()?;
            if is_digit(unit) {
                let run = self.units.iter().take_while(|&&u| is_digit(u)).count();
                let leading_zeros = self.units[..run - 1]
                    .iter()
                    .take_while(|&&u| u == 0x30)
                    .count();
                let digits = &self.units[leading_zeros..run];
                self.units = &self.units[run..];
                self.pending = Pending::Count(digits.len() as u32, digits);
                return Some(MARK);
            }
            self.units = rest;
            match fold(unit) {
                Fold::Drop => {}
                Fold::One(first) => return Some(first.into()),
                Fold::Two(first, second) => {
                    self.pending = Pending::Second(second);
                    return Some(first.into());
                }
            }
        }
    }
}

enum Fold {
    Drop,
    One(u16),
    Two(u16, u16),
}

fn is_digit(unit: u16) -> bool {
    (0x30..=0x39).contains(&unit)
}

fn fold(unit: u16) -> Fold {
    match unit {
        0x61..=0x7A => Fold::One(unit - 0x20),
        0x0300..=0x036F => Fold::Drop,
        0xC0..=0xC5 | 0xE0..=0xE5 => Fold::One(b'A'.into()),
        0xC6 | 0xE6 => Fold::Two(b'A'.into(), b'E'.into()),
        0xC7 | 0xE7 => Fold::One(b'C'.into()),
        0xC8..=0xCB | 0xE8..=0xEB => Fold::One(b'E'.into()),
        0xCC..=0xCF | 0xEC..=0xEF => Fold::One(b'I'.into()),
        0xD1 | 0xF1 => Fold::One(b'N'.into()),
        0xD2..=0xD6 | 0xD8 | 0xF2..=0xF6 | 0xF8 => Fold::One(b'O'.into()),
        0xD9..=0xDC | 0xF9..=0xFC => Fold::One(b'U'.into()),
        0xDD | 0xFD | 0xFF => Fold::One(b'Y'.into()),
        0xDF => Fold::Two(b'S'.into(), b'S'.into()),
        0x0152 | 0x0153 => Fold::Two(b'O'.into(), b'E'.into()),
        _ => Fold::One(unit),
    }
}

/// Length of a leading "The" article and the spaces after it, or 0.
/// `content` has no trailing spaces, so at least 5 units means more follows
/// the article and "The" alone keeps its key.
fn article_len(content: &[u16]) -> usize {
    const THE: [u16; 3] = [0x54, 0x48, 0x45];
    if content.len() < 5 || content[3] != SPACE {
        return 0;
    }
    let folds_to_the = content[..3]
        .iter()
        .zip(THE)
        .all(|(&unit, want)| matches!(fold(unit), Fold::One(folded) if folded == want));
    if !folds_to_the {
        return 0;
    }
    4 + content[4..]
        .iter()
        .take_while(|&&unit| unit == SPACE)
        .count()
}

/// Where a name's key starts, for a jump by letter: its first key unit,
/// or for a leading digit run the run's length and first digit. Initials
/// order as the keys they start do, so in a list sorted by [`compare`]
/// the rows that share an initial are one run, and a binary search finds
/// where each run starts. A name with no key (empty, or all spaces) has
/// the lowest initial.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Initial(u32);

/// UTF-16 units of a UTF-8 name that [`Initial::of_utf8`] reads: enough
/// for the spaces, the article and a digit run before the first unit.
const INITIAL_UNITS: usize = 64;

impl Initial {
    /// After every name's: for the rows a list keeps for last.
    pub const LAST: Initial = Initial(u32::MAX);

    pub fn of(name: &[u16]) -> Initial {
        let mut units = key(name);
        Initial(match units.next() {
            None => 0,
            Some(MARK) => {
                let count = units.next().unwrap_or(0).min(0xFF);
                let digit = units.next().unwrap_or(0x30) & 0xFF;
                MARK << 16 | count << 8 | digit
            }
            Some(unit) => unit << 16,
        })
    }

    /// The initial of a UTF-8 name, from its first 64 UTF-16 units.
    pub fn of_utf8(name: &str) -> Initial {
        let mut units = [0u16; INITIAL_UNITS];
        let mut n = 0;
        for (slot, unit) in units.iter_mut().zip(name.encode_utf16()) {
            *slot = unit;
            n += 1;
        }
        Initial::of(&units[..n])
    }

    /// The folded character the key starts with, unless it starts with a
    /// digit run or is empty.
    pub fn letter(self) -> Option<char> {
        let unit = self.0 >> 16;
        if unit <= MARK {
            return None;
        }
        Some(char::from_u32(unit).unwrap_or(char::REPLACEMENT_CHARACTER))
    }

    /// A leading digit run's count of significant digits (at most 255)
    /// and its first digit.
    pub fn digits(self) -> Option<(u8, char)> {
        (self.0 >> 16 == MARK).then(|| ((self.0 >> 8) as u8, char::from(self.0 as u8)))
    }
}
