//! The cover cache's slots: the region's size, the heads, which slot a
//! store takes, and what a damaged head says.

use neo_cover::cache::{
    BOX, Choice, Entry, Identity, MANY, MAX_PIXELS, SECTOR, SLOT, SLOT_SECTORS, WAYS, crc32, place,
    region,
};

fn id(n: u32) -> Identity {
    Identity([n, n * 7 + 1, 0x4000_0000 | n, n.wrapping_mul(0x9E37_79B9)])
}

fn entry(n: u32) -> Entry {
    Entry {
        id: id(n),
        crc: n * 3,
        seq: n,
        w: BOX.0,
        h: BOX.1,
        fitted: true,
        frame: (!n.is_multiple_of(2)).then_some([1, 2, n as u8]),
    }
}

fn head(e: &Entry) -> [u8; SECTOR] {
    let mut s = [0xA5; SECTOR];
    e.write(&mut s);
    s
}

#[test]
fn the_region_follows_the_albums_within_its_bounds() {
    assert_eq!(SLOT_SECTORS, 122);
    assert_eq!(SLOT, MAX_PIXELS * 2 + SECTOR);
    for (albums, want) in [
        (0, 12),
        (6, 16),
        (7, 16),
        (100, 256),
        (512, 1024),
        (700, 1024),
        (65_535, 1024),
    ] {
        let slots = region(albums, 64 << 10) / SLOT as u64;
        assert_eq!(slots, want, "{albums} albums");
    }
    assert!(region(1 << 30, u32::MAX) <= 64 << 20);
}

#[test]
fn a_twentieth_of_the_free_space_at_most() {
    let least = (MANY.0 * SLOT) as u64;
    for free in (0..40_000).step_by(7).chain([u32::MAX]) {
        let bytes = region(700, free);
        // A card nearly full, or whose free count is not known, keeps the
        // least.
        assert!(
            bytes == least || bytes <= (u64::from(free) << 20) / 20,
            "{free}: {bytes}"
        );
    }
    assert_eq!(region(700, 0), least);
    assert_eq!(region(700, 4096), 1024 * SLOT as u64);
}

#[test]
fn crc32_matches_the_check_value_and_chains() {
    assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(0, b""), 0);
    let data: Vec<u8> = (0..4096).map(|i| (i * 7 % 251) as u8).collect();
    let whole = crc32(0, &data);
    let parts = data.chunks(513).fold(0, crc32);
    assert_eq!(whole, parts);
}

#[test]
fn a_head_round_trips() {
    for n in 1..=4 {
        let e = entry(n);
        assert_eq!(Entry::read(&head(&e)), Some(e));
    }
}

#[test]
fn a_damaged_head_is_an_empty_slot() {
    let good = head(&entry(1));
    // Every single-bit flip of the bytes read is caught.
    for byte in 0..44 {
        for bit in 0..8 {
            let mut bad = good;
            bad[byte] ^= 1 << bit;
            assert_eq!(Entry::read(&bad), None, "byte {byte} bit {bit}");
        }
    }
    assert_eq!(Entry::read(&[0; SECTOR]), None);
    assert_eq!(Entry::read(&[0xFF; SECTOR]), None);
}

#[test]
fn a_head_of_other_pixels_or_one_that_cannot_be_right_is_none() {
    for (w, h) in [(BOX.0 + 1, BOX.1), (0, 10), (10, 0), (u16::MAX, u16::MAX)] {
        assert_eq!(Entry::read(&head(&Entry { w, h, ..entry(1) })), None);
    }
    // Another magic (a firmware that drew covers another way) or box, with
    // the CRC made good.
    for at in [3usize, 36] {
        let mut s = head(&entry(1));
        s[at] ^= 1;
        let crc = crc32(0, &s[..40]);
        s[40..44].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(Entry::read(&s), None, "byte {at}");
    }
}

/// Where a store of `n` goes in `card`, which it then changes.
fn store(card: &mut [Option<Entry>], n: u32) -> usize {
    let mut choice = Choice::new(id(n), card.len());
    for way in 0..WAYS {
        let slot = place(&id(n), card.len(), way);
        choice.see(slot, card[slot]);
    }
    let seq = choice.seq;
    card[choice.slot] = Some(Entry { seq, ..entry(n) });
    choice.slot
}

fn find(card: &[Option<Entry>], n: u32) -> Option<Entry> {
    (0..WAYS)
        .filter_map(|way| card[place(&id(n), card.len(), way)])
        .find(|e| e.id == id(n))
}

/// Identities whose first slot of `slots` is `first`.
fn of_set(first: usize, slots: usize) -> impl Iterator<Item = u32> {
    (1..).filter(move |&n| place(&id(n), slots, 0) == first)
}

#[test]
fn a_set_keeps_its_ways_and_drops_the_oldest() {
    let mut card = [None; 64];
    let same: Vec<u32> = of_set(5, 64).take(WAYS + 2).collect();
    for &n in &same {
        store(&mut card, n);
    }
    let kept = same.iter().map(|&n| find(&card, n).is_some());
    assert_eq!(
        kept.collect::<Vec<_>>(),
        [false, false, true, true, true, true]
    );
    // A store of a cover that is kept takes its own slot, as the newest.
    let at = store(&mut card, same[2]);
    assert_eq!(card.iter().flatten().count(), WAYS);
    assert_eq!(card[at].unwrap().id, id(same[2]));
    store(&mut card, same[0]);
    assert!(find(&card, same[2]).is_some() && find(&card, same[3]).is_none());
}

#[test]
fn a_slot_left_by_another_layout_goes_first() {
    let mut card = [None; 64];
    let n = of_set(9, 64).next().unwrap();
    // In the set's third way, a cover that is not looked for there.
    let stranger = of_set(40, 64).next().unwrap();
    card[11] = Some(Entry {
        seq: u32::MAX,
        ..entry(stranger)
    });
    let own: Vec<u32> = of_set(9, 64).skip(1).take(2).collect();
    card[9] = Some(entry(own[0]));
    card[10] = Some(entry(own[1]));
    card[12] = Some(Entry {
        id: id(of_set(12, 64).next().unwrap()),
        ..entry(1)
    });
    assert_eq!(store(&mut card, n), 11);
}

#[test]
fn a_full_region_holds_one_cover_an_album() {
    // 700 albums in 1,024 slots: how many of them a second visit finds.
    let mut card = vec![None; MANY.1];
    for n in 1..=700 {
        store(&mut card, n);
    }
    let found = (1..=700).filter(|&n| find(&card, n).is_some()).count();
    println!("{found} of 700 found");
    // Most: a set that fills gives up its oldest.
    assert!(found > 640, "{found}");
}
