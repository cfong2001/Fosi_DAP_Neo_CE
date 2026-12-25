//! A curve through every lot of a rectangle, each next to the one before:
//! songs that follow each other in an order stand close together, and an
//! artist's or a genre's have a neighborhood of their own without a gap.
//!
//! It is Hilbert's curve for any sides, as Jakub Cerveny's "gilbert"
//! generalises it (<https://github.com/jakubcerveny/gilbert>): a rectangle
//! is cut in two if it is long, else in three with the way turned in the
//! first and the last. Nothing is held: both ways round take a step for
//! each time the rectangle halves.

/// Part of the rectangle: the curve goes in at `at` and leaves at the end
/// of `along`, whichever way that points; `over` is its other side.
#[derive(Clone, Copy)]
struct Part {
    at: (i32, i32),
    along: (i32, i32),
    w: i32,
    over: (i32, i32),
    h: i32,
}

const fn on(p: (i32, i32), d: (i32, i32), n: i32) -> (i32, i32) {
    (p.0 + d.0 * n, p.1 + d.1 * n)
}

const fn back(d: (i32, i32)) -> (i32, i32) {
    (-d.0, -d.1)
}

impl Part {
    const fn whole(wide: i32, long: i32) -> Part {
        let (x, z) = ((1, 0), (0, 1));
        let ((along, w), (over, h)) = if wide >= long {
            ((x, wide), (z, long))
        } else {
            ((z, long), (x, wide))
        };
        Part {
            at: (0, 0),
            along,
            w,
            over,
            h,
        }
    }

    const fn lots(&self) -> i32 {
        self.w * self.h
    }

    /// Its parts in the curve's order; a third without lots is none.
    #[inline(always)]
    const fn cut(&self) -> [Part; 3] {
        let Part {
            at,
            along,
            w,
            over,
            h,
        } = *self;
        // An even half, or the way through it would end at the wrong side.
        const fn even(n: i32) -> i32 {
            let half = n / 2;
            half + (half % 2 != 0 && n > 2) as i32
        }
        if 2 * w > 3 * h {
            let a = even(w);
            let first = Part { w: a, ..*self };
            let rest = Part {
                at: on(at, along, a),
                w: w - a,
                ..*self
            };
            [first, rest, Part { w: 0, ..*self }]
        } else {
            let (a, b) = (w / 2, even(h));
            [
                Part {
                    at,
                    along: over,
                    w: b,
                    over: along,
                    h: a,
                },
                Part {
                    at: on(at, over, b),
                    h: h - b,
                    ..*self
                },
                Part {
                    at: on(on(at, along, w - 1), over, b - 1),
                    along: back(over),
                    w: b,
                    over: back(along),
                    h: w - a,
                },
            ]
        }
    }
}

/// The lot `n` lots along the curve through `wide` by `long` of them.
#[inline(always)]
pub fn lot(wide: i32, long: i32, mut n: i32) -> (i32, i32) {
    let mut part = Part::whole(wide, long);
    while part.w > 1 && part.h > 1 {
        let [a, b, c] = part.cut();
        part = if n < a.lots() {
            a
        } else if n < a.lots() + b.lots() {
            n -= a.lots();
            b
        } else {
            n -= a.lots() + b.lots();
            c
        };
    }
    let way = if part.h == 1 { part.along } else { part.over };
    on(part.at, way, n)
}

/// A small part of the rectangle and how far along the curve it begins: who
/// asks for one lot after another finds most of them in the last one's.
#[derive(Clone, Copy)]
pub struct Last(Part, i32);

impl Default for Last {
    fn default() -> Self {
        Self::new()
    }
}

impl Last {
    pub const fn new() -> Last {
        Last(Part::whole(0, 0), 0)
    }
}

impl Part {
    /// How far in the lot at `x` and `z` is, along both sides.
    #[inline(always)]
    const fn within(&self, (x, z): (i32, i32)) -> (i32, i32) {
        let (x, z) = (x - self.at.0, z - self.at.1);
        (
            x * self.along.0 + z * self.along.1,
            x * self.over.0 + z * self.over.1,
        )
    }

    #[inline(always)]
    const fn has(&self, at: (i32, i32)) -> bool {
        let (a, b) = self.within(at);
        a >= 0 && a < self.w && b >= 0 && b < self.h
    }
}

/// How far along the curve the lot at `at` is.
pub fn place(wide: i32, long: i32, at: (i32, i32), last: &mut Last) -> i32 {
    let (mut part, mut n) = if last.0.has(at) {
        (last.0, last.1)
    } else {
        (Part::whole(wide, long), 0)
    };
    while part.w > 1 && part.h > 1 {
        let [a, b, c] = part.cut();
        part = if a.has(at) {
            a
        } else if b.has(at) {
            n += a.lots();
            b
        } else {
            n += a.lots() + b.lots();
            c
        };
        if part.lots() > 16 {
            *last = Last(part, n);
        }
    }
    let (a, b) = part.within(at);
    n + if part.h == 1 { a } else { b }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_through_every_lot_once_and_never_far() {
        for (wide, long) in [
            (2, 2),
            (4, 6),
            (10, 9),
            (10, 3),
            (8, 40),
            (94, 93),
            (100, 88),
        ] {
            let mut seen = [false; 10_000];
            let (mut last, mut near) = (lot(wide, long, 0), Last::new());
            for n in 0..wide * long {
                let (x, z) = lot(wide, long, n);
                assert!((0..wide).contains(&x) && (0..long).contains(&z));
                assert!(!seen[(z * wide + x) as usize], "{wide} by {long}: {n}");
                seen[(z * wide + x) as usize] = true;
                assert_eq!(place(wide, long, (x, z), &mut near), n);
                let far = (x - last.0).abs().max((z - last.1).abs());
                assert!(far <= 1, "{wide} by {long}: {far} lots at {n}");
                last = (x, z);
            }
        }
    }
}
