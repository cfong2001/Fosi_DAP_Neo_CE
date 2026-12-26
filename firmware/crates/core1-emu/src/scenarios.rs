//! core1's scenarios (`harness/check.py`), played by the Rust link with
//! emu.py's core-0 policy: inputs back to back, each OPEN posted as soon as
//! the stream before it ends, a seek at an exact frame of the first input,
//! a storage error at a file offset.

use crate::{Build, Emu};
use neo_link::{Codec, Event, Flush, Link, Reader, Status};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// One scenario as `tools/scenarios.py` lists it.
#[derive(Clone, Debug)]
pub struct Scenario {
    pub name: String,
    pub codec: Codec,
    pub seek: Option<(u32, u32)>,
    pub io_error_at: Option<u64>,
    pub inputs: Vec<PathBuf>,
    /// emu.py's stream report, in [`play`]'s text form.
    pub streams: String,
    /// emu.py's PCM.
    pub emu_raw: PathBuf,
}

/// One test vector: its file, the decoder the manifest names, and the
/// status OPEN must give.
#[derive(Clone, Debug)]
pub struct Vector {
    pub name: String,
    pub codec: Codec,
    pub open: String,
    pub file: PathBuf,
}

pub fn codec_named(name: &str) -> Codec {
    *Codec::ALL
        .iter()
        .find(|c| c.name() == name)
        .unwrap_or_else(|| panic!("no codec {name}"))
}

/// Every scenario and vector of the build, from `tools/scenarios.py`.
pub fn list(build: &Path) -> (Vec<Scenario>, Vec<Vector>) {
    let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/scenarios.py");
    let out = Command::new("python3")
        .arg("-I")
        .arg(tool)
        .arg(build)
        .output()
        .expect("python3");
    assert!(
        out.status.success(),
        "tools/scenarios.py failed (run `make check` in firmware/core1): {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (mut scenarios, mut vectors) = (Vec::new(), Vec::new());
    for line in String::from_utf8(out.stdout).unwrap().lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "vector" => vectors.push(Vector {
                name: f[1].into(),
                codec: codec_named(f[2]),
                open: f[3].into(),
                file: f[4].into(),
            }),
            "scenario" => scenarios.push(Scenario {
                name: f[1].into(),
                codec: codec_named(f[2]),
                seek: f[3]
                    .split_once(':')
                    .map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap())),
                io_error_at: f[4].parse().ok(),
                inputs: f[5].split(',').map(PathBuf::from).collect(),
                streams: f[6].into(),
                emu_raw: f[7].into(),
            }),
            other => panic!("unknown line kind {other}"),
        }
    }
    (scenarios, vectors)
}

/// A file in memory with one unreadable byte at `bad_at`, as emu.py
/// models a storage error: a read stops short of it, and a read that
/// starts on it fails.
#[derive(Clone, Debug)]
pub struct File {
    pub data: std::rc::Rc<[u8]>,
    pub bad_at: Option<u64>,
}

impl Reader for File {
    type Error = ();
    fn size(&self) -> u64 {
        self.data.len() as u64
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, ()> {
        let len = self.data.len() as u64;
        let mut n = buf.len().min(len.saturating_sub(offset) as usize);
        if let Some(bad) = self.bad_at.filter(|&bad| bad < len && bad >= offset) {
            if bad == offset {
                return Err(());
            }
            n = n.min((bad - offset) as usize);
        }
        let at = offset as usize;
        buf[..n].copy_from_slice(&self.data[at..at + n]);
        Ok(n)
    }
}

/// What [`play`] collected.
#[derive(Debug)]
pub struct Played {
    pub pcm: Vec<u8>,
    /// The stream report in the form `tools/scenarios.py` prints emu.py's.
    pub streams: String,
    pub boots: u32,
}

/// Emulated microseconds a scenario may take before it counts as stuck.
const SCENARIO_LIMIT_US: u64 = 600_000_000;

/// Plays a scenario through the Rust link and a real core-1 program.
pub fn play(build: &Build, s: &Scenario) -> Result<Played, String> {
    let image = build
        .image_for(s.codec)
        .ok_or("no program carries the codec")?;
    let mut link: Link<Emu, File> = Link::new(Emu::new(build.clone()));
    let now = |link: &Link<Emu, File>| link.port().now();
    link.load(&mut image.as_slice(), 0)
        .map_err(|e| format!("load: {e:?}"))?;

    // Per stream: the OPEN status, the end status and the format.
    let mut reports: Vec<(Status, Status, String)> = Vec::new();
    let mut pcm = Vec::new();
    let mut buf = vec![0u8; 8192];
    let mut current: Option<usize> = None;
    let mut seek = s.seek;
    // The first stream's frame size and the bytes of it played.
    let mut first: Option<(usize, usize)> = None;
    let mut seek_posted = false;
    let mut first_ended = false;
    let mut closed = false;
    let mut ready = false;

    let open_next = |link: &mut Link<Emu, File>, current: &mut Option<usize>| {
        let next = current.map_or(0, |c| c + 1);
        *current = Some(next);
        match s.inputs.get(next) {
            Some(path) => {
                let file = File {
                    data: std::fs::read(path).unwrap().into(),
                    bad_at: s.io_error_at,
                };
                link.open(s.codec, file, next as u32, Flush::Keep)
            }
            None => link.close(Flush::Keep),
        }
        .map_err(|e| format!("post: {e:?}"))
    };

    loop {
        link.poll(now(&link)).map_err(|e| format!("link: {e:?}"))?;
        while let Some(event) = link.event() {
            match event {
                Event::Ready => {
                    ready = true;
                    open_next(&mut link, &mut current)?;
                }
                Event::Opened {
                    tag,
                    format,
                    total_frames,
                } => {
                    if tag == 0 {
                        first = Some((format.frame_bytes() as usize, 0));
                    }
                    let total = total_frames.unwrap_or(u32::MAX);
                    let text = format!(
                        "{}/{}/{}/{total}",
                        format.rate, format.channels, format.bits
                    );
                    reports.push((Status::Ok, Status::Ok, text));
                }
                Event::OpenFailed { status, .. } => {
                    reports.push((status, Status::Ok, String::new()));
                    open_next(&mut link, &mut current)?;
                }
                Event::Ended { tag, status } => {
                    reports.last_mut().unwrap().1 = status;
                    if tag == 0 && seek.is_some() {
                        first_ended = true;
                    } else {
                        open_next(&mut link, &mut current)?;
                    }
                }
                Event::Seeked { frame, .. } => {
                    if Some(frame) != seek.map(|(_, to)| to) {
                        return Err(format!("seeked to {frame}"));
                    }
                    seek = None;
                }
                Event::SeekFailed { status, .. } => return Err(format!("seek: {status:?}")),
                Event::Closed => closed = true,
                Event::Played { .. } => {}
            }
        }
        if !ready {
            link.port_mut().run()?;
            continue;
        }
        // emu.py drains up to the seek point, then seeks; a stream that
        // ends before it plays whole, then seeks.
        let mut room = buf.len();
        if let (Some((at, _)), Some((frame, played))) = (seek, first)
            && current == Some(0)
        {
            let before = at as usize * frame - played;
            if !seek_posted && !link.busy() && (before == 0 || first_ended && link.pcm_held() == 0)
            {
                link.seek(seek.unwrap().1)
                    .map_err(|e| format!("seek: {e:?}"))?;
                seek_posted = true;
                first_ended = false;
            }
            room = room.min(before);
        }
        if let Some(chunk) = link
            .read_pcm(&mut buf[..room])
            .map_err(|e| format!("pcm: {e:?}"))?
        {
            pcm.extend_from_slice(&buf[..chunk.bytes]);
            if let Some((_, played)) = &mut first
                && chunk.tag == 0
            {
                *played += chunk.bytes;
            }
        }
        if closed && link.pcm_held() == 0 {
            break;
        }
        if now(&link) > SCENARIO_LIMIT_US {
            return Err("scenario limit reached".into());
        }
        link.port_mut().run()?;
    }
    let mut streams = String::new();
    for (i, (open, end, format)) in reports.iter().enumerate() {
        let sep = if i > 0 { "," } else { "" };
        match open {
            Status::Ok => write!(streams, "{sep}OK/{}/{format}", end_name(*end)),
            _ => write!(streams, "{sep}{}", open.name()),
        }
        .unwrap();
    }
    Ok(Played {
        pcm,
        streams,
        boots: link.port().boots,
    })
}

/// emu.py's name for a stream's end: `NONE` until it ends.
fn end_name(end: Status) -> &'static str {
    match end {
        Status::Ok => "NONE",
        other => other.name(),
    }
}
