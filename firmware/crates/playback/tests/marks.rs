//! The marks' sectors: what a full one gives up, and what a bad one says.

use neo_playback::marks::{
    Heard, LIST, Mark, PARTS, REGION, SECTORS, SLOTS, SONGS, carry, change, clear, find, made,
    sector_of, set,
};

const fn of(favourite: bool, plays: u16) -> Mark {
    Mark { favourite, plays }
}

#[test]
fn a_full_sector_gives_up_the_track_played_least_and_no_favourite() {
    let mut b = [0u8; 512];
    for i in 0..SLOTS as u32 {
        let mark = if i < 2 {
            of(true, 0)
        } else {
            of(false, 1 + (i % 3) as u16)
        };
        assert!(set(&mut b, 100 + i, mark));
    }
    // 103, 106 and on were played once; 103 was written first.
    assert!(set(&mut b, 7, of(false, 1)));
    assert_eq!(find(&b, 7), of(false, 1));
    assert_eq!(find(&b, 103), Mark::default());
    for i in (0..SLOTS as u32).filter(|&i| i != 3) {
        assert_ne!(find(&b, 100 + i), Mark::default(), "{i}");
    }
    // Played again, a track keeps its one record.
    assert!(set(&mut b, 7, of(false, 2)));
    assert_eq!(find(&b, 7), of(false, 2));
    assert_ne!(find(&b, 106), Mark::default());
}

#[test]
fn a_sector_of_favourites_takes_no_more() {
    let mut b = [0u8; 512];
    for i in 0..SLOTS as u32 {
        assert!(set(&mut b, i + 1, of(true, 0)));
    }
    assert!(!set(&mut b, 999, of(true, 0)));
    assert!(!set(&mut b, 999, of(false, 5)));
    assert!(set(&mut b, 999, Mark::default()), "nothing to keep");
    assert!(set(&mut b, 5, of(true, 3)), "its own record");
    assert!(set(&mut b, 5, Mark::default()));
    assert!(set(&mut b, 999, of(true, 0)));
}

#[test]
fn a_sector_not_written_or_torn_is_empty() {
    let mut b = [0x5Au8; 512];
    assert_eq!(find(&b, 0x5A5A_5A5A), Mark::default());
    carry(&mut b);
    assert!(b[8..].iter().all(|&b| b == 0));
    assert!(set(&mut b, 1, of(true, 4)));
    let kept = b;
    carry(&mut b);
    assert_eq!(b, kept);
    b[300] ^= 1;
    assert_eq!(find(&b, 1), Mark::default());
    assert!(set(&mut b, 2, of(false, 1)));
    assert_eq!(find(&b, 1), Mark::default());
}

#[test]
fn paths_spread_over_the_sectors() {
    let mut n = [0usize; SECTORS];
    for a in 0..40 {
        for t in 1..=12 {
            let path = format!("/Artist {a}/Album/{t:02} - Song.flac");
            n[sector_of(neo_playback::marks::path_ident(&path))] += 1;
        }
    }
    assert!(n.iter().all(|&n| n < SLOTS / 2), "{n:?}");
}

#[test]
fn a_track_counts_once_at_its_half_and_again_when_it_starts_over() {
    let mut h = Heard::default();
    let song = 200_000;
    assert!(!h.follow(7, 0, song));
    assert!(!h.follow(7, 99_999, song));
    assert!(h.follow(7, 100_000, song));
    assert!(!h.follow(7, 150_000, song));
    // A seek back within it is the same play; from the top is another.
    assert!(!h.follow(7, 60_000, song));
    assert!(!h.follow(7, 120_000, song));
    assert!(!h.follow(7, 0, song));
    assert!(h.follow(7, 100_000, song));
    // Another track, and one of an hour: four minutes will do.
    assert!(!h.follow(8, 10, 3_600_000));
    assert!(!h.follow(8, 239_999, 3_600_000));
    assert!(h.follow(8, 240_000, 3_600_000));
    assert!(!h.follow(8, 240_010, 3_600_000));
    // A length not known yet counts nothing.
    assert!(!Heard::default().follow(1, 5_000, 0));
}

struct Ram(std::cell::RefCell<Vec<u8>>);

impl neo_playback::library::Card for &Ram {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> bool {
        buf.copy_from_slice(&self.0.borrow()[at as usize..][..buf.len()]);
        true
    }
}

/// A made list fills its sectors in turn, a sector a write, refuses what it
/// has no room for, and takes tracks again once one is out.
#[test]
fn a_made_list_fills_up_and_no_further() {
    let card = Ram(vec![0xA5; REGION as usize].into());
    let writes = std::cell::Cell::new(0);
    let mut put = |at: u64, b: &[u8; 512]| {
        card.0.borrow_mut()[at as usize..][..512].copy_from_slice(b);
        true
    };
    let set = |idents: &[u32], put| {
        let mut write = |at: u64, b: &[u8; 512]| {
            writes.set(writes.get() + 1);
            card.0.borrow_mut()[at as usize..][..512].copy_from_slice(b);
            true
        };
        change(&mut &card, &mut write, 0, 2, &mut idents.to_vec(), put)
    };
    let room = (PARTS * SONGS) as u32;
    assert!(room as usize <= LIST);
    let all: Vec<u32> = (1..=room).collect();
    // In lots of an album.
    assert!(all.chunks(12).all(|c| set(c, true)));
    assert_eq!(made(&mut &card, 0, 2, &all), (room as u16, room as usize));
    assert!(!set(&[room + 1], true), "no room");
    assert!(set(&[3], true), "it has this one");
    writes.set(0);
    assert!(set(&[room], false));
    assert_eq!(writes.get(), 1, "one sector a change");
    assert!(set(&[room + 1], true));
    assert_eq!(made(&mut &card, 0, 2, &[room, room + 1]), (room as u16, 1));
    // The room a track leaves at the front is found too.
    assert!(set(&[1, 2], false));
    assert!(set(&[room + 2, room + 3], true));
    assert!(!set(&[room + 4], true));
    let own = [room + 1, room + 2, room + 3, 1, 2];
    assert_eq!(made(&mut &card, 0, 2, &own), (room as u16, 3));
    // Its neighbours have nothing of it.
    assert_eq!(made(&mut &card, 0, 1, &all).0, 0);
    assert_eq!(made(&mut &card, 0, 3, &all).0, 0);
    // A torn sector counts as empty; the others stand.
    let at = (SECTORS + 2 * PARTS) * 512;
    card.0.borrow_mut()[at + 100] ^= 1;
    assert_eq!(made(&mut &card, 0, 2, &[]).0, room as u16 - SONGS as u16);
    // Deleted, it is empty and takes tracks again; its neighbours stand.
    assert!(change(&mut &card, &mut put, 0, 3, &mut [7], true));
    assert!(clear(&mut put, 0, 2));
    assert_eq!(made(&mut &card, 0, 2, &all).0, 0);
    assert_eq!(made(&mut &card, 0, 3, &[7]), (1, 1));
    assert!(set(&[9], true));
    assert_eq!(made(&mut &card, 0, 2, &[9]), (1, 1));
}

/// Power cut between any two writes of a change: every track the list had
/// and keeps is in it once, and it is no longer than it says.
#[test]
fn a_cut_while_a_made_list_closes_its_gaps_loses_and_doubles_nothing() {
    let full = PARTS * SONGS;
    let card = Ram(vec![0; (SECTORS + PARTS) * 512].into());
    let run = |idents: &[u32], put, mut writes: usize| {
        let mut write = |at: u64, b: &[u8; 512]| {
            if writes == 0 {
                return false;
            }
            writes -= 1;
            card.0.borrow_mut()[at as usize..][..512].copy_from_slice(b);
            true
        };
        change(&mut &card, &mut write, 0, 0, &mut idents.to_vec(), put)
    };
    let all: Vec<u32> = (1..=full as u32).collect();
    assert!(run(&all, true, usize::MAX));
    // One gap in the first part, more in the third.
    let out = [5, 2 * SONGS as u32 + 1, 2 * SONGS as u32 + 9];
    assert!(run(&out, false, usize::MAX));
    let was = card.0.borrow().clone();
    let kept: Vec<u32> = all.iter().copied().filter(|i| !out.contains(i)).collect();
    let mut cuts = 0;
    while !run(&[9001, 9002, 9003], true, cuts) {
        let (n, found) = made(&mut &card, 0, 0, &kept);
        assert_eq!(found, kept.len(), "after {cuts} writes");
        assert!(usize::from(n) <= kept.len() + 3, "after {cuts} writes: {n}");
        // It can go on from there.
        assert!(
            run(&[9001, 9002, 9003], true, usize::MAX),
            "after {cuts} writes"
        );
        assert_eq!(made(&mut &card, 0, 0, &kept), (full as u16, kept.len()));
        card.0.borrow_mut().copy_from_slice(&was);
        cuts += 1;
    }
    assert!(cuts > 4, "{cuts}");
}

/// Random changes, half of them cut after a few writes.
#[test]
fn random_changes_cut_short_lose_and_double_nothing() {
    let mut s = 0x1234_5678_9abc_def1u64;
    let mut r = move |n: u64| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s % n
    };
    let card = Ram(vec![0; (SECTORS + PARTS) * 512].into());
    let mut have = std::collections::BTreeSet::new();
    let mut next = 1u32;
    let mut cuts_done = 0;
    for op in 0..4000 {
        let put = r(2) == 0 || have.len() < 250;
        let ids: Vec<u32> = if put {
            let n = 1 + r(if have.len() < 300 { 130 } else { 32 }) as u32;
            let n = n.min((PARTS * SONGS - have.len()) as u32);
            if n == 0 {
                continue;
            }
            let v = (next..next + n).collect();
            next += n;
            v
        } else {
            let v: Vec<u32> = have.iter().copied().collect();
            let a = r(v.len() as u64) as usize;
            let m = if r(4) == 0 { 200 } else { 12 };
            let len = 1 + r(m) as usize;
            v[a..(a + len).min(v.len())].to_vec()
        };
        let mut left = if r(2) == 0 { r(9) as usize } else { usize::MAX };
        let mut write = |at: u64, b: &[u8; 512]| {
            if left == 0 {
                return false;
            }
            left -= 1;
            card.0.borrow_mut()[at as usize..][..512].copy_from_slice(b);
            true
        };
        let ok = change(&mut &card, &mut write, 0, 0, &mut ids.clone(), put);
        cuts_done += usize::from(!ok);
        let count = |i: u32| made(&mut &card, 0, 0, &[i]).1;
        for &i in &have {
            if !ids.contains(&i) {
                assert_eq!(count(i), 1, "op {op} kept {i} put {put} ok {ok}");
            }
        }
        for &i in &ids {
            let c = count(i);
            assert!(c <= 1, "op {op} doubled {i}");
            if ok {
                assert_eq!(c == 1, put, "op {op} {i} put {put}");
            }
            if c == 1 {
                have.insert(i);
            } else {
                have.remove(&i);
            }
        }
        assert_eq!(
            usize::from(made(&mut &card, 0, 0, &[]).0),
            have.len(),
            "op {op}"
        );
    }
    assert!(cuts_done > 100, "{cuts_done}");
}
