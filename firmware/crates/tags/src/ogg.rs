//! Ogg: the first logical stream's header packets, for Vorbis, Opus and
//! FLAC.

use crate::cover::Location;
use crate::vorbis::{self, Bytes, Place};
use crate::{Source, Tags, le32, read_full};

/// Packets of one logical stream, read in order across pages, or one run of
/// the file ([`Packets::plain`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Packets {
    /// The stream's serial, once a page of it was seen.
    serial: Option<u32>,
    /// The page being read, its number, and where the next one starts.
    page: u64,
    number: u32,
    next: u64,
    /// The packets that end in the page before the current one starts.
    pass: u32,
    /// The current packet's next byte, and how many follow it in the page.
    at: u64,
    left: u64,
    /// The packet ends with them.
    ends: bool,
    /// The page is a middle of the packet: this many bytes of it, else 0.
    whole: u64,
    /// Bytes read from the current packet, and those before this page.
    read: u64,
    before: u64,
}

impl Packets {
    /// In the stream that has a page at `page`: the packet after the first
    /// `pass` that end in that page. Nothing is read yet.
    pub(crate) fn at(page: u64, pass: u32) -> Self {
        Packets {
            serial: None,
            page,
            number: 0,
            next: page,
            pass,
            at: 0,
            left: 0,
            ends: false,
            whole: 0,
            read: 0,
            before: 0,
        }
    }

    /// `len` bytes of the file at `offset`, as one packet.
    pub(crate) fn plain(offset: u64, len: u64) -> Self {
        Packets {
            at: offset,
            left: len,
            ends: true,
            ..Self::at(0, 0)
        }
    }

    /// Loads the page at `next` for the packet `pass` ends into it; false
    /// when no page of the stream is there. `number`, when given, is the
    /// page's number.
    #[inline(never)]
    fn load<S: Source>(
        &mut self,
        src: &mut S,
        pass: u32,
        number: Option<u32>,
    ) -> Result<bool, S::Error> {
        let page = self.next;
        let mut h = [0u8; 27];
        if read_full(src, page, &mut h)? < 27 || &h[..4] != b"OggS" || h[4] != 0 {
            return Ok(false);
        }
        let (serial, seen) = (le32(&h[14..18]), le32(&h[18..22]));
        let ours = self.serial.is_none_or(|s| s == serial);
        if number.is_some_and(|n| n != seen || !ours) {
            return Ok(false);
        }
        let mut table = [0u8; 255];
        let table = &mut table[..usize::from(h[26])];
        if read_full(src, page + 27, table)? < table.len() {
            return Ok(false);
        }
        let body = page + 27 + table.len() as u64;
        // A segment under 255 bytes ends its packet.
        let (mut passing, mut at, mut left, mut ends) = (pass, body, 0, false);
        let mut end = body;
        for &s in table.iter() {
            let (size, last) = (u64::from(s), s < 255);
            end += size;
            if passing > 0 {
                at = end;
                passing -= u32::from(last);
            } else if !ends {
                left += size;
                ends = last;
            }
        }
        self.next = end;
        if !ours {
            // Another stream's: only passed over.
            return Ok(true);
        }
        self.serial = Some(serial);
        (self.page, self.number, self.pass) = (page, seen, pass);
        (self.at, self.left, self.ends) = (at, left, ends);
        self.whole = if ends || pass > 0 { 0 } else { left };
        self.before = self.read;
        Ok(passing == 0)
    }

    /// Makes sure of a byte of the current packet, on the next pages if
    /// this one has none left; false once the packet, or the file, ended.
    fn more<S: Source>(&mut self, src: &mut S) -> Result<bool, S::Error> {
        while self.left == 0 && !self.ends {
            let pass = if self.serial.is_none() { self.pass } else { 0 };
            if !self.load(src, pass, None)? {
                self.ends = true;
            }
        }
        Ok(self.left > 0)
    }

    /// Where the current packet's next byte is, for [`Packets::at`] and a
    /// skip: a page, the packets to pass in it and bytes of this one.
    pub(crate) fn place(&self) -> (u64, u32, u64) {
        (self.page, self.pass, self.read - self.before)
    }

    /// Reads from the current packet, no further than its page or, when it
    /// can be, a sector's end, so that the read after starts on one and a
    /// card sends it whole; 0 once the packet has ended.
    pub(crate) fn read_some<S: Source>(
        &mut self,
        src: &mut S,
        buf: &mut [u8],
    ) -> Result<usize, S::Error> {
        if buf.is_empty() || !self.more(src)? {
            return Ok(0);
        }
        let mut n = self.left.min(buf.len() as u64) as usize;
        let over = ((self.at + n as u64) % 512) as usize;
        if n > over {
            n -= over;
        }
        let got = src.read_at(self.at, &mut buf[..n])?;
        if got == 0 {
            (self.left, self.ends) = (0, true);
        }
        self.take(got as u64);
        Ok(got)
    }

    fn take(&mut self, n: u64) {
        self.at += n;
        self.left -= n;
        self.read += n;
    }

    /// Reads from the current packet; 0 once it has ended.
    pub(crate) fn read<S: Source>(
        &mut self,
        src: &mut S,
        buf: &mut [u8],
    ) -> Result<usize, S::Error> {
        let mut done = 0;
        while done < buf.len() {
            let got = self.read_some(src, &mut buf[done..])?;
            if got == 0 {
                break;
            }
            done += got;
        }
        Ok(done)
    }

    /// Passes over `n` bytes of the current packet, reading page headers
    /// only. A picture runs over hundreds of pages, alike but for the last:
    /// it goes straight to the one `n` ends in, if the page there says it
    /// is that one, else page by page.
    pub(crate) fn skip<S: Source>(&mut self, src: &mut S, n: u64) -> Result<u64, S::Error> {
        let mut todo = n;
        let mut leap = true;
        loop {
            let here = todo.min(self.left);
            self.take(here);
            todo -= here;
            if todo == 0 {
                break;
            }
            let ahead = src.size().saturating_sub(self.next);
            let pages = (todo - 1)
                .checked_div(self.whole)
                .unwrap_or(0)
                .min(ahead / (self.next - self.page).max(1))
                .min(1 << 20);
            if leap && pages > 1 && !self.ends {
                let (next, read) = (self.next, self.read);
                self.next += pages * (self.next - self.page);
                self.read += pages * self.whole;
                let passed = pages * self.whole;
                let number = self.number.wrapping_add(pages as u32 + 1);
                if self.load(src, 0, Some(number))? {
                    todo -= passed;
                } else {
                    (self.next, self.read, leap) = (next, read, false);
                }
                continue;
            }
            if !self.more(src)? {
                break;
            }
        }
        Ok(n - todo)
    }

    /// Finishes the current packet and starts the next; false at the end.
    pub(crate) fn next_packet<S: Source>(&mut self, src: &mut S) -> Result<bool, S::Error> {
        self.skip(src, u64::MAX)?;
        (self.next, self.read) = (self.page, 0);
        self.load(src, self.pass + 1, None)
    }
}

struct Packet<'a>(&'a mut Packets);

impl<S: Source> Bytes<S> for Packet<'_> {
    fn read(&mut self, src: &mut S, buf: &mut [u8]) -> Result<usize, S::Error> {
        self.0.read(src, buf)
    }
    fn skip(&mut self, src: &mut S, n: u64) -> Result<u64, S::Error> {
        self.0.skip(src, n)
    }
    fn place(&self) -> Place {
        let (page, pass, offset) = self.0.place();
        Place { page, pass, offset }
    }
}

pub fn read<S: Source>(
    src: &mut S,
    stream: u64,
    scratch: &mut [u8],
    tags: &mut Tags,
) -> Result<(), S::Error> {
    let mut packets = Packets::at(stream, 0);
    let mut id = [0u8; 8];
    let n = packets.read(src, &mut id)?;
    // The comment packet's prefix: Vorbis and Opus name it; Ogg FLAC
    // carries a FLAC block header, type 4.
    let prefix: &[u8] = match &id[..n] {
        [1, b'v', b'o', b'r', b'b', b'i', b's', ..] => b"\x03vorbis",
        b"OpusHead" => b"OpusTags",
        [0x7F, b'F', b'L', b'A', b'C', ..] => b"\x04",
        _ => return Ok(()),
    };
    if !packets.next_packet(src)? {
        return Ok(());
    }
    let mut head = [0u8; 8];
    let n = packets.read(src, &mut head[..prefix.len()])?;
    let flac = prefix == b"\x04";
    // Ogg FLAC: a metadata block header, type 4 (the last-block bit may be set).
    let matches = if flac {
        n == 1 && head[0] & 0x7F == 4
    } else {
        &head[..n] == prefix
    };
    if !matches || (flac && packets.skip(src, 3)? < 3) {
        return Ok(());
    }
    vorbis::comments(
        src,
        &mut Packet(&mut packets),
        scratch,
        tags,
        false,
        |at, text_len, skip, len| Location::OggBase64 {
            page: at.page,
            pass: at.pass,
            offset: at.offset,
            text_len,
            skip,
            len,
        },
    )
}
