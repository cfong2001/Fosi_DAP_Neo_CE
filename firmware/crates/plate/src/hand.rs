//! The decoder's core as a second pair of hands: how core 0 lends it tiles.
//!
//! Core 1 decodes far ahead of what is heard, and then sleeps until the PCM
//! ring has room: about 99 of 100 clocks while a FLAC plays. A program built
//! with `CE_HAND` (core1/runtime/port_target.c) calls [`Ask::entry`] where it
//! would sleep. That draws one tile, if core 0 asked for any, and returns,
//! so the decoder looks at its rings again within about half a millisecond.
//!
//! Core 1 draws from the first tile on and core 0 from the last one back.
//! Each word below has one writer. A tile may be drawn twice when they meet;
//! core 0 sends one of them.
//!
//! Core 1 reads the frame from the decoder's free code RAM and writes only to
//! the program's free data RAM, which both cores are known to reach.

use crate::plate::{BANDS, City, Eye, GRIDS, Grid, HUES, Lot, Plate, Shine, Tile};
use crate::{COLS, Rgb, WIDTH};

/// Tiles of a frame.
pub const TILES: u32 = (WIDTH / COLS) as u32;
/// The most rows of the music's wave that go along.
pub const WAVES: usize = 6;

/// In core 0's control page, after `ce_host_block`, which `Link::load` clears
/// with it before each program starts.
pub const ASK_AT: u32 = 0x0102_0300;
/// In core 1's control page, between `ce_dsp_block` and the EQ's part.
pub const TOLD_AT: u32 = 0x0102_1060;
const _: () = assert!(TOLD_AT as usize + size_of::<Told>() <= 0x0102_1100);
/// Where the drawing code lies for core 1, and its size at most: the end of
/// the code RAM. For core 0 it is at [`CODE_LOAD`] plus this.
pub const HAND_AT: u32 = 0x0001_C000;
pub const HAND_BYTES: u32 = 0x4000;
/// Core 0's address of the RAM that core 1 has at 0.
pub const CODE_LOAD: u32 = 0x0100_0000;

/// What core 0 asks. Addresses are core 1's.
#[repr(C)]
pub struct Ask {
    /// The code to call, 0 for none.
    pub entry: u32,
    /// Changes with each frame, 0 for none.
    pub frame: u32,
    /// Tiles from this one on are core 0's.
    pub limit: u32,
    /// Core 1's tiles that core 0 has taken away.
    pub freed: u32,
    pub plate: u32,
    pub sheet: u32,
    /// Each grid's lots.
    pub lots: [u32; GRIDS],
    /// The first tile's buffer, and how many follow each other.
    pub room: u32,
    pub rooms: u32,
    /// The top of the stack to draw on: the decoder's own may be short.
    pub stack: u32,
}

/// What core 1 tells: the first three when a program starts, by its C.
#[repr(C)]
pub struct Told {
    /// The program's code ends here.
    pub code_to: u32,
    /// Its data RAM that nothing uses.
    pub ram_from: u32,
    pub ram_to: u32,
    /// It may be reading the frame.
    pub busy: u32,
    /// The frame that the next two are of.
    pub frame: u32,
    /// Tiles it began, and those that are done.
    pub taken: u32,
    pub done: u32,
}

/// A frame but its [`Plate`] and its lots, without a pointer.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Sheet {
    scale: u32,
    /// From x and z, the span and the number of lots.
    grids: [[i32; 4]; GRIDS],
    low: [i32; 2],
    high: [i32; 2],
    rise: i32,
    most: i32,
    /// x, y, z, the yaw and the horizon.
    eye: [i32; 5],
    coarse: u32,
    lamps: i32,
    /// Whether one plays, and where.
    now: [i32; 3],
    run: u32,
    line: i32,
    words: i32,
    waves: u32,
    levels: [u8; BANDS],
    hues: [Rgb; HUES],
    wave: [[u8; BANDS]; WAVES],
}

impl Sheet {
    #[must_use]
    pub fn new(city: &City, eye: &Eye, shine: &Shine) -> Sheet {
        let mut levels = [0; BANDS];
        for (to, &v) in levels.iter_mut().zip(shine.levels) {
            *to = v;
        }
        let mut wave = [[0; BANDS]; WAVES];
        for (to, v) in wave.iter_mut().zip(shine.wave) {
            *to = *v;
        }
        let (x, z) = shine.now.unwrap_or_default();
        Sheet {
            scale: city.scale,
            grids: city.grids.map(|g| {
                let (x, z) = g.from;
                [x.into(), z.into(), g.span, g.lots.len() as i32]
            }),
            low: city.low.into(),
            high: city.high.into(),
            rise: city.rise,
            most: city.most,
            eye: [eye.x, eye.y, eye.z, eye.yaw, eye.horizon],
            coarse: shine.coarse.into(),
            lamps: shine.lamps,
            now: [shine.now.is_some().into(), x.into(), z.into()],
            run: shine.run,
            line: shine.line,
            words: shine.words,
            waves: shine.wave.len().min(WAVES) as u32,
            levels,
            hues: *shine.hues,
            wave,
        }
    }

    /// Draws a tile of it as [`Plate::draw`] does.
    pub fn draw(&self, plate: &Plate, lots: [&[Lot]; GRIDS], tile: u32, out: &mut Tile) {
        let grid = |i: usize| {
            let [x, z, span, _] = self.grids[i];
            Grid {
                lots: lots[i],
                from: (x as i16, z as i16),
                span,
            }
        };
        let city = City {
            scale: self.scale,
            grids: core::array::from_fn(grid),
            low: self.low.into(),
            high: self.high.into(),
            rise: self.rise,
            most: self.most,
        };
        let [x, y, z, yaw, horizon] = self.eye;
        let eye = Eye {
            x,
            y,
            z,
            yaw,
            horizon,
        };
        let shine = Shine {
            hues: &self.hues,
            // What only `Plate::start` reads.
            light: &[0; HUES],
            moon: 0,
            air: [0; 3],
            heard: &[],
            beams: &[],
            coarse: self.coarse != 0,
            half: 0,
            lamps: self.lamps,
            now: (self.now[0] != 0).then_some((self.now[1] as i16, self.now[2] as i16)),
            levels: &self.levels,
            wave: &self.wave[..self.waves as usize],
            run: self.run,
            time: 0,
            line: self.line,
            words: self.words,
        };
        plate.draw((&city, &eye, &shine), tile as usize * COLS, out, || ());
    }

    /// How many lots grid `i` has.
    #[must_use]
    pub fn lots(&self, i: usize) -> usize {
        self.grids[i][3] as usize
    }
}
