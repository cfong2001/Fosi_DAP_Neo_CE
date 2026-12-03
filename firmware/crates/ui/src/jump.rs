//! The jump by letter: from the cursor's row to the first row of the next
//! (or previous) initial, in the list's own natural order.
//!
//! A long list is windowed on the device: only the rows on screen are in
//! hand, and each other row's name is a read of the index file. So a jump
//! in a sorted list ([`sorted`]) reads a few rows only, by binary search:
//! initials never decrease down a run of rows sorted by
//! `neo_core::sort::compare` (`Initial`), so the first row of each
//! initial is where a monotone test turns. A folder sorts in two runs,
//! its folders, then its files and playlists. A short list held whole in
//! any order (the Playlists screen) is searched row by row ([`any`]).

use neo_core::sort::Initial;

/// The first row in `lo..hi` that passes `test`, which every row after
/// a passing one passes too; `hi` if none does.
fn first(
    mut lo: usize,
    mut hi: usize,
    read: &mut dyn FnMut(usize) -> Initial,
    test: impl Fn(Initial) -> bool,
) -> usize {
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if test(read(mid)) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

/// Moves `steps` initials from row `cursor` of a list of `len` rows
/// sorted in two runs, `..split` and `split..`; back when `steps` is
/// negative. Forward lands on the first row of the next initial (the
/// next run's first row after a run's last initial); back lands on the
/// first row of the cursor's initial, or of the one before when the
/// cursor is there already. At either end it stays. Returns the row and
/// its initial; `read` gives a row's initial.
pub fn sorted(
    len: usize,
    split: usize,
    cursor: usize,
    steps: i8,
    read: &mut dyn FnMut(usize) -> Initial,
) -> (usize, Initial) {
    let mut row = cursor.min(len.saturating_sub(1));
    let mut here = read(row);
    for _ in 0..steps.unsigned_abs() {
        let (lo, hi) = if row < split {
            (0, split)
        } else {
            (split, len)
        };
        if steps > 0 {
            let next = first(row + 1, hi, read, |i| i > here);
            if next < len {
                row = next;
                here = read(row);
            }
            continue;
        }
        let start = first(lo, row, read, |i| i >= here);
        if start < row {
            row = start;
            continue;
        }
        // At its initial's first row: the initial before, in this run or
        // the run before.
        let (lo, before) = match (row > lo, lo > 0) {
            (true, _) => (lo, row - 1),
            (false, true) => (0, lo - 1),
            (false, false) => break,
        };
        here = read(before);
        row = first(lo, before, read, |i| i >= here);
    }
    (row, here)
}

/// [`sorted`]'s moves for a short list in any order, each a look at every
/// row: forward to the first row of the lowest initial above the
/// cursor's, back to the first row of the highest below it.
pub fn any(
    len: usize,
    cursor: usize,
    steps: i8,
    read: &mut dyn FnMut(usize) -> Initial,
) -> (usize, Initial) {
    let mut row = cursor.min(len.saturating_sub(1));
    let mut here = read(row);
    for _ in 0..steps.unsigned_abs() {
        let mut best: Option<(Initial, usize)> = None;
        for i in 0..len {
            let x = read(i);
            let closer = best.is_none_or(|(b, _)| if steps > 0 { x < b } else { x > b });
            if (if steps > 0 { x > here } else { x < here }) && closer {
                best = Some((x, i));
            }
        }
        if let Some((x, i)) = best {
            (here, row) = (x, i);
        }
    }
    (row, here)
}
