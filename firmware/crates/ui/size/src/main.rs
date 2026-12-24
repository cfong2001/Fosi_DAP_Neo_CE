//! Everything the device would link from neo-ui: input, every screen,
//! the retained diff and the renderer, kept live through `black_box`.

#![no_std]
#![no_main]

use core::hint::black_box;

use neo_ui::scene::{Retained, Scene, render};
use neo_ui::state::{
    AppState, Battery, BtAutoOff, BtView, Crossfeed, DacFilter, Entry, EntryKind, EqView, Folder, Ground,
    NowPlaying, PlayMode, PowerProfile, Settings,
};
use neo_ui::text::{Fonts, StockFont};
use neo_ui::{Band, Raw, Ui};

static ENTRIES: [Entry; 1] = [Entry {
    kind: EntryKind::Track,
    file_name: "a.flac",
    title: None,
    sub: None,
}];

static mut BAND: [u16; 240 * 40] = [0; 240 * 40];

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let state = AppState {
        clock: black_box(Some((9, 41))),
        date: None,
        battery: Some(Battery {
            percent: 50,
            charging: false,
        }),
        headphones: black_box(true),
        bluetooth: black_box(true),
        bt: BtView::OFF,
        library: Folder::whole("Music", 0, black_box(&ENTRIES)),
        queue: Folder::whole("Queue", 0, black_box(&ENTRIES)),
        shelf: false,
        playing: black_box(Some(NowPlaying {
            track: 1,
            file_name: "a.flac",
            title: None,
            artist: None,
            album: None,
            format: "FLAC",
            sample_rate: 44_100,
            bits: 16,
            bitrate_kbps: 900,
            size_bytes: 1,
            elapsed_ms: 1,
            duration_ms: 2,
            playing: true,
            cover: None,
            lyrics: None,
        })),
        settings: Settings {
            dac_filter: DacFilter::FastLowLatency,
            power: PowerProfile::High.values(),
            menu: Ground::Dark,
            player: Ground::Theater,
            focus: true,
            play_mode: PlayMode::All,
            bt_auto_off: BtAutoOff::Min5,
            lyrics: false,
            gain_high: false,
            balance: 0,
            crossfeed: Crossfeed::Off,
            clock_24h: true,
        },
        eq: black_box(EqView::EMPTY),
        playlists: black_box(&[]),
        favourites: Some(0),
        tags: Some([3, 4, 12, 2]),
        check: Default::default(),
    };
    let table: &[u8] = black_box(&[]);
    let stock = StockFont { table };
    // The blob comes from flash at run time on the device.
    let blob: &[u8] = black_box(&[]);
    let assets = neo_ui::text::Assets::parse(blob).ok();
    let fonts = Fonts {
        assets: assets.as_ref(),
        fallback: Some(&stock),
    };
    let mut ui = Ui::new(0);
    let mut retained = Retained::default();
    let mut scene = Scene::default();
    let mut now = 0;
    loop {
        now += 10;
        if let Some(cmd) = ui.raw(black_box(Raw::Wheel(1)), now, &state) {
            black_box(cmd);
        }
        if let Some(cmd) = ui.tick(now, &state) {
            black_box(cmd);
        }
        neo_ui::screens::build(&ui, &state, now, &fonts, &mut scene);
        let damage = retained.update(&scene);
        for top in (0..320).step_by(40) {
            // SAFETY: the only reference to BAND, on the one thread.
            let pixels = unsafe { &mut *core::ptr::addr_of_mut!(BAND) };
            render(&scene, &damage, &mut Band { top, pixels }, &fonts);
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
