//! The land between the cities, on a grid of [`CELLS`] cells: made
//! once a map, in slices, with the memory the build is lent.
//!
//! 1. Smooth noise, its own coordinates bent by more of it, says where land
//!    is and where it rises; round cities and villages it stays low.
//! 2. Rain wears the mountains down. [`Land::drain`] finds each cell's way
//!    to the sea, from the coast inward and the lowest first ("priority
//!    flood", Barnes and others, 2014), and each way cuts in with the water
//!    it carries, from the mouth up (the "stream power" step of Braun and
//!    Willett, 2013). Where much water runs in the end is a river.
//! 3. Roads take the cheapest way over it: climbing and bridges cost, and
//!    they join the roads there are (after Galin and others, 2010 and 2011).
//!
//! [`paint`] then makes lots of it, rivers and roads as curves from cell to
//! cell.

use crate::biomes::{self, FARMS};
use crate::plan::{AREAS, CITIES, LISTS, Plan, TILE, root};
use crate::plate::Lot;
use crate::streets::{KERB, beside, long, way};
use crate::{Disk, hash};

/// The cells.
pub const CELLS: usize = (SIDE * SIDE) as usize;
/// Sectors a grid takes on the card, a word each cell.
pub const SECTORS: u32 = (2 * CELLS).div_ceil(512) as u32;
/// Words lent for the ways still to look at, two each.
const AHEAD: usize = 3_800;
/// The memory it takes.
pub const WORDS: usize = 5 * CELLS + AHEAD;

/// Heights count in eighths of what the card keeps, which are quarters of a
/// floor; this one is the sea's.
const SEA: i32 = 16 << 3;
const TOP: i32 = 127 << 3;
/// Rounds of rain.
const ROUNDS: usize = 9;
/// Cells whose water makes a brook, a river and a wide one.
const FLOWS: [u16; 3] = [56, 130, 320];

/// The eight neighbours: the way on is the one 4 places on.
const WAYS: [(i32, i32); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];
const NONE: u16 = u16::MAX;

/// [`crate::plan::noise`] number `of` of the world, this part's copy.
#[inline(never)]
fn some(plan: &Plan, of: u32, x: i32, z: i32, shift: u32) -> i32 {
    crate::plan::noise(plan.seed ^ of << 8, x, z, shift)
}

/// Cells along the world, whatever its size.
const SIDE: i32 = 64;

/// The grid over a world.
#[derive(Clone, Copy, Debug)]
pub struct Grid {
    /// A cell is `1 << shift` lots a side.
    shift: u32,
}

impl Grid {
    pub fn new(plan: &Plan) -> Grid {
        Grid {
            shift: (plan.side() / SIDE).trailing_zeros(),
        }
    }

    fn there((x, z): (i32, i32)) -> bool {
        (0..SIDE).contains(&x) && (0..SIDE).contains(&z)
    }

    fn cell(&self, (x, z): (i32, i32)) -> usize {
        ((z >> self.shift) * SIDE + (x >> self.shift)) as usize
    }

    fn at(&self, cell: usize) -> (i32, i32) {
        (cell as i32 % SIDE, cell as i32 / SIDE)
    }

    fn next(&self, cell: usize, way: usize) -> Option<usize> {
        let ((x, z), (dx, dz)) = (self.at(cell), WAYS[way]);
        Grid::there((x + dx, z + dz)).then(|| ((z + dz) * SIDE + x + dx) as usize)
    }
}

/// What the card keeps of a cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Cell {
    /// 0 to 127, the sea at 16.
    high: u8,
    /// 0 for none, up to 3, and where it runs.
    river: u8,
    flows: u8,
    /// 0 for none; 1 for a lane, 2 for a road, and where it goes on: 8 if
    /// it ends.
    road: u8,
    leads: u8,
}

impl Cell {
    fn pack(&self) -> u16 {
        let one = |size: u8, by: u16, on: u8| match size {
            0 => 0,
            _ => 1 + u16::from(size - 1) * by + u16::from(on),
        };
        let (river, road) = (
            one(self.river, 8, self.flows),
            one(self.road, 9, self.leads),
        );
        (u16::from(self.high) * 25 + river) * 19 + road
    }

    fn of(word: u16) -> Cell {
        let (rest, road) = (word / 19, word % 19);
        let (high, river) = (rest / 25, rest % 25);
        let two = |v: u16, by: u16| match v {
            0 => (0, 0),
            _ => ((1 + (v - 1) / by) as u8, ((v - 1) % by) as u8),
        };
        let ((river, flows), (road, leads)) = (two(river, 8), two(road, 9));
        Cell {
            high: high as u8,
            river,
            flows,
            road,
            leads,
        }
    }
}

/// The memory: per cell its height, the way its water goes, how much of it
/// there is, its turn and how much it rises each round; and the cells still ahead, the least first.
struct Land<'a> {
    grid: Grid,
    high: &'a mut [u16],
    way: &'a mut [u16],
    water: &'a mut [u16],
    order: &'a mut [u16],
    lift: &'a mut [u16],
    ahead: Ahead<'a>,
}

/// Cells by a number, the least on top.
struct Ahead<'a> {
    of: &'a mut [u16],
    n: usize,
}

impl Ahead<'_> {
    fn get(&self, i: usize) -> (u16, u16) {
        (self.of[2 * i], self.of[2 * i + 1])
    }

    fn put(&mut self, i: usize, (by, cell): (u16, u16)) {
        (self.of[2 * i], self.of[2 * i + 1]) = (by, cell);
    }

    fn push(&mut self, by: u16, cell: usize) {
        let mut i = self.n;
        if 2 * i + 2 > self.of.len() {
            return;
        }
        self.n += 1;
        while i > 0 && self.get((i - 1) / 2).0 > by {
            self.put(i, self.get((i - 1) / 2));
            i = (i - 1) / 2;
        }
        self.put(i, (by, cell as u16));
    }

    fn pop(&mut self) -> Option<(u16, usize)> {
        self.n = self.n.checked_sub(1)?;
        let (top, last) = (self.get(0), self.get(self.n));
        let mut i = 0;
        loop {
            let mut to = 2 * i + 1;
            if to >= self.n {
                break;
            }
            if to + 1 < self.n && self.get(to + 1).0 < self.get(to).0 {
                to += 1;
            }
            if self.get(to).0 >= last.0 {
                break;
            }
            self.put(i, self.get(to));
            i = to;
        }
        if self.n > 0 {
            self.put(i, last);
        }
        Some((top.0, usize::from(top.1)))
    }
}

/// Steps [`step`] takes.
pub const STEPS: usize = SIDE as usize + ROUNDS + 1 + ROADS;

/// The roads: the towns every world has, then the villages' lanes.
const ROADS: usize = AREAS - 1;
const fn town(road: usize) -> usize {
    [
        0,
        1,
        2,
        CITIES,
        CITIES + LISTS,
        CITIES + LISTS + 1,
        CITIES + LISTS + 2,
        CITIES + LISTS + 3,
        CITIES + LISTS + 4,
        4,
        5,
        6,
        7,
        8,
        9,
        10,
        11,
    ][road]
}

/// Does step `i`; `words` must hold what the last one left. The last one
/// writes the grid to the card.
pub fn step(plan: &Plan, disk: &mut dyn Disk, words: &mut [u16], i: usize) -> Option<()> {
    let grid = Grid::new(plan);
    let (high, rest) = words.get_mut(..WORDS)?.split_at_mut(CELLS);
    let (way, rest) = rest.split_at_mut(CELLS);
    let (water, rest) = rest.split_at_mut(CELLS);
    let (order, rest) = rest.split_at_mut(CELLS);
    let (lift, rest) = rest.split_at_mut(CELLS);
    let mut land = Land {
        grid,
        high,
        way,
        water,
        order,
        lift,
        ahead: Ahead { of: rest, n: 0 },
    };
    let rows = SIDE as usize;
    match i.checked_sub(rows) {
        None => land.rise(plan, i as i32),
        Some(round) if round < ROUNDS => land.rain(),
        Some(ROUNDS) => land.rivers(),
        Some(road) => {
            land.road(plan, road - ROUNDS);
            if road - ROUNDS == ROADS {
                return disk.put(plan.land_at(), land.high).then_some(());
            }
        }
    }
    Some(())
}

/// Reads the grid back into `cells`.
pub fn load(plan: &Plan, disk: &mut dyn Disk, cells: &mut [u16]) -> Option<()> {
    let mut b = [0; 512];
    for (k, cells) in cells.get_mut(..CELLS)?.chunks_mut(256).enumerate() {
        if !disk.read(plan.land_at() + k as u32, &mut b) {
            return None;
        }
        for (to, b) in cells.iter_mut().zip(b.chunks_exact(2)) {
            *to = u16::from_le_bytes([b[0], b[1]]);
        }
    }
    Some(())
}

impl Land<'_> {
    /// How high a cell is before any rain, about the sea, and how much it
    /// rises each round: 0 in the sea.
    fn shape(&self, plan: &Plan, (x, z): (i32, i32)) -> (i32, i32) {
        // Four units a cell, so that the noise is as smooth as it says; the
        // same number of bays and ranges whatever the world's size.
        let some = |of: u32, x: i32, z: i32, shift: u32| some(plan, of, x, z, shift);
        let (x4, z4) = (4 * x + 64, 4 * z + 64);
        let (wx, wz) = (some(1, x4, z4, 5) - 128, some(2, x4, z4, 5) - 128);
        let (u, v) = (x4 + wx / 6 + 64, z4 + wz / 6 + 64);
        let land = (some(3, u, v, 6) * 4 + some(4, u, v, 5) * 2 + some(5, u, v, 4)) / 7;
        let half = 1 << (self.grid.shift - 1);
        let near = plan.near(((x << self.grid.shift) + half, (z << self.grid.shift) + half));
        // Cells from the nearest town, and from the end of the world.
        let near = (near >> self.grid.shift).max(0);
        let edge = x.min(z).min(SIDE - 1 - x).min(SIDE - 1 - z);
        let land = land - 118 + (6 - near).max(0) * 22
            - (10 - edge - wx / 24).max(0) * 13
            - (2 - edge).max(0) * 80;
        // Ranges run where a noise is in its middle.
        let ridge = 150 - 2 * (some(6, u + 90, v, 5) - 128).abs();
        let bump = (some(7, u, v, 4) - 128) / 3;
        let lift = (ridge + bump).clamp(0, 150) * (near - 1).clamp(0, 5) / 4;
        (land, lift.min(land.max(0) * 3))
    }

    /// Row `z` of the land before any rain.
    fn rise(&mut self, plan: &Plan, z: i32) {
        for x in 0..SIDE {
            let (land, lift) = self.shape(plan, (x, z));
            let cell = (z * SIDE + x) as usize;
            self.lift[cell] = lift as u16;
            self.high[cell] = if land > 0 {
                SEA + 1 + land / 16
            } else {
                (SEA + land * 2).clamp(0, SEA - 1)
            } as u16;
        }
    }

    /// Each cell's way to the sea and its turn, those nearer the mouth
    /// first; what lies too low to drain is raised. How many cells of land.
    fn drain(&mut self) -> usize {
        self.way.fill(NONE);
        self.ahead.n = 0;
        // From the coast on.
        for cell in 0..CELLS {
            if i32::from(self.high[cell]) < SEA {
                continue;
            }
            for way in 0..8 {
                let sea = self
                    .grid
                    .next(cell, way)
                    .is_none_or(|to| i32::from(self.high[to]) < SEA);
                if sea {
                    self.way[cell] = way as u16;
                    self.ahead.push(self.high[cell], cell);
                    break;
                }
            }
        }
        let mut n = 0;
        while let Some((high, cell)) = self.ahead.pop() {
            self.order[n] = cell as u16;
            n += 1;
            for way in 0..8 {
                let Some(from) = self.grid.next(cell, way) else {
                    continue;
                };
                if self.way[from] == NONE && i32::from(self.high[from]) >= SEA {
                    self.way[from] = (way as u16 + 4) % 8;
                    self.high[from] = self.high[from].max(high + 1);
                    self.ahead.push(self.high[from], from);
                }
            }
        }
        n
    }

    /// What rain each cell's way carries, in cells.
    fn gather(&mut self, n: usize) {
        self.water.fill(1);
        for k in (0..n).rev() {
            let cell = usize::from(self.order[k]);
            if let Some(to) = self.grid.next(cell, self.way[cell].into()) {
                self.water[to] = self.water[to].saturating_add(self.water[cell]);
            }
        }
    }

    /// A round of rising and rain.
    fn rain(&mut self) {
        let n = self.drain();
        self.gather(n);
        for k in 0..n {
            let cell = usize::from(self.order[k]);
            let lift = i32::from(self.lift[cell]);
            let way = usize::from(self.way[cell]);
            let below = self.grid.next(cell, way).map_or(0, |to| self.high[to]);
            let below = i32::from(below).max(SEA);
            // The more water and the steeper, the faster it cuts in: solved
            // for the height it has after, which any step is good for.
            let cut = root(u32::from(self.water[cell]) << 8) as i32 * 9
                / if way & 1 == 0 { 2 } else { 3 };
            let high = i32::from(self.high[cell]) + lift;
            let high = (high * 256 + below * cut) / (256 + cut);
            self.high[cell] = high.clamp(SEA + 1, TOP) as u16;
        }
    }

    /// Finds the rivers, and makes each cell what the card keeps.
    fn rivers(&mut self) {
        let n = self.drain();
        self.gather(n);
        for cell in 0..CELLS {
            let high = i32::from(self.high[cell]);
            let river = if high < SEA {
                0
            } else {
                FLOWS.iter().filter(|&&f| self.water[cell] >= f).count()
            };
            self.high[cell] = Cell {
                high: (high >> 3).max(i32::from(high >= SEA) * 18) as u8,
                river: river as u8,
                flows: (self.way[cell] & 7) as u8,
                ..Cell::default()
            }
            .pack();
        }
    }

    /// Road `i` from its town to the nearest road or earlier town there is.
    fn road(&mut self, plan: &Plan, i: usize) {
        let from = self.grid.cell(plan.middle(town(i)));
        let class = if i < 6 { 2 } else { 1 };
        let (cost, back) = (&mut *self.water, &mut *self.way);
        cost.fill(NONE);
        self.ahead.n = 0;
        cost[from] = 0;
        self.ahead.push(0, from);
        let home = |cell: usize| {
            let (x, z) = self.grid.at(cell);
            let half = 1 << (self.grid.shift - 1);
            let at = ((x << self.grid.shift) + half, (z << self.grid.shift) + half);
            (0..i).any(|k| plan.near_to(town(k), at) < -half)
        };
        let mut end = None;
        while let Some((so_far, cell)) = self.ahead.pop() {
            if so_far > cost[cell] {
                continue;
            }
            let here = Cell::of(self.high[cell]);
            if here.road > 0 || home(cell) {
                end = Some(cell);
                break;
            }
            for way in 0..8 {
                let Some(to) = self.grid.next(cell, way) else {
                    continue;
                };
                let there = Cell::of(self.high[to]);
                let climb = u16::from(there.high.abs_diff(here.high));
                let wet = there.high < 16;
                let step = if way & 1 == 0 { 10 } else { 14 };
                let step = step * if wet { 5 } else { 1 }
                    + climb * 5
                    + there.river as u16 * 12
                    + (hash(to as u32 ^ plan.seed) & 7) as u16;
                let all = so_far.saturating_add(step);
                if all < cost[to] {
                    cost[to] = all;
                    back[to] = (way as u16 + 4) % 8;
                    self.ahead.push(all, to);
                }
            }
        }
        // Back to where it began, each cell leading on to the end.
        let Some(mut cell) = end else { return };
        let mut leads = 8;
        loop {
            let mut c = Cell::of(self.high[cell]);
            if c.road == 0 {
                (c.road, c.leads) = (class, leads);
                self.high[cell] = c.pack();
            }
            if cell == from {
                return;
            }
            let way = usize::from(self.way[cell]);
            leads = (way as u8 + 4) % 8;
            let Some(to) = self.grid.next(cell, way) else {
                return;
            };
            cell = to;
        }
    }
}

/// [`crate::plan::noise`] of a whole tile, its corners asked for once.
struct Fine {
    of: [[i32; 5]; 5],
}

impl Fine {
    #[inline(never)]
    fn new(seed: u32, (x0, z0): (i32, i32)) -> Fine {
        let at = |x: i32, z: i32| (hash(seed ^ (x as u32) << 16 ^ z as u32) & 255) as i32;
        let (a, b) = (x0 >> 2, z0 >> 2);
        Fine {
            of: core::array::from_fn(|j| core::array::from_fn(|i| at(a + i as i32, b + j as i32))),
        }
    }

    /// Row `z` of it.
    #[inline(always)]
    fn row(&self, z: usize) -> [i32; 16] {
        /// `noise`'s shares at a quarter, a half and three.
        const EASE: [i32; 4] = [0, 40, 128, 216];
        let (v, top, low) = (EASE[z & 3], &self.of[z >> 2], &self.of[(z >> 2) + 1]);
        let edge: [i32; 5] = core::array::from_fn(|i| top[i] * (256 - v) + low[i] * v);
        core::array::from_fn(|x| {
            let (a, b, u) = (edge[x >> 2], edge[(x >> 2) + 1], EASE[x & 3]);
            (a * (256 - u) + b * u) >> 16
        })
    }
}

/// The cells a tile takes: from two before it to two after.
struct Around {
    from: (i32, i32),
    of: [Cell; (AROUND * AROUND) as usize],
}
const AROUND: i32 = 8;

impl Around {
    #[inline(never)]
    fn new(cells: &[u16], from: (i32, i32)) -> Around {
        Around {
            from,
            of: core::array::from_fn(|i| {
                let (x, z) = (from.0 + i as i32 % AROUND, from.1 + i as i32 / AROUND);
                let (x, z) = (x.clamp(0, SIDE - 1), z.clamp(0, SIDE - 1));
                Cell::of(cells[(z * SIDE + x) as usize])
            }),
        }
    }

    #[inline(always)]
    fn get(&self, x: i32, z: i32) -> Cell {
        self.of[((z - self.from.1) * AROUND + x - self.from.0) as usize]
    }

    /// Nothing but deep water.
    fn is_sea(&self) -> bool {
        self.of
            .iter()
            .all(|c| c.high <= 8 && c.river == 0 && c.road == 0)
    }
}

/// The lots of tile `tx`, `tz`: land, water and roads.
///
/// What changes slowly over the land is worked out for the whole tile and
/// drawn straight from side to side.
pub fn paint(plan: &Plan, cells: &[u16], (tx, tz): (i32, i32), lots: &mut [Lot; 256]) {
    let grid = Grid::new(plan);
    let shift = grid.shift;
    let (x0, z0) = (tx * TILE, tz * TILE);
    let (ca, cb) = (x0 >> shift, z0 >> shift);
    let around = Around::new(cells, (ca - 2, cb - 2));
    if around.is_sea() {
        lots.fill(Lot::WATER);
        return;
    }
    let get = |x: i32, z: i32| around.get(x, z);
    let half = 1 << (shift - 1);
    let fine = Fine::new(plan.seed ^ 8 << 8, (x0, z0));
    // The climate: warm in the south, cold in the north.
    let climate = |x: i32, z: i32| {
        // Bent, or its borders would run straight where the noise's do.
        let (x4, z4) = ((x * 4) >> shift, (z * 4) >> shift);
        let bent = |of: u32| (some(plan, of, x4, z4, 4) - 128) / 3;
        let (x4, z4) = (x4 + bent(11), z4 + bent(12));
        let wide = |of: u32| {
            let (x, z) = (x4, z4);
            (some(plan, of, x, z, 6) * 2 + some(plan, of, x + 64, z, 5)) / 3 - 128
        };
        [
            16 * (214 + plan.warm + wide(9) * 3 / 4) - z * 16 * 170 / plan.side(),
            16 * (124 + plan.rain + wide(10) * 3 / 2),
        ]
    };
    let corners =
        [(0, 0), (TILE, 0), (0, TILE), (TILE, TILE)].map(|(x, z)| climate(x0 + x, z0 + z));
    // At the west end of a row, and how much more each lot to the east.
    let climate = |of: usize, z: i32| {
        let [a, b, c, d] = corners.map(|c| c[of]);
        let (west, east) = (a * (16 - z) + c * z, b * (16 - z) + d * z);
        (16 * west, east - west)
    };
    let mid = [0, 1].map(|of| (climate(of, 8).0 + 8 * climate(of, 8).1) >> 12);
    let near = biomes::near(mid[0], mid[1]);
    // The cities whose farms may reach here.
    let mid = (x0 + TILE / 2, z0 + TILE / 2);
    let towns: [bool; CITIES] = core::array::from_fn(|c| plan.near_to(c, mid) < 8 + 9 + 14);
    let mut b_last = i32::MIN;
    let mut row = [0; 6];
    let a0 = (x0 - half) >> shift;
    for z in 0..TILE {
        // Between the middles of four cells: a row of heights, 16 a step.
        let b = (z0 + z - half) >> shift;
        let v = z0 + z - half - (b << shift);
        if b_last != b || v > 0 {
            b_last = b;
            for (k, to) in row
                .iter_mut()
                .enumerate()
                .take(2 + (TILE >> shift) as usize)
            {
                let a = a0 + k as i32;
                let high = |b: i32| i32::from(get(a, b).high);
                *to = high(b) * ((1 << shift) - v) + high(b + 1) * v;
            }
        }
        let ((mut warm, warmer), (mut wet, wetter)) = (climate(0, z), climate(1, z));
        for (x, fine) in (0..TILE).zip(fine.row(z as usize)) {
            (warm, wet) = (warm + warmer, wet + wetter);
            let i = (z * TILE + x) as usize;
            let a = (x0 + x - half) >> shift;
            let u = x0 + x - half - (a << shift);
            let k = (a - a0) as usize;
            let high = ((row[k] * ((1 << shift) - u) + row[k + 1] * u) * 16) >> (2 * shift);
            // Coasts and slopes are frayed, less so where it is flat.
            let fine = fine - 128;
            let rough = (high - 16 * 16).abs().min(96);
            let high = high + ((fine * rough) >> 8) + ((fine * 85) >> 10) - 16 * 16;
            if high < 0 {
                lots[i] = if high < -70 {
                    Lot::WATER
                } else {
                    Lot::land(Lot::SHALLOW, 0)
                };
                continue;
            }
            // What is hardly a hill is flat.
            let up = ((high - 40) >> 6).clamp(0, Lot::PEAK);
            let at = (x0 + x, z0 + z);
            let farm = up == 0
                && (0..CITIES).any(|c| towns[c] && plan.near_to(c, at) < 8 + ((fine * 73) >> 10));
            if high < 14 && !farm {
                lots[i] = Lot::land(Lot::SAND, 0);
                continue;
            }
            let biome = if farm {
                &FARMS
            } else {
                let fine = (fine * 85) >> 10;
                near.of((warm >> 12) + fine - up, (wet >> 12) + fine)
            };
            let grain = (hash((at.0 << 16 ^ at.1) as u32 ^ plan.seed) & 1) as i32;
            lots[i] = if up > 10 {
                Lot::land(biome.peak, up + grain)
            } else if up > 5 {
                Lot::land(biome.slope, up + grain)
            } else {
                biome.lot(plan.seed, at, up, grain)
            };
        }
    }
    // A cell's middle, off its true one so that nothing runs straight.
    let middle = |x: i32, z: i32| {
        let h = hash(plan.seed ^ (z << 12 ^ x) as u32);
        let off = |h: u32| (h & 255) as i32 * half / 256 - half / 2;
        [
            ((x << shift) + half + off(h) - x0) * 16,
            ((z << shift) + half + off(h >> 8) - z0) * 16,
        ]
    };
    let more = 1 + (TILE >> shift);
    // The rivers first, as roads go over them.
    for roads in [false, true] {
        for i in 0..(more + 2) * (more + 2) {
            let (x, z) = (ca - 1 + i % (more + 2), cb - 1 + i / (more + 2));
            if !Grid::there((x, z)) {
                continue;
            }
            let of = |c: Cell| {
                let (size, on) = if roads {
                    (c.road, c.leads)
                } else {
                    (c.river, c.flows)
                };
                (usize::from(size), usize::from(on))
            };
            let (size, on) = of(get(x, z));
            if size == 0 {
                continue;
            }
            let here = middle(x, z);
            let between = |(dx, dz): (i32, i32)| {
                let there = middle(x + dx, z + dz);
                [(here[0] + there[0]) / 2, (here[1] + there[1]) / 2]
            };
            let end = WAYS.get(on).map_or(here, |&w| between(w));
            let mut any = false;
            for (way, &(dx, dz)) in WAYS.iter().enumerate() {
                let there = Grid::there((x + dx, z + dz));
                let (size, leads) = of(get(x + dx, z + dz));
                if there && size > 0 && leads == (way + 4) % 8 {
                    any = true;
                    curve([between((dx, dz)), here, end], roads, size, lots);
                }
            }
            if !any {
                curve([here, here, end], roads, size, lots);
            }
        }
    }
}

/// Draws a curve from the first point to the last, drawn to the middle one,
/// in 16ths of a lot.
fn curve(p: [[i32; 2]; 3], road: bool, size: usize, lots: &mut [Lot; 256]) {
    let apart = |a: [i32; 2], b: [i32; 2]| (a[0] - b[0]).abs().max((a[1] - b[1]).abs());
    let n = (apart(p[0], p[1]) + apart(p[1], p[2])) / 10 + 1;
    let at = |t: i32| {
        let s = n - t;
        [0, 1].map(|i| (p[0][i] * s * s + 2 * p[1][i] * s * t + p[2][i] * t * t) / (n * n))
    };
    // A river's half width; a lane is a lot wide.
    let r = match (road, size) {
        (true, 1) => 0,
        (true, _) => KERB,
        _ => [6, 14, 24][size - 1],
    };
    // It stays between its points.
    let off = |i: usize| p.iter().all(|p| p[i] + r < 0) || p.iter().all(|p| p[i] - r >= 16 * TILE);
    if off(0) || off(1) {
        return;
    }
    let mut last = at(0);
    for t in 0..=n {
        let [x, z] = at(t);
        let d = [x - last[0], z - last[1]];
        let (k, far) = if road {
            (way(d), long(d).max(1))
        } else {
            (0, 1)
        };
        last = [x, z];
        for lz in (z - r) >> 4..=(z + r) >> 4 {
            for lx in (x - r) >> 4..=(x + r) >> 4 {
                if !(0..TILE).contains(&lx) || !(0..TILE).contains(&lz) {
                    continue;
                }
                let lot = &mut lots[(lz * TILE + lx) as usize];
                let up = lot.up();
                if size == 1 && road && *lot != Lot::WATER {
                    *lot = Lot::land(Lot::SAND, up);
                } else if !road {
                    *lot = Lot::land(Lot::SHALLOW, up);
                } else {
                    // How far to its side the road passes the lot's middle.
                    let c = [lx * 16 + 8 - x, lz * 16 + 8 - z];
                    let off = beside(k, d, far, c);
                    if off.abs() < KERB.min(lot.off()) {
                        *lot = Lot::street(k, off);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_is_the_same_from_the_card() {
        for high in 0..128 {
            for i in 0..25 * 19 {
                let word = (high * 25 * 19 + i) as u16;
                assert_eq!(Cell::of(word).pack(), word);
            }
        }
    }
}
