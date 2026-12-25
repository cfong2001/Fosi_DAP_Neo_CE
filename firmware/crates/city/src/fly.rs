//! The flight over the city: every place to be is a [`View`], and the eye
//! eases there. The further it has to go the higher it rises, and it looks
//! the way it flies; once there it circles slowly.

use crate::plate::{Eye, LOT, Spot};
use crate::{Angle, cos, sin};

/// What to look at, and from where: 1,024ths of a lot.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub x: i32,
    pub z: i32,
    /// How far back the eye is, and how high.
    pub back: i32,
    pub up: i32,
    /// The horizon's row.
    pub horizon: i32,
}

impl View {
    const fn at((x, z): Spot, back: i32, up: i32, horizon: i32) -> View {
        View {
            x: x as i32 * LOT + LOT / 2,
            z: z as i32 * LOT + LOT / 2,
            back: back * LOT / 4,
            up: up * LOT / 4,
            horizon,
        }
    }

    /// Close to a song's building.
    pub const fn song(spot: Spot) -> View {
        View::at(spot, 34, 25, 40)
    }

    /// Over a setting's place in the capital.
    pub const fn site(spot: Spot) -> View {
        View::at(spot, 32, 21, 46)
    }

    /// Before a tower of `floors`.
    pub const fn tower(spot: Spot, floors: i32) -> View {
        let f = if floors < 6 { 6 } else { floors };
        View::at(spot, 20 + f * 5 / 8, 8 + f / 2, 78)
    }

    /// With the eye `up` higher, to see over what is in the way.
    #[must_use]
    pub const fn over(self, up: i32) -> View {
        View {
            up: self.up + up,
            ..self
        }
    }

    /// Over a few of them.
    pub const fn block(spot: Spot) -> View {
        View::at(spot, 44, 30, 36)
    }

    /// Over a neighborhood `across` lots wide.
    pub const fn quarter(spot: Spot, across: i32) -> View {
        let far = if across < 11 {
            11
        } else if across > 34 {
            34
        } else {
            across
        };
        View::at(spot, far * 4, far * 5 / 2, 40)
    }

    /// Over a whole city `wide` lots wide.
    pub const fn whole(middle: Spot, wide: i32) -> View {
        View::at(middle, wide * 5 / 2, wide * 3 / 2, 14)
    }

    /// From high up, over a map `across` lots wide.
    pub const fn map(middle: Spot, across: i32) -> View {
        View::at(middle, across * 3, across * 4, -112)
    }
}

/// A number on its way, through two stages, so that it neither starts nor
/// stops at once. 256ths of its unit.
#[derive(Clone, Copy, Debug, Default)]
struct Ease {
    lead: i32,
    at: i32,
}

impl Ease {
    const fn new(v: i32) -> Ease {
        Ease {
            lead: v * 256,
            at: v * 256,
        }
    }

    /// 4 ms on toward `to`, most of the way in `time` ms, and no faster
    /// than `most` a step.
    fn step(&mut self, to: i32, time: i32, most: i32) {
        let near = |from: i32, to: i32| {
            let d = (i64::from(to) - i64::from(from)) * 4 / i64::from(time);
            from + d.clamp(-i64::from(most), i64::from(most)) as i32
        };
        self.lead = near(self.lead, to * 256);
        self.at = near(self.at, self.lead);
    }
}

/// The angle of a way `x` across and `z` ahead: a turn is 65,536.
fn angle(x: i32, z: i32) -> Angle {
    let (a, b) = (x.abs().max(z.abs()).max(1), x.abs().min(z.abs()));
    let t = b * 256 / a;
    // The arc's tangent, a quarter degree near.
    let part = t * (8_192 + 2_847 * (256 - t) / 256) / 256;
    let part = if x.abs() > z.abs() {
        0x4000 - part
    } else {
        part
    };
    let part = if z < 0 { 0x8000 - part } else { part };
    if x < 0 { -part } else { part }
}

#[derive(Clone, Copy, Debug)]
pub struct Flight {
    x: Ease,
    z: Ease,
    back: Ease,
    up: Ease,
    horizon: Ease,
    yaw: Ease,
    /// Where it turns to.
    turn: Angle,
    last: u32,
}

impl Flight {
    pub const fn new(v: View, now: u32) -> Flight {
        Flight {
            x: Ease::new(v.x),
            z: Ease::new(v.z),
            back: Ease::new(v.back * 2),
            up: Ease::new(v.up * 2),
            horizon: Ease::new(v.horizon),
            yaw: Ease::new(0),
            turn: 0,
            last: now,
        }
    }

    /// Goes on to `now`: the eye, and how far it still has to go, in lots.
    /// It is as good as there in seven times `ease` ms.
    pub fn go(&mut self, to: View, circle: bool, ease: i32, now: u32) -> (Eye, i32) {
        let ms = now.wrapping_sub(self.last).min(120) & !3;
        self.last = if now.wrapping_sub(self.last) > 120 {
            now
        } else {
            self.last + ms
        };
        let left = |s: &Self| {
            let (dx, dz) = (to.x - (s.x.at >> 8), to.z - (s.z.at >> 8));
            let (a, b) = (dx.abs().max(dz.abs()), dx.abs().min(dz.abs()));
            (dx, dz, a + b * 3 / 8)
        };
        for _ in 0..ms / 4 {
            let (dx, dz, far) = left(self);
            if circle && far > 5 * LOT {
                // The nearest way round to where it goes.
                let way = angle(dx, dz) - (self.yaw.at >> 8);
                self.turn = (self.yaw.at >> 8) + ((way + 0x8000) & 0xFFFF) - 0x8000;
            } else if circle {
                self.turn += 2;
            } else {
                let way = -(self.yaw.at >> 8);
                self.turn = (self.yaw.at >> 8) + ((way + 0x8000) & 0xFFFF) - 0x8000;
            }
            // It sets off no faster than this, however far it has to go.
            let most = (48 * LOT).max(far * 3) / ease * 520;
            self.x.step(to.x, ease, most);
            self.z.step(to.z, ease, most);
            // It rises for the way that is left.
            let lift = if circle {
                (far - 2 * LOT).clamp(0, 40 * LOT)
            } else {
                0
            };
            let (back, up) = (to.back + lift * 3 / 8, to.up + lift / 3);
            let fall = ((self.up.at >> 8) - up).abs() * 2;
            self.back.step(back, ease, most.max(fall));
            self.up.step(up, ease, most.max(fall));
            self.horizon.step(to.horizon, ease, most);
            self.yaw.step(self.turn, ease * 3 / 2, 50_000);
        }
        let yaw = self.yaw.at >> 8;
        let back = self.back.at >> 8;
        let eye = Eye {
            x: (self.x.at >> 8) - (back >> 2) * (sin(yaw) >> 2) / 1_024,
            y: self.up.at >> 8,
            z: (self.z.at >> 8) - (back >> 2) * (cos(yaw) >> 2) / 1_024,
            yaw,
            horizon: self.horizon.at >> 8,
        };
        (eye, left(self).2 / LOT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_are_those_of_the_plan() {
        for k in 0..64 {
            let a = k * 1_024;
            let d = (angle(sin(a), cos(a)) - a) & 0xFFFF;
            assert!(!(260..=0x1_0000 - 260).contains(&d), "{k}: {d}");
        }
    }

    #[test]
    fn it_arrives_and_never_goes_under_the_roofs() {
        let mut f = Flight::new(View::song((3, 3)), 0);
        let to = View::song((110, 80));
        let mut left = 0;
        for t in 1..200 {
            let (eye, far) = f.go(to, true, 520, t * 40);
            assert!(eye.y > 2 * LOT);
            left = far;
        }
        assert_eq!(left, 0);
    }
}
