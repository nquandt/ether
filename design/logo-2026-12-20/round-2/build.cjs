// Round 2: variations of Relay and Thread, and two hybrids.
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
const concepts = [
  {
    id: 'relay-bold', name: 'Relay bold', fam: 'Relay',
    line: 'Relay with a heavier stroke and a larger node, set a little further off.',
    why: 'The round-1 Relay at 4.25 instead of 3.5 units, so the counter and the node stay open at 16 px. The gap to the node is wider, so the hand-off still reads when the mark is small.',
    stroke: [{ d: 'M6.5 16H25.5A9.5 9.5 0 1 0 20.01 24.61', w: 4.25 }],
    accent: '<circle cx="26.75" cy="26.25" r="3.1"/>',
  },
  {
    id: 'relay-inline', name: 'Relay inline', fam: 'Relay',
    line: 'Flat terminals; the node sits in the open mouth of the e, on its circle.',
    why: 'The node is part of the ring of the e: the stroke stops, the node carries on along the same circle. The flat ends are crisp on the pixel grid and give the mark a quieter, more technical feel.',
    stroke: [{ d: 'M6.5 16H25.5A9.5 9.5 0 1 0 18.46 25.18', w: 3.75, cap: 'butt' }],
    accent: '<circle cx="23.49" cy="21.85" r="2.6"/>',
  },
  {
    id: 'relay-ball', name: 'Relay ball', fam: 'Relay',
    line: 'The node is joined to the stroke as a ball terminal.',
    why: 'Here the hand-off has already happened: the stroke ends in the node. In one color it is a plain ball-terminal e, so it is the most type-like of the set and the easiest to read at any size.',
    stroke: [{ d: 'M6.5 16H25.5A9.5 9.5 0 1 0 22.11 23.28', w: 3.75 }],
    accent: '<circle cx="22.11" cy="23.28" r="3.5"/>',
  },
  {
    id: 'thread-bold', name: 'Thread bold', fam: 'Thread',
    line: 'Thread with a heavier stroke and a larger loop.',
    why: 'The round-1 Thread with the loop opened up and the stroke at 4.25, so the loop keeps a clear hole at 16 px. The crossing stays, which is what makes it a thread and not a letter.',
    stroke: [{ d: 'M4 22.5C11.5 22.5 23 19 23 12A7 7 0 0 0 9 12C9 20.5 14 25.75 20.5 25.75', w: 4.25 }],
    accent: '<circle cx="27" cy="25.75" r="3"/>',
  },
  {
    id: 'thread-spiral', name: 'Thread spiral', fam: 'Thread',
    line: 'The thread starts inside the loop: no crossing, an open counter.',
    why: 'Without the crossing, the line curls once and leaves, like a spiral e. Fewer overlaps means fewer muddy pixels at 16 px, and it reads as an e more readily than the looped version.',
    stroke: [{ d: 'M15.5 20C19.5 18.75 23 16 23 11.5A6.75 6.75 0 0 0 9.5 11.5C9.5 20 14 25.5 21 25.5', w: 3.75 }],
    accent: '<circle cx="27" cy="25.5" r="2.85"/>',
  },
  {
    id: 'thread-ball', name: 'Thread ball', fam: 'Thread',
    line: 'The looped thread ends in the node, a ball terminal.',
    why: 'The thread runs in, loops once and ends in the node, with no gap. One fewer separate shape makes it calmer and keeps it in one piece at small sizes.',
    stroke: [{ d: 'M4.5 22C12 22 22.5 18.5 22.5 11.5A6.5 6.5 0 0 0 9.5 11.5C9.5 19.5 14 25.5 23 25.5', w: 3.75 }],
    accent: '<circle cx="24.5" cy="25.5" r="3.4"/>',
  },
  {
    id: 'hybrid-through', name: 'Through-line', fam: 'Hybrid',
    line: "Relay's round e, but its crossbar runs in from outside as one thread, then hands off to the node.",
    why: 'One line comes in from the left, becomes the bar of the e, goes round once and hands its work to the node. It keeps the geometric e of Relay and adds the single running line of Thread.',
    stroke: [{ d: 'M3 16H27A8.5 8.5 0 1 0 22.09 23.7', w: 3.75 }],
    accent: '<circle cx="28" cy="26.25" r="2.85"/>',
  },
  {
    id: 'hybrid-sweep', name: 'Sweep', fam: 'Hybrid',
    line: 'A line sweeps up from the baseline into the bar of a round e, goes round, and hands off.',
    why: 'The lead-in rises like a hand-written stroke and crosses into a geometric bowl, so it is Thread at the start and Relay at the end. The hand-off node in the mouth of the e keeps the idea of work passing on.',
    stroke: [{ d: 'M3.5 25.5C8.5 25.5 9 16 14 16H27A8.5 8.5 0 1 0 22.09 23.7', w: 3.75 }],
    accent: '<circle cx="28" cy="26.25" r="2.85"/>',
  },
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
const lockup = (c, col, attrs = '') => svg('0 0 161 46',
  `<g transform="translate(0 2.2) scale(1.3)">${markBody(c, col)}</g><g transform="translate(48 -5)">${word(col)}</g>`, attrs);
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


const REC = '<b>Top pick: Relay bold.</b> In the side-by-side row it is the clearest of the eight at 16 px: an open, even e and a node that stays a separate dot, so the hand-off still reads in a browser tab. <b>Runner-up: Thread bold.</b> It is the Thread with the most character that still holds at 16 px: the heavier stroke keeps the loop open and the crossing distinct. <b>Small sizes:</b> Relay bold and Thread bold need no separate small-size master. The 3.75-unit Thread shapes (Thread spiral, Thread ball, Sweep) fill in at 16 px; if one of them is picked, its favicon needs a 16 px master at 4.25 to 4.5 units.';
function compare() {
  const cell = (cls, col) => concepts.map(c => `<div class="${cls}"><div class="r">${mark(c, col, wh(16))}${mark(c, col, wh(32))}</div>${mark(c, col, wh(16) + ' class="px16"')}<span class="n">${c.name}</span></div>`).join('');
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
.cmp{display:grid;grid-template-columns:repeat(8,1fr);gap:8px;margin-bottom:8px}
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
<title>Ether logo concepts, round 2 · 2026-12-20</title>
<style>${css}</style>
</head>
<body>
<main>
<h1>Ether logo concepts, round 2</h1>
<p class="sub">2026-12-20 · three Relay variations, three Thread variations and two hybrids, with the same "ether" wordmark as round 1 · colors from the app theme (ink, and the blue accent for one detail) · nothing here replaces the app icons yet</p>
<nav>${concepts.map(c => `<a href="#${c.id}">${mark(c, DARK, wh(20))}${c.name}</a>`).join('')}</nav>
<div class="rec">${REC}</div>
<h3>All eight side by side: 16 px and 32 px, light and dark</h3>${compare()}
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
