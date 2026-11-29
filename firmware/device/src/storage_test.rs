//! The microSD card for the hardware test: at boot, and whenever a card
//! goes in, it opens the card, mounts its volume and writes the root
//! directory into [`Listing`], a RAM buffer the boot emulation reads (and a
//! debugger can, on hardware). A card taken out is powered off.

use core::cell::UnsafeCell;
use core::fmt::Write;

use neo_fs::Volume;
use neo_hal::Bus;
use neo_hal::card::{self, Detect, Drive, SdCard};
use neo_hal::clock::MicroDelay;
use neo_hal::mmc::Source;

const TEXT: usize = 4096;

/// The buffer's tag, written at boot so a reader can find it in RAM.
pub const MAGIC: [u8; 8] = *b"NEOLIST1";

/// What the listing holds.
#[derive(Clone, Copy)]
#[repr(u32)]
enum State {
    Empty = 0,
    Listed = 1,
    /// The card did not open; `code` is the driver error.
    CardFailed = 2,
    /// The card opened but no volume mounted or listed; `code` is the
    /// file system error.
    VolumeFailed = 3,
}

/// `text` holds one line per root entry: `D name` for a directory,
/// `F name size` for a file, in directory order.
#[repr(C)]
struct Listing {
    magic: [u8; 8],
    state: u32,
    code: u32,
    length: u32,
    entries: u32,
    text: [u8; TEXT],
}

struct Shared(UnsafeCell<Listing>);

// SAFETY: only `Storage`, made once in `run`, touches the listing.
unsafe impl Sync for Shared {}

/// All zero, so it lives in .bss.
static LISTING: Shared = Shared(UnsafeCell::new(Listing {
    magic: [0; 8],
    state: 0,
    code: 0,
    length: 0,
    entries: 0,
    text: [0; TEXT],
}));

/// Appends to the listing's text, dropping what does not fit.
struct Text<'a>(&'a mut Listing);

impl Write for Text<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let at = self.0.length as usize;
        let n = s.len().min(TEXT - at);
        self.0.text[at..at + n].copy_from_slice(&s.as_bytes()[..n]);
        self.0.length += n as u32;
        Ok(())
    }
}

pub struct Storage {
    listing: &'static mut Listing,
    card: Option<SdCard>,
    detect: Detect,
    source: Source,
}

impl Storage {
    /// Call once: it takes the listing. Lists the card if one is in.
    pub fn start(bus: &mut impl MicroDelay, source: Source) -> Self {
        // SAFETY: called once from `run`, so this is the only reference.
        let listing = unsafe { &mut *LISTING.0.get() };
        listing.magic = MAGIC;
        let mut storage = Self {
            listing,
            card: None,
            detect: Detect::new(card::present(bus)),
            source,
        };
        if storage.detect.present() {
            storage.insert(bus);
        }
        storage
    }

    /// Follows card detect: lists a card that went in, powers off one that
    /// came out.
    pub fn poll(&mut self, bus: &mut impl MicroDelay, elapsed_ms: u32) {
        match self.detect.update(card::present(bus), elapsed_ms) {
            Some(true) => self.insert(bus),
            Some(false) => self.remove(bus),
            None => {}
        }
    }

    fn set(&mut self, state: State, code: u32) {
        self.listing.state = state as u32;
        self.listing.code = code;
    }

    fn remove(&mut self, bus: &mut impl Bus) {
        if let Some(card) = self.card.take() {
            card.close(bus);
        }
        self.listing.length = 0;
        self.listing.entries = 0;
        self.set(State::Empty, 0);
    }

    fn insert(&mut self, bus: &mut impl MicroDelay) {
        self.remove(bus);
        match SdCard::open(bus, self.source) {
            Ok(sd) => {
                self.card = Some(sd);
                match self.list(bus, sd) {
                    Ok(()) => self.set(State::Listed, 0),
                    Err(code) => self.set(State::VolumeFailed, code),
                }
            }
            Err(error) => self.set(State::CardFailed, error_code(error)),
        }
    }

    fn list(&mut self, bus: &mut impl Bus, sd: SdCard) -> Result<(), u32> {
        let drive = Drive { bus, card: sd.0 };
        let mut volume = Volume::mount(drive).map_err(fs_code)?;
        let mut cursor = volume.root().cursor();
        while let Some(entry) = volume.next_entry(&mut cursor).map_err(fs_code)? {
            let mut text = Text(self.listing);
            let _ = if entry.is_dir() {
                writeln!(text, "D {}", entry.name())
            } else {
                writeln!(text, "F {} {}", entry.name(), entry.size())
            };
            self.listing.entries += 1;
        }
        Ok(())
    }
}

fn error_code(error: neo_hal::mmc::Error) -> u32 {
    use neo_hal::mmc::Error::*;
    match error {
        NoCard => 1,
        Timeout => 2,
        Crc => 3,
        Data(_) => 4,
        Busy => 5,
        Card(_) => 6,
        Locked => 7,
        Range => 8,
    }
}

fn fs_code(error: neo_fs::Error<neo_hal::mmc::Error>) -> u32 {
    use neo_fs::Error::*;
    match error {
        Device(error) => 0x100 | error_code(error),
        NoFilesystem => 1,
        Corrupt => 2,
        NotFound => 3,
        NotADirectory => 4,
        NotAFile => 5,
    }
}
