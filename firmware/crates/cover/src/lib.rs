//! Cover art for the interface: a JPEG, read as a stream and decoded
//! straight into RGB565 at most `max` pixels on a side, aspect kept,
//! never enlarged.
//!
//! Written for this firmware (no code taken from elsewhere), after ITU-T
//! T.81: sequential Huffman DCT (SOF0 and SOF1) and progressive Huffman
//! DCT (SOF2), 8-bit samples, one or three components with any sampling
//! up to 2 x 2, restart intervals. Arithmetic-coded, lossless and 12-bit
//! files are refused, and the interface shows its no-art tile for them.
//!
//! The decode runs in slices: [`Decoder::step`] returns whenever
//! [`Host::more`] says the slice is over, keeping its place, so a caller
//! can draw frames between slices. [`decode`] runs one to the end.
//!
//! Memory: the [`Decoder`] (about 1.8 KB: the tables and the place), the
//! caller's work words (the input buffer, one row of output sums and one
//! MCU row of component planes; [`Decoder::work_used`] says how many
//! words the decode needs, so the rest can be lent out between slices)
//! and the output, which a progressive file also uses for its coefficients.
//!
//! Scale: each 8 x 8 block is transformed straight to 8, 4, 2 or 1 pixels
//! on a side (the IDCT of its lowest frequencies, T.81's basis sampled at
//! the centres of the smaller pixels), the smallest that leaves at least
//! the output size, so a large picture never runs a full-size IDCT; then
//! a box filter takes it to the output size, a pixel that lies over two
//! output pixels counting in both by its share.
//!
//! Colour: the filter works in 8 bits and more. A picture for the player
//! ([`Decoder::start_shown`]) gets the interface's contrast there, and an
//! ordered dither hides RGB565's steps, which would show as bands in a sky.
//!
//! A progressive file keeps every block's coefficients until its last
//! scan. Two ways fit:
//!
//! - Streamed: at an eighth of its size (a picture at least 8 times the
//!   output size, or one too large to keep) the first scan alone, when it
//!   holds every component's DC, gives the picture; the rest of the file
//!   is not read.
//! - Kept: the lowest 4 x 4, 2 x 2 or 1 x 1 coefficients of every block
//!   live at the end of the output buffer, as many scans fill them; the
//!   last pass transforms them a row of blocks at a time into the output
//!   from its start, which never reaches coefficients still to be read.
//!   The scans that refine AC coefficients are skipped (they need every
//!   coefficient's history), so AC keeps the precision of its first scan,
//!   taken at the middle of its range; DC refinements are applied.
//!
//! Every step is integer, so the device and the simulator decode a file
//! to the same pixels.

#![no_std]

pub mod cache;
pub mod sleeve;
pub mod thumb;

/// Where the compressed bytes come from, and when a slice ends.
pub trait Host {
    /// Reads up to `buf.len()` bytes; 0 at the end or on an error.
    fn read(&mut self, buf: &mut [u8]) -> usize;

    /// Passes over `n` bytes; false at the end or on an error.
    fn skip(&mut self, mut n: u32) -> bool {
        let mut buf = [0u8; 64];
        while n > 0 {
            let want = (n as usize).min(buf.len());
            let got = self.read(&mut buf[..want]);
            if got == 0 {
                return false;
            }
            n -= got as u32;
        }
        true
    }

    /// Whether the decode may go on in this slice. Asked between units of
    /// work: an MCU, a row of output, a marker segment.
    fn more(&mut self) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a JPEG, or one this decoder does not take (arithmetic coding,
    /// 12-bit, four components, a progressive file too large to keep
    /// whose first scan is not every component's DC).
    Unsupported,
    /// The stream ended or broke inside the picture.
    Corrupt,
    /// Too wide for the planes even at an eighth of its size.
    TooWide,
}

/// Pixel rows of an MCU row the last pass turns to RGB between checks.
const FINISH_ROWS: u32 = 4;

/// The largest output side.
pub const MAX_SIDE: usize = 192;
/// Bytes the host is asked for at a time: eight card sectors, so a host
/// that reads a card can send one multiple-block read for each.
const INPUT: usize = 4096;
/// Bytes of component planes: one MCU row.
pub const PLANES: usize = 9 * 1024;
/// Words of output sums, three a column, and after them one reduced row
/// at the output's width, three half words a column.
const SUMS: usize = 3 * MAX_SIDE + 3 * MAX_SIDE / 2;
/// Where each part of the work words starts.
const INPUT_AT: usize = SUMS;
const PLANES_AT: usize = INPUT_AT + INPUT / 4;
/// Work words a decode may need: [`Decoder::work_used`] is at most this.
pub const WORK: usize = PLANES_AT + PLANES / 4;
/// Values of a Huffman table: the AC symbols of 8-bit progressive data
/// (16 runs x 10 sizes, ZRL, EOB and 14 EOB runs).
const VALUES: usize = 176;

/// Bits of a code's start that pick `Huffman::hint`.
const HINT_BITS: u32 = 6;

#[derive(Clone, Copy)]
struct Huffman {
    /// For each length 1..=16, one past its last code, left-aligned in 16
    /// bits: the length of the code at the head of 16 bits is the first
    /// `l` whose limit is above them. Never decreases with `l`. 0x1_0000
    /// where the code of all ones is used.
    limit: [u32; 17],
    /// A length's value index less its first code, wrapping: a code of
    /// that length plus this is its place in `values`.
    delta: [u16; 17],
    /// The shortest length a code can have, from its first `HINT_BITS`
    /// bits (17: none), where the search for the length starts.
    hint: [u8; 1 << HINT_BITS],
    values: [u8; VALUES],
}

const NO_TABLE: Huffman = Huffman {
    limit: [0; 17],
    delta: [0; 17],
    hint: [17; 1 << HINT_BITS],
    values: [0; VALUES],
};

#[derive(Clone, Copy)]
struct Component {
    id: u8,
    h: u8,
    v: u8,
    quant: u8,
    dc: u8,
    ac: u8,
    pred: i32,
    /// Plane offset and stride, at the reduced size.
    plane: u32,
    stride: u32,
    /// Blocks across in an MCU row, and where its blocks start in a kept
    /// row of coefficients.
    across: u32,
    in_row: u32,
    /// Blocks across and down that its own scans code (T.81 A.2.2).
    blocks_x: u32,
    blocks_y: u32,
}

const NO_COMPONENT: Component = Component {
    id: 0,
    h: 1,
    v: 1,
    quant: 0,
    dc: 0,
    ac: 2,
    pred: 0,
    plane: 0,
    stride: 0,
    across: 0,
    in_row: 0,
    blocks_x: 0,
    blocks_y: 0,
};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Stage {
    /// Idle: none started, or the last one ended. First, so that a
    /// decoder of zero bytes is idle.
    Done = 0,
    Start,
    /// Header segments, and between a progressive file's scans.
    Markers,
    /// The entropy-coded data of a scan.
    Scan,
    /// A kept progressive file's last pass, a row of blocks at a time.
    Finish,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Mode {
    /// Not decided until the first scan.
    Open,
    Baseline,
    /// A progressive file at an eighth, from its first scan.
    Streamed,
    /// A progressive file's low coefficients at the output's end.
    Kept,
}

/// The input: bytes through the caller's buffer, then bits of
/// entropy-coded data with the 0xFF 0x00 stuffing taken out. A marker
/// ends the bits: past it the reader yields zeros and keeps the marker for
/// the next segment.
#[derive(Clone, Copy)]
struct Bits {
    at: u16,
    len: u16,
    /// `count` bits, the next ones the highest.
    bits: u32,
    count: u32,
    /// The marker code the entropy data stopped at; 0: none.
    marker: u8,
    /// Zero bytes fed since the entropy data stopped at a marker.
    fill: u32,
}

/// Zero bytes the entropy decoder may take past a marker before the image
/// counts as corrupt. A slightly short scan still decodes; a header that
/// claims far more picture than the data holds stops here instead of
/// decoding zeros for minutes.
const FILL_LIMIT: u32 = 256;

struct Io<'a, H> {
    host: &'a mut H,
    buf: &'a mut [u8],
}

impl Bits {
    fn byte<H: Host>(&mut self, io: &mut Io<'_, H>) -> Result<u8, Error> {
        if self.at == self.len {
            self.len = io.host.read(io.buf) as u16;
            self.at = 0;
            if self.len == 0 {
                return Err(Error::Corrupt);
            }
        }
        self.at += 1;
        Ok(io.buf[usize::from(self.at) - 1])
    }

    fn word<H: Host>(&mut self, io: &mut Io<'_, H>) -> Result<u16, Error> {
        Ok(u16::from(self.byte(io)?) << 8 | u16::from(self.byte(io)?))
    }

    fn skip<H: Host>(&mut self, io: &mut Io<'_, H>, n: u32) -> Result<(), Error> {
        let held = u32::from(self.len - self.at).min(n);
        self.at += held as u16;
        if n > held && !io.host.skip(n - held) {
            return Err(Error::Corrupt);
        }
        Ok(())
    }

    /// The next marker's code, skipping fill bytes and entropy data.
    fn marker<H: Host>(&mut self, io: &mut Io<'_, H>) -> Result<u8, Error> {
        self.marker_or_pause(io, false)
    }

    /// As [`Bits::marker`], but with `pause` it asks [`Host::more`] every
    /// 512 bytes and returns 0 when the slice is over: a skipped scan's
    /// entropy data can run to many slices. Called again, it goes on.
    fn marker_or_pause<H: Host>(&mut self, io: &mut Io<'_, H>, pause: bool) -> Result<u8, Error> {
        if self.marker != 0 {
            return Ok(core::mem::take(&mut self.marker));
        }
        let mut n = 0u32;
        loop {
            n = n.wrapping_add(1);
            if pause && n.is_multiple_of(512) && !io.host.more() {
                return Ok(0);
            }
            if self.byte(io)? != 0xFF {
                continue;
            }
            let mut m = self.byte(io)?;
            while m == 0xFF {
                m = self.byte(io)?;
            }
            if m != 0 {
                return Ok(m);
            }
        }
    }

    fn reset(&mut self) {
        (self.bits, self.count, self.fill) = (0, 0, 0);
    }

    /// At least `n` (up to 25) bits held.
    fn need<H: Host>(&mut self, io: &mut Io<'_, H>, n: u32) -> Result<(), Error> {
        while self.count < n {
            let mut b = 0;
            if self.marker == 0 {
                b = self.byte(io)?;
                if b == 0xFF {
                    let next = self.byte(io)?;
                    if next != 0 {
                        self.marker = next;
                        b = 0;
                    }
                }
            }
            if self.marker != 0 {
                self.fill += 1;
                if self.fill > FILL_LIMIT {
                    return Err(Error::Corrupt);
                }
            }
            self.bits = self.bits << 8 | u32::from(b);
            self.count += 8;
        }
        Ok(())
    }

    fn bits<H: Host>(&mut self, io: &mut Io<'_, H>, n: u32) -> Result<u32, Error> {
        if n > 16 {
            return Err(Error::Corrupt);
        }
        if self.count < n {
            self.fill(io, n)?;
        }
        self.count -= n;
        Ok(self.bits >> self.count & ((1 << n) - 1))
    }

    /// At least `min` (up to 16) bits held, with fewer than `min` held
    /// now: two bytes straight from the buffer, unless one is 0xFF or it
    /// runs out, which `need` takes apart.
    #[inline(always)]
    fn fill<H: Host>(&mut self, io: &mut Io<'_, H>, min: u32) -> Result<(), Error> {
        let at = usize::from(self.at);
        if self.marker == 0 && at + 2 <= usize::from(self.len) {
            let (a, b) = (io.buf[at], io.buf[at + 1]);
            if a != 0xFF && b != 0xFF {
                self.at += 2;
                self.bits = self.bits << 16 | u32::from(a) << 8 | u32::from(b);
                self.count += 16;
                return Ok(());
            }
        }
        self.need(io, min)
    }

    #[inline(always)]
    fn decode<H: Host>(&mut self, io: &mut Io<'_, H>, h: &Huffman) -> Result<u8, Error> {
        if self.count < 16 {
            self.fill(io, 16)?;
        }
        let peek = self.bits >> (self.count - 16) & 0xFFFF;
        let mut len = usize::from(h.hint[(peek >> (16 - HINT_BITS)) as usize]);
        while len < 17 && peek >= h.limit[len] {
            len += 1;
        }
        if len == 17 {
            return Err(Error::Corrupt);
        }
        self.count -= len as u32;
        let i = ((peek >> (16 - len)) + u32::from(h.delta[len])) as u16 as usize;
        if i >= VALUES {
            return Err(Error::Corrupt);
        }
        Ok(h.values[i])
    }
}

/// A coefficient's value from its category and extra bits (F.2.2.1).
#[inline(always)]
fn extend(v: u32, size: u32) -> i32 {
    if size == 0 {
        0
    } else if v < 1 << (size - 1) {
        v as i32 - (1 << size) + 1
    } else {
        v as i32
    }
}

/// A dequantized coefficient, bounded so no transform overflows. Valid
/// 8-bit data stays far inside.
fn dequant(v: i32, q: u16) -> i32 {
    v.saturating_mul(i32::from(q)).clamp(-8191, 8191)
}

/// The natural position of each zigzag index.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Whether the natural position `z` is among the lowest `k` x `k`.
fn kept(z: u8, k: u32) -> bool {
    u32::from(z >> 3) < k && u32::from(z & 7) < k
}

/// One dimension of the full inverse DCT on 8 values `stride` apart, with
/// 12-bit fixed-point constants (the factorisation of the IJG's islow).
fn idct_1d(s: &mut [i32; 64], at: usize, stride: usize, shift: u32, bias: i32) {
    let v = |k: usize| s[at + k * stride];
    let (s0, s1, s2, s3, s4, s5, s6, s7) = (v(0), v(1), v(2), v(3), v(4), v(5), v(6), v(7));
    let p1 = (s2 + s6) * 2217;
    let t2 = p1 - s6 * 7567;
    let t3 = p1 + s2 * 3135;
    let t0 = (s0 + s4) << 12;
    let t1 = (s0 - s4) << 12;
    let (x0, x3, x1, x2) = (t0 + t3, t0 - t3, t1 + t2, t1 - t2);
    let (z1, z2, z3, z4) = (s7 + s1, s5 + s3, s7 + s3, s5 + s1);
    let z5 = (z3 + z4) * 4816;
    let (a0, a1, a2, a3) = (s7 * 1223, s5 * 8410, s3 * 12586, s1 * 6149);
    let z1 = z1 * -3685;
    let z2 = z2 * -10498;
    let z3 = z3 * -8034 + z5;
    let z4 = z4 * -1597 + z5;
    let (b0, b1, b2, b3) = (a0 + z1 + z3, a1 + z2 + z4, a2 + z2 + z3, a3 + z1 + z4);
    let out = [
        x0 + b3,
        x1 + b2,
        x2 + b1,
        x3 + b0,
        x3 - b0,
        x2 - b1,
        x1 - b2,
        x0 - b3,
    ];
    for (k, o) in out.into_iter().enumerate() {
        s[at + k * stride] = (o + bias) >> shift;
    }
}

/// T.81's 1-D basis with its C(u) / 2, sampled at the centres of 4 and of
/// 2 pixels across a block, in 11-bit fixed point: `[x][u]`.
const BASIS4: [[i32; 4]; 4] = [
    [724, 946, 724, 392],
    [724, 392, -724, -946],
    [724, -392, -724, 946],
    [724, -946, 724, -392],
];
const BASIS2: [[i32; 2]; 2] = [[724, 724], [724, -724]];

/// A block's samples at `k` (8, 4, 2 or 1) a side from its dequantized
/// coefficients in natural order (only the lowest `k` x `k` are read),
/// level shifted and clamped, into a plane.
fn idct(c: &mut [i32; 64], k: u32, out: &mut [u8], stride: usize) {
    let clamp = |v: i32| v.clamp(0, 255) as u8;
    match k {
        8 => {
            for col in 0..8 {
                idct_1d(c, col, 8, 10, 1 << 9);
            }
            for row in 0..8 {
                // 12 bits from the rows, 2 kept from the columns, 3 of the scale.
                idct_1d(c, row * 8, 1, 17, (1 << 16) + (128 << 17));
            }
            for y in 0..8 {
                for x in 0..8 {
                    out[y * stride + x] = clamp(c[y * 8 + x]);
                }
            }
        }
        4 => scaled(c, &BASIS4, out, stride),
        2 => scaled(c, &BASIS2, out, stride),
        _ => out[0] = clamp((c[0] + (128 << 3) + 4) >> 3),
    }
}

/// [`idct`] at `N` a side: rows of coefficients across, then down.
fn scaled<const N: usize>(c: &[i32; 64], basis: &[[i32; N]; N], out: &mut [u8], stride: usize) {
    let mut rows = [[0i32; N]; N];
    for (v, row) in rows.iter_mut().enumerate() {
        for (x, r) in row.iter_mut().enumerate() {
            let sum: i32 = (0..N).map(|u| c[v * 8 + u] * basis[x][u]).sum();
            // 11 bits of the basis, 4 kept.
            *r = (sum + (1 << 6)) >> 7;
        }
    }
    for y in 0..N {
        for x in 0..N {
            let sum: i32 = (0..N).map(|v| rows[v][x] * basis[y][v]).sum();
            // 4 bits kept, 11 of the basis.
            let p = (sum + (128 << 15) + (1 << 14)) >> 15;
            out[y * stride + x] = p.clamp(0, 255) as u8;
        }
    }
}

/// The output size for a `w` x `h` picture: as large as fits `max`,
/// never larger than the picture.
pub fn fit(w: u16, h: u16, max: u16) -> (u16, u16) {
    let (w32, h32, m) = (u32::from(w), u32::from(h), u32::from(max));
    if w <= max && h <= max {
        (w, h)
    } else if w >= h {
        (max, (h32 * m / w32).max(1) as u16)
    } else {
        ((w32 * m / h32).max(1) as u16, max)
    }
}

/// The current scan: its components, its band and where it is.
#[derive(Clone, Copy)]
struct Scan {
    comps: [u8; 3],
    ns: u8,
    ss: u8,
    se: u8,
    ah: u8,
    al: u8,
    /// Units (MCUs, or blocks of a one-component scan) across and down,
    /// and the next one.
    across: u32,
    down: u32,
    x: u32,
    y: u32,
    /// MCUs left in the restart interval.
    todo: u16,
    eobrun: u32,
}

const NO_SCAN: Scan = Scan {
    comps: [0; 3],
    ns: 0,
    ss: 0,
    se: 0,
    ah: 0,
    al: 0,
    across: 0,
    down: 0,
    x: 0,
    y: 0,
    todo: 0,
    eobrun: 0,
};

/// A decode in progress: everything but the work words and the output.
/// Keep it in a static: all its bytes zero are a valid idle decoder, so
/// one in `.bss` needs no initialiser.
pub struct Decoder {
    bits: Bits,
    huffman: [Huffman; 4],
    /// Quantisation tables in natural order.
    quant: [[u16; 64]; 4],
    comps: [Component; 3],
    ncomp: u8,
    width: u16,
    height: u16,
    restart: u16,
    progressive: bool,
    stage: Stage,
    mode: Mode,
    scan: Scan,
    max: u16,
    hmax: u32,
    vmax: u32,
    mcus_x: u32,
    mcus_y: u32,
    /// Samples a block gives a side: 8, 4, 2 or 1.
    k: u32,
    /// The last zigzag index inside the lowest k x k.
    last: u8,
    /// The reduced picture, and the output.
    sw: u32,
    sh: u32,
    dw: u32,
    dh: u32,
    /// Plane bytes in use.
    planes: u32,
    /// Where the kept coefficients start in the output, and one MCU row's.
    store: u32,
    row_store: u32,
    /// The box filter: the output row being summed, and what it still
    /// lacks, in `sh`ths of a row (each reduced row brings `dh`).
    row: u32,
    room: u32,
    /// The picture is for the player's box ([`Decoder::start_shown`]).
    shown: bool,
    /// The sum of the outer frame's pixels, and how many.
    frame: [u32; 4],
    /// The kept pass's next MCU row.
    next_row: u32,
    /// In the last pass, the pixel rows of MCU row `next_row` done; 0
    /// before its blocks are transformed.
    part: u32,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub const fn new() -> Self {
        Self {
            bits: Bits {
                at: 0,
                len: 0,
                bits: 0,
                count: 0,
                marker: 0,
                fill: 0,
            },
            huffman: [NO_TABLE; 4],
            quant: [[0; 64]; 4],
            comps: [NO_COMPONENT; 3],
            ncomp: 0,
            width: 0,
            height: 0,
            restart: 0,
            progressive: false,
            stage: Stage::Done,
            mode: Mode::Open,
            scan: NO_SCAN,
            max: 0,
            hmax: 1,
            vmax: 1,
            mcus_x: 0,
            mcus_y: 0,
            k: 8,
            last: 63,
            sw: 0,
            sh: 0,
            dw: 0,
            dh: 0,
            planes: 0,
            store: 0,
            row_store: 0,
            row: 0,
            room: 0,
            shown: false,
            frame: [0; 4],
            next_row: 0,
            part: 0,
        }
    }

    /// Starts a decode at most `max` (up to [`MAX_SIDE`]) on a side.
    /// Field by field, so no second decoder passes through the stack; the
    /// tables stay, as every file defines its own.
    pub fn start(&mut self, max: u16) {
        self.bits = Bits {
            at: 0,
            len: 0,
            bits: 0,
            count: 0,
            marker: 0,
            fill: 0,
        };
        self.comps = [NO_COMPONENT; 3];
        (self.ncomp, self.width, self.height, self.restart) = (0, 0, 0, 0);
        (self.progressive, self.mode, self.scan) = (false, Mode::Open, NO_SCAN);
        (self.hmax, self.vmax, self.mcus_x, self.mcus_y, self.k) = (1, 1, 0, 0, 8);
        (self.sw, self.sh, self.dw, self.dh) = (0, 0, 0, 0);
        (self.planes, self.store, self.row_store) = (0, 0, 0);
        (self.row, self.room, self.next_row, self.part) = (0, 0, 0, 0);
        (self.shown, self.frame) = (false, [0; 4]);
        self.max = max.clamp(1, MAX_SIDE as u16);
        self.stage = Stage::Start;
    }

    /// [`Decoder::start`] for the player's box of `max` pixels: the output
    /// has the interface's contrast and is dithered, ready for the panel. A
    /// picture smaller than the box comes as it is ([`Decoder::toned`]).
    pub fn start_shown(&mut self, max: u16) {
        self.start(max);
        self.shown = true;
    }

    /// Whether the output is ready for the panel: it fills the box
    /// [`Decoder::start_shown`] gave.
    pub fn toned(&self) -> bool {
        self.shown && self.dw.max(self.dh) == u32::from(self.max)
    }

    /// The average colour of the output's outer frame, before contrast: the
    /// pixels within an eighth of the shorter side of any edge.
    pub fn frame(&self) -> Option<[u8; 3]> {
        let [r, g, b, n] = self.frame;
        (n > 0).then(|| [r, g, b].map(|s| ((s + n / 2) / n) as u8))
    }

    /// The work words the decode needs from their start until it ends;
    /// the caller may use the rest between steps.
    pub fn work_used(&self) -> usize {
        match self.stage {
            Stage::Done => 0,
            _ if self.planes == 0 => PLANES_AT,
            _ => PLANES_AT + (self.planes as usize).div_ceil(4),
        }
    }

    /// The pixels each 8 x 8 block gives a side (8, 4, 2 or 1), once the
    /// first scan's header is read.
    pub fn block_side(&self) -> u32 {
        self.k
    }

    /// Whether the file is progressive and decodes from its first scan
    /// alone, at an eighth.
    pub fn streamed(&self) -> bool {
        self.mode == Mode::Streamed
    }

    /// Whether it decodes still.
    pub fn busy(&self) -> bool {
        self.stage != Stage::Done
    }

    /// Decodes until [`Host::more`] says stop or the picture is done:
    /// `Ok(Some(size))` once its `size` pixels are in `out` (row-major,
    /// at least `max * max` long), `Ok(None)` to be called again with the
    /// same work words ([`WORK`] of them, of which the caller may use all
    /// but [`Decoder::work_used`] between calls) and output. After an error, or once done, it does nothing until
    /// [`Decoder::start`].
    pub fn step<H: Host>(
        &mut self,
        host: &mut H,
        work: &mut [u32],
        out: &mut [u16],
    ) -> Result<Option<(u16, u16)>, Error> {
        if self.stage == Stage::Done {
            return Err(Error::Corrupt);
        }
        if work.len() < WORK {
            self.stage = Stage::Done;
            return Err(Error::TooWide);
        }
        let got = self.run(host, work, out);
        if !matches!(got, Ok(None)) {
            self.stage = Stage::Done;
        }
        got
    }

    fn run<H: Host>(
        &mut self,
        host: &mut H,
        work: &mut [u32],
        out: &mut [u16],
    ) -> Result<Option<(u16, u16)>, Error> {
        let (sums, rest) = work.split_at_mut(SUMS);
        let (input, planes) = rest.split_at_mut(INPUT / 4);
        // The sums start at zero; emit clears them after each row. The
        // caller may use the work words until the first slice.
        if self.mode == Mode::Open {
            sums.fill(0);
        }
        let mut io = Io {
            host,
            buf: bytes(input),
        };
        let planes = bytes(planes);
        loop {
            match self.stage {
                Stage::Start => {
                    if self.bits.word(&mut io)? != 0xFFD8 {
                        return Err(Error::Unsupported);
                    }
                    self.stage = Stage::Markers;
                }
                Stage::Markers => {
                    let planned = self.mode != Mode::Open;
                    self.segment(&mut io, out.len())?;
                    if !planned && self.mode == Mode::Kept {
                        // The scans write the coefficients that are not
                        // zero; the last cover's pixels are here.
                        out[self.store as usize..].fill(0);
                    }
                }
                Stage::Scan => {
                    self.unit(&mut io, planes, out)?;
                    if self.scan.x == 0 && self.mode != Mode::Kept {
                        // A row of MCUs is in the planes.
                        let my = self.scan.y - 1;
                        self.rows(planes, sums, out, my, 0..u32::MAX);
                    }
                    if self.scan.y == self.scan.down {
                        match self.mode {
                            Mode::Kept => {
                                self.bits.reset();
                                self.stage = Stage::Markers;
                            }
                            _ => self.stage = Stage::Done,
                        }
                    }
                }
                Stage::Finish => {
                    // An MCU row's transform, then its pixel rows a few
                    // at a time: each is a unit of work between checks.
                    let my = self.next_row;
                    let unit = self.vmax * self.k;
                    let rows = unit.min(self.sh - my * unit);
                    if self.part == 0 {
                        self.restore(planes, out, my);
                        self.part = 1;
                    } else {
                        let from = self.part - 1;
                        let to = (from + FINISH_ROWS).min(rows);
                        self.rows(planes, sums, out, my, from..to);
                        self.part = to + 1;
                    }
                    if self.part > rows {
                        self.part = 0;
                        self.next_row += 1;
                    }
                    if self.next_row == self.mcus_y {
                        self.stage = Stage::Done;
                    }
                }
                Stage::Done => return Ok(Some((self.dw as u16, self.dh as u16))),
            }
            if self.stage != Stage::Done && !io.host.more() {
                return Ok(None);
            }
        }
    }

    /// One marker segment, or a scan's header.
    fn segment<H: Host>(&mut self, io: &mut Io<'_, H>, out_len: usize) -> Result<(), Error> {
        let r = &mut self.bits;
        let m = r.marker_or_pause(io, true)?;
        match m {
            // The slice ended inside entropy data: go on next time.
            0 => {}
            0xC0..=0xC2 => {
                if self.ncomp != 0 {
                    return Err(Error::Corrupt);
                }
                let _len = r.word(io)?;
                if r.byte(io)? != 8 {
                    return Err(Error::Unsupported);
                }
                self.progressive = m == 0xC2;
                self.height = r.word(io)?;
                self.width = r.word(io)?;
                let n = r.byte(io)?;
                if !(n == 1 || n == 3) || self.width == 0 || self.height == 0 {
                    return Err(Error::Unsupported);
                }
                for c in &mut self.comps[..usize::from(n)] {
                    c.id = r.byte(io)?;
                    let hv = r.byte(io)?;
                    (c.h, c.v) = (hv >> 4, hv & 15);
                    c.quant = r.byte(io)? & 3;
                    if !(1..=2).contains(&c.h) || !(1..=2).contains(&c.v) {
                        return Err(Error::Unsupported);
                    }
                }
                self.ncomp = n;
            }
            0xC3..=0xCF if m != 0xC4 && m != 0xC8 && m != 0xCC => {
                return Err(Error::Unsupported);
            }
            0xC4 => {
                let mut len = usize::from(r.word(io)?).saturating_sub(2);
                while len > 17 {
                    let tc_th = r.byte(io)?;
                    if tc_th & 0xEE != 0 {
                        return Err(Error::Unsupported);
                    }
                    let table = &mut self.huffman[usize::from((tc_th >> 4 & 1) << 1 | (tc_th & 1))];
                    let mut counts = [0u8; 17];
                    let mut total = 0;
                    for c in &mut counts[1..] {
                        *c = r.byte(io)?;
                        total += usize::from(*c);
                    }
                    if total > VALUES {
                        return Err(Error::Unsupported);
                    }
                    for v in &mut table.values[..total] {
                        *v = r.byte(io)?;
                    }
                    let (mut code, mut index) = (0u32, 0u16);
                    for (l, &n) in counts.iter().enumerate().skip(1) {
                        table.delta[l] = index.wrapping_sub(code as u16);
                        code += u32::from(n);
                        index += u16::from(n);
                        table.limit[l] = code << (16 - l);
                        code <<= 1;
                    }
                    let mut l = 1;
                    for (b, h) in table.hint.iter_mut().enumerate() {
                        while l < 17 && table.limit[l] as usize <= b << (16 - HINT_BITS) {
                            l += 1;
                        }
                        *h = l as u8;
                    }
                    len = len.saturating_sub(17 + total);
                }
                r.skip(io, len as u32)?;
            }
            0xDB => {
                let mut len = usize::from(r.word(io)?).saturating_sub(2);
                while len > 0 {
                    let pq_tq = r.byte(io)?;
                    let table = &mut self.quant[usize::from(pq_tq & 3)];
                    for &z in &ZIGZAG {
                        table[usize::from(z)] = if pq_tq >> 4 == 0 {
                            u16::from(r.byte(io)?)
                        } else {
                            r.word(io)?
                        };
                    }
                    len = len.saturating_sub(if pq_tq >> 4 == 0 { 65 } else { 129 });
                }
            }
            0xDD => {
                r.word(io)?;
                self.restart = r.word(io)?;
            }
            0xDA => self.start_scan(io, out_len)?,
            0xD9 => match self.mode {
                Mode::Kept => {
                    self.next_row = 0;
                    self.stage = Stage::Finish;
                }
                _ => return Err(Error::Corrupt),
            },
            0xD0..=0xD7 | 0x01 => {}
            _ => {
                let len = r.word(io)?;
                r.skip(io, u32::from(len).saturating_sub(2))?;
            }
        }
        Ok(())
    }

    /// A scan's header; the first one also decides how the file decodes.
    fn start_scan<H: Host>(&mut self, io: &mut Io<'_, H>, out_len: usize) -> Result<(), Error> {
        let r = &mut self.bits;
        let _len = r.word(io)?;
        let ns = r.byte(io)?;
        let ncomp = usize::from(self.ncomp);
        if ncomp == 0 || ns == 0 || usize::from(ns) > ncomp {
            return Err(Error::Corrupt);
        }
        let mut scan = NO_SCAN;
        scan.ns = ns;
        for i in 0..usize::from(ns) {
            let id = r.byte(io)?;
            let tables = r.byte(io)?;
            let c = self.comps[..ncomp]
                .iter()
                .position(|c| c.id == id)
                .ok_or(Error::Corrupt)?;
            if tables & 0xEE != 0 {
                return Err(Error::Unsupported);
            }
            scan.comps[i] = c as u8;
            let c = &mut self.comps[c];
            (c.dc, c.ac) = ((tables >> 4) & 1, 2 | (tables & 1));
        }
        scan.ss = r.byte(io)?;
        scan.se = r.byte(io)?;
        let a = r.byte(io)?;
        (scan.ah, scan.al) = (a >> 4, a & 15);
        if self.progressive {
            let dc = scan.ss == 0;
            if (dc && scan.se != 0)
                || (!dc && (ns != 1 || scan.se < scan.ss || scan.se > 63))
                || scan.al > 13
            {
                return Err(Error::Corrupt);
            }
        } else if usize::from(ns) != ncomp {
            return Err(Error::Unsupported);
        }
        if self.mode == Mode::Open {
            self.plan(&scan, out_len)?;
        }
        for c in &mut self.comps[..ncomp] {
            c.pred = 0;
        }
        // One component is never interleaved: an MCU is one block.
        let one = ns == 1;
        let c = self.comps[usize::from(scan.comps[0])];
        (scan.across, scan.down) = if one && ncomp > 1 {
            (c.blocks_x, c.blocks_y)
        } else {
            (self.mcus_x, self.mcus_y)
        };
        scan.todo = self.restart;
        self.scan = scan;
        self.bits.reset();
        self.stage = Stage::Scan;
        // A scan that refines AC coefficients needs the history of every
        // one, which the kept bands do not have: it is passed over.
        if self.mode == Mode::Kept && scan.ss > 0 && scan.ah > 0 {
            self.stage = Stage::Markers;
        }
        Ok(())
    }

    /// The scale and the mode, from the frame and its first scan.
    fn plan(&mut self, scan: &Scan, out_len: usize) -> Result<(), Error> {
        let ncomp = usize::from(self.ncomp);
        if ncomp == 1 {
            (self.comps[0].h, self.comps[0].v) = (1, 1);
        }
        let comps = &self.comps[..ncomp];
        let hmax = u32::from(comps.iter().map(|c| c.h).max().unwrap_or(1));
        let vmax = u32::from(comps.iter().map(|c| c.v).max().unwrap_or(1));
        let (w, h) = (u32::from(self.width), u32::from(self.height));
        let mcus_x = w.div_ceil(8 * hmax);
        let mcus_y = h.div_ceil(8 * vmax);
        let (dw, dh) = fit(self.width, self.height, self.max);
        let (dw, dh) = (u32::from(dw), u32::from(dh));
        // The smallest reduction that still leaves at least the output size.
        let mut need = 8;
        while need > 1 && w * need / 8 >= 2 * dw && h * need / 8 >= 2 * dh {
            need /= 2;
        }
        let planes = |k: u32| -> u32 {
            comps
                .iter()
                .map(|c| mcus_x * u32::from(c.h) * k * u32::from(c.v) * k)
                .sum()
        };
        // Blocks of each component's MCU row, at k x k coefficients.
        let row_blocks: u32 = comps.iter().map(|c| mcus_x * u32::from(c.h * c.v)).sum();
        let geometry = |k: u32| -> (u32, u32, u32, u32) {
            let (sw, sh) = ((w * k).div_ceil(8), (h * k).div_ceil(8));
            let (dw, dh) = if sw < dw || sh < dh {
                let (a, b) = fit(sw as u16, sh as u16, self.max);
                (u32::from(a), u32::from(b))
            } else {
                (dw, dh)
            };
            (sw, sh, dw, dh)
        };
        // Whether k x k coefficients of every block fit at the output's
        // end, below every row of output written before they are read.
        let keeps = |k: u32| -> bool {
            let row = row_blocks * k * k;
            let total = row as usize * mcus_y as usize;
            let (_, sh, dw, dh) = geometry(k);
            if total > out_len || planes(k) as usize > PLANES {
                return false;
            }
            let store = (out_len - total) as u32;
            (0..mcus_y).all(|my| {
                let pushed = ((my + 1) * vmax * k).min(sh);
                let written = (pushed * dh / sh + 1).min(dh);
                dw * written <= store + (my + 1) * row
            })
        };
        let all_dc = scan.ss == 0 && scan.ah == 0 && usize::from(scan.ns) == ncomp;
        let (mode, k) = if !self.progressive {
            let mut k = need;
            while planes(k) as usize > PLANES {
                if k == 1 {
                    return Err(Error::TooWide);
                }
                k /= 2;
            }
            (Mode::Baseline, k)
        } else if need == 1 && all_dc {
            (Mode::Streamed, 1)
        } else {
            let mut k = need;
            while k > 1 && !keeps(k) {
                k /= 2;
            }
            if k == 1 && all_dc {
                (Mode::Streamed, 1)
            } else if keeps(k) {
                (Mode::Kept, k)
            } else {
                return Err(Error::Unsupported);
            }
        };
        if planes(k) as usize > PLANES {
            return Err(Error::TooWide);
        }
        let (sw, sh, dw, dh) = geometry(k);
        if out_len < (dw * dh) as usize {
            return Err(Error::TooWide);
        }
        let (mut at, mut in_row) = (0, 0);
        for c in &mut self.comps[..ncomp] {
            let (ch, cv) = (u32::from(c.h), u32::from(c.v));
            c.stride = mcus_x * ch * k;
            c.plane = at;
            at += c.stride * cv * k;
            c.across = mcus_x * ch;
            c.in_row = in_row;
            in_row += c.across * cv * k * k;
            c.blocks_x = (w * ch).div_ceil(hmax).div_ceil(8);
            c.blocks_y = (h * cv).div_ceil(vmax).div_ceil(8);
        }
        self.row_store = in_row;
        self.store = (out_len as u32).saturating_sub(in_row * mcus_y);
        (self.mode, self.k, self.planes) = (mode, k, at);
        self.last = ZIGZAG.iter().rposition(|&z| kept(z, k)).unwrap_or(0) as u8;
        (self.hmax, self.vmax, self.mcus_x, self.mcus_y) = (hmax, vmax, mcus_x, mcus_y);
        (self.sw, self.sh, self.dw, self.dh) = (sw, sh, dw, dh);
        self.room = sh;
        Ok(())
    }

    /// One unit of the scan: an MCU, or a block of a one-component scan.
    fn unit<H: Host>(
        &mut self,
        io: &mut Io<'_, H>,
        planes: &mut [u8],
        out: &mut [u16],
    ) -> Result<(), Error> {
        if self.restart > 0 {
            if self.scan.todo == 0 {
                self.bits.reset();
                if !(0xD0..=0xD7).contains(&self.bits.marker(io)?) {
                    return Err(Error::Corrupt);
                }
                for c in &mut self.comps {
                    c.pred = 0;
                }
                self.scan.eobrun = 0;
                self.scan.todo = self.restart;
            }
            self.scan.todo -= 1;
        }
        let (ux, uy) = (self.scan.x, self.scan.y);
        if self.scan.ns == 1 && self.ncomp > 1 {
            let c = usize::from(self.scan.comps[0]);
            self.block(io, planes, out, c, ux, uy)?;
        } else {
            for i in 0..usize::from(self.scan.ns) {
                let c = usize::from(self.scan.comps[i]);
                let (h, v) = (u32::from(self.comps[c].h), u32::from(self.comps[c].v));
                for by in 0..v {
                    for bx in 0..h {
                        self.block(io, planes, out, c, ux * h + bx, uy * v + by)?;
                    }
                }
            }
        }
        self.scan.x += 1;
        if self.scan.x == self.scan.across {
            self.scan.x = 0;
            self.scan.y += 1;
        }
        Ok(())
    }

    /// Block (`bx`, `by`) of component `c`, in the component's blocks.
    fn block<H: Host>(
        &mut self,
        io: &mut Io<'_, H>,
        planes: &mut [u8],
        out: &mut [u16],
        c: usize,
        bx: u32,
        by: u32,
    ) -> Result<(), Error> {
        let k = self.k;
        let comp = self.comps[c];
        let q = &self.quant[usize::from(comp.quant)];
        let s = self.scan;
        if self.mode == Mode::Kept {
            let at = self.kept_at(c, bx, by) as usize;
            let coefs = out
                .get_mut(at..at + (k * k) as usize)
                .ok_or(Error::Corrupt)?;
            return self.progressive_block(io, coefs, c, &s);
        }
        let mut coef = [0i32; 64];
        let size = u32::from(self.bits.decode(io, &self.huffman[usize::from(comp.dc)])?);
        let diff = extend(self.bits.bits(io, size)?, size);
        let pred = comp.pred.wrapping_add(diff);
        self.comps[c].pred = pred;
        if self.mode == Mode::Streamed {
            coef[0] = dequant(pred << s.al, q[0]);
        } else {
            coef[0] = dequant(pred, q[0]);
            self.ac(io, &comp, &mut coef)?;
        }
        // Planes hold one MCU row: rows of blocks of it.
        let at = (comp.plane + (by % u32::from(comp.v)) * k * comp.stride + bx * k) as usize;
        let plane = planes.get_mut(at..).ok_or(Error::Corrupt)?;
        idct(&mut coef, k, plane, comp.stride as usize);
        Ok(())
    }

    /// A block's AC coefficients (F.2.2.2), the lowest `k` x `k` of them
    /// dequantized into `coef`. The bit reader lives in locals here, which
    /// the loop keeps in registers; `need` gets it back through `self`.
    fn ac<H: Host>(
        &mut self,
        io: &mut Io<'_, H>,
        comp: &Component,
        coef: &mut [i32; 64],
    ) -> Result<(), Error> {
        let (k, last) = (self.k, usize::from(self.last));
        let h = &self.huffman[usize::from(comp.ac)];
        let q = &self.quant[usize::from(comp.quant)];
        let r = &mut self.bits;
        let (mut bits, mut count, mut at, mut len) = (r.bits, r.count, r.at, r.len);
        // At least `$n` (up to 16) bits held, as `Bits::fill`.
        macro_rules! hold {
            ($n:expr) => {
                if count < $n {
                    let a = usize::from(at);
                    if r.marker == 0
                        && a + 2 <= usize::from(len)
                        && io.buf[a] != 0xFF
                        && io.buf[a + 1] != 0xFF
                    {
                        bits = bits << 16 | u32::from(io.buf[a]) << 8 | u32::from(io.buf[a + 1]);
                        at += 2;
                        count += 16;
                    } else {
                        (r.bits, r.count, r.at) = (bits, count, at);
                        r.need(io, $n)?;
                        (bits, count, at, len) = (r.bits, r.count, r.at, r.len);
                    }
                }
            };
        }
        let mut i = 1;
        while i < 64 {
            hold!(16);
            let peek = bits >> (count - 16) & 0xFFFF;
            let mut l = usize::from(h.hint[(peek >> (16 - HINT_BITS)) as usize]);
            while l < 17 && peek >= h.limit[l] {
                l += 1;
            }
            if l == 17 {
                return Err(Error::Corrupt);
            }
            count -= l as u32;
            let at_value = ((peek >> (16 - l)) + u32::from(h.delta[l])) as u16 as usize;
            if at_value >= VALUES {
                return Err(Error::Corrupt);
            }
            let rs = h.values[at_value];
            let (run, size) = (usize::from(rs >> 4), u32::from(rs & 15));
            if size == 0 {
                if run != 15 {
                    break;
                }
                i += 16;
                continue;
            }
            i += run;
            if i > 63 {
                return Err(Error::Corrupt);
            }
            hold!(size);
            count -= size;
            // Past the lowest k x k only a coefficient's length counts.
            if i <= last {
                let z = ZIGZAG[i];
                if kept(z, k) {
                    let v = extend(bits >> count & ((1 << size) - 1), size);
                    // |v| < 2^15 and q < 2^16: the product fits.
                    coef[usize::from(z)] = (v * i32::from(q[usize::from(z)])).clamp(-8191, 8191);
                }
            }
            i += 1;
        }
        (r.bits, r.count, r.at) = (bits, count, at);
        Ok(())
    }

    /// Where block (`bx`, `by`) of component `c` keeps its coefficients.
    fn kept_at(&self, c: usize, bx: u32, by: u32) -> u32 {
        let comp = &self.comps[c];
        let (v, k2) = (u32::from(comp.v), self.k * self.k);
        self.store + (by / v) * self.row_store + comp.in_row + ((by % v) * comp.across + bx) * k2
    }

    /// One block of a progressive scan into its kept coefficients (G.1.2).
    fn progressive_block<H: Host>(
        &mut self,
        io: &mut Io<'_, H>,
        coefs: &mut [u16],
        c: usize,
        s: &Scan,
    ) -> Result<(), Error> {
        let k = self.k;
        let comp = self.comps[c];
        if s.ss == 0 {
            if s.ah == 0 {
                let size = u32::from(self.bits.decode(io, &self.huffman[usize::from(comp.dc)])?);
                let pred = comp
                    .pred
                    .wrapping_add(extend(self.bits.bits(io, size)?, size));
                self.comps[c].pred = pred;
                coefs[0] = (pred << s.al).clamp(-32768, 32767) as i16 as u16;
            } else if self.bits.bits(io, 1)? == 1 {
                coefs[0] |= 1 << s.al;
            }
            return Ok(());
        }
        if self.scan.eobrun > 0 {
            self.scan.eobrun -= 1;
            return Ok(());
        }
        let ac = &self.huffman[usize::from(comp.ac)];
        // The middle of the range a coefficient's first scan leaves.
        let half = ((1 << s.al) - 1) >> 1;
        let mut i = usize::from(s.ss);
        while i <= usize::from(s.se) {
            let rs = self.bits.decode(io, ac)?;
            let (run, size) = (u32::from(rs >> 4), u32::from(rs & 15));
            if size == 0 {
                if run < 15 {
                    self.scan.eobrun = (1 << run) - 1 + self.bits.bits(io, run)?;
                    break;
                }
                i += 16;
                continue;
            }
            i += run as usize;
            if i > usize::from(s.se) {
                return Err(Error::Corrupt);
            }
            let v = extend(self.bits.bits(io, size)?, size);
            let z = ZIGZAG[i];
            if kept(z, k) {
                let m = (v.abs() << s.al) + half;
                let v = if v < 0 { -m } else { m };
                coefs[(u32::from(z >> 3) * k + u32::from(z & 7)) as usize] =
                    v.clamp(-32768, 32767) as i16 as u16;
            }
            i += 1;
        }
        Ok(())
    }

    /// MCU row `my` of the kept coefficients, transformed into the planes.
    fn restore(&self, planes: &mut [u8], out: &[u16], my: u32) {
        let k = self.k;
        for (c, comp) in self.comps[..usize::from(self.ncomp)].iter().enumerate() {
            let q = &self.quant[usize::from(comp.quant)];
            for by in 0..u32::from(comp.v) {
                for bx in 0..comp.across {
                    let at = self.kept_at(c, bx, my * u32::from(comp.v) + by) as usize;
                    let mut coef = [0i32; 64];
                    for (i, &v) in out[at..at + (k * k) as usize].iter().enumerate() {
                        let z = (i as u32 / k * 8 + i as u32 % k) as usize;
                        coef[z] = dequant(i32::from(v as i16), q[z]);
                    }
                    let p = (comp.plane + by * k * comp.stride + bx * k) as usize;
                    idct(&mut coef, k, &mut planes[p..], comp.stride as usize);
                }
            }
        }
    }

    /// Pixel rows `part` of the planes' MCU row `my` as RGB rows, into
    /// the box filter, in order.
    fn rows(
        &mut self,
        planes: &[u8],
        sums: &mut [u32],
        out: &mut [u16],
        my: u32,
        part: core::ops::Range<u32>,
    ) {
        let unit = self.vmax * self.k;
        let rows = unit.min(self.sh - my * unit).min(part.end);
        let all = self.comps;
        let comps = &all[..usize::from(self.ncomp)];
        let (hmax, vmax) = (self.hmax, self.vmax);
        let (sw, dw) = (self.sw, self.dw);
        let (sums, across) = sums.split_at_mut(3 * MAX_SIDE);
        // SAFETY: the same memory, any bits valid both ways, u16 alignment 2.
        let across = unsafe {
            core::slice::from_raw_parts_mut(across.as_mut_ptr().cast::<u16>(), 3 * MAX_SIDE)
        };
        // A column's sum is `sw` weights of 8 bits; this times it, over
        // 2^16, is the average in 256ths. 255 * 2^24 and the half fit.
        let scale = (1 << 24) / sw;
        for py in part.start..rows {
            // A component's plane row for this pixel row, and whether its
            // columns are half as many as the widest's.
            let line = |c: &Component| {
                let cy = if u32::from(c.v) < vmax { py / 2 } else { py };
                let from = (c.plane + cy * c.stride) as usize;
                (
                    &planes[from..from + c.stride as usize],
                    u32::from(u32::from(c.h) < hmax),
                )
            };
            let (luma, sl) = line(&comps[0]);
            let chroma = (comps.len() > 1).then(|| (line(&comps[1]), line(&comps[2])));
            // Each reduced pixel is `dw` wide and each column `sw`, so a
            // pixel over an edge gives each column its share.
            let (mut ox, mut room) = (0, sw);
            let mut sum = [0u32; 3];
            for x in 0..sw as usize {
                let y = i32::from(luma[x >> sl]);
                let rgb = match chroma {
                    None => [y, y, y],
                    Some(((cb, sb), (cr, sr))) => {
                        let (cb, cr) = (i32::from(cb[x >> sb]) - 128, i32::from(cr[x >> sr]) - 128);
                        // JFIF's conversion in 16-bit fixed point, rounded.
                        let red = y + ((91_881 * cr + 32_768) >> 16);
                        let green = y - ((22_554 * cb + 46_802 * cr - 32_768) >> 16);
                        let blue = y + ((116_130 * cb + 32_768) >> 16);
                        [red, green, blue].map(|v| v.clamp(0, 255))
                    }
                };
                let mut wide = dw;
                while wide >= room {
                    for ((t, s), v) in across[ox * 3..][..3].iter_mut().zip(&mut sum).zip(rgb) {
                        *t = (((*s + v as u32 * room) * scale + 0x8000) >> 16) as u16;
                        *s = 0;
                    }
                    ox += 1;
                    wide -= room;
                    room = sw;
                }
                room -= wide;
                for (s, v) in sum.iter_mut().zip(rgb) {
                    *s += v as u32 * wide;
                }
            }
            let across = &across[..dw as usize * 3];
            let mut tall = self.dh;
            while tall >= self.room {
                for (t, &v) in sums.iter_mut().zip(across) {
                    *t += u32::from(v) * self.room;
                }
                tall -= self.room;
                self.room = self.sh;
                self.emit(sums, out);
            }
            self.room -= tall;
            if tall > 0 {
                for (t, &v) in sums.iter_mut().zip(across) {
                    *t += u32::from(v) * tall;
                }
            }
        }
    }

    /// The output row being summed, written and cleared.
    fn emit(&mut self, sums: &mut [u32], out: &mut [u16]) {
        let (dw, dh, sh) = (self.dw, self.dh, self.sh);
        let y = self.row;
        if y >= dh {
            return;
        }
        self.row += 1;
        let toned = self.toned();
        let band = (dw.min(dh) / 8).max(1);
        let edge = y < band || y >= dh - band;
        let line = &mut out[(y * dw) as usize..((y + 1) * dw) as usize];
        for ((x, p), s) in (0..).zip(line).zip(sums.chunks_exact_mut(3)) {
            // The average in 256ths of 8 bits.
            let v = [0, 1, 2].map(|i| (s[i] + sh / 2) / sh);
            s.fill(0);
            if edge || x < band || x >= dw - band {
                for (t, v) in self.frame.iter_mut().zip(v) {
                    *t += (v + 128) >> 8;
                }
                self.frame[3] += 1;
            }
            let [r, g, b] = if toned {
                // Green carries most of the light, so the other two take
                // the opposite threshold and the pattern shows less.
                let t = DITHER[(y & 3) as usize][(x & 3) as usize];
                [
                    level(v[0], 31, 240 - t),
                    level(v[1], 63, t),
                    level(v[2], 31, 240 - t),
                ]
            } else {
                let c = |v: u32, max: u32| (((v + 128) >> 8) * max + 127) / 255;
                [c(v[0], 31), c(v[1], 63), c(v[2], 31)]
            };
            *p = (r << 11 | g << 5 | b) as u16;
        }
    }
}

/// The thresholds of a 4 x 4 ordered dither, in 256ths of a step.
const DITHER: [[u32; 4]; 4] = [
    [0, 128, 32, 160],
    [192, 64, 224, 96],
    [48, 176, 16, 144],
    [240, 112, 208, 80],
];

/// `v`, in 256ths of 8 bits, with a fifth more contrast about its middle, as
/// a level of `max` + 1: the level above it where `v` lies past `t` 256ths
/// of the step.
fn level(v: u32, max: u32, t: u32) -> u32 {
    let v = (v * 6 / 5).saturating_sub(255 * 256 / 10).min(255 * 256);
    ((v * max / 255 + t + 8) >> 8).min(max)
}

/// Work words as bytes.
fn bytes(words: &mut [u32]) -> &mut [u8] {
    // SAFETY: the same memory, any bits valid both ways, u8 alignment 1.
    unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast(), words.len() * 4) }
}

/// A decoder with its work words, for decoding in one call.
pub struct Scratch {
    pub decoder: Decoder,
    pub work: [u32; WORK],
}

impl Scratch {
    pub const fn new() -> Self {
        Self {
            decoder: Decoder::new(),
            work: [0; WORK],
        }
    }
}

impl Default for Scratch {
    fn default() -> Self {
        Self::new()
    }
}

/// Decodes the JPEG `host` reads into `out` (at least `max * max`
/// pixels; a progressive file keeps its coefficients in it too, so a
/// larger one shows more of them), at most `max` (up to [`MAX_SIDE`]) on
/// a side, ignoring [`Host::more`]. Returns the picture's size in `out`.
pub fn decode<H: Host>(
    host: &mut H,
    scratch: &mut Scratch,
    out: &mut [u16],
    max: u16,
) -> Result<(u16, u16), Error> {
    scratch.decoder.start(max);
    finish(host, scratch, out)
}

/// [`decode`] for the player's box ([`Decoder::start_shown`]).
pub fn decode_shown<H: Host>(
    host: &mut H,
    scratch: &mut Scratch,
    out: &mut [u16],
    max: u16,
) -> Result<(u16, u16), Error> {
    scratch.decoder.start_shown(max);
    finish(host, scratch, out)
}

fn finish<H: Host>(
    host: &mut H,
    scratch: &mut Scratch,
    out: &mut [u16],
) -> Result<(u16, u16), Error> {
    let Scratch { decoder, work } = scratch;
    loop {
        if let Some(size) = decoder.step(host, work, out)? {
            return Ok(size);
        }
    }
}
