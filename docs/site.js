// The page around the simulated player (firmware/crates/ui-web).
const $ = id => document.getElementById(id);
const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
const wait = ms => new Promise(done => setTimeout(done, ms));
const text = new TextEncoder();
const OK = 0, PLUS = 1, MINUS = 2, POWER = 3;

const [module, albums, art] = await Promise.all([
  fetch('player.wasm').then(r => r.arrayBuffer()).then(b => WebAssembly.compile(b)),
  fetch('music.json').then(r => r.json()),
  fetch('covers.bin').then(r => r.arrayBuffer()),
]);

// Each cover's bytes, and the cover as a picture for the row behind.
let from = 0;
const jpegs = albums.map(([, , size]) => new Uint8Array(art, (from += size) - size, size));
const pictures = await Promise.all(jpegs.map(j => createImageBitmap(new Blob([j], {type: 'image/jpeg'}))));

const time = s => `[${String(s / 60 | 0).padStart(2, 0)}:${String(s % 60).padStart(2, 0)}.00]`;

/** One player: its own copy of the software, with `list` on its card. */
async function player(canvas, list) {
  const x = (await WebAssembly.instantiate(module, {})).exports;
  // A call may move the module's memory, so its place is read after it.
  const give = bytes => {
    const to = x.buffer(bytes.length);
    new Uint8Array(x.memory.buffer, to, bytes.length).set(bytes);
  };
  const say = s => { give(text.encode(s)); return x.line(); };
  const own = [];                         // the album of each cover number
  for (const n of list) {
    const [artist, album, , tracks] = albums[n];
    give(jpegs[n]);
    const cover = x.cover();
    own[cover] = n;
    tracks.forEach(([title, seconds, words], i) => {
      let lyrics = -1;
      if (words) {
        give(text.encode(words.map(([at, line]) => time(at) + line).join('\n')));
        lyrics = x.lyrics();
      }
      const file = `${artist}/${album}/${String(i + 1).padStart(2, 0)} ${title}.flac`;
      give(text.encode([file, title, artist, album].join('\n')));
      x.track(cover, lyrics, seconds * 1000);
    });
  }
  say('player theater');
  say('menu theater');
  const g = canvas.getContext('2d');
  const paint = ms => {
    const at = x.frame(ms);
    const pixels = new Uint8ClampedArray(x.memory.buffer, at, 240 * 320 * 4);
    g.putImageData(new ImageData(pixels, 240, 320), 0, 0);
    return pixels;
  };
  return {x, say, paint, own};
}

// The player in the middle.

const all = albums.map((_, i) => i);
const main = await player($('screen'), all);
const {x} = main;
// It starts on the shelf, at the album of a song with words.
const opening = 6;
const song = albums.slice(0, opening).reduce((n, a) => n + a[3].length, 0) + albums[opening][3].findIndex(t => t[2]);
for (const step of [`play ${song}`, 'wheel 1', 'press ok', 'wheel 1', 'press ok', 'wheel -99']) main.say(step);
for (let i = 0; i < 99 && main.own[x.cover_of(x.cursor())] !== opening; i++) {
  main.say('wheel 1');
  main.say('wait 200');                   // slow enough for a row a step
}
main.say('wait 900');

const keys = [$('ok'), $('plus'), $('minus'), $('power')];
const down = [];
function key(k, on) {
  if (!!down[k] === on) return;
  down[k] = on;
  x.key(k, on);
  keys[k].classList.toggle('hit', on);
}
let angle = 0;
function wheel(n) {
  x.wheel(n);
  angle += 18 * n;
  document.querySelector('#wheel i').style.transform = `rotate(${angle}deg)`;
}

// The row of albums behind it: the shelf on the screen goes on past its
// edges, each spine cut from its cover and nearer to you than the last.

const row = $('row'), r = row.getContext('2d');
let order = [], at = 0, drawn = '', dim = 1;
function shelf() {
  if (x.place() === 1) {
    const now = [];
    for (let i = 0, c; (c = x.cover_of(i)) >= 0; i++) now.push(main.own[c]);
    if (now.length > 20) order = now;
  }
  if (!order.length) return;
  const place = x.place();
  let to = place === 1 && order.length === listed() ? x.cursor() : order.indexOf(main.own[x.playing()]);
  if (to < 0) to = Math.round(at);
  at = still || Math.abs(to - at) < .004 ? to : at + (to - at) * .16;
  const shade = place === 1 ? 1 : .45;
  dim = Math.abs(shade - dim) < .01 ? shade : dim + (shade - dim) * .08;
  const box = row.getBoundingClientRect(), s = $('screen').getBoundingClientRect(), p = $('player').getBoundingClientRect();
  const dots = Math.min(2, devicePixelRatio);
  const key = [at.toFixed(3), dim.toFixed(2), box.width, box.height, s.top - box.top].join();
  if (key === drawn || box.bottom < 0) return;
  drawn = key;
  row.width = box.width * dots;
  row.height = box.height * dots;
  r.scale(dots, dots);
  const unit = s.width / 240, middle = s.top - box.top + 128 * unit, n = order.length;
  const mid = p.left + p.width / 2 - box.left;
  const first = 5, part = at - Math.floor(at);
  for (const side of [-1, 1]) {
    // Where spine `d` places from the middle stands: wider with each step.
    const x0 = p.width / 2 - 24 * unit;
    const edge = d => x0 + 13 * unit * (1.085 ** d - 1) / .085;
    for (let k = 40; k >= 0; k--) {
      const d = k + (side > 0 ? 1 - part : part);
      const near = edge(d - 1), far = edge(d);
      if (mid + near > Math.max(mid, box.width - mid) + mid) continue;
      const i = Math.floor(at) + (side > 0 ? k + first + 1 : -k - first);
      const picture = pictures[order[((i % n) + n) % n]];
      const w = (far - near) * .86, h = 112 * unit * 1.05 ** d;
      const left = side > 0 ? mid + near : mid - far + (far - near) * .14;
      const cut = Math.min(picture.width, picture.height * w / h);
      // The keys on the left side stand clear of the spines.
      const body = p.left - box.left;
      if (side < 0 && left < body && left + w > body - p.width * .085 - 10) continue;
      r.globalAlpha = dim * Math.min(1, d + .2);
      r.drawImage(picture, (picture.width - cut) / 2, 0, cut, picture.height, left, middle - h / 2, w, h);
      // Lit from the middle, where the player stands.
      const light = r.createLinearGradient(left, 0, left + w, 0);
      light.addColorStop(side > 0 ? 0 : 1, '#ffffff30');
      light.addColorStop(side > 0 ? .25 : .75, '#00000018');
      light.addColorStop(side > 0 ? 1 : 0, '#000000a0');
      r.fillStyle = light;
      r.fillRect(left, middle - h / 2, w, h);
    }
  }
  r.globalAlpha = 1;
}
/** How many rows the list on the panel has, counted once a list. */
function listed() {
  let n = 0;
  while (x.cover_of(n) >= 0) n++;
  return n;
}

// The page takes the colour of the screen.
let ground = '';
function colour(px) {
  const c = `rgb(${px[8]} ${px[9]} ${px[10]})`;
  if (c === ground || x.place() === 3) return;
  ground = c;
  document.documentElement.style.setProperty('--ground', c);
  document.documentElement.classList.toggle('light', px[8] * .3 + px[9] * .59 + px[10] * .11 > 120);
}

let last = performance.now();
function draw(now) {
  const ms = Math.max(1, Math.min(50, Math.round(now - last)));
  last = now;
  colour(main.paint(ms));
  shelf();
  requestAnimationFrame(draw);
}
document.body.classList.add('on');
requestAnimationFrame(draw);

// The visitor's hands.

// A mouse has one button, so OK can be kept down for the next key or turn.
let kept = false, letGo;
function keep(on) {
  kept = on;
  $('keep').setAttribute('aria-pressed', on);
}
$('keep').addEventListener('click', () => { stop(); keep(!kept); });
function press(k) {
  if (!kept || k === OK) { keep(false); return key(k, true); }
  keep(false);
  key(OK, true);
  key(k, true);
  setTimeout(() => { key(k, false); key(OK, false); }, 160);
}
function spin(n) {
  if (kept) {
    key(OK, true);
    clearTimeout(letGo);
    letGo = setTimeout(() => { key(OK, false); keep(false); }, 700);
  }
  wheel(n);
}

keys.forEach((b, k) => {
  b.addEventListener('pointerdown', e => {
    stop();
    e.stopPropagation();
    b.setPointerCapture(e.pointerId);
    press(k);
  });
  for (const end of ['pointerup', 'pointercancel']) b.addEventListener(end, () => key(k, false));
  b.addEventListener('contextmenu', e => e.preventDefault());
  b.addEventListener('keydown', e => { if (!e.repeat && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); e.stopPropagation(); stop(); press(k); } });
  b.addEventListener('keyup', e => { if (e.key === 'Enter' || e.key === ' ') key(k, false); });
  b.addEventListener('blur', () => down[OK] && k === OK || key(k, false));
});
const named = {Enter: OK, ' ': OK, '+': PLUS, '=': PLUS, '-': MINUS, p: POWER, P: POWER};
const turns = {ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1};
// The player has the keys while it is in view and nothing else is chosen. Up
// and down scroll the page unless the player itself is chosen.
const mine = e => {
  if (e.ctrlKey || e.metaKey || e.altKey) return false;
  const on = $('player').contains(e.target);
  const free = on || e.target === document.body;
  const {top, bottom} = $('screen').getBoundingClientRect();
  if (top > innerHeight || bottom < 0) return false;
  return e.key === 'ArrowUp' || e.key === 'ArrowDown' ? on : e.key.startsWith('Arrow') || free;
};
document.addEventListener('keydown', e => {
  if (!mine(e)) return;
  if (e.key in named) { e.preventDefault(); stop(); if (!e.repeat) press(named[e.key]); }
  if (e.key in turns) { e.preventDefault(); stop(); spin(turns[e.key]); }
});
document.addEventListener('keyup', e => e.key in named && key(named[e.key], false));
addEventListener('blur', () => keys.forEach((_, k) => key(k, false)));
let held = null, rest = 0;
const bearing = e => {
  const b = $('wheel').getBoundingClientRect();
  return Math.atan2(e.clientY - b.y - b.height / 2, e.clientX - b.x - b.width / 2) * 180 / Math.PI;
};
$('wheel').addEventListener('pointerdown', e => { stop(); held = bearing(e); $('wheel').setPointerCapture(e.pointerId); });
$('wheel').addEventListener('pointermove', e => {
  if (held === null) return;
  const step = (bearing(e) - held + 540) % 360 - 180;
  held += step;
  rest += step;
  for (; Math.abs(rest) >= 18; rest -= 18 * Math.sign(rest)) spin(Math.sign(rest));
});
for (const end of ['pointerup', 'pointercancel']) $('wheel').addEventListener(end, () => held = null);
let roll = 0;
$('player').addEventListener('wheel', e => {
  e.preventDefault();
  stop();
  const by = e.deltaY || e.deltaX;
  if (e.deltaMode || Math.abs(by) >= 80) return spin(Math.sign(by));    // a mouse: a row a notch
  roll += by;
  for (; Math.abs(roll) >= 40; roll -= 40 * Math.sign(roll)) spin(Math.sign(roll));
}, {passive: false});
document.querySelectorAll('[data-shelf]').forEach((b, _, both) => b.addEventListener('click', async () => {
  both.forEach(o => o.setAttribute('aria-pressed', o === b));
  x.shelf(b.dataset.shelf === '1');
  drawn = '';
  await tour('Albums', albumsPage);
}));

// What it can show by itself: the same keys, pressed for you.

let turn = 0;                             // the tour that runs; any key ends it
const hint = $('caption').textContent;
function stop() {
  if (!document.querySelector('#tours .now') && !$('caption').classList.contains('run')) return;
  turn++;
  $('caption').classList.remove('run');
  keys.forEach((_, k) => key(k, false));
  document.querySelectorAll('#tours .now').forEach(b => b.classList.remove('now'));
  $('caption').textContent = hint;
}
const hands = mine => {
  const go = async ms => { await wait(ms); if (turn !== mine) throw 'stopped'; };
  const h = {
    say: async (s, ms = 0) => { $('caption').textContent = s; await go(ms); },
    rest: go,
    async tap(k) { key(k, true); await go(110); key(k, false); await go(520); },
    async hold(k, ms) { key(k, true); await go(ms); key(k, false); await go(450); },
    async turn(n, ms = 130) { for (let i = 0; i < Math.abs(n); i++) { wheel(Math.sign(n)); await go(ms); } await go(420); },
    async with(k) { key(OK, true); await go(140); key(k, true); await go(140); key(k, false); await go(60); key(OK, false); await go(600); },
    async letters(n) { key(OK, true); await go(120); for (let i = 0; i < n; i++) { wheel(1); await go(420); } key(OK, false); await go(500); },
    // Home, whatever is on: the player first, then its way out.
    async home() {
      if (x.place() === 3) await h.tap(POWER);
      if (x.place() !== 2) await h.hold(OK, 1250);
      await h.hold(OK, 1250);
      await h.turn(-6, 20);
    },
    async music(rows) { await h.home(); await h.turn(1); await h.tap(OK); await h.turn(-6, 20); await h.turn(rows); await h.tap(OK); },
  };
  return h;
};
async function tour(name, steps, button) {
  stop();
  const mine = ++turn;
  button?.classList.add('now');
  $('caption').classList.add('run');
  const seat = $('player').getBoundingClientRect();
  if (seat.top < -20 || seat.bottom > innerHeight + 60) $('hero').scrollIntoView({block: 'start'});
  try {
    await steps(hands(mine));
    if (turn === mine) stop();
  } catch (e) {
    if (e !== 'stopped') throw e;
  }
}
const albumsPage = async h => { await h.say('Home, Music, Albums.'); await h.music(1); await h.turn(12, 70); };
const tours = {
  'Cross the shelf in one turn': async h => {
    await h.say('Turn fast and the shelf closes up and runs.');
    await h.music(1);
    await h.turn(26, 45);
    await h.say('Hold OK and turn to go letter by letter.');
    await h.turn(-40, 25);
    await h.letters(8);
    await h.say('OK opens the album.', 300);
    await h.tap(OK);
    await h.rest(2500);
  },
  'Make a playlist': async h => {
    await h.say('Home, Playlists, New playlist.');
    await h.home();
    await h.turn(2);
    await h.tap(OK);
    await h.turn(-12, 20);
    await h.turn(3 + x.made());           // after the lists that fill themselves
    await h.tap(OK);
    await h.turn(-6, 20);
    await h.turn(1);
    await h.tap(OK);
    await h.say('OK on a cover puts the whole album in.');
    await h.turn(1);
    await h.tap(OK);
    await h.turn(5);
    await h.tap(OK);
    await h.turn(4);
    await h.tap(OK);
    await h.say('Hold OK and tap Power, and it is saved.', 900);
    await h.with(POWER);
    await h.rest(2200);
  },
  'Follow the lyrics': async h => {
    await h.say('Hold OK until Now Playing comes.');
    main.say(`play ${song}`);
    main.say('lyrics off');
    if (x.place() !== 2) await h.hold(OK, 1250);
    await h.say('Hold OK and tap Power: the cover makes room for the words.', 700);
    await h.with(POWER);
    await h.rest(7000);
    await h.say('The same keys bring the cover back.');
    await h.with(POWER);
    await h.rest(1200);
  },
  'Queue the next song': async h => {
    await h.say('In Songs, hold OK and tap Vol+ to play one next, or Vol- to queue it.');
    await h.music(2);
    await h.turn(6);
    await h.with(PLUS);
    await h.turn(9);
    await h.with(MINUS);
    await h.say('On Now Playing, hold OK and turn right to see what comes.');
    await h.hold(OK, 1250);
    await h.letters(1);
    await h.rest(2500);
  },
  'Shape the sound': async h => {
    await h.say('Settings, Equalizer. The curve follows the wheel.');
    await h.home();
    await h.turn(5);
    await h.tap(OK);
    await h.turn(-17, 15);
    await h.tap(OK);
    await h.turn(-24, 15);
    for (let i = 0; i < 7; i++) await h.turn(1, 600);
    await h.say('Let the wheel rest and the curve plays. OK keeps it, and the list stays.', 1500);
    await h.tap(OK);
  },
};
for (const [name, steps] of Object.entries(tours)) {
  const b = document.createElement('button');
  b.textContent = name;
  b.addEventListener('click', () => b.classList.contains('now') ? stop() : tour(name, steps, b));
  $('tours').append(b);
}

// Four more players, each at one thing, awake only while they are seen.

const scenes = {
  words: {list: [6, 9, 21], start: ['play 1', 'lyrics on', 'press ok', 'wait 9000']},
  sound: {list: [12, 30, 44], start: ['play 20', 'wheel 5', 'press ok', 'press ok', 'wait 400'], every: 1100, step: (p, n) => p.say(`wheel ${n % 28 < 14 ? 1 : -1}`)},
  focus: {list: [37, 14, 3], start: ['focus on', 'play 0', 'press ok', 'wait 6000'], every: 9000, step: p => { p.say('hold volup 500'); }},
  list: {list: [2, 7, 11, 17, 25, 33, 41, 48, 55], start: ['play 0', 'wheel 2', 'press ok', 'wheel 3', 'press ok', 'wait 400', 'wheel 1', 'press ok', 'wait 400'], every: 900, step: (p, n) => p.say(n % 3 === 1 ? 'press ok' : `wheel ${n % 48 < 24 ? 1 : -1}`)},
};
const seen = new IntersectionObserver(entries => entries.forEach(async ({target, isIntersecting}) => {
  target.awake = isIntersecting;
  if (!isIntersecting || target.player) return;
  target.player = true;
  const {list, start, every, step} = scenes[target.dataset.scene];
  const p = await player(target, list);
  start.forEach(p.say);
  p.paint(16);
  let then = performance.now(), due = every, n = 0;
  if (still) return;
  setInterval(() => {
    if (!target.awake || document.hidden) { then = performance.now(); return; }
    const now = performance.now(), ms = Math.min(100, Math.round(now - then));
    then = now;
    if (every && (due -= ms) <= 0) { step(p, n++); due = every; }
    p.paint(Math.max(1, ms));
  }, 33);
}), {rootMargin: '100px'});
document.querySelectorAll('#wall canvas').forEach(c => seen.observe(c));
