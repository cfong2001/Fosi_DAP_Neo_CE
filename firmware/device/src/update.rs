//! The stock update path at boot: an `RKNANOFW.IMG` or `DP3_Vnnn.IMG` in the
//! root of DAP Sys is installed by stock module 8, as Fosi documents and as
//! stock's boot did before this firmware replaced its module 0
//! (crates/update, ref/analysis/boot_slots.md). With no file this returns
//! having written nothing. A file that fails the checks, or that fw1
//! already holds, is named on the screen for a few seconds and boot goes
//! on, again with nothing written.
//! Once module 8 runs, boot never goes on: it owns stock's RAM, and the
//! player restarts on the new image or stops with a message.
//!
//! Before it looks for a file it shows, once, why the player last
//! restarted, if the guard left a note (`crate::guard`).
//!
//! All of it is an overlay (`crate::overlay`): it runs once at boot, so
//! none of it needs to stay in module 0. What opens the card shares the
//! overlay, as both mount a volume.

use neo_fs::Volume;
use neo_hal::Bus;
use neo_hal::card::{Drive, FirmwareArea, Internal};
use neo_hal::package::{Device3, Module, Package};
use neo_hal::panel::{Panel, WIDTH};
use neo_hal::{backlight, text, watchdog};
use neo_hal_regs::mmio;
use neo_playback::settings::Look;
use neo_update::check::{self, Reject};
use neo_update::dap_sys::{self, Found};
use neo_update::layout::Layout;
use neo_update::stock::{self, CODE_LEN, Imports};

use crate::board::Board;
use crate::guard::{self, Kind, Reason};
use crate::library::Library;
use crate::programs::Emmc;

/// The entry points of the update path and of the card's opening.
pub struct Table {
    pub run: fn(Board, &Panel, &(Device3<Emmc>, Package)),
    /// [`Library::mount`], once at boot.
    pub mount: fn(&mut Library),
    /// [`Library::follow_card`].
    pub follow_card: fn(&mut Library, bool),
}

crate::overlay! {
    /// The update path, run once at boot, and the card's opening.
    pub static OVERLAY: Table = "update", Table {
        run,
        mount: Library::mount,
        follow_card: Library::follow_card,
    };
}

const INK: u16 = 0xFFFF;
const GROUND: u16 = 0;
const BAR: u16 = 0x07E0;
const ROW: u16 = 16;
const BAR_Y: u16 = 7 * ROW;
const BAR_HEIGHT: u16 = 12;
/// How long a refused file's message, or the reason for a restart, stays
/// before boot goes on.
const REFUSED_MS: u32 = 3000;
/// Module 21 waits this long before it loads module 8 (0x0307d376).
const SETTLE_MS: u32 = 200;
/// Module 8's record in DP3_V137, which the linked code assumes.
const RECORD: (u32, u32, u32, u32, u32) = (
    stock::CODE_AT,
    CODE_LEN as u32,
    0,
    stock::BSS_AT,
    stock::BSS_LEN,
);

/// Why a file found on DAP Sys was not installed.
enum Refused {
    Check(Reject),
    /// fw1 already holds the file's image (stock would install it again).
    Installed,
    /// DAP Sys or the booted package could not be read.
    Read,
    /// The booted package holds no module 8 this firmware can run.
    Installer,
}

impl Refused {
    fn lines(&self) -> [&'static str; 2] {
        match self {
            Refused::Installed => ["Update already installed.", "Remove the file from DAP Sys."],
            other => ["Not installed:", other.reason()],
        }
    }

    fn reason(&self) -> &'static str {
        match self {
            Refused::Installed => "already installed",
            Refused::Check(Reject::Magic) => "not a firmware image",
            Refused::Check(Reject::Mirror) => "its header copy differs",
            Refused::Check(Reject::Unaligned) => "header copy off a sector",
            Refused::Check(Reject::Short) => "the file is cut short",
            Refused::Check(Reject::TooLarge) => "too large for a slot",
            Refused::Read => "a read failed",
            Refused::Installer => "no stock installer",
        }
    }
}

/// Looks for an update file and installs it with module 8 from `booted`,
/// the package this image booted from. Returns only if there was none or
/// it was refused; the screen is clear again then.
fn run(mut bus: Board, panel: &Panel, booted: &(Device3<Emmc>, Package)) {
    if let Some(reason) = guard::take() {
        show_restart(panel, &mut bus, &reason);
    }
    let Ok(internal) = Internal::open(&mut bus) else {
        return;
    };
    let mut emmc = Drive {
        bus,
        card: internal.0,
    };
    let Ok(Some(layout)) = Layout::scan(&mut emmc, internal.0.blocks) else {
        return;
    };
    let Ok(mut volume) = Volume::mount_at(emmc, layout.dap_sys()) else {
        return;
    };
    let Ok(Some(found)) = dap_sys::find(&mut volume) else {
        return;
    };
    // Boot keeps the backlight dark until the main loop: light it now.
    backlight::show(
        &mut bus,
        crate::view::low_percent(Look::default().brightness),
    );
    say(panel, &mut bus, 0, "Firmware update");
    let mut name = [0u8; 12];
    say(panel, &mut bus, 1, file_name(&found.name, &mut name));
    let mut slots = FirmwareArea::new(internal, bus, layout.firmware);
    let refused = match prepare(&mut volume, &found, &layout, &mut slots, booted) {
        Ok((code, install)) => install_with(panel, bus, volume, slots, &code, &found, install),
        Err(refused) => refused,
    };
    let [first, second] = refused.lines();
    say(panel, &mut bus, 3, first);
    say(panel, &mut bus, 4, second);
    bus.delay_ms(REFUSED_MS);
    panel.fill(&mut bus, 0, 0, WIDTH, 6 * ROW, GROUND);
}

/// The checks module 8 makes before its first write and the ones it lacks,
/// whether fw1 already holds the file, then module 8 from the booted
/// package, linked. Not inlined, so its buffers are off the stack while
/// module 8 runs.
#[inline(never)]
fn prepare(
    volume: &mut Volume<Drive<Board>>,
    found: &Found,
    layout: &Layout,
    slots: &mut FirmwareArea<Board>,
    (dev, booted): &(Device3<Emmc>, Package),
) -> Result<([u8; CODE_LEN], check::Install), Refused> {
    let mut file = volume.open_file(&found.entry).map_err(|_| Refused::Read)?;
    let mut header = [0u8; 512];
    let mut mirror = [0u8; 512];
    volume
        .read(&mut file, &mut header)
        .map_err(|_| Refused::Read)?;
    file.seek(u64::from(check::mirror_at(&header)));
    volume
        .read(&mut file, &mut mirror)
        .map_err(|_| Refused::Read)?;
    let install = check::check(&header, &mirror, file.size(), layout).map_err(Refused::Check)?;
    if check::installed(volume, &found.entry, slots, &install).map_err(|_| Refused::Read)? {
        return Err(Refused::Installed);
    }

    let mut dev = dev.clone();
    let record = booted
        .module(&mut dev, stock::MODULE)
        .map_err(|_| Refused::Read)?;
    let Some(
        module @ Module {
            code_exec,
            code_len,
            data_len,
            bss_exec,
            bss_len,
            ..
        },
    ) = record
    else {
        return Err(Refused::Installer);
    };
    if (code_exec, code_len, data_len, bss_exec, bss_len) != RECORD {
        return Err(Refused::Installer);
    }
    let segment = booted.code(&module).ok_or(Refused::Installer)?;
    let mut code = [0u8; CODE_LEN];
    dev.read(segment.start, &mut code)
        .map_err(|_| Refused::Read)?;
    stock::link(&mut code, stock::address).map_err(|_| Refused::Installer)?;
    Ok((code, install))
}

/// Runs module 8 with a progress bar. Never returns once it ran: on
/// success the watchdog restarts the player, as stock's update applet
/// does (module 21 0x0307d434), and on failure the message stays.
fn install_with(
    panel: &Panel,
    mut bus: Board,
    volume: Volume<Drive<Board>>,
    slots: FirmwareArea<Board>,
    code: &[u8; CODE_LEN],
    found: &Found,
    install: check::Install,
) -> ! {
    say(panel, &mut bus, 3, "Installing. Keep it on.");
    // Both slots, and the 16-sector chunk that blanks each header first.
    let total = 2 * (install.len / 512 + 16);
    let mut drawn = 0;
    let mut pen = bus;
    let mut progress = move |written: u32| {
        let width = (u32::from(WIDTH) * written.min(total) / total) as u16;
        if width > drawn {
            panel.fill(&mut pen, drawn, BAR_Y, width - drawn, BAR_HEIGHT, BAR);
            drawn = width;
        }
    };
    progress(0);
    bus.delay_ms(SETTLE_MS);
    let mut imports = Imports::new(volume, slots, progress);
    // Module 8 takes over RAM the handlers use: no interrupt from here.
    mmio::disable_interrupts();
    // SAFETY: nothing after this returns to the player, so the stock RAM
    // module 8 takes over (see `stock::install`) holds nothing still needed;
    // interrupts are off.
    let result = unsafe { stock::install(code, found.version, install.fw2, &mut imports) };
    if result == 0 {
        say(panel, &mut bus, 3, "Installed. Restarting.");
        // Sleep in first, so the next boot resets the panel in sleep-in
        // mode, as `Panel::start`'s short waits need. The install took far
        // longer than the 240 ms sleep in must follow sleep out by.
        panel.sleep(&mut bus);
        watchdog::reset_soon(&mut bus);
    } else {
        say(panel, &mut bus, 3, "Install failed.");
        say(panel, &mut bus, 4, "Power off and on again.");
    }
    loop {
        mmio::wait_for_interrupt();
    }
}

/// Why the player restarted, on the top two rows, for [`REFUSED_MS`].
fn show_restart(panel: &Panel, bus: &mut Board, reason: &Reason) {
    backlight::show(bus, crate::view::low_percent(Look::default().brightness));
    say(panel, bus, 0, "Restarted after a problem:");
    let mut line = [0u8; 32];
    say(panel, bus, 1, describe(reason, &mut line));
    bus.delay_ms(REFUSED_MS);
    panel.fill(bus, 0, 0, WIDTH, 2 * ROW, GROUND);
}

/// One line of at most 30 characters: what happened and, for a hang in
/// one context or a fault, where (the pc in hex) and in which context
/// (its exception number: 0 the thread, 25 the engine).
fn describe<'a>(reason: &Reason, out: &'a mut [u8; 32]) -> &'a str {
    let (what, place) = match reason.kind {
        Kind::Stuck => ("stuck at ", true),
        Kind::Engine => ("player engine stopped", false),
        Kind::Core1 => ("decoder core stopped", false),
        Kind::Fault => ("fault at ", true),
        Kind::Panic => ("failed check at ", true),
    };
    let mut n = what.len();
    out[..n].copy_from_slice(what.as_bytes());
    if place {
        for shift in (0..8).rev() {
            out[n] = b"0123456789abcdef"[(reason.pc >> (4 * shift) & 0xF) as usize];
            n += 1;
        }
        out[n..n + 4].copy_from_slice(b" in ");
        n += 4;
        let context = reason.context;
        for (digit, show) in [
            (context / 100, context >= 100),
            (context / 10 % 10, context >= 10),
            (context % 10, true),
        ] {
            if show {
                out[n] = b'0' + digit;
                n += 1;
            }
        }
    }
    core::str::from_utf8(&out[..n]).unwrap_or("?")
}

fn say(panel: &Panel, bus: &mut impl Bus, row: u16, line: &str) {
    text::line(panel, bus, 0, row * ROW, text::COLUMNS, line, (INK, GROUND));
}

/// `NAME    EXT` as `NAME.EXT`.
fn file_name<'a>(short: &[u8; 11], out: &'a mut [u8; 12]) -> &'a str {
    let base = short[..8].iter().take_while(|&&b| b != b' ').count();
    out[..base].copy_from_slice(&short[..base]);
    out[base] = b'.';
    out[base + 1..base + 4].copy_from_slice(&short[8..]);
    core::str::from_utf8(&out[..base + 4]).unwrap_or("?")
}
