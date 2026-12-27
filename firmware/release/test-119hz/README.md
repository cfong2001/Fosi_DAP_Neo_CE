# Test image: the panel at 119 Hz

> **An experiment, never run on a player.** It is not the current image and not an update to it. Flash it only on a unit whose recovery you have already proven, as [Testing it on a player](../../README.md#testing-it-on-a-player) says.

This is the same firmware as `../neo.img` but for the screen:

- The panel controller (ST7789V) refreshes at 119 Hz instead of stock's 57 Hz: register C6 is 0x00 instead of 0x11. Its datasheet lists the rate; whether this panel shows a good picture at it is what the test is for.
- The interface may draw a frame every 8 ms instead of every 16. Small changes, such as the selection's glide, do; a frame that changes the whole screen takes up to about 14 ms and comes as often as it can.

`./build.sh --test-119hz` in `firmware/` builds it (`out/test-119hz.img`). Its SHA-256 is in `neo.img.sha256` and in [PINS.txt](../../PINS.txt), as `test-119hz/neo.img`. The emulated tests take it with the byte it sends to C6:

```sh
NEO_PANEL_C6=0x00 python3 tests/test_boot.py out/test-119hz.img
NEO_PANEL_C6=0x00 python3 tests/test_cover.py out/test-119hz.img target/test-119hz/thumbv7m-none-eabi/release/neo-device
```

## What to look for

- **Flicker**, most of all on dark grey grounds and at low brightness.
- **Wrong colours or contrast**: each row of pixels has half the time to charge, so greys may shift, the picture may look washed out, or lines may show.
- **Tearing or blur** in a list's glide and a page's slide, against `../neo.img`.
- **Warmth** near the screen after ten minutes with it on.
- **Battery**: the time or percentage used by an hour with the screen on, against `../neo.img`.
- **Sound**: any click or dropout while the screen moves.

If the picture is unreadable, the keys still work: hold Power for 2 seconds to switch off.

## Going back

Install [`../neo.img`](../neo.img) the same way. It sends stock's own value at every start, and nothing of this setting is kept in the panel or on the card.
