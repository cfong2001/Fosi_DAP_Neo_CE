#![no_main]
use libfuzzer_sys::fuzz_target;

struct Slice<'a>(&'a [u8]);

impl neo_cover::Host for Slice<'_> {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.0.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        n
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&size, rest)) = data.split_first() else { return };
    let max = u16::from(size % 161).max(1);
    let mut scratch = Box::<neo_cover::Scratch>::default();
    let mut out = vec![0u16; usize::from(max) * usize::from(max)];
    let _ = neo_cover::decode(&mut Slice(rest), &mut scratch, &mut out, max);
});
