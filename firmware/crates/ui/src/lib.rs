//! The interface: a small retained widget model over an RGB565
//! framebuffer, an input model, and the screens that turn the app state
//! into widgets.
//!
//! Per frame: feed key and wheel events to [`Ui::raw`] and call
//! [`Ui::tick`], apply the [`Command`]s they return, then [`screens::build`]
//! a [`Scene`], ask [`Retained::update`] what changed and [`render`] that
//! damage into the framebuffer (whole or one band at a time).

#![no_std]

pub mod gfx;
pub mod input;
pub mod jump;
#[cfg(feature = "city")]
pub mod rooms;
pub mod scene;
pub mod screens;
pub mod shelf;
pub mod state;
pub mod text;
pub mod ui;

pub use gfx::{Band, Canvas, Damage, Framebuffer, HEIGHT, Rect, WIDTH};
pub use input::{Button, Gestures, Input, LONG_PRESS_MS, Raw};
pub use neo_ui_assets::{Assets, BLOB_LEN, CITY_BLOB_LEN};
pub use scene::{Retained, Scene, render};
pub use state::{AppState, Command};
pub use text::{Fonts, GlyphSource, StockFont};
pub use ui::{Screen, Ui};
