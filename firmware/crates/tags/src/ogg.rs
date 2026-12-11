//! Ogg: the first logical stream's header packets, for Vorbis, Opus and
//! FLAC.

use crate::cover::Location;
use crate::vorbis::{self, Bytes};
use crate::{Source, Tags, le32, read_full};

/// Packets of one logical stream, read in order across pages.
pub(crate) struct Packets {
    serial: u32,
    /// The current page's offset and segment table.
    page: u64,
    segments: [u8; 255],
    count: usize,
    /// The segment being read, its body offset and bytes left in it.
    index: usize,
    at: u64,
    left: u64,
    /// Bytes read from the current packet.
    read: u64,
    /// The current packet ended.
    ended: bool,
}

impl Packets {
    /// Starts at the first packet of the stream whose first page is at
    /// `start`.
    pub(crate) fn open<S: Source>(src: &mut S, start: u64) -> Result<Option<Self>, S::Error> {
        let mut p = Packets {
            serial: 0,
            page: start,
            segments: [0; 255],
            count: 0,
            index: 0,
            at: 0,
            left: 0,
            read: 0,
            ended: false,
        };
        match p.load(src, start)? {
            Some(serial) if p.count > 0 => {
                p.serial = serial;
                p.left = u64::from(p.segments[0]);
                Ok(Some(p))
            }
            _ => Ok(None),
        }
    }

    /// Loads the page at `page`, positioned at its first segment; returns
    /// its serial.
    fn load<S: Source>(&mut self, src: &mut S, page: u64) -> Result<Option<u32>, S::Error> {
        let mut h = [0u8; 27];
        if read_full(src, page, &mut h)? < 27 || &h[..4] != b"OggS" || h[4] != 0 {
            return Ok(None);
        }
        let count = usize::from(h[26]);
        if read_full(src, page + 27, &mut self.segments[..count])? < count {
            return Ok(None);
        }
        self.page = page;
        self.count = count;
        self.index = 0;
        self.at = page + 27 + count as u64;
        Ok(Some(le32(&h[14..18])))
    }

    fn page_end(&self) -> u64 {
        self.at_body()
            + self.segments[..self.count]
                .iter()
                .map(|&s| u64::from(s))
                .sum::<u64>()
    }

    fn at_body(&self) -> u64 {
        self.page + 27 + self.count as u64
    }

    /// Moves past the finished current segment to the next one of this
    /// stream, across pages; false at the end of the file.
    fn step<S: Source>(&mut self, src: &mut S) -> Result<bool, S::Error> {
        self.index += 1;
        while self.index >= self.count {
            match self.load(src, self.page_end())? {
                Some(serial) if serial == self.serial => {}
                Some(_) => self.index = self.count,
                None => return Ok(false),
            }
        }
        self.left = u64::from(self.segments[self.index]);
        Ok(true)
    }

    /// Reads from the current packet; 0 once it has ended.
    pub(crate) fn read<S: Source>(
        &mut self,
        src: &mut S,
        buf: &mut [u8],
    ) -> Result<usize, S::Error> {
        let mut done = 0;
        while done < buf.len() && !self.ended {
            if self.left == 0 {
                // A segment under 255 bytes ends the packet.
                if self.segments[self.index] < 255 || !self.step(src)? {
                    self.ended = true;
                }
                continue;
            }
            let n = self.left.min((buf.len() - done) as u64) as usize;
            let got = read_full(src, self.at, &mut buf[done..done + n])?;
            if got == 0 {
                self.ended = true;
                break;
            }
            self.at += got as u64;
            self.left -= got as u64;
            done += got;
            self.read += got as u64;
        }
        Ok(done)
    }

    pub(crate) fn skip<S: Source>(&mut self, src: &mut S, n: u64) -> Result<u64, S::Error> {
        let mut buf = [0u8; 256];
        let mut done = 0;
        while done < n {
            let got = self.read(src, &mut buf[..(n - done).min(256) as usize])?;
            if got == 0 {
                break;
            }
            done += got as u64;
        }
        Ok(done)
    }

    /// Finishes the current packet and starts the next; false at the end.
    pub(crate) fn next_packet<S: Source>(&mut self, src: &mut S) -> Result<bool, S::Error> {
        self.skip(src, u64::MAX)?;
        if self.left != 0 || !self.step(src)? {
            return Ok(false);
        }
        self.ended = false;
        self.read = 0;
        Ok(true)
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
    fn position(&self) -> u64 {
        self.0.read
    }
}

pub fn read<S: Source>(
    src: &mut S,
    stream: u64,
    scratch: &mut [u8],
    tags: &mut Tags,
) -> Result<(), S::Error> {
    let Some(mut packets) = Packets::open(src, stream)? else {
        return Ok(());
    };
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
        |offset, text_len, skip, len| Location::OggBase64 {
            stream,
            packet: 1,
            offset,
            text_len,
            skip,
            len,
        },
    )
}
