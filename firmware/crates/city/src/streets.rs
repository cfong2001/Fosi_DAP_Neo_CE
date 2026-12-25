//! A city's streets, and which lots along them the songs get.
//!
//! The streets are a flat graph, made as Worldsmith's road networks are
//! (<https://zero.re/worldsmith/roadnet/>): junctions no closer to each other
//! than a clearance, joined into streets that never cross, never meet at a
//! sharp corner, and go straight on where they can. That is done twice: a few
//! avenues first, which bend a little, then the streets between them, which
//! start from points along the avenues.
//!
//! The songs live along the streets, both sides of one before the next, and
//! the streets are taken in the order of a curve through the city
//! ([`curve`]). So what follows in the library is close by in the city.
//!
//! What comes of it goes to the map's file before anything of the library
//! does: into the rows of the order where each song's lot is, and into the
//! tiles which song stands on each lot, as a [`mark`]. All of it is in memory
//! lent, and goes on in small steps.

use crate::plan::{CITIES, PLACE, Plan, TILE, noise, root};
use crate::plate::Lot;
use crate::{Disk, WAYS, curve, hash};

/// Units of a lot.
const U: i32 = 16;
/// Lots along a cell: junctions are looked up by cells.
const CELL: i32 = 8;
const NONE: u16 = u16::MAX;
/// Of a link: the street is an avenue.
const WIDE: u16 = 1 << 15;
/// Words of a junction: its place, its four links and the next in its cell.
const NODE: usize = 7;
const LINK: usize = 2;
const NEXT: usize = 6;
/// Closer than this to a street's middle nobody builds.
pub(crate) const KERB: i32 = 13;
/// From one row of houses to the next.
const ROW: i32 = 17;
/// How far out the last lot is, about, of 127.
const RIM: i32 = 88;

type At = [i32; 2];

const fn less(a: At, b: At) -> At {
    [a[0] - b[0], a[1] - b[1]]
}

const fn dot(a: At, b: At) -> i32 {
    a[0] * b[0] + a[1] * b[1]
}

/// Which side of the line along `a` the point `b` is on.
const fn cross(a: At, b: At) -> i32 {
    a[0] * b[1] - a[1] * b[0]
}

pub(crate) fn long(a: At) -> i32 {
    root(dot(a, a) as u32) as i32
}

/// The way that is most like `d`. Two parts of the code have it, once each.
#[inline(always)]
pub(crate) fn way(d: At) -> usize {
    let mut best = (-1, 0);
    for (k, &w) in WAYS.iter().enumerate() {
        best = best.max((dot(w, d).abs(), k));
    }
    best.1
}

/// How far to the side of `c` a street passes that goes by `d` from nought,
/// `far` long and most like way `k`: along what is square to that.
#[inline(always)]
pub(crate) fn beside(k: usize, d: At, far: i32, c: At) -> i32 {
    let off = cross(d, c) / far;
    if dot(WAYS[k], d) > 0 { -off } else { off }
}

/// Whether two streets that meet nowhere cross.
fn crosses(a: [At; 2], b: [At; 2]) -> bool {
    let (da, db) = (less(a[1], a[0]), less(b[1], b[0]));
    let apart = |d: At, from: At, p: [At; 2]| {
        let (l, r) = (cross(d, less(p[0], from)), cross(d, less(p[1], from)));
        (l > 0 && r > 0) || (l < 0 && r < 0)
    };
    !apart(da, a[0], b) && !apart(db, b[0], a)
}

/// Whether two streets from one junction have less than 60 degrees between
/// them.
fn sharp(a: At, b: At) -> bool {
    let d = i64::from(dot(a, b));
    d > 0 && 4 * d * d > i64::from(dot(a, a)) * i64::from(dot(b, b))
}

/// What there is to know of a city before it is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Lots along its square, whole tiles.
    pub side: i32,
    seed: u32,
    /// The clearance of the avenues' junctions and of the streets', in units.
    avenue: i32,
    street: i32,
    /// Rows of houses along a street.
    rows: i32,
}

impl Shape {
    pub fn new(songs: i32) -> Shape {
        // A large library has larger blocks, or its junctions would not fit
        // in the memory lent.
        let (street, rows) = if songs > 12_000 { (10, 3) } else { (8, 2) };
        // Six lots a song, about, streets and yards included, and all round.
        let radius = root((songs.max(12) / 2) as u32) as i32 + 3;
        let side = (radius * 5 / 2 + 6 + TILE - 1) / TILE * TILE;
        Shape {
            side,
            seed: 0,
            avenue: (radius * 3 / 4).clamp(street + 3, 32) * U,
            street: street * U,
            rows,
        }
    }

    /// Another city of that size.
    pub(crate) const fn of(self, seed: u32) -> Shape {
        Shape { seed, ..self }
    }

    /// How far out a lot is, up to 127: [`RIM`] is about where the city ends.
    /// Noise pulls it in or out.
    fn far(&self, x: i32, z: i32) -> usize {
        let (dx, dz) = (2 * x + 1 - self.side, 2 * z + 1 - self.side);
        let out = root(((dx * dx + dz * dz) << 8) as u32) as i32 * 7 / self.side;
        let some = noise(self.seed, x * 64 / self.side, z * 64 / self.side, 4);
        // The square's edge is always out of it.
        let edge = dx.abs().max(dz.abs()) + 6 >= self.side;
        if edge {
            127
        } else {
            ((out * (640 + 2 * some) / 896) as usize).min(126)
        }
    }

    /// Cells along the square.
    const fn cells(&self) -> i32 {
        self.side / CELL
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Start,
    /// Junctions round those there are.
    Avenues,
    JoinAvenues,
    Split,
    Streets,
    JoinStreets,
    /// Further off, for the ends that lead nowhere.
    Ends,
    Done,
}

/// Where the work on the graph is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Work {
    stage: Stage,
    i: usize,
    /// How many junctions there are, and were as this stage began.
    n: usize,
    was: usize,
}

/// The graph in the memory lent: for each cell its first junction, then the
/// junctions.
struct Graph<'a> {
    shape: Shape,
    heads: &'a mut [u16],
    nodes: &'a mut [u16],
}

impl<'a> Graph<'a> {
    /// The words the cells take.
    fn new(shape: Shape, words: &'a mut [u16]) -> Graph<'a> {
        let cells = (shape.cells() * shape.cells()) as usize;
        let (heads, nodes) = words.split_at_mut(cells);
        Graph {
            shape,
            heads,
            nodes,
        }
    }

    /// The words a graph of `n` junctions takes.
    fn words(shape: &Shape, n: usize) -> usize {
        (shape.cells() * shape.cells()) as usize + NODE * n
    }

    fn at(&self, n: usize) -> At {
        [self.nodes[NODE * n].into(), self.nodes[NODE * n + 1].into()]
    }

    /// Where the streets of a junction lead, and whether each is an avenue.
    fn links(&self, n: usize) -> impl Iterator<Item = (usize, bool)> + '_ {
        self.nodes[NODE * n + LINK..][..4]
            .iter()
            .filter(|&&l| l != NONE)
            .map(|&l| (usize::from(l & !WIDE), l & WIDE != 0))
    }

    fn cell(&self, p: At) -> usize {
        let of = |v: i32| (v / (U * CELL)).clamp(0, self.shape.cells() - 1);
        (of(p[1]) * self.shape.cells() + of(p[0])) as usize
    }

    fn add(&mut self, work: &mut Work, p: At) -> Option<usize> {
        let (n, cell) = (work.n, self.cell(p));
        let to = self.nodes.get_mut(NODE * n..NODE * (n + 1))?;
        to.fill(NONE);
        (to[0], to[1], to[NEXT]) = (p[0] as u16, p[1] as u16, self.heads[cell]);
        self.heads[cell] = n as u16;
        work.n += 1;
        Some(n)
    }

    /// Goes through the junctions no more than `reach` from `p` along x and
    /// z, until `each` says to stop.
    fn near(&self, p: At, reach: i32, mut each: impl FnMut(usize, At) -> bool) -> bool {
        let of = |v: i32| (v / (U * CELL)).clamp(0, self.shape.cells() - 1);
        for cz in of(p[1] - reach)..=of(p[1] + reach) {
            for cx in of(p[0] - reach)..=of(p[0] + reach) {
                let mut n = self.heads[(cz * self.shape.cells() + cx) as usize];
                while n != NONE {
                    if each(n.into(), self.at(n.into())) {
                        return true;
                    }
                    n = self.nodes[NODE * usize::from(n) + NEXT];
                }
            }
        }
        false
    }

    /// Goes on for a few milliseconds; false when it is done.
    fn step(&mut self, work: &mut Work) -> bool {
        let Shape { avenue, street, .. } = self.shape;
        let more = match work.stage {
            Stage::Start => {
                self.heads.fill(NONE);
                let mid = self.shape.side * U / 2;
                self.add(work, [mid, mid]);
                false
            }
            Stage::Avenues => self.spread(work, avenue),
            Stage::JoinAvenues => self.join(work, avenue, WIDE),
            Stage::Split => self.split(work),
            Stage::Streets => self.spread(work, street),
            Stage::JoinStreets | Stage::Ends => self.join(work, street, 0),
            Stage::Done => return false,
        };
        if !more {
            work.stage = match work.stage {
                Stage::Start => Stage::Avenues,
                Stage::Avenues => Stage::JoinAvenues,
                Stage::JoinAvenues => Stage::Split,
                Stage::Split => Stage::Streets,
                Stage::Streets => Stage::JoinStreets,
                Stage::JoinStreets => Stage::Ends,
                _ => Stage::Done,
            };
            (work.i, work.was) = (0, work.n);
        }
        work.stage != Stage::Done
    }

    /// Junctions round junction `i`, at least `clear` from all others.
    fn spread(&mut self, work: &mut Work, clear: i32) -> bool {
        for _ in 0..8 {
            if work.i == work.n {
                return false;
            }
            let from = self.at(work.i);
            let mut h = hash(self.shape.seed ^ (work.i as u32) << 8 ^ clear as u32);
            let first = h & 15;
            for k in 0..16 {
                h = hash(h ^ k);
                // Round in a circle, in no even steps.
                let turn = (first + k * 11 + (h & 3)) as usize & 31;
                let [c, s] = WAYS[turn & 15].map(|v| if turn > 15 { -v } else { v });
                let far = clear + clear * (h >> 8 & 255) as i32 / 1_280;
                let p = [from[0] + c * far / 256, from[1] + s * far / 256];
                let most = self.shape.side * U;
                if p.iter().any(|v| !(0..most).contains(v))
                    || self.shape.far(p[0] / U, p[1] / U) as i32 > RIM + 18
                {
                    continue;
                }
                let close = |_, q: At| {
                    let d = less(p, q);
                    dot(d, d) < clear * clear
                };
                if !self.near(p, clear, close) {
                    self.add(work, p);
                }
            }
            work.i += 1;
        }
        true
    }

    /// Streets from the next junctions, as many as each has room for.
    fn join(&mut self, work: &mut Work, clear: i32, kind: u16) -> bool {
        for _ in 0..4 {
            if work.i == work.n {
                return false;
            }
            // From here and there, not from the middle outward.
            let n = work.i * 7_919 % work.n;
            if work.stage != Stage::Ends {
                while self.street(n, clear * 7 / 4, kind) {}
            } else if self.links(n).count() == 1 {
                self.street(n, clear * 5 / 2, kind);
            }
            work.i += 1;
        }
        true
    }

    /// A street from junction `n` on; false if there is none.
    fn street(&mut self, mut n: usize, reach: i32, kind: u16) -> bool {
        let mut last: Option<At> = None;
        loop {
            let from = self.at(n);
            let mut best: Option<(i32, usize)> = None;
            if self.links(n).count() < 4 {
                self.near(from, reach, |m, to| {
                    let d = less(to, from);
                    if m == n || dot(d, d) > reach * reach {
                        return false;
                    }
                    // Near, and straight on.
                    let far = long(d);
                    let on = last.map_or(0, |l| dot(l, d) / (long(l) * far / 64).max(1));
                    let worth = far * (96 - on);
                    if best.is_none_or(|b| worth < b.0) && self.fits(n, m, reach) {
                        best = Some((worth, m));
                    }
                    false
                });
            }
            let Some((_, m)) = best else {
                return last.is_some();
            };
            last = Some(less(self.at(m), from));
            self.link(n, m, kind);
            self.link(m, n, kind);
            n = m;
        }
    }

    fn link(&mut self, n: usize, m: usize, kind: u16) {
        let links = &mut self.nodes[NODE * n + LINK..][..4];
        if let Some(l) = links.iter_mut().find(|l| **l == NONE) {
            *l = m as u16 | kind;
        }
    }

    /// Whether a street may go from `n` to `m`.
    fn fits(&self, n: usize, m: usize, reach: i32) -> bool {
        let (a, b) = (self.at(n), self.at(m));
        if self.links(m).count() > 3 {
            return false;
        }
        let bad = |n: usize, from: At, to: At| {
            self.links(n)
                .any(|(k, _)| sharp(less(self.at(k), from), less(to, from)))
        };
        if bad(n, a, b) || bad(m, b, a) {
            return false;
        }
        // One that crosses it has an end this near.
        let mid = [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2];
        !self.near(mid, reach, |k, p| {
            k != n
                && k != m
                && self
                    .links(k)
                    .any(|(l, _)| l != n && l != m && crosses([a, b], [p, self.at(l)]))
        })
    }

    /// Puts junctions along the avenues, which bend a little between their
    /// ends.
    fn split(&mut self, work: &mut Work) -> bool {
        let n = work.i;
        if n == work.was {
            return false;
        }
        for k in 0..4 {
            let l = self.nodes[NODE * n + LINK + k];
            let m = usize::from(l & !WIDE);
            if l == NONE || m >= work.was || m < n {
                continue;
            }
            let (a, d) = (self.at(n), less(self.at(m), self.at(n)));
            let far = long(d);
            let parts = far * 4 / (self.shape.street * 5);
            let bend = (hash(self.shape.seed ^ (n * 4 + k) as u32) & 63) as i32 - 32;
            let mut last = n;
            for i in 1..parts {
                // A bow, up to an eighth of its length off.
                let bow = bend * i * (parts - i) / (parts * parts);
                let p = [
                    a[0] + d[0] * i / parts - d[1] * bow / 64,
                    a[1] + d[1] * i / parts + d[0] * bow / 64,
                ];
                let Some(new) = self.add(work, p) else {
                    break;
                };
                // The last one led to the far end until now.
                self.turn(last, m, new);
                self.turn(m, last, new);
                self.link(new, last, WIDE);
                self.link(new, m, WIDE);
                last = new;
            }
        }
        work.i += 1;
        true
    }

    /// The avenue from `n` to `was` goes to `now` instead.
    fn turn(&mut self, n: usize, was: usize, now: usize) {
        for l in &mut self.nodes[NODE * n + LINK..][..4] {
            if *l == was as u16 | WIDE {
                *l = now as u16 | WIDE;
            }
        }
    }

    /// Gives every lot a street runs through, with the street's way and how
    /// far its middle is off the lot's, in units; nearer than `KERB`.
    fn paved(&self, n: usize, m: usize, mut each: impl FnMut(At, usize, i32)) {
        let (a, b) = (self.at(n), self.at(m));
        let d = less(b, a);
        let far = long(d).max(1);
        let k = way(d);
        let span = |i: usize| {
            let (l, h) = (a[i].min(b[i]) - KERB, a[i].max(b[i]) + KERB);
            (l.max(0) / U)..=(h / U).min(self.shape.side - 1)
        };
        for z in span(1) {
            for x in span(0) {
                let c = less([x * U + U / 2, z * U + U / 2], a);
                let along = dot(c, d) / far;
                let off = beside(k, d, far, c);
                if (-U / 2..=far + U / 2).contains(&along) && off.abs() < KERB {
                    each([x, z], k, off);
                }
            }
        }
    }

    /// Gives the lots along the streets of a cell of the curve, one after
    /// another, with the way each faces; some come more than once.
    fn along(&self, cell: i32, mut each: impl FnMut(At, usize)) {
        let cells = self.shape.cells();
        let (cx, cz) = curve::lot(cells, cells, cell);
        let mut n = self.heads[(cz * cells + cx) as usize];
        while n != NONE {
            let a = self.at(n.into());
            for (m, _) in self.links(n.into()) {
                if m < n.into() {
                    continue;
                }
                let d = less(self.at(m), a);
                let far = long(d).max(1);
                let k = way(d);
                // Down one side, and up the other.
                for side in [-1, 1] {
                    let most = far / (U / 2);
                    for i in 0..=most {
                        let s = if side < 0 { i } else { most - i } * (U / 2);
                        for row in 0..self.shape.rows {
                            let off = side * (KERB + U / 2 + row * ROW);
                            let x = a[0] + (d[0] * s - d[1] * off) / far;
                            let z = a[1] + (d[1] * s + d[0] * off) / far;
                            if x >= 0 && z >= 0 {
                                each([x / U, z / U], k);
                            }
                        }
                    }
                }
            }
            n = self.nodes[NODE * usize::from(n) + NEXT];
        }
    }
}

/// What a tile says of a lot before the library is known: nothing, the song
/// at a place of the order, a street, or a yard.
pub mod mark {
    use super::Lot;

    const STREETS: u16 = 0xFD80;
    const YARDS: u16 = 0xFF80;

    /// What a mark says.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Of {
        Nothing,
        Song(u16),
        Lot(Lot),
    }

    /// The most songs there are marks for.
    pub const MOST: i32 = STREETS as i32 - 1;

    pub(super) const fn song(rank: u16) -> u16 {
        rank + 1
    }

    /// A street that goes `way`, its middle `off` the lot's.
    pub(super) fn street(way: usize, off: i32) -> u16 {
        STREETS + (way as u16) * 32 + (off + 16) as u16
    }

    pub(super) const fn yard(of: u32) -> u16 {
        YARDS + (of % 16) as u16
    }

    /// How far a street's middle is off the lot's; far, if it is no street.
    pub(super) const fn off(mark: u16) -> i32 {
        if mark >= STREETS && mark < YARDS {
            ((mark - STREETS) % 32) as i32 - 16
        } else {
            99
        }
    }

    pub fn read(mark: u16) -> Of {
        match mark {
            0 => Of::Nothing,
            YARDS.. => Of::Lot(match mark - YARDS {
                0..=2 => Lot::land(Lot::WOOD, 2),
                3 => Lot::land(Lot::BLOSSOM, 1),
                4 | 5 => Lot::land(Lot::MOSS, 1),
                _ => Lot::land(Lot::GRASS, 0),
            }),
            STREETS.. => {
                let of = i32::from(mark - STREETS);
                Of::Lot(Lot::street(of as usize / 32, of % 32 - 16))
            }
            _ => Of::Song(mark - 1),
        }
    }
}

/// Which lots are taken, a bit each.
struct Taken<'a> {
    bits: &'a mut [u16],
    side: i32,
}

impl Taken<'_> {
    /// Takes a lot; false if it was taken, or is off the city.
    fn take(&mut self, [x, z]: At) -> bool {
        if !(0..self.side).contains(&x) || !(0..self.side).contains(&z) {
            return false;
        }
        let i = (z * self.side + x) as usize;
        let was = self.bits[i / 16];
        self.bits[i / 16] |= 1 << (i % 16);
        was >> (i % 16) & 1 == 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Part {
    #[default]
    Graph,
    /// How many lots there are, by how far out they are.
    Count,
    /// Each song its lot, in the rows of the order.
    Give,
    /// The tiles, some rows of them at a time: the streets, the songs, and
    /// then the yards as they go to the card.
    Pave,
    Songs,
    Tiles,
}

/// The work on the cities' layouts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Layout {
    order: usize,
    part: Part,
    work: Work,
    /// The cell, the junction, the place or the tile that is next.
    i: usize,
    rank: usize,
    /// Yards are built on too: there is no room otherwise.
    fill: bool,
    /// How far out the city goes.
    rim: usize,
    /// The first row of tiles in memory.
    row: i32,
}

/// Words of the table by how far out, and of a sector that waits.
const FAR: usize = 128;
const WAIT: usize = 256;

impl Layout {
    /// Goes on for a few milliseconds. True when all cities are laid out;
    /// none if the card failed.
    pub fn step(&mut self, plan: &Plan, disk: &mut dyn Disk, words: &mut [u16]) -> Option<bool> {
        let shape = plan.shape(self.order);
        if self.part == Part::Graph {
            if !Graph::new(shape, words).step(&mut self.work) {
                self.to(Part::Count);
            }
            return Some(false);
        }
        let (graph, rest) = words.split_at_mut(Graph::words(&shape, self.work.n));
        let graph = Graph::new(shape, graph);
        match self.part {
            Part::Graph => {}
            Part::Count | Part::Give => self.homes(plan, disk, &graph, rest)?,
            Part::Pave | Part::Songs | Part::Tiles => self.tiles(plan, disk, &graph, rest)?,
        }
        Some(self.order == CITIES)
    }

    /// How much is done, of 256 a city.
    pub fn done(&self) -> u32 {
        256 * self.order as u32
            + match self.part {
                Part::Graph => 0,
                Part::Count => 50,
                Part::Give => 100,
                _ => 150,
            }
    }

    fn to(&mut self, part: Part) {
        (self.part, self.i) = (part, 0);
    }

    /// The next cell's lots.
    fn homes(
        &mut self,
        plan: &Plan,
        disk: &mut dyn Disk,
        graph: &Graph,
        words: &mut [u16],
    ) -> Option<()> {
        let shape = graph.shape;
        let (left, rest) = words.split_at_mut(FAR);
        let (wait, bits) = rest.split_at_mut(WAIT);
        let bits = bits.get_mut(..(shape.side * shape.side / 16) as usize)?;
        if self.i == 0 {
            bits.fill(0);
            if self.part == Part::Count {
                left.fill(0);
            }
            wait.fill(0);
            self.rank = 0;
        }
        let mut taken = Taken {
            bits,
            side: shape.side,
        };
        if self.i == 0 {
            for n in 0..self.work.n {
                for (m, _) in graph.links(n) {
                    if m > n {
                        graph.paved(n, m, |at, _, _| {
                            taken.take(at);
                        });
                    }
                }
            }
        }
        let (give, order, first) = (self.part == Part::Give, self.order, self.rank);
        let mut rank = first;
        let mut ok = true;
        let mut lot = |at: At, way: usize| {
            if !taken.take(at) {
                return;
            }
            let left = &mut left[shape.far(at[0], at[1])];
            if !give {
                *left += 1;
            } else if *left > 0 {
                *left -= 1;
                let to = &mut wait[PLACE / 2 * (rank % PLACES)..][..PLACE / 2];
                to.copy_from_slice(&row(at, way));
                rank += 1;
                if rank.is_multiple_of(PLACES) || rank == plan.songs as usize {
                    let sector = plan.places_at(order) + ((rank - 1) / PLACES) as u32;
                    ok &= disk.put(sector, wait);
                    wait.fill(0);
                }
            }
        };
        graph.along(self.i as i32, &mut lot);
        if self.fill {
            let cells = shape.cells();
            let (cx, cz) = curve::lot(cells, cells, self.i as i32);
            for k in 0..CELL * CELL {
                let at = [cx * CELL + k % CELL, cz * CELL + k / CELL];
                lot(at, (hash(k as u32 ^ shape.seed) & 7) as usize);
            }
        }
        self.rank = rank;
        self.i += 1;
        if self.i as i32 == shape.cells() * shape.cells() {
            if give {
                self.row = 0;
                self.to(Part::Pave);
            } else {
                self.trim(plan, left);
            }
        }
        ok.then_some(())
    }

    /// The nearest lots are the city's, as many as it has songs.
    fn trim(&mut self, plan: &Plan, left: &mut [u16]) {
        // The square's rim stays empty.
        left[FAR - 1] = 0;
        let mut some = plan.songs as u32;
        self.rim = 0;
        for (far, n) in left.iter_mut().enumerate() {
            *n = some.min((*n).into()) as u16;
            some -= u32::from(*n);
            if *n > 0 {
                self.rim = far;
            }
        }
        if some > 0 && !self.fill {
            self.fill = true;
            self.i = 0;
        } else {
            self.to(Part::Give);
        }
    }

    /// The marks, as many rows of tiles at a time as there is memory for.
    fn tiles(
        &mut self,
        plan: &Plan,
        disk: &mut dyn Disk,
        graph: &Graph,
        words: &mut [u16],
    ) -> Option<()> {
        let shape = graph.shape;
        let wide = shape.side / TILE;
        let rows = (words.len() as i32 / (256 * wide)).min(wide - self.row);
        let marks = words.get_mut(..(256 * wide * rows) as usize)?;
        if rows == 0 {
            return None;
        }
        let from = self.row * TILE;
        let place = |[x, z]: At| {
            let z = z - from;
            (0..rows * TILE)
                .contains(&z)
                .then_some((z * shape.side + x) as usize)
        };
        match self.part {
            Part::Pave => {
                if self.i == 0 {
                    marks.fill(0);
                }
                for n in (self.i..self.work.n).take(32) {
                    for (m, _) in graph.links(n) {
                        let (a, b) = (graph.at(n), graph.at(m));
                        let mid = |i: usize| (a[i] + b[i]) / (2 * U);
                        // Those out of the city are not there.
                        if m < n || shape.far(mid(0), mid(1)) > self.rim + 5 {
                            continue;
                        }
                        graph.paved(n, m, |at, way, off| {
                            if let Some(i) = place(at)
                                && mark::off(marks[i]).abs() > off.abs()
                            {
                                marks[i] = mark::street(way, off);
                            }
                        });
                    }
                }
                self.i += 32;
                if self.i >= self.work.n {
                    self.to(Part::Songs);
                }
            }
            Part::Songs => {
                let mut b = [0; 512 * 2];
                for _ in 0..8 {
                    let left = plan.songs as usize - self.i;
                    let b = if left > PLACES {
                        &mut b[..]
                    } else {
                        &mut b[..512]
                    };
                    if !disk.read(plan.places_at(self.order) + (self.i / PLACES) as u32, b) {
                        return None;
                    }
                    for (k, row) in b.chunks_exact(PLACE).enumerate().take(left) {
                        if let Some(at) = place(spot(row)) {
                            marks[at] = mark::song((self.i + k) as u16);
                        }
                    }
                    self.i += (2 * PLACES).min(left);
                    if self.i == plan.songs as usize {
                        self.to(Part::Tiles);
                        break;
                    }
                }
            }
            _ => {
                let (cx, cz) = plan.corner(self.order);
                let all = (wide * rows) as usize;
                for i in (self.i..all).take(4) {
                    let (tx, tz) = (i as i32 % wide, i as i32 / wide);
                    let mut tile = [0; 256];
                    for (k, to) in (0..256).zip(&mut tile) {
                        let at = [tx * TILE + k % TILE, from + tz * TILE + k / TILE];
                        *to = marks[place(at)?];
                        if *to == 0 && shape.far(at[0], at[1]) <= self.rim {
                            *to = mark::yard(hash((at[0] << 12 ^ at[1]) as u32 ^ shape.seed));
                        }
                    }
                    let sector = plan.tile(0, cx / TILE + tx, cz / TILE + self.row + tz)?;
                    if !disk.put(sector, &tile) {
                        return None;
                    }
                }
                self.i += 4;
                if self.i >= all {
                    self.row += rows;
                    self.to(Part::Pave);
                    if self.row == wide {
                        *self = Layout {
                            order: self.order + 1,
                            ..Layout::default()
                        };
                    }
                }
            }
        }
        Some(())
    }
}

/// Places a sector holds.
pub const PLACES: usize = 512 / PLACE;
/// The bits of a row's third word that are the layout's: the way the
/// building faces, and more of where it stands.
pub const OURS: u16 = 7 << 13 | 15 << 5;

/// An order's row as the layout leaves it: where in the city's square the
/// building stands and the way it faces, around what comes to be known of
/// the song.
fn row([x, z]: At, way: usize) -> [u16; PLACE / 2] {
    [
        0,
        0,
        // A building looks the same when it is turned a quarter.
        (way as u16 & 7) << 13 | (z as u16 >> 6) << 5,
        x as u16 | (z as u16) << 10,
    ]
}

/// Where in the city's square the building of a row stands.
pub fn spot(b: &[u8]) -> At {
    let (high, low) = (
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
    );
    [
        i32::from(low & 1_023),
        i32::from(low >> 10 | (high >> 5 & 15) << 6),
    ]
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn a_row_keeps_its_place() {
        for at in [[0, 0], [1_023, 0], [0, 1_023], [351, 288], [64, 63]] {
            for way in 0..16 {
                let row = row(at, way);
                assert_eq!(row[2] & !OURS, 0);
                let bytes: [u8; PLACE] = core::array::from_fn(|i| row[i / 2].to_le_bytes()[i % 2]);
                assert_eq!(spot(&bytes), at);
            }
        }
    }

    #[test]
    fn streets_never_cross_and_meet_at_wide_corners() {
        for (songs, seed) in [
            (1, 1),
            (60, 2),
            (600, 3),
            (3_000, 4),
            (12_100, 7),
            (36_000, 6),
        ] {
            let shape = Shape::new(songs).of(seed);
            let mut words = std::vec![0; 30_000];
            let mut g = Graph::new(shape, &mut words);
            let mut work = Work::default();
            while g.step(&mut work) {}
            let all: std::vec::Vec<_> = (0..work.n)
                .flat_map(|n| g.links(n).map(move |(m, wide)| (n, m, wide)))
                .collect();
            assert!(all.len() > work.n, "{songs}");
            for &(n, m, wide) in &all {
                assert!(all.contains(&(m, n, wide)));
                if wide {
                    // Those were drawn straight, and then bent.
                    continue;
                }
                for &(a, b, wide) in &all {
                    if a == n && b != m && !wide {
                        assert!(!sharp(less(g.at(m), g.at(n)), less(g.at(b), g.at(n))));
                    } else if [a, b].iter().all(|k| ![n, m].contains(k)) {
                        assert!(!crosses([g.at(n), g.at(m)], [g.at(a), g.at(b)]));
                    }
                }
            }
        }
    }
}
