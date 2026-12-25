//! The camera's way through the street: every place it goes is a target,
//! and it eases there, so a wheel turned fast is one long ride.

use crate::{ALL, Angle, Camera, FIRST, HORIZON, LOT, Len, WIDE, floors};

/// The eye on the far pavement, and its distance to the fronts.
const ACROSS: Len = floors(7) / 2;
const EYE: Len = floors(5) / 2;
/// Pixels a floor takes from there, face on.
const FLOOR: i32 = 20;
/// Pixels between two songs' names: a song has two floors.
pub const FLOOR_ROWS: i32 = 2 * FLOOR;
/// The row the chosen song's name stands on.
const CENTRE: i32 = 150;
/// Looking left at the fronts, and as it rests there: a little ahead, so
/// that the street and the next album show.
const LEFT: Angle = -0x4000;
const REST: Angle = LEFT + 3_600;
/// How far back the eye stands to have the cover in the middle, resting.
const BACK: Len = 880;

/// What the ride is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    /// Before album `0`.
    Street(i32),
    /// At song `at` of the `of` in album `album`.
    Floors { album: i32, at: i32, of: i32 },
    /// Before the album playing, close.
    Playing(i32),
    /// Riding on down the street while it plays.
    Cruise,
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
    HORIZON - (height_of(at, of) - cam.y) * FLOOR / 256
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
    last: u32,
}

/// Where album `i` is along the street: its front's middle.
const fn middle(i: i32) -> Len {
    i * LOT + WIDE / 2
}

impl Ride {
    pub const fn new(album: i32, now: u32) -> Self {
        Ride {
            x: Ease::new(ACROSS),
            y: Ease::new(EYE),
            z: Ease::new(middle(album) - BACK),
            yaw: Ease::new(REST),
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
        let (x, y, to, yaw) = match scene {
            Scene::Street(i) => {
                let to = middle(i) - BACK;
                // The further there is to go, the more it looks ahead.
                let far = ((to - z).abs() - LOT / 2).clamp(0, 6 * LOT);
                let ahead = far * 256 / (6 * LOT);
                let yaw = REST + ahead * 11_000 / 256 * if to < z { -1 } else { 1 };
                (ACROSS - ahead * floors(2) / 256, EYE, to, yaw + sway)
            }
            Scene::Floors { album, at, of } => {
                let y = height_of(at, of) - (HORIZON - CENTRE) * 256 / FLOOR;
                (ACROSS, y, middle(album), LEFT)
            }
            Scene::Playing(i) => (
                ACROSS + floors(1) / 2,
                EYE,
                middle(i) - BACK / 4,
                LEFT + 900 + sway * 2,
            ),
            // Down the middle at 2 floors a second, looking round slowly.
            Scene::Cruise => {
                let yaw = crate::sin(now as i32) / 5 - 1_500;
                (floors(1), floors(3), z + floors(3), yaw)
            }
        };
        let cam = Camera {
            x: self.x.step(x, ms, 420),
            y: self.y.step(y, ms, 260),
            z: self.z.step(to, ms, if scene == Scene::Cruise { 1_500 } else { 300 }),
            yaw: self.yaw.step(yaw, ms, if scene == Scene::Cruise { 1_400 } else { 320 }),
        };
        (cam, (self.z.at >> 8) != to || (self.y.at >> 8) != y)
    }

    /// The building whose windows show the music.
    pub fn playing(scene: Scene, album: i32) -> i32 {
        if scene == Scene::Cruise { ALL } else { 2 * album }
    }
}
