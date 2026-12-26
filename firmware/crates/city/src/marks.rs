//! The landmarks: a building for each group of the player's features, with a
//! room for each feature. The settings have a whole city, the capital
//! ([`crate::capital`]), of which there is only the lawn here.
//!
//! To add one, draw it in [`SHAPES`], name it in [`NAMES`], and give its rooms
//! a place each in [`ROOMS`]; `neo_ui::rooms` says what is in them. The land
//! round a landmark is the world's: only what is drawn stands on it.
//!
//! ```text
//!   .  the land as it is     ,  lawn    ;  flowers    _  a path
//!   1 to 9  walls of 10 to 26 floors    a to i  as high, in its second colour
//!   T  a spire               -  a low wall
//! ```

use crate::capital::{self, SITES};
use crate::plan::{CITIES, LISTS, SLOT};
use crate::plate::Lot;

/// Those that are drawn here.
const DRAWN: usize = 1;
/// And the capital, the last one.
pub const LANDMARKS: usize = DRAWN + 1;
/// Its place among all there are.
pub const CAPITAL: usize = CITIES + LISTS + DRAWN;

pub const NAMES: [&str; LANDMARKS] = ["Library", "Capital"];

/// Where the rooms are, in lots from the drawing's corner. The eye looks
/// from the first row's side.
const ROOMS: [&[(u8, u8)]; DRAWN] = [&[(2, 1), (4, 2), (6, 1), (8, 2), (10, 1)]];

/// The colour of each one's rooms, so that they stand out of its walls.
const DOORS_HUE: [u8; DRAWN] = [4];

struct Shape {
    wide: i32,
    hues: [u8; 2],
    rows: &'static [u8],
}

/// The buildings drawn, by their numbers.
const SHAPES: [Shape; DRAWN] = [
    // Steps up to a reading room.
    Shape {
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
];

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
    if mark == DRAWN {
        let (x, z) = (x - SLOT / 2, z - SLOT / 2);
        return if x * x + z * z < capital::FAR * capital::FAR {
            Some(Lot::land(Lot::GRASS, 0))
        } else {
            None
        };
    }
    let shape = &SHAPES[mark];
    let (cx, cz) = corner(shape);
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

/// The most rooms one of these has.
const MOST: usize = 5;

/// Each room's place in its slot and its floors, worked out as this builds:
/// who walks there has no use for the drawings.
static DOORS: [[(u8, u8, u8); MOST]; DRAWN] = {
    let mut of = [[(0, 0, 0); MOST]; DRAWN];
    let mut mark = 0;
    while mark < DRAWN {
        let (cx, cz) = corner(&SHAPES[mark]);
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
    if let Some(of) = DOORS.get(mark) {
        let (x, z, floors) = of[n];
        ((x.into(), z.into()), floors.into())
    } else {
        let (x, z) = SITES[n];
        ((SLOT / 2 + i32::from(x), SLOT / 2 + i32::from(z)), 0)
    }
}

/// How many rooms a landmark has.
pub const COUNT: [u8; LANDMARKS] = [ROOMS[0].len() as u8, SITES.len() as u8];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_drawing_is_whole() {
        for (mark, name) in NAMES[..DRAWN].iter().enumerate() {
            let s = &SHAPES[mark];
            assert_eq!(s.rows.len() as i32 % s.wide, 0, "{name}");
            assert!(!s.rows.contains(&b' '), "{name}");
        }
    }
}
