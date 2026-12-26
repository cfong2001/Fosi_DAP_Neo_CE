#![no_main]
//! A fuzzed card image: mount it, walk every directory to a bounded depth,
//! read the start of each file and look up a few paths. Blocks past the
//! image read as zeros, as an erased card would.
use libfuzzer_sys::fuzz_target;
use neo_fs::{BlockDevice, Volume};

struct Image<'a>(&'a [u8]);

impl BlockDevice for Image<'_> {
    type Error = ();
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        buf.fill(0);
        let at = lba.checked_mul(512).ok_or(())?;
        if let Ok(at) = usize::try_from(at) {
            if at < self.0.len() {
                let n = buf.len().min(self.0.len() - at);
                buf[..n].copy_from_slice(&self.0[at..at + n]);
            }
        }
        Ok(())
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(mut vol) = Volume::mount(Image(data)) else { return };
    let mut stack = vec![(vol.root(), 0u8)];
    let mut budget = 2_000u32;
    let mut buf = [0u8; 1024];
    while let Some((dir, depth)) = stack.pop() {
        let mut cursor = dir.cursor();
        while let Ok(Some(entry)) = vol.next_entry(&mut cursor) {
            budget = match budget.checked_sub(1) {
                Some(b) => b,
                None => return,
            };
            let _ = entry.name().chars().count();
            if entry.is_dir() {
                if depth < 6 {
                    if let Ok(d) = vol.open_dir(&entry) {
                        stack.push((d, depth + 1));
                    }
                }
            } else if let Ok(mut f) = vol.open_file(&entry) {
                let _ = vol.read(&mut f, &mut buf);
                f.seek(f.size() / 2);
                let _ = vol.read(&mut f, &mut buf);
            }
        }
    }
    for p in ["/NEOCE.CFG", "/MUSIC/A/B.FLAC", "/./x/../y"] {
        let _ = vol.stat(p);
    }
});
