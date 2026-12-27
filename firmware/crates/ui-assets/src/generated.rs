//! Written by tools/gen_ui_assets.py; do not edit. Sources, by SHA-256:
//! release/DP3_V137_CE.img 175d4aff14407d7ddab3733fe7a57e25801d2082ca34ce0335af5d813d5f2c87
//! DP3_V137.img fcc1cd3e35b46f1f8dbcb8da39fcc5eb3f1d469cdfade5e9c6ea3bd71ac6deef
//! docs/fonts/Barlow-SemiBold.ttf 86577cb32f8abe3673db53ca0f4221e6856751a4f6730c867e00f720f8bb1fc5
//! Rendered with Pillow 13.0.0.

use crate::{Icon, Metrics};

/// Barlow SemiBold 12 px: 325 glyphs, 9458 bytes of coverage.
pub const SMALL: Metrics = Metrics { ascent: 12, line_height: 15 };

/// Barlow SemiBold 16 px: 325 glyphs, 13619 bytes of coverage.
pub const BODY: Metrics = Metrics { ascent: 16, line_height: 20 };

/// Barlow SemiBold 34 px: 15 glyphs, 2199 bytes of coverage.
pub const LARGE: Metrics = Metrics { ascent: 34, line_height: 41 };

/// Barlow SemiBold 22 px: 44 glyphs, 3648 bytes of coverage.
pub const TITLE: Metrics = Metrics { ascent: 22, line_height: 27 };

/// Resource 155 (CE), 11x22.
pub const CHEV_LEFT: Icon = Icon { width: 11, height: 22, offset: 0 };
/// Resource 155 (CE), 17x20.
pub const PREV: Icon = Icon { width: 17, height: 20, offset: 132 };
/// Resource 155 (CE), 17x20.
pub const NEXT: Icon = Icon { width: 17, height: 20, offset: 312 };
/// Resource 155 (CE), 11x22.
pub const CHEV_RIGHT: Icon = Icon { width: 11, height: 22, offset: 492 };
/// Resource 169 (CE), 13x20.
pub const PLAY: Icon = Icon { width: 13, height: 20, offset: 624 };
/// Resource 168 (CE), 13x20.
pub const PAUSE: Icon = Icon { width: 13, height: 20, offset: 764 };
/// Resource 286 (stock), 16x14.
pub const REPEAT: Icon = Icon { width: 16, height: 14, offset: 904 };
/// Resource 287 (stock), 18x14.
pub const REPEAT_ARROWS: Icon = Icon { width: 18, height: 14, offset: 1016 };
/// Resource 288 (stock), 16x14.
pub const REPEAT_ONE: Icon = Icon { width: 16, height: 14, offset: 1142 };
/// Resource 289 (stock), 17x14.
pub const SHUFFLE: Icon = Icon { width: 17, height: 14, offset: 1254 };
/// Resource 39 (CE), 11x15.
pub const HOLD: Icon = Icon { width: 11, height: 15, offset: 1380 };
/// Resource 262 (CE), 17x14.
pub const HEADPHONES: Icon = Icon { width: 17, height: 14, offset: 1470 };
/// Resource 266 (CE), 16x16.
pub const SLEEP: Icon = Icon { width: 16, height: 16, offset: 1596 };
/// Resource 283 (stock), 10x16.
pub const BLUETOOTH: Icon = Icon { width: 10, height: 16, offset: 1724 };
/// Resource 264 (CE), 10x16.
pub const CARD: Icon = Icon { width: 10, height: 16, offset: 1804 };
/// Resource 130 (stock), 6x12.
pub const CHEVRON: Icon = Icon { width: 6, height: 12, offset: 1884 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_NOW: Icon = Icon { width: 12, height: 12, offset: 1920 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_MUSIC: Icon = Icon { width: 12, height: 12, offset: 1992 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_LISTS: Icon = Icon { width: 12, height: 12, offset: 2064 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_QUEUE: Icon = Icon { width: 12, height: 12, offset: 2136 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_EQ: Icon = Icon { width: 12, height: 12, offset: 2208 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_SETTINGS: Icon = Icon { width: 12, height: 12, offset: 2280 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_HEART: Icon = Icon { width: 12, height: 12, offset: 2352 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_RECENT: Icon = Icon { width: 12, height: 12, offset: 2424 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_MOST: Icon = Icon { width: 12, height: 12, offset: 2496 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_ARTIST: Icon = Icon { width: 12, height: 12, offset: 2568 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_ALBUM: Icon = Icon { width: 12, height: 12, offset: 2640 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_GENRE: Icon = Icon { width: 12, height: 12, offset: 2712 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_FOLDER: Icon = Icon { width: 12, height: 12, offset: 2784 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_SHUFFLE: Icon = Icon { width: 12, height: 12, offset: 2856 };
/// Drawn by tools/gen_ui_assets.py, 12x12.
pub const TILE_ADD: Icon = Icon { width: 12, height: 12, offset: 2928 };
/// Drawn by tools/gen_ui_assets.py, 7x12.
pub const BACK: Icon = Icon { width: 7, height: 12, offset: 3000 };
/// Drawn by tools/gen_ui_assets.py, 22x22.
pub const SHADOW_CORNER: Icon = Icon { width: 22, height: 22, offset: 3048 };
/// Drawn by tools/gen_ui_assets.py, 12x1.
pub const SHADOW_EDGE: Icon = Icon { width: 12, height: 1, offset: 3290 };

/// The cover shadow's reach past the cover, its drop, and the cover's
/// corner radius it was drawn for.
pub const SHADOW: u8 = 12;
pub const SHADOW_DROP: u8 = 4;
pub const SHADOW_RADIUS: u8 = 10;
/// Bytes of the blob, for the room the device keeps for it.
pub const BLOB_LEN: usize = 39416;
/// And of the one the city has.
pub const CITY_BLOB_LEN: usize = 41176;
