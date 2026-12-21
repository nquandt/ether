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
    id: 'relay', name: 'Relay',
    line: 'A lowercase e whose stroke hands off to a node.',
    why: 'The e of Ether, drawn as one open stroke that ends by passing to a separate node, the way work moves from one computer to the next. It keeps the lowercase e the app already shows in its sidebar, so it is the smallest step from today.',
    stroke: [{ d: 'M6.5 16H25.5A9.5 9.5 0 1 0 20.75 24.23', w: 3.5 }],
    accent: '<circle cx="26.25" cy="25.75" r="2.75"/>',
  },
  {
    id: 'thread', name: 'Thread',
    line: 'One line that loops once, like a hand-written e, and ends at a node.',
    why: 'Threads are where people and agents work together, so the mark is one thread: it runs in, makes one loop (a hand-written e) and ends at a node. It is human and unhurried, with no network diagram in it.',
    stroke: [{ d: 'M4.5 22C12 22 22.5 18.5 22.5 11.5A6.5 6.5 0 0 0 9.5 11.5C9.5 19.5 14 25.5 21.5 25.5', w: 3.5 }],
    accent: '<circle cx="27" cy="25.5" r="2.75"/>',
  },
  {
    id: 'arch', name: 'Arch',
    line: 'An open doorway with a node inside: your own place.',
    why: 'An open arch is a place you own, and the node inside is the computer that runs your team there. It speaks to local-first and private, and the open floor keeps it a doorway that you can walk in and out of, not a box.',
    stroke: [{ d: 'M8 27.5V13.5A8 8 0 0 1 24 13.5V27.5', w: 3.5 }],
    accent: '<circle cx="16" cy="20.5" r="3.5"/>',
  },
  {
    id: 'tether', name: 'Tether',
    line: 'An epsilon of two bowls held by one short line.',
    why: 'The Greek epsilon is the first letter of aither, the root of the name; its two bowls are two machines and the middle stroke is the tether between them. It is typographic and quiet and still reads as an e for Ether.',
    stroke: [{ d: 'M21.32 6.6A6.5 5.5 0 1 0 16 15.25M16 15.25A7.5 6.25 0 1 0 22.14 25.08', w: 3.5 }],
    accentStroke: [{ d: 'M16 15.25H23.25', w: 3.5 }],
  },
  {
    id: 'cairn', name: 'Cairn',
    line: 'Three stacked stones; the top one leads.',
    why: 'A cairn is built by hand from what is at hand, and it marks the way for others: your own computers, stacked into one steady thing. The top stone in the accent color is the leader of the space; the shape is calm, still and unlike any network icon.',
    ink: '<ellipse cx="16" cy="25" rx="11.5" ry="4.75"/><ellipse cx="15.25" cy="14.5" rx="8.5" ry="4" transform="rotate(4 15.25 14.5)"/>',
    accent: '<ellipse cx="16.75" cy="5.6" rx="5.5" ry="3.25" transform="rotate(-7 16.75 5.6)"/>',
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
  for (const p of c.stroke || []) s += `<path d="${p.d}" fill="none" ${st('i', ink)} stroke-width="${p.w}" stroke-linecap="round" stroke-linejoin="round"/>`;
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
<header><span class="num">${i + 1}</span><div><h2>${c.name}</h2><p class="line">${c.line}</p></div></header>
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
.px16{display:none}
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
<title>Ether logo concepts · 2026-12-20</title>
<style>${css}</style>
</head>
<body>
<main>
<h1>Ether logo concepts</h1>
<p class="sub">2026-12-20 · five marks with the same "ether" wordmark · colors from the app theme (ink, and the blue accent for one detail) · nothing here replaces the app icons yet</p>
<nav>${concepts.map(c => `<a href="#${c.id}">${mark(c, DARK, wh(20))}${c.name}</a>`).join('')}</nav>
<div class="rec"><b>Recommendation: Cairn.</b> It is the most distinctive at 16 px (three solid shapes, no thin lines), it works in one color with no loss, and it carries the product's ideas without a diagram: your own computers stacked into one steady thing, with one leader on top. It is calm, which is the word the UI rules use most. Second choice: Relay, if the owner wants to keep the lowercase e the app shows today.</div>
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
