#![no_main]
//! A fuzzed playlist against a small library: every stat answers by a
//! hash of the path, so resolution takes both outcomes, and the suffix
//! stage searches eight files.
use libfuzzer_sys::fuzz_target;
use neo_playlist::{Entry, Library, ReadError};

struct Lib<'a>(&'a [u8]);

const FILES: [&str; 8] = [
    "/MUSIC/A.FLAC", "/Music/b/c.mp3", "/x/y/z/Ünï.ogg", "/a",
    "/MUSIC/Album/01 Track.m4a", "/../.", "/MUSIC/A.FLAC/", "/LONG/"
];

impl Library for Lib<'_> {
    type Id = u32;
    type File = ();
    fn open(&mut self, path: &str) -> Option<()> {
        path.ends_with(".m3u").then_some(())
    }
    fn size(&mut self, _: &()) -> u64 {
        self.0.len() as u64
    }
    fn read(&mut self, _: &mut (), offset: u64, buf: &mut [u8]) -> Result<usize, ReadError> {
        let at = usize::try_from(offset).unwrap_or(usize::MAX).min(self.0.len());
        let n = buf.len().min(self.0.len() - at);
        buf[..n].copy_from_slice(&self.0[at..at + n]);
        Ok(n)
    }
    fn close(&mut self, _: ()) {}
    fn stat(&mut self, path: &str) -> Option<Entry<u32>> {
        let h = path.bytes().fold(7u32, |h, b| h.wrapping_mul(31) ^ u32::from(b.to_ascii_lowercase()));
        (h % 3 != 0).then_some(Entry { id: h, is_dir: h % 7 == 0 })
    }
    fn library_len(&mut self) -> u32 {
        FILES.len() as u32
    }
    fn library_file(&mut self, n: u32, out: &mut [u8]) -> Option<(usize, Entry<u32>)> {
        let f = FILES.get(n as usize)?.as_bytes();
        let len = f.len().min(out.len());
        out[..len].copy_from_slice(&f[..len]);
        Some((len, Entry { id: n, is_dir: false }))
    }
}

fuzz_target!(|data: &[u8]| {
    let mut count = 0u32;
    let _ = neo_playlist::import(&mut Lib(data), "/MUSIC/Lists/a.m3u", |_| {
        count += 1;
        count < 5_000
    });
});
