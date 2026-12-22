//! A page part way in is the page itself, moved: every pixel it covers is
//! the settled frame's, and nothing else is touched, at each place it can
//! stand on its way from any side.

use neo_ui::gfx::{Damage, Rect, fit_cover};
use neo_ui::scene::{Paint, Retained, Scene, render};
use neo_ui::state::Cover;
use neo_ui::text::{Fonts, StockFont};
use neo_ui::{Band, screens};
use neo_ui_sim::{PIXELS, Run, stock_font_table};

const NOT_DRAWN: u16 = 0xF81F;
const PAGES: [(&str, &str); 7] = [
    ("home", ""),
    ("settings", "wheel 5\npress ok"),
    ("folder", "wheel 1\npress ok\nwheel 3\npress ok"),
    ("equalizer", "wheel 4\npress ok\nwheel 2"),
    ("player", "focus off\nplay 0\npress ok"),
    (
        "lyrics",
        "focus off\nlrc 0 ember.lrc\nlyrics on\nplay 0\npress ok",
    ),
    (
        "lock",
        "play 1\nspectrum 255 200 150 100 50 25 12 0\npress power",
    ),
];

fn fitted<'a>(paint: Paint<'a>, (width, height, pixels): &'a (u16, u16, Vec<u16>)) -> Paint<'a> {
    match paint {
        Paint::Cover {
            cover,
            ground,
            radius,
            shadow,
        } => Paint::Cover {
            cover: Cover {
                width: *width,
                height: *height,
                pixels,
                fitted: Some(screens::ART),
                ..cover
            },
            ground,
            radius,
            shadow,
        },
        paint => paint,
    }
}

fn draw(scene: &Scene, area: Rect, fonts: &Fonts) -> Vec<u16> {
    let mut pixels = vec![NOT_DRAWN; PIXELS];
    let mut damage = Damage::default();
    damage.add(area);
    render(
        scene,
        &damage,
        &mut Band {
            top: 0,
            pixels: &mut pixels,
        },
        fonts,
    );
    pixels
}

#[test]
fn a_moving_page_is_the_page_moved() {
    let table = stock_font_table().unwrap();
    let stock = StockFont { table: &table };
    let assets = neo_ui_assets::Assets::parse(neo_ui_assets::BLOB).unwrap();
    let fonts = Fonts {
        assets: Some(&assets),
        fallback: Some(&stock),
    };
    for (name, script) in PAGES {
        let mut run = Run::new(fonts);
        for line in script.lines() {
            run.line(line).unwrap();
        }
        run.sim.prepare(run.ui.eq_shown());
        let state = run.sim.state();
        let mut still = Scene::default();
        screens::build(&run.ui, &state, run.now, &fonts, &mut still);
        // The cover as the device keeps it, scaled for its box once: one
        // that is not is drawn coarser on its way (`gfx::nearest_row`).
        let mut pixels = (0, 0, Vec::new());
        for node in still.nodes() {
            if let Paint::Cover { cover, .. } = node.paint {
                let mut p = cover.pixels.to_vec();
                p.resize(p.len().max(144 * 144), 0);
                let (w, h) = fit_cover(&mut p, cover.width, cover.height, screens::ART).unwrap();
                pixels = (w, h, p);
            }
        }
        let want = draw(&still, Rect::SCREEN, &fonts);
        // The dither repeats every 4 px, so the steps are of 4.
        let steps = (-59..60).map(|n| (4 * n, 0));
        for (dx, dy) in steps.chain((-79..80).map(|n| (0, 4 * n))) {
            let window = Rect::new(dx, dy, 240, 320).intersect(&Rect::SCREEN);
            let mut moved = Scene::default();
            moved.page(window, (dx, dy));
            moved.moving = true;
            for node in still.nodes() {
                moved.push(node.rect, fitted(node.paint, &pixels));
            }
            let got = draw(&moved, window, &fonts);
            for y in 0..320i16 {
                for x in 0..240i16 {
                    let at = |x: i16, y: i16| y as usize * 240 + x as usize;
                    let want = if window.contains(x, y) {
                        want[at(x - dx, y - dy)]
                    } else {
                        NOT_DRAWN
                    };
                    assert_eq!(
                        got[at(x, y)],
                        want,
                        "{name} moved ({dx}, {dy}) at ({x}, {y})"
                    );
                }
            }
        }
    }
}

/// The frame after the page came to rest draws the cover again, finely,
/// and nothing else.
#[test]
fn a_cover_is_drawn_finely_once_its_page_rests() {
    let table = stock_font_table().unwrap();
    let stock = StockFont { table: &table };
    let assets = neo_ui_assets::Assets::parse(neo_ui_assets::BLOB).unwrap();
    let fonts = Fonts {
        assets: Some(&assets),
        fallback: Some(&stock),
    };
    let mut run = Run::new(fonts);
    for line in ["focus off", "play 0", "press ok"] {
        run.line(line).unwrap();
    }
    run.sim.prepare(run.ui.eq_shown());
    let state = run.sim.state();
    let mut scene = Scene::default();
    screens::build(&run.ui, &state, run.now, &fonts, &mut scene);
    let mut retained = Retained::default();
    let mut pixels = vec![NOT_DRAWN; PIXELS];
    let mut frame = |scene: &Scene| {
        let damage = retained.update(scene);
        let mut band = Band {
            top: 0,
            pixels: &mut pixels,
        };
        render(scene, &damage, &mut band, &fonts);
        (damage, pixels.clone())
    };
    scene.moving = true;
    let (_, quick) = frame(&scene);
    scene.moving = false;
    let (damage, fine) = frame(&scene);
    let cover = scene
        .nodes()
        .find(|n| matches!(n.paint, Paint::Cover { .. }))
        .unwrap();
    assert_eq!(damage.rects(), [cover.shown]);
    assert_ne!(quick, fine);
    assert_eq!(fine, draw(&scene, Rect::SCREEN, &fonts));
    assert!(retained.update(&scene).is_empty());
}
