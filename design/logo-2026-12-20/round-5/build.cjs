// Round 5: marks for an "aether" spelling: "a." marks, "• a" and thread a marks, the æ ligature, and wordmarks.
// Builds the logo concept files and the preview page from the paths below.
// Usage: node build.cjs   (writes <concept>/*.svg and index.html next to this file)
// The marks and the wordmark are drawn by hand on a 32-unit grid (marks) and a
// 46-unit grid (wordmark); this script only colors, frames and lays them out.
const fs = require('fs'), path = require('path');
const here = __dirname;

// Theme colors from web/src/styles/ether.css.
const LIGHT = { bg: '#FFFFFF', canvas: '#F4F4F6', ink: '#18191C', accent: '#3D5CC2', muted: '#51545C' };
const DARK = { bg: '#131417', canvas: '#0C0D0F', ink: '#E4E5E8', accent: '#7B98E6', muted: '#A0A3AB' };


// Each concept: strokes in ink (stroke paths), fills in ink, fills in accent, strokes in accent.
// Helpers. A circle arc as cubic curves (so a shear stays exact), and a shear
// about the centre line (y = 16) for the slanted marks; the node stays round.
const rnd = n => Math.round(n * 100) / 100;
function arc(cx, cy, r, a0, a1) { // degrees, y down; returns "C..." segments from the point at a0
  const n = Math.ceil(Math.abs(a1 - a0) / 90), step = (a1 - a0) / n, k = 4 / 3 * Math.tan(step * Math.PI / 720);
  let d = '';
  for (let s = 0; s < n; s++) {
    const t0 = (a0 + s * step) * Math.PI / 180, t1 = (a0 + (s + 1) * step) * Math.PI / 180;
    const p0 = [cx + r * Math.cos(t0), cy + r * Math.sin(t0)], p1 = [cx + r * Math.cos(t1), cy + r * Math.sin(t1)];
    const c0 = [p0[0] - k * r * Math.sin(t0), p0[1] + k * r * Math.cos(t0)], c1 = [p1[0] + k * r * Math.sin(t1), p1[1] - k * r * Math.cos(t1)];
    d += `C${rnd(c0[0])} ${rnd(c0[1])} ${rnd(c1[0])} ${rnd(c1[1])} ${rnd(p1[0])} ${rnd(p1[1])}`;
  }
  return d;
}
function slant(d, deg, dx = 0) {
  const t = Math.tan(deg * Math.PI / 180);
  return d.replace(/(-?\d+(?:\.\d+)?)[ ,](-?\d+(?:\.\d+)?)/g, (m, x, y) => `${rnd(+x + (16 - +y) * t + dx)} ${rnd(+y)}`);
}
const dot = (x, y, r, deg = 0, dx = 0) => `<circle cx="${rnd(x + (16 - y) * Math.tan(deg * Math.PI / 180) + dx)}" cy="${y}" r="${r}"/>`;
const at = (cx, cy, r, a) => [rnd(cx + r * Math.cos(a * Math.PI / 180)), rnd(cy + r * Math.sin(a * Math.PI / 180))];

// A thread e: the bar from the left, the bowl round over the top and down, then
// the terminal runs out along the bottom as a line to the node.
// cx, cy, r: the bowl; exitTo: where the bottom line ends; lead: an entry tail.
function threadE(cx, cy, r, exitTo, lead = '') {
  const L = cx - r, R = cx + r;
  return `${lead || `M${L} ${cy}`}H${R}` + arc(cx, cy, r, 0, -270) + `H${exitTo}`;
}
// A plain e (bar, bowl, open terminal at `end` degrees).
function plainE(cx, cy, r, end = 45, start = null) {
  const [ex, ey] = at(cx, cy, r, end);
  return `M${start == null ? cx - r : start} ${cy}H${cx + r}A${r} ${r} 0 1 0 ${ex} ${ey}`;
}
// An e that hangs on a straight stem at x = s (for the æ): the bar runs from the stem,
// the bowl (centre s + d) leaves and meets the stem, so the stem stays visible.
// end: the terminal angle, or null with exitTo to run out along the bottom.
function stemE(s, cy, r, d, end = 45, exitTo = null) {
  const cx = s + d, phi = Math.acos(d / r) * 180 / Math.PI, lo = at(cx, cy, r, 180 - phi);
  return `M${s} ${cy}H${cx + r}` + arc(cx, cy, r, 0, -(180 - phi)) + `M${lo[0]} ${lo[1]}` + arc(cx, cy, r, 180 - phi, exitTo == null ? end : 90) + (exitTo == null ? '' : `H${exitTo}`);
}
const orbitNode = (() => { // a node on an ellipse rx 12.5, ry 5.25, turned -25 degrees about (16,16)
  const t = -35 * Math.PI / 180, a = -25 * Math.PI / 180, x = 12.5 * Math.cos(t), y = 5.25 * Math.sin(t);
  return [rnd(16 + x * Math.cos(a) - y * Math.sin(a)), rnd(16 + x * Math.sin(a) + y * Math.cos(a))];
})();

// A single-storey a: a round bowl and a stem on its right side.
const aBowl = (cx, cy, r) => `M${cx + r} ${cy}` + arc(cx, cy, r, 0, 360);
// A two-storey a on the 32 grid (x-height 8..24, stem at x = 19.75).
const A2 = ['M6 10.5C7.5 8.75 9.5 8 12.25 8C16.75 8 19.75 10.25 19.75 14.5V24', 'M19.75 16.25H12C7.75 16.25 5 18 5 20.25C5 22.5 7 24.25 10.25 24.25C14 24.25 17.5 22.75 19.75 20'];

const concepts = [
  // 1. "a." marks: the short form of a.ether.
  {
    id: 'a-dot-round', name: 'a., round', fam: 'a dot', word: 'aether',
    line: 'A round single-storey a and a free node on the baseline after it.',
    why: 'The plainest "a.": the a of aether and a full stop, which is the short form of a.ether. The round a matches the round e and h of the wordmark; the node is the one blue detail.',
    stroke: [{ d: aBowl(12, 16, 8) + 'M20 8V24', w: 4 }],
    accent: dot(27.25, 23, 3),
  },
  {
    id: 'a-dot-double', name: 'a., two-storey', fam: 'a dot', word: 'aether2',
    line: 'A two-storey a, as most text faces draw it, and a free node on the baseline.',
    why: 'The a people see in body text (Inter, the app font, has this shape), so it reads as a letter before it reads as a shape. It is busier than the round a and needs care at 16 px.',
    stroke: [{ d: A2.join(''), w: 3.75 }],
    accent: dot(26.4, 22.9, 3),
  },
  {
    id: 'a-dot-joined', name: 'a., joined', fam: 'a dot', word: 'aether',
    line: 'The foot of the stem curls out and runs into the node.',
    why: 'The a and the full stop are one piece: the stem ends in a short curl that carries straight into the node, so the mark is "a." written without lifting the pen.',
    stroke: [{ d: aBowl(11.5, 16, 7.75) + 'M19.25 8.25V20.5Q19.25 24 22.75 24H23.5', w: 4 }],
    accent: dot(26.5, 24, 3),
  },
  {
    id: 'a-dot-heavy', name: 'a., heavy', fam: 'a dot', word: 'aether',
    line: 'A compact, heavy a with a large node.',
    why: 'The weight of round 4\'s Dot joined, heavy, moved to the a: the strongest at 16 px and as an app icon, a little louder than the others.',
    stroke: [{ d: aBowl(11, 16.5, 7.5) + 'M18.5 9V24', w: 4.75 }],
    accent: dot(26.2, 22.8, 3.6),
  },
  {
    id: 'a-dot-mid', name: 'a·, middle dot', fam: 'a dot', word: 'aether',
    line: 'A large, light a and a small node at the middle of the letter, not on the baseline.',
    why: 'The node moves up to the centre line, so it reads less as a full stop and more as a point of contact beside the a. Light and open; it wants a heavier 16 px master.',
    stroke: [{ d: aBowl(12, 16, 8.5) + 'M20.5 7.5V24.5', w: 3.5 }],
    accent: dot(27, 16, 2.75),
  },
  // 2. "• a" and thread a: the earlier dot-first and thread ideas on the a.
  {
    id: 'dot-a-free', name: '• a, free', fam: 'dot a', word: 'aether',
    line: 'A large free node on the left, then a round a.',
    why: 'Round 4\'s dot-first idea with the a: the node is where the work starts, the a is the space. Nothing joins them, so both stay clear at 16 px.',
    stroke: [{ d: aBowl(19.5, 16, 7.5) + 'M27 8.5V23.5', w: 4 }],
    accent: dot(6, 16, 3.4),
  },
  {
    id: 'dot-a-baseline', name: '• a, joined at the base', fam: 'dot a', word: 'aether',
    line: 'The node sits on the baseline; its line runs in under the a and becomes the bowl.',
    why: 'One line from the node: along the ground, into the bottom of the bowl and round it. It is the thread idea of round 2 told with an a.',
    stroke: [{ d: 'M5.75 24H19' + arc(19, 16, 8, 90, -270) + 'M27 8V24', w: 3.75 }],
    accent: dot(5.75, 24, 3.25),
  },
  {
    id: 'dot-a-ball', name: '• a, ball terminal', fam: 'dot a', word: 'aether2',
    line: 'A two-storey a whose top stroke starts at the node.',
    why: 'In a two-storey a the top stroke often ends in a ball; here the ball is the blue node, on the left and at the top, so the dot-first idea is built into the letter itself.',
    tx: 2.5,
    stroke: [{ d: 'M8.5 10C10 8.5 12 8 14.5 8C19 8 22 10.25 22 14.5V24M22 16.25H14.25C10 16.25 7.25 18 7.25 20.25C7.25 22.5 9.25 24.25 12.5 24.25C16.25 24.25 19.75 22.75 22 20', w: 3.75 }],
    accent: dot(6.75, 11.25, 3.1),
  },
  {
    id: 'thread-a', name: 'Thread a', fam: 'dot a', word: 'aether',
    line: 'The bowl does not close: it runs on under the stem as a line to the node.',
    why: 'Round 4\'s Thread e round, carried over to the a: round over the top, down and along the bottom, past the stem and out to the node. One line from the a out to the node.',
    stroke: [{ d: 'M19 16' + arc(11.5, 16, 7.5, 0, -270) + 'H23M19 8.5V23.5', w: 3.75 }],
    accent: dot(26.5, 23.5, 2.9),
  },
  // 3. The ae ligature.
  {
    id: 'ae-classic', name: 'æ, classic', fam: 'ae', word: 'aether2', sc: 0.9,
    line: 'A two-storey a and an e that share one stroke, as in a book face; no node.',
    why: 'The ligature as type has always drawn it: the stem of the a is the left side of the e. It reads as æ to anyone who knows the letter, and has no blue detail, so it is the most formal of the set.',
    stroke: [{ d: 'M3.5 11.25C4.75 9.75 6.5 9 9 9C13 9 15.75 11.25 15.75 15V23M15.75 16.5H9.25C5.5 16.5 3 18 3 20C3 22 4.75 23.25 7.5 23.25C11 23.25 14 21.75 15.75 19.5M15.75 16H29.25A6.75 6.75 0 1 0 ' + at(22.5, 16, 6.75, 45).join(' '), w: 3.5 }],
  },
  {
    id: 'ae-geo', name: 'æ, geometric', fam: 'ae', word: 'aether',
    line: 'A whole round a, and an e joined to its stem by the bar; the e ends in the node.',
    why: 'The geometric form, like the æther wordmark: a round a and a round e joined by the bar of the e. The e stands a little away from the stem: when the e touches the stem, the pair reads as œ. The node is the ball at the end of the e, so the blue detail sits where the word goes on.',
    tx: 0.75,
    stroke: [{ d: aBowl(8.5, 16, 5.5) + 'M14 10.5V21.5' + plainE(21.5, 16, 5.75, 40, 14), w: 3.25 }],
    accent: dot(...at(21.5, 16, 5.75, 40), 2.5),
  },
  {
    id: 'ae-thread', name: 'æ, thread', fam: 'ae', word: 'aether',
    line: 'A round a; its stem runs into the bar of the e, and the e runs out along the bottom to the node.',
    why: 'The æ written as one thread: a, stem, bar, the bowl of the e, then a line to the node, the same ending as Thread e round in round 4.',
    tx: 0.25,
    stroke: [{ d: aBowl(8.25, 16, 5.25) + 'M13.5 10.75V21.25' + threadE(20.5, 16, 5.5, 24.5, 'M13.5 16'), w: 3 }],
    accent: dot(27.5, 21.5, 2.4),
  },
  {
    id: 'ae-lead', name: 'æ, grown from the lead-in', fam: 'ae', word: 'aether',
    line: 'Round 4\'s Thread e lead-in, with the lead-in drawn as a small a.',
    why: 'At 16 px the lead-in tail of round 4 already read as æ; here the tail becomes a small a whose stem turns into the bar of the e. The e stays large, so it reads "e" first and "æ" when you look again.',
    stroke: [{ d: aBowl(7.5, 19, 3.5) + threadE(18, 15.5, 7, 22.5, 'M11 22.5V15.5'), w: 3.5 }],
    accent: dot(26.25, 22.5, 2.75),
  },
];
// 4. Wordmarks: each word with the mark it pairs with.
const pair = (id, name, of, word, line, why) => Object.assign({}, concepts.find(c => c.id === of), { id, name, fam: 'Wordmark', word, pairName: concepts.find(c => c.id === of).name, line, why });
concepts.push(
  pair('wm-aether', '"aether"', 'a-dot-round', 'aether',
    'The full name with a round single-storey a, paired with a., round.',
    'The same monoline as the earlier "ether" wordmark with a round a in front. The a and the e are both circles, so the first two letters read as one family.'),
  pair('wm-aether-two', '"aether", two-storey a', 'a-dot-double', 'aether2',
    'The full name with a two-storey a, paired with a., two-storey.',
    'Closer to how the app font sets the word; a little more bookish. The two-storey a also makes the step to æ easier if that ever becomes the mark.'),
  pair('wm-a-ether', '"a.ether"', 'a-dot-heavy', 'a.ether',
    'The word written as a.ether, with the node as the dot; paired with a., heavy.',
    'The wordmark says what the mark means: the mark is the first two characters of the name. The dot is the blue node, so the wordmark and the icon share their one detail.'),
  pair('wm-ae-ther', '"æther"', 'ae-classic', 'æther',
    'The word set with the ligature, paired with æ, classic.',
    'The old spelling of the word, with the two-storey a so the ligature reads as æ (with a round a it reads as œ). Six letters become five shapes and the wordmark gets shorter; people who cannot type æ will still search for aether, so it suits the logo more than the name.'),
);
// Earlier marks shown in the comparison row for reference (no files written).
const refIds = ['round-4/thread-e-round', 'round-4/dot-joined-heavy', 'round-4/room'];
const inner = f => fs.readFileSync(path.join(here, '..', f), 'utf8').replace(/^<svg[^>]*>/, '').replace(/<\/svg>\s*$/, '');
const refs = refIds.map(id => ({ id, name: id.split('/')[1].replace(/-/g, ' ') + ' (' + id.split('/')[0].replace('-', ' ') + ')', raw: { light: inner(id + '/mark.svg'), dark: inner(id + '/mark-dark.svg') } }));

// The wordmarks: a monoline lowercase, round caps, drawn on a 46-unit grid
// (x-height 19, stroke centres 18.5..37.5), weight close to the app's Inter semibold.
// "ether" is the wordmark of rounds 1 to 4; each word below adds its own first letters.
const ETHER = [
  'M3 28H22A9.5 9.5 0 1 0 19.22 34.72', // e
  'M34.5 11V31.5Q34.5 37.5 40.5 37.5H41.5M29.5 18.5H41.5', // t
  'M50 8V37.5M50 26A7.5 7.5 0 0 1 65 26V37.5', // h
  'M73.5 28H92.5A9.5 9.5 0 1 0 89.72 34.72', // e
  'M101 18.5V37.5M101 27A8.5 8.5 0 0 1 109.5 18.5', // r
];
const A1 = 'M22 18.5V37.5M22 28A9.5 9.5 0 1 1 3 28A9.5 9.5 0 1 1 22 28'; // round a
const A2W = 'M5 22.5C6.75 19.75 9.5 18.5 13 18.5C18.5 18.5 21.5 21.5 21.5 26.5V37.5M21.5 28.5H12.5C6.5 28.5 3.5 30.75 3.5 33.25C3.5 36 6 37.75 10 37.75C15 37.75 19 35.5 21.5 32.5'; // two-storey a
const AE = A2W + 'M21.5 28H40.5A9.5 9.5 0 1 0 37.72 34.72'; // ae: the two-storey a, its stem is the left side of the e
const WORDS = {
  aether: { w: 140.5, parts: [{ d: A1 }, { d: ETHER.join(''), dx: 27.5 }] },
  aether2: { w: 140, parts: [{ d: A2W }, { d: ETHER.join(''), dx: 27 }] },
  'a.ether': { w: 149.5, parts: [{ d: A1 }, { d: ETHER.join(''), dx: 36.5 }], dot: [30.25, 36.75, 3.25] },
  'æther': { w: 131.5, parts: [{ d: AE }, { d: ETHER.slice(1).join(''), dx: 18.5 }] },
};
const WORD_SW = 5;

// col: theme colors, null for one color (currentColor), or 'css' for class names (favicon).
function markBody(c, col) {
  const css = col === 'css';
  const ink = css ? '' : col ? col.ink : 'currentColor', acc = css ? '' : col ? col.accent : 'currentColor';
  const st = (k, v) => css ? `class="${k}s"` : `stroke="${v}"`, fl = (k, v) => css ? `class="${k}"` : `fill="${v}"`;
  let s = '';
  for (const p of c.stroke || []) s += `<path d="${p.d}" fill="none" ${st('i', ink)} stroke-width="${p.w}" stroke-linecap="${p.cap || 'round'}" stroke-linejoin="round"/>`;
  if (c.ink) s += `<g ${fl('i', ink)}>${c.ink}</g>`;
  for (const p of c.accentStroke || []) s += `<path d="${p.d}" fill="none" ${st('a', acc)} stroke-width="${p.w}" stroke-linecap="round"/>`;
  if (c.accent) s += `<g ${fl('a', acc)}>${c.accent}</g>`;
  const tf = (c.tx ? `translate(${c.tx} 0)` : '') + (c.sc ? ` translate(16 16) scale(${c.sc}) translate(-16 -16)` : '');
  return tf ? `<g transform="${tf.trim()}">${s}</g>` : s;
}
function word(col, key = 'aether') {
  const W = WORDS[key], ink = col ? col.ink : 'currentColor', acc = col ? col.accent : 'currentColor';
  let s = W.parts.map(p => `<path${p.dx ? ` transform="translate(${p.dx} 0)"` : ''} d="${p.d}" fill="none" stroke="${ink}" stroke-width="${WORD_SW}" stroke-linecap="round" stroke-linejoin="round"/>`).join('');
  if (W.dot) s += `<circle cx="${W.dot[0]}" cy="${W.dot[1]}" r="${W.dot[2]}" fill="${acc}"/>`;
  return s;
}
const svg = (vb, body, extra = '') => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${vb}"${extra}>${body}</svg>`;

const mark = (c, col, attrs = '') => svg('0 0 32 32', c.raw ? (col === DARK ? c.raw.dark : c.raw.light) : markBody(c, col), attrs);
// The app icon: a rounded tile in the dark theme, the mark inside the maskable safe zone
// (the mark is drawn in 4..28, so 24 units become 276 px of 512).
const appIcon = (c, attrs = '') => svg('0 0 512 512', `<rect width="512" height="512" rx="112" fill="${DARK.bg}"/><g transform="translate(72 72) scale(11.5)">${markBody(c, DARK)}</g>`, attrs);
// The favicon follows the browser theme.
const favicon = c => svg('0 0 32 32', `<style>.i{fill:${LIGHT.ink}}.is{stroke:${LIGHT.ink}}.a{fill:${LIGHT.accent}}.as{stroke:${LIGHT.accent}}` +
  `@media (prefers-color-scheme:dark){.i{fill:${DARK.ink}}.is{stroke:${DARK.ink}}.a{fill:${DARK.accent}}.as{stroke:${DARK.accent}}}</style>` + markBody(c, 'css'));
const lockup = (c, col, attrs = '') => svg(`0 0 ${51 + WORDS[c.word].w} 46`,
  `<g transform="translate(0 2.2) scale(1.3)">${markBody(c, col)}</g><g transform="translate(51 -5)">${word(col, c.word)}</g>`, attrs);
const wordmark = (col, attrs = '', key = 'aether') => svg(`0 0 ${WORDS[key].w} 46`, word(col, key), attrs);

// Files.
for (const c of concepts) {
  const dir = path.join(here, c.id);
  fs.mkdirSync(dir, { recursive: true });
  const files = {
    'mark.svg': mark(c, LIGHT),
    'mark-dark.svg': mark(c, DARK),
    'mark-mono.svg': mark(c, null),
    'favicon.svg': favicon(c),
    'app-icon.svg': appIcon(c),
    'lockup.svg': lockup(c, LIGHT),
    'lockup-dark.svg': lockup(c, DARK),
    'lockup-mono.svg': lockup(c, null),
  };
  if (c.fam === 'Wordmark') Object.assign(files, { 'wordmark.svg': wordmark(LIGHT, '', c.word), 'wordmark-dark.svg': wordmark(DARK, '', c.word), 'wordmark-mono.svg': wordmark(null, '', c.word) });
  for (const [f, s] of Object.entries(files)) fs.writeFileSync(path.join(dir, f), s + '\n');
}

// Preview page.
const sizes = [16, 32, 64, 180, 512];
const wh = n => ` width="${n}" height="${n}"`;
const otherApps = ['#6DBE8C', '#DDB063', '#E38EBB', '#5EC2BB', '#B49EEB', '#EC8B82', '#8DA9EE'];
function section(c, i) {
  const row = (col, fn) => sizes.map(n => `<figure>${fn(n)}<figcaption>${n}</figcaption></figure>`).join('');
  const tab = (t, col) => `<div class="tabbar ${t}"><div class="tab on">${mark(c, col, wh(16))}<span>Threads · Aether</span><i>×</i></div><div class="tab"><span class="ph-ic"></span><span>Pull request #42</span><i>×</i></div><div class="tab"><span class="ph-ic"></span><span>Docs</span><i>×</i></div></div>`;
  const home = t => {
    const tiles = otherApps.map((col, k) => `<div class="app"><div class="ico" style="background:${col}"></div><span>App ${k + 1}</span></div>`);
    tiles.splice(5, 0, `<div class="app"><div class="ico me">${appIcon(c, wh(60))}</div><span>Aether</span></div>`);
    return `<div class="phone ${t}"><div class="status"><span>9:41</span></div><div class="grid">${tiles.join('')}</div></div>`;
  };
  return `<section id="${c.id}">
<header><span class="num">${i + 1}</span><div><h2>${c.name} <small>${c.fam}</small></h2><p class="line">${c.line}</p></div></header>
<p class="why">${c.why}</p>
${c.fam === 'Wordmark' ? `<h3>Wordmark: light, dark, one color</h3><div class="locks">${['light', 'dark', 'light mono', 'dark mono'].map((t, k) => `<div class="${t}">${wordmark([LIGHT, DARK, null, null][k], ' height="48"', c.word)}</div>`).join('')}</div><h3>Paired with ${c.pairName} (group ${c.pairName.startsWith('æ') ? 3 : 1})</h3>` : ''}
<h3>Mark, light</h3><div class="sizes light">${row(LIGHT, n => mark(c, LIGHT, wh(n)))}</div>
<h3>Mark, dark</h3><div class="sizes dark">${row(DARK, n => mark(c, DARK, wh(n)))}</div>
<h3>App icon (PWA, apple-touch-icon; the dashed circle is the maskable safe zone)</h3><div class="sizes light">${row(DARK, n => `<span class="safe" style="width:${n}px;height:${n}px">${appIcon(c, wh(n))}${n >= 64 ? '<b></b>' : ''}</span>`)}</div>
<h3>16 px, pixel by pixel (drawn into a 16 px canvas, then enlarged)</h3><div class="px"><span class="light">${mark(c, LIGHT, wh(16) + ' class="px16"')}</span><span class="dark">${mark(c, DARK, wh(16) + ' class="px16"')}</span><span class="light">${appIcon(c, wh(16) + ' class="px16"')}</span></div>
<h3>Browser tab</h3><div class="tabs">${tab('light', LIGHT)}${tab('dark', DARK)}</div>
<h3>Phone home screen</h3><div class="phones">${home('light')}${home('dark')}</div>
<h3>Lockups: light, dark, one color</h3><div class="locks"><div class="light">${lockup(c, LIGHT, ' height="56"')}</div><div class="dark">${lockup(c, DARK, ' height="56"')}</div><div class="light mono">${lockup(c, null, ' height="56"')}</div><div class="dark mono">${lockup(c, null, ' height="56"')}</div></div>
<div class="locks small"><div class="light">${lockup(c, LIGHT, ' height="24"')}</div><div class="dark">${lockup(c, DARK, ' height="24"')}</div><div class="light mono">${mark(c, null, wh(24))}${mark(c, null, wh(16))}</div><div class="dark mono">${mark(c, null, wh(24))}${mark(c, null, wh(16))}</div></div>
</section>`;
}


const REC = '<b>Notes for choosing.</b> An exploration of the aether spelling only; nothing in the repo or the app is renamed. The groups run a. marks, dot-first and thread a marks, æ ligatures, then wordmarks. Each lockup uses the word aether, with a two-storey a when the mark has one. <b>Small sizes:</b> the a marks at 3.75 units or more hold at 16 px as drawn. a·, middle dot (3.5), and the æ marks (3 to 3.5) close up at 16 px, so any of them would need a heavier 16 px master or the a. mark as the favicon. <b>Possible readings to weigh:</b> a round a and an e that touch read as œ, which is why æ, geometric and æ, thread keep a small gap between the stem and the e. The æther wordmark uses the two-storey a for the same reason. • a, joined at the base can read as an underlined a. a·, middle dot can read as a list bullet. At 16 px, æ, grown from the lead-in reads as e first.';
const GROUPS = { 'a dot': '1. "a." marks: the short form of a.ether', 'dot a': '2. "• a" and thread a: the dot first, or one line from the a to a node', 'ae': '3. The æ ligature', 'Wordmark': '4. Wordmarks, each with the mark it pairs with' };
function compare(list) {
  const cell = (cls, col) => list.map(c => `<div class="${cls}"><div class="r">${mark(c, col, wh(16))}${mark(c, col, wh(32))}</div>${mark(c, col, wh(16) + ' class="px16"')}<span class="n">${c.name}</span></div>`).join('');
  return `<div class="cmp">${cell('light', LIGHT)}</div><div class="cmp">${cell('dark', DARK)}</div>`;
}
const marks = concepts.filter(c => c.fam !== 'Wordmark');
const css = `
:root{color-scheme:light dark}
*{box-sizing:border-box}
body{margin:0;background:${DARK.canvas};color:${DARK.ink};font:14px/22px system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;-webkit-font-smoothing:antialiased}
main{max-width:1200px;margin:0 auto;padding:40px 24px 80px}
h1{font-size:20px;line-height:28px;font-weight:600;margin:0 0 4px}
.sub{color:${DARK.muted};margin:0 0 24px}
nav{display:flex;flex-wrap:wrap;gap:8px;margin-bottom:32px}
nav a{display:flex;align-items:center;gap:8px;padding:6px 12px 6px 8px;border:1px solid #232429;border-radius:8px;color:${DARK.ink};text-decoration:none;background:#18191C}
nav a:hover{border-color:#646872}
.rec{border:1px solid #232429;background:#18191C;border-radius:10px;padding:16px 20px;margin-bottom:40px}
.rec b{color:${DARK.accent}}
section{border-top:1px solid #232429;padding:32px 0 16px}
section header{display:flex;gap:12px;align-items:flex-start}
.num{width:24px;height:24px;border-radius:6px;background:#22252C;color:${DARK.muted};font-size:12px;font-weight:600;display:flex;align-items:center;justify-content:center;flex:none;margin-top:2px}
h2.grp{font-size:20px;line-height:28px;margin:48px 0 0;padding-top:24px;border-top:2px solid #2B2D34}
h2 small{font-size:12px;font-weight:500;color:#8E919A;margin-left:6px}
.cmp{display:grid;grid-template-columns:repeat(10,1fr);gap:8px;margin-bottom:8px}
.cmp>div{border-radius:10px;padding:14px 6px 10px;display:flex;flex-direction:column;align-items:center;gap:10px;line-height:0}
.cmp .n{font-size:11px;line-height:14px;color:#8E919A;text-align:center}
.cmp canvas{width:64px;height:64px;image-rendering:pixelated}
.cmp .r{display:flex;gap:10px;align-items:flex-end}
h2{font-size:16px;line-height:24px;margin:0;font-weight:600}
.line{margin:0;color:${DARK.muted}}
.why{max-width:760px;margin:12px 0 8px}
h3{font-size:11px;line-height:16px;font-weight:500;letter-spacing:.04em;text-transform:uppercase;color:#8E919A;margin:20px 0 8px}
.light{background:${LIGHT.bg};color:${LIGHT.ink}}
.dark{background:${DARK.bg};color:${DARK.ink};border:1px solid #232429}
.sizes{display:flex;align-items:flex-end;gap:28px;padding:20px;border-radius:10px;overflow-x:auto}
figure{margin:0;display:flex;flex-direction:column;align-items:center;gap:6px;flex:none}
figcaption{font-size:11px;color:#8E919A}
.safe{position:relative;display:inline-block;line-height:0}
.safe b{position:absolute;inset:10%;border:1px dashed rgba(255,255,255,.35);border-radius:50%}
.px{display:flex;gap:16px}
.px span{padding:12px;border-radius:10px;line-height:0}
.px16{display:none!important}
.px canvas{width:96px;height:96px;image-rendering:pixelated}
.tabs{display:grid;grid-template-columns:1fr 1fr;gap:12px}
.tabbar{display:flex;gap:2px;padding:8px 8px 0;border-radius:10px 10px 0 0}
.tabbar.light{background:#E8EAEE}
.tabbar.dark{background:#0C0D0F}
.tab{display:flex;align-items:center;gap:8px;height:34px;padding:0 10px;border-radius:8px 8px 0 0;font-size:12px;min-width:0;flex:1;max-width:200px;color:inherit}
.tab span{white-space:nowrap;overflow:hidden;text-overflow:ellipsis;flex:1}
.tab i{font-style:normal;opacity:.5}
.tab.on{background:${LIGHT.bg}}
.tabbar.dark .tab.on{background:#22252C}
.tabbar:not(.on) .tab:not(.on){opacity:.7}
.ph-ic{flex:none!important;width:16px;height:16px;border-radius:4px;background:#8E919A;opacity:.5}
.phones{display:flex;gap:24px;flex-wrap:wrap}
.phone{width:300px;border-radius:36px;padding:14px 20px 28px;border:6px solid #2B2D34}
.phone.light{background:linear-gradient(160deg,#DCE3F2,#F1EEF6)}
.phone.dark{background:linear-gradient(160deg,#1B2133,#141519)}
.status{font-size:12px;font-weight:600;padding:0 8px 16px}
.grid{display:grid;grid-template-columns:repeat(4,1fr);gap:18px 8px}
.app{display:flex;flex-direction:column;align-items:center;gap:6px;font-size:11px;line-height:14px}
.ico{width:60px;height:60px;border-radius:14px;opacity:.85}
.ico.me{opacity:1;background:none;line-height:0}
.locks{display:grid;grid-template-columns:repeat(4,1fr);gap:12px;margin-bottom:12px}
.locks>div{padding:24px 20px;border-radius:10px;display:flex;align-items:center;gap:12px;line-height:0}
.locks svg{max-width:100%}
.mono.light{color:#000}.mono.dark{color:#fff}
@media (max-width:800px){.locks{grid-template-columns:1fr 1fr}.tabs{grid-template-columns:1fr}}
`;
const js = `
// Draw each 16 px SVG into a 16 px canvas, then show it 6x with no smoothing.
for (const s of document.querySelectorAll('svg.px16')) {
  const c = s.cloneNode(true); c.removeAttribute('class');
  const img = new Image(16, 16);
  img.onload = () => { const cv = document.createElement('canvas'); cv.width = cv.height = 16; cv.getContext('2d').drawImage(img, 0, 0, 16, 16); s.after(cv); };
  img.onerror = () => { document.body.dataset.err = (document.body.dataset.err || '') + ' px16'; };
  img.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(c.outerHTML);
}
`;
const html = `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Logo concepts, round 5: aether · 2026-12-20</title>
<style>${css}</style>
</head>
<body>
<main>
<h1>Logo concepts, round 5: aether</h1>
<p class="sub">2026-12-20 · what the mark could be if the name were spelled aether: five "a." marks, four "• a" and thread a marks, four æ ligatures and four wordmarks · an exploration only; the name in the repo and the app stays Ether · colors from the app theme · nothing here replaces the app icons yet</p>
<nav>${concepts.map(c => `<a href="#${c.id}">${mark(c, DARK, wh(20))}${c.name}</a>`).join('')}</nav>
<div class="rec">${REC}</div>
<h3>All round-5 marks side by side at 16 px and 32 px, light and dark</h3>${compare(marks)}<h3>For reference from round 4: Thread e round, Dot joined heavy and Room</h3>${compare(refs)}
<h3>The wordmark used in the lockups</h3>
<div class="locks"><div class="light">${wordmark(LIGHT, ' height="48"')}</div><div class="dark">${wordmark(DARK, ' height="48"')}</div><div class="light mono">${wordmark(null, ' height="48"')}</div><div class="dark mono">${wordmark(null, ' height="48"')}</div></div>
<p class="why">"aether" in the same monoline as the "ether" wordmark of rounds 1 to 4, with a round a in front. Marks drawn with a two-storey a use the two-storey "aether" in their lockups. Group 4 shows the other spellings, a.ether and æther, each with its mark.</p>
${concepts.map((c, i) => (i === 0 || concepts[i - 1].fam !== c.fam ? `<h2 class="grp">${GROUPS[c.fam]}</h2>` : '') + section(c, i)).join('\n')}
</main>
<script>${js}</script>
</body>
</html>
`;
fs.writeFileSync(path.join(here, 'index.html'), html);
console.log('wrote', concepts.length, 'concepts and index.html');
