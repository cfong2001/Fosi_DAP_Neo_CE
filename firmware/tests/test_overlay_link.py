"""tools/overlay_link.py plans overlays from a link's call graph and
refuses a final link in which module 0 and an overlay could disagree.

Each case assembles a few Thumb functions and links them twice with the
linker module 0 uses (the pinned nightly's rust-lld) and a cut-down neo.ld,
as tools/build-device.sh does, then plans and checks.
"""
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
FIRMWARE = HERE.parent
sys.path.insert(0, str(FIRMWARE / 'tools'))
import overlay_link as ol  # noqa: E402

LINKER_SCRIPT = """
INCLUDE overlays.ld
MEMORY
{
    CODE (rx) : ORIGIN = 0x03050000, LENGTH = __code_room
    OVERLAY_WINDOW (rwx) : ORIGIN = 0x0307A000, LENGTH = 0x453C
}
__overlay_window = ORIGIN(OVERLAY_WINDOW);
SECTIONS
{
    .code ORIGIN(CODE) : { KEEP(*(.vector_table)) *(.text .text.*) *(.rodata .rodata.*) } > CODE
}
"""
GRAPH = """
__code_room = 0x100000;
SECTIONS { .overlay_tables : { KEEP(*(.overlay.*)) } > OVERLAY_WINDOW }
"""

# The vector table: SP, reset, then one handler. Reset calls the loader and
# each overlay through its table; `helper` is module 0 code both sides use.
COMMON = """
.syntax unified
.thumb
.section .vector_table,"a"
.word 0x03004000
.word reset
.word handler
.macro func name
.section .text.\\name,"ax"
.thumb_func
.global \\name
\\name:
.endm
func reset
    bl neo_overlay_load
    ldr r0, =table_a
    ldr r0, [r0]
    blx r0
    b reset
func handler
    bl helper
    bx lr
func helper
    bx lr
.section .text.neo_overlay_load,"ax"
.thumb_func
.global neo_overlay_load
neo_overlay_load:
    bx lr
.section .overlay.a,"a"
table_a: .word a_entry
func a_entry
    bl a_inner
    bl helper
    bx lr
func a_inner
    ldr r0, =a_data
    bx lr
.section .rodata.a_data,"a"
a_data: .word 7
"""


def tool(name):
    sysroot = subprocess.run(['rustc', f'+{(FIRMWARE / "device-toolchain.txt").read_text().strip()}',
                              '--print', 'sysroot'], capture_output=True, text=True)
    lld = Path(sysroot.stdout.strip()) / 'lib' / 'rustlib' / 'x86_64-unknown-linux-gnu' / 'bin' / 'rust-lld'
    found = {'as': shutil.which('arm-none-eabi-as'), 'lld': str(lld) if lld.exists() else None}[name]
    if not found:
        pytest.skip(f'needs {name}')
    return found


def link(work, source, overlays_ld, name, library=''):
    objects = []
    for file, text in (('a', source), ('compiler_builtins', '.syntax unified\n.thumb\n' + library)):
        (work / f'{file}.s').write_text(text)
        objects.append(str(work / f'{file}.o'))
        subprocess.run([tool('as'), '-mcpu=cortex-m3', str(work / f'{file}.s'), '-o', objects[-1]], check=True)
    ldir = work / name
    ldir.mkdir(exist_ok=True)
    (ldir / 'overlays.ld').write_text(overlays_ld)
    (work / 'mini.ld').write_text(LINKER_SCRIPT)
    elf, mapfile = ldir / 'a.elf', ldir / 'a.map'
    subprocess.run([tool('lld'), '-flavor', 'gnu', '-L', str(ldir), '-L', str(work), '-T', 'mini.ld',
                    '--emit-relocs', f'-Map={mapfile}', '--gc-sections', '--no-check-sections',
                    '-e', 'reset', *objects, '-o', str(elf)], check=True)
    return ol.Graph(elf.read_bytes(), mapfile.read_text())


def plan_and_link(work, source):
    planned = ol.plan(link(work, source, GRAPH, 'graph'))
    final = link(work, source, ol.linker_script(planned), 'final')
    return planned, final


def test_overlay_takes_what_only_its_table_reaches(tmp_path):
    planned, final = plan_and_link(tmp_path, COMMON)
    assert planned == {'a': ['.overlay.a', '.text.a_entry', '.text.a_inner', '.rodata.a_data']}
    sizes = ol.check(final, planned)
    assert 0 < sizes['a'] < 64
    names = [n.name for n in final.sections['.code']]
    assert '.text.helper' in names and '.text.a_inner' not in names


def test_a_name_the_compilers_library_has_too_still_moves(tmp_path):
    # Both number their outlined functions from 0. The overlay's goes with
    # its table and its constant; the library's, which module 0 runs, stays.
    source = COMMON.replace('a_inner', 'OUTLINED_FUNCTION_0').replace('    b reset\n', '    bl divide\n    b reset\n', 1)
    library = '''
.section .text.divide,"ax"
.global divide
.thumb_func
divide:
    bl outlined
    bx lr
.section .text.OUTLINED_FUNCTION_0,"ax"
.thumb_func
outlined:
    bx lr
'''
    graph = link(tmp_path, source, GRAPH, 'graph', library)
    planned = ol.plan(graph)
    assert planned == {'a': ['.overlay.a', '.text.a_entry', '.text.OUTLINED_FUNCTION_0', '.rodata.a_data']}
    script = ol.linker_script(planned, ol.twice(graph))
    final = link(tmp_path, source, script, 'final', library)
    (tmp_path / 'plan.ld').write_text(script)
    assert ol.read_plan(tmp_path / 'plan.ld') == planned
    ol.check(final, planned)
    [stays] = [n for n in final.sections['.code'] if n.name == '.text.OUTLINED_FUNCTION_0']
    assert ol.built_in(stays)


def test_code_two_overlays_share_stays_in_module_0(tmp_path):
    source = COMMON + """
.section .overlay.b,"a"
table_b: .word b_entry
func b_entry
    bl a_inner
    bx lr
func use_b
    ldr r0, =table_b
    bx lr
"""
    source = source.replace('    b reset\n', '    bl use_b\n    b reset\n', 1)
    planned, final = plan_and_link(tmp_path, source)
    assert '.text.a_inner' not in planned['a'] + planned['b']
    assert '.rodata.a_data' not in planned['a']
    ol.check(final, planned)


def test_an_overlay_too_large_leaves_a_function_in_module_0(tmp_path, monkeypatch):
    whole, _ = plan_and_link(tmp_path, COMMON)
    graph = link(tmp_path, COMMON, GRAPH, 'graph')
    size = sum(n.size for n in graph.nodes if n.name in whole['a'])
    monkeypatch.setattr(ol, 'SPARE', 0)
    monkeypatch.setattr(ol, 'WINDOW_BYTES', size)
    assert ol.plan(graph) == whole, 'an overlay that just fits stays whole'
    monkeypatch.setattr(ol, 'WINDOW_BYTES', size - 1)
    planned, final = plan_and_link(tmp_path, COMMON)
    assert len(planned['a']) < len(whole['a']) and planned['a'][0] == '.overlay.a'
    ol.check(final, planned)
    # Its table alone is over: nothing to leave out helps.
    monkeypatch.setattr(ol, 'WINDOW_BYTES', 0)
    with pytest.raises(ol.Refused, match='overlay.a takes'):
        ol.plan(graph)


def test_overlay_referring_to_another_is_refused(tmp_path):
    source = COMMON + """
.section .overlay.b,"a"
table_b: .word b_entry
func b_entry
    bl a_entry
    bx lr
func use_b
    ldr r0, =table_b
    bx lr
"""
    source = source.replace('    b reset\n', '    bl use_b\n    b reset\n', 1)
    # a_entry is reached from both tables: the plan keeps it in module 0,
    # so the overlays never meet.
    planned, final = plan_and_link(tmp_path, source)
    assert '.text.a_entry' not in planned['b']
    ol.check(final, planned)
    # A final link that does not follow the plan: the linker refuses it
    # (NOCROSSREFS), and so does the check without that keyword.
    forced = dict(planned, a=planned['a'] + ['.text.a_entry'])
    with pytest.raises(subprocess.CalledProcessError):
        link(tmp_path, source, ol.linker_script(forced), 'forced')
    script = ol.linker_script(forced).replace('NOCROSSREFS ', '')
    final = link(tmp_path, source, script, 'forced')
    with pytest.raises(ol.Refused, match='overlay b refers to .text.a_entry'):
        ol.check(final, forced)


def test_module_0_calling_into_an_overlay_is_refused(tmp_path):
    planned, _ = plan_and_link(tmp_path, COMMON)
    # A function module 0 calls, put in the overlay by a stale plan.
    stale = dict(planned, a=planned['a'] + ['.text.helper'])
    final = link(tmp_path, COMMON, ol.linker_script(stale), 'stale')
    with pytest.raises(ol.Refused, match='module 0 refers to .text.helper'):
        ol.check(final, stale)


def test_plan_the_final_link_did_not_follow_is_refused(tmp_path):
    planned, final = plan_and_link(tmp_path, COMMON)
    with pytest.raises(ol.Refused, match='the two links differ'):
        ol.check(final, dict(planned, a=planned['a'] + ['.text.gone']))


def test_overlay_reaching_the_loader_is_refused(tmp_path):
    source = COMMON.replace('func a_inner\n', 'func a_inner\n    bl reload\n') + """
func reload
    bl neo_overlay_load
    bx lr
"""
    planned, final = plan_and_link(tmp_path, source)
    with pytest.raises(ol.Refused, match='overlay a can reach .text.neo_overlay_load'):
        ol.check(final, planned)


def test_handler_reaching_an_overlay_table_is_refused(tmp_path):
    source = COMMON.replace('func handler\n', 'func handler\n    ldr r1, =table_a\n')
    planned, final = plan_and_link(tmp_path, source)
    with pytest.raises(ol.Refused, match='an interrupt handler can reach .overlay.a'):
        ol.check(final, planned)


def test_unknown_relocation_is_refused(tmp_path):
    source = COMMON + """
func far
    ldr r0, =offset
    bx lr
.section .rodata.offset,"a"
offset: .word a_data - .
"""
    source = source.replace('    b reset\n', '    bl far\n    b reset\n', 1)
    with pytest.raises(ol.Refused, match='relocation type'):
        link(tmp_path, source, GRAPH, 'graph')
