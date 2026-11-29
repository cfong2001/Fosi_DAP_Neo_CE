//! The stock update path at boot: an `RKNANOFW.IMG` or `DP3_Vnnn.IMG` in the
//! root of DAP Sys is installed by stock module 8, as Fosi documents and as
//! stock's boot did before this firmware replaced its module 0
//! (crates/update, analysis/boot_slots.md). With no file this returns
//! having written nothing. A file that fails the checks, or that fw1
//! already holds, is named on the screen for a few seconds and boot goes
//! on, again with nothing written.
//! Once module 8 runs, boot never goes on: it owns stock's RAM, and the
//! player restarts on the new image or stops with a message.

use neo_fs::Volume;
use neo_hal::Bus;
use neo_hal::card::{Drive, FirmwareArea, Internal};
use neo_hal::mmc::Source;
use neo_hal::package::{self, Device3, Module};
use neo_hal::panel::{Panel, WIDTH};
use neo_hal::{text, watchdog};
use neo_hal_regs::mmio;
use neo_update::check::{self, Reject};
use neo_update::dap_sys::{self, Found};
use neo_update::layout::Layout;
use neo_update::stock::{self, CODE_LEN, Imports};

use crate::board::Board;

unsafe extern "C" {
    static __code_start: u8;
    static __code_end: u8;
}

const INK: u16 = 0xFFFF;
const GROUND: u16 = 0;
const BAR: u16 = 0x07E0;
const ROW: u16 = 16;
const BAR_Y: u16 = 7 * ROW;
const BAR_HEIGHT: u16 = 12;
/// How long a refused file's message stays before boot goes on.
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

/// Looks for an update file and installs it. Returns only if there was
/// none or it was refused; the screen is clear again then.
#[inline(never)]
pub fn run(mut bus: Board, source: Source, panel: &Panel) {
    let Ok(internal) = Internal::open(&mut bus, source) else {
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
    say(panel, &mut bus, 0, "Firmware update");
    let mut name = [0u8; 12];
    say(panel, &mut bus, 1, file_name(&found.name, &mut name));
    let mut slots = FirmwareArea::new(internal, bus, layout.firmware);
    let refused = match prepare(&mut volume, &found, &layout, &mut slots, emmc) {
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
    emmc: Drive<Board>,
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

    let mut dev = Device3(emmc);
    let booted = package::find_booted(&mut dev, running_code()).map_err(|_| Refused::Installer)?;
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
    // SAFETY: nothing after this returns to the player, so the stock RAM
    // module 8 takes over (see `stock::install`) holds nothing still needed;
    // interrupts have been off since reset.
    let result = unsafe { stock::install(code, found.version, install.fw2, &mut imports) };
    if result == 0 {
        say(panel, &mut bus, 3, "Installed. Restarting.");
        watchdog::reset_soon(&mut bus);
    } else {
        say(panel, &mut bus, 3, "Install failed.");
        say(panel, &mut bus, 4, "Power off and on again.");
    }
    loop {
        mmio::wait_for_interrupt();
    }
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

/// Module 0's code as module 1 copied it to 0x03050000.
fn running_code() -> &'static [u8] {
    let start = &raw const __code_start;
    let end = &raw const __code_end;
    // SAFETY: the linker script puts both symbols at the ends of .code,
    // which is loaded before reset and never written.
    unsafe { core::slice::from_raw_parts(start, end as usize - start as usize) }
}
