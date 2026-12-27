//! Pictures of the page without a browser: `city-film OUT.raw "wait 400,shot,wheel 1" songs.txt`.

use neo_city_web::*;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut p = Page::new();
    let (mut now, mut out) = (0, vec![]);
    p.load(&std::fs::read_to_string(&a[3]).unwrap(), 0);
    let beat = |p: &mut Page, now: u32| {
        p.levels = std::array::from_fn(|i| ((255 - now % 500 / 2) as usize * (30 - i) / 30) as u8)
    };
    for c in a[2].split(',') {
        let mut c = c.split_whitespace();
        let k = c.next().unwrap();
        let mut n = || c.next().map_or(1, |v| v.parse::<i32>().unwrap());
        match k {
            "wheel" => p.wheel(n(), now),
            // A key of `KEYS`, and for how long.
            "press" => {
                let (key, ms) = (n() as usize, n() as u32);
                p.press(key, true, now);
                for _ in 0..ms / 20 {
                    now += 20;
                    p.frame(now);
                }
                p.press(key, false, now);
            }
            "shuffle" => p.shuffle(now),
            "fly" => p.fly(now),
            "world" => p.world(n() as u32, n(), n(), now),
            "wait" => {
                for _ in 0..n() / 40 {
                    now += 40;
                    beat(&mut p, now);
                    p.frame(now);
                }
            }
            "shot" => {
                now += 40;
                beat(&mut p, now);
                out.extend_from_slice(p.frame(now))
            }
            _ => panic!(),
        }
    }
    std::fs::write(&a[1], out).unwrap();
}
