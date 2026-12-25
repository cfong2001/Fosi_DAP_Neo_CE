# Fosi DAP Neo CE

CE is unofficial, community-made replacement software for the Fosi Audio DAP Neo, a small music player with a click wheel.
It takes the place of the software Fosi ships, which this page calls stock.
It plays more formats without a gap between songs, finds your music by artist, album, song, genre or folder, and lets you make playlists on the player itself.

> **Not ready to install.** This version has run only in emulation, on a computer that imitates the player's chips. It has never run on a real player. The photos further down show an older build, which was different code. If you are not a developer, wait for a release: there is no beginner's method yet. If installing goes wrong, the player may not switch on. The way back is to write a full backup of the player over USB from a computer, and nobody has tried that after installing this version. Fosi Audio does not make or support it. Developers find the steps in [Testing it on a player](firmware/README.md#testing-it-on-a-player).

**Try it in your browser.** The [web page](https://cfong2001.github.io/Fosi_DAP_Neo_CE/) runs the player's own interface code, with made-up music and no sound. Turn the wheel with the mouse, a finger or the left and right arrow keys.

## How you use it

The wheel moves, OK acts and Vol+ and Vol- set the volume. A tap of Power changes the mode, and the same taps mean the same thing everywhere.

| Mode | How to get there | The wheel | OK | Vol+ and Vol- |
| --- | --- | --- | --- | --- |
| Play | Where you start | Moves, or sets the volume on Now Playing | Opens, or plays and pauses | Volume |
| Find | Tap Power once | Jumps by letter in a sorted list, or by a screenful in any other. Seeks in a song, or steps through its words | Done | Volume |
| Add | Tap Power twice, on a song or album | Moves | Puts it in, or takes it out | Choose where it goes |
| About | Tap Power a third time on Now Playing | Picks Up next or Album | Opens it | Volume |

In Find the screen says Find. In Add a panel says what OK will do, and where. About is headed Track info. Until you have tapped Power into one, a small line says what a tap does, and until Find has shown you a song's words, "Power: words" shows on a song that has them. After OK adds or takes out, the panel says so and another OK does nothing: for Play next and Up next until you turn the wheel or choose another, otherwise for a second and a half. Hold OK to leave a mode. A mode also ends after 25 seconds without a key, except the words of a song that is playing and About.

| To | Do this |
| --- | --- |
| Go back | Hold OK. Keep holding for Now Playing |
| Go Home | On Now Playing, hold OK for a second. "Keep holding: Home" shows; a turn of the wheel stops it |
| Skip a song | Hold Vol+ or Vol- |
| Play a song next, or after those waiting | Add, then choose Play next or Up next |
| See what plays next | About, then Up next. Or Up next on Home |
| Open the album of the song playing | About, then Album |
| See the lyrics | Find on Now Playing |
| Mark a favourite | Add, then choose Favourites |
| Make a playlist | Add on a song or album, press Vol+ until New playlist, then OK |
| Change a playlist | Open it and tap Power twice for Add. OK takes a song out. To put more in, choose the list in Add on any song |
| Delete a playlist made on the player | Open it, choose the last row and press OK twice. The songs stay on the card |
| Lock the keys in a pocket | Hold Power for a second and let go. Tap Power to open |
| Switch off | Hold Power for 2 seconds |

Settings, Shortcuts shows these on the player.

There are three versions, and you choose one when you install. The standard one, [`neo.img`](firmware/release/neo.img), shows albums as a grid of covers. The [album shelf](firmware/release/shelf/README.md) shows them as a row of spines that you turn through. [The city](firmware/release/city/README.md) makes Music a map, where each song is a building that grows as you play it, and the settings are the buildings of its capital. All else is the same.

## What it gives you over stock

| | Stock V137 | CE |
| --- | --- | --- |
| Library | Lists file names, and case and accents split the sort | Browses by artist, album, genre or folder. Shows title tags, with the file name as a fallback. Sorts in natural order, so `Disc 2` comes before `Disc 10`. Holds up to 65,534 tracks |
| Playlists | No `.m3u` support | Eight you make on the player, `.m3u` and `.m3u8` files from the card, and Favourites, Recently added and Most played |
| Between songs | A gap of up to about 0.3 s | No gap, even from one format to another |
| Starting a song | Waits 80 ms for the DAC to power up | Starts without that wait |
| Formats | No Opus | FLAC, WAV, ALAC, APE, DSD, MP3, AAC and HE-AAC, Ogg Vorbis, Opus and WMA, from 8 to 192 kHz |
| Sound | No levelling between songs | 31-band equalizer with 16 curves and 8 of your own, ReplayGain to level songs, and crossfeed for headphones. With all of them off, the music reaches the DAC unchanged |
| Ogg Vorbis sound | About 40 dB signal-to-noise | 85 dB or more |
| Text | Letters with jagged edges | Smooth letters. Cyrillic and Chinese, Japanese and Korean names draw |
| Clock | No clock on V137 | The clock chip sets the status bar's time. Settings sets the date, the time and 12 or 24-hour time |

CE also adds these, which stock V137 lacks:

- **Resume.** At power-on the last track starts where you left it, with the same volume, EQ and queue.
- **Covers and colour.** The player takes its colour from the cover. Focus mode puts the controls away and shows the spectrum of the sound.
- **A lock screen with the track.** It shows the title, artist and elapsed time. OK and the volume keys still work, and a pocket cannot turn the wheel.
- **A self-check.** Settings, Self-check reads the hardware and shows one code to send with a fault report.
- **Care with your card.** It writes only its own two files, and a power cut leaves a card a computer can still read.

Stock also has features CE does not have yet: the e-book reader and 21 menu languages. CE has a USB DAC mode, which has not been tested on hardware. CE keeps stock's Bluetooth, USB disk mode and `.lrc` lyrics, rewritten.

## Screens

![Now Playing in two cover colours, synced lyrics, the lock screen, the library, the music list, the EQ editor and the self-check](firmware/crates/ui-sim/review/readme.png)

The panels are the simulator's goldens at 2x. [Every screen](firmware/crates/ui-sim/goldens)

![Six looping panels: the cover growing from Home into the player, pages sliding and lists gliding, a skip with its cover and colours, focus mode with its spectrum, the lock screen dropping in, and seeking in Find](firmware/crates/ui-sim/review/motion.webp)

The clips run the player's own interface code on a computer. There is no sound, so the spectrum here is made up.

These photos show the Neo running the earlier binary-patch build:

<img width="400" alt="The DAP Neo running the earlier CE build, front" src="https://github.com/user-attachments/assets/ace329eb-5f2d-4ff1-ab70-3687fd7c0e25" />
<img width="400" alt="The DAP Neo running the earlier CE build, second view" src="https://github.com/user-attachments/assets/50edbfa9-f8a5-46ea-8dc8-c997382609b5" />

## Open source

The firmware is GPL-3.0-or-later. Every line that runs on the player is in this repository, so anyone can check that a published image comes from this source. The one input that is not open is Fosi's own V137 image, whose boot code, installer and resources are copied unchanged. Fosi Audio and Rockchip own it.

To build, test or change the firmware, start at [firmware/README.md](firmware/README.md).

## Credits

This project is not affiliated with Fosi Audio. Stock firmware remains Fosi Audio and Rockchip property. NeoPod by danielNZ27 is the prior modification work for this device. The decoder libraries and their licences are listed under [Libraries](firmware/README.md#libraries).

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
