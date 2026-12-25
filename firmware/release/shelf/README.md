# The album shelf, a choice of interface

> **This image has not run on a player yet.** Flash it only on a unit whose recovery you have already proven, as [Testing it on a player](../../README.md#testing-it-on-a-player) says.

This is the same firmware as `../neo.img` with another way through the albums. You choose it when you flash.

![The shelf at two albums, the shelf as it runs, and an album's page](../../crates/ui-sim/review/shelf.png)

- **Music, Albums** is a shelf. Each album stands as a spine cut from its own cover, and the one in the middle turns to show the whole cover. The page takes its colour from that cover.
- **The wheel** moves an album at a time, and three a detent when you turn it fast. The shelf closes up while it runs.
- **Find** closes the shelf into spines. Each step of the wheel jumps a letter, and the letters stand where they start.
- **OK** opens the album: its cover moves to the corner and its songs come up below. OK held closes it again. The modes are in [How you use it](../../../README.md#how-you-use-it).

Everything else, sound included, is the same in both images. Settings, favourites and play counts carry over.
Each image keeps its own form of the covers in `/NEOCE.IDX`, so the first start after a change from one to the other builds the index again, and each cover is made once more when its album is first on screen.

`./build.sh --shelf` in `firmware/` builds it (`out/shelf.img`). Its SHA-256 is in `neo.img.sha256` and in [PINS.txt](../../PINS.txt), as `shelf/neo.img`. [`tests/test_shelf.py`](../../tests/test_shelf.py) runs it on the emulated player.

## Going back

Install [`../neo.img`](../neo.img) the same way.
