//! Built core-1 programs under Unicorn, behind `neo-link`'s [`Port`], for
//! host tests only. It models what `core1/harness/emu.py` models: the
//! program's memory map with core 1's access rights (the core-0 block and
//! the input ring read-only, the code read and execute, nothing else
//! mapped), the B2A mailbox, the A2B wake line and SysTick core 1 sets up,
//! and a core 1 that runs in slices that end where it sleeps
//! (`ce_port_sleep`, or `ce_port_wait` in older builds) or after
//! [`SLICE_BLOCKS`] blocks. Core 0 is the
//! real Rust link, run between slices.
//!
//! Build the programs and emu.py's outputs first, in `firmware/core1`:
//!
//! ```text
//! make check    # programs, vectors, ce_host, then emu.py on every scenario
//! ```
//!
//! then run the ignored tests from `firmware`:
//!
//! ```text
//! cargo test --release -p neo-core1-emu -p neo-playback -- --ignored
//! ```
//!
//! `NEO_CORE1_BUILD` names another build directory.
//!
//! Time is emulated, not measured: [`Emu::now`] advances by core 1's
//! executed code at [`NOMINAL_HZ`], and by [`MIN_SLICE_US`] per slice.

use neo_link::abi::{
    CE_BLOCK_SIZE, CE_CODE_EXEC, CE_CODE_LOAD, CE_CODE_SIZE, CE_DSP_BLOCK, CE_HOST_BLOCK,
    CE_IMAGE_HEADER_OFFSET, CE_IMG_OFS_IMAGE_BYTES, CE_MB_A2B_CMD0, CE_MB_A2B_DAT0,
    CE_MB_A2B_INTEN, CE_MB_A2B_IRQ, CE_MB_A2B_STATUS, CE_MB_B2A_CMD0, CE_MB_B2A_DAT0,
    CE_MB_B2A_STATUS, CE_MB_BASE, CE_MB_CHANNEL0, CE_PROGRAM_RAM, CE_RAM_BASE, CE_RAM_SIZE,
    CE_WAKE_CLOCKS,
};
use neo_link::image::HEADER_END;
use neo_link::{Codec, Micros, Port, Program};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use unicorn_engine::unicorn_const::{Arch, HookType, MemType, Mode, Permission};
use unicorn_engine::{RegisterARM, Unicorn};

pub mod scenarios;

/// Blocks core 1 runs before core 0 gets a turn, as in emu.py.
pub const SLICE_BLOCKS: u64 = 5000;
/// The core-1 clock emulated time assumes, at one instruction per cycle.
pub const NOMINAL_HZ: u64 = 100_000_000;
/// Time one slice takes at least, even when core 1 only waits.
pub const MIN_SLICE_US: Micros = 10;
/// emu.py's fill for program RAM.
const UNKNOWN_RAM_FILL: u8 = 0xA5;
const PAGE: u32 = 0x1000;
const SCB_VTOR: u64 = 0xE000_ED08;

/// The build directory: `NEO_CORE1_BUILD`, else `firmware/core1/build`.
pub fn build_dir() -> PathBuf {
    std::env::var_os("NEO_CORE1_BUILD")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core1/build"))
}

/// The symbols of a linked program that emulation needs.
#[derive(Clone, Debug)]
struct Symbols {
    wait: u64,
    faults: [u64; 2],
    bss_end: u32,
    arena: (u32, u32),
    stack: (u32, u32),
    out_ring: u32,
}

/// The programs of a core-1 build: images and symbols, by name.
#[derive(Clone, Debug)]
pub struct Build {
    dir: PathBuf,
    images: Vec<(Program, PathBuf)>,
    symbols: HashMap<String, Symbols>,
}

impl Build {
    /// Reads every `*.bin` and its `.elf` symbols. Panics with the way to
    /// make them when the build is missing.
    pub fn open(dir: &Path) -> Build {
        let entries = std::fs::read_dir(dir).unwrap_or_else(|e| {
            panic!("{}: {e}; run `make check` in firmware/core1", dir.display())
        });
        let mut paths: Vec<PathBuf> = entries
            .map(|entry| entry.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "bin"))
            .collect();
        paths.sort();
        assert!(!paths.is_empty(), "no programs in {}", dir.display());
        let mut images = Vec::new();
        let mut symbols = HashMap::new();
        for path in paths {
            let bytes = std::fs::read(&path).unwrap();
            let front: &[u8; HEADER_END] = bytes[..HEADER_END].try_into().unwrap();
            let program = Program::parse(front, bytes.len() as u64)
                .unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
            let elf = path.with_extension("elf");
            symbols.insert(program.name().to_owned(), read_symbols(&elf));
            images.push((program, path));
        }
        Build {
            dir: dir.to_owned(),
            images,
            symbols,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The image that carries `codec`, chosen as check.py chooses:
    /// `<codec>.bin` when it carries the codec, else the first that does.
    pub fn image_for(&self, codec: Codec) -> Option<Vec<u8>> {
        let carries = || self.images.iter().filter(|(p, _)| p.carries(codec));
        carries()
            .find(|(_, path)| path.file_stem().unwrap() == codec.name())
            .or_else(|| carries().next())
            .map(|(_, path)| std::fs::read(path).unwrap())
    }
}

fn read_symbols(elf: &Path) -> Symbols {
    let nm = std::env::var("NM").unwrap_or_else(|_| "arm-none-eabi-nm".into());
    let out = Command::new(&nm)
        .arg(elf)
        .output()
        .unwrap_or_else(|e| panic!("{nm}: {e}"));
    let text = String::from_utf8(out.stdout).unwrap();
    let table: HashMap<&str, u32> = text
        .lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let value = u32::from_str_radix(f.next()?, 16).ok()?;
            Some((f.nth(1)?, value))
        })
        .collect();
    let sym = |name: &str| {
        *table
            .get(name)
            .unwrap_or_else(|| panic!("{}: no symbol {name}", elf.display()))
    };
    let code = |name: &str| u64::from(sym(name) & !1);
    let sleep = table.get("ce_port_sleep").map(|&at| u64::from(at & !1));
    Symbols {
        wait: sleep.unwrap_or_else(|| code("ce_port_wait")),
        faults: [code("ce_fault_entry"), code("ce_fault")],
        bss_end: sym("__ce_bss_end"),
        arena: (sym("__ce_arena_start"), sym("__ce_arena_end")),
        stack: (sym("__ce_stack_bottom"), sym("__ce_stack_top")),
        out_ring: sym("__ce_out_ring"),
    }
}

fn round_up(value: u32) -> u32 {
    value.div_ceil(PAGE) * PAGE
}

/// The mailbox: B2A channel 0, which core 1 rings, and the A2B kicks.
#[derive(Clone, Copy, Debug, Default)]
pub struct Mailbox {
    pub status: u32,
    pub cmd: u32,
    pub data: u32,
    pub doorbells: u64,
    pub kicks: u64,
}

/// What the hooks share with the core-0 side.
struct State {
    mailbox: Rc<RefCell<Mailbox>>,
    failure: Option<String>,
    wait: u64,
    faults: [u64; 2],
    skip_at: Option<u64>,
    blocks: u64,
    bytes: u64,
}

struct Core1 {
    uc: Unicorn<'static, State>,
    pc: u64,
}

/// HIGHRAM0 and HIGHRAM1 as core 0 sees them while core 1 is held.
const STAGE_BASE: u32 = CE_CODE_LOAD;
const STAGE_BYTES: u32 = CE_RAM_BASE + CE_RAM_SIZE - CE_CODE_LOAD;

/// Core 1 under Unicorn as a [`Port`]. While core 1 is held, core 0's
/// writes land in a staging copy of HIGHRAM; release maps a fresh core 1
/// over it for the program whose image header is staged.
pub struct Emu {
    build: Build,
    stage: Vec<u8>,
    core1: Option<Core1>,
    mailbox: Rc<RefCell<Mailbox>>,
    now: Micros,
    /// Core-1 code bytes executed, over every program run.
    pub executed_bytes: u64,
    /// Programs started.
    pub boots: u32,
}

impl Emu {
    pub fn new(build: Build) -> Emu {
        Emu {
            build,
            stage: vec![0; STAGE_BYTES as usize],
            core1: None,
            mailbox: Rc::default(),
            now: 0,
            executed_bytes: 0,
            boots: 0,
        }
    }

    pub fn build(&self) -> &Build {
        &self.build
    }

    /// Emulated time.
    pub fn now(&self) -> Micros {
        self.now
    }

    pub fn mailbox(&self) -> Mailbox {
        *self.mailbox.borrow()
    }

    /// Runs core 1 until it waits or the slice ends. Errors on an access
    /// outside its map, a fault, or a mailbox write the ABI does not allow.
    pub fn run(&mut self) -> Result<(), String> {
        let Some(core1) = &mut self.core1 else {
            self.now += MIN_SLICE_US;
            return Ok(());
        };
        let state = core1.uc.get_data_mut();
        state.skip_at = Some(core1.pc);
        state.blocks = 0;
        state.bytes = 0;
        if let Err(e) = core1.uc.emu_start(core1.pc | 1, 0xFFFF_FFFF, 0, 0) {
            let pc = core1.uc.reg_read(RegisterARM::PC).unwrap_or(0);
            let state = core1.uc.get_data_mut();
            state.failure.get_or_insert(format!("{e:?} at pc {pc:#x}"));
        }
        core1.pc = core1.uc.reg_read(RegisterARM::PC).unwrap();
        let state = core1.uc.get_data();
        self.executed_bytes += state.bytes;
        // Instructions take 2 or 4 bytes; counting 2 makes time run fast.
        self.now += (state.bytes / 2 * 1_000_000 / NOMINAL_HZ).max(MIN_SLICE_US);
        match &state.failure {
            Some(failure) => Err(failure.clone()),
            None => Ok(()),
        }
    }

    fn staged(&self, addr: u32, len: u32) -> &[u8] {
        let at = (addr - STAGE_BASE) as usize;
        &self.stage[at..at + len as usize]
    }

    fn start(&mut self) -> Core1 {
        let front: [u8; HEADER_END] = self
            .staged(CE_CODE_LOAD, HEADER_END as u32)
            .try_into()
            .unwrap();
        let at = (CE_IMAGE_HEADER_OFFSET + CE_IMG_OFS_IMAGE_BYTES) as usize;
        let image_bytes = u32::from_le_bytes(front[at..at + 4].try_into().unwrap());
        let program = Program::parse(&front, u64::from(image_bytes)).expect("staged image header");
        let sym = self.build.symbols[program.name()].clone();
        assert_eq!(
            (sym.stack.1, sym.out_ring),
            (program.in_ring, program.out_ring),
            "the image header and the linked program disagree on the split"
        );
        let state = State {
            mailbox: self.mailbox.clone(),
            failure: None,
            wait: sym.wait,
            faults: sym.faults,
            skip_at: None,
            blocks: 0,
            bytes: 0,
        };
        let mut uc = Unicorn::new_with_data(Arch::ARM, Mode::THUMB | Mode::MCLASS, state).unwrap();
        let rw = Permission::READ | Permission::WRITE;
        let map = |uc: &mut Unicorn<State>, at: u32, len: u32, perms, init: &[u8]| {
            uc.mem_map(u64::from(at), len as usize, perms).unwrap();
            uc.mem_write(u64::from(at), init).unwrap();
        };
        let code_bytes = round_up(image_bytes);
        let code = self.staged(CE_CODE_LOAD, code_bytes);
        map(
            &mut uc,
            CE_CODE_EXEC,
            code_bytes,
            Permission::READ | Permission::EXEC,
            code,
        );
        let host = self.staged(CE_HOST_BLOCK, CE_BLOCK_SIZE);
        map(
            &mut uc,
            CE_HOST_BLOCK,
            CE_BLOCK_SIZE,
            Permission::READ,
            host,
        );
        let dsp = self.staged(CE_DSP_BLOCK, CE_BLOCK_SIZE);
        map(&mut uc, CE_DSP_BLOCK, CE_BLOCK_SIZE, rw, dsp);
        for (start, end) in [
            (CE_PROGRAM_RAM, round_up(sym.bss_end)),
            sym.arena,
            sym.stack,
        ] {
            if end > start {
                let fill = vec![UNKNOWN_RAM_FILL; (end - start) as usize];
                map(&mut uc, start, end - start, rw, &fill);
            }
        }
        map(
            &mut uc,
            program.in_ring,
            program.in_ring_bytes,
            Permission::READ,
            &[],
        );
        map(&mut uc, program.out_ring, program.out_ring_bytes, rw, &[]);
        uc.mmio_map(
            u64::from(CE_MB_BASE),
            PAGE as usize,
            Some(|uc: &mut Unicorn<State>, offset: u64, _size: usize| {
                if offset == u64::from(CE_MB_B2A_STATUS) {
                    return u64::from(uc.get_data().mailbox.borrow().status);
                }
                fail(uc, format!("mailbox read at +{offset:#x}"));
                0
            }),
            Some(
                |uc: &mut Unicorn<State>, offset: u64, _size: usize, value: u64| {
                    let mailbox = uc.get_data().mailbox.clone();
                    let mut mb = mailbox.borrow_mut();
                    match offset as u32 {
                        CE_MB_B2A_CMD0 => mb.cmd = value as u32,
                        CE_MB_B2A_DAT0 => {
                            mb.data = value as u32;
                            mb.status |= CE_MB_CHANNEL0;
                            mb.doorbells += 1;
                        }
                        CE_MB_A2B_INTEN | CE_MB_A2B_STATUS if value as u32 == CE_MB_CHANNEL0 => {}
                        _ => fail(uc, format!("mailbox write {value:#x} at +{offset:#x}")),
                    }
                },
            ),
        )
        .unwrap();
        uc.mmio_map(
            SCB_VTOR & !u64::from(PAGE - 1),
            PAGE as usize,
            Some(|uc: &mut Unicorn<State>, offset: u64, _size: usize| {
                fail(uc, format!("system control read at +{offset:#x}"));
                0
            }),
            Some(
                |uc: &mut Unicorn<State>, offset: u64, _size: usize, value: u64| {
                    let line = 1u32 << CE_MB_A2B_IRQ;
                    let allowed: &[(u64, u32)] = &[
                        (SCB_VTOR & u64::from(PAGE - 1), CE_CODE_EXEC),
                        (0x010, 0),
                        (0x010, 7),
                        (0x014, CE_WAKE_CLOCKS - 1),
                        (0x018, 0),
                        (0x100, line),
                        (0x280, line),
                        (0xD04, 1 << 25),
                    ];
                    if !allowed.contains(&(offset, value as u32)) {
                        fail(
                            uc,
                            format!("system control write {value:#x} at +{offset:#x}"),
                        );
                    }
                },
            ),
        )
        .unwrap();
        uc.add_mem_hook(
            HookType::MEM_INVALID,
            1,
            0,
            |uc: &mut Unicorn<State>, access: MemType, address: u64, size: usize, _value: i64| {
                let pc = uc.reg_read(RegisterARM::PC).unwrap_or(0);
                fail(
                    uc,
                    format!("{access:?} at {address:#010x} ({size} bytes), pc {pc:#x}"),
                );
                false
            },
        )
        .unwrap();
        uc.add_block_hook(1, 0, |uc: &mut Unicorn<State>, address: u64, size: u32| {
            let state = uc.get_data_mut();
            if state.skip_at == Some(address) {
                state.skip_at = None;
            } else if address == state.wait || state.blocks >= SLICE_BLOCKS {
                uc.emu_stop().unwrap();
                return;
            }
            if state.faults.contains(&address) {
                fail(
                    uc,
                    format!("core 1 entered its fault handler at {address:#x}"),
                );
                return;
            }
            state.blocks += 1;
            state.bytes += u64::from(size);
        })
        .unwrap();
        let word = |at: usize| u32::from_le_bytes(front[at..at + 4].try_into().unwrap());
        uc.reg_write(RegisterARM::SP, u64::from(word(0))).unwrap();
        self.boots += 1;
        Core1 {
            uc,
            pc: u64::from(word(4) & !1),
        }
    }
}

fn fail(uc: &mut Unicorn<State>, message: String) {
    uc.get_data_mut().failure.get_or_insert(message);
    uc.emu_stop().unwrap();
}

/// Where a core-0 address lands in core 1's view, where the code region
/// is the low alias.
fn core1_address(addr: u32) -> u64 {
    if (CE_CODE_LOAD..CE_CODE_LOAD + CE_CODE_SIZE).contains(&addr) {
        u64::from(addr - CE_CODE_LOAD + CE_CODE_EXEC)
    } else {
        u64::from(addr)
    }
}

fn mailbox_offset(addr: u32) -> Option<u32> {
    (CE_MB_BASE..CE_MB_BASE + PAGE)
        .contains(&addr)
        .then(|| addr - CE_MB_BASE)
}

impl Port for Emu {
    fn read32(&mut self, addr: u32) -> u32 {
        if let Some(offset) = mailbox_offset(addr) {
            let mb = self.mailbox.borrow();
            return match offset {
                CE_MB_B2A_STATUS => mb.status,
                CE_MB_B2A_CMD0 => mb.cmd,
                CE_MB_B2A_DAT0 => mb.data,
                _ => panic!("core 0 read mailbox +{offset:#x}"),
            };
        }
        let mut word = [0; 4];
        self.read_bytes(addr, &mut word);
        u32::from_le_bytes(word)
    }

    fn write32(&mut self, addr: u32, value: u32) {
        if let Some(offset) = mailbox_offset(addr) {
            let mut mb = self.mailbox.borrow_mut();
            match offset {
                CE_MB_B2A_STATUS => mb.status &= !value,
                CE_MB_A2B_CMD0 => {}
                CE_MB_A2B_DAT0 => mb.kicks += 1,
                _ => panic!("core 0 wrote {value:#x} to mailbox +{offset:#x}"),
            }
            return;
        }
        self.write_bytes(addr, &value.to_le_bytes());
    }

    fn read_bytes(&mut self, addr: u32, out: &mut [u8]) {
        match &self.core1 {
            Some(core1) => core1
                .uc
                .mem_read(core1_address(addr), out)
                .unwrap_or_else(|e| panic!("core 0 read {addr:#x}: {e:?}")),
            None => out.copy_from_slice(self.staged(addr, out.len() as u32)),
        }
    }

    fn write_bytes(&mut self, addr: u32, data: &[u8]) {
        match &mut self.core1 {
            Some(core1) => core1
                .uc
                .mem_write(core1_address(addr), data)
                .unwrap_or_else(|e| panic!("core 0 wrote {addr:#x}: {e:?}")),
            None => {
                let at = (addr - STAGE_BASE) as usize;
                self.stage[at..at + data.len()].copy_from_slice(data);
            }
        }
    }

    fn barrier(&mut self) {}

    fn hold_core1(&mut self) {
        // RAM keeps what core 1 wrote to its own page across a reset; the
        // EQ's state there runs on into the next program (ABI.md "EQ").
        if let Some(core1) = self.core1.take() {
            let at = (CE_DSP_BLOCK - STAGE_BASE) as usize;
            let page = &mut self.stage[at..at + CE_BLOCK_SIZE as usize];
            core1
                .uc
                .mem_read(u64::from(CE_DSP_BLOCK), page)
                .expect("core 1's page");
        }
    }

    fn release_core1(&mut self) {
        assert!(self.core1.is_none(), "release without hold");
        self.core1 = Some(self.start());
    }
}
