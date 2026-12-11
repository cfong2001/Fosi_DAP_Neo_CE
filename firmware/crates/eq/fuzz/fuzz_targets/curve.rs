//! Any text as a curve: parsing and fitting must not panic, and a fit's
//! gains stay in range.

#![no_main]

use libfuzzer_sys::fuzz_target;
use neo_eq::fit::{Designed, Point, Workspace, fit, parse_curve};

static mut WORK: Workspace = Workspace::new();

fuzz_target!(|data: &[u8]| {
    let Ok(text) = core::str::from_utf8(data) else {
        return;
    };
    let mut points = [Point { freq: 0.0, gain: 0.0 }; 256];
    let Ok(curve) = parse_curve(text, &mut points) else {
        return;
    };
    assert!(curve.windows(2).all(|w| w[0].freq <= w[1].freq));
    // SAFETY: libFuzzer runs the target on one thread.
    let work = unsafe { &mut *core::ptr::addr_of_mut!(WORK) };
    let result = fit(curve, &mut Designed::new(), work);
    assert!(result.gains.iter().all(|g| (-12..=12).contains(g)));
});
