#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut scratch = [0u8; 4096];
    let mut tags = neo_tags::Tags::default();
    let _ = neo_tags::read(&mut &data[..], &mut scratch, &mut tags);
});
