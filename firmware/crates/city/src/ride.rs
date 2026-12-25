//! The camera's way through the city: every place it goes is a target, and
//! it eases there, so a wheel turned fast is one long ride.

use crate::{Angle, Camera, FIRST, HORIZON, LOT, Len, Spot, WIDE, floors};

/// The eye on the far pavement, from the avenue's middle.
const ACROSS: Len = floors(7) / 2;
const EYE: Len = floors(5) / 2;
/// Pixels a floor takes from there, face on.
const FLOOR: i32 = 20;
/// Pixels between two songs' names: a song has two floors.
pub const FLOOR_ROWS: i32 = 2 * FLOOR;
/// The row the chosen song's name stands on.
const CENTRE: i32 = 150;
/// A quarter turn, to the fronts; at rest it looks a little ahead, so that
/// the street and the next album show.
const TURN: Angle = 0x4000;
const AHEAD: Angle = 3_600;
/// How far back the eye stands to have the cover in the middle, resting.
const BACK: Len = 880;
/// The haze's reach on the street, and over the city.
const NEAR: i32 = 40_000;
const WIDE_VIEW: i32 = 104_000;

/// A front on an avenue: the avenue's lot, the front's along it, and
/// whether it is on the right-hand side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Door {
    pub avenue: i32,
    pub z: i32,
    pub right: bool,
}

impl Door {
    pub const fn spot(&self) -> Spot {
        (
            (self.avenue + if self.right { 1 } else { -1 }) as i16,
            self.z as i16,
        )
    }

    const fn side(&self) -> i32 {
        if self.right { 1 } else { -1 }
    }

    const fn middle(&self) -> Len {
        self.z * LOT + WIDE / 2
    }
}

/// What the ride is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    /// Over the city, before an avenue.
    Above(i32),
    /// Before a front.
    Street(Door),
    /// At song `at` of the `of` in a building.
    Floors { door: Door, at: i32, of: i32 },
    /// Before the album playing, close.
    Playing(Door),
    /// Flying up an avenue.
    Cruise(i32),
}

/// The height of the middle of song `at`'s name, of `of`: the first is on
/// top.
pub const fn height_of(at: i32, of: i32) -> Len {
    floors(FIRST + 1 + 2 * (of - 1 - at))
}

/// Floors an album of `songs` has.
pub const fn floors_for(songs: i32) -> i32 {
    FIRST + 2 * songs + 1
}

/// The row the middle of a name is on, with the eye at `cam`, face on.
pub const fn row_of_floor(cam: &Camera, at: i32, of: i32) -> i32 {
    cam.horizon - (height_of(at, of) - cam.y) * FLOOR / 256
}

/// A number that eases to a target through two stages, so that it neither
/// starts nor stops at once. 256ths of its unit.
#[derive(Clone, Copy, Debug, Default)]
struct Ease {
    lead: i32,
    at: i32,
}

impl Ease {
    const fn new(v: i32) -> Self {
        Ease {
            lead: v * 256,
            at: v * 256,
        }
    }

    /// `ms` on toward `to`, most of the way in `time` ms.
    fn step(&mut self, to: i32, ms: i32, time: i32) -> i32 {
        for _ in 0..ms.min(100) / 4 {
            let near = |from: i32, to: i32| {
                let d = i64::from(to) - i64::from(from);
                (i64::from(from) + d * 16 / i64::from(time)) as i32
            };
            self.lead = near(self.lead, to.saturating_mul(256));
            self.at = near(self.at, self.lead);
        }
        self.at >> 8
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Ride {
    x: Ease,
    y: Ease,
    z: Ease,
    yaw: Ease,
    horizon: Ease,
    reach: Ease,
    last: u32,
}

const fn centre(avenue: i32) -> Len {
    avenue * LOT + LOT / 2
}

impl Ride {
    pub const fn new(avenue: i32, now: u32) -> Self {
        Ride {
            x: Ease::new(centre(avenue)),
            y: Ease::new(floors(90)),
            z: Ease::new(-floors(110)),
            yaw: Ease::new(0),
            horizon: Ease::new(30),
            reach: Ease::new(WIDE_VIEW),
            last: now,
        }
    }

    /// Goes on to `now`: the camera, and whether it has still to move.
    pub fn go(&mut self, scene: Scene, now: u32) -> (Camera, bool) {
        let ms = now.wrapping_sub(self.last).min(100) as i32 & !3;
        self.last = self.last.wrapping_add(ms as u32);
        if now.wrapping_sub(self.last) > 100 {
            self.last = now;
        }
        let z = self.z.at >> 8;
        // The slow sway of someone who stands and looks.
        let sway = crate::sin(now as i32 * 7) >> 5;
        let street = |d: Door, x: Len, y: Len, z: Len, yaw: i32| {
            (
                d.avenue,
                centre(d.avenue) - d.side() * x,
                y,
                z,
                yaw,
                HORIZON,
                NEAR,
            )
        };
        let (avenue, x, y, to, yaw, horizon, reach) = match scene {
            Scene::Above(a) => (
                a,
                centre(a) + sway,
                floors(62),
                -floors(34),
                sway / 2,
                8,
                WIDE_VIEW,
            ),
            Scene::Street(d) => {
                // On the way back down the right-hand side, "ahead" is
                // toward the avenue's head.
                let to = d.middle() + d.side() * BACK;
                // The further there is to go, the more it looks ahead.
                let far = ((to - z).abs() - LOT / 2).clamp(0, 6 * LOT);
                let ahead = far * 256 / (6 * LOT);
                let turned = TURN - AHEAD - ahead * 11_000 / 256;
                let x = ACROSS - ahead * floors(2) / 256;
                // Up the left side it looks ahead; down the right, behind.
                let yaw = if d.right { 2 * TURN - turned } else { -turned };
                street(d, x, EYE, to, yaw + sway)
            }
            Scene::Floors { door, at, of } => {
                let y = height_of(at, of) - (HORIZON - CENTRE) * 256 / FLOOR;
                street(door, ACROSS, y, door.middle(), door.side() * TURN)
            }
            Scene::Playing(d) => {
                let yaw = d.side() * TURN + 900 + sway * 2;
                let to = d.middle() + d.side() * BACK / 4;
                street(d, ACROSS + floors(1) / 2, EYE, to, yaw)
            }
            // Down the middle at 2 floors a second, looking round slowly.
            Scene::Cruise(a) => {
                let yaw = crate::sin(now as i32) / 5;
                (a, centre(a), floors(3), z + floors(3), yaw, HORIZON, NEAR)
            }
        };
        let cruise = matches!(scene, Scene::Cruise(_));
        let far = matches!(scene, Scene::Above(_)) || self.reach.at >> 8 > NEAR + 6_000;
        let slow = if far { 560 } else { 320 };
        let cam = Camera {
            x: self.x.step(x, ms, if far { 480 } else { 380 }),
            y: self.y.step(y, ms, if far { 560 } else { 260 }),
            z: self.z.step(
                to,
                ms,
                if cruise {
                    1_500
                } else if far {
                    620
                } else {
                    300
                },
            ),
            yaw: self.yaw.step(
                yaw,
                ms,
                if cruise {
                    1_400
                } else if far {
                    700
                } else {
                    320
                },
            ),
            horizon: self.horizon.step(horizon, ms, slow),
            reach: self.reach.step(reach, ms, slow),
            avenue,
        };
        (cam, (z - to).abs() > 8 || (self.y.at >> 8) != y)
    }
}
