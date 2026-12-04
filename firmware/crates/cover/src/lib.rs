//! Cover art for the interface: a baseline JPEG, read as a stream and
//! decoded straight into RGB565 at most `max` pixels on a side, aspect
//! kept, never enlarged.
//!
//! Written for this firmware (no code taken from elsewhere), after ITU-T
//! T.81: sequential Huffman DCT (SOF0 and SOF1), 8-bit samples, one or
//! three components with any sampling up to 2 x 2, restart intervals.
//! Progressive and arithmetic-coded files are refused, and the interface
//! shows its no-art tile for them.
//!
//! Memory is the caller's [`Scratch`] (about 13 KB): one MCU row of the
//! component planes, the Huffman and quantisation tables and one output
//! row of sums. A large picture is first reduced in the DCT's own blocks
//! (each 8 x 8 block averaged to 4 x 4, 2 x 2 or 1 x 1) so an MCU row
//! fits, then box-filtered to the output size. Every step is integer, so
//! the device and the simulator decode a file to the same pixels.

#![no_std]

/// Where the compressed bytes come from, and a chance to do other work
/// between rows of blocks (the device keeps its audio fed).
pub trait Host {
    /// Reads up to `buf.len()` bytes; 0 at the end or on an error.
    fn read(&mut self, buf: &mut [u8]) -> usize;
    fn idle(&mut self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a JPEG, or one this decoder does not take (progressive, 12-bit,
    /// arithmetic coding, four components).
    Unsupported,
    /// The stream ended or broke inside the picture.
    Corrupt,
    /// Too wide for the planes even at an eighth of its size.
    TooWide,
}

/// Bytes of component planes: one MCU row.
pub const PLANES: usize = 9 * 1024;
/// The largest output side.
pub const MAX_SIDE: usize = 256;
/// Bytes the host is asked for at a time: eight card sectors, so a host
/// that reads a card can send one multiple-block read for each.
const INPUT: usize = 4096;

#[derive(Clone, Copy)]
struct Huffman {
    /// Codes of each length 1..=16: the first code, and where its values
    /// start in `values`; `max` is one past the last code (0: none).
    first: [u16; 17],
    max: [u32; 17],
    index: [u8; 17],
    values: [u8; 256],
}

const NO_TABLE: Huffman = Huffman {
    first: [0; 17],
    max: [0; 17],
    index: [0; 17],
    values: [0; 256],
};

#[derive(Clone, Copy, Default)]
struct Component {
    id: u8,
    h: u8,
    v: u8,
    quant: u8,
    dc: u8,
    ac: u8,
    pred: i32,
    /// Plane offset and stride, at the reduced size.
    plane: usize,
    stride: usize,
}

/// The decoder's working memory: keep it in a static.
pub struct Scratch {
    planes: [u8; PLANES],
    huffman: [Huffman; 4],
    quant: [[u16; 64]; 4],
    sums: [[u32; 4]; MAX_SIDE],
    input: [u8; INPUT],
}

impl Scratch {
    pub const fn new() -> Self {
        Self {
            planes: [0; PLANES],
            huffman: [NO_TABLE; 4],
            quant: [[0; 64]; 4],
            sums: [[0; 4]; MAX_SIDE],
            input: [0; INPUT],
        }
    }
}

impl Default for Scratch {
    fn default() -> Self {
        Self::new()
    }
}

/// The natural position of each zigzag index.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Bytes in, through a small buffer, then bits of entropy-coded data with
/// the 0xFF 0x00 stuffing taken out. A marker ends the bits: past it the
/// reader yields zeros and keeps the marker for the next segment.
struct Reader<'s, H> {
    host: &'s mut H,
    buf: &'s mut [u8; INPUT],
    at: usize,
    len: usize,
    bits: u32,
    count: u32,
    marker: Option<u8>,
    ended: bool,
    /// Zero bytes fed since the entropy data stopped at a marker.
    fill: u32,
}

/// Zero bytes the entropy decoder may take past a marker before the image
/// counts as corrupt. A slightly short scan still decodes; a header that
/// claims far more picture than the data holds stops here instead of
/// decoding zeros for minutes.
const FILL_LIMIT: u32 = 256;

impl<H: Host> Reader<'_, H> {
    fn byte(&mut self) -> Result<u8, Error> {
        if self.at == self.len {
            self.len = self.host.read(self.buf);
            self.at = 0;
            if self.len == 0 {
                return Err(Error::Corrupt);
            }
        }
        self.at += 1;
        Ok(self.buf[self.at - 1])
    }

    fn word(&mut self) -> Result<u16, Error> {
        Ok(u16::from(self.byte()?) << 8 | u16::from(self.byte()?))
    }

    fn skip(&mut self, mut n: usize) -> Result<(), Error> {
        while n > 0 {
            self.byte()?;
            n -= 1;
        }
        Ok(())
    }

    /// The next marker's code, skipping fill bytes.
    fn marker(&mut self) -> Result<u8, Error> {
        if let Some(m) = self.marker.take() {
            return Ok(m);
        }
        loop {
            if self.byte()? != 0xFF {
                continue;
            }
            let mut m = self.byte()?;
            while m == 0xFF {
                m = self.byte()?;
            }
            if m != 0 {
                return Ok(m);
            }
        }
    }

    fn reset_bits(&mut self) {
        (self.bits, self.count, self.fill) = (0, 0, 0);
    }

    fn bit(&mut self) -> Result<u32, Error> {
        if self.count == 0 {
            let mut b = 0;
            if self.marker.is_none() && !self.ended {
                b = self.byte()?;
                if b == 0xFF {
                    let next = self.byte()?;
                    if next != 0 {
                        self.marker = Some(next);
                        b = 0;
                    }
                }
            }
            if self.marker.is_some() || self.ended {
                self.fill += 1;
                if self.fill > FILL_LIMIT {
                    return Err(Error::Corrupt);
                }
            }
            (self.bits, self.count) = (u32::from(b), 8);
        }
        self.count -= 1;
        Ok(self.bits >> self.count & 1)
    }

    fn bits(&mut self, n: u32) -> Result<u32, Error> {
        let mut v = 0;
        for _ in 0..n {
            v = v << 1 | self.bit()?;
        }
        Ok(v)
    }

    fn decode(&mut self, h: &Huffman) -> Result<u8, Error> {
        let mut code = 0u32;
        for len in 1..17 {
            code = code << 1 | self.bit()?;
            if code < h.max[len] {
                let i = usize::from(h.index[len]) + (code - u32::from(h.first[len])) as usize;
                return Ok(h.values[i]);
            }
        }
        Err(Error::Corrupt)
    }
}

/// A coefficient's value from its category and extra bits (F.2.2.1).
fn extend(v: u32, size: u32) -> i32 {
    if size == 0 {
        0
    } else if v < 1 << (size - 1) {
        v as i32 - (1 << size) + 1
    } else {
        v as i32
    }
}

/// One dimension of the inverse DCT on 8 values `stride` apart, with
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

/// A block's 8 x 8 samples (level shifted, clamped), averaged down to
/// `side` x `side` and written into a plane.
fn idct(c: &mut [i32; 64], side: usize, out: &mut [u8], stride: usize) {
    for col in 0..8 {
        idct_1d(c, col, 8, 10, 1 << 9);
    }
    for row in 0..8 {
        // 12 bits from the rows, 2 kept from the columns, 3 of the scale.
        idct_1d(c, row * 8, 1, 17, (1 << 16) + (128 << 17));
    }
    let k = 8 / side;
    for y in 0..side {
        for x in 0..side {
            let mut sum = 0;
            for dy in 0..k {
                for dx in 0..k {
                    sum += c[(y * k + dy) * 8 + x * k + dx].clamp(0, 255);
                }
            }
            out[y * stride + x] = ((sum + (k * k / 2) as i32) / (k * k) as i32) as u8;
        }
    }
}

/// Box-filters rows of RGB into the output, one output row of sums.
struct Shrink<'a> {
    sums: &'a mut [[u32; 4]; MAX_SIDE],
    out: &'a mut [u16],
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
    row: usize,
    y: usize,
}

impl Shrink<'_> {
    fn push(&mut self, rgb: impl Fn(usize) -> [u8; 3]) {
        let oy = self.y * self.dh / self.sh;
        if oy != self.row {
            self.emit();
            self.row = oy;
        }
        for x in 0..self.sw {
            let s = &mut self.sums[x * self.dw / self.sw];
            let [r, g, b] = rgb(x);
            s[0] += u32::from(r);
            s[1] += u32::from(g);
            s[2] += u32::from(b);
            s[3] += 1;
        }
        self.y += 1;
    }

    fn emit(&mut self) {
        let line = &mut self.out[self.row * self.dw..(self.row + 1) * self.dw];
        for (p, s) in line.iter_mut().zip(self.sums.iter_mut()) {
            let n = s[3].max(1);
            let c = |v: u32, max: u32| ((v + n / 2) / n * max + 127) / 255;
            *p = (c(s[0], 31) << 11 | c(s[1], 63) << 5 | c(s[2], 31)) as u16;
            *s = [0; 4];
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

/// Decodes the JPEG `host` reads into `out` (at least `max * max`
/// pixels), at most `max` (up to [`MAX_SIDE`]) on a side. Returns the
/// picture's size in `out`.
pub fn decode<H: Host>(
    host: &mut H,
    scratch: &mut Scratch,
    out: &mut [u16],
    max: u16,
) -> Result<(u16, u16), Error> {
    let Scratch {
        planes,
        huffman,
        quant,
        sums,
        input,
    } = scratch;
    let mut r = Reader {
        host,
        buf: input,
        at: 0,
        len: 0,
        bits: 0,
        count: 0,
        marker: None,
        ended: false,
        fill: 0,
    };
    if r.word()? != 0xFFD8 {
        return Err(Error::Unsupported);
    }
    let mut comps = [Component::default(); 3];
    let (mut ncomp, mut width, mut height, mut restart) = (0usize, 0u16, 0u16, 0u16);
    loop {
        let m = r.marker()?;
        match m {
            0xC0 | 0xC1 => {
                let _len = r.word()?;
                if r.byte()? != 8 {
                    return Err(Error::Unsupported);
                }
                height = r.word()?;
                width = r.word()?;
                ncomp = usize::from(r.byte()?);
                if !(ncomp == 1 || ncomp == 3) || width == 0 || height == 0 {
                    return Err(Error::Unsupported);
                }
                for c in &mut comps[..ncomp] {
                    c.id = r.byte()?;
                    let hv = r.byte()?;
                    (c.h, c.v) = (hv >> 4, hv & 15);
                    c.quant = r.byte()? & 3;
                    if !(1..=2).contains(&c.h) || !(1..=2).contains(&c.v) {
                        return Err(Error::Unsupported);
                    }
                }
            }
            0xC2..=0xCF if m != 0xC4 && m != 0xC8 && m != 0xCC => {
                return Err(Error::Unsupported);
            }
            0xC4 => {
                let mut len = usize::from(r.word()?) - 2;
                while len > 17 {
                    let tc_th = r.byte()?;
                    let table = &mut huffman[usize::from((tc_th >> 4 & 1) << 1 | (tc_th & 1))];
                    let mut counts = [0u8; 17];
                    let mut total = 0;
                    for c in &mut counts[1..] {
                        *c = r.byte()?;
                        total += usize::from(*c);
                    }
                    if total > 256 {
                        return Err(Error::Corrupt);
                    }
                    for v in &mut table.values[..total] {
                        *v = r.byte()?;
                    }
                    let (mut code, mut index) = (0u32, 0usize);
                    for (l, &n) in counts.iter().enumerate().skip(1) {
                        table.first[l] = code as u16;
                        table.index[l] = index as u8;
                        code += u32::from(n);
                        index += usize::from(n);
                        table.max[l] = if n > 0 { code } else { 0 };
                        code <<= 1;
                    }
                    len -= 17 + total;
                }
            }
            0xDB => {
                let mut len = usize::from(r.word()?) - 2;
                while len > 0 {
                    let pq_tq = r.byte()?;
                    let table = &mut quant[usize::from(pq_tq & 3)];
                    for q in table.iter_mut() {
                        *q = if pq_tq >> 4 == 0 {
                            u16::from(r.byte()?)
                        } else {
                            r.word()?
                        };
                    }
                    len = len.saturating_sub(if pq_tq >> 4 == 0 { 65 } else { 129 });
                }
            }
            0xDD => {
                r.word()?;
                restart = r.word()?;
            }
            0xDA => break,
            0xD9 => return Err(Error::Corrupt),
            0xD0..=0xD7 | 0x01 => {}
            _ => {
                let len = usize::from(r.word()?);
                r.skip(len.saturating_sub(2))?;
            }
        }
    }
    // The scan header: every component, interleaved.
    let _len = r.word()?;
    let ns = usize::from(r.byte()?);
    if ncomp == 0 || ns != ncomp {
        return Err(Error::Unsupported);
    }
    for _ in 0..ns {
        let id = r.byte()?;
        let tables = r.byte()?;
        let c = comps[..ncomp]
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or(Error::Corrupt)?;
        (c.dc, c.ac) = ((tables >> 4) & 1, 2 | (tables & 1));
    }
    r.skip(3)?;
    if ncomp == 1 {
        // One component is never interleaved: an MCU is one block.
        (comps[0].h, comps[0].v) = (1, 1);
    }
    let comps = &mut comps[..ncomp];
    let hmax = usize::from(comps.iter().map(|c| c.h).max().unwrap_or(1));
    let vmax = usize::from(comps.iter().map(|c| c.v).max().unwrap_or(1));
    let (w, h) = (usize::from(width), usize::from(height));
    let mcus_x = w.div_ceil(8 * hmax);
    let mcus_y = h.div_ceil(8 * vmax);
    let (dw, dh) = fit(width, height, max.min(MAX_SIDE as u16));
    let (dw, dh) = (usize::from(dw), usize::from(dh));
    // The smallest reduction that still leaves at least the output size,
    // or more while the planes would not fit.
    let mut side = 8;
    while side > 1 && w * side / 8 >= 2 * dw && h * side / 8 >= 2 * dh {
        side /= 2;
    }
    let bytes = |side: usize| -> usize {
        comps
            .iter()
            .map(|c| mcus_x * usize::from(c.h) * side * usize::from(c.v) * side)
            .sum()
    };
    while bytes(side) > PLANES {
        if side == 1 {
            return Err(Error::TooWide);
        }
        side /= 2;
    }
    let mut at = 0;
    for c in comps.iter_mut() {
        c.stride = mcus_x * usize::from(c.h) * side;
        c.plane = at;
        at += c.stride * usize::from(c.v) * side;
    }
    let (sw, sh) = ((w * side).div_ceil(8), (h * side).div_ceil(8));
    if out.len() < dw * dh {
        return Err(Error::TooWide);
    }
    let mut shrink = Shrink {
        sums,
        out,
        sw,
        sh,
        dw,
        dh,
        row: 0,
        y: 0,
    };
    shrink.sums[..dw].fill([0; 4]);
    let mut todo = restart;
    let mut coef = [0i32; 64];
    for my in 0..mcus_y {
        for mx in 0..mcus_x {
            if restart > 0 {
                if todo == 0 {
                    r.reset_bits();
                    if !(0xD0..=0xD7).contains(&r.marker()?) {
                        return Err(Error::Corrupt);
                    }
                    for c in comps.iter_mut() {
                        c.pred = 0;
                    }
                    todo = restart;
                }
                todo -= 1;
            }
            for c in comps.iter_mut() {
                for by in 0..usize::from(c.v) {
                    for bx in 0..usize::from(c.h) {
                        coef.fill(0);
                        let size = u32::from(r.decode(&huffman[usize::from(c.dc)])?);
                        let diff = extend(r.bits(size)?, size);
                        c.pred += diff;
                        let q = &quant[usize::from(c.quant)];
                        coef[0] = c.pred * i32::from(q[0]);
                        let ac = &huffman[usize::from(c.ac)];
                        let mut k = 1;
                        while k < 64 {
                            let rs = r.decode(ac)?;
                            let (run, size) = (usize::from(rs >> 4), u32::from(rs & 15));
                            if size == 0 {
                                if run != 15 {
                                    break;
                                }
                                k += 16;
                                continue;
                            }
                            k += run;
                            if k > 63 {
                                return Err(Error::Corrupt);
                            }
                            coef[usize::from(ZIGZAG[k])] =
                                extend(r.bits(size)?, size) * i32::from(q[k]);
                            k += 1;
                        }
                        let x = (mx * usize::from(c.h) + bx) * side;
                        let y = by * side;
                        idct(
                            &mut coef,
                            side,
                            &mut planes[c.plane + y * c.stride + x..],
                            c.stride,
                        );
                    }
                }
            }
        }
        // The MCU row as RGB rows, into the box filter.
        let rows = (vmax * side).min(sh - my * vmax * side);
        for py in 0..rows {
            let comp_at = |c: &Component, x: usize| {
                let cy = py * usize::from(c.v) / vmax;
                let cx = x * usize::from(c.h) / hmax;
                i32::from(planes[c.plane + cy * c.stride + cx])
            };
            let ycc = &*comps;
            shrink.push(|x| {
                let y = comp_at(&ycc[0], x);
                if ycc.len() == 1 {
                    let v = y as u8;
                    return [v, v, v];
                }
                let (cb, cr) = (comp_at(&ycc[1], x) - 128, comp_at(&ycc[2], x) - 128);
                // JFIF's conversion in 16-bit fixed point, rounded.
                let red = y + ((91_881 * cr + 32_768) >> 16);
                let green = y - ((22_554 * cb + 46_802 * cr - 32_768) >> 16);
                let blue = y + ((116_130 * cb + 32_768) >> 16);
                [red, green, blue].map(|v| v.clamp(0, 255) as u8)
            });
        }
        r.host.idle();
    }
    shrink.emit();
    Ok((dw as u16, dh as u16))
}
