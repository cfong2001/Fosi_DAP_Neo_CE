//! The marks' sectors: what a full one gives up, and what a bad one says.

use neo_playback::marks::{Heard, Mark, SECTORS, SLOTS, carry, find, sector_of, set};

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
