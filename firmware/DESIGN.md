# Neo firmware design

This firmware replaces stock module 0, the resident image of the Neo's system core, with Rust built from source.
It keeps Fosi's update container, the stock boot path and the stock contract for the decoder core.
The reverse engineering of the stock firmware supplies the hardware facts, and each one is cited below.
The notes it cites are in `ref/analysis`.
The earlier binary-patch build, which this firmware replaced, is at commit `a790264` on `dev`.

## Flash safety

An image must be one that the stock installer and boot path accept, in the same way as images already flashed on hardware.
`tools/flash_gate.py` checks this on every build, against stock `ref/DP3_V137.img`.
That is the template the image is packed from, and it has been flashed and booted on hardware.

- **Package.** The pre-flash audit (`ref/tools/prepare_flash.py`) must pass: 82 modules, an aligned and matching header mirror, the trailer CRC, the stock 13 MiB transfer and no segment outside it. `validate_grown` must also pass.
- **Everything outside module 0 is stock.** Every byte except module 0's code and data, its record, the header date, their mirror copies and the CRC equals the template. The boot validator (module 1), the installer (module 8) and every resource are therefore the code that already flashed. The decoders in modules 71 to 80, the overlays in module 39 and the asset blob in module 61 are the other exceptions the gate checks. The city's overlays also use the ends of module 61 and of the decoders, and module 33's data ("Where they are stored").
- **Boot contract.** Code at 0x03050000 within the stock length, the 8-byte entry vector at 0x03004000 with SP 0x03004000 and a reset address inside the code, and .bss inside SYSRAM0 (up to 0x03050000).

The gate does not test behaviour.
`tests/test_boot.py` checks the reset path under emulation, and the first hardware flash checks the rest.

## What runs where

The RKNanoD has two Cortex-M3 cores ([platform_architecture.md](ref/analysis/platform_architecture.md)).

- Core 0, the system core, runs this Rust firmware. It owns storage, the library, the UI, input, power and the audio output path.
- Core 1, the decoder core, runs one decoder program at a time. These programs stay in C, because the decoders worth using (libFLAC, libmad, Tremor, libopus) are C libraries. Every program also runs the EQ and the ReplayGain gain that core 0 designs, on the PCM it decodes (`core1/runtime/eq.c`, ABI.md "EQ"), so core 0 only copies PCM to the output.
- Core 0 loads a decoder program into core 1's RAM, resets core 1 and exchanges frames with it through the mailbox and shared-RAM contract in [core1_loader_protocol.md](ref/analysis/core1_loader_protocol.md). That contract is the only boundary between the two languages.

## Crates

- `crates/core` holds logic that touches no hardware. It is `no_std`, and every module builds and tests on the host. Today it holds the natural sort and the album grid's cover format.
- `crates/fs` reads FAT12, FAT16, FAT32 and exFAT, and writes root files on FAT16 and FAT32 in the order "Card writes" gives.
- Other host-testable crates sit beside it under `crates/`, one per domain (for example the FAT reader, tags, playlists, EQ). The workspace picks up every directory in `crates/` without an edit to `Cargo.toml`.
- `crates/hal-regs` holds the register map, generated from one table (`registers.txt`), and the only `unsafe` MMIO code. It also provides a recording fake bus for host tests.
- `crates/hal` holds the drivers (GPIO, board init, clock, backlight, panel, keys and wheel, jack detect, I2C0, the CS43198 DAC, I2S1, DMA channel 5, and the DW-MMC hosts with the SD card and internal eMMC behind them). Its tests replay stock module 0's own init routines, recorded under emulation, and require the same register writes in the same order (`tests/stock_oracle.py`).
- `device` is the module 0 binary. It holds the boot contract (`neo.ld` and the reset path) and wires the drivers together.

Logic moves into `crates/core` whenever it can be separated from a register.
A board crate stays a thin layer of register reads and writes.

## Boot contract

The stock boot chain runs module 1, and module 1 loads module 0 from the module table.
NeoPod proved on hardware that a replacement module 0 boots this way.
These are the rules, with the file that enforces each one.

| Rule | Value | Enforced by |
| --- | --- | --- |
| Code address | `0x03050000`, starting with the vector table | `neo.ld`, `pack.py` |
| Code length | at most `0x29C14`, the stock module 0 code length; this firmware's room is `0x27000`, the rest is TAIL_RAM ("RAM") | `neo.ld`, `pack.py`, `overlay_link.py` |
| Data segment | exactly the 8-byte entry vector, loaded to `0x03004000` | `neo.ld`, `pack.py` |
| Entry vector | initial SP `0x03004000`, then the reset address with the Thumb bit | `pack.py`, `test_boot.py` |
| Stack | `0x03000000` to `0x03004000`, below the data segment | `neo.ld`, `test_boot.py` |
| `.bss` | inside RAM `0x03004000` to `0x03050000`, the end of SYSRAM0, zeroed by reset | `neo.ld`, `pack.py`, `flash_gate.py`, `test_boot.py` |
| TAIL_RAM | `0x03077000` to `0x0307A000`, never loaded: the top of the code length and the 1,004 bytes after it | `neo.ld`, `ram_map.py`, `machine.py` |
| HIGH_RAM | `0x0307E960` to `0x0309F4AC`, never loaded; below it stock module 8's code and context words for the update path | `neo.ld`, `ram_map.py`, `machine.py` |
| Overlay window | `0x0307A000` to `0x0307E53C`, never loaded; overlays from module 39 run here ("Overlays") | `neo.ld`, `overlay_link.py`, `pack.py`, `machine.py` |

The reset path follows stock's own entry at `0x030556b0`.
It masks interrupts and takes SP from the linker script, because nothing proves that the loader sets SP.
It zeroes `.bss` in assembly before any Rust code runs.
It then turns off SysTick, disables and clears NVIC lines 0 to 255, clears SHCSR, points VTOR at its own table and clears active exceptions.
In milestone 0 it then waits for interrupts forever.

`tools/pack.py` builds the image from stock `DP3_V137.img`.
Only module 0's code, data and module record change, and the CRC is recomputed.
The header mirror stays at `0xC94000`.
`tests/test_boot.py` loads the packed image the way module 1 does and checks every memory access the reset path makes.

## Clocks

Stock sets both cores' clocks in module 0, the module this image replaces; modules 1, 2 and 4 never touch the PLL or the core dividers.
So the cores start on the TRM's reset clocks: core 0 at 12 MHz (the crystal halved), core 1 at 24 MHz, pclk at 6 MHz.
Boot sets them first, after power hold and before the tick, the panel, storage and audio: `clock::apply(&mut bus, clock::LOSSLESS)` in `device/src/main.rs`.

`LOSSLESS` is what stock runs for every lossless file and at its cap.
Its solver (0x03066efc) asks 480 MHz of the PLL and core 1, 200 MHz of the system core and its stclk, and 80 MHz of pclk (raised to row 1's 96, then capped at row 35's 80; [clock_table.md](ref/analysis/clock_table.md) section 6).
One PLL cannot make 200 and 480 MHz together, so its apply (0x03066c36) chooses these:

| Clock | Rate | From |
| --- | --- | --- |
| PLL | 1,440 MHz | 24 MHz / 6 x 360 |
| System core, its AHB and the VOP | 205.7 MHz | PLL / 7 |
| System core's SysTick reference | 205.7 MHz | / 1 |
| pclk: I2C0, PWM0, the watchdog | 51.4 MHz | hclk / 4 |
| Core 1 | 480 MHz | PLL / 3 |
| Core 1's SysTick reference | 480 MHz | / 1 |

`crates/hal/src/clock.rs` holds the profile as data (`Pll`, `Profile`) with the clocks it gives (`Clocks`) and the CRU words it implies (`ClockWords`).
`apply` writes stock's sequence for a PLL above 24 MHz (0x03051c4c): back to the crystal if on the PLL, the PLL reset, reprogrammed in integer mode and powered up, one more SRAM response cycle for the system SRAMs from 180 MHz and for HIGHRAM from 300 MHz on core 1 (GRF.INTER_CON0, TRM 12.3.1), up to 240,000 polls of the lock bit, then the dividers and the switch to the PLL.
`tests/stock_clock.py` runs stock's solver under Unicorn from the reset clocks and records that sequence and the clock record it leaves (`tests/stock/clock_apply.txt`); `crates/hal/tests/stock_oracle.rs` replays it access for access.
Every other fixture is recorded with that clock record in place, so each driver's divider is checked against stock's at these clocks.

Each driver that times itself from a clock takes the rate from the `Clocks` that `apply` returns:

| Peripheral | Clock | This image | Stock at the same profile |
| --- | --- | --- | --- |
| SysTick | system core | 1 ms (RVR 205,713) | 10 ms (RVR 2,057,141) |
| Panel write strobe | system core | 14 clocks, 68.1 ns | 10 clocks, 48.6 ns |
| Backlight PWM | pclk | period 51,428, 1 kHz | the same |
| I2C0 to the DAC | pclk | CLKDIV 0x00080007, 378 kHz | the same |
| SD card | PLL | 394 kHz, 22.5 MHz, then 48 MHz | the same |
| eMMC | PLL | 394 kHz, 22.5 MHz, then 48 MHz | 394 kHz, then 48 MHz |
| I2S1 MCLK | ACODEC PLL (CLKSEL3 bit 15) | unchanged | the same |
| Watchdog | pclk | the guard's 2^29 cycles, 10.44 s, as stock; 2^16 cycles, 1.27 ms, for a restart | the same |
| SARADC | its converter clock, which neither image sets | unchanged | the same |

Three departures are deliberate.
The tick stays at 1 ms, which the keys and the engine are timed by.
The panel keeps its datasheet floor (`panel::Timing::safe`), as before: stock's 48.6 ns cycle is under the ST7789V's 66 ns.
The eMMC keeps the CSD's legacy rate until high-speed timing is on, as before.
`apply` leaves out what stock's apply does around the switch, because at boot nothing runs yet: it holds core 1 and the DMA, retimes the VOP, restarts SysTick and marks the card clocks for setting again (0x03067ba4).
There is no voltage scaling, as stock has none, and the SDK's core voltage switch on GPIO2A3 must never be added: on the Neo that pin is the charge input.

### Clocks that stay off

Before it sets the clocks, boot stops the clock of every block the player does not use (`clock::stop_unused`): SPI, the serial flash, the spare UARTs, I2C buses and timers, I2S0, the e-paper port, the MP3 blocks and the lossless accelerator.
It also stops those a driver opens when it starts: I2C0, the SARADC, the card, the eMMC, USB, I2S1 and the watchdog.
The ten words are stock's own (module 1, 0x0307d442), and 45 clocks are off once the player idles after boot.
Stock also stops core 1's memories, its bus and the mailbox there, switches their power domain off (PMU + 0x0C bit 1), and brings them back before each decoder (0x0306ccdc).
This image leaves that group on, so a decoder starts as before.
What this saves in battery life is not measured.
The emulator fails any access to a block whose clock is off, any start of core 1 or of the I2S output without its clocks, and `tests/test_boot.py` reads stock's words from `DP3_V137.img` to compare.

Boot starts at this profile; since unit 4p the thread then moves between it and stock's four lower ones ("Power").

The emulator (`tests/machine.py`) runs each core at one instruction per cycle of the clock the CRU words describe at that moment, so the timing tests measure the clocks this image sets, not an assumed 200 MHz.
One instruction per cycle is an assumption, and too kind to the player. With `NEO_TIMING=table` a run counts the cycles of ARM's Cortex-M3 manual instead, and with `NEO_TIMING=wait` the extra cycle of the RAMs at the top clocks as well (`tests/m3_timing.py`). The city's drawing then takes 1.4 and 1.8 cycles an instruction. Both are estimates, no measurement: what the cores, the DMA and the panel take from each other on the bus is not in them. The timing tests' limits hold for one instruction per cycle.

## Power

Unit 4p runs each core only as fast as the work needs (`device/src/power.rs`).
`clock::PROFILES` holds the crystal alone, then five of the profiles stock's solver gives, each of those recorded from stock's solver and replayed access for access by `stock_oracle.rs`:

| Profile | PLL | System core | pclk | Core 1 | Stock runs it for |
| --- | --- | --- | --- | --- | --- |
| `REST` | off | 24 MHz | 24 MHz | 24 MHz | nothing found; the code is at 0x03051bdc |
| `FLOOR` | 96 MHz | 96 MHz | 48 MHz | 96 MHz | nothing asked (row 1) |
| `MP3` | 200 MHz | 100 MHz | 50 MHz | 200 MHz | MP3 above 128 kbit/s |
| `AAC` | 300 MHz | 150 MHz | 75 MHz | 300 MHz | AAC and WMA |
| `OGG` | 400 MHz | 100 MHz | 50 MHz | 400 MHz | Ogg |
| `LOSSLESS` | 1,440 MHz | 205.7 MHz | 51.4 MHz | 480 MHz | lossless, and its cap |

### The choice

Each thread pass, `Power::step` takes the first profile whose core 1 runs at `clock::calc_need_hz` or more: the dearest codec the booted core-1 program carries, times the stream's rate and channels, plus 16 instructions a channel-sample for each EQ band, times 2.5.
The costs are each codec's hardest test stream in `core1/harness/emu.py`, from 8 instructions a channel-sample for WAV to 920 for AAC; APE and DSD always take the top profile, since one stream can cost ten times another.
So FLAC and MP3 at 44.1 kHz run at `FLOOR`, FLAC at 192 kHz at `MP3`, AAC at `AAC`.
Between two streams the profile does not drop, and when nothing plays core 1 needs nothing.
The thread takes `LOSSLESS` whatever the stream while the screen is in use: lit and playing, lit with input in the last 2 s, or lit with the city on it, and also while a cover decodes or the library builds, so frames, covers and builds run at the clocks the timing tests measure.
A lit screen with nothing playing and no input for 2 s drops to the floor; the next input moves back up before the frame it causes is drawn.

A player that is paused or idle rests once its screen is dark and the panel asleep, unless USB is plugged in or the paused track runs above 48 kHz: both cores, the buses and the card clocks run from the 24 MHz crystal and the PLL is off (`clock::REST`).
The card and the eMMC change to the crystal while the PLL still runs, and back only after it has locked.
The next key moves to the top profile as from any other.
A track above 48 kHz stays at `FLOOR`, because its first card reads at 24 MHz held the light for up to 89 ms after OK, against 35 ms.
The emulator fails a core or a card clocked from a PLL that is off, and `tests/test_power.py` checks the clocks while it rests and the time to the light after OK.

### The sleep timer

`view::SLEEP_AT` holds the time to switch off. The thread compares it each pass, and a doze's 16 ms passes are often enough. When it comes the player saves its place and switches off as it does after the idle time. The setting is not written to the card, so a player that starts again has no timer.

### The change

A change first holds core 1 (`Link::hold`, core1/ABI.md "Hold"): core 1 stops at its next wait and sleeps there, so it never runs while its clock moves.
Until it holds, the thread asks again each pass.
Then the `power` overlay (1,356 bytes) runs the change inside the engine lock, so no card, I2C or panel transfer is under way:

1. Every divider is set for the faster of the two profiles: the panel's write strobe from the system core, I2C0 from pclk, the card and eMMC clocks from the PLL. Each is then within its limit at both clocks.
2. It waits for the next DMAC refill (at most 4 ms) and the next tick, so the change starts with a full half of the ring ahead and SysTick loses only the change itself.
3. With interrupts masked, `clock::apply` runs stock's sequence and SysTick restarts with RVR set for 1 ms at the new system clock.
4. Every divider is set again for the new clocks, and the backlight's PWM period and duty for the new pclk.

The I2S bit clock comes from the codec PLL, which no profile touches, so the sound goes on through a change; `tests/test_power.py` counts no underrun across them.
The watchdog runs from pclk, so its 10.44 s guard lasts up to 7 % longer at 48 MHz; the guard's feeds come far more often than that.

### Doze

The tick stays at 1 ms in every state, for three reasons.
Vol+ and Vol- sit on the SARADC ladder, which has no interrupt, so the keys must be polled to wake the player.
`Bus::delay_ms` counts SysTick wraps (COUNTFLAG), so a slower tick lengthens every short wait: the 5 ms settle before a core-1 load would become 20 ms with a 4 ms tick, longer than the 9.3 ms of sound staged at 192 kHz.
And the engine tops up the staged sound from PendSV, which the tick pends.

Instead, once the light is out and the panel asleep, and while nothing is under way (no clock change pending, no cover, no library build, no card write), the thread dozes (`doze` in `device/src/main.rs`): it sleeps in `wfi` and runs a pass only every 16 ms, or sooner on a key, a notice, the jack, the power key or an empty battery.
While it dozes, SysTick pends the keys and the engine every 4 ms instead of every millisecond.
OK and the power key then count after 12 ms of steady reads, Vol+ and Vol- after 8, and the engine tops up 20 ms of staged sound every 4 ms, which keeps 192 kHz fed.
The keys, the engine and the guard run as they do awake, only less often.

### The panel and the output

When the backlight reaches dark, the thread sends the panel sleep in (`Panel::sleep_after`, at least 240 ms after its sleep out), and sleep out and display on before the next lit frame (`Panel::wake`, 10 ms).
The ST7789V keeps its frame memory through sleep, so the wake draws nothing new.
A pause holds the DMA on silence so a resume is heard within a half, which costs core 0 about 2.6 M instructions a second in refills (paused with the screen off: 2.95 M before the park, 0.39 M after).
After 2 s of pause with the screen dark the output parks (`Output::park`): the DAC muted, the bit clock and the DMA stopped, what was staged kept.
When the screen lights it starts again on silence, so the resume that follows is as quick as from a short pause.

### Bluetooth

The module needs neither a clock profile nor a stop to the doze.
UART1 takes its clock from the 24 MHz crystal (`CLKSEL9`, 0x00C00040 in stock's own open), so its divisor 13 holds at every profile; stock's solver, replayed by `clock::apply`, never writes that register, and stock keeps the same 115,200 baud across its profile changes.
A change holds the keys' handler off for the PLL's lock, a few hundred microseconds, and the module's longest reply is 40 bytes (11.5 bytes a millisecond), under the FIFO's 64.
While the thread dozes the handler runs every 4 ms and moves at most 46 bytes, so nothing is lost, and the link's timers (1 s and 5 s) and the headphone keys wait at most one 16 ms pass.
So streaming runs at the profile the stream needs (the floor for FLAC at 44.1 kHz) and the screen-off doze goes on with the link up.
`tests/test_bt.py` keeps the link up through 12 s with the screen off after the doze starts, checks that the queries are still answered and that a headphone key (`CP`) pauses within 100 ms.

The headphones have a volume of their own, `bt-volume` in `/NEOCE.CFG`, full until it is changed, and the keys and the wheel move it while Bluetooth is on.
No DAC plays then, so the DMA's refill scales the words (`neo_playback::output::Level`): half a decibel a step as at the DAC, moving to each new value over one half of the ring, which is no jump the ear can pick out. At full volume the words are copied as they are.

### Measured

`tests/test_power.py` measures each state over 3 emulated seconds once it settles, at one instruction a cycle.
Core 0's and core 1's clocks, and the instructions each runs a second; dev ran every state at 205.7 and 480 MHz, with core 1 spinning in its wait:

| State | Core 0 | Core 0 load | Core 0 in `wfi` | Core 1 | Core 1 load | Dev's loads |
| --- | --- | --- | --- | --- | --- | --- |
| FLAC 44.1 kHz, screen off | 96 MHz | 5.02 M | 94.5 % | 96 MHz | 5.89 M | 8.58 M, 5.88 M |
| Paused, screen off | 24 MHz | 0.98 M | 95.9 % | 24 MHz | 0.05 M | 5.07 M, 0.04 M |
| MP3 320 kbit/s, screen off | 96 MHz | 5.61 M | 93.6 % | 96 MHz | 27.80 M | 9.08 M, 27.81 M |
| FLAC 192 kHz, screen off | 100 MHz | 34.20 M | 57.1 % | 200 MHz | 33.01 M | 39.73 M, 33.01 M |
| AAC 44.1 kHz, screen off | 150 MHz | 6.11 M | 94.6 % | 300 MHz | 36.88 M | 9.60 M, 36.88 M |
| FLAC 96 kHz, 31 bands, screen off | 100 MHz | 14.54 M | 82.9 % | 400 MHz | 99.21 M | 18.74 M, 99.21 M |
| Paused, screen lit, no input | 96 MHz | 15.28 M | 84.1 % | 96 MHz | 0.05 M | 15.16 M, 0.04 M |
| Browsing while FLAC plays | 205.7 MHz | 23.90 M | 88.0 % | 480 MHz | 5.90 M | 24.30 M, 5.88 M |

The paused row was measured again when `REST` came in. OK lights the screen from there in 35 ms.

The doze cuts the key reads and engine runs from 1,000 to about 300 a second with the screen off.
Pulling the headphones out reaches silence in 7 to 10 ms at every profile, OK lights the screen in 22 to 25 ms (the panel's 10 ms wake, then the change to the top profile), and with the screen lit at the floor a Vol+ tap and a wheel detent reach the DAC in 1 ms and OK resumes in 7 ms.

## Boot order

Unit 4h cut the time from reset to the first frame from 1,206 ms to 255 ms, and to the first track's first sample from 1,334 ms to 384 ms (emulated, `tests/test_boot.py` and `tests/test_ui.py`).
`run` in `device/src/main.rs` now goes:

1. Power hold, the clocks, then the tick, with interrupts on from here. Until the keyboard and the player exist, SysTick's handler only counts milliseconds (`READY`), so boot can time waits on `board::now_ms` while it does other work.
2. Keys, jack and SARADC, then the DAC's power-up starts (`output::Rising`): stock's open, unchanged step for step, run a wait at a time (`dac::Sequence`).
3. The panel (`Panel::start`): one reset pulse and the ST7789V datasheet's waits, about 132 ms where stock's take 890 ms (crates/hal/src/panel.rs names each source). Boot steps the DAC's power-up through the 120 ms after the reset (`Panel::reset`, `Reset::init`). Then a black fill, and the backlight's PWM starts dark.
4. The eMMC package, the overlays and the update path (which first shows why the player last restarted, if it did), the watchdog, the view, the player. Boot steps the DAC between these stages.
5. `READY`: the engine finishes the DAC's power-up (`Output::service`) while the card mounts and the library comes up. No output starts before the DAC is up. Each start then runs muted and unmutes 4 ms after the bit clock ("Audio output").
6. The main loop draws the first frame, and the backlight fades in from dark.

The DAC's own waits stay stock's: each next step runs at least its wait plus a millisecond of tick later, never sooner, and the waits that follow each other (2, 1 and 8 ms) run as one.
Its register order is stock's (`stock_audio.rs` checks both the blocking and the stepped forms); only the panel's and the eMMC's accesses now fall inside its waits.
The engine lock delays the steps by up to about 25 ms when a mount or a track's open holds it, so the DAC ends about 50 ms after its 181 ms of waits.

Two rules keep the panel's short waits valid.
Table 9 of the datasheet allows 5 ms after reset only when the reset comes in sleep-in mode (a reset in sleep-out mode blanks for up to 120 ms, and sleep out must wait that long).
The panel powers up in sleep-in mode, every switch-off sends sleep in first, and the update path and the guard ("The guard") send sleep in before a watchdog restart.
Sleep in must also follow sleep out by 120 ms (240 with the margin): `Panel::sleep_after` holds a switch-off that early.
The update path masks interrupts itself before module 8 takes over RAM, since the tick now runs from boot.

The backlight (`crates/hal/src/backlight.rs`) runs stock's start once, dark, and from then on writes only the duty register: a fade of 150 ms along a gamma 2.2 curve for the boot, a wake, a change of level, a dim stage to 30 % of the light 5 s before the screen goes off (half the time when that is under 10 s), and the dark screen.
Stock restarts the PWM with a 1 ms reset on every change and wake.
`backlight::level` maps 0 to 100 onto 16 steps of equal perceived light, from 1 % lit to all of it, for the settings slider to take; the slider still maps to stock's five steps.
The PWM stays at 1 kHz: the LED driver behind GPIO2.4 is not identified, and 1 kHz is the only rate shown on a Neo.

## Contexts and the clock

Five contexts share core 0 (`crates/rt/src/lib.rs`). The NVIC uses PRIGROUP 5, so bits 7 and 6 of a priority choose the preemption level and the engine lock raises BASEPRI to the engine's.

| Context | Priority | Preempts | Work |
| --- | --- | --- | --- |
| DMAC block interrupt | 0x00 (`AUDIO`) | engine, keys, thread | refills the I2S ring's half that played |
| SysTick | 0x10 (`CLOCK`) | engine, keys, thread | counts the millisecond and pends PendSV |
| Engine (core 1's mailbox line) | 0x40 (`ENGINE`) | keys, thread | the player, the link and the card reads they need |
| PendSV | 0x80 (`INPUT`) | thread | the keys, the wheel and the jack, UART1's receive FIFO, then the engine |
| Thread | | | the interface, covers, the library, card writes |

The watchdog's first timeout (IRQ 24, unit 4n's guard) also runs at `AUDIO`, only on the way to a reset.

SysTick shares the DMAC's level, so neither waits for the other more than one handler, and neither the engine nor its lock holds it off.
Before unit 4l SysTick also read the keys below the engine, and a pending tick that waited past the next one was lost: `tests/test_latency.py` counted 9,645 of 10,107 ms in its worst walk, so a 720 ms hold counted as 681.
Now its longest wait is 109 us (a DMAC run) and every walk counts every millisecond.
The tick takes no lock and touches only the clock and the PendSV bit.
While the thread dozes with the screen dark ("Power"), the tick still counts every millisecond but pends PendSV only every fourth.

The keys run in PendSV, below the engine, because their audible part takes the engine lock.
A PendSV run that comes late (up to 5 ms behind a long engine run in the re-index) reads the pins once, as one sample.
Reading them again at the same instant would tell the debouncers nothing new, and counting one read as several would let a bounce pass as steady.
What counts time takes the milliseconds that passed (`Keyboard::poll`): the jack's window, the power key's hold and the gestures' long press, so a hold lasts as long as it did.
A hardware timer for the clock was not used: its registers and interrupt line are known only from the SDK, and the Cortex-M3's own SysTick, raised above the lock, needs no new driver. COUNTFLAG would recover only one lost wrap.

## Overlays

Module 1 loads at most 171,028 bytes of module 0's code, and module 0 had 5,732 of them left.
An overlay lifts that limit: code that module 0 reads from the firmware package into RAM and runs there, as it already reads the core-1 programs and the interface's assets.
A feature is written as ordinary Rust, in the device crate or any crate it uses; the build decides which of its functions leave module 0.

### Where overlays run

Unit 4c chose the window from what core 0's RAM held then (unit 4b's ELF and stock's module table): the stack and `.bss` were full, two gaps (`0x0304C000` to `0x03050000`, and `0x03079C14` to `0x0307A000`) were left untaken, and `0x0307A000` to `0x0307E53C` held nothing after reset, since stock ran module 1 and its panel overlay, module 4, there before module 0. Unit 4e took the gaps ("RAM").

The window is `0x0307A000` to `0x0307E53C`, 17,724 bytes, which no module record of this image loads and nothing else uses, so it costs no RAM that any buffer had.
Sharing a buffer was the other choice, and each one is busy when overlays are wanted: STAGED while anything plays, COVER for as long as Now Playing shows the cached cover, ARENA once the library is up.
Taking the window's size out of the arena instead would cost about 4,400 of its 36,000 tracks (4 bytes a track with its place in the play order).
The window ends where stock module 8's code starts, so the update path, itself an overlay, can copy module 8 there while it runs (`crates/update/src/stock.rs`).

### How the two sides link

Module 0 and its overlays are one program, linked by one linker run, so every call between them goes to the address that linker gave it; there is no table of module 0 entry points to keep in step.
`tools/build-device.sh` links twice:

1. The graph link (`device/graph/overlays.ld`) keeps every function in `.code`, which may be longer than module 0 here, and puts each overlay's entry table, the input section `.overlay.<name>` that `overlay!` makes (`device/src/overlay.rs`), apart.
   Its map lists every input section with its address, and `--emit-relocs` keeps every relocation.
2. `tools/overlay_link.py plan` reads the call graph between input sections from them.
   An overlay gets every function and constant its table reaches that module 0 does not reach without passing through an overlay table; what two overlays reach stays in module 0.
   It writes `overlays.ld`, one `OVERLAY` section per table at the window, its table first, listing those sections by name, with `NOCROSSREFS`.
3. The final link includes that file ahead of `.code`, so its rules take those sections; `.code` keeps the stock length limit.
4. `tools/overlay_link.py check` reads the final link the same way and fails the build unless module 0 refers into an overlay only at its table, no overlay refers into another (lld refuses that too, through `NOCROSSREFS`), each overlay holds what the plan gave it (so the two links agreed), and neither an overlay nor an interrupt handler can reach the loader (`.text.neo_overlay_load`) or a table through any chain of module 0 code.

So a mismatch between module 0 and an overlay is a build failure: the linker resolves every call, and the check covers what the linker cannot see, which is when the code is in the window.
`tests/test_overlay_link.py` links small programs with the same linker and shows each refusal.

Module 0 calls an overlay through `Overlay::call`, which loads it unless it is the one in the window and then runs a closure on its table of function pointers.
The table is read through a volatile load, so the compiler cannot turn an entry into a direct call.
An overlay calls module 0 directly.
The rules a feature follows: only the thread calls overlays, an overlay calls no other overlay, and nothing an overlay returns or stores may point into the window, since the next overlay replaces it.
The first two are checked at build time; the third is the caller's to keep (a `Design` returned by value, for example).

### Where they are stored

`tools/pack.py` takes the final ELF's `.overlay.<name>` sections and writes them into stock module 39's code bytes (`tools/overlays.py`): a header with the window address and the CRC-32 of the module 0 code they were linked with, a directory of name, offset, length and CRC-32, then the code.
An overlay that does not fit goes after the interface's assets in module 61, which has 41 KB free, then after the decoders, which leave 63 KB, then into stock module 33's data, 74,912 bytes. Its offset still counts from module 39's first code byte.
Module 33 holds the tables of stock module 0's decoders. This firmware replaces module 0, and neither boot nor the update loads module 33. Its bytes that no overlay covers stay stock.
The directory is format version 2, which lists up to 24 overlays (version 1 listed 8). The city has all 24.
The loader refuses any other version, so an older blob does not load; the flash gate refuses it too.
Module 39 holds stock's ASCII case-folding helpers for stock module 0, which this firmware replaces, so nothing calls it; module 1 loads only modules 2 and 4 and module 8 loads none, and its 138,928 bytes are the largest such region.
The flash gate's rule 6 accepts module 39 stock, or that blob from its first byte and zeros after it, each overlay in the blob or in one of the other three places, inside the window and matching its CRC-32, and the blob's module 0 CRC equal to the image's module 0; its record and data stay stock.
At boot `overlay::open` reads the directory from the package the image booted from, the one whose module 0 is the running code (`package::find_booted`); `load` reads an overlay into the window, checks its CRC-32 and runs it after a barrier.

### What runs as an overlay

Fifteen overlays carry the code that runs rarely, or on screens where a load of 0.1 to 2 ms goes unseen.
The directory is format version 2 and lists up to 24; the first format listed 8, which two features outgrew.
Sizes are bytes in the pinned image, from the build's check.

- `update`, 15,897: the whole update path (`device/src/update.rs` and `neo_update`, the DAP Sys walk, the checks, module 8's linking and its imports). It runs once at each boot.
- `boot`, 3,100: what boot builds once after the overlays open, the interface and the player in their statics (`make_view`, the asset load, `make_player`, `Library::start`). The empty scene is made in place a node at a time (`Scene::make`), with no copy of it on the stack or in the image.
- `eq`, 15,568: the EQ design (`neo_playback::dsp::Design::update` and the band design under it), the graph, matching what plays to a preset, a preset's gains, an edit (`device/src/eq.rs`) and the scene code of the EQ screens and of the lists Settings opens, DAC filter, Power Profile and Balance (`neo_ui::screens::eq_screens`). The thread runs it when the EQ or the stream's rate changes, and on every frame of those screens. neo-playback's `deferred-designs` feature, on for the device, takes the player's own call to it out, so the engine never reaches it; a flat EQ needs no design. An EQ whose overlay does not load plays flat, and its screens show only their header.
- `browse`, 14,848: the library's lists, Settings, the queue and Playlists (`neo_ui::screens::browse_screens`: the rows, the cover tiles of Home, the initials, the Settings rows) and the inputs of those lists, Find, Add and the clock being set (`Ui::lists_input`, through a hook the interface keeps, `Ui::set_lists`), and the way through the artists, albums and genres (`Browser::follow`). The thread runs it on every frame of those screens and on each wheel step or key they take. The lock screen, the volume and the toasts stay in module 0, since they draw over every screen.
- `player`, 5,163: Now playing (`neo_ui::screens::player_screen`: the cover, the lyrics, the times and the bars). The thread runs it on every frame of that screen. While a cover decodes, a pass that draws loads it and then the decoder again.
- `setup`, 9,661: the Bluetooth link (`neo_bt::Bt`'s step and commands, through `device/src/bt.rs`), the clock chip's read and write (`neo_hal::rtc`) and the Bluetooth, device scan, Clock, Self-check and About screens (`neo_ui::screens::setup_screens`). The thread runs it about once a second while Bluetooth is on, at once when the module sent bytes or playback started or stopped, on a Bluetooth or clock command, on each frame of those screens (About is there because `browse` is full), and once at boot to read the clock. Nothing of it runs while Bluetooth is off.
- `library`, 11,644: what a card's coming up runs (`device/src/library.rs`): opening and listing the card (`mount`, `follow_card`), the settings parser (`Settings::read`), the resumed track (`resume`), the census and the index's build a slice at a time (`step`, with `neo_playback::library::Builder::step` and the folder walk, entry writing and sorting under it) and the hand-over to a rebuild (`give_way`). A build's last part, taking the index file's room and swapping it in, is `order`'s. The thread runs it at boot, when a card goes in and for each build slice. A build whose overlay does not load fails, and the library comes up empty. A track start or a frame that loads another overlay meanwhile displaces it, and the next slice loads it again (about 2 ms).
- `order`, 14,787: what makes the play order (`Library::arrange`, `play_folder`, `play_playlist`, `reorder`, `playlist_stats`, `Index::find`, `set_scope`, the shuffle and the playlists' import, `Index::import` with the M3U reading under it). It also holds the lists that fill themselves (`open_list`, `play_list`, `change_mark`, `count_favourites`) and the lists made on the player (`made_list`). The thread runs it once when a library is up, when the listener chooses a folder, a playlist, a list or the shuffle, when a mark changes and when a track counts as played. An import whose overlay does not load fails as a missing playlist does.
- `finish`, 7,328: the end of an index's build (`Library::save_index`): the regions' clusters, the marks and the grid's covers of the index it replaces, the catalog, and the file's commit. It runs once after a card's files changed.
- `save`, 3,176: the settings' writer (`Settings::write`), which runs once a save.
- `lyrics`, 5,599: finding a track's lyrics and parsing them (`device/src/lyrics.rs` `load`, the sidecar search, `neo_lyrics::Parser`). The thread runs it once per track whose words `Ui::wants_words` asks for, beside the cover decode. The binary search and the decoding of the lines on screen stay in module 0, since every frame uses them.
- `power`, 1,412: a change of clock profile (`device/src/power.rs` `change`, `clock::apply` and the retiming under it). The thread runs it only when the profile changes, inside the engine lock.
- `cover`, 15,936: the JPEG decoder (`neo_cover::Decoder::step` and all under it: the Huffman and marker reading, the 8, 4, 2 and 1-point IDCTs, the progressive scans, the box filter), the reading of the picture through `neo_tags::Stream`, the cover cache's lookup, its reads back from the card and its writes (`neo_cover::cache`, `View::load_cached`, `View::store_step`), and the making of the album grid's covers (`neo_core::tile::encode`). The thread runs it a slice a pass while a cover decodes; its state lives in module 0 (`DECODER`, 1,932 bytes of `.bss`), so the window can hold another overlay between slices and the next slice loads it again.
- `usb`, 16,956: the USB controller's power-up and power-down, a mass storage session and a DAC session (`device/src/usb.rs`, `neo_usb`). Module 0 keeps `Watch`, which follows VBUS each pass, and the setup of a session, which calls the EQ's overlay and so cannot be inside one. The isochronous data path of the DAC session runs inside the overlay for the whole session, so nothing replaces it while it runs.
- `usbchoice`, 1,412: the question that asks whether the player is a USB disk or a USB DAC, which runs before the session's overlay loads.

The screens' scene holds strings from the window, so `View::frame` builds the scene, paints it and clears it inside one `Overlay::call` for every screen but the closed player's: no node outlives the call.
Nothing else of the frame needs another overlay meanwhile.
A screen whose overlay does not load shows its header.

A feature picks its overlay by what it calls.
Two overlays that both reach a function leave it in module 0, and so does everything that function reaches, so a function that more than one path needs stays in module 0 with its callees.
Three rules came out of that: an entry point is a function nothing else calls (`Library::step`, not a wrapper around the build's own `step`); the code a driver calls goes into the driver's overlay (so `Library::step` and the builder share one); and a view or a library function that calls an overlay cannot itself be inside one (`Watch::session` calls the EQ's overlay, so it stays).
`tools/overlay_link.py check` refuses any build that breaks them.

An overlay larger than the window leaves one function, with all that function reaches, in module 0: the one that frees enough with the fewest bytes.
Only the `read-only` test build needs it. Without the code that writes, no second overlay reaches some of what the library's overlay calls, so that overlay grows past the window.

Module 0's used CODE is 153,912 bytes, and 5,832 bytes of the room are free.
The directory takes 1,184 bytes of `.bss`, 768 more than the 8-entry directory did; HIGH_RAM is unchanged.
Loading costs about 22.7 core-0 instructions a byte from the eMMC, CRC included (emulation, core 0 at an assumed 200 MHz, the card model never busy): an overlay of 16 KB loads in about 2 ms and the boot overlay in 0.3 ms.

What stays in module 0, and why it cannot go.
The audio engine, the output and the DMA handlers (about 12 KB), the display path that paints a frame (`flush`, the scene's retained diff, the glyph and shape drawing, about 15 KB) and Now playing (about 6 KB) run on every frame or in an interrupt.
The tags reader (`neo_playback::library::read_tags` and the ID3, FLAC, Ogg and MP4 parsers and the genre names, 18 KB) is called by the library build for every file, and at each track start for the cover and the lyrics.
The build runs inside the library overlay, which cannot call another overlay, and the reader alone is about as large as the window, so it cannot join the build.
Splitting the build to call the reader for each file from the thread would load two overlays a file, more than 3 ms a file on each of up to 36,000 files.
The FAT code that both the settings writer, the index file's commit and the library overlay use (about 10 KB) stays for the same reason: two overlays reach it.
The loader, the directory and the eMMC and card drivers must be there to load anything.

With lyrics showing, the EQ design and the lyrics share the window, so a track start that also needs a design (another rate, not designed ahead) loads both in turn. `tests/test_latency.py` records every load from power-on and its walk shows each overlay it loads, its size and its cost.
The loader reads the eMMC a sector per engine lock (Font B's glyph reads take the lock too), since the engine reads core-1 programs from the same eMMC in its own context: the two never share the host, and the engine waits one sector's read at most. Before unit 4d the thread read it unlocked, which emulation cannot show going wrong, as its eMMC model answers each command at once.

## Bluetooth and the clock

`ref/analysis/bluetooth.md` gives the module's protocol and the clock chip as stock uses them.
The module sits on UART1 at 115,200 baud; its power pin is GPIO2.7.
`neo_bt::Bt` keeps the link: power, the banner, a reconnect to the saved device 3 s after it, the query every second (every 5 s with a link), scan, pair, forget, the stream on and off, the headphone keys and the auto-off, each from stock's code.
The keys' handler moves UART1's receive FIFO into a 256-byte queue (`bt::RX`) every millisecond while the module is powered; the FIFO holds 64 bytes, under 6 ms of replies.
The thread hands the queue to the link in the `setup` overlay (`View::wireless`).
The power steps and the clock chip's transfers write GPIO2 and I2C0, which the engine also uses for the DAC, so they run inside the engine lock.

While a device is connected the module takes the I2S stream from the same lines as the DAC, and `Output::route` mutes the DAC and holds it in reset (GPIO2.1 high), as stock does.
When the link drops, the output stops and the DAC powers up again, and the next start sets its rate and volume.
The volume keys change only the DAC's volume: stock sends no volume to the module.

The clock chip is PCF8563-compatible, at 0xA2 on I2C0, which runs at 200 kHz for it.
The thread reads it once at boot and counts from SysTick after that; setting the time writes the chip and restarts the count.
A chip that lost its time gets stock's default, 2026-06-26 12:00, and its oscillator is started.
`tests/test_bt.py` runs both against a scripted module and a chip model in `tests/machine.py`.

## Motion and the spectrum

`Ui` holds the start time and starting place of each movement and gives its place at any time after (`crates/ui/src/ui.rs`), so a late frame lands where it should be and no movement keeps a timer.

- **Pages.** A page that opens comes in from the right over 120 ms, one that closes comes from the left, and the lock screen drops from the top. Only the new page is drawn: the old one stays in the panel's own memory under it, so no second screen buffer is needed. `Scene::page` shifts and clips the page's nodes, and `Scene::settle` ends the shift for what lies over it, such as a toast.
- **Lists.** The selection glides to its row over 90 ms, or the rows move under it.
- **Colours.** Theater's palette melts to the next cover's over 450 ms. While the next cover decodes the old colours stay (`NowPlaying::cover_pending`), so the ground changes once.
- **The wave.** The played part of the progress bar is drawn from the sine table each frame, moves on with the sound at 1 px in 50 ms and lies down in a pause.

Theater's ground is a gradient. RGB565 has too few steps for a smooth one, so `Canvas::gradient` dithers it with a 4 x 4 ordered pattern. A row of it repeats every four pixels, so `Framebuffer::fill_pattern` writes it as fast as a plain colour, eight pixels a store.

The cover has one box, 176 px, with focus mode on or off, so the pixels in COVER are always the pixels the panel shows, and a frame at rest copies them. While the cover moves at another size, each frame takes the nearest pixel (`gfx::nearest_row`).

- **The cover grows.** Home's first card shows what plays. Opening it grows the cover from the card into the player over 200 ms, and going back shrinks it into the card (`Side::Grow`, `Ui::growing`). The two boxes are blended by `screens::between`, and the rest of the page rises into place under it. With lyrics showing or no cover ready, the page slides as every other.
- **A skip.** The new cover comes in from the side skipped to over 180 ms, once it is decoded (`Ui::cover_shift`).
- **A favourite.** A heart grows over the cover (`Canvas::heart`: a square on its corner and two discs). On a list the message at the bottom says it.
- **The volume** takes the progress line's place on Now Playing. Nothing covers the picture.

The spectrum reads the queue between the engine and the DMA without taking from it (`Staging::around`): the samples just played stay there until the engine comes round. `output::spectrum` averages them down to 22 to 24 kHz, `neo_core::spectrum::analyse` runs a 512-point fixed-point FFT, and `Levels` moves the bars. It runs only while a screen shows the bars, every second frame, and takes about 75,000 instructions a frame.

## Covers

The thread decodes the playing track's cover in slices (`View::slice`, unit 4o). `follow_cover` only notes the picture's place in the file; each pass then runs the decoder from the `cover` overlay until 5 ms after the pass started (at least 3 ms while the library comes up) and a millisecond before the next frame is due, then the frame, if one is due, draws with what WORK has left. A pass that ran a slice draws no frame, and no slice runs while a frame must be drawn at once (`urgent`) or on the EQ screens, whose frames need the window. The decoder checks the time through `Host::more` after each MCU, each marker segment and each MCU row it restores; a segment it skips whole (an AC refinement scan of a kept file) and the reduction of an MCU row run on past the deadline, which is where the longest passes come from.

Until the cover is ready Now Playing shows the track's text and the no-art tile; the cover then replaces the tile in one frame. Every cover reaches Now Playing's 176 px box before it shows, so the box never shows a half-reduced cover: the decoder shrinks a larger picture to the box itself, and a smaller one is fitted to it in place, 8 rows a slice (`gfx::fit_cover_rows`).

The picture's bytes come through `neo_tags::Stream`, one read of the card at a time, each in its own engine lock (`Picture`, `device/src/view.rs`).
ID3v2, FLAC and MP4 keep the picture as it is. Vorbis comments keep it as base64 text (`METADATA_BLOCK_PICTURE`), which the stream decodes as it reads; four characters give three bytes, so such a file is read for a third longer.
In an Ogg file that text is one packet over many pages: 4 KB ones from most taggers, 64 KB ones from libogg. `neo_tags`'s `Packets` follows it from page to page, keeping the current page's place and no segment table. A skip of many pages, which the tag reader makes over every picture, leaps over pages alike by their size and checks that the header it lands on has the stream's serial and the page number due; if not, it goes page by page.
A slot of the album grid's covers says 2 for an album without a cover. It said 0 before Ogg covers showed, so an index from then has those albums looked at once more.

Core 1 reads all of an Ogg file's comments, cover included, before the first sound, for the page checksums. `tests/test_ogg_cover.py` reports both times.

The JPEG decoder (`crates/cover`, T.81) reduces in the IDCT: an image at least 2, 4 or 8 times the target side, Now Playing's 176 px, decodes at 1/2, 1/4 or 1/8 scale (4-point, 2-point or DC-only IDCTs), so no cover runs a full 8-point IDCT unless it is under 352 px. A box filter then takes it to the target by exact area: a pixel that lies over two output pixels counts in both by its share.

**Colour.** The cover is rounded to RGB565 once, at the end. The filter works in 8 bits and 8 of fraction, `Decoder::start_shown` adds the interface's contrast (a fifth, about the middle) there, and a 4 x 4 ordered dither picks between the two nearest levels, so a sky shows no bands. The colour of the outer frame is averaged before the contrast. A picture smaller than the box comes from the decoder as it is (`Decoder::toned`), and `fit_cover_rows` grows it and adds the contrast on the RGB565 levels, without dither.

Progressive files decode within COVER's 72,200 bytes, with no other RAM:

- An image at least 8 times the target (1,408 px and up) whose first scan holds the DC of every component, as libjpeg and Pillow write it, decodes from that scan's DC alone at 1/8 scale, streaming like a baseline file; the later scans are skipped.
- Smaller images clear COVER and keep their coefficients there at the coarsest scale that fits, 64, 16, 4 or 1 of each block's 64 (k of 8, 4, 2 or 1 a side), as 16-bit values; the AC refinement scans are skipped, the first AC pass of each coefficient counted at the middle of its range. At 4:2:0 that is up to about 155 px at k 8, about 310 px at k 4, about 620 px at k 2 and about 1,240 px at k 1. An image too large for k 1 shows when its first scan is an interleaved DC scan, and the no-art tile otherwise.

So every progressive cover from Pillow or libjpeg's defaults shows; one written with a component-by-component DC scan above about 1,240 px (4:2:0) shows the tile. There is no PNG decoder: a PNG cover shows the tile, as before.

The decoded cover stays in COVER for the playing track: leaving and coming back to Now Playing draws it again without a decode. A new track or a card change decodes again.

### The cover cache

Entropy decoding cannot be skipped, so a large cover is decoded once and kept. The next select of that track reads the decoded cover back from `/NEOCE.IDX`. On the emulated player a 1400 x 1400 baseline JPEG costs 178 M thread instructions to decode (864 ms at 205.7 MHz) and 4.0 M to read back (19 ms).

**What is kept.** The cover as Now Playing draws it: at the size of the 176 x 176 box, with its contrast and dither, as RGB565 in the order the screen takes it, with the theater frame colour sampled from the picture as decoded. A hit shows the same pixels and the same ground as a decode, which `tests/test_cover_cache.py` compares on the panel. A cover is stored only if its decode took at least 50 ms (`STORE_MIN_MS`). On the emulated player a skip to a track whose cover is in the cache shows it 28 to 34 ms after the press whatever the picture's size was. Decoding takes 54 ms from the press for a 120 x 120 JPEG, 129 ms for 240 x 240, 184 ms for 500 x 500, 270 ms for 800 x 800 and 393 ms for 1000 x 1000. So only the smallest pictures are not worth their 62 KB of card writes.

**The key.** A track's identity: the three location words and the records key of its index entry (`Index::entry`, `Entry::key`). The key hashes the long name, the 8.3 record, the first cluster, the size and the times, so a cover that is replaced, a file that is rewritten or one that moves misses. The resumed track at power-on has no index entry while the library builds, so it is not cached.

**The layout.** The index file ends with the cache's region, after the catalog, the marks and the album grid's covers. Header words 14 and 15 give its byte offset and length. The loader believes them only if the whole region lies inside the file, so a file that is too short for it has no cache. The region is slots of 122 sectors (62,464 bytes), a head and the pixels, and the number of slots is the region's length over that. There is no directory.

```text
slot (122 sectors)
  sector 0       the head
  sectors 1..    the pixels, up to 176 x 176 x 2 bytes

head (one sector)
  0    "NCS1"
  4    whose cover it is, 4 words
  20   CRC-32 of the pixels
  24   serial number, above those of its set when it was stored
  28   w, 30 h
  32   flags, 33 the frame colour
  36   the box the pixels were made for, width << 16 | height
  40   CRC-32 of bytes 0 to 39
```

**The size.** A power of two of slots, at least two for each album, from 12 to 1,024 (750 KB to 61 MB). The card's free space caps it at one slot for each 4 MiB free before rounding up, which is at most one for each 2 MiB and so under a twentieth of the free space. The count is the one FSInfo holds as the build starts (`Volume::free_mib`). A FAT16 card has none, and neither has a FAT32 card after a write that was cut short, and they get the 12 slots. `crates/cover/src/cache.rs` has the layout and the size, and `neo_playback::library::Builder::with_cache` reserves the room.

**Finding and eviction.** Set-associative, as the album grid's slots are: a hash of the identity picks four slots in a row (`neo_cover::thumb::place`), and the cover is in one of them, so a lookup reads at most four heads. A store takes the slot of the same identity, else one that is empty or holds a cover that is not looked for there, else the one of the four with the lowest serial. A hit does not change a serial. A set can fill while others have room: with 700 covers in 1,024 slots, `crates/cover/tests/cache.rs` finds 654 of them again. Each file is its own identity, so tracks of one album with the same picture each take a slot.

**Writing.** `View::store_step` runs after the cover shows, one sector a pass, in its own engine lock, only in a pass that draws no frame and does no slice, as the settings file is written. The first pass reads the four heads and picks the slot. The pixels follow, then the heads are read again for the serial and the slot's head is written. A track change ends it. Every write is `Volume::rewrite` in place, so no FAT or directory sector changes and the volume stays as sound as before. The audio keeps its 20 ms of staging as for a settings write, and `tests/test_cover_cache.py` and `tests/test_cover.py` count no underrun.

**Reading.** `View::load_cached` reads 8 sectors (one CMD18) per engine lock, a slice at a time like the decoder, and adds up the CRC-32 as it goes. Only a cover whose CRC matches is shown. A slot that fails it, or a card that does not answer, falls back to the decode, which stores over the same slot.

**Power cuts.** The head is one sector, written last, so it is the old one or the new one. A cut in the pixels leaves an old head over half-new pixels, and their CRC fails, so the read is a miss. Like the index writes, this assumes the card writes a 512-byte block whole or not at all. A head with another CRC, magic or box, or a size that cannot be right, is an empty slot, so a firmware that draws covers another way changes the magic.

**Building the index.** `Library::reserve` takes the region's clusters 64 a step and lets the card go in between. The clusters belong to the file and are not written, which a checked slot does not need: whatever they held before, a head that fails its CRC is empty, and one that passes it is correct for its identity. On the emulated card a build of 700 albums with 1,024 slots takes 0.22 s longer than one with the 12 slots of before on 32 KB clusters (2.47 s for 2.25 s) and 1.8 s longer on 4 KB clusters (4.20 s for 2.42 s). A card with no room for the region gives its clusters back (`Volume::truncate`) and keeps an index without a cache. It is the last region, so it is the first one a full card gives up.

**A rebuild loses the covers.** A rebuild writes a new file with an empty cache, so a change of the card's folders drops every cached cover, and each is decoded again when its track next plays. The small covers are copied into the new file, but up to 61 MB is too much to copy. Handing the clusters from the old file to the new one would cut the chain of the index that is still in use, needs a new operation in `neo-fs`, and does not fit the library overlay.

**Checked by.** `crates/cover/tests/cache.rs` (the size, the heads, which slot a store takes), `crates/playback/tests/library.rs` (the region in the header, old versions), `crates/fs/tests/write.rs` (`truncate`) and `tests/test_cover_cache.py` on the emulated player: first and repeat views with identical pixels and ground, a resumed cover, three kinds of corruption, a replaced cover, more covers than slots, an old index and a card with no room.

### The album grid

A list of albums shows as their covers, nine at a time in three rows of 72 px squares, with the name and the artist of the one selected below.
An album without a cover the firmware can show has its initial instead.

**The pixels.** A small cover is 2,592 bytes, 4 bits a pixel (`crates/core/src/tile.rs`): blocks of 4 x 4 pixels, each two RGB565 colours and for each pixel one of them or of the two between. A frame reads them straight from that form (`Canvas::tile`). The four colours of a row of blocks are mixed once for its four rows of pixels. In `tests/test_motion.py` the longest frame of the grid's scroll takes 10.4 ms; mixing them for each row took 17.3 ms, over the 16.67 ms limit.

A frame can still be late when the next track opens in the middle of a page's slide: core 0 waits for the card first, about 0.25 ms a read, and the longest such frame measured is 18.2 ms. It was so before the grid too (17.6 ms).

**In RAM.** Twelve take the first 36,864 bytes of COVER, those on screen and the row the last move went toward. The player's cover gives COVER up as the grid opens, and comes back from the cover cache or a decode when it closes. A decode for the grid has the 35,336 bytes left, and its frames and slices are the same as the player's.

**On the card.** `/NEOCE.IDX` ends with a region of slots of 3,072 bytes, at least two for each album: a power of two from 64 to 4,096, so 192 KB to 12 MB (`crates/cover/src/thumb.rs`). A slot holds whose cover it is, the identity of the album's first track as in the cover cache, two CRC-32s and the pixels, or says the album has none. A hash of the identity picks four slots in a row, and the cover is in one of them. The first sector is written last, and a slot that fails a checksum is a miss, so a power cut costs one cover. A card without room for the region has an index without it, and then covers decode each time.

**When it is made.** The first time an album is on screen, from the picture in its first track. A rebuild of the index copies the slots that hold a cover into the new file.

`tests/test_albums.py` compares each cover on the panel with the picture it came from, then deletes an album and requires the rest to come back without a write.

### The album shelf

`build.sh --shelf` builds the interface with the album shelf (`neo_ui::shelf`, `device/src/shelf.rs`) in place of the grid, by the features `shelf` and `grid` of the device, of which a build has one. The simulator has both.

**The pixels.** An album has a whole cover of 144 px and a spine, which is the cover's middle 8 columns, 112 rows of them, both in the grid's 4-bit form (`crates/core/src/tile.rs`). An album between the two shows as much of the middle of its cover as it is wide, so it opens without a jump. A closed one keeps 184/256 of its light. The page's ground is the cover's main colour, held dark enough for white text, and it melts from one album's to the next's as the wheel turns.

**Frames.** The shelf draws the whole screen for each frame it moves. `tile::row_of` unpacks four pixels at a time and mixes a block's two colours in one word. In `tests/test_shelf.py` the longest frame takes 12.9 ms, while the shelf runs and covers are read. It took 18 to 25 ms with a call for each pixel.

**In RAM.** COVER holds 20 spines and 5 covers, the spines by row, so a step of the wheel reads one more. A decode for the shelf has the space of the last three covers, which are read again after it.

**On the card.** The region in `/NEOCE.IDX` is the grid's, with slots of 11,264 bytes (`crates/cover/src/sleeve.rs`). The first sector holds the identity, the ground, the spine and its checksums, so one sector is all that an album needs to stand on the shelf, and 21 more open it. The index's fingerprint includes the size of a slot, so an image never reads an index made for the other.

## The city

`build.sh --city` builds the interface whose Music is a map (`neo_city`, `device/src/city.rs`). Three cities hold every song each, by genre, by artist and by the month it came. The favourites and the made lists are villages with a house a song. The settings are the departments of a capital. The artists, albums and genres stay as text in the Library.

**One number.** The world comes from the number its card was formatted with (`Volume::serial`), so each card has its own and keeps it. `/NEOCE.CFG` can name another: `world 2026`, with `warmth` and `rain` from -100 to 100. `world 0` is the card's own. "New world" in the White House, in the middle of the capital, writes a new number. A song's building comes from its file, so it looks the same in every world.

**The build.** `neo_city::build` writes the map once, in slices while music plays, into the last 13,465,600 bytes of the album grid's region in `/NEOCE.IDX`. It takes COVER's memory from the interface until it ends. The world is a square of 512 plots a side for up to 2,300 songs, 1,024 for up to 16,500 and 2,048 for more. The steps, in order:

1. Smooth noise gives a grid of 64 by 64 cells its land and hills (`land.rs`). Rain then finds its way to the sea and cuts valleys, and where much of it runs there is a river. Roads take the cheapest way between the places and join those that exist.
2. Each city gets its streets, and a lot on one of them for every song (`streets.rs`, below).
3. Every song goes to its place in each city's order.
4. The world is written in tiles of 16 by 16 plots, in 6 scales, each half as fine as the one before. Four tiles that make a square follow each other on the card.

**Streets.** No city has a grid. Its streets are a graph drawn as [Worldsmith](https://zero.re/worldsmith/roadnet/) draws a country's roads:

- Junctions spread from the middle, 11 to 32 plots apart on the avenues, by the size of the city, and 8 on the side streets, or 10 in a city of more than 12,000 songs.
- Each is joined to the near ones, straight on where it can be. No street crosses another, no two meet at less than 60 degrees, and a junction has four at most.
- Avenues then bend a little between their ends, and side streets start from them.
- Houses stand in two rows on both sides of each street, three rows in a city of more than 12,000 songs, and face it. The streets are taken in the order of a Hilbert curve over the city, so songs that follow each other in an order are neighbors, and a genre is one neighborhood. The lots furthest out are left until there is one for each song, and trees and lawns take the rest.

The layout needs no library, so it is done while the land is, and stays when songs move. A test draws cities of 1 to 36,000 songs and checks the crossings and the corners. Another checks that each song has a lot of its own.

**Cost of the build.** A write command holds the card about 2 ms however little it brings, so tiles go 32 to a command and tables 8 sectors to a command, and the wider scales are made in memory. On the emulated player the map of 600 songs is on the card 1.6 s after OK. It took more than 6 s with a command for each sector.

**The drawing.** `neo_city::maps` holds three windows of tiles around the eye, each at a scale twice as wide as the one inside it. `neo_plate` draws them in upright tiles of 12 columns, each column from the bottom of the screen up, and has no frame buffer. What lies behind something drawn costs nothing. A building near the eye gets a shape of 4 by 4 parts from its seed as a ray meets it. Buildings and streets turn in steps of 11.25 degrees (`WAYS`), and a street is a strip across the plots it passes, with its lane line and moving lights. Walls are lighter toward the sun. While a song plays, each building's height follows one band of the spectrum, bass near the song and treble further out.

**Smooth edges.** `column.rs` knows where each edge crosses a column, to an eighth of a row. Where an edge slants, the pixel it crosses gets both colours by how much of it each covers. Level and upright edges stay as they are, so nothing is blurred. The eye's flights leave this out.

**Tones between.** The panel has 32 shades of red and blue, so a face in one of them looks flat and a slow change of light shows its steps. `Run::shaded` works the light out to 256ths of a step and adds a pattern of 4 by 4 before it rounds, so two shades mix to the one between. A wall gets darker toward its foot by it, and the land is lighter and darker in wide patches (`tone`). The sky has the same pattern.

**The sea.** `sea.rs` gives each wave of a field of 32 by 32 places a height, a speed and a direction near the wind's, and an inverse FFT of rows, then columns, adds them up. It does a third of that in each of three frames. The screen has its waves worked out at every fourth row and runs straight on between them, and the pattern of 4 by 4 has the rows differ. A column's ray crosses all the open sea before the next land in one go. `Column::water` lays two such fields over each other, turned and at sizes that share no measure, and gusts darken some of it, so no pattern repeats. The waves grow with the eye's height, or from above they would be smaller than a pixel.

**Core 1 draws too.** A decoder sleeps most of the time, so the programs of this build draw a tile of the city where they would sleep (`core1/hand`, `neo_plate::hand`, and "Work lent by core 0" in `core1/ABI.md`). Core 0 copies the frame into the RAM that the program leaves, puts the words over the tiles that come back and sends them to the panel. It draws from the other end meanwhile, and between two columns of its own tile it sends what core 1 has done, or the panel would wait for 1.4 ms at each. The last three tiles are core 1's, which is quicker, unless its decoder has kept it for more than 2 ms. Plain AAC lends the room that only HE-AAC needs ("Work lent by core 0"), and a song in HE-AAC after it has the program loaded again. Core 0 draws all tiles when the program leaves no room (WMA and HE-AAC) or core 1 does not go on. Then a frame has every other column, each a transfer of its own, and the next frame has those between: the panel keeps what it is not sent (`Lines` in `device/src/city.rs`). A still picture is as sharp as the others. While the eye moves, two neighbouring columns are a frame apart. A flight's coarse picture and the first frame after another screen have all columns. The panel's bus takes 10.45 ms for a frame at 205.7 MHz and 22.4 ms at the 96 MHz of a paused player.

**The words** stand on what one is at and nowhere else (`Town::tag`): the name, and a smaller line under it. They follow the building on the screen, stay inside its edges, and have a dark edge of a pixel in place of a ground. Names of other places wait if they would lie over them (`Town::signs`). Only the song's progress keeps to the bottom of the screen.

**The outline** of the neighborhood one is at is up to 140 dots on the ground (`fence.rs`). When the eye is there and all round it is read, one frame reads where its songs are: 16 sectors at most, evenly over a large one. On a coarse grid they count for it, and the other buildings, by their colour in the windows of the map, against it. The grid is blurred, and the dots stand where the blur has a set strength, as far from each other everywhere. In the test libraries of 600 to 9,000 songs, 76 to 90% of its houses are inside, most of the rest are at the line, and those of others inside are at most 5% as many. A house far from the others gets no dots, unless the neighborhood has fewer than 40 songs. Each frame, `Plate::fence` turns them into places on the screen and marks those with a building before them, which are drawn faint. The route through the songs heard is drawn by the same code.

**Frames in each format.** On the emulated player, one cycle an instruction, a frame of the city takes 12.5 to 14.6 ms with core 1 drawing, and about 21 ms with HE-AAC and WMA, where core 0 draws half the columns alone. With `NEO_TIMING=wait` ("Clocks that stay off") FLAC takes 20 ms, AAC 23 ms and WMA 37 ms, a start takes up to 144 ms, and the flight has 13 to 48 frames a second. No player has been measured. A new song costs one longer frame, since its program is loaded and its sound buffered before the picture goes on: 30 to 82 ms, the longest for Vorbis. The code that draws on core 1 follows a frame later. `tests/test_city_formats.py` plays all ten and checks that none has an underrun.

**What only a player can show.** `./build.sh --city-meter` puts the frames' times on the screen (`meter` in `device/src/city.rs`). Three things in the city stand on what no one has seen on a player, and each has a way out. `Panel::idle` waits for `VOP.STATUS`, which stock never reads: with 20 transfers a frame, a status that never clears would cost 200 ms, so after one wait that ends that way the channel alone counts. What core 0 gives core 1 goes to two RAMs, so the last word of each copy is read back before core 1 is told. If core 1 begins three tiles and finishes none, it gets no more until the next boot. A program that is only busy does not count.

**The start.** The player starts with a flight of 10.7 s through space to its own map (`neo_intro`, overlay `intro`). Seven things follow each other: the first light, stars and gas, the name, the way through its letters, the sun with its planets, one planet, and its clouds. Close to the planet two of its columns are drawn as one, but not at its edge, so that stays smooth. Any key but the volume's ends it. With Animations off there is none, and without a card or songs it ends at Home.

- **The first light** makes the dark screen of the boot part of the picture. The first frame, which the backlight fades in with, is black with one point in it. After 0.24 s the point bursts: every star and the gas come out of it, inside a round front that grows by 0.6 pixels a ms (`Shot::bang`). Shells of the gas's four colours run out behind the front. The burst has no white flash, which would dazzle.
- **The gas** is noise bent by a flow without sources, which `flow.rs` makes with an inverse FFT of 32 by 32 places. It is worked out on every fourth pixel each way, half of them in each frame while the eye is slow, and the pixels between are blended.
- **The letters** are lines. `bubble.rs` works out once, on a grid of 120 by 88, how far each place is from the lines near it and which way they lie. That is the shape of a bubble round every letter. Every other pixel, as on a chessboard, then gets the gas behind it as glass would bend it, the colours of a soap film by its thickness, and the lights on it. The ones between are the mean of their neighbours. Away from the letters' edges every other row is as the one above it, and as they fade the edges' rows are too. The sun lights up when they are gone.
- **The map is built on the way** if it has to be: the build has less of each frame, and none until the letters are gone, since both need COVER. If the map takes longer, the flight waits before the planet, says what it waits for and gives the build its whole share of each pass.

**Overlays.** `land` (15,685 bytes) makes the land, says where a song that was played has its buildings and makes the play order of a shuffle, `streets` (8,132) lays out the cities, `map` (11,536) writes the map, `town` (16,291) moves the eye and reads the tiles, `capital` (9,892) puts up the settings' buildings, `city` (17,664) draws a frame, and `hand` (15,744) holds core 1's code and puts it in place. `light` (12,056) works out a frame's light, sky, sea and words, and says how far a build is. `intro` (17,364) draws the start. Every frame loads `town`, `light` and `city`, and one in the capital `capital` too. In a room `browse` writes the words before the frame, for a new room and every 512 ms. The large letters are the city's own, `crates/ui-assets/data/city.blob`: 20 pixels rather than 22, and the letters, digits and signs most names need, where the other images have the letters of their own titles alone. A name with any other letter is drawn in the smaller face.

**Copies of the overlays.** Three loads a frame would read about 43 KB from the eMMC. The arena has room past the play order, so `overlay::keep` puts copies of `town`, `city`, `light`, `capital` and `browse` at its end, one a frame once the library is up. They take 66 KB, and all five fit beside about 24,000 songs. A load copies the words to the window and adds them up. Others use that RAM too, a shuffle for one. Then the sum is wrong, the load reads the eMMC as before, and a later frame makes the copy again. The emulated eMMC answers at once unless `NEO_EMMC_US` gives the time in microseconds that each read command takes. With 100, an assumption, and `NEO_TIMING=wait`, the copies save 5 to 7 ms a frame.

**Where one stood.** Another screen has the town's memory while it shows, so `City::within` keeps a `Place`: the level, the place on the map, the neighborhood, the song or the room, and the capital's numbers. `Town::resume` goes back there, `Town::follow` then finds the song playing, and `Town::arrive` has the eye come down over that place. A list that no longer has that song gives way to the genres' city.

**At the edges.** A build first marks the map on the card as not whole, so a power cut or a failed write in any step means a new build. It has memory for 4,258 albums. The songs of any further albums stand with those that have no album. A shuffle reads the whole genres' city, 313 sectors for 20,000 songs. So it goes past the play order there is, outside the engine lock, and `Library::ordered` then moves it down in one step. Where the arena has no room for two orders, which takes more than about 25,000 songs, the shuffle has as many songs as fit. A failed read leaves a neighborhood empty until the next key, and a test presses 20,000 keys on a card that fails one read of six. A library with no songs has no city.

**The landmarks.** `neo_city::marks` draws them and says where their rooms are. `neo_ui::rooms` says what each room is: a row of Settings, or a screen of the library. OK in a room runs the same code as OK on the row, and `crates/ui/tests/ui.rs` checks that for every row.

**The capital.** Each setting has a building that shows how it is set: the equalizer is the pipes of a concert hall, the brighter the screen the more turbines the wind farm has, and the menu's background is the stone of the Capitol's dome. The card holds only the capital's lawn. `neo_ui::rooms::dials` puts the settings into a number each, and `Town::raise` (`crates/city/src/capital.rs`) works the buildings out from them and writes them over the windows in memory, so no setting causes a write of the map. It does so when a window was read again, when a number changed, and every 40 ms while a building still grows, a floor at a time. The fair and the museum, which move, are drawn in every frame while one is there. A `Place` keeps the numbers the capital was last drawn by: coming back from a setting's screen one finds the buildings as they were, and then sees what changed grow. In the capital the blades of the turbines and of the fair's wheels are worked out each frame, as lines on the screen. They take the place of the line through the last songs. A hall (`Lot::hall`) fills its lot, so that halls side by side are one building with columns; of rock or lava it is a mast.

### Adding to the world

- **A tile** is 8 rows of 8 letters in `TILES` (`crates/city/src/biomes.rs`), whose comment lists the letters.
- **A landscape** is a row of `BIOMES` in the same file: the warmth and rain it likes, its five materials, the height of its trees and the tiles it takes. The nearest one to a place's climate wins.
- **A setting's building** is a plan of 7 by 7 lots in `PLANS`, and what the setting changes of it in `site` (`crates/city/src/capital.rs`). Its place is in `SITES`, and its number comes from `dials` (`crates/ui/src/rooms.rs`). `the_capital_shows_its_settings` draws every value of every setting, and fails if one looks like the one before it. `a_room_shows_its_setting` checks that a setting changes its own building alone.
- **A landmark** is a drawing in `SHAPES`, a name in `NAMES` and the plots of its rooms in `ROOMS` (`crates/city/src/marks.rs`), and what is in them in `INSIDE` (`crates/ui/src/rooms.rs`). The build stops if the two disagree on the number of rooms.

After a change to a tile, a landscape, a landmark or the land, raise the number in `MAGIC` (`crates/city/src/build.rs`). Players then make their maps again. A setting's building is not on the card and needs no new number.

### The city as a page

`crates/city-web` runs the same crates in a browser with a card in memory. Its first comment says how to build it. The page has the player's keys and gives them to `neo_ui` as they are, so a hold, the volume, Add and the lock are the player's own. It reads a visitor's files with `neo_tags`. `cargo test -p neo-ui --features city --test ui a_room` runs the test of the rooms. The rest of that crate's tests are for the image without the city.

## The guard

A hang in any context, a fault or a panic restarts the player (`device/src/guard.rs`, unit 4n).

The watchdog runs as stock runs it (0x030612a4): interrupt first, reset on the second timeout, and stock's timeout of 2^29 pclk cycles, 10.44 s at 51.4 MHz.
Since unit 4o a cover decodes in slices of at most 5 ms of a pass, so no pass of the main loop comes near it; before, a 977 KiB cover held one pass for 3,088 ms and a 1,334 KiB one for 4,216 ms.
`guard::start` starts it after the update overlay returns, so it never cuts an install short; `power_off` gates its clock off first, as the SDK's close does, since the enable bit cannot be cleared.
The main loop feeds it at the end of each pass (`guard::feed`), and only when two things hold:

1. The engine ran since the last feed. The engine counts its runs (`guard::ran`); SysTick pends it every millisecond, so a pass that finds no new run waits for the next.
2. Core 1 has not gone silent: `Link::silent` is set when core 1 does not answer READY in time after a release, and the guard latches it. A hang inside a stream is not a reset: the link's stall timeout (1 s) skips the track and reloads core 1, and only a core 1 that then stays silent stops the feeds. So a bad file costs a skip, not a restart loop through resume.

A hang of the thread stops the feeds directly. A hang of the engine or of SysTick starves the thread. The watchdog's line (IRQ 24) runs at the audio's priority, above the engine lock, so its first timeout is taken unless interrupts are masked or the DMAC handler itself hangs; then the second timeout resets the chip with no note.

### The note

The first timeout's handler and every fault handler (HardFault, and the vectors nothing else takes) read the frame the exception stacked and write a note of three words in TAIL_RAM, which nothing loads or clears at boot: a tag (`NG`, the kind, the exception number of the context that was running), that context's pc, and a check word.
The kinds: stuck (a context held the main loop off; its pc), engine stopped, core 1 silent, fault (its pc), and failed check.
A panic compiles to `udf #254` (`-Cpanic=immediate-abort`), so it arrives as a fault, and the handler names it a failed check when the stacked pc holds `0xDEFE`; the panic handler executes the same instruction.

Then `guard::restart` darkens the backlight, sends the panel display off and sleep in (`Panel::sleep`), so the next boot resets it in sleep-in mode as `Panel::start`'s short waits need, and starts the watchdog at its shortest timeout: the chip resets about 3 ms later.
Nothing in this path touches storage. A fault before `guard::start` writes the note and stops, as before; it shows after the next reset that keeps RAM.

### Showing it

The update overlay, which runs at every boot before anything else is drawn, takes the note (and clears it) and shows "Restarted after a problem:" with one line, such as `stuck at 03051234 in 0` or `decoder core stopped`, for 3 s, then boot goes on.
The screen was chosen over a comment in `/NEOCE.CFG`: the listener sees it at once, it costs module 0 nothing (the overlay loads at every boot anyway, 7,421 bytes of the window's 17,724), and the settings file is only written after a change and read on a computer.
The pc and context are for a bug report; the context numbers are 0 for the thread, 15 SysTick, 22 the DMAC and 25 the engine.

### Emulation

`tests/machine.py` models the watchdog (its gate, reset line, CR, TORR and CRR, counting pclk a millisecond at a time), takes an undefined instruction as a HardFault, and raises `ChipReset` at the reset; `tail_ram()` carries TAIL_RAM into the next `Board`.
`tests/test_watchdog.py` hangs the thread, the engine and core 1 and injects a panic while a track plays, checks the reset, the panel's last commands, that the eMMC was not written and the note, then boots again from that TAIL_RAM and checks the note shows once; its `run60` case plays for a minute while the wheel moves through the library, with no reset.

## RAM

`tools/ram_map.py` prints core 0's RAM from the module 0 ELF and fails the build (`build.sh`, which keeps the map in `out/neo.img.ram-map.txt`) when a region has less free than its reserve.
It also refuses a section outside its region, stock RAM that module 8 writes outside the symbols idle while it installs, and a record of the boot chain or the update path that loads RAM this image took (its docstring has the rules; `tests/test_ram_map.py` shows each refusal).

### The map

Used and free in bytes, from `out/neo.img.ram-map.txt` for the pinned image.

| Region | Range | Size | Used | Free | Reserve | What |
| --- | --- | --- | --- | --- | --- | --- |
| STACK | `0x03000000` to `0x03004000` | 16,384 | 16,384 | | | the thread stack, fixed by the boot contract |
| RAM | `0x03004000` to `0x03050000` | 311,296 | 309,608 | 1,688 | 1,024 | the entry vector, then `.bss`: ARENA 163,840, STAGED 65,560, RING 8,316, WINDOW_RAM 8,080, VIEW 7,600, LIBRARY 6,696, SCENE 6,364, HANDLER_STACK 6,144, the rest under 6 KB each |
| CODE | `0x03050000` to `0x03077000` | 159,744 | 153,912 | 5,832 | 1,024 | module 0's code room, which module 1 loads |
| TAIL_RAM | `0x03077000` to `0x0307A000` | 12,288 | 10,252 | 2,036 | 1,024 | the lyrics' line table, the read-ahead, the FAT cache and the guard's 12-byte note |
| OVERLAY_WINDOW | `0x0307A000` to `0x0307E53C` | 17,724 | 16,956 | 768 | | one overlay at a time; `usb` is the largest |
| MODULE8 | `0x0307E53C` to `0x0307E95C` | 1,056 | 1,056 | | | stock module 8 and two context words, only while it installs |
| HIGH_RAM | `0x0307E960` to `0x0309F4AC` | 133,964 | 131,048 | 2,916 | 1,024 | COVER 72,200, the asset BLOB 38,912, WORK 19,424 |

Free RAM is 6,640 bytes: 1,688 in RAM, 2,036 in TAIL_RAM and 2,916 in HIGH_RAM.
The thread stack's peak is 15,768 of 16,384 bytes, while a build of the index inspects a file. It is the same for FLAC, MP3, MP4, Ogg and Opus files and for folders inside folders, so 616 bytes stay free.
The handlers' stack (MSP) is painted at boot; its peak is 3,868 of 6,144 bytes in `tests/test_latency.py`, which requires 1,024 left.

### Where the reclaimed RAM came from

- **SYSRAM0's last 16 KiB**, `0x0304C000` to `0x03050000`: 16,384 bytes. SYSRAM0 ends at `0x0304FFFF` (the TRM's Table 12-1), and stock's own playback overlays keep their `.bss` there (modules 36 and 40, up to `0x0304FE34`). No record of the boot chain (modules 1, 2, 4) or the update path (module 8) loads into it.
- **The top of the code room**, `0x03077000` to `0x0307A000`: 12,288 bytes, 11,284 of them below the stock code length. Module 1 copies only the code record's length, so the rest of the room is RAM nothing loads. Stock module 0 kept a 520-byte buffer of its file code just past its code (`0x03079C14`); this firmware replaces that code. Module 0's code room becomes 159,744 bytes; code past it goes to an overlay ("Overlays").
- **HIGH_RAM's two ends**: 1,696 bytes from module 8's context words (`0x0307E95C`) up to the old start, and 1,196 bytes from the old end up to the top of stock module 39's record (`0x0309F4AC`). SYSRAM1 runs past the TRM's `0x0308FFFF`: stock module 0 indexes arrays at `0x0309C024`, module 39 keeps cells up to `0x0309F4AC`, and the old build's sort-keys cave at `0x0309F000` runs on hardware (`ref/analysis/resident_home/resident_home.md`). Nothing is taken above `0x0309F4AC`, where no evidence of RAM exists.
- **The handlers' stack**: 8,192 to 6,144 bytes, 2,048 bytes, against its measured peak.

The proof that nothing else uses that RAM, in three parts.
`tools/ram_map.py` reads DP3_V137's records of modules 1, 2, 4 and 8 and refuses one that loads any of it.
`tests/test_update.py` runs stock's own boot detection and installer (modules 0, 1 and 8 under Unicorn, twice) and requires that modules 1 and 8 write none of it; only stock module 0's file code does, in its buffer above.
`tests/machine.py` refuses any write of this image outside its own sections, on every emulated run; with `.bss` ending below `0x03050000` and TAIL_RAM and HIGH_RAM only partly used, the free parts stay unwritten.
Hardware has not run this layout.

### What stays, and why

- **STAGED**, 64 KiB. Its 20 ms target needs at most 30 KiB (192 kHz, 24 bits), but before a program reload the player moves core 1's PCM out into the whole queue so the output plays through the reload. `tests/test_latency.py` joins FLAC to ALAC at 192 kHz and 24 bits with no gap: the ALAC's first word comes 38 ms after the FLAC's last was staged, with 9.3 ms still staged of the 42.7 ms the queue holds at that rate. At 96 kHz the same join took 33 ms with 52 ms left (unit 4e's probe). A smaller queue would run the output dry at 176.4 and 192 kHz.
- **ARENA**, 160 KiB. It sets the library's capacity. 20,000 tracks in 212 folders take 42,672 bytes before the play order and 82,672 with it (`tests/test_library.py`); 36,000 tracks take 144,000 bytes for the tracks and their places, and the claim of about 36,000 leaves the rest for about 1,600 folders. A build uses the free top as scratch (the album table and one folder's sort keys).
- **COVER**, 72,200: the cover, or a progressive file's coefficients, kept while Now Playing can show it, and lent to the album grid. **BLOB**, 38,912: the fonts and icons every frame draws from. **RING**, 8,280: two halves of 512 frames at 176.4 and 192 kHz.
- **WORK**, 19,424 since unit 4l (15,840 before), is already lent twice: the JPEG decoder's scratch while a cover decodes, the drawing strips otherwise. Since unit 4o the two share it during a decode: the decoder keeps at most 15,616 bytes between slices (`Decoder::work_used`: 2,304 of output sums, the 4 KiB input, 9,216 of planes) and the frames draw from the rest, in strips of 3 rows at least. The cover decode cannot share with the library's build scratch: at power-on the resumed track's cover decodes while the library comes up. The EQ design has no buffer of its own: its 31 bands go back by value on the thread's stack.

### The reserve

Each region with free RAM keeps 1,024 bytes, and so does the code room, so a build that leaves less fails before it is packed.
The window is checked against the largest overlay, the stacks by the tests that measure them.
A feature that needs a buffer takes it from RAM (`.bss`), TAIL_RAM (`#[unsafe(link_section = ".tail_ram")]`) or HIGH_RAM (`.high_ram`), and the map shows what is left.
Keep a DMA buffer in SYSRAM0 (`.bss`): SYSRAM1, where TAIL_RAM and HIGH_RAM are, also holds the code ("Lessons").

## Card writes

The image writes the microSD card by default: two files in its root, `/NEOCE.CFG` (the settings) and `/NEOCE.IDX` (the library index).
It writes nothing else on the card, and it writes the internal eMMC only through `card::FirmwareArea`, the installer's path.
The cover cache, the album grid's covers and the marks live inside `/NEOCE.IDX` ("The cover cache" and "The album grid" under Covers, "Lists that fill themselves" under Library), so they add no file.
`neo_fs::BlockWrite` exists only for a microSD drive; a drive over the eMMC refuses it (`crates/hal/src/card.rs`).
The `read-only` feature compiles every card write out: the settings are only read, and an index that is not on the card is built in RAM, as before this unit.
`tests/test_settings_write.py` checks the read-only image's symbols for the writer and boots it without a single block written.

The writer (`crates/fs/src/write.rs`) works on FAT16 and FAT32.
It never changes a file's clusters in place: a new version of a root file goes to a fresh chain, and one directory sector swaps it in.
A settings file that is already large enough is the exception: its sectors are rewritten in place, which changes no FAT or directory sector. The cover cache's, the marks' and the album grid's sectors inside the index file are the other: rewritten in place, one at a time, with a checksum that shows a torn write.
exFAT cards are only read, but for that in-place rewrite; their index lives in RAM.

### Write order

A new `/NEOCE.IDX` or `/NEOCE.CFG` is written in this order:

1. FSInfo's free count is set to unknown (0xFFFFFFFF), before the first FAT change.
2. Free clusters are taken and chained, with an end mark on the last, in every FAT copy, and the file's data is written into them. A FAT sector goes to the first copy, then to the others, before any other FAT sector is read.
3. One sector write points the root's directory entry at the new chain, with the new size. A new entry takes a free record; a FAT32 root with none grows by a cluster that is zeroed before it is chained to the root.
4. The old chain is freed, in every copy, the first copy first.
5. FSInfo gets the true free count back.

### Why a power cut leaves a volume fsck accepts

- Before step 3, the new chain belongs to no directory entry. A cut leaves it as lost clusters, which fsck reclaims, and the old file whole.
- Step 3 is one sector. The entry names either the old chain and size or the new ones, and each is complete and as long as its size, since the chain and the data were written before.
- After step 3, the old chain belongs to no entry: a cut leaves it as lost clusters.
- A cluster is never in two chains: the new chain takes only clusters the FAT shows free, and it reaches an entry only after the old chain left it.
- The FAT copies differ only while a sector is between them, and the first copy is the newer. Each copy on its own describes one of the states above, so fsck finds the copies different but each intact, and uses the first.
- From step 1 to step 5, FSInfo says its count is unknown. fsck.fat accepts that ("uninitialized") and counts for itself; a count that was wrong would be an error.
- A cluster that joins the root is zero before it is chained, so the root never holds records that are not free.
- A cut during an in-place rewrite of the settings leaves the file whole in the file system. Its text can mix old and new sectors; the reader keeps the default for any line it cannot parse.

The argument assumes the card writes a 512-byte block whole or not at all.
SD cards' controllers aim for that, but the SD specification does not promise it.
A cut during a rebuild leaves the new index's clusters lost until a computer checks the card; a rebuild that fails, or a switch-off during one, gives them back first.

`tests/test_settings_write.py` runs fsck.fat on the emulated card after every block the image writes, for a file created, a file grown, and a root grown by a cluster (`crates/fs/tests/write.rs` checks the same on the host, for both FAT copies).

## Library

RAM holds what browsing, the play order and shuffle need, in a lent arena of 16-bit words (`crates/playback/src/library.rs`): per folder its parent, its run of tracks and where its name is in the index file (6 words), per playlist its folder and its place among the folder's tracks (4), per track its album (1), and the play order (1 a place).
A track is its library position: folders by path, then files by name, both in natural order.
So a track costs 2 bytes of RAM and 2 more per place in the play order, whatever its names and tags; the device's 160 KiB arena holds about 36,000 tracks.
Tracks, folders and playlists are counted in 16 bits, so a card holds at most 65,534 of each.

Names, tags and where each file is live in `/NEOCE.IDX`: a header with its version (10), the card's fingerprint, the RAM image, a table of each position's entry, a heap of entries, the catalog of albums, the marks, the album grid's covers and the cover cache's region. A track's record in the table is 12 bytes: where its entry is, the hash of its path and the date its file came to the card.
A track's entry holds its first cluster, size, codec, disc and track number, ReplayGain, file name, title, album and artist, and where its directory records are: its folder's first cluster, the record's position in the folder, and a key over its records.
The player opens a track from its entry, with no directory walk.
The interface reads names through a cache of four sectors of the file, inside the engine lock, only when the visible rows or the playing track change; a frame draws from RAM (`device/src/view.rs`, `Window`).

At power-on and at card insertion, the settings' last track starts at once, found by its path, at the frame last heard.
Meanwhile the library comes up in slices, each inside the engine lock, at most six slices or 8 ms of each main-loop pass:

1. If `/NEOCE.IDX` has a sound header (magic, version 6, a table and heap inside the file), its RAM image loads at once, before any census: the library is usable as soon as the volume mounts.
2. A census then walks the directories in the background, 96 raw records a slice. It hashes every record's 32 bytes as they are on the card, with the access date masked, but for the two files the image writes; it also counts folders, files and playlists. A FAT record holds the short name, attributes, first cluster, size and modified time, and each long-name record its part of the name, so any rename, copy, deletion or rewrite changes the hash. Decoding no names makes it cheaper than unit 4a's census of decoded entries.
3. If the census agrees with the loaded index's fingerprint, nothing more happens. If it disagrees, or no index loaded, a build walks the card depth first. In each folder it counts the entries, inspects each file (probe and tags) and writes its entry to the heap, sorts the files by name, gives the tracks the next positions, then lists, sorts and walks the subfolders. Each folder's names sit in scratch past the RAM image only while it is sorted; a folder too large for whole names is sorted on the first units that fit, at least 8. The build's step runs as the overlay `build` ("Overlays").

Until the census agrees, an index is trusted for browsing but not for opening: every open (the player's, the next track's, a cover's or lyrics' source) first reads the track's records again at the stored folder and position and compares their key with the entry's (`Index::open_checked`). The key covers the long name, the 8.3 record, the first cluster, the size and the modified time, so a track whose folder changed during the check never opens another file: a moved or renamed file fails the check, and the player treats it as one it cannot read and goes on to the next.
A screen shows what the loaded index holds, whatever changed on the card, until the census disagrees. Then the library drops the index at the next stream change: the playing track becomes a resumed track again, by its path, at its place, so the sound goes on; the browser goes back to the card's root and forgets the rows it read, as at a card change; and the build runs. When the census agrees, opens go straight to the entry again.

The census and the build read directories through an 8-sector cache (`Volume::lend_dir_cache`, 4 KiB of `.bss`): a record outside it fills it with one multiple-block read (CMD18) of the sectors that follow, to the end of a fixed root or of the clusters that follow each other in the folder's chain. Writes drop it. A file read takes the clusters that follow each other in one read as well.

### Card reads during playback

Unit 4l moved the reads that play and show a track to multiple-block reads too, since a single-block read (CMD17) costs about 0.3 ms of core 0 on the timed card, most of it the card's access time.

- **The FAT.** A FAT sector that misses the one-sector FAT cache comes from a 2 KiB FAT read-ahead (`Volume::lend_fat_cache`, `FAT_CACHE` in TAIL_RAM): the FAT's next four sectors, the links of 512 clusters on FAT32, in one read. The writer drops it when it writes a FAT sector. A seek past a 977 KiB cover on 512-byte clusters walked 16 FAT sectors one read each; it now takes four. Sharing the directory cache instead cost no RAM, but the build's file inspections then evicted the directory runs it was walking, and it came up late enough that test_ui's adds to the queue arrived before the library was up.
- **Track data.** The engine asks for input in pieces of up to 512 bytes. `SdFile::read_at` (`device/src/library.rs`) serves them from a 4 KiB read-ahead in TAIL_RAM, filled from the sector the piece starts in with one `Volume::read`, which is one CMD18 when the clusters follow each other. A read over 2 KiB goes straight to the volume. Each open file has its own number, so the read-ahead never serves another file's bytes.
- **Pacing.** While core 1 holds at least 100 ms of PCM ahead of core 0, the link serves input at most once every 4 ms (`PACED_AHEAD_MS`, `INPUT_PACE` in `crates/link`). Leaving the EQ screens lets core 1 decode its whole PCM ring again, about 80 KiB of a 44.1 kHz WAV, and at one 4 KiB read a millisecond (0.75 ms each) that took half of core 0 for 20 ms. Below 100 ms input goes every poll, so a start or a seek is not slowed; 4 KiB every 4 ms is above any stream's rate.
- **Covers.** The JPEG decoder takes its input 4 KiB at a time (`neo_cover`'s `INPUT`), and `Picture` ends each read on a sector boundary, so a cover is one CMD18 per eight sectors.
- **Deep staging.** While the library comes up, the player offers the output all of STAGED, not 20 ms (`Player::stage_deep`). The build's last slice, which flushes the index file, finds free clusters and writes the FAT, held the engine lock 25 ms on the timed card, so the output ran dry once at a re-index.

An index of an older version fails the header check and is rebuilt: version 3 added the record words, so a version 2 file is never read with the new layout, and version 4 added the cover cache's place (header words 14 and 15), so a version 3 file is rebuilt. Version 5 added the path hash and the date to the table, and the marks' place (header words 16 and 17). Version 6 added the catalog and the album grid's covers (header words 18 to 22). Version 7 keeps covers of 176 px, in larger slots. Version 10 added the songs by title to the catalog and the lists made on the player to the marks. 8 and 9 were never released.

Then the play order is arranged as the settings say, the shuffle made again from its saved seed and first track, and the player renumbers the resumed track into it (`Player::requeue`): the sound goes on without a break, and what follows comes from the new order.

### Find by letter

In Find a sorted list jumps to the first row of the next or previous initial as the wheel turns (`crates/ui/src/jump.rs`). A list in an order of its own, an album's tracks, a playlist or Up next, moves a screenful a detent, with no initial shown. The list's large title reads Find. The modes are in [How you use it](../README.md#how-you-use-it).
An initial is the first unit of the name's sort key (`neo_core::sort::Initial`): case and accents folded, a leading "The" dropped, and a leading digit run taken as its length and first digit, so "7" comes before "30" before "100".
Initials never decrease down a list sorted by that key, so the first row of each initial is where a monotone test turns, and a binary search finds it.
A folder sorts in two runs, its subfolders and then its files and playlists, each searched on its own; a jump reads about 2 log2(n) names, 20 for /Big's 1,000 rows, each from the index file's cache inside the engine lock, and no list is read whole.
The initial comes from the file name the folder is sorted by, not the title tag a row may show.
A playlist's own order is not sorted, so it has no jump; the Playlists screen (at most 32 names, held in RAM) is searched row by row.
The row landed on goes to the top of the list, and a tile shows the initial, the body face magnified three times, while Find lasts.

### One press, one change

`Ui` keeps what OK in Add last did, added or taken, and when (`Ui::did`). It is set by what the card answers (`Ui::kept`, `Ui::marked`); what is queued has no answer but a full queue, so it is set as OK is pressed. It does not rest on whether the destination was known to hold the song: that lookup waits for the wheel to rest.

While it lasts the panel says "Added" or "Taken out of", OK does nothing, and the destination does not move, even a made list its last song has just left. It ends with any key but OK, or with another track on Now Playing. It also ends after 1.5 s, except for a song added to Play next or Up next, where a second OK would queue a silent copy. A list emptied that way then gives its place to "New playlist".

### Teaching Power

After 1.5 s without a key, a screen with modes says in one line what a tap of Power does there (`Ui::teaches`). The line stands where Find's would, is drawn once and moves nothing. On a list it takes the last row's place, the rows ending above it, and waits while the selection is in that row. The first tap into a mode sets `taught on` in `/NEOCE.CFG`. A song with words is another lesson: until Find has been entered on Now Playing with one, its line names them ("Power: words, add, about" at first, then "Power: words"), and that tap sets `taught words`. A file without the setting means neither. Find's own line on such a song reads "Find words: OK when done".

OK held on Now Playing past the point where a release goes back says "Keep holding: Home" in the same row. A turn of the wheel then ends the hold.

### Up next

The page shows the places after the player's cursor: the queued tracks, marked, then the rest of the play order. It reads eight rows at a time like any list (`Library::after`).
OK on a row moves that track to before the rest of the queue (`UpNext::ahead`) and jumps to it, so what was queued still plays after it.

"Play next" and "Add to queue" put a track, or the tracks of an album chosen in the grid or on the shelf, into the play order itself, right after the track playing, as 2 bytes a place like any other (`crates/playback/src/upnext.rs`).
The queued tracks stay one run of places just after the cursor: a queued track the cursor reaches or passes leaves the queue, and when the cursor goes back (a previous track, a repeat starting over) the run moves to stay after it.
A new play order (another folder, a playlist, a shuffle) gets the run again after its first place.
The player then opens the new successor of its track (`Player::requeue`), so the sound is not touched and the gapless join goes to the queued track.
It takes the change only between stream changes (`Player::settled`), so the interface asks (`Library::edit_queue`) and the main loop makes the change on its next pass when the player is settled (`Library::sync_queue`). While paused with core 1 already past the track, the player reopens that track at the frame heard last (`Player::settle_paused`), so the change applies at once and no sound is lost.

The queue holds at most 32 tracks by library position, kept in `/NEOCE.CFG` as its last line, `queue`, with the index's fingerprint, so the queue comes back at power-on and is dropped on a card whose library changed.
The line is written only while the 2 KiB file has room after every other setting; a queue that does not fit keeps its head.
No other file is written for it.

### Artists, albums, songs and genres

Music opens on six rows: Artists, Albums, Songs, Genres, Folders, and Shuffle all, which plays every song from any one of them and sets the play mode to Shuffle.
All but the folders come from the tags (`crates/playback/src/catalog.rs`), so an album split over folders is one album.
On the grid's image and the shelf's, an opened album shows its cover, artist and track numbers.

- An album is a name and an artist: its album artist tag, or without one each track's own artist. Files that follow each other in one folder with one album name are one album, whoever sings them, until a track number comes twice: a compilation goes under its first track's artist, and two albums called Greatest Hits in one folder stay two.
- An album's genre is its first track's. Its tracks play by disc and track number.
- Tracks without an album are one nameless album for each artist. What has no name comes last in a list.
- Songs is every track by its title. A track without a title goes by its file's name.

The build writes each album's names to the heap once, and uses the album number that RAM keeps for each track.
After the walk the `finish` overlay sorts the albums by name, by artist and by genre, then the songs by title, a few a step.
It writes the tables to `/NEOCE.IDX` in whole sectors: 8 bytes a row, and 2 bytes a song.
RAM holds the counts alone, and a list reads the rows it shows.

The sort works in the arena the play order takes later.
A pass reads every name and keeps the lowest that fit, then writes them in order, and the next pass keeps the lowest above those.
The first pass over the songs writes their sort keys to the index file, 64 bytes each, and the others read them back 4 KiB at a time instead of the names.
A key holds the start of its name; names alike that far are read again and compared whole. A song's key also holds a 32-bit hash of its title, so songs of one title, however long, need no reading.
`neo_fs::NewFile` keeps 32 places of the index file's chain. Two of them as far apart on the card as in the file have all between them in a row, so finding a sector there reads no FAT; else a step back walks from the place before it, not from the start.
A sector that does not read back while the tables are made gives the file up, and the build is made again in RAM.
A small library takes one pass for each table. A large one takes more passes, and the order is the same.

Playing a track of an album makes the album the play order, with the scope `album`.
About on Now Playing opens the album the track is on, at that track. Going back returns to the player, and then to Home.
Playing one from Songs makes every song by title the play order, with the scope `songs`.
Both come back at power-on.

`crates/playback/tests/library.rs` checks the tables, and `tests/test_albums.py` opens them on the emulated player.

### Lists that fill themselves

Playlists opens with three lists the card does not hold as files (`crates/playback/src/marks.rs`):

- **Favourites**, the tracks marked from Add, in library order, up to 512.
- **Recently added**, the 100 tracks whose files came to the card last, newest day first. The date is the FAT creation date, or the date of the last change when the computer wrote none.
- **Most played**, the 100 tracks played most. A track counts once half of it or 4 minutes were heard, and again when it starts over (`Heard`).

The marks are 64 sectors (32,768 bytes) of `/NEOCE.IDX`, after its heap.
Each sector holds a magic word, a checksum and 42 records of 12 bytes: the FNV-1a hash of the track's path, a favourite flag, a count of plays and an age.
The hash picks the sector, so a change reads one sector and rewrites it in place.
A full sector gives up the record played least, then the one touched longest ago, and never a favourite.
A power cut that tears a sector fails its checksum and that sector reads as empty, which loses the marks of about one track in 64.

A rebuild writes a new index file, so `Library::save_index` copies the marks from the old one first, a sector a step.
The marks outlive new tags, a changed card and a rescan.
They are lost for a file that is renamed or moved, or whose folder is, and for all files if `/NEOCE.IDX` is deleted.
#### Lists made on the player

Eight lists more are the listener's own, each known by its colour (`neo_ui::state::MADE`), so none needs a name typed with a wheel.
They follow the marks, four sectors a list: a magic word, a checksum and up to 126 path hashes, in the order the tracks went in.
A list holds 504 tracks and a track once.
An addition or a removal rewrites the sectors it changes, one for a track, and a rebuild copies them with the marks.
Version 10 of the index gave the region its 96 sectors; `marks_in` still finds the 64 of an older file, so nothing marked is lost on the way.

Add starts one, turned to New playlist. Opened from a list, Add begins on that list (`Ui::enter`).
The list's last row asks, and pressed again within 3 s it deletes the list: `marks::clear` empties the list's sectors from the last to the first, and the other lists stay where they are. A power cut part way leaves the list with its first songs.
The panel stands under what is browsed: the destination's name, what OK does, its songs as spines with the slot the next one takes, and a dot for each destination.
OK puts in the track or the whole album selected, or takes it out when all of it is there. The panel is bright for 0.3 s, and the song drops into its slot in 130 ms.
Vol+ and Vol- choose the destination, so the keys' handler leaves them to the interface meanwhile (`Ui::on` gives none).
The panel also serves Play next, Up next and Favourites.
Whether the list has what is selected takes a read of the card, so `View::look` asks once the wheel has rested for 120 ms.

#### Where the lists work

Without a writable FAT16 or FAT32 card, Favourites says "Needs a FAT32 card", Most played is empty, no list can be made and Recently added still works.

A list opens in the `order` overlay (`Library::open_list`): it reads the 64 sectors, or the table's dates, with one engine lock a sector, and keeps library positions in `LIST` (1 KiB).
Playing a row makes the list the play order, with the scope `favourites`, `recent`, `most-played` or `list-1` to `list-8` in `/NEOCE.CFG`, so the same list comes back at power-on.
If the last track has left its list by then, its folder plays on instead.

`crates/playback/tests/marks.rs` checks the sectors and the lists, and `tests/test_lists.py` the marks, the counts, a rebuild, the three lists, a made list and the resume on the emulated player, with fsck.fat on the card after each block written.

### Lyrics

In Find, Now Playing shows a track's lyrics in place of its cover when the track has them. The time and the progress line stay under them, as in Find without lyrics. The wheel then steps a line. The words are read from the card when `Ui::wants_words` says so: in Find, and on Now Playing until Find has shown a song's words, once the line that teaches them is due, 1.5 s after the last key. The search reads the song's whole folder, so a frame that is due goes first: in a folder of 1,000 songs Now Playing used to come 162 ms after OK, and now comes in 21.

Where they come from, in order:

1. A file beside the track with its name and `.lrc` in place of the extension, case ignored. A file the owner put there is meant to win over tags. The path comes from the index; each folder on it is searched one directory entry per engine lock (`device/src/lyrics.rs`), so a large folder never holds the engine off.
2. The tags, located in the same read that finds the cover (`neo_tags::Lyrics`): ID3v2 `SYLT` before `USLT` (and v2.2's `SLT`, `ULT`), a FLAC Vorbis comment `LYRICS` or `UNSYNCEDLYRICS`, MP4 `©lyr`. Ogg comments are split across packets and ID3v2 frames written with unsynchronisation are changed bytes, so neither is located: their text is not a plain run of the file.

`crates/lyrics` parses a source a 512-byte chunk per engine lock and keeps no text: each line is 8 bytes in a caller's table, its start time and its text's offset (24 bits) and length (8 bits, at most 255).
A line with several time tags gives one entry per tag, all pointing at the same text; `[offset:]` moves every time; a stable insertion sort orders the table, one pass for a file already in order.
Without any time tag, the text is plain: each line's time is the weight of the text before it (its characters, and 8 for each line break), and the line playing is found at the same share of the track's length.
The encoding is a byte order mark's, else the one a tag declares, else UTF-8 if every byte so far was valid UTF-8, else Latin-1.

On the device the table holds 512 lines (4,096 bytes in TAIL_RAM since unit 4e, "RAM") and the parser reads at most 64 KiB.
The line playing is found by binary search in the table, so a seek costs nine comparisons and no read.
The screen holds about six lines; the window is the line playing, five before and four after, kept as decoded UTF-8 in a ring of ten 96-byte slots (1,192 bytes of `.bss` with the rest of the view's lyric state).
A line is read again from the card and decoded only when it enters the window, between frames (`View::follow`), so no frame reads the card. A frame drawn before that pass shows a line it lacks as empty: when the next line starts, only the window's last line, below what the screen shows; after a seek, the whole window, for one pass.
Non-Latin text comes from stock's Font B through the same glyph cache as titles.

When the line playing changes, the lines move one line's pitch (24 px) in 300 ms, easing out (a quadratic), from where they stood; a jump of several lines moves one pitch too, so a seek never scrolls through the lyrics.
Each line is a node of its own that paints at an absolute top and clips to the lyric box, so the retained scene redraws only the lines that moved.
The line playing, if too wide, waits and scrolls across like a long title, its clock starting when it became the line playing.

## Audio output

Unit 4k's output (`device/src/output.rs`, `crates/hal/src/i2s.rs`, `crates/hal/src/dac.rs`, `core1/runtime/raise.c`).

### Rates

The CS43198 takes nine rates (ASP_SPRATE, DS1156F2 7.1.7): 32, 44.1, 48, 88.2, 96, 176.4, 192, 352.8 and 384 kHz. It has no 64 or 128 kHz mode and nothing under 32 kHz.
The ACODEC PLL and I2S1's divider clock LRCK for each of the seven up to 192 kHz; `i2s.rs` holds a row per rate, and the 32 kHz row is stock's own (the SDK's 40.96 MHz PLL).
`tests/machine.py` makes LRCK from the PLL, the divider and CKR, and faults when the DAC is told another rate, so a test hears every word at the clock it was sent at.

Core 1 raises the rest (core1/ABI.md, "Raising"). Core 0 asks for it with `CE_OPEN_RAISE` on every OPEN:

| Stream | Factor | Plays at |
|---|---|---|
| 8, 11.025, 12 kHz | 4 | 32, 44.1, 48 kHz |
| 16, 22.05, 24 kHz | 2 | 32, 44.1, 48 kHz |
| 64 kHz | 3 | 192 kHz |
| 128 kHz | 3/2 | 192 kHz |

The filters are polyphase Kaiser-windowed sincs with images 80 dB down (`core1/tools/raise_coefs.py`): 48 taps for 2, 32 for 3, 40 for 4, in Q30, each phase summing to one.
128 kHz goes to 192 kHz, not to 128 kHz: the PLL can clock 128 kHz, but the DAC cannot take it. Stock's 64 and 128 kHz rows clock LRCK at 128 kHz and tell the DAC 32 kHz; they are not used.
352.8 and 384 kHz never reach core 0 (core 1's `CE_PCM_RATE_MAX` is 192 kHz). 37.8 kHz and other odd rates have no small factor; they stay silent and the screen shows their rate.
The screen shows the rate that plays, the raised one.

### One clock per rate

The ring always holds two 24-bit words a frame, left-justified; a 16-bit sample fills the top 16 bits, and mono goes to both channels. I2S1 always runs 24-bit words.
So a stream in another width or channel count at the same rate joins the one before it with no restart (`Sink::change`, `crates/playback`): no mute, no bit clock stop, no gap.
The cost is staging time: STAGED's 64 KiB hold 186 ms of 16-bit 44.1 kHz stereo, where packed 16-bit frames held 371 ms. The engine keeps 20 ms staged, and a program reload at 192 kHz needs 38 ms; both sizes hold that.

### A change of rate

Before a change of rate the player marks where the stream ends (`Staging::end_here`), and the last 2 ms fade out in a straight line, so the stop starts from silence. Then `Output::start`:

1. mutes the DAC (`dac::mute`: PCM path signal control 0x090003 = 0x8F, soft ramp off and both mute bits), then stops and resets I2S1;
2. sets the DAC's rate and volume, and I2S1's clocks and word size, as stock's track start does;
3. zeroes the ring and closes the gate, so the DMA sends only silence, then starts the DMA and the bit clock at once;
4. after `SETTLE_MS` (4 ms) opens the gate and unmutes (0x8C, then 0xAC).

Stock waits 80 ms between the DMA and the bit clock (mod33 0x03088fe8). No document says what that guards, and the SDK's I2S start has no such wait.
After its clocks start the DAC needs its clock switch (150 us) and its interpolation filter filled with the silence sent, at most 39.5 frames, 1.23 ms at 32 kHz. 4 ms covers both with margin, and the DAC stays muted throughout.
A halt also mutes first. Power-off writes the same mute before stock's close.

### Pause, resume and skip

`crates/playback/src/output.rs` fades at the ring, so a key is heard as soon as the two halves there have played:

- A pause fades out over 40 ms (`FADE_MS`) and holds; a resume fades the same way back in. Pressed again half way, it turns round where it stands. The player goes on staging PCM while the pause fades (`Sink::fading`), since the queue holds only 20 ms.
- A skip, a seek or a stop fades out over what is queued, 20 ms of it at most (`SKIP_MS`), and drops any rest once silent. That time passes while the next track opens. What follows comes in over 2 ms, short so a track keeps its attack.
- A change of output gain keeps the 2 ms ramp both ways.

### Clicks and times

`tests/test_output.py` plays 1 kHz tones at -6 dBFS: three at 44.1 kHz (16-bit stereo, 24-bit stereo, 16-bit mono), then one at each rate from 8 to 192 kHz. It compares what the DAC plays (silence while muted) with an ideal: the tone fading out over 2 ms, silence, the next tone as given.

- Every tone plays word for word at its LRCK, raised where the table says.
- The three 44.1 kHz tones join without a clock or mute change.
- Every rate change runs mute, bit clock off, bit clock on, unmute. It takes 19 to 24 ms (median 21) from the last frame to the next tone's first. The worst click is -53.3 dBFS, at 88.2 to 96 kHz (target -50).
- `tests/test_latency.py`: a skip to a track in another program at another rate now takes 53 ms (122 before).

The emulation cannot show the analog click, the DAC's own clock lock, or whether its serial port needs more than 4 ms on hardware.

### Short tracks

The link keeps a record for each stream until core 0 has read its last byte, not only until core 1 ends it (`neo_link::MAX_STREAMS`, four), and core 1 decodes far ahead of the output: the PCM ring (64 KiB, 32 KiB for mp4 and wma) holds several 100 ms tracks at once.
Before unit 4n the player posted the next OPEN as soon as a track ended, and the fifth short track failed with `LinkError::Busy`.
Now a track that ends while every record is taken waits in `Stage::Following` until the oldest stream has played (`Link::can_follow`), then opens the next with `Flush::Keep` as before; the ring still holds the PCM of the tracks before it, so the output plays on and the join is the same.
`tests/test_short.py` plays twelve 100 ms tracks of five programs at five rates, twice, and checks the second run word for word: tracks of one program at one rate join as the dev image joined the ones it played (the measure counts one frame between), a reload adds nothing, and rate changes take 20 to 33 ms.

### Two register values

`POWER_UP` writes 0x090003 = 0xAC and 0x0B0000 = 0x1F, where stock's 73-pair table at 0x0306ddac lists 0xA8 and 0x1E, the datasheet's defaults.
Stock's executed init writes 0xAC and 0x1F (`tests/stock/dac_power_up.txt`). Only the routine at 0x03051718 reads the table, and nothing calls it.
0xAC adds PCM_AMUTEBEQA: the DAC's auto-mute acts only when both channels are silent, so one silent channel does not mute the other.
0x1F adds EXT_VCPFILT: VCP_FILT comes from the external supply that the amplifier enable brings up. The datasheet wants 8 ms after setting the bit; stock waits 80 ms.

### Gain and balance

Unit 4m's settings: `dac-gain low|high` and `balance N` in `/NEOCE.CFG`, Output gain and Balance at the end of Settings. A file without them plays at low gain, centred, as before.

- Output gain is stock's two values of analog output control 1 (0x080000): high is 0x31, OUT_FS 1.73 V with +1dB_EN, 2 Vrms with HV_EN set in 0x0B0000; low is 0x10, OUT_FS 01, which the CS43198 datasheet marks reserved (DS1156F2 7.5.1). Stock writes 0x10, so low stays 0x10; the CS43131's datasheet, for the same register, makes it 1 V.
- The datasheet allows OUT_FS and +1dB_EN to change only with PDN_HP set. `dac::GAIN_CHANGE` sets PDN_HP and waits 8 ms (the external VCP_FILT power-down, 4.3), writes the gain, and powers the outputs up as `POWER_UP` ends (the pop-free power-up, 5.6.1: 0x010010 = 0x99 and 0x080032 = 0x20, PDN_HP cleared, 12 ms for the turn-on, both back to 0).
- `Output::set_gain` fades the ring out over 2 ms and holds it (`Want::Mute`), waits 10 ms for it to play silence, mutes, runs the change, unmutes and lets the ring ramp back. The 28 ms run on the thread; the staged PCM waits meanwhile, so nothing runs dry. The power-up writes the low gain and a high one follows before any start.
- Balance is stock's: -12 to 12, each step trimming the two volume registers half a dB the opposite ways (`Balance::trim`), so the rows read the difference between the channels in dB. Channel A (0x090002) is taken as the left one; no hardware check confirms it. Near full volume the louder channel cannot rise, as with stock. Volume changes are allowed with the outputs on, and soft ramp stays on, so a step needs no mute.

`tests/test_quality.py` checks both on the emulated player: the registers after boot from the file, the change from the interface while a tone plays (silent from 2 ms before the mute to the unmute, PDN_HP 8 ms before the gain and 12 ms before the unmute), the file as written and a second boot. The emulation cannot hear the analog output, so whether the change pops is not measured.

## Equalizer

Unit 4g's EQ: a list of presets under a graph, and an editor. The screens are in `crates/ui` (`screens.rs` `eq_screens`, `ui.rs` `eq_input`), the device's side in `device/src/eq.rs`, the primitives in `crates/eq`.

### Primitives

- `neo_eq::points`: the 16 built-in presets as this project's own control points (frequency, dB), joined by monotone cubic interpolation in log frequency, and the five tone controls' raised-cosine weights (Bass 60 Hz, Low mid 250 Hz, Mid 1 kHz, Presence 4 kHz, Air 12 kHz), which sum to one at every frequency.
- `crates/eq/build.rs` fits each preset's 31 band gains by ridge least squares on the realised response, at 44.1, 48 and 96 kHz together, since the bands overlap and sampling the curve at the centres would overshoot. It fails the build if a preset realises a peak beyond 12 dB.
- `neo_eq::response`: the realised curve in integers, a closed form of each peaking band's magnitude, within 0.0028 dB of a float reference; `peak` for the automatic preamp; `graph` for the screens: 61 points across the plot and the 5 tone centres, in tenths of a dB, and the peak.
- `neo_eq::design`: `params` apart from the biquad. `Design::update` redesigns only the bands whose gain changed (or all on a rate change), and its result equals `Design::new`'s bit for bit (`crates/playback/tests/dsp.rs`). Every ISO band keeps its slot, an identity when flat.
- `neo_eq::presets::Bank`: 8 slots of the listener's own presets (a name of up to 24 bytes, 31 gains), automatic names ("Vocal edit", "Vocal edit 2", "Custom 1"), which row of the list a gain set is, and `edit`: the listener's own preset takes an edit, anything else makes a new one in the first free slot, and with every slot taken the edit stays the card's curve.
- `neo_eq::fixed`: the Q60 products and quotients by 32-bit multiplies and divides where the operands allow, equal to the i128 expressions bit for bit (`crates/eq/tests/fixed.rs`).

### Changing what plays without a click

Core 1 crossfades a change (`core1/runtime/eq.c`, ABI.md "EQ"): the old chain and a copy of its state run on beside the new one, which settles unheard for `eq_warm` frames, then takes over over 1,024 frames. A new curve (an audition, a preset chosen) settles 120 ms, an edit 12 ms. On a 1 kHz sine at -6 dBFS the output stays within -88.6 dBFS of an ideal crossfade for a preset change and within -51.2 dBFS for an edit on the host model (`crates/playback/tests/dsp.rs`); on the emulated device `tests/test_eq.py` measures -86.6 dBFS for Off to Bass boost and -92.7 dBFS for a 0.5 dB edit at 1 kHz.
A copy before a segment's first frame installs outright, and the state keeps the band count it ran with, so a reload does not settle it again.

While the EQ screens show, core 0 asks core 1 to run at most 4 ms ahead of the output (`out_lead`; core 1 keeps at least one 256-frame EQ block), not its whole PCM ring, so a change is heard after the DMA ring, the 20 ms staged and the settling: 44 to 48 ms for an edit in `tests/test_eq.py`.
The list plays the row under the cursor once the wheel has rested 100 ms (`AUDITION_REST_MS`): with the 120 ms settle and the pipeline, Off to Bass boost starts 262 ms after the detent. The design asked for 250 ms of rest; at 250 ms the audition would start about 410 ms after the detent, past the 300 ms target.

### Where the work runs

Every frame of the EQ screens runs the "eq" overlay, which stays in the window while they show (nothing else loads one then but a new track's lyrics). `Screens::prepare`, before the app state, computes the graph for the row under the cursor or for what plays, only when its gains or the rate changed; the frame's scene code runs inside the same overlay ("Overlays"). An edit runs in the overlay too, then `design_eq` redesigns the one band in the overlay from the last design, kept in a static (`DESIGNED`), outside the engine lock.
What plays is matched to a preset only when a screen names it (Settings or the EQ screens), so a boot loads no overlay for it.

### Crossfeed

Settings, Crossfeed: Off, Light, Medium and Strong, `crossfeed` in `/NEOCE.CFG`, off by default. Headphones give each ear only its own channel; a crossfeed gives it some of the other's low frequencies too, a little late, as speakers do.

- Core 1 runs it after the EQ and ahead of the limiter (ABI.md "Crossfeed"; the model is `neo_playback::dsp::Crossfeed`). It takes a share of the side signal, low-passed at 700 Hz, off the left channel and puts it on the right. The sum of the channels does not change, so a voice in the middle keeps its level and tone, and mono passes as given.
- At low frequencies the other ear hears a channel 9.5, 6 or 4.5 dB under its own ear, 0.33 ms late at 200 Hz. At 8 kHz it is 30 dB under at Strong.
- It costs about 35 instructions a frame and one word more in the core-0 block. With it on and the EQ off the limiter and the dither run too, so `Player::filter_cost` counts both when the clocks are picked, as it does for ReplayGain alone.
- A change moves the strength 1/1024 a frame. What core 1 has decoded ahead plays first, so it is heard within about 370 ms.
- A USB DAC session does not cross: its filter runs on core 0.

`crates/playback/tests/crossfeed.rs` measures the levels and the delay, `tests/e2e.rs` compares core 1 with the model with the EQ on and off, and `tests/test_quality.py` does on the emulated player at 96 kHz, then switches it off while playing and finds the file's own bits again.

### Limiter and dither

Unit 4m. After the EQ and ReplayGain, core 1 runs a look-ahead peak limiter, then rounds to the stream's depth with TPDF dither (`core1/runtime/limit.c`, ABI.md "Limiter"; the model is `neo_playback::dsp::Limiter`). Before, the cascade saturated at full scale, a hard clip.

- The line is 2 ms (`rate / 500` frames), capped at 256 frames (1.33 ms at 192 kHz) since a flush must fit one EQ block and the PCM ring's least room; the mp4 program, short of RAM, holds 128 (1.33 ms at 96 kHz), and wma 96 (2 ms at 48 kHz).
- The gain falls in a straight line, reaching the ceiling's ratio before the peak leaves the line, so the output never passes the ceiling and never clips. It holds for the line's length, then rises with a time constant of about 43 ms at every rate; at 48 kHz it is within 0.1 dB 178 ms after a +12 dB burst and back at unity after 576 ms (`crates/playback/tests/limiter.rs`).
- The ceiling is one LSB of the output depth under full scale, which leaves the dither its LSB: no sample reaches full scale.
- The dither is the sum of two uniform values of one LSB from xorshift32, a draw per sample, so the error's mean is zero and its variance a quarter of an LSB squared at every fraction, and left and right do not correlate.
- A stream that never reaches the ceiling keeps unity gain and passes the line as it came, dithered. With the EQ, ReplayGain and the preamp all off nothing runs, neither the limiter nor the dither, and the PCM passes as given; a limiter still recovering runs on until its gain is back at unity, then flushes its line.
- The line delays the output by its length, and core 1 flushes it at each stream's end, so every frame comes out and a stream's length is unchanged.

The dither is at the stream's depth: core 1's PCM ring carries the stream's own 16 or 24 bits, and core 0 widens to 24-bit I2S words. A 16-bit stream with processing is dithered at the 16-bit LSB, not the 24-bit one; widening its output to 24 bits would change the ABI and the link's format, and the screen's depth.

On the emulated device (`tests/test_quality.py`), +12 dB on a full-scale 192 kHz 24-bit sine plays every word equal to the model, peak 8,388,604 of 8,388,607 and no sample at full scale, and the limiter costs 43.6 instructions a sample over the whole stream, counted from boot: 3.49 % of core 1 at 480 MHz (target 5 %). Its loop is built at O3, which gives GCC a loop for each depth and channel count. On a bench of `limit.c` under Unicorn at 192 kHz stereo 24-bit, the worst block of 1,024 frames, where every frame is a new peak, takes 55 instructions a sample (4.4 %) at O3 and 66 (5.3 %) at -Os. O3 costs each program 1,236 bytes of code; the mp4 program keeps -Os (`limit-small.o`, `SMALL_LIM_PROGRAMS` in `core1/Makefile`), since it would have 352 bytes of its 128 KiB code window left, and AAC plays at most 96 kHz, where the -Os worst case is about 2.7 %.

### Storage

`/NEOCE.CFG` keeps the curve as before (`eq`, `eq-gains`, `eq-preamp`), so an older file sounds the same, plus `eq-preset NAME` (what the list shows as playing) and `eq-custom-N NAME: 31 gains` for N from 1 to 8. A gain set that matches no preset shows as "Card EQ". A new settings file is 4 KiB (`MAX_BYTES`), which holds 8 presets with long names; the text is written from a 4 KiB static (`CFG_TEXT`), and rewritten only when its hash changed. The device reads the file into its settings in place (`Settings::read`): a `Settings` by value cost the mount 1.7 KB of the thread's stack.

## Lessons

These come from the reverse engineering, from NeoPod and from building this firmware.

- **`.data` holds only the entry vector.** Module 1 copies the data segment and nothing else initialises RAM, so a global with a nonzero start value would read garbage. `neo.ld` fails the link instead. Source: NeoPod `platform/device/board/echo_device.ld` and its `docs/architecture.md` image rules.
- **Stock starts from the data vector, not the code vector table.** Stock's entry vector holds SP `0x03004000` and reset `0x030556b1`. That routine quiets SysTick and the NVIC, zeroes `.bss` and sets VTOR. Only then does it load SP and PC from the code table, whose `0x03061f8b` is the main routine. Source: module 0 disassembly, `0x030556b0` to `0x03055724`.
- **The stack lives below the data segment.** SP `0x03004000` grows down into `0x03000000` to `0x03004000`, the bottom of SYSRAM0 ([rknanod_trm.md](ref/analysis/rknanod_trm.md), Table 12-1). No module record in DP3_V137 loads anything there.
- **Neo jack detection needs pull register bit 1.** The 3.5 mm detect input is GPIO0.13, and NeoPod sets its pull register bit to 1 on every boot. Bit 0 left the unplugged signal unstable and caused repeated pause and resume. NeoPod debounces removal for 150 ms and insertion for 1.2 s. Source: NeoPod `CHANGELOG.md`, v1.7.4 to v1.8.0.
- **Load decoder programs from internal storage.** NeoPod reads its four core 1 programs and its rescan overlay from `/.echo/` on the SD card (`platform/device/board/core1.c`, `overlay.c`). Without those card files it cannot decode. Stock loads its decoders from the firmware image ([core1_loader_protocol.md](ref/analysis/core1_loader_protocol.md)), and this firmware will too.
- **Stock reloads the decoder on every track.** It copies the program again and resets core 1 on each codec open, even for the same codec ([core1_loader_protocol.md](ref/analysis/core1_loader_protocol.md) section 0). Gapless playback needs the program to stay resident between tracks of one format.
- **Integer widths must not follow the host.** NeoPod's host build fails `-Werror=conversion` on Linux, where `long` is 64 bits, because it is developed on Windows, where `long` is 32 bits ([source_firmware.md](ref/research/source_firmware.md) section 1). In Rust, `usize` is 64 bits in host tests and 32 bits on the device. Code in `crates/core` uses fixed-width types for every value it stores or compares.
- **Pin the compiler.** NeoPod v1.8.2 builds deterministically with one compiler, but GCC 10.3, 13.2 and 14.2 all miss its released image ([source_firmware.md](ref/research/source_firmware.md) section 1). `rust-toolchain.toml` pins Rust 1.97.0, `PINS.txt` pins the image hash, and CI rebuilds against it. The hash is the same across target directories and checkout paths.
- **The RKNanoD SDK is a reference only.** 412 of its 533 source files end "All rights reserved", and the upload has no licence file. None of its code may be copied into this GPL-3.0 firmware. Read it for registers, bit meanings and sequences, then write the code fresh ([source_firmware.md](ref/research/source_firmware.md) section 4).
- **The SDK's voltage switch pin is the Neo's charge input.** The SDK drives GPIO2A3 to switch the core voltage. On the Neo, GPIO2.3 is the charge-status input that stock board init reads ([neopod_xref.md](ref/analysis/neopod_xref.md) A1). Leave that switch out of any power code taken from the SDK.
- **Validate images with `validate_grown`.** `firmware_patch.validate` pins the V137 length `0xD00004` and the mirror at `0xC94000`. It therefore refuses a correct image with any other layout. `validate_grown` derives both values from the image (`ref/patches/framework/tools/validate_grown.py`), and `pack.py` runs it on every image.
- **Keep the audio ring in data RAM.** HIGH_RAM shares its SRAM with the code at `0x03050000`. With the ring there, NeoPod saw I2S underruns at 192 kHz while the screen was on (NeoPod `docs/architecture.md`, device playback).
- **A new image starts at the next power cycle.** A warm reboot does not work on this hardware (NeoPod `docs/architecture.md`, USB).
- **Unicorn 2.1.4 breaks IT blocks under memory hooks.** A load or store inside an IT block, at an address a memory hook covers, leaves the IT state live after the block. The next instructions then run as predicated, or a conditional branch faults as invalid. `test_boot.py` therefore models registers with `mmio_map` callbacks and hooks only memory where any access is already a fault.
- **Stock's reset helper waits 5 µs.** 0x0305261c ends in a 5 µs busy wait. The audio drivers use `clock::reset_settled`, which keeps it. Milestone 1's PWM reset predates this and skips the wait.
- **The index's fingerprint leaves out the files the image writes.** It hashes every entry's name, size and first cluster; writing `/NEOCE.IDX` or `/NEOCE.CFG` changes theirs, so with them in it every boot would find the index stale and build it again.
- **A sector of the FAT goes to every copy before the next is read.** The writer keeps one changed FAT sector in the volume's FAT cache; reading another one through the cache first would drop the change (`crates/fs/src/write.rs`, `fat_sector`).
- **Unicorn 2.1.4 rejects `yield` in M-profile mode.** `core::hint::spin_loop` emits `yield`, and `halt` uses it. A stop at `halt` under emulation therefore ends with an invalid-instruction error, not a spin; the guard's last loop is a plain branch, since the emulator now takes an invalid instruction as a HardFault.
- **Unicorn does not move xPSR's exception number on the model's exception entries.** `machine.py` enters exceptions itself, so it stacks the number of the exception it is in, as hardware does, for the guard to read.

## Web page

`docs/` is the project's web page. `crates/ui-web` compiles the simulator, and with it `crates/ui`, to WebAssembly, so the page runs the firmware's own drawing and key code.
The page feeds it keys and wheel steps, 60 times a second at most, and copies the panel's pixels to a canvas. The music in `docs/music.json` and the covers in `docs/covers.bin` are made up. There is no sound, and the bars of focus mode are computed from the clock.
`.github/workflows/pages.yml` builds `docs/player.wasm`, which git ignores, and `tools/web_check.mjs` drives it without a browser: it opens the shelf, makes a playlist and plays a song. A push to main publishes the page.
Build it with `cargo build --release --target wasm32-unknown-unknown -p neo-ui-web`, copy the result to `docs/player.wasm` and serve `docs/` with any static server.
