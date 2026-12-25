//! The landmarks: a building for each group of the player's features, with a
//! room for each feature.
//!
//! To add one, draw it in [`shape`], name it in [`NAMES`], and give its rooms
//! a place each in [`ROOMS`]; `neo_ui::rooms` says what is in them. The land
//! round a landmark is the world's: only what is drawn stands on it.
//!
//! ```text
//!   .  the land as it is     ,  lawn    ;  flowers    _  a path
//!   1 to 9  walls of 10 to 26 floors    a to i  as high, in its second colour
//!   T  a spire               -  a low wall
//! ```

use crate::plan::{LISTS, SLOT};
use crate::plate::Lot;

pub const LANDMARKS: usize = 5;
/// Their slots come after the lists' ones.
pub const LIBRARY: usize = LISTS;
pub const HOUSE: usize = LISTS + 4;

pub const NAMES: [&str; LANDMARKS] = [
    "Library",
    "Concert hall",
    "Radio mast",
    "Clock tower",
    "White House",
];

/// Where the rooms are, in lots from the drawing's corner. The eye looks
/// from the first row's side.
const ROOMS: [&[(u8, u8)]; LANDMARKS] = [
    &[(2, 1), (4, 2), (6, 1), (8, 2), (10, 1)],
    &[(1, 2), (3, 2), (5, 2), (7, 2), (9, 2), (11, 2)],
    &[(4, 3)],
    &[(4, 3), (4, 1)],
    &[
        (1, 3),
        (3, 3),
        (5, 3),
        (7, 2),
        (7, 5),
        (9, 3),
        (11, 3),
        (13, 3),
        (12, 4),
    ],
];

/// The colour of each one's rooms, so that they stand out of its walls.
const DOORS_HUE: [u8; LANDMARKS] = [4, 4, 1, 13, 6];

struct Shape {
    wide: i32,
    hues: [u8; 2],
    rows: &'static [u8],
}

#[inline(always)]
const fn shape(mark: usize) -> Shape {
    match mark {
        // Steps up to a reading room.
        0 => Shape {
            wide: 13,
            hues: [1, 6],
            rows: b"_____________\
                    _111-_a_-111_\
                    _13333a33331_\
                    _13555555531_\
                    _135c999c531_\
                    _13555555531_\
                    _13333333331_\
                    _____________",
        },
        // Pipes, as on an organ, behind the stage.
        1 => Shape {
            wide: 13,
            hues: [13, 1],
            rows: b"_____________\
                    ,,_________,,\
                    a2b3c4d4c3b2a\
                    2468999998642\
                    2468888888642\
                    2444444444442\
                    ,,,,,,,,,,,,,",
        },
        // A mast on a hill's hut.
        2 => Shape {
            wide: 9,
            hues: [15, 13],
            rows: b",,,,,,,,,\
                    ,,,___,,,\
                    ,,1-_-1,,\
                    ,,_iTi_,,\
                    ,,1-c-1,,\
                    ,,,111,,,\
                    ,,,,,,,,,",
        },
        3 => Shape {
            wide: 9,
            hues: [11, 1],
            rows: b"_________\
                    _;__2__;_\
                    __28882__\
                    __58T85__\
                    __28882__\
                    _;__2__;_\
                    _________",
        },
        // Two wings, a portico and a dome.
        _ => Shape {
            wide: 15,
            hues: [15, 15],
            rows: b",,;,,,,_,,,,;,,\
                    ,,,,,,,_,,,,,,,\
                    ,,,,,,444,,,,,,\
                    ,4333366633334,\
                    ,3333379733333,\
                    ,333339T933333,\
                    ,3333379733333,\
                    ,4333366633334,\
                    ,;,,,,,,,,,,,;,",
        },
    }
}

/// Where the drawing's corner is in its slot.
const fn corner(shape: &Shape) -> (i32, i32) {
    let deep = shape.rows.len() as i32 / shape.wide;
    ((SLOT - shape.wide) / 2, (SLOT - deep) / 2)
}

const fn wall(hue: u8, floors: i32) -> Option<Lot> {
    Some(Lot::new(hue, floors, 1).alight(true))
}

/// What a landmark has at `x` and `z` of its slot.
pub const fn lot(mark: usize, (x, z): (i32, i32)) -> Option<Lot> {
    let shape = shape(mark);
    let (cx, cz) = corner(&shape);
    let (x, z) = (x - cx, z - cz);
    if x < 0 || z < 0 || x >= shape.wide {
        return None;
    }
    let at = (z * shape.wide + x) as usize;
    if at >= shape.rows.len() {
        return None;
    }
    let c = shape.rows[at];
    // A room's block has a colour of its own.
    let mut hues = shape.hues;
    let mut n = 0;
    while n < ROOMS[mark].len() {
        if ROOMS[mark][n].0 as i32 == x && ROOMS[mark][n].1 as i32 == z {
            hues = [DOORS_HUE[mark]; 2];
        }
        n += 1;
    }
    match c {
        b'1'..=b'9' => wall(hues[0], 8 + 2 * (c - b'0') as i32),
        b'a'..=b'i' => wall(hues[1], 8 + 2 * (c - b'a' + 1) as i32),
        b'T' => wall(hues[1], Lot::MOST),
        b'-' => wall(hues[0], 4),
        b',' => Some(Lot::land(Lot::GRASS, 0)),
        b';' => Some(Lot::land(Lot::BLOSSOM, 1)),
        b'_' => Some(Lot::land(Lot::SAND, 0)),
        _ => None,
    }
}

/// The most rooms a landmark has.
const MOST: usize = 9;

/// Each room's place in its slot and its floors, worked out as this builds:
/// who walks there has no use for the drawings.
static DOORS: [[(u8, u8, u8); MOST]; LANDMARKS] = {
    let mut of = [[(0, 0, 0); MOST]; LANDMARKS];
    let mut mark = 0;
    while mark < LANDMARKS {
        let (cx, cz) = corner(&shape(mark));
        let mut n = 0;
        while n < ROOMS[mark].len() {
            let (x, z) = (cx + ROOMS[mark][n].0 as i32, cz + ROOMS[mark][n].1 as i32);
            let Some(lot) = lot(mark, (x, z)) else {
                panic!("a room has walls")
            };
            assert!(lot.floors() > 3);
            of[mark][n] = (x as u8, z as u8, lot.floors() as u8);
            n += 1;
        }
        mark += 1;
    }
    of
};

/// Where a room is in the slot, and how high it stands.
#[inline(always)]
pub fn room(mark: usize, n: usize) -> ((i32, i32), i32) {
    let (x, z, floors) = DOORS[mark][n];
    ((x.into(), z.into()), floors.into())
}

/// How many rooms a landmark has.
pub const COUNT: [u8; LANDMARKS] = {
    let mut of = [0; LANDMARKS];
    let mut mark = 0;
    while mark < LANDMARKS {
        of[mark] = ROOMS[mark].len() as u8;
        mark += 1;
    }
    of
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_drawing_is_whole() {
        for (mark, name) in NAMES.iter().enumerate() {
            let s = shape(mark);
            assert_eq!(s.rows.len() as i32 % s.wide, 0, "{name}");
            assert!(!s.rows.contains(&b' '), "{name}");
        }
    }
}
