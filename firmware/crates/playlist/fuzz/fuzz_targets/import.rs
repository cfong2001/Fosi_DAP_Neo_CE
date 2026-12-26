//! Any bytes as a playlist: import must not panic, must account for every
//! entry, and must hand out text that lies within the playlist's lines.

#![no_main]

use libfuzzer_sys::fuzz_target;
use neo_playlist::{Entry, Library, ReadError, import};

const FILES: &[&str] = &[
    "/Music/Rock/Highway Star.mp3",
    "/Music/Pop/Björk - Hyperballad.flac",
    "/Music/Dup/Same Name.mp3",
    "/Music/Other/Same Name.mp3",
    "/a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p/q/r.mp3",
];

struct Fuzz<'a> {
    data: &'a [u8],
    fail_at: Option<u64>,
}

impl Library for Fuzz<'_> {
    type Id = usize;
    type File = ();

    fn open(&mut self, path: &str) -> Option<()> {
        (path == "/Playlists/x.m3u").then_some(())
    }
    fn size(&mut self, _: &()) -> u64 {
        self.data.len() as u64
    }
    fn read(&mut self, _: &mut (), offset: u64, buf: &mut [u8]) -> Result<usize, ReadError> {
        if self.fail_at.is_some_and(|at| offset >= at) {
            return Err(ReadError);
        }
        let start = (offset as usize).min(self.data.len());
        let n = buf.len().min(self.data.len() - start);
        buf[..n].copy_from_slice(&self.data[start..start + n]);
        Ok(n)
    }
    fn close(&mut self, _: ()) {}
    fn stat(&mut self, path: &str) -> Option<Entry<usize>> {
        let id = FILES.iter().position(|f| f.eq_ignore_ascii_case(path))?;
        Some(Entry { id, is_dir: false })
    }
    fn library_len(&mut self) -> u32 {
        FILES.len() as u32
    }
    fn library_file(&mut self, n: u32, out: &mut [u8]) -> Option<(usize, Entry<usize>)> {
        let path = FILES.get(n as usize)?.as_bytes();
        out.get_mut(..path.len())?.copy_from_slice(path);
        Some((path.len(), Entry { id: n as usize, is_dir: false }))
    }
}

fuzz_target!(|input: &[u8]| {
    let (fail_at, data) = match input.split_first() {
        Some((&flag, rest)) if flag & 1 == 1 => (Some(u64::from(flag) * 7), rest),
        Some((_, rest)) => (None, rest),
        None => (None, input),
    };
    let mut library = Fuzz { data, fail_at };
    let mut tracks = 0u32;
    let result = import(&mut library, "/Playlists/x.m3u", |track| {
        assert!(track.id < FILES.len());
        assert!(track.title.len() <= neo_playlist::LINE_CAP);
        tracks += 1;
        tracks % 5 != 0
    });
    if let Ok(stats) = result {
        assert_eq!(stats.resolved + stats.missing + stats.urls + stats.refused, stats.entries);
        assert_eq!(stats.resolved + stats.refused, tracks);
    }
});
