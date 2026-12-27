use neo_cover::cache::Identity;
use neo_cover::thumb::{Kept, PIXELS, SLOT, WAYS, check, keep, place, region, whose};

const ID: Identity = Identity([1, 2, 3, 4]);

fn slot(cover: bool) -> Vec<u8> {
    let mut s: Vec<u8> = (0..SLOT).map(|i| (i * 7) as u8).collect();
    keep(&mut s, &ID, cover);
    s
}

#[test]
fn a_slot_keeps_a_cover_or_that_there_is_none() {
    assert_eq!(check(&slot(true), &ID), Kept::Cover);
    assert_eq!(check(&slot(false), &ID), Kept::None);
    assert_eq!(whose(&slot(true)[..512]), Some(ID));
    let other = Identity([1, 2, 3, 5]);
    assert_eq!(check(&slot(true), &other), Kept::Nothing);
    assert_eq!(check(&[0; SLOT], &ID), Kept::Nothing);
    assert_eq!(whose(&[0; 512]), None);
}

/// What a slot said before covers in Ogg files showed: such an album is
/// looked at again, and its slot is its own still.
#[test]
fn an_old_no_cover_says_nothing() {
    let mut s = slot(false);
    s[20] = 0;
    let crc = neo_cover::cache::crc32(0, &s[..28]);
    s[28..32].copy_from_slice(&crc.to_le_bytes());
    assert_eq!(check(&s, &ID), Kept::Nothing);
    assert_eq!(whose(&s), Some(ID));
}

#[test]
fn a_torn_slot_is_a_miss() {
    // Any byte of the header or the pixels.
    for at in [0, 5, 20, 24, 29, PIXELS, PIXELS + 2591] {
        let mut s = slot(true);
        s[at] ^= 1;
        assert_eq!(check(&s, &ID), Kept::Nothing, "byte {at}");
    }
    // The first sector from one cover, the rest from another.
    let mut s = slot(true);
    s[512..].fill(9);
    assert_eq!(check(&s, &ID), Kept::Nothing);
}

#[test]
fn the_region_has_two_slots_an_album() {
    let slots = |n| region(n) as usize / SLOT;
    assert_eq!(
        [0, 1, 32, 33, 2000, 9000].map(slots),
        [0, 64, 64, 128, 4096, 4096]
    );
}

#[test]
fn albums_find_room() {
    // As many albums as fill half of the slots: few have to take another's.
    for albums in [32, 512, 2048] {
        let slots = region(albums) as usize / SLOT;
        let mut taken = vec![false; slots];
        let mut out = 0;
        for i in 0..albums as u32 {
            let id = Identity([
                100 + 9 * i,
                30_000_000 + i,
                0x500,
                i.wrapping_mul(0x0100_0193),
            ]);
            let free = (0..WAYS).map(|w| place(&id, slots, w)).find(|&s| !taken[s]);
            match free {
                Some(s) => taken[s] = true,
                None => out += 1,
            }
        }
        assert!(out * 20 <= albums, "{out} of {albums}");
    }
}
