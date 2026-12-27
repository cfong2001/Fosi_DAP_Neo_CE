// Drives docs/player.wasm as the page does, without a browser: a shelf of
// the page's music, a playlist made on it, a song played. Run from anywhere:
//   node firmware/tools/web_check.mjs
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

const docs = new URL('../../docs/', import.meta.url);
const albums = JSON.parse(readFileSync(new URL('music.json', docs)));
const art = readFileSync(new URL('covers.bin', docs));
const {instance: {exports: x}} = await WebAssembly.instantiate(readFileSync(new URL('player.wasm', docs)), {});

const give = bytes => {
  const to = x.buffer(bytes.length);
  new Uint8Array(x.memory.buffer, to, bytes.length).set(bytes);
};
const say = line => { give(new TextEncoder().encode(line)); assert(x.line(), line); };

let from = 0;
for (const [artist, album, size, tracks] of albums) {
  give(art.subarray(from, from += size));
  const cover = x.cover();
  assert(cover >= 0, `the cover of ${album} does not decode`);
  tracks.forEach(([title, seconds], i) => {
    give(new TextEncoder().encode([`${artist}/${album}/${i}.flac`, title, artist, album].join('\n')));
    x.track(cover, -1, seconds * 1000);
  });
}
assert.equal(from, art.length, 'covers.bin has more than music.json names');

const OK = 0, VOL_UP = 1, POWER = 3;
const tap = k => { x.key(k, true); x.frame(50); x.key(k, false); x.frame(400); };

x.shelf(true);
x.frame(900);
for (const n of [1, 1]) {      // Home, Music, Albums
  x.wheel(n);
  x.frame(400);
  tap(OK);
}
assert.equal(x.place(), 1, 'the shelf did not open');
assert(x.cover_of(albums.length - 2) >= 0, 'the shelf lacks albums');
tap(POWER);                    // Find
tap(POWER);                    // Add
for (let i = 0; i < 3; i++) tap(VOL_UP);   // up to a new list
tap(OK);
x.wheel(3);
x.frame(400);
tap(OK);
tap(POWER);                    // Play
assert.equal(x.made(), 1, 'no playlist was made');
say('play 0');
x.frame(900);
const at = x.frame(16);
const panel = new Uint8Array(x.memory.buffer, at, 240 * 320 * 4);
assert(new Set(new Uint32Array(panel.slice().buffer)).size > 50, 'the panel is blank');
assert(x.playing() >= 0, 'nothing plays');

const start = performance.now();
for (let i = 0; i < 300; i++) x.frame(16);
console.log(`web demo: ${albums.length} albums, a playlist made, ${((performance.now() - start) / 300).toFixed(2)} ms a frame`);
