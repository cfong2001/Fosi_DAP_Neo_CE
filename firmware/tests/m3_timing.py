"""What a run of instructions costs a Cortex-M3, in cycles.

The emulator runs an instruction a cycle unless NEO_TIMING says otherwise:

- `table`: the cycles of ARM's Cortex-M3 TRM (DDI 0337H, table 3-1, and
  DDI 0337E, load-store timings), from memory that answers at once.
- `wait`: the same, and while GRF.INTER_CON0 has a core's RAM take one more
  cycle (TRM 12.3.1), as it has to at the top clocks, each word of code or
  data that is read does. Code is fetched a word ahead of what runs, so a
  block takes the longer of the two.

Both are estimates, not measurements. A division counts as 6 of its 2 to 12
cycles and a long multiply as 4 of its 3 to 5. What the two cores, the DMA
and the panel take from each other on the bus is not in it.
"""
import os

TIMING = os.environ.get('NEO_TIMING', '')
assert TIMING in ('', 'table', 'wait'), TIMING
WAIT = int(TIMING == 'wait')
# A jump fills the pipeline again: 1 to 3 cycles, and the RAM's.
JUMP = (2, 2 + WAIT) if TIMING else (0, 0)

LONG = {'mla': 2, 'mls': 2, 'umull': 4, 'smull': 4, 'umlal': 6, 'smlal': 6, 'sdiv': 6, 'udiv': 6,
        'tbb': 3, 'tbh': 3, 'isb': 3}


def _registers(ops):
    """How many registers a list such as `{r4-r7, lr}` holds."""
    n = 0
    for part in ops[ops.index('{') + 1:ops.index('}')].split(','):
        n += 1
        if '-' in part:
            names = {'sb': 9, 'sl': 10, 'fp': 11, 'ip': 12}
            a, b = (names.get(r) or int(r[1:]) for r in part.strip().split('-'))
            n += b - a
    return n


def cycles(code):
    """The cycles of a block of capstone's instructions, without what the jump
    to it costs (`JUMP`): from RAM that answers at once, and from RAM with
    one more cycle."""
    if not TIMING:
        return len(code), len(code)
    return _cycles(code, 0), _cycles(code, WAIT)


def _cycles(code, wait):
    total = size = 0
    before = ''     # what the last instruction did to memory
    for i in code:
        size += i.size
        name, now = i.mnemonic.split('.')[0], ''
        if name[:3] in ('ldm', 'stm') or name in ('push', 'pop', 'vpush', 'vpop'):
            n = _registers(i.op_str)
            total += 1 + n + wait * n * (name[:3] == 'ldm' or name == 'pop')
        elif name.startswith('ldr'):
            now = 'load'
            two = 'd' in name[3:5] and 'sb' not in name and 'sh' not in name
            # Loads in a row overlap; each still waits for its own word.
            total += (1 if before == 'load' else 2) + two + wait * (1 + two)
        elif name.startswith('str'):
            now = 'store'
            # The store buffer has one place.
            total += 1 + ('d' in name[3:5]) + wait * (before == 'store')
        else:
            base = name if name in LONG else name[:-2]
            total += LONG.get(base, 1)
        before = now
    # Two cycles a word of code where the RAM waits.
    return max(total, -(-size // 4) * 2) if wait else total
