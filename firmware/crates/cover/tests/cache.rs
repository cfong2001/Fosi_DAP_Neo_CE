//! The cover cache's directory: lookups, eviction, and what a damaged
//! sector does. The device's reads and writes of the region are tested
//! with the emulated player (tests/test_cover_cache.py).

use neo_cover::cache::{
    BOX, Directory, Entry, Identity, MAX_PIXELS, REGION_BYTES, SECTOR, SLOT_SECTORS, SLOTS, crc32,
    lookup, record, sector_of, slot_for,
};

fn id(n: u32) -> Identity {
    Identity([n, 1000 + n, 7, 0xABCD_0000 | n])
}

fn entry(n: u32) -> Entry {
    Entry {
        id: id(n),
        crc: 0x1234_5678 ^ n,
        seq: 0,
        w: 144,
        h: 100 + n as u16 % 40,
        fitted: n.is_multiple_of(2),
        frame: (!n.is_multiple_of(3)).then_some([n as u8, 2, 3]),
    }
}

fn sector(dir: &Directory) -> [u8; SECTOR] {
    let mut s = [0u8; SECTOR];
    dir.write(&mut s);
    s
}

#[test]
fn the_region_has_a_bounded_size() {
    assert_eq!(MAX_PIXELS * 2, SLOT_SECTORS * SECTOR);
    assert_eq!(REGION_BYTES, ((1 + SLOTS * SLOT_SECTORS) * SECTOR) as u64);
    const { assert!(REGION_BYTES < 1024 * 1024) };
    // Slots do not overlap and the last one ends the region.
    assert_eq!(sector_of(0, 0), 1);
    assert_eq!(
        sector_of(SLOTS - 1, SLOT_SECTORS - 1) as u64 * SECTOR as u64 + 512,
        REGION_BYTES
    );
}

#[test]
fn crc32_matches_the_check_value_and_chains() {
    assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
    let data: Vec<u8> = (0..5000u32).map(|i| (i * 7 + 3) as u8).collect();
    let whole = crc32(0, &data);
    let mut parts = 0;
    for chunk in data.chunks(333) {
        parts = crc32(parts, chunk);
    }
    assert_eq!(parts, whole);
}

#[test]
fn an_entry_round_trips_through_its_sector() {
    let mut dir = Directory::empty();
    for n in 0..SLOTS as u32 {
        let slot = dir.victim(&id(n));
        dir.put(slot, entry(n));
    }
    let back = Directory::read(&sector(&dir));
    assert_eq!(back, dir);
    for n in 0..SLOTS as u32 {
        let (slot, e) = back.find(&id(n)).expect("kept");
        assert_eq!(slot, n as usize);
        assert_eq!(Entry { seq: 0, ..e }, entry(n));
    }
    assert_eq!(back.find(&id(99)), None);
}

#[test]
fn another_identity_misses() {
    let mut s = [0u8; SECTOR];
    let mut dir = Directory::empty();
    dir.put(3, entry(5));
    dir.write(&mut s);
    assert!(lookup(&s, &id(5)).is_some());
    // Each of the four words (cluster, size, location flags, records key)
    // tells a replaced file from the one that was cached.
    for k in 0..4 {
        let mut other = id(5);
        other.0[k] ^= 1;
        assert!(lookup(&s, &other).is_none(), "word {k}");
    }
}

#[test]
fn a_full_directory_evicts_the_oldest_and_keeps_the_rest() {
    let mut s = sector(&Directory::empty());
    // Fill every slot, then store three more.
    for n in 0..SLOTS as u32 + 3 {
        let slot = slot_for(&s, &id(n));
        if n < SLOTS as u32 {
            assert_eq!(slot, n as usize, "empty slots first");
        } else {
            assert_eq!(slot, (n as usize) % SLOTS, "the ring: oldest first");
        }
        record(&mut s, slot, entry(n));
    }
    for n in 0..3 {
        assert!(lookup(&s, &id(n)).is_none(), "{n} was evicted");
    }
    for n in 3..SLOTS as u32 + 3 {
        assert!(lookup(&s, &id(n)).is_some(), "{n} stays");
    }
    assert_eq!(Directory::read(&s).len(), SLOTS);
}

#[test]
fn a_store_of_a_cached_cover_takes_its_own_slot() {
    let mut s = sector(&Directory::empty());
    for n in 0..SLOTS as u32 {
        let slot = slot_for(&s, &id(n));
        record(&mut s, slot, entry(n));
    }
    let (slot, _) = lookup(&s, &id(4)).unwrap();
    assert_eq!(slot_for(&s, &id(4)), slot);
    let again = Entry { crc: 9, ..entry(4) };
    record(&mut s, slot, again);
    let (now, e) = lookup(&s, &id(4)).unwrap();
    assert_eq!((now, e.crc), (slot, 9));
    assert_eq!(Directory::read(&s).len(), SLOTS);
}

#[test]
fn a_damaged_directory_is_empty() {
    let mut dir = Directory::empty();
    dir.put(0, entry(1));
    dir.put(1, entry(2));
    let good = sector(&dir);
    assert_eq!(Directory::read(&good).len(), 2);
    // Every single-bit flip of the sector is caught, wherever it falls.
    for byte in 0..SECTOR {
        for bit in 0..8 {
            let mut bad = good;
            bad[byte] ^= 1 << bit;
            assert!(Directory::read(&bad).is_empty(), "byte {byte} bit {bit}");
        }
    }
    // Sectors that were never a directory.
    assert!(Directory::read(&[0; SECTOR]).is_empty());
    assert!(Directory::read(&[0xFF; SECTOR]).is_empty());
    let noise: [u8; SECTOR] = core::array::from_fn(|i| (i * 131 + 17) as u8);
    assert!(Directory::read(&noise).is_empty());
}

#[test]
fn an_entry_that_cannot_be_right_is_an_empty_slot() {
    // Larger than the box, or empty: the sector is sound, the slot is not.
    for (w, h) in [(BOX.0 + 1, BOX.1), (0, 10), (10, 0), (u16::MAX, u16::MAX)] {
        let mut dir = Directory::empty();
        dir.put(2, Entry { w, h, ..entry(1) });
        dir.put(4, entry(2));
        let back = Directory::read(&sector(&dir));
        assert!(back.find(&id(1)).is_none(), "{w} x {h}");
        assert!(back.find(&id(2)).is_some());
    }
}

#[test]
fn another_box_is_another_layout() {
    let mut s = sector(&Directory::empty());
    record(&mut s, 0, entry(1));
    assert!(lookup(&s, &id(1)).is_some());
    // A directory made for a different box (or slot count) is not read,
    // even with its CRC made good.
    for at in [4usize, 8] {
        let mut other = s;
        other[at] ^= 1;
        let crc = crc32(0, &other[..SECTOR - 4]);
        other[SECTOR - 4..].copy_from_slice(&crc.to_le_bytes());
        assert!(lookup(&other, &id(1)).is_none(), "word at {at}");
    }
}

#[test]
fn covers_made_the_old_way_are_made_again() {
    let mut s = sector(&Directory::empty());
    record(&mut s, 0, entry(1));
    // The same directory as the firmware before wrote it.
    s[..4].copy_from_slice(b"NCV2");
    let crc = crc32(0, &s[..SECTOR - 4]);
    s[SECTOR - 4..].copy_from_slice(&crc.to_le_bytes());
    assert!(lookup(&s, &id(1)).is_none());
}
