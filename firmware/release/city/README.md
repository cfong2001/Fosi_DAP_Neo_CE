# The city, a choice of interface

> **This image has not run on a player yet.** Flash it only on a unit whose recovery you have already proven, as [Testing it on a player](../../README.md#testing-it-on-a-player) says.

This is the same firmware as `../neo.img` with Music as a map of a country. You choose it when you flash.

![The map, a city by genre, a song's building, and the White House](../../crates/ui-sim/review/city.png)

- **The map** holds three cities, and each has all your songs. In one they stand by genre, in one by artist, and in one by the month you added them. Your favourites and the lists you made are villages with a house for each song, so they grow as you add to them.
- **The wheel** moves to the next place, and **OK** goes closer: from the map to a city, to a neighborhood, to a song. OK on a song plays it. OK held goes back.
- **A song's building** takes its shape from the song's own file, so it is always the same one. It grows as you play the song. Its windows follow the music.
- **A tap of Power** shuffles your songs, one neighborhood after another. You fly to each song, and its building lights up as it plays. The wheel then skips a song, and another tap of Power opens Now Playing.
- **Five landmarks** hold the settings: the White House, the Concert hall, the Radio mast, the Clock tower and the Library. OK goes in, the wheel moves from room to room, and each room is one setting. The Library also has your artists, albums and genres as lists.
- **Each card has its own country.** New world in the White House makes another.

## Choosing a world

The first time you open Music, the player draws the map and keeps it on the card, in `/NEOCE.IDX`. It takes 13.5 MB. A card without that much free space shows Music as lists.

`/NEOCE.CFG` on the card can name a world, a line for each:

```
world 2026
warmth 20
rain -40
```

`world` is any number, and the same number gives the same country for the same songs. `world 0` is the card's own. `warmth` and `rain` go from -100 to 100, and change how much desert, forest or snow there is.

## What differs from the standard image

Albums, Find, Add and the player screen are as in [How you use it](../../../README.md#how-you-use-it), and so is the sound. Settings, favourites and play counts carry over. The first start after a change from one image to the other builds the index again.

The decoder's processor helps to draw the city when it has time. It may use more battery while the city shows. No one has measured how much.

`./build.sh --city` in `firmware/` builds it (`out/city.img`). Its SHA-256 is in `neo.img.sha256` and in [PINS.txt](../../PINS.txt), as `city/neo.img`. [`tests/test_city.py`](../../tests/test_city.py) runs it on the emulated player, and [`tests/test_city_formats.py`](../../tests/test_city_formats.py) plays every format in it. [The city](../../DESIGN.md#the-city) in DESIGN.md says how it works and how to add to it.

## Going back

Install [`../neo.img`](../neo.img) the same way.
