//! The listener's queue in the play order.
//!
//! "Play next" and "Add to queue" put a track into the play order itself,
//! right after the track at the player's cursor, so the player opens it
//! next as it opens any place ([`crate::Player::requeue`] has it open
//! the new successor without touching the sound). The queued tracks stay
//! one run of places, the queue, which [`UpNext`] follows:
//!
//! - its tracks, by library position, are [`Queued`] (the settings keep
//!   them, so the queue comes back at power-on);
//! - it starts at the place after the cursor; a track of it that the
//!   cursor reaches or passes has played (or was skipped) and leaves it;
//! - when the cursor goes back (a previous track, a repeat starting over)
//!   the queue moves along to stay right after it;
//! - "Play next" puts a track at its head, "Add to queue" at its tail;
//! - a new play order (another folder, a playlist, a shuffle) gets the
//!   queue again after its first place ([`UpNext::splice`]).
//!
//! Each change returns whether the places after the cursor changed: the
//! player must then [`requeue`](crate::Player::requeue) at the cursor,
//! which it takes only while no stream change is under way, so the
//! caller makes changes only then ([`crate::Player::settled`]).

use crate::library::Index;
use crate::settings::Queued;

/// A play order the queue can change.
pub trait Order {
    /// Puts library position `position` at place `at`; false if it cannot.
    fn insert(&mut self, at: usize, position: usize) -> bool;
    /// Takes place `at` out.
    fn remove(&mut self, at: usize) -> Option<usize>;
    /// Moves the last `by` places of `from..to` to `from`.
    fn rotate(&mut self, from: usize, to: usize, by: usize);
}

impl Order for Index<'_> {
    fn insert(&mut self, at: usize, position: usize) -> bool {
        self.insert_order(at, position)
    }

    fn remove(&mut self, at: usize) -> Option<usize> {
        self.remove_order(at)
    }

    fn rotate(&mut self, from: usize, to: usize, by: usize) {
        self.rotate_order(from, to, by)
    }
}

/// Where the queue's tracks stand in the play order: places
/// `start..start + len`, `len` being how many of [`Queued`]'s tracks the
/// order holds (all of them once the order is up).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UpNext {
    start: usize,
    len: usize,
}

impl UpNext {
    pub const fn new() -> Self {
        UpNext { start: 0, len: 0 }
    }

    /// Places of the order that hold queued tracks.
    pub fn places(&self) -> core::ops::Range<usize> {
        self.start..self.start + self.len
    }

    /// The order was made afresh: puts the queued tracks after place
    /// `at`, dropping those that no longer fit or are not in `tracks`.
    pub fn splice(
        &mut self,
        order: &mut impl Order,
        queued: &mut Queued,
        at: usize,
        tracks: usize,
    ) {
        self.start = at + 1;
        self.len = 0;
        let mut i = 0;
        while let Some(&p) = queued.tracks().get(i) {
            let p = usize::from(p);
            if p < tracks && order.insert(self.start + self.len, p) {
                self.len += 1;
                i += 1;
            } else {
                queued.remove(i);
            }
        }
    }

    /// The order is gone (a card came out, a library is rebuilt): the
    /// queued tracks wait in `Queued` for the next [`UpNext::splice`].
    pub fn forget(&mut self) {
        self.len = 0;
    }

    /// Drops the queued tracks the player's cursor reached or passed.
    /// The order stays as it is, so this needs no settled player.
    pub fn passed(&mut self, queued: &mut Queued, cursor: usize) {
        if cursor >= self.start {
            let gone = (cursor + 1 - self.start).min(self.len);
            queued.drop_front(gone);
            self.start += gone;
            self.len -= gone;
            if self.len == 0 {
                self.start = cursor + 1;
            }
        }
    }

    /// Follows the player's cursor: drops the queued tracks it reached or
    /// passed ([`UpNext::passed`]), and moves the queue to right after it
    /// when it went back. True when the places after the cursor changed.
    pub fn follow(&mut self, order: &mut impl Order, queued: &mut Queued, cursor: usize) -> bool {
        if self.len == 0 {
            self.start = cursor + 1;
            return false;
        }
        if cursor + 1 >= self.start {
            self.passed(queued, cursor);
            return false;
        }
        order.rotate(cursor + 1, self.start + self.len, self.len);
        self.start = cursor + 1;
        true
    }

    /// Queues library position `position` after the cursor: at the
    /// queue's head when `next`, else at its tail. Call after
    /// [`UpNext::follow`]. False when the queue or the order is full.
    pub fn put(
        &mut self,
        order: &mut impl Order,
        queued: &mut Queued,
        position: usize,
        next: bool,
    ) -> bool {
        let i = if next { 0 } else { self.len };
        if queued.is_full() || !order.insert(self.start + i, position) {
            return false;
        }
        queued.insert(i, position as u16);
        self.len += 1;
        true
    }

    /// Track `i` after the cursor is to play now: moves it to before the
    /// rest of the queue, and gives its place for the player to jump to.
    /// Call after [`UpNext::follow`].
    pub fn ahead(&mut self, order: &mut impl Order, queued: &mut Queued, i: usize) -> usize {
        let place = self.start + i;
        if i < self.len {
            order.rotate(self.start, place + 1, 1);
            if let Some(&track) = queued.tracks().get(i) {
                queued.remove(i);
                queued.insert(0, track);
            }
            return self.start;
        }
        // The queue goes to after it, with what it is skipped to over.
        order.rotate(self.start, place + 1, i + 1 - self.len);
        self.start += i + 1 - self.len;
        self.start - 1
    }

    /// Takes queued track `i` out of the queue and the order.
    pub fn remove(&mut self, order: &mut impl Order, queued: &mut Queued, i: usize) -> bool {
        if i >= self.len {
            return false;
        }
        order.remove(self.start + i);
        queued.remove(i);
        self.len -= 1;
        true
    }
}
