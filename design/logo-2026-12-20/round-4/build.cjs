// Round 4: thread marks that read as an e, more dot-first marks, and marks with no letter.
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
const orbitNode = (() => { // a node on an ellipse rx 12.5, ry 5.25, turned -25 degrees about (16,16)
  const t = -35 * Math.PI / 180, a = -25 * Math.PI / 180, x = 12.5 * Math.cos(t), y = 5.25 * Math.sin(t);
  return [rnd(16 + x * Math.cos(a) - y * Math.sin(a)), rnd(16 + x * Math.sin(a) + y * Math.cos(a))];
})();

const concepts = [
  // 1. Thread e: the e first, the thread feel second.
  {
    id: 'thread-e-round', name: 'Thread e, round', fam: 'Thread e',
    line: 'A round e whose terminal runs out flat along the bottom to the node.',
    why: 'A clear bar and an open counter make it an e at a glance; the bottom of the bowl keeps going as a thread until it reaches the node. One line, from the bar to the node.',
    stroke: [{ d: threadE(14, 15.5, 8.5, 21.5), w: 3.75 }],
    accent: dot(26.75, 24, 2.85),
  },
  {
    id: 'thread-e-slant', name: 'Thread e, slanted', fam: 'Thread e',
    line: 'The round thread e slanted 10°, a little lighter.',
    why: 'The same e with a light forward slant, so it feels written and moving while the bar and counter stay plain. The lighter stroke keeps the counter open despite the slant.',
    stroke: [{ d: slant(threadE(14, 15.5, 8.5, 21.5), 10, -0.25), w: 3.5 }],
    accent: dot(26.75, 24, 2.75, 10, -0.25),
  },
  {
    id: 'thread-e-geo', name: 'Thread e, geometric', fam: 'Thread e',
    line: 'A heavy geometric e; the terminal leaves the bowl as a straight line to a larger node.',
    why: 'The sturdiest of the set: a heavy, compact circle e whose terminal becomes a straight rail to the node. It holds best in a browser tab.',
    stroke: [{ d: threadE(13.75, 15.5, 8, 21.25), w: 4.5 }],
    accent: dot(27, 23.5, 3.25),
  },
  {
    id: 'thread-e-lead', name: 'Thread e, lead-in', fam: 'Thread e',
    line: 'A short entry tail rises into the bar; the e ends as a line to the node.',
    why: 'The line comes in from the lower left, becomes the bar, goes round and leaves to the node: the most thread-like of the set while the e stays upright and clear.',
    stroke: [{ d: threadE(16.5, 15.5, 7.75, 22.5, 'M3.5 22.5C6 22.5 6.25 15.5 8.75 15.5'), w: 3.75 }],
    accent: dot(27.75, 23.25, 2.75),
  },
  {
    id: 'thread-e-light', name: 'Thread e, light', fam: 'Thread e',
    line: 'A large, light e with a long exit line and a small node.',
    why: 'The calmest of the set: a big open e, a thin line and a small node at the end, for when the mark sits next to text. At 16 px it needs the heavier master (4.25 units).',
    stroke: [{ d: threadE(13.5, 15, 9.5, 22), w: 3.1 }],
    accent: dot(27, 24.5, 2.5),
  },
  // 2. Dot first: the node on the left of the e, no dot after it.
  {
    id: 'dot-bar-large', name: 'Dot alone, bar height', fam: 'Dot first',
    line: 'A large free node at bar height, then a plain e.',
    why: 'The simplest "• e": one large node and a plain e, nothing joining them. The node is as heavy as the e, so the two read as a pair at 16 px.',
    stroke: [{ d: plainE(20, 16, 8.25), w: 3.9 }],
    accent: dot(4.25, 16, 3.6),
  },
  {
    id: 'dot-baseline', name: 'Dot alone, baseline', fam: 'Dot first',
    line: 'The node rests on the baseline before the e, like a full stop that comes first.',
    why: 'Set on the ground line, the node looks like where the work starts from, and the e stands on the same line. It is quiet and typographic.',
    stroke: [{ d: plainE(20, 15, 8.25), w: 3.9 }],
    accent: dot(4.5, 22.25, 3.1),
  },
  {
    id: 'dot-xheight', name: 'Dot alone, x-height', fam: 'Dot first',
    line: 'A small node high at the left, level with the top of the e.',
    why: 'Up at the top, the node reads as a signal or a status light beside the e. It leaves the lower left open, which balances the open mouth of the e.',
    stroke: [{ d: plainE(19.5, 17, 8.5), w: 3.9 }],
    accent: dot(4.5, 8.5, 2.75),
  },
  {
    id: 'dot-joined-heavy', name: 'Dot joined, heavy', fam: 'Dot first',
    line: 'A heavy e and a large node on a short line into the bar.',
    why: 'The joined version of the dot-first idea at the heaviest weight: node, short line, bar, all one piece. It is the strongest at 16 px and as an app icon.',
    stroke: [{ d: plainE(20.5, 16, 7.75, 45, 5), w: 4.5 }],
    accent: dot(4.75, 16, 3.75),
  },
  {
    id: 'dot-line-light', name: 'Dot free, line, light', fam: 'Dot first',
    line: 'A small free node, a gap, then a long thin line into the bar of a light e.',
    why: 'The node and the e are linked by a line but not touching: a node that sends work across. The light weight suits it to larger sizes and print; it needs a heavier 16 px master.',
    stroke: [{ d: plainE(21, 16, 8, 45, 8), w: 3.25 }],
    accent: dot(3.5, 16, 2.4),
  },
  // 3. No letter.
  {
    id: 'handover', name: 'Handover', fam: 'No letter',
    line: 'Two nodes joined by one arc: work passes from one machine to the next.',
    why: 'The plainest picture of what Ether does: one node hands work over the arc to the next. Two dots and one curve, so it holds at any size.',
    stroke: [{ d: 'M7 19.5A9 9 0 0 1 25 19.5', w: 3.5 }],
    ink: dot(7, 19.5, 3.5),
    accent: dot(25, 19.5, 3.5),
  },
  {
    id: 'field', name: 'Field', fam: 'No letter',
    line: 'Three waves of one medium; the middle one carries the work.',
    why: 'Ether as the medium between things, as in the old idea of the ether: three calm waves, the middle one in the accent color for the thread of work running through it.',
    stroke: [{ d: 'M4.5 9C8.5 5.5 12 5.5 16 9S23.5 12.5 27.5 9M4.5 23C8.5 19.5 12 19.5 16 23S23.5 26.5 27.5 23', w: 3 }],
    accentStroke: [{ d: 'M4.5 16C8.5 12.5 12 12.5 16 16S23.5 19.5 27.5 16', w: 3 }],
  },
  {
    id: 'room', name: 'Room', fam: 'No letter',
    line: 'A space with one open corner; the node steps through it.',
    why: 'Your own space, private but not closed: the room has one open corner, and the node at it is an agent going out to work on another machine. Calm, square and app-icon friendly.',
    stroke: [{ d: 'M27 18.5V11A6 6 0 0 0 21 5H11A6 6 0 0 0 5 11V21A6 6 0 0 0 11 27H18.5', w: 3.5 }],
    accent: dot(24.5, 24.5, 3),
  },
  {
    id: 'orbit', name: 'Orbit', fam: 'No letter',
    line: 'Your space at the centre, one agent on its path around it.',
    why: 'The solid centre is your space; the ring is the path an agent takes across your machines and the cloud, and the node on it is the agent at work. It is the most dynamic of the set.',
    stroke: [{ d: 'M4.67 21.28A12.5 5.25 -25 1 1 27.33 10.72A12.5 5.25 -25 1 1 4.67 21.28', w: 2.5 }],
    ink: dot(16, 16, 5),
    accent: dot(orbitNode[0], orbitNode[1], 3),
  },
  {
    id: 'mesh', name: 'Mesh', fam: 'No letter',
    line: 'Three nodes joined in one closed loop; one leads.',
    why: 'Your machines join one mesh and each knows the others; the accent node leads the space. The closed loop makes it a group, not a diagram of arrows.',
    stroke: [{ d: 'M16 6.5L25.5 23.5H6.5Z', w: 2.75 }],
    ink: dot(6.5, 23.5, 3.5) + dot(25.5, 23.5, 3.5),
    accent: dot(16, 6.5, 3.75),
  },
];
// Earlier marks shown in the comparison row for reference (no files written).
const refIds = ['round-2/relay-bold', 'round-2/thread-bold', 'round-3/dot-gap', 'round-3/dot-joined', 'round-3/dot-rising', 'round-3/cursive-upright', 'round-3/cursive-12', 'round-3/cursive-20', 'round-3/cursive-italic', 'round-3/cursive-rising'];
const inner = f => fs.readFileSync(path.join(here, '..', f), 'utf8').replace(/^<svg[^>]*>/, '').replace(/<\/svg>\s*$/, '');
const refs = refIds.map(id => ({ id, name: id.split('/')[1].replace(/-/g, ' ') + ' (' + id.split('/')[0].replace('-', ' ') + ')', raw: { light: inner(id + '/mark.svg'), dark: inner(id + '/mark-dark.svg') } }));

// The wordmark "ether": a monoline lowercase, round caps, drawn on a 46-unit grid
// (x-height 24, baseline 40), weight close to the app's Inter semibold.
const WORD = {
  w: 113, h: 46, sw: 5,
  d: [
    'M3 28H22A9.5 9.5 0 1 0 19.22 34.72', // e
    'M34.5 11V31.5Q34.5 37.5 40.5 37.5H41.5M29.5 18.5H41.5', // t
    'M50 8V37.5M50 26A7.5 7.5 0 0 1 65 26V37.5', // h
    'M73.5 28H92.5A9.5 9.5 0 1 0 89.72 34.72', // e
    'M101 18.5V37.5M101 27A8.5 8.5 0 0 1 109.5 18.5', // r
  ].join(''),
};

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
  return s;
}
function word(col) {
  const ink = col ? col.ink : 'currentColor';
  return `<path d="${WORD.d}" fill="none" stroke="${ink}" stroke-width="${WORD.sw}" stroke-linecap="round" stroke-linejoin="round"/>`;
}
const svg = (vb, body, extra = '') => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${vb}"${extra}>${body}</svg>`;

const mark = (c, col, attrs = '') => svg('0 0 32 32', c.raw ? (col === DARK ? c.raw.dark : c.raw.light) : markBody(c, col), attrs);
// The app icon: a rounded tile in the dark theme, the mark inside the maskable safe zone
// (the mark is drawn in 4..28, so 24 units become 276 px of 512).
const appIcon = (c, attrs = '') => svg('0 0 512 512', `<rect width="512" height="512" rx="112" fill="${DARK.bg}"/><g transform="translate(72 72) scale(11.5)">${markBody(c, DARK)}</g>`, attrs);
// The favicon follows the browser theme.
const favicon = c => svg('0 0 32 32', `<style>.i{fill:${LIGHT.ink}}.is{stroke:${LIGHT.ink}}.a{fill:${LIGHT.accent}}.as{stroke:${LIGHT.accent}}` +
  `@media (prefers-color-scheme:dark){.i{fill:${DARK.ink}}.is{stroke:${DARK.ink}}.a{fill:${DARK.accent}}.as{stroke:${DARK.accent}}}</style>` + markBody(c, 'css'));
const lockup = (c, col, attrs = '') => svg('0 0 164 46',
  `<g transform="translate(0 2.2) scale(1.3)">${markBody(c, col)}</g><g transform="translate(51 -5)">${word(col)}</g>`, attrs);
const wordmark = (col, attrs = '') => svg(`0 0 ${WORD.w} ${WORD.h}`, word(col), attrs);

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
  for (const [f, s] of Object.entries(files)) fs.writeFileSync(path.join(dir, f), s + '\n');
}

// Preview page.
const sizes = [16, 32, 64, 180, 512];
const wh = n => ` width="${n}" height="${n}"`;
const otherApps = ['#6DBE8C', '#DDB063', '#E38EBB', '#5EC2BB', '#B49EEB', '#EC8B82', '#8DA9EE'];
function section(c, i) {
  const row = (col, fn) => sizes.map(n => `<figure>${fn(n)}<figcaption>${n}</figcaption></figure>`).join('');
  const tab = (t, col) => `<div class="tabbar ${t}"><div class="tab on">${mark(c, col, wh(16))}<span>Threads · Ether</span><i>×</i></div><div class="tab"><span class="ph-ic"></span><span>Pull request #42</span><i>×</i></div><div class="tab"><span class="ph-ic"></span><span>Docs</span><i>×</i></div></div>`;
  const home = t => {
    const tiles = otherApps.map((col, k) => `<div class="app"><div class="ico" style="background:${col}"></div><span>App ${k + 1}</span></div>`);
    tiles.splice(5, 0, `<div class="app"><div class="ico me">${appIcon(c, wh(60))}</div><span>Ether</span></div>`);
    return `<div class="phone ${t}"><div class="status"><span>9:41</span></div><div class="grid">${tiles.join('')}</div></div>`;
  };
  return `<section id="${c.id}">
<header><span class="num">${i + 1}</span><div><h2>${c.name} <small>${c.fam}</small></h2><p class="line">${c.line}</p></div></header>
<p class="why">${c.why}</p>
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


const REC = '<b>Notes for choosing.</b> Each group is on this page in the order thread e, dot first, no letter. <b>Small sizes:</b> the marks at 3.5 units or more hold at 16 px as drawn. Thread e, light (3.1) and Dot free, line, light (3.25) thin out at 16 px, so either one needs a 16 px master at 3.75 to 4 units. <b>Possible readings to weigh:</b> Thread e, lead-in can read as æ at 16 px; Orbit is close to a ringed planet; Mesh can read as a warning triangle; Handover can read as an arch or a magnet; Field can read as a water sign.';
const GROUPS = { 'Thread e': 'Thread marks that read as an e first', 'Dot first': 'Dot-first marks: the node on the left of the e', 'No letter': 'Marks with no letter' };
function compare(list) {
  const cell = (cls, col) => list.map(c => `<div class="${cls}"><div class="r">${mark(c, col, wh(16))}${mark(c, col, wh(32))}</div>${mark(c, col, wh(16) + ' class="px16"')}<span class="n">${c.name}</span></div>`).join('');
  return `<div class="cmp">${cell('light', LIGHT)}</div><div class="cmp">${cell('dark', DARK)}</div>`;
}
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
<title>Ether logo concepts, round 4 · 2026-12-20</title>
<style>${css}</style>
</head>
<body>
<main>
<h1>Ether logo concepts, round 4</h1>
<p class="sub">2026-12-20 · five thread marks that read as an e, five dot-first marks and five marks with no letter, with the same "ether" wordmark as before · colors from the app theme (ink, and the blue accent for one detail) · nothing here replaces the app icons yet</p>
<nav>${concepts.map(c => `<a href="#${c.id}">${mark(c, DARK, wh(20))}${c.name}</a>`).join('')}</nav>
<div class="rec">${REC}</div>
<h3>All round-4 marks side by side at 16 px and 32 px, light and dark</h3>${compare(concepts)}<h3>For reference: Relay bold and Thread bold (round 2), the dot-first and cursive marks (round 3)</h3>${compare(refs)}
<h3>The wordmark</h3>
<div class="locks"><div class="light">${wordmark(LIGHT, ' height="48"')}</div><div class="dark">${wordmark(DARK, ' height="48"')}</div><div class="light mono">${wordmark(null, ' height="48"')}</div><div class="dark mono">${wordmark(null, ' height="48"')}</div></div>
<p class="why">Lowercase, as the app writes its own mark (a lowercase e in the sidebar): soft, quiet, a tool for people rather than a brand that shouts. One monoline weight with round ends, close to Inter semibold, drawn as paths so no font is needed.</p>
${concepts.map((c, i) => (i === 0 || concepts[i - 1].fam !== c.fam ? `<h2 class="grp">${GROUPS[c.fam]}</h2>` : '') + section(c, i)).join('\n')}
</main>
<script>${js}</script>
</body>
</html>
`;
fs.writeFileSync(path.join(here, 'index.html'), html);
console.log('wrote', concepts.length, 'concepts and index.html');
