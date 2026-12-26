//! "DAP Neo CE", as lines between places of a grid.

/// A letter's lines: each goes from corner to corner, four to the right and
/// six down at most.
type Letter = &'static [&'static [(i8, i8)]];

const D: Letter = &[&[(0, 0), (0, 6), (2, 6), (4, 4), (4, 2), (2, 0), (0, 0)]];
const A: Letter = &[&[(0, 6), (2, 0), (4, 6)], &[(1, 4), (3, 4)]];
const P: Letter = &[&[(0, 6), (0, 0), (3, 0), (4, 1), (4, 2), (3, 3), (0, 3)]];
const N: Letter = &[&[(0, 6), (0, 0), (4, 6), (4, 0)]];
const E: Letter = &[&[(4, 0), (0, 0), (0, 6), (4, 6)], &[(0, 3), (3, 3)]];
const C: Letter = &[&[
    (4, 1),
    (3, 0),
    (1, 0),
    (0, 1),
    (0, 5),
    (1, 6),
    (3, 6),
    (4, 5),
]];
const SMALL_E: Letter = &[&[
    (0, 4),
    (4, 4),
    (4, 2),
    (3, 1),
    (1, 1),
    (0, 2),
    (0, 5),
    (1, 6),
    (4, 6),
]];
const SMALL_O: Letter = &[&[
    (1, 1),
    (3, 1),
    (4, 2),
    (4, 5),
    (3, 6),
    (1, 6),
    (0, 5),
    (0, 2),
    (1, 1),
]];

/// The letters, where each begins from the middle, and its row of them.
const NAME: [(Letter, i8, usize); 8] = [
    (D, -9, 0),
    (A, -2, 0),
    (P, 5, 0),
    (N, -14, 1),
    (SMALL_E, -8, 1),
    (SMALL_O, -2, 1),
    (C, 5, 1),
    (E, 11, 1),
];

/// A row of letters: a unit of its grid, its top, how far it is
/// moved to the left, and how thick a line's
/// bubble is from its middle, 16ths of a pixel.
struct Row {
    unit: i32,
    top: i32,
    left: i32,
    thick: i32,
}
const ROWS: [Row; 2] = [
    Row {
        unit: 176,
        top: -70 * 16,
        left: 0,
        thick: 138,
    },
    Row {
        unit: 114,
        top: 22 * 16,
        left: 57,
        thick: 86,
    },
];

/// More stars than there are.
pub(crate) const POINTS: usize = 200;

/// A line of the name.
#[derive(Clone, Copy)]
pub(crate) struct Stroke {
    /// Its two ends, 16ths of a pixel from the middle.
    pub(crate) ends: [i16; 4],
    /// How thick it is, in the same, and how long in units.
    pub(crate) thick: u8,
    long: u8,
    /// No other line comes before it in its stroke of the pen.
    first: bool,
}

pub(crate) const fn count() -> usize {
    let (mut n, mut i) = (0, 0);
    while i < NAME.len() {
        let mut k = 0;
        while k < NAME[i].0.len() {
            n += NAME[i].0[k].len() - 1;
            k += 1;
        }
        i += 1;
    }
    n
}

pub(crate) static STROKES: [Stroke; count()] = strokes();

pub(crate) const fn strokes() -> [Stroke; count()] {
    let mut to = [Stroke {
        ends: [0; 4],
        thick: 0,
        long: 0,
        first: false,
    }; count()];
    let (mut n, mut i) = (0, 0);
    while i < NAME.len() {
        let (letter, across, row) = NAME[i];
        let row = &ROWS[row];
        let mut k = 0;
        while k < letter.len() {
            let mut j = 1;
            while j < letter[k].len() {
                let ((a, b), (c, d)) = (letter[k][j - 1], letter[k][j]);
                let left = across as i32 * row.unit - row.left;
                let (x, y) = ((c - a).unsigned_abs(), (d - b).unsigned_abs());
                to[n] = Stroke {
                    ends: [
                        (a as i32 * row.unit + left) as i16,
                        (b as i32 * row.unit + row.top) as i16,
                        (c as i32 * row.unit + left) as i16,
                        (d as i32 * row.unit + row.top) as i16,
                    ],
                    thick: row.thick as u8,
                    long: if x > y { x } else { y },
                    first: j == 1,
                };
                n += 1;
                j += 1;
            }
            k += 1;
        }
        i += 1;
    }
    to
}

/// Star `n` of it, 16ths of a pixel from the middle, and whether it is on a
/// corner.
pub(crate) fn each(n: usize) -> Option<(i32, i32, bool)> {
    let mut left = n as i32;
    for s in &STROKES {
        let long = i32::from(s.long);
        // A line's first star is the last of the one before.
        let all = long + i32::from(s.first);
        if left < all {
            let i = left + i32::from(!s.first);
            let [a, b, c, d] = s.ends.map(i32::from);
            let at = |from: i32, to: i32| from + (to - from) * i / long;
            return Some((at(a, c), at(b, d), i == 0 || i == long));
        }
        left -= all;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_fits_the_screen() {
        let n = (0..POINTS).take_while(|&n| each(n).is_some()).count();
        assert!((100..150).contains(&n), "{n}");
        for (x, y, _) in (0..n).filter_map(each) {
            assert!(x.abs() < 112 * 16 && y.abs() < 80 * 16);
        }
    }
}
