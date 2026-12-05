# Bluetooth and the clock chip in stock DP3_V137

Scope: what the Bluetooth module is, how stock powers it and talks to it,
how audio reaches it, what stock does to the CS43198 while it plays, and
where the time of day comes from. Every address is a system-core (module 0
unless named) execution address in DP3_V137. Every sequence below was run
under Unicorn by `firmware/tests/stock_bt.py`, which writes the fixtures
`firmware/crates/hal/tests/stock/bt_*.txt` and `rtc.txt`; the Rust drivers
are checked against them in `firmware/crates/hal/tests/stock_bt.rs`.

NeoPod (a separate GPL firmware for the same player) drives the same module
with the same protocol and reports it working on hardware in its v1.7.0
release. It is cited only as a cross-check; no code comes from it.

## The module

A serial Bluetooth audio module behind UART1. Its part number does not
appear in the image. It announces itself after power-on with a four-byte
banner, `CV1` and a version digit (`CV15` in the recording). The radio's
codecs and its pairing store are internal to the module; the player only
sends short ASCII commands and reads short replies.

| What | Where | Evidence |
|---|---|---|
| Power | GPIO2.7, high is on | module 21 power-on `0x0307d1b6`, `bt_power.txt` |
| Transmit, receive | GPIO2.16, GPIO2.17, UART1 group A | open `0x03053242`, `bt_uart.txt` |
| UART | `0x400B0000`, 115,200 baud 8N1, divisor 13 (1,500,000 / 115,200) | configure `0x0305654e` with channel 3 |
| Receive interrupt | vector `0x29` (IRQ 25), stub `0x03051344` with r0 = 1 | FIFO drain `0x030563b0` into `0x0300642c`, then flag `0x1B2` |
| Transmit | `0x0305126c`, `0x03052fb8`, `0x03056418` | polls USR bit 1, writes THR; buffer `0x030064ac`, length `0x03004116` |

Correction to earlier notes: the receive stub is `0x03051344` on vector
`0x29`, not `0x0305133c` on `0x27`. `0x0305133c` is the stub for another
UART index, and calling it leaves the parser idle.

### Power-on and power-off

Module 21's power-on (`0x0307d1b6`) drives GPIO2.7 high and then polls the
receive buffer once a millisecond, up to 5,000 times, for the banner. When
the version digit is `5` it stores 5 in the gate byte `0x03023124`. On a
timeout it drives GPIO2.7, then GPIO2.17 and GPIO2.16, low as outputs and
clears the "Bluetooth on" byte, SAVEINFO+0x2D4 (`bt_power.txt`, cases
"banner on poll 3" and "no banner"). The same three-pin power-off runs when
the supervisor gives up on a link (see auto-off below).

### State in SAVEINFO (`0x030232A0`)

| Offset | Meaning |
|---|---|
| +0x2D4 | Bluetooth on |
| +0x2D3 | connected |
| +0x2D2 | set once a reconnect has been sent |
| +0x1C7 | last device address, 6 bytes |
| +0x2B1 | last device name |

The system tick `0x03023298` counts 10 ms units; the intervals below are in
those ticks.

## Commands

Every command is five or more bytes: `C`, a letter, two ASCII digits, then
data. The common builder `0x03065772` sends `C` + letter + `00` + a zero
byte; `0x03065756` sends `C` + letter + `0` + a digit.

| Frame | Meaning | Where stock sends it |
|---|---|---|
| `CS00\0` | start a scan | after power-on |
| `CP00\0` | stop the scan | module 81, the Bluetooth window |
| `CL06` + address | pair with or connect to a device | the poll `0x030657ac`, 300 ticks after a power cycle, to the saved address (flag `0x123`, armed byte `0x0300416c`); module 81 on a selection |
| `CH06` + address | reconnect to a known device | module 81 |
| `CT00\0` | disconnect | module 81 |
| `CQ00\0` | query the link | the poll, every 100 ticks (1 s) while unconnected and every 500 ticks (5 s) while connected (`0x030658ae`) |
| `CY0\x1e\0` | start the audio stream | supervisor `0x03065fd4` on flag `0x1C3` |
| `CY0\0\0` | stop the audio stream | supervisor on flag `0x1C2` |

The poll retries the connect: 400 ticks after a `CL` without a link it
counts down a retry byte and posts flag `0x1BD` (`0x03065860`).

## Replies

The receive parser `0x03065910` reads the buffer the interrupt filled:

| Reply | Effect |
|---|---|
| `CQO` or `CQo`, two ASCII digits L, 6-byte address, L-6 name bytes | connected: +0x2D3 = 1, address and name stored |
| `CQS`, `CQL`, `CQI`, `CT` | not connected: +0x2D3 = 0 |
| `CA` | next track (flag `0x1A3`), only while playing |
| `CB` | previous track (flag `0x1A2`), only while playing |
| `CP`, `CC` | play or pause (flag `0x1A4`) |

`bt_poll.txt` drives each reply through the real parser and records the
SAVEINFO bytes after it. NeoPod documents the scan replies, which stock's
module 81 also parses into 38-byte entries at `0x030247f0`: `CS`, two
digits, an address and a name per device, and `CSEN` when the scan ends.
It also documents `CHOK`, `CLOK`, `CHER` and `CLER` as the results of a
reconnect or a pair.

## Auto-off

The supervisor powers the module off after 30,000 ticks (5 minutes)
without a link: GPIO2.7, 2.17 and 2.16 low, +0x2D4 = 0
(`bt_supervisor.txt`, case "no link for 30,000 ticks").

## Audio path and the DAC

Module 33 (`0x0308a1ca..0x0308a25c`) drives GPIO2.1 high while Bluetooth
is on and connected, and low otherwise, through a latch at `0x0302314c`
(`bt_route.txt`). GPIO2.1 is the CS43198 reset (`board.rs` `DAC_RESET`;
high holds it in reset). So stock holds the DAC in reset while Bluetooth
plays, and the headphone output is silent.

The module takes its audio from the same I2S1 lines the DAC uses. The
route code changes only GPIO2.1: the recording shows no I2S, DMA or clock
write around it, and stock has no analog path to the module. NeoPod calls GPIO2.1 the "route"
and plays Bluetooth audio over I2S the same way. With the stream on
(`CY0\x1e`), the module plays whatever PCM the I2S output carries.

After Bluetooth the DAC needs its full power-up again, which starts with
the reset pin high and then low (`dac.rs` `POWER_UP`).

## The clock chip

A PCF8563-compatible clock at I2C address `0xA2` on I2C0, the DAC's bus.
Stock selects 200 kHz for it (the DAC runs at 400 kHz).

| Routine | Address | What it does (`rtc.txt`) |
|---|---|---|
| read | `0x0306153a` | 9 bytes from register 2; seconds & 0x7F, minutes & 0x7F, hours & 0x3F, day & 0x3F, month & 0x1F, year 2000 + BCD; the weekday is ignored |
| start | `0x030614d4` with 1 | register 0 = 0, which starts the oscillator |
| set | `0x030614d4` with 0 | 7 bytes to register 2 from the BCD record at `0x030230fc`; once more if the write fails |
| boot check | `0x03062024..0x030621e8` | month above 12, day above 31, hour above 23, minute or second above 59, or a zero month or day: write 2026-06-26 12:00:00 |

Stock writes weekday 1 with its default, although 2026-06-26 is a Friday;
nothing reads the weekday back. The time lives at `0x030230a8` (hour,
minute, second) and `0x030230ac` (year as 16 bits, month, day). After the
read, stock keeps time in software from the tick (tick / 100 seconds),
rolls minutes to years at `0x030660c0..0x0306617e` and redraws the status
bar once a minute. Stock's SDK defines an RTC enum value but has no
driver for this chip.

## What this means for a replacement

The recordings are enough to drive the module the way stock does: the
pins, the UART setup, every command frame and the reply parsing are
recorded from stock's own code, and NeoPod's hardware result confirms the
same protocol and routing on a real player. What the recordings cannot
show is the module's timing on real hardware: how long a scan takes, how
quickly `CQ` reports a link after `CL` or `CH`, and how the module answers
a pair request the headphones refuse.
