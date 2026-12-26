//! What grows on the land. To add to it, draw a tile in [`TILES`], or add a
//! row to [`BIOMES`]: nothing else has to know.
//!
//! A biome wins a place by its climate: of all the rows, the one whose
//! warmth and rain are nearest. It then takes tiles by chance from those it
//! names, turned and mirrored by chance too, and fills in its own materials.

use crate::hash;
use crate::plate::Lot;

/// Lots along a tile.
const SIDE: usize = 8;

/// A drawing of 8 by 8 lots:
///
/// ```text
///   .  the ground      ,  the other ground    *  what blooms on it
///   t  a small tree    T  a tall one          o  a boulder
///   ~  water
/// ```
type Tile = [u8; SIDE * SIDE];

/// The rows as one run of bytes: each row by itself would be a constant the
/// linker keeps where every part can reach it, and that room is short.
const fn tiles<const N: usize>(rows: [[&[u8; SIDE]; SIDE]; N]) -> [Tile; N] {
    let mut out = [[0; SIDE * SIDE]; N];
    let mut i = 0;
    while i < N * SIDE * SIDE {
        out[i / (SIDE * SIDE)][i % (SIDE * SIDE)] =
            rows[i / (SIDE * SIDE)][i / SIDE % SIDE][i % SIDE];
        i += 1;
    }
    out
}

static TILES: [Tile; 14] = tiles([
    // 0: open ground.
    [
        b"........",
        b"........",
        b"........",
        b"....,...",
        b"........",
        b"........",
        b".,......",
        b"........",
    ],
    // 1: a few flowers.
    [
        b"........",
        b"..*.....",
        b".*,*....",
        b"..*.....",
        b".....*..",
        b"....*,..",
        b".....*..",
        b"........",
    ],
    // 2: a lone tree.
    [
        b"........",
        b"..,,....",
        b".,tT,...",
        b".,Tt,...",
        b"..,,....",
        b"........",
        b"......o.",
        b"........",
    ],
    // 3: an open wood.
    [
        b"t..t....",
        b"..tT..t.",
        b".t.t....",
        b"...,,.tT",
        b"T.....t.",
        b"tt..t...",
        b"...tTt..",
        b".t..t..t",
    ],
    // 4: a thick wood.
    [
        b"tTt.ttTt",
        b"Tttttttt",
        b"ttTtt.tT",
        b".ttttTtt",
        b"tttTtttt",
        b"tTttt.tt",
        b"ttt.tTtt",
        b"TtttttTt",
    ],
    // 5: a clearing with a pond.
    [
        b"tt...ttt",
        b"t..,,.tT",
        b".,~~~,.t",
        b".,~~~~,.",
        b"..,~~~,.",
        b"t..,,,.t",
        b"Tt.....t",
        b"tTt..ttt",
    ],
    // 6: boulders.
    [
        b"........",
        b".oo.....",
        b".ooo..,.",
        b"..o.....",
        b"........",
        b"....,.o.",
        b".....oo.",
        b"........",
    ],
    // 7: stripes, as dunes and furrows have.
    [
        b",,,,,,,,",
        b"........",
        b"........",
        b",,,,,,,,",
        b"........",
        b"........",
        b",,,,,,,,",
        b"........",
    ],
    // 8: fields with a hedge.
    [
        b"tttttttt",
        b",,,,***t",
        b"....***t",
        b",,,,***t",
        b"....***t",
        b",,,,***t",
        b"....***t",
        b",,,,***t",
    ],
    // 9: lone spikes.
    [
        b"........",
        b".T......",
        b"......t.",
        b"........",
        b"...t....",
        b"........",
        b"......T.",
        b".,......",
    ],
    // 10: a marsh.
    [
        b"..~~....",
        b".~~~~.t.",
        b"..~~,...",
        b"t...,~~.",
        b"....~~~~",
        b".,t..~~.",
        b"~~......",
        b"~~~..t..",
    ],
    // 11: a ring of stones.
    [
        b"..o.o...",
        b".,,,,,..",
        b"o,,,,,o.",
        b".,,T,,..",
        b"o,,,,,o.",
        b".,,,,,..",
        b"..o.o...",
        b"........",
    ],
    // 12: rows of an orchard.
    [
        b"........",
        b".t.t.t.t",
        b"........",
        b".t.T.t.t",
        b"........",
        b".t.t.t.T",
        b"........",
        b".T.t.t.t",
    ],
    // 13: cracks that glow.
    [
        b"...*....",
        b"..**....",
        b"..*...o.",
        b".**.....",
        b".*..***.",
        b".***..*.",
        b"......**",
        b"..o....*",
    ],
]);

pub struct Biome {
    pub name: &'static str,
    /// How warm and how wet it likes it, 0 to 255.
    warm: i32,
    wet: i32,
    /// Its ground, the other ground, what blooms, trees and boulders.
    of: [u8; 5],
    /// How high its trees are, and how much higher the tall ones.
    tree: (i32, i32),
    /// Its slopes, and its peaks.
    pub slope: u8,
    pub peak: u8,
    /// The tiles it takes, each as likely; one named twice is likelier.
    tiles: [u8; 4],
}

use Lot as L;

/// The land round towns: farms, whatever the climate.
pub const FARMS: Biome = Biome {
    name: "Farmland",
    warm: 0,
    wet: 0,
    of: [L::GRASS, L::FIELD, L::WHEAT, L::WOOD, L::ROCK],
    tree: (2, 1),
    slope: L::GRASS,
    peak: L::ROCK,
    tiles: [8, 8, 12, 1],
};

pub const BIOMES: [Biome; 12] = [
    Biome {
        name: "Meadow",
        warm: 128,
        wet: 110,
        of: [L::GRASS, L::MOSS, L::FLOWER, L::WOOD, L::ROCK],
        tree: (2, 2),
        slope: L::ROCK,
        peak: L::SNOW,
        tiles: [0, 1, 2, 3],
    },
    Biome {
        name: "Forest",
        warm: 118,
        wet: 158,
        of: [L::GRASS, L::MOSS, L::FLOWER, L::WOOD, L::ROCK],
        tree: (3, 2),
        slope: L::ROCK,
        peak: L::SNOW,
        tiles: [4, 4, 3, 5],
    },
    Biome {
        name: "Autumn wood",
        warm: 88,
        wet: 128,
        of: [L::GRASS, L::SAVANNA, L::AUTUMN, L::AUTUMN, L::ROCK],
        tree: (3, 2),
        slope: L::ROCK,
        peak: L::SNOW,
        tiles: [4, 3, 3, 2],
    },
    Biome {
        name: "Blossom",
        warm: 152,
        wet: 146,
        of: [L::GRASS, L::BLOSSOM, L::BLOSSOM, L::BLOSSOM, L::ROCK],
        tree: (2, 1),
        slope: L::GRASS,
        peak: L::ROCK,
        tiles: [12, 3, 1, 5],
    },
    Biome {
        name: "Jungle",
        warm: 190,
        wet: 178,
        of: [L::MOSS, L::JUNGLE, L::FLOWER, L::JUNGLE, L::ROCK],
        tree: (4, 3),
        slope: L::JUNGLE,
        peak: L::ROCK,
        tiles: [4, 4, 5, 10],
    },
    Biome {
        name: "Savanna",
        warm: 180,
        wet: 104,
        of: [L::SAVANNA, L::SAND, L::GRASS, L::WOOD, L::CLAY],
        tree: (2, 1),
        slope: L::CLAY,
        peak: L::ROCK,
        tiles: [0, 2, 9, 6],
    },
    Biome {
        name: "Desert",
        warm: 180,
        wet: 68,
        of: [L::DUNE, L::SAND, L::SAND, L::CACTUS, L::CLAY],
        tree: (2, 1),
        slope: L::SAND,
        peak: L::CLAY,
        tiles: [7, 7, 0, 9],
    },
    Biome {
        name: "Red rocks",
        warm: 146,
        wet: 56,
        of: [L::CLAY, L::SAND, L::SAVANNA, L::CLAY, L::CLAY],
        tree: (4, 5),
        slope: L::CLAY,
        peak: L::CLAY,
        tiles: [6, 9, 0, 6],
    },
    Biome {
        name: "Fire land",
        warm: 216,
        wet: 54,
        of: [L::ASH, L::ROCK, L::LAVA, L::ASH, L::ROCK],
        tree: (3, 4),
        slope: L::ASH,
        peak: L::LAVA,
        tiles: [13, 13, 6, 0],
    },
    Biome {
        name: "Marsh",
        warm: 136,
        wet: 196,
        of: [L::MOSS, L::GRASS, L::FLOWER, L::WOOD, L::ROCK],
        tree: (2, 1),
        slope: L::MOSS,
        peak: L::ROCK,
        tiles: [10, 10, 5, 0],
    },
    Biome {
        name: "Taiga",
        warm: 66,
        wet: 146,
        of: [L::SNOW, L::ICE, L::MOSS, L::PINE, L::ROCK],
        tree: (4, 2),
        slope: L::ROCK,
        peak: L::SNOW,
        tiles: [4, 3, 3, 5],
    },
    Biome {
        name: "Crystal ice",
        warm: 50,
        wet: 92,
        of: [L::SNOW, L::ICE, L::ICE, L::CRYSTAL, L::ICE],
        tree: (3, 4),
        slope: L::ICE,
        peak: L::CRYSTAL,
        tiles: [0, 9, 11, 0],
    },
];

/// The biomes a tile of land may have: the nearest to the climate in its
/// middle, which changes little over it.
pub struct Near([&'static Biome; 4]);

fn far(b: &Biome, warm: i32, wet: i32) -> i32 {
    let (a, b) = (warm - b.warm, wet - b.wet);
    a * a + b * b
}

pub fn near(warm: i32, wet: i32) -> Near {
    let mut near = [&BIOMES[0]; 4];
    for (n, b) in BIOMES.iter().enumerate().skip(1) {
        // Sorted in, the last falling out.
        let mut at = n.min(4);
        while at > 0 && far(near[at - 1], warm, wet) > far(b, warm, wet) {
            at -= 1;
        }
        if at < 4 {
            near.copy_within(at..3, at + 1);
            near[at] = b;
        }
    }
    Near(near)
}

impl Near {
    /// The biome of a climate.
    pub fn of(&self, warm: i32, wet: i32) -> &'static Biome {
        let [mut best, rest @ ..] = self.0;
        for b in rest {
            if far(b, warm, wet) < far(best, warm, wet) {
                best = b;
            }
        }
        best
    }
}

impl Biome {
    /// Its lot at `x` and `z`, on land `up` floors high; `grain` is 0 or 1.
    pub fn lot(&self, seed: u32, (x, z): (i32, i32), up: i32, grain: i32) -> Lot {
        let side = SIDE as i32;
        let h = hash(seed ^ (((x / side) << 16) ^ (z / side)) as u32);
        let (mut a, mut b) = ((x % side) as usize, (z % side) as usize);
        if h & 4 != 0 {
            a = SIDE - 1 - a;
        }
        if h & 8 != 0 {
            b = SIDE - 1 - b;
        }
        if h & 16 != 0 {
            (a, b) = (b, a);
        }
        let tile = &TILES[usize::from(self.tiles[(h & 3) as usize])];
        let (which, more) = match tile[b * SIDE + a] {
            b',' => (1, 0),
            b'*' => (2, 0),
            b't' => (3, self.tree.0 + grain),
            b'T' => (3, self.tree.0 + self.tree.1 + grain),
            b'o' => (4, 1 + grain),
            b'~' if up == 0 => return Lot::land(Lot::SHALLOW, 0),
            _ => (0, 0),
        };
        Lot::land(self.of[which], up + more)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_are_drawn_with_what_there_is_and_each_biome_has_a_climate() {
        for tile in TILES {
            for c in &tile {
                assert!(b".,*tTo~".contains(c), "{}", *c as char);
            }
        }
        for b in &BIOMES {
            assert_eq!(near(b.warm, b.wet).of(b.warm, b.wet).name, b.name);
            assert!(b.tiles.iter().all(|&t| usize::from(t) < TILES.len()));
        }
    }
}
