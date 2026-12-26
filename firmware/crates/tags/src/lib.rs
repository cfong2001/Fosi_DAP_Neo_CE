//! Tag readers for the player's formats: ID3v2.2 to 2.4 (with
//! unsynchronisation, UTF-16 and APIC), ID3v1, Vorbis comments with
//! METADATA_BLOCK_PICTURE in FLAC and Ogg (Vorbis, Opus, FLAC), FLAC
//! PICTURE blocks, MP4 `ilst` (with `covr`) and APEv2. Lyrics are
//! located, not read: ID3v2 USLT and SYLT, a FLAC Vorbis comment
//! `LYRICS` or `UNSYNCEDLYRICS`, MP4 `©lyr` ([`Lyrics`]).
//!
//! [`read`] reads through a [`Source`] without holding the file: text goes
//! through a caller's scratch buffer, and the cover is returned as a
//! [`Cover`] location that [`read_cover`] decodes later, or a [`Stream`] a
//! read at a time. When a file holds several tags, the native one wins
//! (Vorbis comments, `ilst`), then ID3v2, then APEv2, then ID3v1, field by
//! field. Where a field repeats, the first value counts. Damaged tags end
//! early with what they gave; only I/O errors are errors.

#![no_std]

mod ape;
mod cover;
mod genres;
mod id3v1;
mod id3v2;
mod mp4;
mod ogg;
mod text;
mod vorbis;

pub use cover::{Cover, Location, Stream, read_cover};
pub use text::Text;

/// Random-access bytes: a file, or a slice in tests.
pub trait Source {
    type Error;
    /// The total length in bytes.
    fn size(&self) -> u64;
    /// Reads at `offset`, returning the bytes read (0 only at the end).
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, Self::Error>;
}

impl Source for &[u8] {
    type Error = core::convert::Infallible;
    fn size(&self) -> u64 {
        <[u8]>::len(self) as u64
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let start = (offset.min(<[u8]>::len(self) as u64)) as usize;
        let n = buf.len().min(<[u8]>::len(self) - start);
        buf[..n].copy_from_slice(&self[start..start + n]);
        Ok(n)
    }
}

/// The container [`read`] recognised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Flac,
    Ogg,
    Mp4,
    /// MP3, AAC, APE, WavPack and anything else: ID3v2 at the front, APEv2
    /// and ID3v1 at the end.
    Other,
}

/// What a file's tags say. Text is cut at a character boundary when longer
/// than its field.
#[derive(Clone, Debug, Default)]
pub struct Tags {
    pub title: Text<512>,
    pub artist: Text<512>,
    pub album: Text<512>,
    pub album_artist: Text<512>,
    pub genre: Text<128>,
    pub track: Option<u32>,
    pub track_total: Option<u32>,
    pub disc: Option<u32>,
    pub disc_total: Option<u32>,
    /// ReplayGain in thousandths of a dB and peaks in millionths, digits
    /// past those dropped.
    pub track_gain: Option<i32>,
    pub track_peak: Option<u32>,
    pub album_gain: Option<i32>,
    pub album_peak: Option<u32>,
    pub cover: Option<Cover>,
    pub lyrics: Option<Lyrics>,
}

/// Where a tag's lyrics are: bytes of the file as they are. Lyrics in an
/// unsynchronised ID3v2 frame or an Ogg packet are not located.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lyrics {
    pub offset: u64,
    pub len: u64,
    /// An ID3v2 SYLT frame's whole body (encoding, language, timestamp
    /// format, content type, descriptor, then each text and its time);
    /// else the text itself, LRC or plain.
    pub synced: bool,
    /// ID3v2's text encoding byte: 0 Latin-1, 1 UTF-16 with a byte
    /// order mark, 2 UTF-16 big-endian, 3 UTF-8. A SYLT body holds its own.
    pub encoding: u8,
}

/// One tag field, by meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    /// `3` or `3/12`.
    Track,
    TrackTotal,
    Disc,
    DiscTotal,
    TrackGain,
    TrackPeak,
    AlbumGain,
    AlbumPeak,
}

impl Field {
    /// Vorbis and APEv2 keys, ignoring case.
    pub(crate) fn from_key(key: &[u8]) -> Option<Field> {
        const KEYS: [(&str, Field); 17] = [
            ("TITLE", Field::Title),
            ("ARTIST", Field::Artist),
            ("ALBUM", Field::Album),
            ("ALBUMARTIST", Field::AlbumArtist),
            ("ALBUM ARTIST", Field::AlbumArtist),
            ("GENRE", Field::Genre),
            ("TRACKNUMBER", Field::Track),
            ("TRACK", Field::Track),
            ("TRACKTOTAL", Field::TrackTotal),
            ("TOTALTRACKS", Field::TrackTotal),
            ("DISCNUMBER", Field::Disc),
            ("DISC", Field::Disc),
            ("DISCTOTAL", Field::DiscTotal),
            ("TOTALDISCS", Field::DiscTotal),
            ("REPLAYGAIN_TRACK_GAIN", Field::TrackGain),
            ("REPLAYGAIN_TRACK_PEAK", Field::TrackPeak),
            ("REPLAYGAIN_ALBUM_GAIN", Field::AlbumGain),
        ];
        if key.eq_ignore_ascii_case(b"REPLAYGAIN_ALBUM_PEAK") {
            return Some(Field::AlbumPeak);
        }
        KEYS.iter()
            .find(|(k, _)| key.eq_ignore_ascii_case(k.as_bytes()))
            .map(|&(_, f)| f)
    }
}

impl Tags {
    /// Records `value` unless the field already has one.
    pub(crate) fn set(&mut self, field: Field, value: &str) {
        let value = value.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        if value.is_empty() {
            return;
        }
        let text = match field {
            Field::Title => &mut self.title,
            Field::Artist => &mut self.artist,
            Field::Album => &mut self.album,
            Field::AlbumArtist => &mut self.album_artist,
            Field::Genre => {
                if self.genre.is_empty() {
                    self.genre.set(value);
                }
                return;
            }
            Field::Track | Field::Disc => {
                let (number, total) = text::number_pair(value);
                let (slot, total_slot) = if field == Field::Track {
                    (&mut self.track, &mut self.track_total)
                } else {
                    (&mut self.disc, &mut self.disc_total)
                };
                if slot.is_none() {
                    *slot = number;
                    if total_slot.is_none() {
                        *total_slot = total;
                    }
                }
                return;
            }
            Field::TrackTotal | Field::DiscTotal => {
                let slot = if field == Field::TrackTotal {
                    &mut self.track_total
                } else {
                    &mut self.disc_total
                };
                if slot.is_none() {
                    *slot = text::number_pair(value).0;
                }
                return;
            }
            Field::TrackGain | Field::AlbumGain => {
                let slot = if field == Field::TrackGain {
                    &mut self.track_gain
                } else {
                    &mut self.album_gain
                };
                if slot.is_none() {
                    *slot = text::decimal(value, 3).and_then(|v| i32::try_from(v).ok());
                }
                return;
            }
            Field::TrackPeak | Field::AlbumPeak => {
                let slot = if field == Field::TrackPeak {
                    &mut self.track_peak
                } else {
                    &mut self.album_peak
                };
                if slot.is_none() {
                    *slot = text::decimal(value, 6).and_then(|v| u32::try_from(v).ok());
                }
                return;
            }
        };
        if text.is_empty() {
            text.set(value);
        }
    }

    /// Keeps the first lyrics, unless later ones are synchronised (SYLT)
    /// and the first are not.
    pub(crate) fn offer_lyrics(&mut self, lyrics: Lyrics) {
        if self.lyrics.is_none_or(|old| !old.synced && lyrics.synced) {
            self.lyrics = Some(lyrics);
        }
    }

    /// Keeps the first cover, unless a later one is the front cover and
    /// the first is not.
    pub(crate) fn offer_cover(&mut self, cover: Cover) {
        let replace = match &self.cover {
            None => true,
            Some(old) => old.picture_type != 3 && cover.picture_type == 3,
        };
        if replace {
            self.cover = Some(cover);
        }
    }
}

/// Reads every tag `src` holds into `tags`. `scratch` bounds the bytes of
/// one text value that are looked at (256 or more is plenty).
pub fn read<S: Source>(
    src: &mut S,
    scratch: &mut [u8],
    tags: &mut Tags,
) -> Result<Container, S::Error> {
    let id3_end = id3v2::span(src, 0)?;
    let mut magic = [0u8; 8];
    let n = read_full(src, id3_end, &mut magic)?;
    let container = if n >= 4 && &magic[..4] == b"fLaC" {
        vorbis::read_flac(src, id3_end + 4, scratch, tags)?;
        Container::Flac
    } else if n >= 4 && &magic[..4] == b"OggS" {
        ogg::read(src, id3_end, scratch, tags)?;
        Container::Ogg
    } else if n == 8 && &magic[4..8] == b"ftyp" {
        mp4::read(src, scratch, tags)?;
        Container::Mp4
    } else {
        Container::Other
    };
    if id3_end > 0 {
        id3v2::read(src, 0, scratch, tags)?;
    }
    let v1 = id3v1::present(src)?;
    ape::read(src, if v1 { 128 } else { 0 }, scratch, tags)?;
    if v1 {
        id3v1::read(src, tags)?;
    }
    Ok(container)
}

/// Reads until `buf` is full or the source ends.
pub(crate) fn read_full<S: Source>(
    src: &mut S,
    offset: u64,
    buf: &mut [u8],
) -> Result<usize, S::Error> {
    let mut done = 0;
    while done < buf.len() {
        let n = src.read_at(offset + done as u64, &mut buf[done..])?;
        if n == 0 {
            break;
        }
        done += n;
    }
    Ok(done)
}

/// The first `len` bytes of `buf`, or all of it.
pub(crate) fn prefix(buf: &mut [u8], len: u64) -> &mut [u8] {
    let n = len.min(buf.len() as u64) as usize;
    &mut buf[..n]
}

pub(crate) fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

pub(crate) fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}
