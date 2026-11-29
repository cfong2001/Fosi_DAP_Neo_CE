//! The Rust link against the real core-1 programs, with emu.py as the
//! oracle: for every scenario of core1's vectors (each vector alone, the
//! seeks, the gapless chains and the storage errors), the PCM the link
//! collects is byte-identical to emu.py's, and so is the stream report.
//! Needs `make check` in firmware/core1 first (see the crate docs).
//! `NEO_SCENARIO=<substring>` runs only the scenarios whose names hold it.

use neo_core1_emu::scenarios::{self, Scenario};
use neo_core1_emu::{Build, build_dir};
use neo_link::probe::probe;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

fn check(build: &Build, s: &Scenario) -> Result<(), String> {
    let played = scenarios::play(build, s)?;
    if played.streams != s.streams {
        return Err(format!(
            "streams {} != emu.py {}",
            played.streams, s.streams
        ));
    }
    let want = std::fs::read(&s.emu_raw).map_err(|e| format!("{}: {e}", s.emu_raw.display()))?;
    if played.pcm != want {
        let first = played.pcm.iter().zip(&want).position(|(a, b)| a != b);
        return Err(format!(
            "PCM differs from emu.py: {} bytes against {}, first difference at {:?}",
            played.pcm.len(),
            want.len(),
            first
        ));
    }
    Ok(())
}

#[test]
#[ignore = "needs firmware/core1/build from `make check`"]
fn every_scenario_matches_emu_py() {
    let dir = build_dir();
    let build = Build::open(&dir);
    let filter = std::env::var("NEO_SCENARIO").unwrap_or_default();
    let (all, _) = scenarios::list(&dir);
    let list: Vec<Scenario> = all
        .into_iter()
        .filter(|s| s.name.contains(&filter))
        .collect();
    assert!(!list.is_empty(), "no scenarios match {filter:?}");
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(s) = list.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(e) = check(&build, s) {
                        failures.lock().unwrap().push(format!("{}: {e}", s.name));
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    for failure in &failures {
        eprintln!("FAIL {failure}");
    }
    eprintln!(
        "link: {}/{} scenarios byte-identical to emu.py",
        list.len() - failures.len(),
        list.len()
    );
    assert!(failures.is_empty());
}

/// Every vector that opens picks the decoder the manifest names, by content.
#[test]
#[ignore = "needs firmware/core1/build from `make check`"]
fn probe_picks_every_vectors_decoder() {
    let (_, vectors) = scenarios::list(&build_dir());
    let mut wrong = Vec::new();
    let mut checked = 0;
    for v in vectors.iter().filter(|v| v.open == "OK") {
        let data = std::fs::read(&v.file).unwrap();
        let got = probe(&mut data.as_slice());
        checked += 1;
        if got != Ok(v.codec) {
            wrong.push(format!("{}: {got:?}, manifest says {:?}", v.name, v.codec));
        }
    }
    assert!(wrong.is_empty(), "{checked} vectors, wrong: {wrong:#?}");
    eprintln!("probe: {checked} vectors pick their decoder");
}
