# The display path: stock's VOP, and the firmware's DMA flush

Unit 3e of `firmware/PLAN.md at a790264`. Stock DP3_V137 drives the Neo's 240 x 320
panel through the RKNanoD's VOP, the MCU-interface display controller (TRM
rev 1.0, chapter 15). This note traces stock's path, records what the
rebuilt firmware does instead and gives the measured frame times. The
recordings are fixtures in `firmware/crates/hal/tests/stock/`, made by
`firmware/tests/stock_display.py` (run by `tests/stock_oracle.py`) from
stock code under Unicorn; `firmware/crates/hal/src/panel.rs` is checked
against them by `crates/hal/tests/stock_oracle.rs`.

Evidence grades: **proven** means stock code was executed or its bytes
cited; **TRM** or **datasheet** means the vendor document says so;
**inferred** means it follows from those but nothing has run on hardware.

## 1. Where stock's display code lives (proven)

- **The LCD driver table** sits in the firmware header at file offset
  `0xdf4` (a second copy at `0xe30`): driver count 2, then 15 function
  pointers per driver in the SDK's order (WriteRAM_Prepare, Init,
  SendData, SetWindow, Clear, DMATranfer, Standby, WakeUp, two MP4 hooks,
  two unused, ClrSrc, ClrRect, unused). Both entries point into module 4,
  so the Neo has one panel driver. No code calls module 4 directly; module
  0 calls through this table, which is why a BL scan finds no callers.
- **Module 4** (loads at `0x0307c7b0`, 2,484 bytes) is the Neo driver:
  Init `0x0307cd22`, SetWindow `0x0307c832`, DMATranfer `0x0307c8e8`,
  Clear `0x0307c8b6`, Standby `0x0307c7b8`, WakeUp `0x0307c7e0`, the panel
  ID probe `0x0307c98a` (bit-banged on GPIO; it only stores the ID).
- **Module 0's VOP helpers**, one register each (`0x0306d108..0x0306d2fc`):
  SetTiming `0x0306d108` (`TIMING = csrw << 12 | rwpw << 5 | rwcs`),
  SetMode `0x0306d124` (`CON = mode`), SetSplit `0x0306d2a0`
  (`CON = CON & ~6 | split`), SendData `0x0306d2da`, SendCmd `0x0306d2ec`,
  plus watermark, start, soft reset, interrupt and size setters that
  nothing on the Neo calls.
- **The bus timing** is set by `0x03053e50(core Hz)`, which stock's clock
  switch (`0x03051c4c`) calls after every frequency change. With
  q = Hz / 8 MHz: csrw = q / 8, rwpw = max(1, q / 6), rwcs = max(1, q / 8)
  (fixture `vop_timing`):

  | core clock | TIMING | csrw, rwpw, rwcs | write cycle |
  |---|---|---|---|
  | 24 MHz | `0x0021` | 0 (counts as 1), 1, 1 | 3 clocks, 125 ns |
  | 48 MHz | `0x0021` | 1, 1, 1 | 3 clocks, 63 ns |
  | 96 MHz | `0x1041` | 1, 2, 1 | 4 clocks, 42 ns |
  | 150 MHz | `0x2062` | 2, 3, 2 | 7 clocks, 47 ns |
  | 200 MHz | `0x3083` | 3, 4, 3 | 10 clocks, 50 ns |

- **Module 3**, which loads at the same address and which the Neo's table
  never points at, is stock's only VOP DMA path (fixture
  `lcd_dma_module3`): module 0's resident ST7735 SetWindow (`0x0306d77e`,
  with that panel's +2/+1 offsets), SetSplit 6 (four bus bytes a word),
  DmaGetChannel `0x0305ff48` (the first idle channel of 0 to 4, so
  channel 0) and DmaStart `0x0305ff74` with module 0's VOP config at
  `0x0306e1a4`: control `0x0210d924` (32-bit transfers, bursts of 16,
  source incrementing, destination fixed, memory to peripheral, source on
  AHB master 2), configuration `0x800` / `0x7007` (priority 0, request line
  14), `size / 2` words to `VOP.DATA`, then a wait for the completion
  callback. TRM Table 2-2 lists DMAC1 request 14 as the VOP.

## 2. The VOP (TRM chapter 15)

| Offset | Register | Used here |
|---|---|---|
| `0x00` | CON | bit 11 bypass (CMD and DATA straight to the bus), bits 2:1 split (0 one byte, 1 two, 3 four per DATA word), bit 4 halfword swap, bit 5 byte swap |
| `0x08` | TIMING | csrw 15:12 (CS falling to WR falling), rwpw 10:5 (WR low), rwcs 4:0 (WR rising to CS rising), in VOP clocks; 0 counts as 1 |
| `0x24` | STATUS | bit 0 working |
| `0x28` | CMD | a command byte (DC low) |
| `0x2c` | DATA | data; with bypass off it goes through the FIFO |

The TRM notes that registers may be configured, and commands written, only
while STATUS bit 0 is clear. Stock never polls it.

## 3. Stock's sequences (proven, executed)

- **Init** (fixture `lcd_init`): reset on GPIO2.15 (50, 150, 30 ms), RD
  (GPIO0.12) high, GPIO0.16-25 and GPIO0.15 to function 1, a second reset
  (10, 50, 150, 120 ms), `CON = 0x800`, 200 ms, then 63 bytes: sleep out
  and 120 ms, 36 00, 3A 05, 21, B2 05 05 00 33 33, B7 64, BB 2A, C0 2C,
  C2 01, C3 13, C4 20, C6 11, D0 A4 A1, D6 A1, E0 and E1 (14 gamma bytes
  each), 29, 2C and 10 ms, then `CON |= 2`. No 35 (tearing effect on).
- **SetWindow** (fixture `lcd_window`): `CON = 0x800`, 2A x0 x1, 2B y0 y1
  (big-endian 16-bit), 2C, `CON = 2` (FIFO, two bytes a word).
- **DMATranfer**, stock's partial-rectangle flush (fixture `lcd_draw`, a
  4 x 3 rectangle): for every row, SetWindow from that row to the bottom,
  SetSplit 2, then one `VOP.DATA` word per pixel from the CPU. A
  full-frame flush is therefore 320 windows (11 bytes each) and 76,800
  CPU writes: 157,120 bus bytes and no DMA.
- **Clear** (`0x0307c8b6`): one full-screen window, then 76,800 writes of
  one colour.
- **Standby** (fixture `lcd_standby`): `CON = 0x800`, 28, 10, SetSplit 2.

## 4. The panel controller

The init bytes are a Sitronix ST7789V's (B2 porch, B7 gate, BB VCOM, C0
LCM, C2 to C4 VDV and VRH, C6 frame rate, D0 power, E0 and E1 positive and
negative gamma), on a 240 x 320 panel in 16-bit RGB565 (3A 05). Its 8080
write limits (datasheet v1.6, table 4): CS setup 15 ns, WR low 15 ns, WR
high 15 ns, CS and data hold 10 ns, write cycle 66 ns. C6 11 with B2's
5-line porches gives 10 MHz / ((320 + 10) x (250 + 17 x 16)) = **58 Hz**:
the panel never shows more than 58 distinct frames a second.

**Tearing signal: not wired, as far as stock shows.** Stock never sends 35
(tearing effect line on), configures no GPIO input among the panel's pins,
and drives GPIO0.14, the only spare pin beside the bus, as an output
(`neopod_xref.md` A1). The firmware paces frames on its 1 ms tick.

## 5. Bus timing chosen (datasheet, inferred)

Under the TRM's definition a write lasts csrw + rwpw + rwcs VOP clocks.
Taking the VOP clock as the core clock (stock's own assumption in
`0x03053e50`; the clock table's A core and A hclk columns are equal),
stock's cycle is under the datasheet's 66 ns at every clock from 48 MHz up
(table above). Either the VOP adds clocks the TRM does not mention or
stock runs the panel out of specification. `panel::Timing` therefore has:

- `safe(hz)`, the default: stock's value where it meets the datasheet,
  otherwise each phase the longer of stock's and the datasheet's. Never
  faster than stock, never under the datasheet. At 24 MHz it is stock's
  `0x21`; at 200 MHz `0x3123`, 15 clocks, 75 ns.
- `datasheet(hz)`, with the `fast-panel` build feature: the shortest
  strobe the datasheet allows. At 200 MHz 14 clocks, 70 ns.

At 200 MHz the datasheet, not stock, is the binding limit, so the fast
build gains 7 %. A scope on WR is the hardware check that settles whether
the VOP adds idle clocks.

## 6. The firmware's flush

- `Panel::start` is stock's init access for access, after one `TIMING`
  write (`panel_init_is_stocks_after_the_bus_timing`). `window`, `sleep`
  and the DMA start match stock's SetWindow, Standby and DmaStart.
- `Panel::send` waits for the channel and the VOP to be idle, sets the
  window once for the whole strip, sets split four and starts channel 0
  with stock's VOP config. The device's `view::flush` renders each dirty
  rectangle a strip at a time (up to 16 full-width rows, more for narrow
  rectangles) straight into the packed form the window takes, in two
  strips of the cover decoder's scratch, so one strip renders while the
  DMA sends the other. Columns are widened to even so words hold two
  pixels.
- Audio keeps the DMAC: channel 5 runs at priority 2, the VOP's channel 0
  at 0, and the VOP's control word leaves its interrupt off, so it never
  raises the DMAC line the audio refill runs on.
- Byte order with split four (inferred): each halfword high byte first,
  the lower halfword first, which is what module 3 and the SDK's ST7735
  DMA path need from a `u16` buffer with no swap bits set. If hardware
  shows pixel pairs swapped, CON bit 4 (halfword swap) is the fix.

## 7. Measured in emulation (`firmware/tests/test_frame.py`)

Core 0 and the VOP at 200 MHz (CORE0_HZ, one instruction a cycle,
assumed). `tests/machine.py` models the VOP's bus at TIMING's cycle and
the DMA feeding its FIFO. Bus bytes include 11 window bytes per strip.

| Transfer | Bus bytes | stock (10 clocks) | default (15) | fast-panel (14) |
|---|---|---|---|---|
| full screen 240 x 320 | 153,820 | 7.69 ms | 11.54 ms | 10.77 ms |
| title strip 216 x 20 | 8,662 | 0.43 ms | 0.65 ms | 0.61 ms |
| progress bar 216 x 18 | 7,787 | 0.39 ms | 0.58 ms | 0.55 ms |
| list row 232 x 34 | 15,798 | 0.79 ms | 1.18 ms | 1.11 ms |

The title strip measured exactly its bus time (bus-bound); the list row
1.6 times and the full screen 3 times it: those wait on rendering, not on
the bus. Whole frames, from `View::frame` to the last byte on the panel,
with the engine and SysTick handlers running inside them:

| Frame | Median | Longest |
|---|---|---|
| full screen (a screen change) | 23.1 ms, 43 fps | 35.7 ms, 28 fps |
| title scroll | 1.9 ms | 2.0 ms |
| list focus move (two or three rows) | 5.3 ms | 6.7 ms |
| other partial updates | 9.2 ms | 15.4 ms |

Before this unit (GPIO bit-bang, a 40 ms frame period), the same walk's
full-screen frames took 42 to 60 ms and a title-scroll frame 2.8 ms.

**60 fps is reached for partial updates only.** Scrolling and focus moves
finish in under 7 ms and the frame period is now 16 ms. A full-screen
redraw is render-bound at 23 ms: its bus time is 11.5 ms, but the cover
is resampled with a box filter (`Canvas::cover`, the hottest blocks of the
two thirds of a full frame spent in `flush`) and given CE's contrast pixel
by pixel (another third, before neo-ui moved to opt-level "s") on every
redraw. Keeping the resampled, contrasted cover from its decode is the next
lever; it is a change in `crates/ui`.

## 8. Every frame at 60 fps (unit 3g)

Profiled per frame under the same walk, the 23 ms median had two causes:

- The two frames with the cover (Now Playing and the lock screen) spent
  4.6 million of their 7.1 million instructions resampling and
  contrasting it. With focus mode off the cover only ever shows in the
  144 px box, so the device now scales and contrasts it for that box once,
  after its decode, in place in the decode buffer (`gfx::fit_cover`; each
  output pixel's footprint lies at or after its own index, so a forward
  pass in place is safe), and a frame copies it. Focus mode's 190 px box
  needs the decoded pixels, so with focus on the cover stays as decoded and
  is resampled per frame as before; turning focus on decodes it again. No
  RAM is added: a separate 144 px cache (41,472 bytes) does not fit beside
  the 190 px decode (72,200 bytes) in the 30 KB left (`.bss`, `.high_ram`
  and stock module 8's 20 KB installer window together).
- The other screen changes were "full screen" only because `Damage` kept
  overlapping rectangles: a union that grew into a neighbour stayed beside
  it, so most of the panel was rendered and sent twice (one frame: the
  whole screen and 87% of it again, 24.8 ms). A merged rectangle now
  absorbs every other it meets.

Smaller changes: glyph lookups compare codes before decoding a record,
coverage masks write straight into the row, and the device's strips fill
eight pixels a store multiple (`Strip::fill_span`).

| Frame | Median | Longest |
|---|---|---|
| full screen (3 in the walk) | 12.6 ms | 13.3 ms |
| title scroll | 1.4 ms | 1.4 ms |
| list focus move | 3.8 ms | 4.7 ms |
| other partial updates (screen changes) | 10.9 ms | 15.4 ms |

`tests/test_frame.py` now requires every frame under 16.67 ms, and the
11 screens still equal the goldens.
