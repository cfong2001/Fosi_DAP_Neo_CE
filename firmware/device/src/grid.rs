//! The album grid's covers: twelve small ones (`neo_core::tile`) in COVER,
//! the nine on screen and a row more, or the one of the album opened. The
//! player's cover gives COVER up while they show and is read again after.
//!
//! A cover comes from its slot in the index file (`neo_cover::thumb`), or
//! the first time from the album's first track: decoded into the part of
//! COVER the small ones leave, made small and written to the slot, all in
//! slices (`View::slice`) between the frames.

use neo_core::tile;
use neo_cover::cache::Identity;
use neo_cover::thumb::{self, Kept, SLOT};
use neo_ui::state::{Covers, Small};

use super::{COVER_SIDE, DECODE, Job, Picture, View, cover_bytes};
use crate::library;

/// Covers held, those of consecutive rows: row `r`'s is in place
/// `r % HELD`.
const HELD: usize = 12;
/// Covers on screen at rest, and in a row of the grid.
const SHOWN: usize = 9;
const ACROSS: usize = 3;
/// Where the pixels start that a decode may use.
pub const SPARE: usize = HELD * SLOT / 2;

const _: () = assert!(
    COVER_SIDE as usize * COVER_SIDE as usize - SPARE >= 3 * tile::SIDE * tile::SIDE,
    "the decode has room for its pixels"
);

/// The side of the picture decoded.
pub const SIDE: usize = tile::SIDE;

/// `neo_core::tile::encode`, in the "cover" overlay.
pub type Encode = fn(&[u16], (usize, usize), usize, &mut [u8; tile::BYTES]) -> bool;
pub const ENCODE: Encode = tile::encode;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Not looked for yet, or on its way.
    Coming,
    None,
    /// Whole, with the number it came under.
    Cover(u32),
}

/// A cover on its way from its track.
struct Making {
    row: usize,
    id: Option<Identity>,
    /// Which of its slots it goes to.
    #[cfg_attr(feature = "read-only", allow(dead_code))]
    way: usize,
}

/// A cover, or that there is none, on its way to its slot in the index
/// file: a sector a step, the first last, since it says the rest is there.
#[cfg(not(feature = "read-only"))]
struct Store {
    row: usize,
    id: Identity,
    way: usize,
    done: usize,
}

pub struct Tiles {
    on: bool,
    /// The list and the changes of the card's lists it is of.
    list: (super::Place, u32),
    /// The row each place holds, and what is known of its cover.
    held: [(usize, State); HELD],
    /// The row of the album opened.
    only: Option<usize>,
    /// The first row on screen, and whether the last move went up.
    first: usize,
    up: bool,
    serial: u32,
    making: Option<Making>,
    #[cfg(not(feature = "read-only"))]
    store: Option<Store>,
}

impl Tiles {
    pub const OFF: Self = Self {
        on: false,
        list: (super::Place::Folder(0), 0),
        held: [(usize::MAX, State::Coming); HELD],
        only: None,
        first: 0,
        up: false,
        serial: 0,
        making: None,
        #[cfg(not(feature = "read-only"))]
        store: None,
    };

    pub fn on(&self) -> bool {
        self.on
    }

    /// A cover is going to the card.
    #[cfg(not(feature = "read-only"))]
    pub fn storing(&self) -> bool {
        self.store.is_some()
    }

    /// Holds nothing from here on.
    pub fn forget(&mut self) {
        self.held = Self::OFF.held;
        self.making = None;
        #[cfg(not(feature = "read-only"))]
        {
            self.store = None;
        }
    }

    /// The rows wanted, those on screen first; the row of the grid the last
    /// move went toward after them.
    fn wanted(&self, len: usize) -> impl Iterator<Item = usize> + use<> {
        let (shown, len) = match self.only {
            Some(row) => (row..row + 1, row + 1),
            None => (self.first..self.first + SHOWN, len),
        };
        let next = if self.only.is_some() {
            0..0
        } else if self.up {
            self.first.saturating_sub(ACROSS)..self.first
        } else {
            shown.end..shown.end + ACROSS
        };
        shown.chain(next).filter(move |&row| row < len)
    }

    fn state(&self, row: usize) -> State {
        match self.held[row % HELD] {
            (r, state) if r == row => state,
            _ => State::Coming,
        }
    }

    fn know(&mut self, row: usize, cover: bool) {
        let state = if cover {
            self.serial = self.serial.wrapping_add(1);
            State::Cover(self.serial)
        } else {
            State::None
        };
        self.held[row % HELD] = (row, state);
    }
}

impl Covers for Tiles {
    fn small(&self, row: usize) -> Small<'_> {
        match self.state(row) {
            _ if !self.on => Small::Coming,
            State::Coming => Small::Coming,
            State::None => Small::None,
            State::Cover(serial) => {
                let at = row % HELD * SLOT + thumb::PIXELS;
                // SAFETY: a place that says it holds a cover is not written,
                // and a decode writes past all of them (`SPARE`).
                let pixels = unsafe {
                    core::slice::from_raw_parts(
                        (*super::COVER.0.get()).as_ptr().cast::<u8>().add(at),
                        tile::BYTES,
                    )
                };
                Small::Tile(pixels, serial)
            }
        }
    }
}

/// Place `row`'s slot of COVER.
///
/// # Safety
/// No other reference to COVER may live while the result does.
unsafe fn slot_of(row: usize) -> &'static mut [u8; SLOT] {
    let at = row % HELD * SLOT;
    // SAFETY: the caller's.
    let bytes = unsafe { cover_bytes() };
    // The slice is SLOT long.
    unsafe { &mut *bytes[at..at + SLOT].as_mut_ptr().cast::<[u8; SLOT]>() }
}

impl View {
    /// Whether the album grid shows, or an album from it. As it comes up it takes COVER from the
    /// player's cover; as it goes it drops what it had under way.
    pub(super) fn follow_grid(&mut self) -> bool {
        let album = super::albums_of(self.m.browser.place)
            .filter(|_| self.ui.screen() == neo_ui::Screen::Browse && !self.ui.locked());
        let on = album.is_some();
        let list = (self.m.browser.place, self.m.changes);
        if on != self.m.tiles.on || on && list != self.m.tiles.list {
            self.m.job = None;
            if on {
                self.m.cover = None;
                #[cfg(not(feature = "read-only"))]
                {
                    self.m.store = None;
                }
            }
            self.m.tiles.forget();
            (self.m.tiles.on, self.m.tiles.list) = (on, list);
            self.urgent = true;
        }
        if on {
            let first = usize::from(self.ui.level().top);
            let tiles = &mut self.m.tiles;
            tiles.only = album.and_then(|(_, row)| Some(row?.into()));
            if tiles.only.is_none() && first != tiles.first {
                (tiles.up, tiles.first) = (first < tiles.first, first);
            }
            // A cover that left the screen as it was made waits for its
            // next turn.
            let len = self.m.browser.len(library::get().index());
            if let Some(m) = &tiles.making
                && !tiles.wanted(len).any(|row| row == m.row)
            {
                tiles.making = None;
                self.m.job = None;
            }
        }
        on
    }

    /// The next of the grid's covers: a row of blocks of the one decoded, a
    /// sector of the one going to the card, or the reads of the ones wanted
    /// until `until`. Whether there was any of that to do.
    #[inline(never)]
    pub(super) fn tiles_step(&mut self, until: u32) -> bool {
        let over = || (crate::board::now_ms().wrapping_sub(until) as i32) >= 0;
        if let Some(Job::Tiling { width, height, row }) = &mut self.m.job {
            let Some(making) = &self.m.tiles.making else {
                self.m.job = None;
                return false;
            };
            // SAFETY: COVER's only borrows, in two parts that do not meet:
            // no frame is being drawn.
            let (slot, pixels) = unsafe {
                let words = (*super::COVER.0.get()).as_ptr().cast::<u16>();
                let n = usize::from(COVER_SIDE) * usize::from(COVER_SIDE) - SPARE;
                (
                    slot_of(making.row),
                    core::slice::from_raw_parts(words.add(SPARE), n),
                )
            };
            let size = (usize::from(*width), usize::from(*height));
            let Some(out) = slot[thumb::PIXELS..].first_chunk_mut() else {
                return false;
            };
            while *row < tile::ROWS {
                if DECODE.call(|t| (t.tile)(pixels, size, *row, out)) != Some(true) {
                    break;
                }
                *row += 1;
                if over() {
                    return true;
                }
            }
            let made = *row == tile::ROWS;
            self.m.job = None;
            self.made(made, true);
            return true;
        }
        #[cfg(not(feature = "read-only"))]
        if self.tile_store() {
            return true;
        }
        let len = self.m.browser.len(library::get().index());
        let mut ran = false;
        while self.m.job.is_none() && !self.m.tiles.busy() {
            let tiles = &self.m.tiles;
            let next = tiles
                .wanted(len)
                .find(|&row| tiles.state(row) == State::Coming);
            let Some(row) = next else {
                break;
            };
            ran = true;
            self.tile_find(row);
            if over() {
                break;
            }
        }
        ran
    }

    /// Looks for row `row`'s cover in the index file, else starts it from
    /// the album's first track.
    #[inline(never)]
    fn tile_find(&mut self, row: usize) {
        self.m.tiles.held[row % HELD] = (row, State::Coming);
        let found = neo_rt::engine(|| {
            let album = self.m.browser.album_row(row)?;
            library::get().album_cover(album.id)
        });
        let Some((track, id)) = found else {
            self.m.tiles.know(row, false);
            return;
        };
        let mut free = None;
        for way in 0..thumb::WAYS {
            // SAFETY: COVER's only borrow, for this pass of the loop: no
            // frame is being drawn, and the place holds no cover on show.
            let slot = unsafe { slot_of(row) };
            if !neo_rt::engine(|| library::get().tile_read(&id, way, slot)) {
                break;
            }
            match thumb::check(slot, &id) {
                Kept::Nothing => {
                    // Another album's stays, if one of the four is free.
                    if free.is_none() && thumb::whose(slot).is_none_or(|other| other == id) {
                        free = Some(way);
                    }
                }
                kept => {
                    self.m.tiles.know(row, kept == Kept::Cover);
                    return;
                }
            }
        }
        self.m.tiles.making = Some(Making {
            row,
            id: Some(id),
            way: free.unwrap_or(0),
        });
        let media = neo_rt::engine(|| library::get_mut().media_of(track));
        let Some(media) = media else {
            self.no_tile(false);
            return;
        };
        match media.cover.map(|at| Picture::of(media.file, at)) {
            Some(host) => self.m.job = Some(Job::Decoding(host)),
            None => self.no_tile(true),
        }
    }

    /// The album being looked at has no cover this firmware shows; when
    /// `sure`, its slot says so from now on.
    pub(super) fn no_tile(&mut self, sure: bool) {
        self.made(false, sure);
    }

    /// The cover under way is in its place (`cover`), or there is none.
    fn made(&mut self, cover: bool, keep: bool) {
        let Some(making) = self.m.tiles.making.take() else {
            return;
        };
        if let Some(id) = making.id.filter(|_| keep) {
            // SAFETY: COVER's only borrow: no frame is being drawn, and the
            // place is not on show yet.
            thumb::keep(unsafe { slot_of(making.row) }, &id, cover);
            #[cfg(not(feature = "read-only"))]
            {
                self.m.tiles.store = Some(Store {
                    row: making.row,
                    id,
                    way: making.way,
                    // Only the first sector says there is none.
                    done: if cover { 0 } else { thumb::SECTORS - 1 },
                });
            }
        }
        self.m.tiles.know(making.row, cover);
    }

    /// Writes a sector of the cover just made to its slot. Whether one was
    /// under way.
    #[cfg(not(feature = "read-only"))]
    fn tile_store(&mut self) -> bool {
        let Some(mut st) = self.m.tiles.store.take() else {
            return false;
        };
        // Another row's cover may have its place by now.
        if self.m.tiles.held[st.row % HELD].0 != st.row {
            return true;
        }
        let i = (st.done + 1) % thumb::SECTORS;
        // SAFETY: read only, as a frame that draws the cover does.
        let slot = unsafe { slot_of(st.row) };
        let Some(block) = slot[512 * i..].first_chunk::<512>() else {
            return true;
        };
        let kept = neo_rt::engine(|| library::get().tile_write(&st.id, st.way, i, block));
        st.done += 1;
        if kept && st.done < thumb::SECTORS {
            self.m.tiles.store = Some(st);
        }
        true
    }
}

impl Tiles {
    fn busy(&self) -> bool {
        #[cfg(not(feature = "read-only"))]
        if self.store.is_some() {
            return true;
        }
        self.making.is_some()
    }
}
