//! Initials follow the natural sort: sorted names have non-decreasing
//! initials, and each initial says what the name starts with.

use neo_core::sort::{Initial, compare};

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

#[test]
fn initials_fold_as_the_sort_does() {
    let i = Initial::of_utf8;
    assert_eq!(i("apple").letter(), Some('A'));
    assert_eq!(i("Ångström").letter(), Some('A'));
    assert_eq!(i("  The Beatles").letter(), Some('B'));
    assert_eq!(i("The").letter(), Some('T'));
    assert_eq!(i("Æon"), i("aeon"));
    assert_eq!(i("время").letter(), Some('в'));
    assert_eq!(i("東京").letter(), Some('東'));
    assert_eq!(i("007 Bond").digits(), Some((1, '7')));
    assert_eq!(i("42nd Street").digits(), Some((2, '4')));
    assert_eq!(i("1999").digits(), Some((4, '1')));
    assert_eq!(i("000").digits(), Some((1, '0')));
    assert_eq!(i("   ").letter(), None);
    assert_eq!(i("").digits(), None);
    assert!(i("") < i("1") && i("9") < i("10") && i("99") < i("100") && i("100") < i("A"));
    assert_eq!(i("10 a"), i("19 b"));
    assert_ne!(i("10"), i("20"));
}

#[test]
fn sorted_names_have_non_decreasing_initials() {
    let mut names: Vec<Vec<u16>> = [
        "",
        "  ",
        "1",
        "02",
        "9 Lives",
        "10 Days",
        "19",
        "20",
        "100",
        "999",
        "1000",
        "(Intro)",
        "[Live]",
        "Abba",
        "abc",
        "Ångström",
        "Æther",
        "Bach",
        "the Beatles",
        "Ça va",
        "Zappa",
        "zz",
        "Élan",
        "Ölund",
        "Œuvre",
        "ßtraße",
        "Время",
        "Яблоко",
        "東京",
        "\u{FB01}ne",
        "\u{1F3B5}",
    ]
    .iter()
    .map(|s| utf16(s))
    .collect();
    for k in 0..200u32 {
        let letter = char::from(b'a' + (k % 26) as u8);
        names.push(utf16(&format!("{} {letter}", (k * 7919) % 1000)));
        names.push(utf16(&format!("{}{k}", letter.to_ascii_uppercase())));
    }
    names.sort_by(|a, b| compare(a, b));
    for pair in names.windows(2) {
        assert!(
            Initial::of(&pair[0]) <= Initial::of(&pair[1]),
            "{:?} before {:?}",
            String::from_utf16_lossy(&pair[0]),
            String::from_utf16_lossy(&pair[1])
        );
    }
}
