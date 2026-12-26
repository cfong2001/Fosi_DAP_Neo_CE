#!/usr/bin/env python3
"""Plan and check module 0's overlays (DESIGN.md, "Overlays").

tools/build-device.sh links module 0 twice. The first, graph link keeps all
code in .code and each overlay's entry table (`overlay!` in
device/src/overlay.rs, the input section `.overlay.<name>`) apart. Its map
names every input section and where it went, and `--emit-relocs` keeps
every relocation, so the two give the call graph between input sections.

`plan` reads that graph. An overlay gets every function and constant that
its table reaches and nothing in module 0 reaches without passing through
an overlay table; what two overlays reach stays in module 0. An overlay too
large for the window leaves one function, with all it reaches, in module 0.
That happens to the read-only build, where the code that writes is gone and
no second overlay reaches some of what the library shares. It writes the
overlays.ld that neo.ld includes in the final link: one OVERLAY section per
table, at the window, listing those input sections by name.

`check` reads the final link the same way and fails the build unless:

1. module 0 refers into an overlay only at the start of its table;
2. no overlay refers into another;
3. each overlay holds what the plan gave it, so both links agreed;
4. neither an overlay nor an interrupt handler can reach the loader
   (`.text.neo_overlay_load`) or an overlay table, through any chain of
   module 0 code: the loader replaces the window, so the code calling it
   must not be there, and only the thread runs overlays.

Calls between the two sides are resolved by the one linker in one link, so
a call cannot reach a stale address; these rules cover what the linker
cannot see.
"""
import argparse
import bisect
import re
import struct
import sys
from collections import deque
from pathlib import Path

WINDOW = 0x0307A000
# Its length (device/neo.ld), and what a plan that has to make room leaves
# free, for the padding between functions that the plan cannot see.
WINDOW_BYTES = 0x453C
SPARE = 256
# Module 0 code room in the final link: the stock code length 0x29C14 less
# the top that device/neo.ld gives to TAIL_RAM.
CODE_ROOM = 0x27000
TABLE_PREFIX = '.overlay.'
LOADER = '.text.neo_overlay_load'
LMA = 0x10000000
BUILT_IN = 'compiler_builtins'

R_ARM_ABS32 = 2
R_ARM_THM_CALL = 10
R_ARM_THM_JUMP24 = 30
R_ARM_THM_MOVW_ABS_NC = 47
R_ARM_THM_MOVT_ABS = 48
R_ARM_THM_JUMP19 = 51
KNOWN = {R_ARM_ABS32, R_ARM_THM_CALL, R_ARM_THM_JUMP24, R_ARM_THM_MOVW_ABS_NC,
         R_ARM_THM_MOVT_ABS, R_ARM_THM_JUMP19}
STT_FUNC = 2
STT_SECTION = 3
SHT_REL = 9
SHT_NOBITS = 8
SHT_SYMTAB = 2


class Refused(Exception):
    pass


class Node:
    """One input section, where the link put it."""

    def __init__(self, out, vma, size, name, file):
        self.out, self.vma, self.size, self.name, self.file = out, vma, size, name, file

    def __repr__(self):
        return f'{self.name} ({self.out} {self.vma:#x}+{self.size:#x})'

    def table(self):
        """The overlay whose entry table this is, or None."""
        return self.name[len(TABLE_PREFIX):] if self.name.startswith(TABLE_PREFIX) else None


LINE = re.compile(r'^\s*([0-9a-f]+)\s+([0-9a-f]+)\s+([0-9a-f]+)\s+(\d+) (\s*)(\S.*)$')


def read_map(text):
    """Output section name -> its input sections in address order."""
    sections, out = {}, None
    for line in text.splitlines()[1:]:
        m = LINE.match(line)
        if not m:
            continue
        vma, _, size, _, indent, rest = m.groups()
        if len(indent) == 0:
            out = rest.split()[0]
            sections.setdefault(out, [])
        elif len(indent) == 8 and rest.endswith(')') and ':(' in rest:
            file, name = rest[:-1].rsplit(':(', 1)
            sections[out].append(Node(out, int(vma, 16), int(size, 16), name, file))
    return sections


class Elf:
    """The parts of an ELF32 little-endian ARM executable this tool reads."""

    def __init__(self, raw):
        if raw[:6] != b'\x7fELF\x01\x01':
            raise Refused('not a 32-bit little-endian ELF')
        self.raw = raw
        shoff = struct.unpack_from('<I', raw, 32)[0]
        entsize, count, names = struct.unpack_from('<HHH', raw, 46)
        self.headers = [struct.unpack_from('<10I', raw, shoff + i * entsize) for i in range(count)]
        strtab = self.headers[names][4]
        self.names = [self.cstr(strtab + h[0]) for h in self.headers]
        symtab = next(i for i, h in enumerate(self.headers) if h[1] == SHT_SYMTAB)
        _, _, _, _, off, size, link, _, _, ent = self.headers[symtab]
        sym_names = self.headers[link][4]
        self.symbols = []
        for at in range(off, off + size, ent):
            name, value, _, info, _, shndx = struct.unpack_from('<IIIBBH', raw, at)
            self.symbols.append((self.cstr(sym_names + name), value, info & 0xF, shndx))

    def cstr(self, at):
        return self.raw[at:self.raw.index(b'\0', at)].decode()

    def section(self, name):
        index = self.names.index(name)
        return index, self.headers[index]

    def contents(self, index, vma, length):
        _, kind, _, addr, off, size, *_ = self.headers[index]
        if kind == SHT_NOBITS or not addr <= vma <= vma + length <= addr + size:
            raise Refused(f'no bytes at {vma:#x} in {self.names[index]}')
        return self.raw[off + vma - addr:off + vma - addr + length]

    def relocations(self):
        """(output section index, offset, type, symbol index) for every
        relocation the link kept."""
        for h in self.headers:
            if h[1] != SHT_REL:
                continue
            _, _, _, _, off, size, _, info, _, ent = h
            for at in range(off, off + size, ent):
                offset, rinfo = struct.unpack_from('<II', self.raw, at)
                yield info, offset, rinfo & 0xFF, rinfo >> 8


def thumb_branch(hw1, hw2, place, kind):
    """The target of a Thumb-2 BL, BLX, B.W or B<c>.W at `place`."""
    s = hw1 >> 10 & 1
    j1, j2 = hw2 >> 13 & 1, hw2 >> 11 & 1
    if kind == R_ARM_THM_JUMP19:
        imm = s << 20 | j2 << 19 | j1 << 18 | (hw1 & 0x3F) << 12 | (hw2 & 0x7FF) << 1
        imm -= (1 << 21) if s else 0
        return place + 4 + imm
    i1, i2 = ~(j1 ^ s) & 1, ~(j2 ^ s) & 1
    imm = s << 24 | i1 << 23 | i2 << 22 | (hw1 & 0x3FF) << 12 | (hw2 & 0x7FF) << 1
    imm -= (1 << 25) if s else 0
    base = place + 4
    if kind == R_ARM_THM_CALL and not hw2 & 0x1000:
        base &= ~3          # BLX to ARM state
    return base + imm


def movw_imm(hw1, hw2):
    return (hw1 & 0xF) << 12 | (hw1 >> 10 & 1) << 11 | (hw2 >> 12 & 7) << 8 | hw2 & 0xFF


class Graph:
    """Input sections and the references between them."""

    def __init__(self, elf_raw, map_text):
        self.elf = Elf(elf_raw)
        self.sections = read_map(map_text)
        self.by_out = {}
        for out, nodes in self.sections.items():
            if out in self.elf.names:
                ordered = sorted((n for n in nodes if n.size), key=lambda n: n.vma)
                self.by_out[self.elf.names.index(out)] = ([n.vma for n in ordered], ordered)
        self.nodes = [n for nodes in self.sections.values() for n in nodes]
        self.edges = {id(n): set() for n in self.nodes}
        self.node_of = {id(n): n for n in self.nodes}
        self._read_edges()

    def find(self, index, vma):
        starts, nodes = self.by_out.get(index, ([], []))
        k = bisect.bisect_right(starts, vma) - 1
        if k >= 0 and vma < nodes[k].vma + nodes[k].size:
            return nodes[k]
        return None

    def _read_edges(self):
        pending_movw = {}
        for target_out, offset, kind, sym in self.elf.relocations():
            if kind not in KNOWN:
                raise Refused(f'relocation type {kind} at {offset:#x} is not one this tool reads')
            source = self.find(target_out, offset)
            if source is None:
                continue
            name, value, stype, shndx = self.elf.symbols[sym]
            if shndx == 0 or shndx >= 0xFF00:
                continue            # undefined or absolute: no section
            if stype != STT_SECTION:
                at = value & ~1 if stype == STT_FUNC else value
            elif kind == R_ARM_ABS32:
                at = struct.unpack('<I', self.elf.contents(target_out, offset, 4))[0]
            elif kind in (R_ARM_THM_CALL, R_ARM_THM_JUMP24, R_ARM_THM_JUMP19):
                hw1, hw2 = struct.unpack('<HH', self.elf.contents(target_out, offset, 4))
                at = thumb_branch(hw1, hw2, offset, kind)
            else:
                hw1, hw2 = struct.unpack('<HH', self.elf.contents(target_out, offset, 4))
                key = (id(source), sym)
                if kind == R_ARM_THM_MOVW_ABS_NC:
                    pending_movw[key] = movw_imm(hw1, hw2)
                    continue
                if key not in pending_movw:
                    raise Refused(f'MOVT at {offset:#x} has no MOVW before it')
                at = movw_imm(hw1, hw2) << 16 | pending_movw.pop(key)
            target = self.find(shndx, at) or self.find(shndx, at & ~1)
            if target is not None and target is not source:
                self.edges[id(source)].add(id(target))

    def reach(self, starts, stop):
        """Node ids reachable from `starts`, not entering a node `stop` holds."""
        seen = set(starts)
        todo = deque(starts)
        while todo:
            for nxt in self.edges[todo.popleft()]:
                if nxt not in seen and not stop(nxt):
                    seen.add(nxt)
                    todo.append(nxt)
        return seen

    def path(self, starts, goal, stop):
        """A chain of nodes from one of `starts` to `goal`, for a message."""
        back = {s: None for s in starts}
        todo = deque(starts)
        while todo:
            at = todo.popleft()
            if at == goal:
                chain = []
                while at is not None:
                    chain.append(self.node_of[at].name)
                    at = back[at]
                return ' <- '.join(chain)
            for nxt in self.edges[at]:
                if nxt not in back and not stop(nxt):
                    back[nxt] = at
                    todo.append(nxt)
        return '?'


def built_in(node):
    """From the compiler's own library, whose outlined functions are numbered
    from 0 as the firmware's are: a name in both is two functions."""
    return BUILT_IN in node.file


def twice(graph):
    """The names of sections that library and the firmware both have."""
    return ({n.name for n in graph.nodes if built_in(n)}
            & {n.name for n in graph.nodes if not built_in(n)})


def movable(node, unique, shared):
    if node.name in shared and built_in(node):
        return False
    return (node.out == '.code' and node.file != '<internal>' and unique[node.name] == 1
            and node.name.startswith(('.text.', '.rodata.')) and node.name != LOADER)


def plan(graph):
    """Overlay name -> the input section names it takes, its table first."""
    unique, shared = {}, twice(graph)
    for n in graph.nodes:
        if n.name not in shared or not built_in(n):
            unique[n.name] = unique.get(n.name, 0) + 1
    tables = {n.table(): id(n) for n in graph.nodes if n.table()}
    is_table = set(tables.values())
    roots = {id(n) for n in graph.nodes if not movable(n, unique, shared) and id(n) not in is_table}
    while True:
        resident = graph.reach(roots, lambda i: i in is_table)
        owned = {}
        for name, table in tables.items():
            reached = graph.reach([table], lambda i: i in resident or i in is_table)
            owned[name] = reached
        shared = set()
        names = list(owned)
        for i, a in enumerate(names):
            for b in names[i + 1:]:
                shared |= owned[a] & owned[b]
        if not shared:
            shared = {i for name in names
                      if (i := spill(graph, owned[name], tables[name], resident | is_table))}
        if not shared:
            break
        roots |= shared
    result = {}
    for name, table in tables.items():
        nodes = [graph.node_of[i] for i in owned[name] if i != table]
        nodes.sort(key=lambda n: n.vma)
        result[name] = [graph.node_of[table].name] + [n.name for n in nodes]
    return result


def spill(graph, owned, table, outside):
    """What an overlay larger than the window leaves in module 0: the
    function that frees enough with the fewest bytes, or None if it fits."""
    size = sum(graph.node_of[i].size for i in owned)
    if size <= WINDOW_BYTES:
        return None
    best = None
    for i in owned - {table}:
        freed = sum(graph.node_of[j].size
                    for j in graph.reach([i], lambda j: j in outside))
        if freed >= size - WINDOW_BYTES + SPARE and (best is None or freed < best[0]):
            best = freed, i
    if best is None:
        raise Refused(f'{graph.node_of[table].name} takes {size} bytes, over {WINDOW_BYTES}')
    return best[1]


def linker_script(overlays, shared=frozenset()):
    """`shared` is what `twice` gives: the library's stay in module 0."""
    lines = ['/* Written by tools/overlay_link.py from the graph link. Do not edit. */',
             f'__code_room = {CODE_ROOM:#x};']
    if overlays:
        lines += ['', 'SECTIONS', '{',
                  f'    OVERLAY {WINDOW:#x} : NOCROSSREFS AT({LMA:#x})', '    {']
        for name, sections in sorted(overlays.items()):
            lines.append(f'        {TABLE_PREFIX}{name}')
            lines.append('        {')
            lines.append(f'            KEEP(*({sections[0]}))')
            lines += [f'            *(EXCLUDE_FILE(*{BUILT_IN}*) {s})' if s in shared else f'            *({s})'
                      for s in sections[1:]]
            lines.append('        }')
        lines += ['    } > OVERLAY_WINDOW', '}']
        for name in sorted(overlays):
            lines.append(f'ASSERT(ADDR({TABLE_PREFIX}{name}) == __overlay_window, '
                         f'"overlay {name} must start at the window")')
    return '\n'.join(lines) + '\n'


def handler_roots(graph):
    """The nodes of the exception and interrupt handlers in the vector
    table: every entry but the stack pointer and reset."""
    index, header = graph.elf.section('.code')
    table = next(n for n in graph.sections['.code'] if n.name == '.vector_table')
    words = struct.unpack(f'<{table.size // 4}I', graph.elf.contents(index, table.vma, table.size))
    roots = set()
    for word in words[2:]:
        node = graph.find(index, word & ~1) if word & 1 else None
        if node is not None:
            roots.add(id(node))
    return roots


def check(graph, planned):
    """Refuses the final link unless the rules in the module docstring hold;
    returns overlay name -> its size in bytes."""
    overlays = {out[len(TABLE_PREFIX):]: nodes for out, nodes in graph.sections.items()
                if out.startswith(TABLE_PREFIX)}
    if set(overlays) != set(planned):
        raise Refused(f'overlays {sorted(overlays)} differ from the plan {sorted(planned)}')
    owner = {}
    for name, nodes in overlays.items():
        got = [n.name for n in nodes if n.size or n.name.startswith(TABLE_PREFIX)]
        if not nodes or nodes[0].name != TABLE_PREFIX + name or nodes[0].vma != WINDOW:
            raise Refused(f'overlay {name} does not start with its table at {WINDOW:#x}')
        if sorted(got) != sorted(planned[name]):
            missing = sorted(set(planned[name]) - set(got))[:3]
            raise Refused(f'overlay {name} holds {len(got)} sections where the plan gave it '
                          f'{len(planned[name])} (missing {missing}): the two links differ')
        for n in nodes:
            owner[id(n)] = name
    tables = {id(nodes[0]) for nodes in overlays.values()}
    for source in graph.nodes:
        mine = owner.get(id(source))
        for target in graph.edges[id(source)]:
            theirs = owner.get(target)
            if theirs is None or theirs == mine:
                continue
            what = graph.node_of[target]
            if mine is None and target in tables:
                continue
            side = 'module 0' if mine is None else f'overlay {mine}'
            raise Refused(f'{side} refers to {what} in overlay {theirs} other than through its '
                          f'table: from {source.name}')
    loader = [id(n) for n in graph.sections.get('.code', []) if n.name == LOADER]
    if overlays and not loader:
        raise Refused(f'the loader section {LOADER} is not in .code')
    in_overlay = set(owner)
    stop = lambda i: i in in_overlay  # noqa: E731
    # An overlay's own code may refer to its table; any module 0 code it
    # reaches may not load another overlay. A handler may do neither.
    starts = {f'overlay {name}': ([i for i in owner if owner[i] == name], set(loader))
              for name in overlays}
    starts['an interrupt handler'] = (handler_roots(graph), set(loader) | tables)
    for who, (ids, goals) in starts.items():
        reached = graph.reach(ids, stop)
        hit = {g for r in reached for g in graph.edges[r] if g in goals and g not in ids}
        if hit:
            goal = next(iter(hit))
            raise Refused(f'{who} can reach {graph.node_of[goal].name}: '
                          f'{graph.path(ids, goal, lambda i: stop(i) and i != goal)}')
    sizes = {}
    for name, nodes in overlays.items():
        end = max(n.vma + n.size for n in nodes)
        sizes[name] = end - WINDOW
    return sizes


def read_plan(path):
    """Overlay name -> section names, from an overlays.ld this tool wrote."""
    result, current = {}, None
    for line in Path(path).read_text().splitlines():
        line = line.strip()
        if line.startswith(TABLE_PREFIX) and '(' not in line:
            current = line[len(TABLE_PREFIX):]
            result[current] = []
        elif current and (line.startswith('KEEP(*(') or line.startswith('*(')):
            result[current].append(line.split('(')[-1].rstrip(')').split()[-1])
        elif line.startswith('}') and current and line == '}':
            current = None
    return result


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest='cmd', required=True)
    p = sub.add_parser('plan', help='write overlays.ld from the graph link')
    p.add_argument('--elf', type=Path, required=True)
    p.add_argument('--map', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    c = sub.add_parser('check', help='check the final link against the plan')
    c.add_argument('--elf', type=Path, required=True)
    c.add_argument('--map', type=Path, required=True)
    c.add_argument('--plan', type=Path, required=True)
    a = ap.parse_args()
    try:
        graph = Graph(a.elf.read_bytes(), a.map.read_text())
        if a.cmd == 'plan':
            overlays = plan(graph)
            text = linker_script(overlays, twice(graph))
            if not a.out.exists() or a.out.read_text() != text:
                a.out.write_text(text)
            for name, sections in sorted(overlays.items()):
                size = sum(n.size for n in graph.nodes if n.name in set(sections))
                print(f'overlay {name}: {len(sections)} sections, about {size} bytes')
        else:
            sizes = check(graph, read_plan(a.plan))
            for name, size in sorted(sizes.items()):
                print(f'overlay {name}: {size} bytes at {WINDOW:#x}, checked')
    except Refused as err:
        sys.exit(f'overlay_link.py: refused: {err}')


if __name__ == '__main__':
    main()
