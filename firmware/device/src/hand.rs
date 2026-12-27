//! The city's tiles drawn by the decoder's core while it would sleep
//! (`neo_plate::hand`): core 0's side. Without room beside the decoder, or
//! without a program running, core 0 draws them all.
//!
//! The engine may stop core 1 and load another program between any two
//! instructions of the thread. So whatever is written to or taken from the
//! decoder's RAM is so inside the engine lock, after a look whether the
//! program is still there; [`Hand::is`] says how it can tell.

use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering, fence};

use neo_city::plate::hand::{
    ASK_AT, Ask, CODE_LOAD, HAND_AT, HAND_BYTES, Sheet, TILES, TOLD_AT, Told,
};
use neo_city::plate::{GRIDS, Lot, Plate, Tile};
use neo_hal_regs::{Bus, cru, mbox};

use crate::board::{Board, now_ms};

const ASK: *mut Ask = ASK_AT as *mut Ask;
const TOLD: *const Told = TOLD_AT as *const Told;
/// Core 1's reset line in `cru::SOFTRST[3]`, as `neo_hal::core1` holds it.
const HELD: u32 = 1 << 2;
/// What is copied inside one engine lock.
const PIECE: usize = 8 * 1024;
/// A tile takes core 1 about half a millisecond, or a few when it runs
/// slowly.
const PATIENCE_MS: u32 = 16;
/// Without a tile for so long, its decoder is at work.
const SLOW_MS: u32 = 2;
/// Its stack while it draws, and the fewest buffers that are worth it.
const STACK: u32 = 2 * 1024;
const ROOMS: u32 = 2;

/// Frames that core 1 began a tile of and never finished, since it last drew
/// one. The code may be what stops it: after so many it is left alone.
static TRIES: AtomicU8 = AtomicU8::new(0);
const MOST_TRIES: u8 = 3;
/// Whether one waited for the code a frame ago.
static WAITED: AtomicBool = AtomicBool::new(false);

macro_rules! get {
    ($block:expr, $field:ident) => {
        // SAFETY: a word of a control page, in RAM that has power since boot.
        unsafe { read_volatile(addr_of!((*$block).$field)) }
    };
}
macro_rules! put {
    ($field:ident, $value:expr) => {
        // SAFETY: as above, and core 0 alone writes it.
        unsafe { write_volatile(addr_of_mut!((*ASK).$field), $value) }
    };
}

/// Copies words, 32 bytes a turn.
///
/// # Safety
///
/// Both are word-aligned, apart, and good for `bytes`, a multiple of 4.
/// Inlined, as every small thing here: what two overlays share would go to
/// module 0, which has no room.
#[inline(always)]
unsafe fn copy(from: *const u32, to: *mut u32, bytes: usize) {
    // SAFETY: the caller's.
    unsafe {
        core::arch::asm!(
            "b 2f",
            "1:",
            "ldmia {from}!, {{r3, r4, r5, r8, r9, r10, r11, r12}}",
            "stmia {to}!, {{r3, r4, r5, r8, r9, r10, r11, r12}}",
            "2:",
            "subs {n}, #32",
            "bhs 1b",
            "adds {n}, #32",
            "beq 4f",
            "3:",
            "ldr r3, [{from}], #4",
            "str r3, [{to}], #4",
            "subs {n}, #4",
            "bne 3b",
            "4:",
            from = inout(reg) from => _,
            to = inout(reg) to => _,
            n = inout(reg) bytes => _,
            out("r3") _, out("r4") _, out("r5") _, out("r8") _,
            out("r9") _, out("r10") _, out("r11") _, out("r12") _,
            options(nostack),
        );
    }
}

/// Core 0's address of what core 1 has at `at`.
const fn mine(at: u32) -> u32 {
    if at < CODE_LOAD { at + CODE_LOAD } else { at }
}

/// Whether a program runs that asks for work. Core 1 is held in reset from
/// before another image is written over it until both control pages are
/// clear.
#[inline(always)]
fn runs(bus: &mut Board) -> bool {
    bus.read(cru::SOFTRST[3]) & HELD == 0 && get!(TOLD, ram_to) != 0
}

/// Core 1 with a frame's tiles under way.
pub struct Hand {
    frame: u32,
    /// When it was last seen to go on.
    since: u32,
}

impl Hand {
    /// Whether a program waits for the drawing code ([`place`]). Not in the
    /// first frame that sees it, which its start has made long.
    pub fn wanted(bus: &mut Board) -> bool {
        let waits = runs(bus)
            && get!(ASK, entry) == 0
            && get!(ASK, stack) == 0
            && TRIES.load(Ordering::Relaxed) < MOST_TRIES;
        let before = WAITED.load(Ordering::Relaxed);
        WAITED.store(waits, Ordering::Relaxed);
        waits && before
    }

    /// Gives core 1 a frame. `None` when it cannot help.
    pub fn lend(
        bus: &mut Board,
        plate: &Plate,
        sheet: &Sheet,
        lots: [&[Lot]; GRIDS],
    ) -> Option<Hand> {
        if !runs(bus) || get!(ASK, entry) == 0 || TRIES.load(Ordering::Relaxed) >= MOST_TRIES {
            return None;
        }
        put!(limit, 0);
        fence(Ordering::SeqCst);
        // At most a tile that both drew.
        let start = now_ms();
        while get!(TOLD, busy) != 0 {
            if !runs(bus) {
                return None;
            }
            if now_ms().wrapping_sub(start) > PATIENCE_MS {
                TRIES.fetch_add(1, Ordering::Relaxed);
                return None;
            }
        }
        let mut hand = Hand {
            frame: get!(ASK, frame).wrapping_add(1).max(1),
            since: start,
        };
        let mut whole = true;
        let mut give = |from: *const u32, to: u32, bytes: usize| {
            let mut at = 0;
            while whole && at < bytes {
                let n = (bytes - at).min(PIECE);
                whole = neo_rt::engine(|| {
                    let there = runs(bus) && get!(ASK, entry) != 0;
                    if there {
                        // SAFETY: `place` found the room, core 1 reads none
                        // of it now, and its program is the one it was.
                        unsafe {
                            let to = (mine(to) as usize + at) as *mut u32;
                            copy(from.byte_add(at), to, n);
                            // `limit` is in the other RAM: what is read back
                            // here has got there before it.
                            to.byte_add(n - 4).read_volatile();
                        }
                    }
                    there
                });
                at += n;
            }
        };
        give(
            (&raw const *plate).cast(),
            get!(ASK, plate),
            size_of::<Plate>(),
        );
        give(
            (&raw const *sheet).cast(),
            get!(ASK, sheet),
            size_of::<Sheet>(),
        );
        // SAFETY: a word of a control page.
        let places = unsafe { read_volatile(addr_of!((*ASK).lots)) };
        for (lots, to) in lots.iter().zip(places) {
            give(lots.as_ptr().cast(), to, size_of_val(*lots));
        }
        if !whole {
            return None;
        }
        put!(freed, 0);
        put!(frame, hand.frame);
        fence(Ordering::SeqCst);
        put!(limit, TILES);
        hand.kick(bus);
        hand.since = now_ms();
        Some(hand)
    }

    /// Wakes core 1 if it sleeps, as `Link::kick` does.
    fn kick(&self, bus: &mut Board) {
        // What it is to see has left this core first.
        fence(Ordering::SeqCst);
        bus.write(mbox::A2B_CMD0, 1);
        bus.write(mbox::A2B_DAT0, 0);
    }

    /// Whether the program that has the frame is still there.
    fn is(&self, bus: &mut Board) -> bool {
        runs(bus) && get!(ASK, frame) == self.frame
    }

    /// Core 1 is at this frame, and has begun and finished so many tiles.
    fn told(&self) -> (u32, u32) {
        if get!(TOLD, frame) == self.frame {
            (get!(TOLD, taken), get!(TOLD, done))
        } else {
            (0, 0)
        }
    }

    /// Whether core 0 may draw `tile`: core 1 then keeps off it.
    pub fn leaves(&self, tile: u32) -> bool {
        put!(limit, tile);
        fence(Ordering::SeqCst);
        self.told().0 <= tile
    }

    /// Copies core 1's `tile` to `out` if it is done.
    pub fn take(&mut self, bus: &mut Board, tile: u32, out: &mut Tile) -> bool {
        if self.told().1 <= tile {
            return false;
        }
        fence(Ordering::Acquire);
        let rooms = get!(ASK, rooms).max(1);
        let from = get!(ASK, room) + tile % rooms * size_of::<Tile>() as u32;
        let took = neo_rt::engine(|| {
            let there = self.is(bus);
            if there {
                // SAFETY: a buffer that `place` found, word-aligned as
                // `out` is, and core 1 is done with it until it is freed.
                unsafe {
                    copy(
                        from as *const u32,
                        out.as_mut_ptr().cast(),
                        size_of::<Tile>(),
                    );
                }
            }
            there
        });
        if took {
            TRIES.store(0, Ordering::Relaxed);
            put!(freed, tile + 1);
            self.kick(bus);
            self.since = now_ms();
        }
        took
    }

    /// Whether it has given no tile for longer than one takes it.
    #[inline(always)]
    pub fn slow(&self) -> bool {
        now_ms().wrapping_sub(self.since) > SLOW_MS
    }

    /// Whether to give it up: its program has gone, or it does not go on.
    pub fn lost(&self, bus: &mut Board) -> bool {
        if !self.is(bus) {
            return true;
        }
        let late = now_ms().wrapping_sub(self.since) > PATIENCE_MS;
        let (taken, done) = self.told();
        if late && taken > done {
            TRIES.fetch_add(1, Ordering::Relaxed);
        }
        late
    }
}

/// How many tiles core 1 has done of the last frame it was given.
#[cfg(feature = "meter")]
pub fn drew() -> u32 {
    get!(TOLD, done)
}

/// The drawing code (core1/hand), in the overlay that puts it in place.
static CODE: &Words<[u8]> = &Words(*include_bytes!(env!("NEO_HAND")));

/// By words, as [`copy`] reads.
#[repr(C, align(4))]
struct Words<T: ?Sized>(T);

pub struct HandTable {
    pub place: fn(),
}

crate::overlay! {
    /// Puts the drawing code beside a program.
    pub static HAND: HandTable = "hand", HandTable { place };
}

/// Finds room beside the program for what core 1 needs, and puts the code
/// there. Asked once for each program: `Ask::stack` says so.
fn place() {
    // SAFETY: the board is there since boot, and this drops the handle.
    let mut bus = unsafe { Board::shared() };
    neo_rt::engine(|| {
        if !runs(&mut bus) || get!(ASK, stack) != 0 {
            return;
        }
        // The AAC program's own code reaches past the drawing's place.
        if get!(TOLD, code_to) > HAND_AT {
            put!(stack, 1);
            return;
        }
        // From the program's end to the drawing code, and the RAM it leaves.
        let mut free = [
            (get!(TOLD, code_to).next_multiple_of(4), HAND_AT),
            (get!(TOLD, ram_from).next_multiple_of(4), get!(TOLD, ram_to)),
        ];
        let mut fit = |bytes: usize, which: core::ops::Range<usize>| {
            let bytes = bytes.next_multiple_of(4) as u32;
            for (from, to) in &mut free[which] {
                if to.saturating_sub(*from) >= bytes {
                    *from += bytes;
                    return *from - bytes;
                }
            }
            0
        };
        let stack = fit(STACK as usize, 1..2) + STACK;
        put!(stack, stack);
        // The largest first: beside MP3 they fit in no other order.
        let lots = neo_city::maps::AREA.map(|n| fit(2 * n, 0..2));
        let plate = fit(size_of::<Plate>(), 0..2);
        let sheet = fit(size_of::<Sheet>(), 0..2);
        let room = free[1].0;
        let rooms = free[1].1.saturating_sub(room) / size_of::<Tile>() as u32;
        let all = [stack - STACK, plate, sheet, lots[0], lots[1], lots[2]];
        if all.contains(&0) || rooms < ROOMS || CODE.0.len() > HAND_BYTES as usize {
            return;
        }
        put!(plate, plate);
        put!(sheet, sheet);
        put!(lots, lots);
        put!(room, room);
        put!(rooms, rooms);
        put!(limit, 0);
        let to = mine(HAND_AT) as *mut u32;
        let words = CODE.0.len() / 4;
        // SAFETY: over the program's end, which core 1 does not run; CODE is
        // of whole words.
        let there = unsafe {
            copy(CODE.0.as_ptr().cast(), to, words * 4);
            fence(Ordering::SeqCst);
            let code = CODE.0.as_ptr().cast::<u32>();
            // That core 0 can write there while core 1 runs is not known of
            // every player.
            (0..words).all(|i| to.add(i).read_volatile() == code.add(i).read())
        };
        if !there {
            return;
        }
        fence(Ordering::SeqCst);
        put!(entry, HAND_AT | 1);
    });
}
