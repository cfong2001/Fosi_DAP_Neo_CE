//! The mock library of CE's test_m3u.c: a flat list of files with their
//! playback identity. `stat` folds ASCII case only, as FAT long names do;
//! the resolver's own fold (stage 3) bridges accents.

#![allow(dead_code)]

use neo_playlist::{Entry, Library, ReadError, Track};

pub type Id = (u32, u32);

pub struct MockFile {
    pub path: String,
    pub id: Id,
    pub is_dir: bool,
    pub content: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct Mock {
    pub files: Vec<MockFile>,
    pub read_calls: u32,
    pub fail_after: Option<u32>,
    pub closes: u32,
    pub suffix_search: bool,
}

impl Mock {
    pub fn add(&mut self, path: &str, id: Id, is_dir: bool, content: Option<&[u8]>) {
        self.files.push(MockFile {
            path: path.to_string(),
            id,
            is_dir,
            content: content.map(<[u8]>::to_vec),
        });
    }

    pub fn add_playlist(&mut self, path: &str, content: &[u8]) {
        self.add(path, (900, 0), false, Some(content));
    }

    fn find(&self, path: &str) -> Option<&MockFile> {
        self.files
            .iter()
            .find(|f| f.path.eq_ignore_ascii_case(path))
    }
}

pub struct Handle(usize);

impl Library for Mock {
    type Id = Id;
    type File = Handle;

    fn open(&mut self, path: &str) -> Option<Handle> {
        let at = self
            .files
            .iter()
            .position(|f| f.path.eq_ignore_ascii_case(path))?;
        let f = &self.files[at];
        (!f.is_dir && f.content.is_some()).then_some(Handle(at))
    }

    fn size(&mut self, file: &Handle) -> u64 {
        self.files[file.0].content.as_ref().unwrap().len() as u64
    }

    fn read(&mut self, file: &mut Handle, offset: u64, buf: &mut [u8]) -> Result<usize, ReadError> {
        if let Some(limit) = self.fail_after {
            self.read_calls += 1;
            if self.read_calls > limit {
                return Err(ReadError);
            }
        }
        let content = self.files[file.0].content.as_ref().unwrap();
        let start = (offset as usize).min(content.len());
        let n = buf.len().min(content.len() - start);
        buf[..n].copy_from_slice(&content[start..start + n]);
        Ok(n)
    }

    fn close(&mut self, _: Handle) {
        self.closes += 1;
    }

    fn stat(&mut self, path: &str) -> Option<Entry<Id>> {
        self.find(path).map(|f| Entry {
            id: f.id,
            is_dir: f.is_dir,
        })
    }

    fn library_len(&mut self) -> u32 {
        if !self.suffix_search {
            return 0;
        }
        self.files.iter().filter(|f| !f.is_dir).count() as u32
    }

    fn library_file(&mut self, n: u32, out: &mut [u8]) -> Option<(usize, Entry<Id>)> {
        let f = self.files.iter().filter(|f| !f.is_dir).nth(n as usize)?;
        let bytes = f.path.as_bytes();
        out.get_mut(..bytes.len())?.copy_from_slice(bytes);
        Some((
            bytes.len(),
            Entry {
                id: f.id,
                is_dir: false,
            },
        ))
    }
}

/// A track with owned text, for comparisons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owned {
    pub id: Id,
    pub has_meta: bool,
    pub duration: Option<i32>,
    pub artist: String,
    pub title: String,
}

impl From<Track<'_, Id>> for Owned {
    fn from(t: Track<'_, Id>) -> Self {
        Self {
            id: t.id,
            has_meta: t.has_meta,
            duration: t.duration,
            artist: t.artist.to_string(),
            title: t.title.to_string(),
        }
    }
}
