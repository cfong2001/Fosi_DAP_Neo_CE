//! The natural sort must order names exactly like CE's reference
//! `ref/patches/sort_keys/host_ref.py`. The fixture holds the reference's answers;
//! `firmware/tools/gen_sort_fixture.py --check` keeps it current.

use std::cmp::Ordering;

use neo_core::sort::compare;

const FIXTURE: &str = include_str!("sort_fixture.txt");

fn records(kind: &'static str) -> impl Iterator<Item = Vec<&'static str>> {
    FIXTURE
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split(' ').collect::<Vec<_>>())
        .filter(move |fields| fields[0] == kind)
}

fn name(hex: &str) -> Vec<u16> {
    if hex == "-" {
        return Vec::new();
    }
    hex.as_bytes()
        .chunks(4)
        .map(|unit| u16::from_str_radix(std::str::from_utf8(unit).unwrap(), 16).unwrap())
        .collect()
}

fn shown(name: &[u16]) -> String {
    format!("{:?}", String::from_utf16_lossy(name))
}

#[test]
fn named_vectors_match_host_ref() {
    let mut pairs = 0;
    for fields in records("pair") {
        let want = match fields[1] {
            "<" => Ordering::Less,
            "=" => Ordering::Equal,
            ">" => Ordering::Greater,
            other => panic!("bad comparison {other}"),
        };
        let (a, b) = (name(fields[2]), name(fields[3]));
        assert_eq!(compare(&a, &b), want, "{} vs {}", shown(&a), shown(&b));
        assert_eq!(
            compare(&b, &a),
            want.reverse(),
            "{} vs {}",
            shown(&b),
            shown(&a)
        );
        pairs += 1;
    }
    assert!(pairs > 0, "the fixture has no named pairs");
}

#[test]
fn random_names_order_like_host_ref() {
    let names: Vec<(u32, Vec<u16>)> = records("rank")
        .map(|fields| (fields[1].parse().unwrap(), name(fields[2])))
        .collect();
    assert!(!names.is_empty(), "the fixture has no ranked names");
    for (rank_a, a) in &names {
        for (rank_b, b) in &names {
            assert_eq!(
                compare(a, b),
                rank_a.cmp(rank_b),
                "{} vs {}",
                shown(a),
                shown(b)
            );
        }
    }
}
