//! Every test volume must show exactly the tree its host tools saw (see
//! tools/gen_images.py): the same names, sizes and attributes, the same
//! bytes through any read size and after seeks, and lookups by path that
//! ignore case or use the 8.3 name.

mod common;

use common::{Planned, Sparse, VOLUMES, expected, manifest};
use neo_fs::{DirEntry, Error, Kind, Volume};

fn walk(vol: &mut Volume<Sparse>, dir: &DirEntry, path: &str, out: &mut Vec<(String, DirEntry)>) {
    let dir = vol.open_dir(dir).unwrap();
    let mut cursor = dir.cursor();
    while let Some(entry) = vol.next_entry(&mut cursor).unwrap() {
        let child = format!("{path}/{}", entry.name());
        if entry.is_dir() {
            walk(vol, &entry, &child, out);
        }
        out.push((child, entry));
    }
}

fn read_all(vol: &mut Volume<Sparse>, entry: &DirEntry, chunk: usize) -> Vec<u8> {
    let mut file = vol.open_file(entry).unwrap();
    let mut out = Vec::new();
    let mut buf = vec![0u8; chunk];
    loop {
        let n = vol.read(&mut file, &mut buf).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

/// Where `mount_at` finds each volume a second time: DAP Sys on the
/// measured player (crates/update).
const FIRST: u64 = 0x3_2000;

#[test]
fn trees_match_the_host() {
    let mut totals = (0, 0, 0u64);
    let placed = VOLUMES.iter().flat_map(|v| [(v, 0), (v, FIRST)]);
    for (&(name, sparse, text), first) in placed {
        let plan = manifest(text);
        let mut vol = Volume::mount_at(Sparse::new(sparse).shifted(first), first).unwrap();
        if first != 0 {
            // The second time, directories and the FAT come through
            // read-ahead caches.
            vol.lend_dir_cache(Box::leak(Box::new([0u8; 8 * 512])));
            vol.lend_fat_cache(Box::leak(Box::new([0u8; 4 * 512])));
        }
        assert!(vol.start_block() >= first, "{name} at {first:#x}");
        assert_eq!(format!("{:?}", vol.kind()), plan.kind, "{name}");
        let root = vol.stat("/").unwrap();
        let mut seen = Vec::new();
        walk(&mut vol, &root, "", &mut seen);
        let mut got: Vec<&str> = seen.iter().map(|(p, _)| p.as_str()).collect();
        let mut want: Vec<&str> = plan.entries.iter().map(|(p, _)| p.as_str()).collect();
        got.sort();
        want.sort();
        assert_eq!(got, want, "{name}: listing");
        for (path, planned) in &plan.entries {
            let entry = &seen.iter().find(|(p, _)| p == path).unwrap().1;
            match *planned {
                Planned::Dir => assert!(entry.is_dir(), "{name} {path}"),
                Planned::File {
                    size,
                    seed,
                    hidden,
                    valid,
                } => {
                    assert_eq!(
                        (entry.size(), entry.is_hidden()),
                        (size, hidden),
                        "{name} {path}"
                    );
                    let want = expected(size, seed, valid);
                    for chunk in [1, 511, 4096 + 3, 1 << 20] {
                        if chunk == 1 && size > 20_000 {
                            continue;
                        }
                        assert!(
                            read_all(&mut vol, entry, chunk) == want,
                            "{name} {path} in {chunk}-byte reads"
                        );
                    }
                    totals.1 += 1;
                    totals.2 += size;
                }
            }
        }
        totals.0 += 1;
    }
    println!(
        "{} volumes, {} files, {} bytes compared",
        totals.0, totals.1, totals.2
    );
}

#[test]
fn seeks_land_anywhere() {
    for (name, sparse, text) in VOLUMES {
        let plan = manifest(text);
        let mut vol = Volume::mount(Sparse::new(sparse)).unwrap();
        for target in ["/frag.bin", "/big.bin"] {
            let Planned::File {
                size, seed, valid, ..
            } = plan.entries.iter().find(|(p, _)| p == target).unwrap().1
            else {
                panic!()
            };
            let want = expected(size, seed, valid);
            let entry = vol.stat(target).unwrap();
            let mut file = vol.open_file(&entry).unwrap();
            let mut state = 0x1234_5678u64;
            for _ in 0..200 {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let pos = (state >> 11) % (size + 10);
                file.seek(pos);
                let mut buf = [0u8; 1500];
                let n = vol.read(&mut file, &mut buf).unwrap();
                let start = pos.min(size) as usize;
                let end = (start + 1500).min(size as usize);
                assert_eq!(&buf[..n], &want[start..end], "{name} {target} at {pos}");
                assert_eq!(file.position(), end as u64);
            }
        }
    }
}

#[test]
fn lookups_ignore_case_and_take_short_names() {
    for (name, sparse, text) in VOLUMES {
        let plan = manifest(text);
        let mut vol = Volume::mount(Sparse::new(sparse)).unwrap();
        let mut short_hits = 0;
        for (path, _) in &plan.entries {
            let entry = vol.stat(path).unwrap();
            let upper = path.to_uppercase();
            if upper.chars().count() == path.chars().count() {
                assert_eq!(
                    vol.stat(&upper).unwrap().name().to_string(),
                    entry.name().to_string(),
                    "{name} {upper}"
                );
            }
            if let Some(short) = entry.short_name() {
                let (base, ext) = (
                    String::from_utf8_lossy(&short[..8]),
                    String::from_utf8_lossy(&short[8..]),
                );
                let (base, ext) = (base.trim_end(), ext.trim_end());
                let alias = if ext.is_empty() {
                    base.to_string()
                } else {
                    format!("{base}.{ext}")
                };
                if alias.is_ascii() {
                    let parent = &path[..path.rfind('/').unwrap()];
                    let found = vol.stat(&format!("{parent}/{alias}")).unwrap();
                    assert_eq!(
                        found.name().to_string(),
                        entry.name().to_string(),
                        "{name} {alias}"
                    );
                    short_hits += 1;
                }
            }
        }
        assert_eq!(short_hits > 0, !matches!(vol.kind(), Kind::ExFat), "{name}");
        assert!(matches!(vol.stat("/no such file"), Err(Error::NotFound)));
        assert!(matches!(
            vol.stat("/readme.txt/child"),
            Err(Error::NotADirectory)
        ));
        let music = vol.stat("/Music").unwrap();
        assert!(matches!(vol.open_file(&music), Err(Error::NotAFile)));
    }
}

/// Every directory's entries in order, each with the cursor position it
/// was read from.
fn listing(vol: &mut Volume<Sparse>) -> Vec<(String, u64, u64, u32, bool)> {
    let mut out = Vec::new();
    let mut stack = vec![(String::new(), vol.root())];
    while let Some((path, dir)) = stack.pop() {
        let mut cursor = dir.cursor();
        loop {
            let at = cursor.position();
            let Some(entry) = vol.next_entry(&mut cursor).unwrap() else {
                break;
            };
            // A cursor made at that position gives the same entry.
            let again = vol.next_entry(&mut dir.cursor_at(at)).unwrap().unwrap();
            assert_eq!(again.name().to_string(), entry.name().to_string());
            let child = format!("{path}/{}", entry.name());
            if entry.is_dir() {
                stack.push((child.clone(), vol.open_dir(&entry).unwrap()));
            }
            out.push((
                child,
                at,
                entry.size(),
                entry.first_cluster(),
                entry.is_dir(),
            ));
        }
    }
    out
}

#[test]
fn the_directory_cache_reads_what_records_do() {
    for (name, sparse, _) in VOLUMES {
        let mut plain = Volume::mount(Sparse::new(sparse)).unwrap();
        let mut cached = Volume::mount(Sparse::new(sparse)).unwrap();
        cached.lend_dir_cache(Box::leak(Box::new([0u8; 4 * 512])));
        let want = listing(&mut plain);
        assert_eq!(listing(&mut cached), want, "{name}");
        // The raw walk finds the same folders, through their records.
        let exfat = matches!(cached.kind(), Kind::ExFat);
        let mut dirs = 0;
        let mut stack = vec![cached.root()];
        while let Some(dir) = stack.pop() {
            let mut cursor = dir.cursor();
            let mut is_dir = false;
            while let Some(r) = cached.next_record(&mut cursor).unwrap() {
                if exfat && r[0] == 0x85 {
                    is_dir = r[4] & 0x10 != 0;
                }
                let names = if exfat {
                    r[0] == 0xC0 && is_dir
                } else {
                    r[11] & 0x3F != 0x0F
                };
                if let Some(sub) = cached.dir_of(&r).filter(|_| names) {
                    dirs += 1;
                    stack.push(sub);
                }
            }
        }
        assert_eq!(dirs, want.iter().filter(|e| e.4).count(), "{name}");
    }
}

/// The city's world grows from this number (crates/city).
#[test]
fn the_serial_is_what_formatting_gave() {
    for (name, sparse, _) in VOLUMES {
        let vol = Volume::mount(Sparse::new(sparse)).unwrap();
        match vol.kind() {
            // tools/gen_images.py gives mkfs.vfat this number, and
            // mkfs.exfat the time it takes its own from.
            Kind::ExFat => assert_eq!(vol.serial(), 1_700_000_000, "{name}"),
            _ => assert_eq!(vol.serial(), 0x1234_5678, "{name}"),
        }
    }
}
