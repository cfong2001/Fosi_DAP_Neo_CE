//! Every scenario re-renders byte for byte into its committed golden.

#[test]
fn goldens_match() {
    let scripts = neo_ui_sim::scenarios().unwrap();
    let shots = neo_ui_sim::render_scripts(&scripts).unwrap();
    let bad = neo_ui_sim::check(&neo_ui_sim::crate_dir().join("goldens"), &shots);
    assert!(
        bad.is_empty(),
        "stale goldens (run `cargo run -p neo-ui-sim`):\n{}",
        bad.join("\n")
    );
}
