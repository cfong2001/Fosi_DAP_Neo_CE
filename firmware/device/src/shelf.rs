//! The shelf's covers (`neo_ui::shelf`) in COVER, in place of the album
//! grid's (`grid.rs`): a spine for each of the albums around the middle,
//! and whole covers for the few that are open or next to it. The player's
//! cover gives COVER up while the shelf or an album from it shows.
//!
//! ```text
//! COVER, 72,200 bytes
//!        0  SPINES spines
//!    8,960  sleeves 0 and 1
//!   30,464  sleeves 2 to 4, or a decode's pixels
//! ```
//!
//! An album comes from its slot in the index file (`neo_cover::sleeve`), or
//! the first time from its first track: decoded into the end of COVER, made
//! into blocks and written to the slot, all in slices (`View::slice`)
//! between the frames. The sleeves a decode writes over are read again.

use neo_core::tile::{self, SLEEVE, SLEEVE_BYTES, SPINE_BYTES};
use neo_cover::cache::{Identity, crc32};
use neo_cover::sleeve::{self, COVER_BYTES, Head};
use neo_ui::state::{Cover, Covers, Initial, Initials, Sleeve, Small, Spot};

use super::{COVER_SIDE, DECODE, Job, Picture, Place, Snap, View, cover_bytes};
use crate::library;

/// Spines held, those of consecutive rows: row `r`'s is in place
/// `r % SPINES`. The panel shows 19 as the shelf runs.
const SPINES: usize = 20;
/// Whole covers held, and how many of them a decode leaves alone: the one
/// it makes and the one open.
const SLEEVES: usize = 5;
const SAFE: usize = 2;
const SLEEVES_AT: usize = SPINES * SPINE_BYTES;
/// Where the pixels start that a decode may use.
pub const SPARE: usize = (SLEEVES_AT + SAFE * COVER_BYTES) / 2;
/// The side of the picture decoded.
pub const SIDE: usize = 4 * SLEEVE;

const PIXELS: usize = COVER_SIDE as usize * COVER_SIDE as usize;
const _: () = assert!(PIXELS - SPARE >= SIDE * SIDE);
const _: () = assert!(SLEEVES_AT + SLEEVES * COVER_BYTES <= 2 * PIXELS);

/// `neo_core::tile::encode_square`, in the "cover" overlay.
pub type Encode = fn(&[u16], (usize, usize), usize, &mut [u8]) -> bool;
pub const ENCODE: Encode = tile::encode_square;

/// No row, and no slot.
const NO: u16 = u16::MAX;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Not looked for yet, or on its way.
    Coming,
    None,
    /// Its spine is here.
    Some,
}

/// What is known of a row's album.
#[derive(Clone, Copy)]
struct Album {
    row: u16,
    /// The slot in the index file that has its cover.
    slot: u16,
    ground: u16,
    state: State,
    crc: u32,
    /// The number the cover came under.
    serial: u32,
    /// Its number in the catalog, and its name's initial.
    id: Option<(u16, Initial)>,
}

const UNKNOWN: Album = Album {
    row: NO,
    slot: NO,
    ground: 0,
    state: State::Coming,
    crc: 0,
    serial: 0,
    id: None,
};

/// A cover on its way from its track to sleeve `to`, and the slot it gets.
struct Making {
    row: u16,
    to: usize,
    id: Identity,
    #[cfg_attr(feature = "read-only", allow(dead_code))]
    slot: u16,
}

/// A cover, or that there is none, on its way to its slot in the index
/// file: a sector a step, the first last, since it says the rest is there.
#[cfg(not(feature = "read-only"))]
struct Store {
    row: u16,
    from: usize,
    slot: u16,
    head: Head,
    done: usize,
}

pub struct Tiles {
    on: bool,
    /// The list it is of.
    list: Place,
    /// The album of the track playing.
    plays: Option<u16>,
    albums: [Album; SPINES],
    /// The row each sleeve holds.
    sleeves: [u16; SLEEVES],
    /// The rows to have, and the one in the middle.
    from: u16,
    to: u16,
    middle: u16,
    serial: u32,
    making: Option<Making>,
    #[cfg(not(feature = "read-only"))]
    store: Option<Store>,
}

/// The list of albums `place` is, or is an album of, and that album's row.
fn shelf_of(place: Place) -> Option<(Place, Option<u16>)> {
    let Place::Tags { by, group, album } = place else {
        return None;
    };
    let albums = by == neo_playback::catalog::By::Album || group.is_some();
    let album_list = Place::Tags {
        by,
        group,
        album: None,
    };
    albums.then_some((album_list, album))
}

impl Tiles {
    pub const OFF: Self = Self {
        on: false,
        list: Place::Folder(0),
        plays: None,
        albums: [UNKNOWN; SPINES],
        sleeves: [NO; SLEEVES],
        from: 0,
        to: 0,
        middle: 0,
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
        self.albums = [UNKNOWN; SPINES];
        self.sleeves = [NO; SLEEVES];
        self.making = None;
        #[cfg(not(feature = "read-only"))]
        {
            self.store = None;
        }
    }

    fn album(&self, row: u16) -> Album {
        let a = self.albums[usize::from(row) % SPINES];
        if a.row == row {
            a
        } else {
            Album { row, ..UNKNOWN }
        }
    }

    fn know(&mut self, album: Album) {
        self.serial = self.serial.wrapping_add(1);
        self.albums[usize::from(album.row) % SPINES] = Album {
            serial: self.serial,
            ..album
        };
    }

    fn wanted(&self, row: u16) -> bool {
        (self.from..self.to).contains(&row)
    }

    fn sleeve_of(&self, row: u16) -> Option<usize> {
        self.sleeves.iter().position(|&r| r == row)
    }

    /// The rows wanted, the middle first and then outward.
    fn outward(&self) -> impl Iterator<Item = u16> + use<> {
        let (from, to, middle) = (self.from, self.to, self.middle);
        (0..2 * SPINES as u16)
            .filter_map(move |i| {
                let far = i.div_ceil(2);
                if i % 2 == 1 {
                    middle.checked_add(far)
                } else {
                    middle.checked_sub(far)
                }
            })
            .filter(move |row| (from..to).contains(row))
    }

    /// The sleeve to read the next cover into: of those a decode or a store
    /// leaves alone, the one furthest from the middle.
    fn free(&self) -> Option<usize> {
        let kept = self.making.as_ref().map(|m| m.to);
        #[cfg(not(feature = "read-only"))]
        let stored = self.store.as_ref().map(|s| s.from);
        #[cfg(feature = "read-only")]
        let stored = None;
        let of = if kept.is_some() { SAFE } else { SLEEVES };
        (0..of)
            .filter(|&k| Some(k) != kept && Some(k) != stored)
            .max_by_key(|&k| match self.sleeves[k] {
                NO => NO,
                row => row.abs_diff(self.middle),
            })
    }
}

impl Covers for Tiles {
    fn small(&self, _: usize) -> Small<'_> {
        Small::Coming
    }

    fn spot(&self, row: usize) -> Option<Spot> {
        let (id, initial) = self.album(u16::try_from(row).ok()?).id?;
        Some(Spot {
            initial,
            plays: self.plays == Some(id),
        })
    }

    fn sleeve(&self, row: usize) -> Option<Sleeve<'_>> {
        let row = u16::try_from(row).ok()?;
        let album = self.album(row);
        if !self.on || album.state != State::Some {
            return None;
        }
        // SAFETY: an album that says it is here is not written while a frame
        // is drawn, and a decode writes past what it leaves (`SPARE`).
        let bytes = |at: usize, n: usize| unsafe {
            core::slice::from_raw_parts((*super::COVER.0.get()).as_ptr().cast::<u8>().add(at), n)
        };
        let k = self.sleeve_of(row);
        Some(Sleeve {
            spine: bytes(usize::from(row) % SPINES * SPINE_BYTES, SPINE_BYTES),
            cover: k.map(|k| bytes(SLEEVES_AT + k * COVER_BYTES, SLEEVE_BYTES)),
            ground: album.ground,
            serial: album.serial,
        })
    }
}

/// Row `row`'s spine in COVER.
///
/// # Safety
/// No other reference to COVER may live while the result does.
unsafe fn spine_at(row: u16) -> &'static mut [u8] {
    // SAFETY: the caller's.
    let bytes = unsafe { cover_bytes() };
    &mut bytes[usize::from(row) % SPINES * SPINE_BYTES..][..SPINE_BYTES]
}

/// Sleeve `k` in COVER.
///
/// # Safety
/// No other reference to COVER may live while the result does.
unsafe fn sleeve_at(k: usize) -> &'static mut [u8] {
    // SAFETY: the caller's.
    let bytes = unsafe { cover_bytes() };
    &mut bytes[SLEEVES_AT + k * COVER_BYTES..][..COVER_BYTES]
}

impl View {
    /// Whether the shelf shows, or an album from it. As it comes up it takes
    /// COVER from the player's cover; as it goes it drops what it had under
    /// way.
    pub(super) fn follow_grid(&mut self) -> bool {
        let shelf = shelf_of(self.m.browser.place)
            .filter(|_| self.ui.screen() == neo_ui::Screen::Browse && !self.ui.locked());
        let on = shelf.is_some();
        let list = shelf.map_or(self.m.tiles.list, |s| s.0);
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
        let Some((_, album)) = shelf else {
            return false;
        };
        let (from, to, middle) = match album {
            Some(row) => (row, row + 1, row),
            None => {
                let len = self.m.browser.len(library::get().index()) as u16;
                let cursor = self.ui.level().cursor;
                // Where the shelf stands, on its way to the cursor.
                let behind = self.ui.shelf_behind(crate::board::now_ms()) / 256;
                let middle = (i32::from(cursor) - behind).clamp(0, i32::from(len.max(1)) - 1);
                let from = (middle - SPINES as i32 / 2).min(i32::from(len) - SPINES as i32);
                let from = from.max(0) as u16;
                (from, len.min(from + SPINES as u16), middle as u16)
            }
        };
        let library = library::get();
        let tiles = &mut self.m.tiles;
        tiles.plays = library
            .position_at(Snap::take().place)
            .and_then(|p| library.index().album_of(p));
        (tiles.from, tiles.to, tiles.middle) = (from, to, middle);
        // A cover that is no longer wanted waits for its next turn.
        // Nor does the album in the middle wait for another's.
        let waits = tiles.album(middle).state == State::Coming;
        let gone = |m: &Making| !tiles.wanted(m.row) || waits && m.row != middle;
        if tiles.making.as_ref().is_some_and(gone) {
            tiles.making = None;
            self.m.job = None;
        }
        true
    }

    /// The next of the shelf's covers, until `until`: the album in the
    /// middle, then what is under way, the spines and the covers next to
    /// it. Whether there was any of that to do.
    #[inline(never)]
    pub(super) fn tiles_step(&mut self, until: u32) -> bool {
        let over = || (crate::board::now_ms().wrapping_sub(until) as i32) >= 0;
        let mut ran = false;
        while !over() && self.shelf_step() {
            ran = true;
        }
        ran
    }

    fn shelf_step(&mut self) -> bool {
        let tiles = &self.m.tiles;
        let middle = tiles.album(tiles.middle);
        if tiles.from == tiles.to {
            return false;
        }
        if middle.state == State::Coming && tiles.making.is_none() && !self.storing_tile() {
            self.album_find(middle.row);
            return true;
        }
        if self.cover_read(middle.row) || self.cover_encode() {
            return true;
        }
        #[cfg(not(feature = "read-only"))]
        if self.tile_store() {
            return true;
        }
        let tiles = &self.m.tiles;
        if tiles.making.is_some() {
            return false;
        }
        if middle.state == State::Some && middle.slot == NO && tiles.sleeve_of(middle.row).is_none()
        {
            // The card has no room for covers: it is made again.
            self.album_find(middle.row);
            return true;
        }
        let next = tiles
            .outward()
            .find(|&row| tiles.album(row).state == State::Coming);
        if let Some(row) = next {
            self.album_find(row);
            return true;
        }
        for row in self.m.tiles.outward().take(SLEEVES) {
            if self.cover_read(row) {
                return true;
            }
        }
        false
    }

    fn storing_tile(&self) -> bool {
        #[cfg(not(feature = "read-only"))]
        return self.m.tiles.store.is_some();
        #[cfg(feature = "read-only")]
        false
    }

    /// Reads `row`'s cover from its slot, if it is not here and a sleeve is
    /// free. Whether it read.
    fn cover_read(&mut self, row: u16) -> bool {
        let tiles = &mut self.m.tiles;
        let album = tiles.album(row);
        if album.state != State::Some || album.slot == NO || tiles.sleeve_of(row).is_some() {
            return false;
        }
        let Some(k) = tiles.free() else {
            return false;
        };
        tiles.sleeves[k] = NO;
        // SAFETY: COVER's only borrow: no frame is being drawn.
        let bytes = unsafe { sleeve_at(k) };
        let read = neo_rt::engine(|| library::get().sleeve_read(album.slot, 1, bytes));
        if read && crc32(0, bytes) == album.crc {
            tiles.sleeves[k] = row;
        } else {
            // Its slot is not whole: made again when it is in the middle.
            tiles.albums[usize::from(row) % SPINES].slot = NO;
        }
        true
    }

    /// Looks for `row`'s album in the index file, else starts it from its
    /// first track.
    #[inline(never)]
    fn album_find(&mut self, row: u16) {
        let album = neo_rt::engine(|| self.m.browser.album_row(row.into()));
        let was = self.m.tiles.album(row);
        let known = Album {
            row,
            id: album.map(|a| (a.id, self.m.browser.initial(row.into()))),
            ..was
        };
        // Its letter and its mark stand while its cover is on its way.
        self.m.tiles.albums[usize::from(row) % SPINES] = known;
        let found = album.and_then(|a| neo_rt::engine(|| library::get().album_cover(a.id)));
        let none = Album {
            state: State::None,
            slot: NO,
            ..known
        };
        let Some((track, id)) = found else {
            self.m.tiles.know(none);
            return;
        };
        let again = was.state == State::Some;
        let mut sector = [0u8; 512];
        let mut free = None;
        for way in 0..sleeve::WAYS {
            let Some(slot) = library::get().sleeve_slot(&id, way) else {
                break;
            };
            if !neo_rt::engine(|| library::get().sleeve_read(slot, 0, &mut sector)) {
                break;
            }
            match sleeve::head(&sector) {
                Some(head) if head.id == id && !again => {
                    let Some((ground, crc)) = head.cover else {
                        self.m.tiles.know(none);
                        return;
                    };
                    // SAFETY: COVER's only borrow: no frame is being drawn.
                    unsafe { spine_at(row) }.copy_from_slice(sleeve::spine(&sector));
                    self.m.tiles.know(Album {
                        slot,
                        ground,
                        state: State::Some,
                        crc,
                        ..known
                    });
                    return;
                }
                Some(head) if head.id != id => {}
                // Another album's stays, if one of the four is free.
                _ => free = free.or(Some(slot)),
            }
        }
        let slot = free
            .or_else(|| library::get().sleeve_slot(&id, 0))
            .unwrap_or(NO);
        let tiles = &mut self.m.tiles;
        // The cover open moves out of the decode's way.
        let open = tiles.sleeve_of(tiles.middle);
        let to = usize::from(open == Some(0));
        if let Some(k) = open.filter(|&k| k >= SAFE) {
            let from = SLEEVES_AT + k * COVER_BYTES;
            // SAFETY: COVER's only borrow: no frame is being drawn.
            let bytes = unsafe { cover_bytes() };
            bytes.copy_within(
                from..from + COVER_BYTES,
                SLEEVES_AT + (1 - to) * COVER_BYTES,
            );
            tiles.sleeves[1 - to] = tiles.middle;
        }
        tiles.sleeves[to] = NO;
        tiles.sleeves[SAFE..].fill(NO);
        tiles.making = Some(Making { row, to, id, slot });
        let Some(media) = neo_rt::engine(|| library::get_mut().media_of(track)) else {
            self.no_tile(false);
            return;
        };
        match media.cover.map(|at| Picture::of(media.file, at)) {
            Some(host) => self.m.job = Some(Job::Decoding(host)),
            None => self.no_tile(true),
        }
    }

    /// The next row of blocks of the cover decoded. Whether there was one.
    fn cover_encode(&mut self) -> bool {
        let Some(Job::Tiling { width, height, row }) = &mut self.m.job else {
            return false;
        };
        let Some(making) = &self.m.tiles.making else {
            self.m.job = None;
            return true;
        };
        // SAFETY: COVER's only borrows, in two parts that do not meet: no
        // frame is being drawn.
        let (out, pixels) = unsafe {
            let words = (*super::COVER.0.get()).as_ptr().cast::<u16>();
            (
                sleeve_at(making.to),
                core::slice::from_raw_parts(words.add(SPARE), PIXELS - SPARE),
            )
        };
        let size = (usize::from(*width), usize::from(*height));
        let made = DECODE.call(|t| (t.tile)(pixels, size, *row, &mut out[..SLEEVE_BYTES]));
        *row += 1;
        if made == Some(true) && *row < SLEEVE {
            return true;
        }
        let ground = Cover::new(*width, *height, &pixels[..size.0 * size.1], 0).ground();
        self.m.job = None;
        self.made((made == Some(true)).then_some(ground), true);
        true
    }

    /// The album being looked at has no cover this firmware shows; when
    /// `sure`, its slot says so from now on.
    pub(super) fn no_tile(&mut self, sure: bool) {
        self.made(None, sure);
    }

    /// The cover under way is in its sleeve, with its ground, or there is
    /// none.
    fn made(&mut self, ground: Option<u16>, keep: bool) {
        let tiles = &mut self.m.tiles;
        let Some(m) = tiles.making.take() else {
            return;
        };
        let mut crc = 0;
        if ground.is_some() {
            // SAFETY: COVER's only borrow: no frame is being drawn, and the
            // sleeve is not on show yet.
            let bytes = unsafe { sleeve_at(m.to) };
            bytes[SLEEVE_BYTES..].fill(0);
            crc = crc32(0, bytes);
            // SAFETY: the two do not meet.
            let thin = unsafe { spine_at(m.row) };
            if let (Some(whole), Some(thin)) = (bytes.first_chunk(), thin.first_chunk_mut()) {
                tile::spine(whole, thin);
            }
            tiles.sleeves[m.to] = m.row;
        }
        #[cfg(not(feature = "read-only"))]
        if keep && m.slot != NO {
            tiles.store = Some(Store {
                row: m.row,
                from: m.to,
                slot: m.slot,
                head: Head {
                    id: m.id,
                    cover: ground.map(|g| (g, crc)),
                },
                // Only the first sector says there is none.
                done: if ground.is_some() {
                    0
                } else {
                    sleeve::SECTORS - 1
                },
            });
        }
        #[cfg(feature = "read-only")]
        let _ = (keep, m.id);
        let known = tiles.album(m.row);
        tiles.know(Album {
            slot: NO,
            ground: ground.unwrap_or(0),
            state: if ground.is_some() {
                State::Some
            } else {
                State::None
            },
            crc,
            ..known
        });
    }

    /// Writes a sector of the cover just made to its slot. Whether one was
    /// under way.
    #[cfg(not(feature = "read-only"))]
    fn tile_store(&mut self) -> bool {
        let Some(mut st) = self.m.tiles.store.take() else {
            return false;
        };
        let i = (st.done + 1) % sleeve::SECTORS;
        let mut first = [0u8; 512];
        // SAFETY: read only, as a frame that draws the cover does.
        let bytes = unsafe { sleeve_at(st.from) };
        let block = if i == 0 {
            // Its own spine, from the cover: the row may be gone by now.
            let mut thin = [0u8; SPINE_BYTES];
            if let Some(whole) = bytes.first_chunk() {
                tile::spine(whole, &mut thin);
            }
            sleeve::write(&st.head, &thin, &mut first);
            Some(&first)
        } else {
            bytes[512 * (i - 1)..].first_chunk()
        };
        let kept =
            block.is_some_and(|b| neo_rt::engine(|| library::get().sleeve_write(st.slot, i, b)));
        st.done += 1;
        if kept && st.done < sleeve::SECTORS {
            self.m.tiles.store = Some(st);
        } else if kept {
            let album = &mut self.m.tiles.albums[usize::from(st.row) % SPINES];
            if album.row == st.row {
                album.slot = st.slot;
            }
        }
        true
    }
}
