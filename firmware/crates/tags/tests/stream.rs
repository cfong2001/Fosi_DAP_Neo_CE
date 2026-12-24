//! A picture read as a stream ([`Stream`]) gives the bytes that were put
//! in, wherever the pages, the groups of four characters and the reads
//! fall.

use neo_tags::{Location, Source, Stream, Tags, read, read_cover};

/// The file, with every read noted.
struct Noted<'a> {
    file: &'a [u8],
    reads: Vec<(u64, usize)>,
}

impl Source for Noted<'_> {
    type Error = ();
    fn size(&self) -> u64 {
        self.file.len() as u64
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, ()> {
        self.reads.push((offset, buf.len()));
        (&mut &*self.file).read_at(offset, buf).map_err(|_| ())
    }
}

fn picture(n: usize) -> Vec<u8> {
    let mut x = 0x2F6E_2B1Du32;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

fn base64(data: &[u8]) -> Vec<u8> {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    for group in data.chunks(3) {
        let v = group.iter().fold(0u32, |v, &b| v << 8 | u32::from(b)) << (8 * (3 - group.len()));
        for k in 0..4 {
            out.push(if k > group.len() {
                b'='
            } else {
                DIGITS[(v >> (18 - 6 * k) & 63) as usize]
            });
        }
    }
    out
}

/// METADATA_BLOCK_PICTURE's bytes, `text` long before the picture so that
/// it starts at any of a group's three places.
fn block(kind: u32, text: &str, data: &[u8]) -> Vec<u8> {
    let mut out = kind.to_be_bytes().to_vec();
    for s in ["image/jpeg", text] {
        out.extend((s.len() as u32).to_be_bytes());
        out.extend(s.as_bytes());
    }
    out.extend([0; 16]);
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
    out
}

/// A Vorbis comment packet's body.
fn comments(list: &[Vec<u8>]) -> Vec<u8> {
    let mut out = 4u32.to_le_bytes().to_vec();
    out.extend(b"test");
    out.extend((list.len() as u32).to_le_bytes());
    for c in list {
        out.extend((c.len() as u32).to_le_bytes());
        out.extend(c);
    }
    out
}

fn tagged(key: &str, value: &[u8]) -> Vec<u8> {
    [key.as_bytes(), b"=", value].concat()
}

fn page(serial: u32, number: u32, lacing: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = b"OggS\0\0".to_vec();
    out.extend([0; 8]);
    out.extend(serial.to_le_bytes());
    out.extend(number.to_le_bytes());
    out.extend([0; 4]);
    out.push(lacing.len() as u8);
    out.extend(lacing);
    out.extend(body);
    out
}

/// An Opus stream: `packets` over pages of `segments` each, however they
/// fall, with another stream's page after every `other`th.
fn ogg(packets: &[Vec<u8>], segments: usize, other: usize) -> Vec<u8> {
    let (mut lacing, mut body) = (Vec::new(), Vec::new());
    for p in packets {
        lacing.extend(std::iter::repeat_n(255u8, p.len() / 255));
        lacing.push((p.len() % 255) as u8);
        body.extend(p);
    }
    let (mut out, mut at) = (Vec::new(), 0);
    for (n, lacing) in lacing.chunks(segments).enumerate() {
        let size: usize = lacing.iter().map(|&s| usize::from(s)).sum();
        out.extend(page(7, n as u32, lacing, &body[at..at + size]));
        at += size;
        if other > 0 && n % other == other - 1 {
            out.extend(page(9, n as u32, &[100, 255], &[0x55; 355]));
        }
    }
    out
}

fn opus(list: &[Vec<u8>], segments: usize, other: usize) -> Vec<u8> {
    let tags = [b"OpusTags".to_vec(), comments(list)].concat();
    let head = [b"OpusHead".to_vec(), vec![1; 11]].concat();
    ogg(&[head, tags, vec![0xAA; 5000]], segments, other)
}

fn location(file: &[u8]) -> Location {
    let mut tags = Tags::default();
    read(&mut &*file, &mut [0u8; 256], &mut tags).unwrap();
    tags.cover.expect("no cover").location
}

/// The stream read `step` bytes at a time.
fn all(file: &[u8], at: Location, step: usize) -> Vec<u8> {
    let (mut stream, mut out) = (Stream::new(at), Vec::new());
    let mut buf = vec![0u8; step];
    loop {
        let got = stream.read(&mut &*file, &mut buf).unwrap();
        if got == 0 {
            return out;
        }
        out.extend(&buf[..got]);
    }
}

#[test]
fn a_picture_across_pages_reads_as_it_was() {
    let want = picture(9_001);
    for text in ["", "a", "ab"] {
        let value = base64(&block(3, text, &want));
        let list = [
            tagged("TITLE", b"One"),
            tagged("METADATA_BLOCK_PICTURE", &value),
            tagged("ARTIST", b"After it"),
        ];
        // From a byte or so a page to all of it in one, the header packet
        // sharing its page or not, alone or between another stream's.
        for segments in [1, 2, 3, 16, 255] {
            for other in [0, 1, 3] {
                let file = opus(&list, segments, other);
                let at = location(&file);
                for step in [1, 3, 5, 64, 512, 4096] {
                    let got = all(&file, at, step);
                    assert!(got == want, "{text:?} {segments} {other} {step}");
                }
                let mut tags = Tags::default();
                read(&mut &file[..], &mut [0u8; 256], &mut tags).unwrap();
                assert_eq!(tags.artist.as_str(), "After it");
            }
        }
    }
}

#[test]
fn a_flac_comment_and_broken_lines_read_the_same() {
    let want = picture(5_000);
    let value = base64(&block(3, "x", &want));
    let broken: Vec<u8> = value
        .chunks(76)
        .flat_map(|l| [l, b"\r\n"].concat())
        .collect();
    for value in [value, broken] {
        let body = comments(&[tagged("metadata_block_picture", &value)]);
        let mut file = b"fLaC\x84".to_vec();
        file.extend(&(body.len() as u32).to_be_bytes()[1..]);
        file.extend(body);
        let at = location(&file);
        assert!(matches!(at, Location::Base64 { .. }));
        for step in [1, 7, 4096] {
            assert!(all(&file, at, step) == want);
        }
        // Passing over some of it, from any place in a group.
        for skip in [1, 2, 3, 4, 5, 700, 701, 702, 4_990] {
            for first in 1..5 {
                let mut stream = Stream::new(at);
                let mut buf = [0u8; 4096];
                let mut src = &file[..];
                let got = stream.read(&mut src, &mut buf[..first]).unwrap();
                assert!(stream.skip(skip));
                let from = got + skip as usize;
                let got = stream.read(&mut src, &mut buf).unwrap();
                assert!(
                    got > 0 && buf[..got] == want[from..from + got],
                    "{first} {skip}"
                );
            }
        }
    }
}

#[test]
fn a_skip_crosses_pages_by_their_headers() {
    let want = picture(400_000);
    let value = base64(&block(3, "", &want));
    let file = opus(&[tagged("METADATA_BLOCK_PICTURE", &value)], 16, 0);
    let mut src = Noted {
        file: &file,
        reads: Vec::new(),
    };
    // Reading the tags goes over the text in a few reads, not a page's
    // header at a time.
    let mut tags = Tags::default();
    read(&mut src, &mut [0u8; 256], &mut tags).unwrap();
    assert!(src.reads.len() < 60, "{} reads", src.reads.len());
    let mut stream = Stream::new(tags.cover.unwrap().location);
    let mut buf = [0u8; 4096];
    let got = stream.read(&mut src, &mut buf).unwrap();
    assert!(buf[..got] == want[..got]);
    src.reads.clear();
    assert!(stream.skip(300_000));
    let from = got + 300_000;
    let got = stream.read(&mut src, &mut buf).unwrap();
    assert!(buf[..got] == want[from..from + got]);
    assert!(src.reads.len() < 20, "{:?}", src.reads);
    // It says when there is no more to pass over, and ends.
    assert!(!stream.skip(100_000));
    assert_eq!(stream.read(&mut src, &mut buf), Ok(0));
    // Where the pages are not alike it goes over each.
    let mixed = opus(&[tagged("METADATA_BLOCK_PICTURE", &value)], 16, 5);
    let mut stream = Stream::new(location(&mixed));
    assert!(stream.skip(300_000));
    let got = stream.read(&mut &mixed[..], &mut buf).unwrap();
    assert!(got > 0 && buf[..got] == want[300_000..300_000 + got]);
}

#[test]
fn a_new_stream_starts_again_and_a_cut_file_ends() {
    let want = picture(20_000);
    let value = base64(&block(3, "ab", &want));
    let file = opus(&[tagged("METADATA_BLOCK_PICTURE", &value)], 16, 0);
    let at = location(&file);
    let mut stream = Stream::new(at);
    let mut buf = [0u8; 100];
    for _ in 0..50 {
        stream.read(&mut &file[..], &mut buf).unwrap();
    }
    assert!(all(&file, at, 512) == want, "from its start");
    // Cut anywhere, in a header or in the text: what came before is right.
    for cut in (300..file.len()).step_by(37) {
        let got = all(&file[..cut], at, 512);
        assert!(got.len() <= want.len() && got[..] == want[..got.len()]);
    }
}

#[test]
fn reads_end_on_sectors_and_a_page_is_one_read() {
    let want = picture(30_000);
    let value = base64(&block(3, "", &want));
    let file = opus(&[tagged("METADATA_BLOCK_PICTURE", &value)], 255, 0);
    let mut src = Noted {
        file: &file,
        reads: Vec::new(),
    };
    let mut stream = Stream::new(location(&file));
    let mut buf = [0u8; 4096];
    while stream.read(&mut src, &mut buf).unwrap() > 0 {}
    let big: Vec<_> = src.reads.iter().filter(|r| r.1 >= 512).collect();
    assert!(big.len() <= 12, "{big:?}");
    assert!(big[1..].iter().all(|r| r.0 % 512 == 0), "{big:?}");
}

#[test]
fn plain_and_unsynchronised_pictures_stream_and_skip() {
    let want: Vec<u8> = picture(3_000)
        .iter()
        .map(|b| if b % 5 == 0 { 0xFF } else { b & 3 })
        .collect();
    let mut raw = Vec::new();
    for &b in &want {
        raw.push(b);
        if b == 0xFF {
            raw.push(0);
        }
    }
    let file = [&[9u8; 100][..], &want, &raw].concat();
    let plain = Location::Plain {
        offset: 100,
        len: 3_000,
    };
    let unsync = Location::Unsync {
        offset: 3_100,
        raw_len: raw.len() as u64,
    };
    for at in [plain, unsync] {
        for step in [1, 13, 4096] {
            assert!(all(&file, at, step) == want);
        }
        let mut stream = Stream::new(at);
        let mut buf = [0u8; 10];
        assert!(stream.skip(1_234));
        let got = stream.read(&mut &file[..], &mut buf).unwrap();
        assert!(got > 0 && buf[..got] == want[1_234..1_234 + got]);
    }
}

#[test]
fn read_cover_fills_what_it_is_given() {
    let want = picture(2_000);
    let value = base64(&block(3, "", &want));
    let file = opus(&[tagged("METADATA_BLOCK_PICTURE", &value)], 3, 1);
    let mut tags = Tags::default();
    read(&mut &file[..], &mut [0u8; 256], &mut tags).unwrap();
    let mut out = [0u8; 777];
    let cover = tags.cover.unwrap();
    assert_eq!(read_cover(&mut &file[..], &cover, &mut out), Ok(777));
    assert!(out[..] == want[..777]);
}
