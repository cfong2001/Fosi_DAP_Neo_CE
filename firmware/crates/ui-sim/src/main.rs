//! `neo-ui-sim [--check] [--out DIR] [SCRIPT...]`
//!
//! With no scripts, renders every script in `scenarios/` into `goldens/`
//! (or, with `--check`, fails unless every golden matches byte for byte).
//! With scripts, renders them into `--out` (default: the current folder).

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut check = false;
    let mut out = None;
    let mut scripts = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--check" => check = true,
            "--out" => out = args.next().map(PathBuf::from),
            "-h" | "--help" => {
                eprintln!("usage: neo-ui-sim [--check] [--out DIR] [SCRIPT...]");
                return ExitCode::SUCCESS;
            }
            _ => scripts.push(PathBuf::from(a)),
        }
    }
    let goldens = scripts.is_empty();
    let dir = match (out, goldens) {
        (Some(d), _) => d,
        (None, true) => neo_ui_sim::crate_dir().join("goldens"),
        (None, false) => PathBuf::from("."),
    };
    let result = if goldens {
        neo_ui_sim::scenarios()
    } else {
        Ok(scripts)
    }
    .and_then(|s| neo_ui_sim::render_scripts(&s));
    let shots = match result {
        Ok(s) => s,
        Err(e) => {
            eprintln!("neo-ui-sim: {e}");
            return ExitCode::FAILURE;
        }
    };
    if check {
        let bad = neo_ui_sim::check(&dir, &shots);
        for b in &bad {
            eprintln!("{b}");
        }
        if !bad.is_empty() {
            eprintln!(
                "neo-ui-sim: {} golden(s) stale; rerun without --check",
                bad.len()
            );
            return ExitCode::FAILURE;
        }
        println!("{} goldens match", shots.len());
        return ExitCode::SUCCESS;
    }
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("neo-ui-sim: {}: {e}", dir.display());
        return ExitCode::FAILURE;
    }
    if goldens && let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            if e.path().extension().is_some_and(|x| x == "png") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    for (name, png) in &shots {
        if let Err(e) = std::fs::write(dir.join(format!("{name}.png")), png) {
            eprintln!("neo-ui-sim: {name}: {e}");
            return ExitCode::FAILURE;
        }
    }
    println!("wrote {} shots to {}", shots.len(), dir.display());
    ExitCode::SUCCESS
}
