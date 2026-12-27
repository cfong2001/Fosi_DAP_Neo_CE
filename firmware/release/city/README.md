# The city, a choice of interface

> **This image has not run on a player yet.** Flash it only on a unit whose recovery you have already proven, as [Testing it on a player](../../README.md#testing-it-on-a-player) says.

This is the same firmware as `../neo.img` with Music as a map of a country. You choose it when you flash: use the `neo.img` in this folder instead of the other one, and follow [the same steps](../../README.md#testing-it-on-a-player).

![The map, a neighborhood with dots round it, a song's building, the capital, and the building of the DAC filter](../../crates/ui-sim/review/city.png)

- **The map** holds three cities, and each has all your songs. In one they stand by genre, in one by artist, and in one by the month you added them. Your favourites and the lists you made are villages with a house for each song, so they grow as you add to them.
- **Streets** are not a grid. Each city has avenues, side streets and corners of its own, and every song has its own building on one of them.
- **The wheel** moves to the next place, and **OK** goes closer: from the map to a city, to a neighborhood, to a song. OK on a song plays it. OK held goes back.
- **A song's building** takes its shape from the song's own file, so it is always the same one. It grows as you play the song. While music plays the buildings jump with it, bass near the song and treble further out.
- **A tap of Power** shuffles your songs, one neighborhood after another. You fly to each song, and its building lights up as it plays. The wheel then skips a song, and another tap of Power opens Now Playing. To shuffle again, pause, hold OK to go back and tap Power, or choose Shuffle all in the Library's Music. The songs in Up next stay there and play first.
- **The settings are a capital.** Each setting has its own building, and the building shows how it is set: a brighter screen puts up more wind turbines, the equalizer is the pipes of a concert hall, and the menu's background changes the stone of the Capitol's dome. OK goes in, the wheel moves from building to building, and OK changes the setting. The Library, a building of its own, has your songs, artists, albums and genres as lists.
- **Each card has its own country.** New world in the White House makes another.

| Key | While you choose | At the song that plays |
| --- | --- | --- |
| Turn | The next place | Skips to the next song, or to the one before |
| OK | Goes closer. On a song it plays it. In the capital it changes the setting, or opens its screen | Pauses, and plays on |
| Hold OK for half a second | Back. From the map it goes to Home, where Music returns to the map | Back to choosing, while the song plays on |
| Tap Power | Shuffles. While a song plays it takes you to that song instead | Opens Now Playing. While paused it shuffles |
| Vol+ and Vol- | Volume | Volume |

**What you see.** In the first city the colours are genres, and in the others letters or months. The words are in the sky, always at the same height: the name of the place you are at, how many songs it has, and which one of how many it is. Other places near it have their names alone. Over a neighborhood, dots on the ground go round it, so you see where it ends. Under a song's title are its artist and album, and "Playing now" if it is the one that plays. The brightest building, which is also half as high again, is the song you choose or the one that plays. While you choose, songs you heard before have lamps in their windows and are no brighter than the others. A paused song says "Paused", and the city is darker. The time and the battery are at the top. While you listen, the line at the bottom of the screen shows how far the song is. Coloured beams stand on the next song and on your favourites, white ones on the songs you choose from. White dots arch from each song you have heard to the one after it, unless the two stand close together.

**To find a song by its name,** go into the Library and open Songs by name. A tap of Power there is Find, and the wheel jumps by letter.

**The map is ready** a few seconds after the first start: about 2 seconds for 600 songs on the emulated player.

**To add a song to a list,** play it, tap Power for Now Playing, and tap Power twice more for Add. Among lists and on Now Playing every key does what it does in the standard image.

## When it starts

The screen starts black with one point of light, which bursts into coloured gas and stars. The player flies through them, past its own name and some planets, and down through the clouds of one to your map. This takes 11 seconds, and any key but Vol+ and Vol- ends it. The first time it also builds the map on the way. If you turn Animations off in Settings, the player starts on the map without the flight.

## Choosing a world

The first time it starts, the player draws the map and keeps it on the card, in `/NEOCE.IDX`. It takes 13.5 MB. A card without that much free space starts at Home and shows Music as lists.

`/NEOCE.CFG` on the card can name a world, a line for each:

```
world 2026
warmth 20
rain -40
```

`world` is any number, and the same number gives the same country for the same songs. `world 0` is the card's own. `warmth` and `rain` go from -100 to 100, and change how much desert, forest or snow there is.

## What differs from the standard image

The player starts on the map. Hold OK for Home.

Albums, Find, Add and the player screen are as in [How you use it](../../../README.md#how-you-use-it), and so is the sound. Settings, favourites and play counts carry over. The first start after a change from one image to the other builds the index again.

## How smooth it is

These numbers come from an emulated player. No one has measured a real one, and it may be slower.

- **Most formats** have about 50 frames a second in the strictest estimate, and 60 in the kindest. The screen itself shows 58.
- **WMA and HE-AAC** have about 30 in the strictest. The processor that decodes also helps to draw, and these two leave it no memory for that. Each frame then draws every other column of the picture, so edges can look like a comb while the view moves. A still view is sharp.
- **A new song** holds the picture for one longer frame, up to a seventh of a second in the strictest estimate.
- **Sound comes first.** The decoder draws only when it has decoded far enough ahead. No format had a gap in its sound in the emulated tests.
- **Battery.** Nothing is drawn while the screen is off. With the city on the screen the player may use more than on another screen, and no one has measured how much.

`./build.sh --city` in `firmware/` builds it (`out/city.img`). Its SHA-256 is in `neo.img.sha256` and in [PINS.txt](../../PINS.txt), as `city/neo.img`. [`tests/test_city.py`](../../tests/test_city.py) runs it on the emulated player, and [`tests/test_city_formats.py`](../../tests/test_city_formats.py) plays every format in it. [The city](../../DESIGN.md#the-city) in DESIGN.md says how it works and how to add to it.

## Going back

Install [`../neo.img`](../neo.img) with [the same steps](../../README.md#testing-it-on-a-player).
