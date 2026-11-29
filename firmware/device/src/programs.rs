//! The core-1 programs, read from the firmware package this image booted
//! from on the internal eMMC (crates/hal/src/package.rs).

use neo_hal::card::{Drive, Internal};
use neo_hal::mmc::Source;
use neo_hal::package::{self, Device3, Image, Programs};
use neo_link::Codec;
use neo_playback::Images;

use crate::board::Board;

unsafe extern "C" {
    static __code_start: u8;
    static __code_end: u8;
}

type Emmc = Drive<Board>;

/// Why no program can be loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// The eMMC did not open.
    Emmc,
    /// No package on it holds the running module 0.
    Package,
    /// A read failed while scanning the package.
    Read,
}

pub struct Store {
    found: Result<(Device3<Emmc>, Programs), Missing>,
}

/// Module 0's code as module 1 copied it to 0x03050000.
fn running_code() -> &'static [u8] {
    let start = &raw const __code_start;
    let end = &raw const __code_end;
    // SAFETY: the linker script puts both symbols at the ends of .code,
    // which is loaded before reset and never written.
    unsafe { core::slice::from_raw_parts(start, end as usize - start as usize) }
}

impl Store {
    /// Not inlined, so the scan's temporaries leave the stack with it.
    #[inline(never)]
    pub fn open(mut bus: Board, source: Source) -> Self {
        let found = (|| {
            let emmc = Internal::open(&mut bus, source).map_err(|_| Missing::Emmc)?;
            let mut dev = Device3(Drive { bus, card: emmc.0 });
            let booted = package::find_booted(&mut dev, running_code()).map_err(|e| match e {
                package::Error::NotFound => Missing::Package,
                _ => Missing::Read,
            })?;
            let programs = Programs::scan(&mut dev, &booted).map_err(|_| Missing::Read)?;
            Ok((dev, programs))
        })();
        Self { found }
    }

    pub fn status(&self) -> Result<usize, Missing> {
        self.found
            .as_ref()
            .map(|(_, programs)| programs.found.iter().flatten().count())
            .map_err(|&e| e)
    }
}

impl Images for Store {
    type Image = Image<Emmc>;

    fn image(&mut self, codec: Codec) -> Option<Self::Image> {
        let (dev, programs) = self.found.as_ref().ok()?;
        let found = programs.carrying(codec)?;
        Some(Image {
            dev: dev.clone(),
            segment: found.segment,
        })
    }
}
