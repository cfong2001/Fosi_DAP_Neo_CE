#!/usr/bin/env python3
"""Run a built core-1 program under Unicorn, with core 0 modelled in Python.

    emu.py [--seed N] [--seek AT:TO] [--io-error-at OFFSET] [--codec NAME]
           PROGRAM.elf PROGRAM.bin OUT.raw IN [IN ...]

Core 0 checks the image header, its CRC and its split of HIGHRAM1, copies
the image to CE_CODE_LOAD, releases core 1 at its reset vector and waits
for the READY doorbell. It then plays the inputs back to back exactly as
harness/host/ce_host.c does: it serves input requests from the files,
drains the PCM ring into OUT.raw and posts OPEN, SEEK and CLOSE. Core 0
runs whenever core 1 enters ce_port_sleep and every few thousand blocks.
Core 1 is stuck only when it waits twice with nothing new from core 0 in
between: a slice can end after it found nothing to do and before it waits.

Only the regions the ABI and the program declare are mapped, each with the
access core 1 may make: the core-0 block and the input ring are read-only,
the code is read and execute, the gap between the arena and the stack is
unmapped. Any other access, a write to the mailbox other than B2A channel
0, or entry to the fault handler stops the run with an error.

Prints the same JSON as ce_host plus instruction counts, which are
emulated, not measured: Unicorn counts instructions, not cycles.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import argparse
import bisect
import ctypes
import json
import random
import struct
import subprocess
import sys
import zlib
from pathlib import Path

from capstone import CS_ARCH_ARM, CS_MODE_MCLASS, CS_MODE_THUMB, Cs
from unicorn import (UC_ARCH_ARM, UC_HOOK_BLOCK, UC_HOOK_MEM_INVALID, UC_MODE_MCLASS, UC_MODE_THUMB,
                     UC_PROT_EXEC, UC_PROT_NONE, UC_PROT_READ, UC_PROT_WRITE, Uc, UcError)
from unicorn import unicorn_const
from unicorn.arm_const import (UC_ARM_REG_LR, UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2,
                               UC_ARM_REG_SP)

sys.path.insert(0, str(Path(__file__).resolve().parent))
from abi import ABI, STATUS_NAMES  # noqa: E402

A = ABI
PAGE = 0x1000
UNKNOWN_RAM_FILL = 0xA5
CORE0_EVERY_BLOCKS = 5000
MAX_INSTRUCTIONS = 2_000_000_000
SCB_VTOR = 0xE000ED08
RW = UC_PROT_READ | UC_PROT_WRITE
ACCESS = {getattr(unicorn_const, n): n[7:].lower() for n in dir(unicorn_const) if n.startswith("UC_MEM_")}


class Failure(Exception):
    pass


def round_up(value, unit=PAGE):
    return (value + unit - 1) // unit * unit


def symbols(elf):
    out = subprocess.run(["arm-none-eabi-nm", "-S", "-n", str(elf)], capture_output=True, text=True,
                         check=True).stdout
    table = {}
    for line in out.splitlines():
        fields = line.split()
        if len(fields) >= 3:
            table[fields[-1]] = int(fields[0], 16)
    funcs = []
    for line in out.splitlines():
        fields = line.split()
        if len(fields) == 4 and fields[2] in "tT":
            funcs.append((int(fields[0], 16), int(fields[1], 16), fields[3]))
    return table, funcs


def ring_ok(size):
    return A["CE_RING_MIN"] <= size <= A["CE_RING_MAX"] and size & (size - 1) == 0


def split_ok(ram, in_ring, out_ring):
    """CE_SPLIT_OK from ce_core1_abi.h."""
    space = A["CE_PROGRAM_SPACE"]
    return (ram % A["CE_PAGE_SIZE"] == 0 and A["CE_PROGRAM_RAM_MIN"] <= ram <= space and ring_ok(in_ring)
            and ring_ok(out_ring) and in_ring + out_ring <= space - ram)


def check_image(image):
    """Core 0's checks before it loads an image. Returns the header fields
    and the addresses of the rings."""
    base = A["CE_IMAGE_HEADER_OFFSET"]
    magic, version, size, crc, mask, ram, in_ring, out_ring = struct.unpack_from("<8I", image, base)
    name = image[base + A["CE_IMG_OFS_NAME"]:base + A["CE_IMG_OFS_NAME"] + A["CE_IMG_NAME_BYTES"]]
    zeroed = bytearray(image)
    struct.pack_into("<I", zeroed, base + A["CE_IMG_OFS_IMAGE_CRC32"], 0)
    if magic != A["CE_IMAGE_MAGIC"] or version != A["CE_ABI_VERSION"]:
        raise Failure("not an ABI image")
    if size != len(image) or size > A["CE_CODE_SIZE"] or crc != zlib.crc32(zeroed):
        raise Failure("image size or CRC does not match its header")
    if not split_ok(ram, in_ring, out_ring):
        raise Failure(f"image splits program space as {ram:#x} RAM, rings {in_ring:#x} and {out_ring:#x}")
    in_at = A["CE_PROGRAM_RAM"] + ram
    return {"codec_mask": mask, "name": name.rstrip(b"\0").decode(), "ram_bytes": ram,
            "in_ring": in_at, "in_ring_bytes": in_ring, "out_ring": in_at + in_ring, "out_ring_bytes": out_ring}


class Core1:
    """Core 1 under Unicorn: the program's memory map, mailbox and counters."""

    def __init__(self, elf, image, slice_blocks=CORE0_EVERY_BLOCKS):
        self.header = h = check_image(image)
        self.sym, funcs = symbols(elf)
        if (self.sym["__ce_stack_top"], self.sym["__ce_out_ring"]) != (h["in_ring"], h["out_ring"]):
            raise Failure("the image header and the linked program disagree on the split")
        self.slice_blocks = slice_blocks
        self.func_starts = [f[0] for f in funcs]
        self.funcs = funcs
        self.wait = self.sym["ce_port_sleep"]
        self.faults = {self.sym["ce_fault_entry"], self.sym["ce_fault"]}
        self.failure = None
        self.mailbox = {"status": 0, "cmd": 0, "data": 0, "doorbells": 0}
        self.instructions = 0
        self.per_func = {}
        self.block_sizes = {}
        self.blocks_since_stop = 0
        self.skip_at = None
        self.cs = Cs(CS_ARCH_ARM, CS_MODE_THUMB | CS_MODE_MCLASS)
        u = self.u = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
        s = self.sym

        code_bytes = round_up(len(image))
        self.code = ctypes.create_string_buffer(code_bytes)
        u.mem_map_ptr(A["CE_CODE_EXEC"], code_bytes, UC_PROT_READ | UC_PROT_EXEC, self.code)
        u.mem_map_ptr(A["CE_CODE_LOAD"], code_bytes, UC_PROT_NONE, self.code)
        u.mem_map(A["CE_HOST_BLOCK"], A["CE_BLOCK_SIZE"], UC_PROT_READ)
        u.mem_map(A["CE_DSP_BLOCK"], A["CE_BLOCK_SIZE"], RW)
        self.ram = [(A["CE_PROGRAM_RAM"], round_up(s["__ce_bss_end"])),
                    (s["__ce_arena_start"], s["__ce_arena_end"]),
                    (s["__ce_stack_bottom"], s["__ce_stack_top"])]
        for start, end in self.ram:
            if end > start:
                u.mem_map(start, end - start, RW)
                u.mem_write(start, bytes([UNKNOWN_RAM_FILL]) * (end - start))
        u.mem_map(h["in_ring"], h["in_ring_bytes"], UC_PROT_READ)
        u.mem_map(h["out_ring"], h["out_ring_bytes"], RW)
        u.mmio_map(A["CE_MB_BASE"], PAGE, self._mb_read, None, self._mb_write, None)
        u.mmio_map(SCB_VTOR & ~(PAGE - 1), PAGE, self._scb_read, None, self._scb_write, None)
        u.hook_add(UC_HOOK_MEM_INVALID, self._invalid)
        u.hook_add(UC_HOOK_BLOCK, self._block)

        u.mem_write(A["CE_CODE_LOAD"], image)
        sp, reset = struct.unpack_from("<II", image, 0)
        u.reg_write(UC_ARM_REG_SP, sp)
        self.pc = reset & ~1

    def _fail(self, message):
        if self.failure is None:
            self.failure = message
        self.u.emu_stop()

    def _invalid(self, uc, access, address, size, value, data):
        pc = uc.reg_read(UC_ARM_REG_PC)
        self._fail(f"{ACCESS.get(access, access)} at {address:#010x} ({size} bytes), pc {pc:#x}")
        return False

    def _mb_read(self, uc, offset, size, data):
        if offset == A["CE_MB_B2A_STATUS"]:
            return self.mailbox["status"]
        self._fail(f"mailbox read at +{offset:#x}")
        return 0

    def _mb_write(self, uc, offset, size, value, data):
        if offset in (A["CE_MB_A2B_INTEN"], A["CE_MB_A2B_STATUS"]) and value == A["CE_MB_CHANNEL0"]:
            pass  # core 1's sleep: its wake line on, a kick acknowledged
        elif offset == A["CE_MB_B2A_CMD0"]:
            self.mailbox["cmd"] = value
        elif offset == A["CE_MB_B2A_DAT0"]:
            self.mailbox["data"] = value
            self.mailbox["status"] |= A["CE_MB_CHANNEL0"]
            self.mailbox["doorbells"] += 1
        else:
            self._fail(f"mailbox write {value:#x} at +{offset:#x}")

    def _scb_read(self, uc, offset, size, data):
        self._fail(f"system control read at +{offset:#x}")
        return 0

    def _scb_write(self, uc, offset, size, value, data):
        line = 1 << A["CE_MB_A2B_IRQ"]
        # VTOR at reset, then what core 1's sleep writes: SysTick, the
        # mailbox line's enable and clear, and the clear of a pending tick.
        allowed = {SCB_VTOR & (PAGE - 1): (A["CE_CODE_EXEC"],), 0x010: (0, 7),
                   0x014: (A["CE_WAKE_CLOCKS"] - 1,), 0x018: (0,), 0x100: (line,), 0x280: (line,),
                   0xD04: (1 << 25,)}
        if value not in allowed.get(offset, ()):
            self._fail(f"system control write {value:#x} at +{offset:#x}")

    def _block(self, uc, address, size, data):
        if address == self.skip_at:
            self.skip_at = None
        elif address == self.wait or self.blocks_since_stop >= self.slice_blocks:
            uc.emu_stop()
            return
        if address in self.faults:
            self._fail(f"core 1 entered its fault handler at {address:#x}")
            return
        key = (address, size)
        count = self.block_sizes.get(key)
        if count is None:
            count = len(list(self.cs.disasm(bytes(uc.mem_read(address, size)), address)))
            self.block_sizes[key] = count
        self.instructions += count
        index = bisect.bisect_right(self.func_starts, address) - 1
        name = self.funcs[index][2] if index >= 0 else "?"
        self.per_func[name] = self.per_func.get(name, 0) + count
        self.blocks_since_stop += 1
        if self.instructions > MAX_INSTRUCTIONS:
            self._fail("instruction limit reached")

    def run(self):
        """Run core 1 until it enters ce_port_sleep or a slice ends."""
        self.skip_at = self.pc
        self.blocks_since_stop = 0
        try:
            self.u.emu_start(self.pc | 1, 0xFFFFFFFF)
        except UcError as error:
            self._fail(f"{error} at pc {self.u.reg_read(UC_ARM_REG_PC):#x}")
        if self.failure:
            raise Failure(self.failure)
        self.pc = self.u.reg_read(UC_ARM_REG_PC)

    def stack_used(self):
        bottom, top = self.sym["__ce_stack_bottom"], self.sym["__ce_stack_top"]
        stack = bytes(self.u.mem_read(bottom, top - bottom))
        untouched = len(stack) - len(stack.lstrip(bytes([UNKNOWN_RAM_FILL])))
        return top - bottom - untouched, top - bottom


class Block:
    """A control block as named little-endian words."""

    def __init__(self, u, base, prefix):
        self.u, self.base, self.prefix = u, base, prefix

    def __getattr__(self, field):
        offset = A[f"{self.prefix}{field.upper()}"]
        return struct.unpack("<I", self.u.mem_read(self.base + offset, 4))[0]

    def set(self, field, value):
        self.u.mem_write(self.base + A[f"{self.prefix}{field.upper()}"], struct.pack("<I", value & 0xFFFFFFFF))


class Core0:
    """The reference core-0 algorithm, as ce_host.c implements it in C."""

    def __init__(self, core1, codec, paths, out, seed, seek, io_error_at, open_flags=0):
        self.c1 = core1
        u = core1.u
        self.host = Block(u, A["CE_HOST_BLOCK"], "CE_HOST_OFS_")
        self.dsp = Block(u, A["CE_DSP_BLOCK"], "CE_DSP_OFS_")
        h = core1.header
        self.in_ring, self.in_size = h["in_ring"], h["in_ring_bytes"]
        self.out_ring, self.out_size = h["out_ring"], h["out_ring_bytes"]
        self.codec, self.paths, self.out = codec, paths, out
        self.rng = random.Random(seed)
        self.seek = seek
        self.io_error_at = io_error_at
        self.open_flags = open_flags
        self.current = -1
        self.file = None
        self.file_pos = 0
        self.serving = False
        self.pending = None
        self.streaming = False
        self.seg_start = 0
        self.frame_bytes = 0
        self.end_pos = 0
        self.closed = False
        self.done = False
        self.out_bytes = 0
        self.reports = [{"open": None} for _ in paths]

    def chunk(self, most):
        pick = self.rng.randrange(8)
        n = 1 + self.rng.randrange(7) if pick == 0 else 1 + self.rng.randrange(6000) if pick < 6 else most
        return min(n, most)

    def post(self, cmd):
        self.host.set("cmd", A[cmd])
        self.host.set("cmd_seq", self.host.cmd_seq + 1)
        self.pending = cmd

    def open_next(self):
        self.current += 1
        self.streaming = False
        self.file = None
        self.serving = False
        if self.current >= len(self.paths):
            self.post("CE_CMD_CLOSE")
            return
        self.file = Path(self.paths[self.current]).read_bytes()
        self.file_pos = 0
        self.host.set("open_codec", self.codec)
        self.host.set("open_size", len(self.file))
        self.host.set("open_flags", self.open_flags)
        self.post("CE_CMD_OPEN")

    def serve_input(self):
        progress = False
        host, dsp = self.host, self.dsp
        want = dsp.in_want_epoch
        if want != host.in_epoch:
            self.file_pos = dsp.in_want_offset
            if self.file is not None and self.file_pos > len(self.file):
                raise Failure(f"core 1 asked for offset {self.file_pos}")
            host.set("in_epoch_pos", host.in_head)
            host.set("in_status", A["CE_OK"])
            host.set("in_epoch", want)
            self.serving = self.file is not None
            progress = True
        if not self.serving or host.in_status != A["CE_OK"]:
            return progress
        head = host.in_head
        used = (head - dsp.in_tail) & 0xFFFFFFFF
        if used > self.in_size:
            raise Failure(f"input ring holds {used} bytes")
        n = self.chunk(min(self.in_size - used, len(self.file) - self.file_pos))
        if self.io_error_at is not None and 0 <= self.io_error_at - self.file_pos < n:
            n = self.io_error_at - self.file_pos
        if n == 0:
            if self.file_pos != self.io_error_at or self.file_pos >= len(self.file):
                return progress
            host.set("in_status", A["CE_ERR_IO"])
            return True
        at = head & (self.in_size - 1)
        first = min(n, self.in_size - at)
        data = self.file[self.file_pos:self.file_pos + n]
        self.c1.u.mem_write(self.in_ring + at, data[:first])
        self.c1.u.mem_write(self.in_ring, data[first:])
        host.set("in_head", head + n)
        self.file_pos += n
        return True

    def bytes_before_seek(self):
        played = (self.host.out_tail - self.seg_start) & 0xFFFFFFFF
        return self.seek[0] * self.frame_bytes - played

    def drain_output(self):
        tail, head = self.host.out_tail, self.dsp.out_head
        held = (head - tail) & 0xFFFFFFFF
        if held > self.out_size:
            raise Failure(f"PCM ring holds {held} bytes")
        if self.pending:
            room = 0 if self.pending == "CE_CMD_SEEK" else (self.end_pos - tail) & 0xFFFFFFFF
        elif not self.streaming:
            room = (self.end_pos - tail) & 0xFFFFFFFF
        elif self.seek and self.current == 0:
            room = min(held, self.bytes_before_seek())
        else:
            room = held
        n = self.chunk(room)
        if n == 0:
            return False
        at = tail & (self.out_size - 1)
        first = min(n, self.out_size - at)
        self.out.write(bytes(self.c1.u.mem_read(self.out_ring + at, first)))
        self.out.write(bytes(self.c1.u.mem_read(self.out_ring, n - first)))
        self.out_bytes += n
        self.host.set("out_tail", tail + n)
        return True

    def acknowledged(self):
        status = self.dsp.cmd_status
        cmd, self.pending = self.pending, None
        if cmd == "CE_CMD_CLOSE":
            self.closed = True
        elif cmd == "CE_CMD_OPEN":
            report = self.reports[self.current]
            report["open"] = STATUS_NAMES[status]
            if status != A["CE_OK"]:
                self.open_next()
                return
            if self.dsp.seg_start != self.end_pos:
                raise Failure(f"stream {self.current} starts at {self.dsp.seg_start}, "
                              f"the last one ended at {self.end_pos}")
            report.update(end="NONE", rate=self.dsp.sample_rate, channels=self.dsp.channels,
                          bits=self.dsp.bits, total_frames=self.dsp.total_frames)
            self.frame_bytes = report["channels"] * report["bits"] // 8
            self.seg_start = self.dsp.seg_start
            self.streaming = True
        elif cmd == "CE_CMD_SEEK":
            if status != A["CE_OK"] or self.dsp.seg_frame != self.seek[1]:
                raise Failure(f"seek to {self.seek[1]} gave status {status}, frame {self.dsp.seg_frame}")
            self.seg_start = self.dsp.seg_start
            self.host.set("out_tail", self.seg_start)
            self.seek = None

    def run_commands(self):
        if self.pending:
            if self.dsp.cmd_ack != self.host.cmd_seq:
                return False
            self.acknowledged()
            return True
        if self.current < 0:
            self.open_next()
            return True
        if not self.streaming:
            return False
        if self.seek and self.current == 0:
            # A stream that ends before the seek point plays whole, then seeks.
            ended = self.dsp.seg_status != A["CE_OK"] and self.host.out_tail == self.dsp.out_head
            if self.bytes_before_seek() != 0 and not ended:
                return False
            self.host.set("seek_frame", self.seek[1])
            self.post("CE_CMD_SEEK")
            return True
        seg_status = self.dsp.seg_status
        if seg_status == A["CE_OK"]:
            return False
        self.end_pos = self.dsp.out_head
        if (self.end_pos - self.seg_start) % self.frame_bytes:
            raise Failure(f"stream {self.current} ended inside a frame")
        self.reports[self.current]["end"] = STATUS_NAMES[seg_status]
        self.open_next()
        return True

    def step(self):
        progress = self.run_commands()
        progress |= self.serve_input()
        progress |= self.drain_output()
        if self.closed and not self.pending and self.host.out_tail == self.end_pos:
            self.done = True
        return progress or self.done


def boot(elf, image, slice_blocks=CORE0_EVERY_BLOCKS):
    """Release core 1 and run it to its first wait, which follows READY."""
    core1 = Core1(elf, image, slice_blocks)
    while core1.pc != core1.wait:
        core1.run()
    dsp = Block(core1.u, A["CE_DSP_BLOCK"], "CE_DSP_OFS_")
    if core1.mailbox["cmd"] != A["CE_MB_READY"] or core1.mailbox["data"] != A["CE_DSP_BLOCK"]:
        raise Failure("core 1 did not ring READY")
    if dsp.magic != A["CE_DSP_MAGIC"] or dsp.abi_version != A["CE_ABI_VERSION"]:
        raise Failure("core-1 block has no magic after READY")
    if dsp.codec_mask != core1.header["codec_mask"] or dsp.state != A["CE_STATE_IDLE"]:
        raise Failure("booted program does not match its image header")
    core1.mailbox["status"] = 0
    return core1


def play(elf, image, codec, paths, out_path, seed=1, seek=None, io_error_at=None,
         slice_blocks=CORE0_EVERY_BLOCKS, open_flags=0):
    """Boot the program and play the inputs, each OPEN with `open_flags`.
    Returns the report dict."""
    core1 = boot(elf, image, slice_blocks)
    boot_instructions = core1.instructions
    with open(out_path, "wb") as out:
        core0 = Core0(core1, codec, paths, out, seed, seek, io_error_at, open_flags)
        idle_waits = 0
        while not core0.done:
            at_wait = core1.pc == core1.wait
            if core0.step():
                idle_waits = 0
            elif at_wait:
                idle_waits += 1
                if idle_waits == 2:
                    raise Failure("core 1 waits and core 0 has nothing to do")
            if not core0.done:
                core1.run()
    used, size = core1.stack_used()
    top = sorted(core1.per_func.items(), key=lambda item: -item[1])[:5]
    return {"bytes": core0.out_bytes, "streams": core0.reports, "instructions": core1.instructions,
            "boot_instructions": boot_instructions, "doorbells": core1.mailbox["doorbells"],
            "stack_used": used, "stack_size": size, "top_functions": top}


def fence_cases(sym, header):
    """(name, Thumb code, literal) that must each stop the run. The code runs in
    place of ce_port_sleep: ldr r1, [pc, #4]; <op>; bx lr; nop; .word literal."""
    store, load = 0x6008, 0x6808  # str r0, [r1] / ldr r0, [r1]
    return [
        ("write to the core-0 block", store, A["CE_HOST_BLOCK"]),
        ("write to the input ring", store, header["in_ring"] + 0x100),
        ("write to the code", store, A["CE_CODE_EXEC"] + 0x100),
        ("read of the core-0 view of the code", load, A["CE_CODE_LOAD"]),
        ("read below the stack", load, sym["__ce_stack_bottom"] - 4),
        ("read past HIGHRAM1", load, A["CE_RAM_BASE"] + A["CE_RAM_SIZE"]),
        ("write to an A2B mailbox register", store, A["CE_MB_BASE"] + A["CE_MB_A2B_CMD0"]),
        ("read of unknown MMIO", load, 0x40000000),
        ("undefined instruction", 0xDE00, 0),
    ]


LIBC_LENGTHS = list(range(41)) + [100, 1000]
LIBC_MAX_PER_BYTE = {"memset": 0.5, "memcpy": 1.0}  # instructions per byte of a 4 KiB call


def call(core1, function, *args):
    """Run one function of the booted program with args in r0 to r2 until it
    returns to ce_port_sleep. Returns the instructions it took."""
    for reg, value in zip((UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2), args):
        core1.u.reg_write(reg, value)
    core1.u.reg_write(UC_ARM_REG_LR, core1.wait | 1)
    core1.pc = core1.sym[function]
    before = core1.instructions
    while core1.pc != core1.wait:
        core1.run()
    return core1.instructions - before


def libc_test(elf, image):
    """memset and memcpy at every alignment and short length, against Python,
    and their cost per byte on 4 KiB. Returns the problems found."""
    core1 = boot(elf, image, slice_blocks=1 << 30)
    u, base = core1.u, core1.header["out_ring"]
    src_base, guard = base + 0x1000, bytes([0x11]) * 0x800
    pattern = bytes((i * 37 + 5) & 0xFF for i in range(0x1100))
    problems = []
    for n in LIBC_LENGTHS:
        for d in range(4):
            u.mem_write(base, guard)
            call(core1, "memset", base + 16 + d, 0x35A, n)
            want = guard[:16 + d] + bytes([0x5A]) * n + guard[16 + d + n:]
            if bytes(u.mem_read(base, len(guard))) != want:
                problems.append(f"memset of {n} bytes at offset {d}")
            for si in range(4):
                u.mem_write(base, guard)
                u.mem_write(src_base, pattern)
                call(core1, "memcpy", base + 16 + d, src_base + si, n)
                want = guard[:16 + d] + pattern[si:si + n] + guard[16 + d + n:]
                if bytes(u.mem_read(base, len(guard))) != want:
                    problems.append(f"memcpy of {n} bytes to offset {d} from offset {si}")
    costs = {"memset": call(core1, "memset", base, 0, 4096) / 4096,
             "memcpy": max(call(core1, "memcpy", base, src_base + si, 4096) / 4096 for si in (0, 1))}
    problems += [f"{name} takes {cost:.2f} instructions a byte, more than {LIBC_MAX_PER_BYTE[name]}"
                 for name, cost in costs.items() if cost > LIBC_MAX_PER_BYTE[name]]
    return problems, costs


SLICE_TEST_BLOCKS = range(1, 25)
SLICE_TEST_SEEDS = range(1, 9)


def slice_test(elf, image, work):
    """Play a short WAV with core 0 running every 1 to 24 blocks, so that slices
    end between every check core 1 makes and its wait. Returns failed runs."""
    import wave
    path, out = work / "slices.wav", work / "slices.raw"
    pcm = bytes((i * 7) & 0xFF for i in range(4 * 3000))
    with wave.open(str(path), "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(44100)
        w.writeframes(pcm)
    failed = []
    for blocks in SLICE_TEST_BLOCKS:
        for seed in SLICE_TEST_SEEDS:
            try:
                play(elf, image, A["CE_CODEC_WAV"], [str(path)], out, seed=seed, slice_blocks=blocks)
                if out.read_bytes() != pcm:
                    failed.append(f"{blocks} blocks, seed {seed}: PCM differs")
            except Failure as error:
                failed.append(f"{blocks} blocks, seed {seed}: {error}")
    return failed


def self_test(elf, image):
    """Prove the fences bite: each patched access must raise Failure. Then
    prove that short slices do not look like a stuck core 1."""
    results = []
    for name, op, literal in fence_cases(symbols(elf)[0], check_image(image)):
        core1 = boot(elf, image)
        wait = core1.wait
        assert wait % 4 == 0, "ce_port_sleep must be word aligned for the patch"
        patch = struct.pack("<HHHHI", 0x4901, op, 0x4770, 0xBF00, literal)
        core1.u.mem_write(A["CE_CODE_EXEC"] + wait, patch)
        core1.u.ctl_remove_cache(wait, wait + len(patch))
        try:
            core1.run()
            results.append((name, False, "not caught"))
        except Failure as error:
            results.append((name, True, str(error)))
    core1 = boot(elf, image)
    try:
        core1.run()
        results.append(("unpatched control run", True, "no failure"))
    except Failure as error:
        results.append(("unpatched control run", False, str(error)))
    problems, costs = libc_test(elf, image)
    results.append(("memset and memcpy", not problems, "; ".join(problems[:3]) or
                    ", ".join(f"{name} {cost:.2f} instructions a byte" for name, cost in costs.items())))
    failed = slice_test(elf, image, elf.parent)
    runs = len(SLICE_TEST_BLOCKS) * len(SLICE_TEST_SEEDS)
    results.append((f"slices of 1 to 24 blocks, {runs} runs", not failed,
                    f"{len(failed)} failed, first {failed[0]}" if failed else "all play the WAV exactly"))
    return results


def main():
    if sys.argv[1:2] == ["--self-test"]:
        results = self_test(Path(sys.argv[2]), Path(sys.argv[3]).read_bytes())
        for name, ok, message in results:
            print(f"{'ok  ' if ok else 'FAIL'} {name}: {message}")
        sys.exit(0 if all(ok for _, ok, _ in results) else 1)
    parser = argparse.ArgumentParser()
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--seek")
    parser.add_argument("--io-error-at", type=lambda v: int(v, 0))
    parser.add_argument("--codec", default="wav")
    parser.add_argument("elf", type=Path)
    parser.add_argument("bin", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("inputs", nargs="+")
    args = parser.parse_args()
    seek = tuple(int(v) for v in args.seek.split(":")) if args.seek else None
    codec = A[f"CE_CODEC_{args.codec.upper()}"]
    try:
        report = play(args.elf, args.bin.read_bytes(), codec, args.inputs, args.out, args.seed, seek,
                      args.io_error_at)
    except Failure as error:
        sys.exit(f"emu: {error}")
    print(json.dumps(report))


if __name__ == "__main__":
    main()
