// Round 3: cursive e marks in one line, and dot-first marks (the node, then the e).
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
// Cursive marks are drawn upright with cubic curves only, then slanted here by a
// shear about the centre line (y = 16): exact for curves, and the node stays round.
function slant(d, deg, dx = 0) {
  const t = Math.tan(deg * Math.PI / 180), r = n => Math.round(n * 100) / 100;
  return d.replace(/(-?\d+(?:\.\d+)?)[ ,](-?\d+(?:\.\d+)?)/g, (m, x, y) => `${r(+x + (16 - +y) * t + dx)} ${r(+y)}`);
}
const dot = (x, y, r, deg = 0, dx = 0) => `<circle cx="${Math.round((x + (16 - y) * Math.tan(deg * Math.PI / 180) + dx) * 100) / 100}" cy="${y}" r="${r}"/>`;

// The upright cursive e: entry from the lower left, one loop, exit along the baseline.
const E1 = 'M4.5 22C10 22 20 19.5 21.75 13C22.75 9 20 5.5 16 5.5C11.75 5.5 9.25 9.25 9.25 14C9.25 21 13.5 26 19.75 26';
const concepts = [
  {
    id: 'cursive-upright', name: 'Cursive upright', fam: 'Cursive',
    line: 'An upright hand-written e in one line, handing off to a node.',
    why: 'The calmest of the cursive set: no slant, a round loop and a flat exit that hands off to the node. Drawn at 4 units it keeps the loop open at 16 px.',
    stroke: [{ d: E1, w: 4 }],
    accent: dot(26.25, 26, 2.9),
  },
  {
    id: 'cursive-12', name: 'Cursive 12°', fam: 'Cursive',
    line: 'Slanted 12°, with a small upward flick at the exit before the node.',
    why: 'A light slant, as in quick handwriting, and a short rising flick at the end that points to the node. It feels written rather than set, and is still upright enough to sit in a square icon.',
    stroke: [{ d: slant('M4.5 22C10 22 20 19.5 21.75 13C22.75 9 20 5.5 16 5.5C11.75 5.5 9.25 9.25 9.25 14C9.25 21 13.5 26 18.5 26C20.25 26 21.5 25.25 22.5 24.25', 12, -0.5), w: 4 }],
    accent: dot(26.75, 21.75, 2.75, 12, -0.5),
  },
  {
    id: 'cursive-20', name: 'Cursive 20°', fam: 'Cursive',
    line: 'Slanted 20°, a larger loop, the node joined to the end of the line.',
    why: 'A larger loop gives the most open counter of the set, and the node is joined to the exit as a ball, so the mark is one piece. The slant gives it forward movement.',
    stroke: [{ d: slant('M4 22.5C9.5 22.5 21 20 22.75 12.5C23.75 8 20.5 4.5 15.75 4.5C11 4.5 8.5 8.75 8.5 14C8.5 21.5 13 26.25 20.5 26.25', 20, -1), w: 4 }],
    accent: dot(21.75, 26.25, 3.4, 20, -1),
  },
  {
    id: 'cursive-italic', name: 'Cursive italic', fam: 'Cursive',
    line: 'A steep 28° italic with a narrow loop and a long exit to the node.',
    why: 'The most like a pen: a narrow loop and a long, low exit that runs out to the node. It has the most character, but the narrow loop needs the heavier small-size master at 16 px.',
    stroke: [{ d: slant('M5 22C10 22 18.5 19.5 19.75 13C20.5 9 18.5 5.5 15.5 5.5C12.25 5.5 10.25 9.25 10.25 14C10.25 21 13.5 26 21.5 26', 28, -1.5), w: 4 }],
    accent: dot(27.25, 26, 2.75, 28, -1.5),
  },
  {
    id: 'cursive-rising', name: 'Cursive rising', fam: 'Cursive',
    line: 'A long rising entry stroke from the baseline, slanted 8°, into a round loop.',
    why: 'The entry starts low at the left and climbs straight into the loop, as joined-up writing does, so the line clearly comes from somewhere and goes to the node. The loop sits higher, which leaves a clean, open baseline.',
    stroke: [{ d: slant('M3.5 27C9 25 17.5 19.5 21 14C23.25 10.5 21.5 5 16.25 5C11.75 5 9.5 8.75 9.5 13.5C9.5 20.5 13.5 25.5 20 25.5', 8, -0.5), w: 4 }],
    accent: dot(26.25, 25.5, 2.85, 8, -0.5),
  },
  {
    id: 'dot-gap', name: 'Dot, gap', fam: 'Dot first',
    line: 'A node, a small gap, then the line leaves it and becomes the bar of the e.',
    why: 'Reads as "• e": the node comes first and the e grows out of it. The gap keeps the node a separate thing, a computer that starts the work.',
    stroke: [{ d: 'M10.25 16H28.25A7.75 7.75 0 1 0 25.98 21.48', w: 3.9 }],
    accent: dot(3.6, 16, 3.1),
  },
  {
    id: 'dot-joined', name: 'Dot, joined', fam: 'Dot first',
    line: 'A larger node with the line attached; the line runs into the bar of the e.',
    why: 'The node and the e are one piece: the line starts in the node and turns into the e. It is the sturdiest of the three at 16 px.',
    stroke: [{ d: 'M5 16H28.25A8 8 0 1 0 25.91 21.66', w: 3.9 }],
    accent: dot(5, 16, 3.5),
  },
  {
    id: 'dot-rising', name: 'Dot, rising', fam: 'Dot first',
    line: 'The node sits low at the left; the line climbs from it into the bar of the e.',
    why: 'The line leaves the node at the baseline and rises into the e, like the entry stroke of joined-up writing, so it carries some of Thread into the dot-first idea. The node is attached at the lower left, away from the bar, so the e itself stays uncluttered.',
    stroke: [{ d: 'M4.25 25.25C9 23.75 10.25 16 13.5 16H28.25A7.75 7.75 0 1 0 25.98 21.48', w: 3.9 }],
    accent: dot(4, 25.5, 2.9),
  },
];
// Round-2 marks shown in the comparison row for reference (no files written).
const refs = [
  { id: 'r2-relay-bold', name: 'Relay bold (round 2)', stroke: [{ d: 'M6.5 16H25.5A9.5 9.5 0 1 0 20.01 24.61', w: 4.25 }], accent: '<circle cx="26.75" cy="26.25" r="3.1"/>' },
  { id: 'r2-thread-bold', name: 'Thread bold (round 2)', stroke: [{ d: 'M4 22.5C11.5 22.5 23 19 23 12A7 7 0 0 0 9 12C9 20.5 14 25.75 20.5 25.75', w: 4.25 }], accent: '<circle cx="27" cy="25.75" r="3"/>' },
];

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

const mark = (c, col, attrs = '') => svg('0 0 32 32', markBody(c, col), attrs);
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


const REC = '<b>Top pick: Dot, rising.</b> It joins the two ideas the owner liked, the node of Relay and the running line of Thread: the line leaves the node at the baseline and climbs into a plain e, which stays clear at 16 px. <b>Runner-up: Cursive upright.</b> It is the most legible of the cursive marks at 16 px: the loop stays open and the node stays apart. <b>Small sizes:</b> every mark is drawn at 3.9 to 4 units, and that holds at 16 px for all of them but Cursive italic. Its narrow loop fills in, so if it is picked, its favicon needs a 16 px master at 4.5 units. <b>Tried and dropped:</b> a dot-first e whose line runs into the bowl rather than the bar. A one-stroke e that enters the bowl from the left has to open at the lower left, so it reads as a mirrored e.';
function compare() {
  const cell = (cls, col) => [...concepts, ...refs].map(c => `<div class="${cls}"><div class="r">${mark(c, col, wh(16))}${mark(c, col, wh(32))}</div>${mark(c, col, wh(16) + ' class="px16"')}<span class="n">${c.name}</span></div>`).join('');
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
<title>Ether logo concepts, round 3 · 2026-12-20</title>
<style>${css}</style>
</head>
<body>
<main>
<h1>Ether logo concepts, round 3</h1>
<p class="sub">2026-12-20 · five cursive e marks and three dot-first marks, with the same "ether" wordmark as rounds 1 and 2 · colors from the app theme (ink, and the blue accent for one detail) · nothing here replaces the app icons yet</p>
<nav>${concepts.map(c => `<a href="#${c.id}">${mark(c, DARK, wh(20))}${c.name}</a>`).join('')}</nav>
<div class="rec">${REC}</div>
<h3>All round-3 marks side by side at 16 px and 32 px, light and dark, with Relay bold and Thread bold from round 2 at the right</h3>${compare()}
<h3>The wordmark</h3>
<div class="locks"><div class="light">${wordmark(LIGHT, ' height="48"')}</div><div class="dark">${wordmark(DARK, ' height="48"')}</div><div class="light mono">${wordmark(null, ' height="48"')}</div><div class="dark mono">${wordmark(null, ' height="48"')}</div></div>
<p class="why">Lowercase, as the app writes its own mark (a lowercase e in the sidebar): soft, quiet, a tool for people rather than a brand that shouts. One monoline weight with round ends, close to Inter semibold, drawn as paths so no font is needed.</p>
${concepts.map(section).join('\n')}
</main>
<script>${js}</script>
</body>
</html>
`;
fs.writeFileSync(path.join(here, 'index.html'), html);
console.log('wrote', concepts.length, 'concepts and index.html');
