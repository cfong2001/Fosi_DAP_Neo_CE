//! Any bytes as a file: reading tags and the cover must not panic, and a
//! cover read stays within its stated length.

#![no_main]

use libfuzzer_sys::fuzz_target;
use neo_tags::{Tags, read, read_cover};

fuzz_target!(|data: &[u8]| {
    let mut tags = Tags::default();
    let mut scratch = [0u8; 600];
    let mut src = data;
    let _ = read(&mut src, &mut scratch, &mut tags);
    if let Some(cover) = &tags.cover {
        let mut out = vec![0u8; (cover.max_len() as usize).min(1 << 16)];
        let n = read_cover(&mut src, cover, &mut out).unwrap();
        assert!(n as u64 <= cover.max_len());
    }
});
