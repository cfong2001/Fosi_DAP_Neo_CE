//! The built-in presets as control points, and the tone controls' weights.
//!
//! This file is the source of both: `build.rs` reads it too, interpolates
//! each preset onto a 1/12-octave grid and fits the band gains that
//! realise it (`presets.rs` says how), so the firmware carries only the
//! fitted gains. The curves are this project's own: a few points each,
//! no vendor's values.

use crate::fmath;

/// The presets' names, in the order of [`POINTS`] and of the list.
pub const NAMES: [&str; 16] = [
    "Bass boost",
    "Bass cut",
    "Treble boost",
    "Treble cut",
    "Vocal",
    "Spoken word",
    "Acoustic",
    "Classical",
    "Electronic",
    "Hip-hop",
    "Jazz",
    "Rock",
    "Pop",
    "Late night",
    "Small speakers",
    "Loudness",
];

/// Each preset's curve: (hertz, dB) points in rising frequency, held
/// level past either end and interpolated between by [`interpolate`].
pub const POINTS: [&[(u32, i8)]; 16] = [
    // Bass boost: a shelf of +6 dB below 60 Hz, gone by 400 Hz.
    &[(20, 6), (60, 6), (150, 3), (400, 0)],
    // Bass cut: its mirror.
    &[(20, -6), (60, -6), (150, -3), (400, 0)],
    // Treble boost: +6 dB from 12 kHz, starting at 2 kHz.
    &[(2000, 0), (6000, 3), (12000, 6), (20000, 6)],
    // Treble cut: its mirror.
    &[(2000, 0), (6000, -3), (12000, -6), (20000, -6)],
    // Vocal: less low end, the voice's 1.5 to 6 kHz forward.
    &[
        (20, -3),
        (150, -2),
        (400, 0),
        (1500, 3),
        (3000, 4),
        (6000, 2),
        (12000, 0),
    ],
    // Spoken word: speech band only, rumble and hiss down.
    &[
        (20, -8),
        (100, -6),
        (250, -1),
        (1000, 2),
        (3000, 4),
        (6000, 2),
        (12000, -2),
        (20000, -4),
    ],
    // Acoustic: body and air, a little.
    &[
        (20, 2),
        (100, 3),
        (300, 1),
        (1000, 0),
        (3000, 2),
        (8000, 3),
        (16000, 2),
    ],
    // Classical: a gentle smile.
    &[
        (20, 3),
        (80, 2),
        (300, 0),
        (2000, -1),
        (6000, 1),
        (16000, 3),
    ],
    // Electronic: sub bass and sparkle, mids a touch down.
    &[
        (20, 5),
        (60, 6),
        (200, 2),
        (800, -1),
        (3000, 1),
        (10000, 4),
        (20000, 4),
    ],
    // Hip-hop: deep bass, clear vocals.
    &[
        (20, 6),
        (60, 6),
        (150, 3),
        (500, -1),
        (2000, 1),
        (6000, 2),
        (16000, 1),
    ],
    // Jazz: warm, with some air.
    &[
        (20, 2),
        (100, 3),
        (400, 1),
        (1500, -1),
        (5000, 2),
        (14000, 3),
    ],
    // Rock: a V, guitars' presence kept.
    &[
        (20, 4),
        (80, 5),
        (300, 1),
        (1000, -2),
        (3000, 2),
        (8000, 4),
        (16000, 4),
    ],
    // Pop: the upper bass to the mids forward.
    &[
        (20, -1),
        (80, 1),
        (250, 3),
        (1000, 4),
        (3000, 2),
        (8000, -1),
        (16000, -1),
    ],
    // Late night: no thump, no sizzle, for low volume next to others.
    &[
        (20, -6),
        (60, -4),
        (200, 0),
        (1000, 1),
        (4000, 1),
        (10000, -3),
        (20000, -5),
    ],
    // Small speakers: what they cannot play cut, the upper bass lifted.
    &[
        (20, -10),
        (50, -8),
        (120, 3),
        (300, 2),
        (1000, 0),
        (4000, 1),
        (10000, 2),
    ],
    // Loudness: the ear's low-level loss at both ends made up.
    &[
        (20, 8),
        (50, 7),
        (150, 3),
        (500, 0),
        (2000, 0),
        (6000, 2),
        (12000, 4),
        (20000, 3),
    ],
];

/// Band units: tenths of a decade above 20 Hz, so the ISO centres sit
/// about one apart.
pub fn band_units(hz: f64) -> f64 {
    10.0 * fmath::log10(hz / 20.0)
}

/// The curve through `points` at `hz`: monotone cubic (Fritsch and
/// Carlson's PCHIP) in band units, flat past either end, so it never
/// overshoots a point and a shelf stays a shelf.
pub fn interpolate(points: &[(u32, i8)], hz: f64) -> f64 {
    let x = band_units(hz);
    let xs = |i: usize| band_units(f64::from(points[i].0));
    let ys = |i: usize| f64::from(points[i].1);
    let n = points.len();
    if n == 0 {
        return 0.0;
    }
    if x <= xs(0) {
        return ys(0);
    }
    if x >= xs(n - 1) {
        return ys(n - 1);
    }
    let slope = |i: usize| (ys(i + 1) - ys(i)) / (xs(i + 1) - xs(i));
    // The tangent at point i: zero at the ends and at a turning point,
    // else the weighted harmonic mean of the slopes either side.
    let tangent = |i: usize| {
        if i == 0 || i == n - 1 {
            return 0.0;
        }
        let (d0, d1) = (slope(i - 1), slope(i));
        if d0 * d1 <= 0.0 {
            return 0.0;
        }
        let (h0, h1) = (xs(i) - xs(i - 1), xs(i + 1) - xs(i));
        let (w0, w1) = (2.0 * h1 + h0, h1 + 2.0 * h0);
        (w0 + w1) / (w0 / d0 + w1 / d1)
    };
    let mut i = 0;
    while x > xs(i + 1) {
        i += 1;
    }
    let h = xs(i + 1) - xs(i);
    let t = (x - xs(i)) / h;
    let (t2, t3) = (t * t, t * t * t);
    (2.0 * t3 - 3.0 * t2 + 1.0) * ys(i)
        + (t3 - 2.0 * t2 + t) * h * tangent(i)
        + (-2.0 * t3 + 3.0 * t2) * ys(i + 1)
        + (t3 - t2) * h * tangent(i + 1)
}

/// The tone controls: Bass, Low mid, Mid, Presence and Air.
pub const TONE_NAMES: [&str; 5] = ["Bass", "Low mid", "Mid", "Presence", "Air"];
/// Each control's centre in hertz.
pub const TONE_CENTRES: [u32; 5] = [60, 250, 1000, 4000, 12000];

/// How much of control `s` reaches `hz`: raised-cosine crossfades in log
/// frequency between neighbouring centres, 1 below Bass's and above Air's,
/// so the five weights sum to 1 everywhere.
pub fn tone_weight(s: usize, hz: f64) -> f64 {
    let x = band_units(hz);
    let c = |i: usize| band_units(f64::from(TONE_CENTRES[i]));
    let last = TONE_CENTRES.len() - 1;
    if x <= c(0) {
        return if s == 0 { 1.0 } else { 0.0 };
    }
    if x >= c(last) {
        return if s == last { 1.0 } else { 0.0 };
    }
    let mut i = 0;
    while x > c(i + 1) {
        i += 1;
    }
    let t = (x - c(i)) / (c(i + 1) - c(i));
    let (sin, cos) = fmath::sin_cos(t * core::f64::consts::FRAC_PI_2);
    if s == i {
        cos * cos
    } else if s == i + 1 {
        sin * sin
    } else {
        0.0
    }
}
