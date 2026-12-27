//! Path text: a fixed buffer, CE's textual `.`/`..` collapsing, and the
//! folded component suffix used by the library search.

use crate::PATH_CAP;

/// A path of at most [`PATH_CAP`] bytes. A push that does not fit marks
/// the path overflowed instead of cutting it, and an overflowed path never
/// resolves.
pub struct Path {
    bytes: [u8; PATH_CAP],
    len: usize,
    overflow: bool,
}

impl Path {
    pub fn new() -> Self {
        Self {
            bytes: [0; PATH_CAP],
            len: 0,
            overflow: false,
        }
    }

    pub fn push_str(&mut self, text: &str) {
        match self.bytes.get_mut(self.len..self.len + text.len()) {
            Some(room) if !self.overflow => {
                room.copy_from_slice(text.as_bytes());
                self.len += text.len();
            }
            _ => self.overflow = true,
        }
    }

    pub fn push_char(&mut self, c: char) {
        self.push_str(c.encode_utf8(&mut [0; 4]));
    }

    pub fn as_str(&self) -> &str {
        // Whole strs are pushed and cuts land after a '/'.
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    pub fn overflowed(&self) -> bool {
        self.overflow
    }

    fn last(&self) -> Option<u8> {
        self.len.checked_sub(1).map(|at| self.bytes[at])
    }
}

pub fn has_drive(entry: &str) -> bool {
    let b = entry.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// The entry from the card root: drive letter and leading `/` dropped.
pub fn root_relative(entry: &str) -> &str {
    let rest = if has_drive(entry) { &entry[2..] } else { entry };
    rest.trim_start_matches('/')
}

/// Collapses `.` and `..` textually; `..` never pops above the root.
pub fn collapse_dots(path: &str) -> Path {
    let mut out = Path::new();
    let base = usize::from(path.starts_with('/'));
    if base == 1 {
        out.push_str("/");
    }
    for part in path.split('/').filter(|part| !part.is_empty()) {
        match part {
            "." => {}
            ".." => {
                if out.len > base {
                    out.len -= 1;
                    while out.len > base && out.last() != Some(b'/') {
                        out.len -= 1;
                    }
                }
            }
            _ => {
                out.push_str(part);
                out.push_str("/");
            }
        }
    }
    if out.len > base && out.last() == Some(b'/') {
        out.len -= 1;
    }
    out
}

/// `folder/entry`, collapsed.
pub fn join(folder: &str, entry: &str) -> Path {
    let mut joined = Path::new();
    joined.push_str(folder);
    if !folder.ends_with('/') {
        joined.push_str("/");
    }
    joined.push_str(entry);
    let mut out = collapse_dots(joined.as_str());
    out.overflow |= joined.overflow;
    out
}

/// How many trailing components the two paths share once folded, ignoring
/// empty, `.` and `..` components.
pub fn suffix_score(entry: &str, candidate: &str) -> usize {
    fn parts(path: &str) -> impl Iterator<Item = &str> {
        path.rsplit('/')
            .filter(|part| !part.is_empty() && *part != "." && *part != "..")
    }
    parts(entry)
        .zip(parts(candidate))
        .take_while(|(a, b)| folded(a).eq(folded(b)))
        .count()
}

/// CE's fold: ASCII case, and Latin-1 letters to their unaccented lower
/// case base (Æ to ae, Þ to th, ß to ss). Everything else is unchanged.
fn folded(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().flat_map(|c| {
        let (first, second) = fold(c);
        core::iter::once(first).chain(second)
    })
}

fn fold(c: char) -> (char, Option<char>) {
    let single = match c {
        'A'..='Z' => c.to_ascii_lowercase(),
        'À'..='Å' | 'à'..='å' => 'a',
        'Æ' | 'æ' => return ('a', Some('e')),
        'Ç' | 'ç' => 'c',
        'È'..='Ë' | 'è'..='ë' => 'e',
        'Ì'..='Ï' | 'ì'..='ï' => 'i',
        'Ð' | 'ð' => 'd',
        'Ñ' | 'ñ' => 'n',
        'Ò'..='Ö' | 'Ø' | 'ò'..='ö' | 'ø' => 'o',
        'Ù'..='Ü' | 'ù'..='ü' => 'u',
        'Ý' | 'ý' | 'ÿ' => 'y',
        'Þ' | 'þ' => return ('t', Some('h')),
        'ß' => return ('s', Some('s')),
        _ => c,
    };
    (single, None)
}
