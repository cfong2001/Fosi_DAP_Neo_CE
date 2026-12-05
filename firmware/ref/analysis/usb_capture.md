# USB DAC mode: track display and recording to the card

Status: research, 2026-12-04, no code written. Both features need the USB audio "DAC mode", which the plan lists but the firmware does not build yet. Sources are cited inline; items marked "from memory" were not re-checked online.

## Answers in short

1. Showing title and artist while a computer plays: feasible only with a helper program on the computer. No standard USB path carries it. Cost is about 2.5 units of firmware work plus one helper per operating system.
2. Saving the stream to the card as a lossless file: feasible, with limits. WAV is the safe first format and FLAC fits on core 1. The file is lossless relative to what the computer sent, which equals the source file only in exclusive mode. It needs a change to the "only NEOCE.CFG and NEOCE.IDX" rule, and it does not work on exFAT cards.
3. Recommended: a separate DAC mode (UAC2 plus HID, no mass storage), a persistent "Record" option in it, WAV first, tracks split by helper events or by silence, FLAC later. Details are in "Recommended design".

## What the repo has today

- The USB driver offers mass storage only. VID:PID 0x071b:0x3203, polled, no USB interrupt, session runs in the `usb` overlay (`firmware/device/src/usb.rs`, PLAN.md at a790264, unit 5a). Emulated speeds: 5.54 MB/s read, 3.98 MB/s write.
- Stock's USB audio personality is a different device, 0x071a:0x3289 (`analysis/usb_audio.md`). It is UAC1, stereo, 16-bit, 48 kHz only, isochronous OUT endpoint 0x02 with 192-byte packets, plus a HID consumer-control interface with eight transport bits (play, pause, next, previous, volume, mute, stop, fast-forward). The 36 KiB ring and the volume Feature Unit are there. Nothing in it carries text.
- Free RAM is 14,272 bytes (PLAN.md at a790264, unit 5a). Module 0 has 2,848 bytes of code room left. Anything new lives in an overlay or in RAM that data and DAC modes free up (see "Hardware").
- The card writer (`crates/fs/src/write.rs`) writes root files on FAT16 and FAT32 only, each as a fresh chain swapped in by one directory sector (DESIGN.md "Card writes"). It cannot append, cannot make folders, and skips exFAT.

## Question 1: can the player show title and artist

### What the standards carry

- UAC 1.0 and 2.0 describe audio data and the controls on it (volume, mute, clock, terminals). The class scope excludes transport control and has no text or metadata field. Source: USB Audio Class 2.0 section 1.1, https://www.usb.org/sites/default/files/Audio2_with_Errata_and_ECN_through_Sep_14_2026.pdf. UAC1 is the same: Audio10.pdf at https://www.usb.org/document-library/usb-audio-devices-release-10-spec (from memory, same scope).
- The HID Consumer page (0x0C) holds buttons and levels: play, pause, scan next, volume. These flow from device to host. No usage there carries a track title that the OS fills in. Source: HID Usage Tables 1.7, section 15, https://www.usb.org/sites/default/files/hut1_7.pdf. The Auxiliary Display page (0x14, alphanumeric display) exists, but no desktop OS drives it from its media session (from memory; I found no OS documentation that does).
- MTP is a file and property protocol where the computer reads the device. It is not a push channel for "now playing", and a device cannot be in MTP and mass storage on the same interface set without the same card-sharing problem.
- OS media sessions hold the metadata, but only for software on the computer: Windows System Media Transport Controls, macOS Now Playing, Linux MPRIS. None forwards it to a USB audio device. Bluetooth AVRCP does forward it, which is why car stereos show titles; USB audio has no equivalent.

Answer: no standard path. A helper on the computer is the only way.

### What a helper needs on each OS

The helper reads the OS media session and writes a short text report to the player. Transport options, cheapest first:

- A HID interface with a vendor-defined top-level collection (usage page 0xFF00) and one output report of 64 bytes (UTF-8 title, artist, album, a track number, a state flag). HID needs no driver on Windows, macOS or Linux. The Consumer collection stays separate so the OS keeps the media keys. Keep this collection out of the same top-level collection as media keys, since the OS HID stack claims those.
- A vendor-specific interface with bulk endpoints. It gives more room (cover art) but needs WinUSB on Windows (a Microsoft OS 1.0 or 2.0 descriptor makes it automatic), and libusb on macOS and Linux.

Per OS:

- Windows: `GlobalSystemMediaTransportControlsSessionManager` (Windows 10 1809 and later) lists sessions; `TryGetMediaPropertiesAsync` returns title, artist and album, and events fire on change. Source: https://learn.microsoft.com/en-us/uwp/api/windows.media.control.globalsystemmediatransportcontrolssessionmanager. Any app that has integrated with SMTC shows up (browsers, Spotify, foobar2000 and MusicBee with plugins, VLC). Apps that do not integrate show nothing. Output to the player: `HidD_SetOutputReport` or `WriteFile` on the HID handle. A packaged helper needs the `globalMediaControl` capability when distributed as an MSIX; an unpackaged desktop app can call it.
- macOS: `MPNowPlayingInfoCenter` only lets an app publish its own info; it cannot read others (https://developer.apple.com/documentation/mediaplayer/mpnowplayinginfocenter). Reading what other apps play needs the private `MediaRemote` framework. Reports say Apple restricted it to Apple-signed processes in macOS 15.4, which breaks the obvious helper (from memory; verify before relying on it). Fallbacks: AppleScript or ScriptingBridge for Music and Spotify, one app at a time, or a helper that is itself the player. Output: IOKit `IOHIDDeviceSetReport` from a user-space tool, with possible Input Monitoring prompts.
- Linux: MPRIS over D-Bus, property `Metadata` with `xesam:title`, `xesam:artist`, `xesam:album`. Source: https://specifications.freedesktop.org/mpris-spec/latest/ (from memory for the key names). Most players implement it. Output: `hidraw` write, which needs a udev rule for access.

Effort: three small helpers (each roughly 200 to 400 lines) in their own repository with their own signing and packaging. Windows covers the most apps; macOS is the least certain. Because the helper is a separate program, it belongs outside the firmware repo's GPL image but under the same licence in practice. Tell the user that a title will be missing whenever the playing app does not publish to the OS.

Firmware side for display: a HID output report handler, a title/artist/album store of about 200 bytes, and a DAC mode screen that draws it (the Now Playing layout can be reused). About 2.5 units.

## Question 2: save the stream to the card

### Is the stream bit-perfect

Not by default. What arrives is what the OS mixer produced.

- Windows shared mode: the engine mixes all apps in one format and plays the mix. The app must use the engine's mix format. Exclusive mode removes the engine and lets the app choose any format the device supports, but it silences other apps. Source: https://learn.microsoft.com/en-us/windows/win32/coreaudio/user-mode-audio-components and https://learn.microsoft.com/en-us/windows/win32/coreaudio/exclusive-mode-streams. The mixer resamples a 44.1 kHz file to a 48 kHz mix format, converts to float and back, and applies per-app and system volume.
- macOS: Core Audio mixes in 32-bit float at the device's current rate, and a player gets a different rate only if it changes it. Hog mode (`kAudioDevicePropertyHogMode`) gives one app exclusive access (from memory).
- Linux: PipeWire and PulseAudio resample to a graph rate unless the player opens an ALSA `hw:` device or the graph rate is forced (from memory).
- Volume: if the device exposes a Feature Unit volume, the OS sends the level to the device and leaves samples alone. The stock descriptor does expose it. Keep that in DAC mode so the host never scales the data, and apply the volume only to the DAC path, never to the recording tap.

Consequence for the word "lossless": the saved file is a lossless copy of the PCM the player received, not guaranteed identical to the source file. It equals the source only when the host uses exclusive or hog mode (or ASIO, or an `hw:` device) at the file's rate and depth, with no DSP. The player cannot detect resampling. Label the feature "Record (as received)" and write the received rate and depth into the header. State this on the setting's help line. One check is possible: if the low bits of a 24-bit stream are always zero, the source was 16-bit, and FLAC's wasted-bits field stores that for free.

### Rates, formats and the descriptor

- Full-speed isochronous carries at most 1,023 bytes a frame. 96 kHz, 24-bit, stereo is 576 B/ms and fits; 192 kHz, 24-bit, stereo is 1,152 B/ms and does not. High speed is needed above 96 kHz, which means UAC2 (UAC1 has only 3-byte frequency fields in a different layout and Windows' in-box UAC2 driver exists since Windows 10 1703; from memory). The controller is high speed already.
- Data rate at the player: 44.1/16 = 176 KB/s, 96/24 = 576 KB/s, 192/24 = 1.152 MB/s. Stereo only.
- UAC2 high speed means 8,000 iso packets a second. The session is polled with no interrupt today; at 205.7 MHz that is 25,700 cycles a packet, workable with a tight poll but it competes with SD writes. The DesignWare core has DMA mode, which stock never enabled (PLAN.md at a790264, Wave 3 note); using it is a risk to measure.
- The record tap needs no feedback endpoint. If the DAC plays the same stream, the player's own crystal clocks I2S, so use an asynchronous endpoint with an explicit feedback endpoint, or adaptive with a sample-rate converter. This is part of the DAC mode work, not of recording.

### Does the hardware keep up

SD write speed: the emulated path measured 3.98 MB/s through the mass storage engine; the card model runs a 4-bit bus at 48 MHz (PLAN.md at a790264, unit 4k note). A real Class 10 card sustains 10 MB/s or more sequentially, but a flash card stalls 100 to 500 ms during internal garbage collection (from memory, typical; measure on the owner's card).

| Stream | Bytes a second | Share of 3.98 MB/s | WAV an hour | FLAC an hour (about 55 %) |
| --- | --- | --- | --- | --- |
| 44.1 kHz, 16-bit | 176 KB | 4 % | 635 MB | 350 MB |
| 96 kHz, 24-bit | 576 KB | 14 % | 2.07 GB | 1.1 GB |
| 192 kHz, 24-bit | 1.152 MB | 29 % | 4.15 GB | 2.3 GB |

Rate is not the problem; stalls are. Buffer needed to ride out a 500 ms stall: 88 KB at 44.1/16, 288 KB at 96/24, 576 KB at 192/24. Free RAM is 14 KB, so the buffer must come from RAM that is idle in DAC mode: the 128 KiB core 1 code window, the cover and work areas, and HIGH_RAM. The chip has 960 KiB of SRAM in total (`analysis/platform_architecture.md`), and DAC mode stops library, covers, lyrics and decoders. A 576 KB buffer is unproven; plan for 256 KiB (about 220 ms at 192/24, 1.4 s at 44.1/16) and measure real stalls first.

FLAC on core 1 (480 MHz, no FPU, Cortex-M class per `llvm-objdump --mcpu=cortex-m3`). 192 kHz stereo is 384,000 samples a second. My estimates, not measurements:

| Encoder setting | Instructions a sample | Load at 384 k samples/s | Core 1 share |
| --- | --- | --- | --- |
| Fixed predictors 0 to 4, Rice | 30 to 60 | 12 to 23 M/s | 2.4 to 4.8 % |
| LPC order 8, 24-bit, 64-bit accumulate | 150 to 250 | 58 to 96 M/s | 12 to 20 % |
| LPC order 12, a few window tries | 300 to 450 | 115 to 173 M/s | 24 to 36 % |

For scale, the repo's own limiter costs 43.6 instructions a sample (DESIGN.md). So FLAC fits at 192/24 with LPC order 8 and leaves room for the DAC path's EQ if wanted. Real cost: a new core 1 program (encoder code in the 128 KiB window, a frame buffer of 4,096 samples a channel, about 50 KB of work RAM at 24-bit), and a mailbox path from core 0 to hand it PCM. libFLAC is BSD-3 and already the project's decoder, so licensing is clean. WAV is the realistic first format: zero encode cost, trivial to write, the card writes 29 % of the measured rate at the worst case. FLAC halves card space and writes, and recovers better after a cut (see below).

### Can the card stay a mass storage disk while recording

No. Two writers, the host's FAT driver and the firmware, would both change the FAT, directory and free count with caches the other cannot see. The host caches the file system and the project's whole safety argument assumes a single writer (DESIGN.md "Why a power cut leaves a volume fsck accepts"). The current session already closes the card on the player side during mass storage for this reason.

Composite device shape: the DAC mode device has UAC2 (control interface, one streaming interface with alternate 0 and alternates for each rate and depth), a HID interface with the Consumer collection (media keys, device to host) and a vendor collection (metadata, host to device). It has no mass storage interface. Data mode stays the current single-function mass storage device. Choice happens at connect time, since changing the configuration of one VID:PID is cached by Windows. Stock already uses two personalities with different IDs (0x071a:0x3289 for audio, 0x071b:0x3203 for storage). A third option is to add a mass storage interface that answers "medium not present" while recording and raises a unit attention on finish; this lets one device do both without re-enumeration, but Windows may show an empty drive letter and any host that cached the volume risks writing it. I do not recommend it.

### Unplug and power loss

- Normal stop (cable out or stream ends): flush the buffer, close the file, update the directory entry. Cost: the last write must finish in well under a second, fine.
- Battery present: a cable pull does not cut power; the player has a battery, so unplug is a clean stop. Power loss happens only on an empty or absent battery while the cable is the only supply.
- Power loss: with the current writer style (new chain, one directory swap at the end) a cut loses the whole take, and fsck sees lost clusters. A recorder must instead checkpoint: write data clusters, then link them in the FAT, then update the directory size, every 2 s or so. Cost is 3 to 4 sector writes per checkpoint, under 1 % of the budget. After a cut, the file holds everything up to the last checkpoint: at most 2 s lost, plus the cluster in flight.
- WAV after a cut: if the header size says zero or 0xFFFFFFFF, ffmpeg and many players cope; others reject the file. FLAC is stream-oriented: STREAMINFO may say total samples zero (unknown), frames are self-synchronising, and any decoder plays up to the cut (RFC 9639, https://www.rfc-editor.org/rfc/rfc9639.html, from memory for the unknown-length rule). This favours FLAC for robustness.
- The existing argument that "a 512-byte block is written whole or not at all" still applies and is not guaranteed by the SD spec.

## Splitting into tracks and naming

- With a helper: it reports track changes with title, artist and album. The player starts a new file at each change. Names: `Artist - Title.flac`, with illegal FAT characters stripped, 8.3 short names generated, long names need the writer to produce LFN entries (it creates `NEOCE.CFG` and `NEOCE.IDX`, which fit 8.3; LFN creation is new work). Skew is a problem: the OS reports a change tens to hundreds of milliseconds away from the audio, and the player's buffering adds more. Cuts are not sample exact. Use the helper event as a hint and snap to the nearest silence within about 2 s.
- Without a helper: split on silence, and otherwise number the files `REC0001.WAV`. Rules: a gap of at least 1.5 s below -80 dBFS (not exactly zero, since mixers add dither), hysteresis so quiet intros and classical rests do not split, and a hard split when the host switches the alternate setting or the rate (the stream really stops and restarts, which happens at album boundaries with different rates). Windows shared mode keeps sending silence when paused, so a pause becomes a gap and a split.
- Gapless albums and live albums have no gap. They record as one long file. With a helper the player can write a `.cue` sheet of approximate offsets. Without one, tell the user the album is one file.
- Trim: discard a trailing silence run over 300 ms and the leading run, so numbered files do not start with seconds of nothing.
- Folder: a `/RECORD` folder is cleaner, but the writer only handles root files. Start in the root, or add folder creation (extra unit).

## Conflict with the write rule

PLAN.md (at a790264) and DESIGN.md state that the firmware writes only `/NEOCE.CFG` and `/NEOCE.IDX` ("Card writes"), and that the `read-only` feature compiles every write out. Recording breaks both. The user must approve:

1. A third written file class: user-visible audio files, many, up to gigabytes, created in the root or a new folder.
2. A new writer operation: append with checkpoints. Today's writer never extends a chain in place.
3. Creating files only, never overwriting or deleting a user file; a name that exists gets the next number.
4. Recording only in DAC mode with the setting on, and the `read-only` build compiling the recorder out (extend the symbol check in `tests/test_settings_write.py`).
5. exFAT cards: not written at all (the writer is FAT16 and FAT32 only). Cards over 32 GB usually ship as exFAT, so many users get "Record unavailable: card is exFAT". Say so on screen. Writing exFAT needs a bitmap and a checksum chain, roughly two more units, and a policy decision on that.
6. A reformat is out of the question and is never offered.

## The setting

- Add `usb-record on|off` to `Settings` beside `jack_pause` (`crates/playback/src/settings.rs`: the struct near line 87, default near 237, `read` near 334, `write` near 480). The file is rewritten in place and never resized, so the line must fit in the current file; older files simply lack it and default to off. Unknown lines keep the default, so older firmware ignores it.
- UI: the Settings screen gets a "USB record" on/off row next to the other toggles (the DAC filter and balance rows use the `eq` overlay list route, `Ui::overlaid`). The USB screen (`neo_ui::screens::usb`, `UsbView` at `screens.rs:1889`) gets a mode line in DAC mode: `Recording`, the file name or number, elapsed time, bytes, and a warning such as "Not bit-perfect" when the rate is below the file's or the volume was not full (the player cannot know the latter; show only what it can know).
- The current USB overlay starts mass storage automatically on a bus reset. A DAC mode needs a way to pick: a Settings row "USB mode: Storage or DAC" persisted as `usb-mode`, then `usb-record` shown only under DAC. A runtime prompt on connect is the alternative and costs a screen.
- The settings file is written when entering a session, as in unit 5a. Keep that.

## Recommended design

1. Build UAC2 DAC mode first (separate device, UAC2, HID consumer, volume Feature Unit, async feedback). It is the base for both features and is already on the roadmap.
2. Add the persistent mode and record settings (`usb-mode`, `usb-record`).
3. Record as WAV first. Receive PCM in the iso loop, push into a 256 KiB ring in idle RAM, drain to the card in 32 KB clusters, checkpoint every 2 s. Reject exFAT and full cards cleanly.
4. Split by hard stream stops and silence; number files `REC0001.WAV`. Cap per file at 4 GiB minus 1.
5. Add the HID vendor report and the Windows helper, then Linux, then macOS, which gives names and exact splits.
6. Add the FLAC encoder as a core 1 program once the WAV path is solid. Fixed predictors first, LPC order 8 second.
7. Label the result "as received", not "lossless copy of your file".

### Size, in units of work (one unit is roughly one tested step like 4m or 5a)

| Item | Units |
| --- | --- |
| UAC2 DAC mode (descriptors, iso OUT, feedback, DAC feed), the base | 5 to 6 |
| Settings rows, USB mode screen, persistent keys | 1 |
| Metadata HID report and now-playing screen | 2.5 |
| Helpers for Windows, Linux, macOS (outside the firmware) | 1.5 each |
| Append writer with checkpoints, tests with fsck after every block | 3 |
| Record path: ring, silence split, naming, stop handling | 2 |
| exFAT write support (optional) | 2 |
| LFN creation for real names, folder support (optional) | 1.5 |
| FLAC encoder on core 1, mailbox, tests | 3 |

Recording alone, on top of DAC mode: about 6 units for WAV, 9 with FLAC. Track display alone: about 3.5 plus helpers.

### Risks

- Stalls in SD writes longer than the buffer drop audio; measure on the owner's cards before fixing the buffer size. Show "dropped audio" and mark the file.
- Polled 8,000 packets a second plus card writes on core 0 may miss packets; may need DMA mode or core 1 to take the iso loop. Iso has no retransmit; count frame-number gaps.
- Hosts that silently resample or scale make files that are not the source. Cannot be detected.
- Helper coverage: apps that do not publish to the OS media session show nothing; macOS access to others' metadata is uncertain after macOS 15.4.
- Metadata and audio timing skew means splits are approximate.
- Writer bugs lose recordings or corrupt the card. The mitigation is the existing per-block fsck harness extended to append.
- RAM for the buffer is unproven until the idle regions are mapped in DAC mode.
- Windows caches device configurations; a changed descriptor with the same IDs may need a new PID.
- Power: the session holds the top clock profile; record plus DAC plus encode raises battery or bus draw, not measured.
- Legal: recording what a computer plays is the user's own copy for personal use in many places but not all; leave the policy note to the user.
