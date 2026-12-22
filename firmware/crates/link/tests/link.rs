//! The link's refusals and failures, against a fake core 1. The protocol's
//! working paths run against the real programs in `neo-core1-emu`.

use neo_link::abi::*;
use neo_link::image::{CRC_FIELD, Crc32};
use neo_link::{
    Codec, Eq, Event, Flush, ImageError, Link, LinkError, Port, READY_TIMEOUT, STALL_TIMEOUT,
    Violation, Wait,
};

const BASE: u32 = CE_CODE_LOAD;

/// HIGHRAM and the mailbox, with a scripted core 1 that boots on release.
struct Fake {
    mem: Vec<u8>,
    b2a: (u32, u32, u32),
    held: bool,
    releases: u32,
    boot: Boot,
}

#[derive(Clone, Copy, PartialEq)]
enum Boot {
    Silent,
    Ready { data: u32, mask: u32 },
}

impl Fake {
    fn new(boot: Boot) -> Fake {
        Fake {
            mem: vec![0; (CE_RAM_BASE + CE_RAM_SIZE - BASE) as usize],
            b2a: (0, 0, 0),
            held: true,
            releases: 0,
            boot,
        }
    }

    fn set(&mut self, addr: u32, value: u32) {
        let at = (addr - BASE) as usize;
        self.mem[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
}

impl Port for Fake {
    fn read32(&mut self, addr: u32) -> u32 {
        match addr.checked_sub(CE_MB_BASE) {
            Some(CE_MB_B2A_STATUS) => self.b2a.0,
            Some(CE_MB_B2A_CMD0) => self.b2a.1,
            Some(CE_MB_B2A_DAT0) => self.b2a.2,
            _ => {
                let mut w = [0; 4];
                self.read_bytes(addr, &mut w);
                u32::from_le_bytes(w)
            }
        }
    }
    fn write32(&mut self, addr: u32, value: u32) {
        match addr.checked_sub(CE_MB_BASE) {
            Some(CE_MB_B2A_STATUS) => self.b2a.0 &= !value,
            Some(CE_MB_A2B_CMD0 | CE_MB_A2B_DAT0) => {}
            _ => self.write_bytes(addr, &value.to_le_bytes()),
        }
    }
    fn read_bytes(&mut self, addr: u32, out: &mut [u8]) {
        let at = (addr - BASE) as usize;
        out.copy_from_slice(&self.mem[at..at + out.len()]);
    }
    fn write_bytes(&mut self, addr: u32, data: &[u8]) {
        let at = (addr - BASE) as usize;
        self.mem[at..at + data.len()].copy_from_slice(data);
    }
    fn barrier(&mut self) {}
    fn hold_core1(&mut self) {
        self.held = true;
    }
    fn release_core1(&mut self) {
        self.held = false;
        self.releases += 1;
        if let Boot::Ready { data, mask } = self.boot {
            self.set(CE_DSP_BLOCK + CE_DSP_OFS_MAGIC, CE_DSP_MAGIC);
            self.set(CE_DSP_BLOCK + CE_DSP_OFS_ABI_VERSION, CE_ABI_VERSION);
            self.set(CE_DSP_BLOCK + CE_DSP_OFS_CODEC_MASK, mask);
            self.set(CE_DSP_BLOCK + CE_DSP_OFS_STATE, CE_STATE_IDLE);
            self.b2a = (CE_MB_CHANNEL0, CE_MB_READY, data);
        }
    }
}

const MASK: u32 = 1 << CE_CODEC_WAV;

/// A stamped image of `len` bytes with a 120 KiB, 64 KiB, 64 KiB split.
fn image(len: usize) -> Vec<u8> {
    let mut img: Vec<u8> = (0..len).map(|i| (i * 7) as u8).collect();
    let h = CE_IMAGE_HEADER_OFFSET as usize;
    let mut put = |ofs: u32, v: u32| {
        img[h + ofs as usize..h + ofs as usize + 4].copy_from_slice(&v.to_le_bytes())
    };
    put(CE_IMG_OFS_MAGIC, CE_IMAGE_MAGIC);
    put(CE_IMG_OFS_ABI_VERSION, CE_ABI_VERSION);
    put(CE_IMG_OFS_IMAGE_BYTES, len as u32);
    put(CE_IMG_OFS_CODEC_MASK, MASK);
    put(CE_IMG_OFS_RAM_BYTES, 120 << 10);
    put(CE_IMG_OFS_IN_RING_BYTES, 64 << 10);
    put(CE_IMG_OFS_OUT_RING_BYTES, 64 << 10);
    put(CE_IMG_OFS_IMAGE_CRC32, 0);
    img[h + CE_IMG_OFS_NAME as usize..][..4].copy_from_slice(b"wav\0");
    stamp(&mut img);
    img
}

fn stamp(img: &mut [u8]) {
    img[CRC_FIELD..CRC_FIELD + 4].fill(0);
    let mut crc = Crc32::default();
    crc.update(img);
    let crc = crc.finish();
    img[CRC_FIELD..CRC_FIELD + 4].copy_from_slice(&crc.to_le_bytes());
}

fn word(img: &mut [u8], ofs: u32, v: u32) {
    let at = (CE_IMAGE_HEADER_OFFSET + ofs) as usize;
    img[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

type TestLink = Link<Fake, &'static [u8]>;

fn ready_link() -> TestLink {
    let mut link: TestLink = Link::new(Fake::new(Boot::Ready {
        data: CE_DSP_BLOCK,
        mask: MASK,
    }));
    link.load(&mut image(0x400).as_slice(), 0).unwrap();
    link.poll(1).unwrap();
    assert_eq!(link.event(), Some(Event::Ready));
    link
}

#[test]
fn load_places_the_image_zeroes_the_blocks_and_releases() {
    let mut fake = Fake::new(Boot::Silent);
    fake.set(CE_HOST_BLOCK + 0x100, 0xDEAD);
    fake.set(CE_DSP_BLOCK + 0x800, 0xBEEF);
    // The filter state of the EQ and the crossfeed runs on across a
    // reload: left as it is.
    fake.set(CE_EQ_STATE + CE_EQ_STATE_BYTES - 4, 0x5EED);
    fake.set(CE_XF_STATE, 0xFEED);
    let mut link: TestLink = Link::new(fake);
    let img = image(0x1234);
    let program = link.load(&mut img.as_slice(), 0).unwrap();
    assert_eq!(program.name(), "wav");
    assert_eq!(program.in_ring, CE_PROGRAM_RAM + (120 << 10));
    assert_eq!(program.out_ring, program.in_ring + (64 << 10));
    let fake = link.port();
    assert_eq!(&fake.mem[..img.len()], &img[..]);
    let at = |addr: u32| (addr - BASE) as usize;
    let state = at(CE_EQ_STATE)..at(CE_EQ_STATE + CE_EQ_STATE_BYTES);
    assert!(
        fake.mem[at(CE_HOST_BLOCK)..at(CE_XF_STATE)]
            .iter()
            .chain(&fake.mem[at(CE_XF_STATE + CE_XF_STATE_BYTES)..state.start])
            .all(|&b| b == 0)
    );
    assert_eq!(&fake.mem[at(CE_XF_STATE)..][..4], &0xFEEDu32.to_le_bytes());
    assert!(
        fake.mem[state.end..at(CE_DSP_BLOCK + CE_BLOCK_SIZE)]
            .iter()
            .all(|&b| b == 0)
    );
    assert_eq!(
        &fake.mem[state.end - 4..state.end],
        &0x5EEDu32.to_le_bytes()
    );
    assert_eq!((fake.held, fake.releases), (false, 1));
}

#[test]
fn bad_images_leave_core1_held() {
    type Spoil = fn(&mut Vec<u8>);
    let cases: [(&str, Spoil, ImageError); 6] = [
        (
            "magic",
            |i| word(i, CE_IMG_OFS_MAGIC, 0),
            ImageError::NotAnImage,
        ),
        (
            "version",
            |i| word(i, CE_IMG_OFS_ABI_VERSION, 1),
            ImageError::NotAnImage,
        ),
        ("length", |i| i.push(0), ImageError::Size),
        ("crc", |i| i[0x300] ^= 1, ImageError::Crc),
        (
            "split",
            |i| {
                word(i, CE_IMG_OFS_IN_RING_BYTES, 3 << 12);
                stamp(i)
            },
            ImageError::Split,
        ),
        (
            "too big",
            |i| {
                i.resize(CE_CODE_SIZE as usize + 4, 0);
                word(i, CE_IMG_OFS_IMAGE_BYTES, CE_CODE_SIZE + 4);
                stamp(i)
            },
            ImageError::Size,
        ),
    ];
    for (name, spoil, want) in cases {
        let mut link: TestLink = Link::new(Fake::new(Boot::Silent));
        let mut img = image(0x400);
        spoil(&mut img);
        let got = link.load(&mut img.as_slice(), 0);
        assert_eq!(got, Err(LinkError::Image(want)), "{name}");
        assert!(link.port().held && link.port().releases == 0, "{name}");
        assert_eq!(
            link.open(Codec::Wav, &[][..], 0, Flush::Keep),
            Err(LinkError::NotReady)
        );
    }
}

#[test]
fn ready_must_come_in_time_and_name_the_core1_block() {
    let mut link: TestLink = Link::new(Fake::new(Boot::Silent));
    link.load(&mut image(0x400).as_slice(), 1000).unwrap();
    link.poll(1000 + READY_TIMEOUT).unwrap();
    assert!(!link.silent());
    assert_eq!(
        link.poll(1001 + READY_TIMEOUT),
        Err(LinkError::Timeout(Wait::Ready))
    );
    // Silent until a READY comes: the guard stops feeding the watchdog.
    assert!(link.silent());
    link.port_mut().boot = Boot::Ready {
        data: CE_DSP_BLOCK,
        mask: MASK,
    };
    link.load(&mut image(0x400).as_slice(), 2_000_000).unwrap();
    assert!(link.silent());
    link.poll(2_000_001).unwrap();
    assert!(!link.silent());

    let cases = [
        (CE_HOST_BLOCK, MASK, Violation::Ready),
        (CE_DSP_BLOCK, MASK | 2, Violation::Identity),
    ];
    for (data, mask, want) in cases {
        let mut link: TestLink = Link::new(Fake::new(Boot::Ready { data, mask }));
        link.load(&mut image(0x400).as_slice(), 0).unwrap();
        assert_eq!(link.poll(1), Err(LinkError::Protocol(want)));
        assert!(!link.is_ready());
    }
}

#[test]
fn commands_wait_their_turn() {
    let mut link = ready_link();
    assert_eq!(link.seek(5), Err(LinkError::NoStream));
    link.open(Codec::Wav, &[0u8; 64][..], 7, Flush::Keep)
        .unwrap();
    assert_eq!(link.close(Flush::Keep), Err(LinkError::Busy));
    let fake = link.port_mut();
    let host = |f: &mut Fake, ofs: u32| f.read32(CE_HOST_BLOCK + ofs);
    assert_eq!(host(fake, CE_HOST_OFS_CMD), CE_CMD_OPEN);
    assert_eq!(host(fake, CE_HOST_OFS_CMD_SEQ), 1);
    assert_eq!(host(fake, CE_HOST_OFS_OPEN_SIZE), 64);
    assert_eq!(host(fake, CE_HOST_OFS_OPEN_CODEC), CE_CODEC_WAV);
}

#[test]
fn open_asks_for_raising_once_told_to() {
    let mut link = ready_link();
    link.filter_streams(true);
    link.raise_rates(true);
    link.open(Codec::Wav, &[0u8; 64][..], 3, Flush::Discard)
        .unwrap();
    let flags = link
        .port_mut()
        .read32(CE_HOST_BLOCK + CE_HOST_OFS_OPEN_FLAGS);
    assert_eq!(flags, CE_OPEN_EQ | CE_OPEN_RAISE);
}

#[test]
fn the_eq_goes_to_the_segment_core_1_writes() {
    let mut link = ready_link();
    let eq = |reset| Eq {
        reset,
        gain: 0x0800_0000,
        bands: &[[1, 2, 3, -2, 5], [6, 7, 8, -7, 10]],
        warm: 0,
        crossfeed: 0x8000,
    };
    assert!(!link.set_eq(&eq(true)), "no segment yet");
    link.filter_streams(true);
    link.open(Codec::Wav, &[0u8; 64][..], 3, Flush::Discard)
        .unwrap();
    let host = |link: &mut TestLink, ofs: u32| link.port_mut().read32(CE_HOST_BLOCK + ofs);
    // Ahead of the acknowledgement: for the segment the OPEN starts.
    assert!(link.set_eq(&eq(true)));
    assert_eq!(host(&mut link, CE_HOST_OFS_EQ_SEG), 1);
    assert_eq!(host(&mut link, CE_HOST_OFS_OPEN_FLAGS), CE_OPEN_EQ);
    let fake = link.port_mut();
    for (ofs, value) in [
        (CE_DSP_OFS_SAMPLE_RATE, 44100),
        (CE_DSP_OFS_CHANNELS, 2),
        (CE_DSP_OFS_BITS, 16),
        (CE_DSP_OFS_SEG_ID, 1),
        (CE_DSP_OFS_CMD_ACK, 1),
    ] {
        fake.set(CE_DSP_BLOCK + ofs, value);
    }
    link.poll(2).unwrap();
    assert!(matches!(link.event(), Some(Event::Opened { tag: 3, .. })));
    assert!(link.set_eq(&eq(true)));
    let fields = [
        CE_HOST_OFS_EQ_SEQ,
        CE_HOST_OFS_EQ_SEG,
        CE_HOST_OFS_EQ_FLAGS,
        CE_HOST_OFS_EQ_GAIN,
        CE_HOST_OFS_EQ_BANDS,
    ]
    .map(|ofs| host(&mut link, ofs));
    assert_eq!(fields, [4, 1, CE_EQ_RESET, 0x0800_0000, 2]);
    assert_eq!(host(&mut link, CE_HOST_OFS_XF_LEVEL), 0x8000);
    let coefs: Vec<i32> = (0..10)
        .map(|i| host(&mut link, CE_HOST_OFS_EQ_COEF + 4 * i) as i32)
        .collect();
    assert_eq!(coefs, [1, 2, 3, -2, 5, 6, 7, 8, -7, 10]);
    // Again for the same segment: the sequence stays even between copies.
    assert!(link.set_eq(&eq(false)));
    assert_eq!(host(&mut link, CE_HOST_OFS_EQ_SEQ), 6);
    assert_eq!(host(&mut link, CE_HOST_OFS_EQ_FLAGS), 0);
    // A command posted after it ends the segment's claim.
    link.close(Flush::Keep).unwrap();
    assert!(!link.set_eq(&eq(false)));
}

#[test]
fn a_silent_core1_times_out_and_a_fault_is_reported() {
    let mut link = ready_link();
    link.open(Codec::Wav, &[0u8; 64][..], 0, Flush::Keep)
        .unwrap();
    link.poll(10).unwrap();
    link.poll(10 + STALL_TIMEOUT).unwrap();
    assert_eq!(
        link.poll(11 + STALL_TIMEOUT),
        Err(LinkError::Timeout(Wait::Command))
    );
    assert_eq!(link.close(Flush::Keep), Err(LinkError::NotReady));

    let mut link = ready_link();
    let fake = link.port_mut();
    fake.set(CE_DSP_BLOCK + CE_DSP_OFS_FAULT_PC, 0x1235);
    fake.set(CE_DSP_BLOCK + CE_DSP_OFS_STATE, CE_STATE_FAULT);
    assert_eq!(link.poll(2), Err(LinkError::Fault { pc: 0x1235 }));
}

#[test]
fn input_requests_are_served_by_file_offset() {
    let mut link = ready_link();
    static FILE: [u8; 300] = {
        let mut f = [0u8; 300];
        let mut i = 0;
        while i < 300 {
            f[i] = i as u8;
            i += 1;
        }
        f
    };
    link.open(Codec::Wav, &FILE[..], 0, Flush::Keep).unwrap();
    let in_ring = link.program().unwrap().in_ring;
    let fake = link.port_mut();
    fake.set(CE_DSP_BLOCK + CE_DSP_OFS_IN_WANT_OFFSET, 100);
    fake.set(CE_DSP_BLOCK + CE_DSP_OFS_IN_WANT_EPOCH, 1);
    link.poll(2).unwrap();
    let fake = link.port_mut();
    assert_eq!(fake.read32(CE_HOST_BLOCK + CE_HOST_OFS_IN_EPOCH), 1);
    assert_eq!(fake.read32(CE_HOST_BLOCK + CE_HOST_OFS_IN_EPOCH_POS), 0);
    assert_eq!(fake.read32(CE_HOST_BLOCK + CE_HOST_OFS_IN_HEAD), 200);
    let mut got = [0u8; 200];
    fake.read_bytes(in_ring, &mut got);
    assert_eq!(&got[..], &FILE[100..]);

    // Past the end of the file is a broken request.
    fake.set(CE_DSP_BLOCK + CE_DSP_OFS_IN_WANT_OFFSET, 301);
    fake.set(CE_DSP_BLOCK + CE_DSP_OFS_IN_WANT_EPOCH, 2);
    assert_eq!(
        link.poll(3),
        Err(LinkError::Protocol(Violation::InputOffset))
    );
}

#[test]
fn a_hold_waits_for_core_1_to_name_it_and_release_clears_it() {
    let mut idle: TestLink = Link::new(Fake::new(Boot::Silent));
    assert!(idle.hold(), "no program runs, so nothing to hold");
    let mut link = ready_link();
    let hold = CE_HOST_BLOCK + CE_HOST_OFS_HOLD;
    let held = CE_DSP_BLOCK + CE_DSP_OFS_HELD;
    assert!(!link.hold());
    let seq = link.port_mut().read32(hold);
    assert_ne!(seq, 0);
    assert!(!link.hold());
    assert_eq!(link.port_mut().read32(hold), seq, "asked once");
    link.port_mut().set(held, seq);
    assert!(link.hold());
    link.release();
    assert_eq!(link.port_mut().read32(hold), 0);
    // Core 1 has not woken to clear `held` yet: a new hold must not take
    // the old number for its answer.
    assert!(!link.hold());
    let again = link.port_mut().read32(hold);
    assert!(again != 0 && again != seq);
    assert!(!link.hold());
    link.port_mut().set(held, again);
    assert!(link.hold());
}
