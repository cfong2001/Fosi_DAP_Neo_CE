//! Synthetic covers after the ones CE's renders use (ref/media/theater.png),
//! drawn with integer and correctly-rounded float operations only, so every
//! machine produces the same pixels.

fn rgb565(r: f64, g: f64, b: f64) -> u16 {
    let c = |v: f64, max: f64| (v.clamp(0.0, 255.0) * max / 255.0).round() as u16;
    c(r, 31.0) << 11 | c(g, 63.0) << 5 | c(b, 31.0)
}

fn mix(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

/// Coverage of a pixel by a disc, a one-pixel ramp across its edge.
fn disc(x: f64, y: f64, cx: f64, cy: f64, r: f64) -> f64 {
    (r - ((x - cx) * (x - cx) + (y - cy) * (y - cy)).sqrt() + 0.5).clamp(0.0, 1.0)
}

fn draw(w: u16, h: u16, f: impl Fn(f64, f64) -> [f64; 3]) -> (u16, u16, Vec<u16>) {
    let mut px = Vec::with_capacity(usize::from(w) * usize::from(h));
    for y in 0..h {
        for x in 0..w {
            let [r, g, b] = f(f64::from(x) + 0.5, f64::from(y) + 0.5);
            px.push(rgb565(r, g, b));
        }
    }
    (w, h, px)
}

/// Ember (sunset and sun), tide (waves), prism (triangle), and a wide
/// landscape cover for the aspect fit.
pub fn all() -> Vec<(u16, u16, Vec<u16>)> {
    let ember = draw(300, 300, |x, y| {
        let sky = mix([255.0, 140.0, 20.0], [80.0, 8.0, 10.0], y / 300.0);
        mix(sky, [250.0, 205.0, 140.0], disc(x, y, 212.0, 178.0, 52.0))
    });
    let tide = draw(300, 300, |x, y| {
        let sea = mix([0.0, 165.0, 205.0], [12.0, 40.0, 112.0], y / 300.0);
        let mut c = sea;
        for i in 0..5 {
            let u = (x - 150.0) / 150.0;
            let crest = 150.0 + f64::from(i) * 26.0 - 14.0 * (1.0 - u * u);
            let d = (y - crest).abs();
            c = mix(c, [235.0, 245.0, 255.0], (3.0 - d).clamp(0.0, 1.0));
        }
        c
    });
    let prism = draw(300, 300, |x, y| {
        let bg = mix([225.0, 45.0, 230.0], [72.0, 40.0, 140.0], y / 300.0);
        // Inside test against the three edges, with a one-pixel ramp.
        let edges = [
            ((150.0, 45.0), (40.0, 245.0)),
            ((40.0, 245.0), (260.0, 245.0)),
            ((260.0, 245.0), (150.0, 45.0)),
        ];
        let mut inside: f64 = 1.0;
        for ((x0, y0), (x1, y1)) in edges {
            let (dx, dy): (f64, f64) = (x1 - x0, y1 - y0);
            let len = (dx * dx + dy * dy).sqrt();
            let d = ((x - x0) * dy - (y - y0) * dx) / len;
            inside = inside.min((0.5 + d).clamp(0.0, 1.0));
        }
        mix(bg, [255.0, 235.0, 80.0], inside)
    });
    let wide = draw(400, 250, |x, y| {
        let sky = mix([30.0, 120.0, 130.0], [240.0, 150.0, 60.0], x / 400.0);
        if y > 170.0 {
            mix(sky, [20.0, 20.0, 30.0], 0.8)
        } else {
            sky
        }
    });
    vec![ember, tide, prism, wide]
}
