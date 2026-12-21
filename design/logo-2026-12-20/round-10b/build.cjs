// Round 10b: "ether" with the thread-type e marks of rounds 1 to 4 (without the node) as the first e. Each entry is a full wordmark ("ether")
// whose first glyph is the mark, so the icon is that glyph cut out of the word.
// Usage: node build.cjs   (writes <entry>/*.svg and index.html next to this file)
// Marks are drawn by hand on a 32-unit grid; the print letters come from the earlier
// 46-unit wordmark and take the mark's weight; the loose letters are drawn in mark units.
const fs = require('fs'), path = require('path');
const here = __dirname;

// Theme colors from web/src/styles/ether.css.
const LIGHT = { bg: '#FFFFFF', canvas: '#F4F4F6', ink: '#18191C', accent: '#3D5CC2', muted: '#51545C' };
const DARK = { bg: '#131417', canvas: '#0C0D0F', ink: '#E4E5E8', accent: '#7B98E6', muted: '#A0A3AB' };

// Helpers: circle arcs as cubic curves (so a shear stays exact), a shear about y = 16, nodes.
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

// A single-storey a: a round bowl and a stem on its right side.
const aBowl = (cx, cy, r) => `M${cx + r} ${cy}` + arc(cx, cy, r, 0, 360);

// ---------------------------------------------------------------------------
// Print letters "ether" from the earlier wordmark (46-unit grid, x-height stroke
// centres 18.5..37.5). The mark is scaled so its x-height lands on the same lines,
// and the letters take the mark's stroke weight (times that scale).
const LET = {
  e1: { d: 'M3 28H22A9.5 9.5 0 1 0 19.22 34.72', l: 3 },
  t: { d: 'M34.5 11V31.5Q34.5 37.5 40.5 37.5H41.5M29.5 18.5H41.5', l: 29.5 },
  h: { d: 'M50 8V37.5M50 26A7.5 7.5 0 0 1 65 26V37.5', l: 50 },
  e2: { d: 'M73.5 28H92.5A9.5 9.5 0 1 0 89.72 34.72', l: 73.5 },
  r: { d: 'M101 18.5V37.5M101 27A8.5 8.5 0 0 1 109.5 18.5', l: 101, r: 109.5 },
};
const E1_END = [19.22, 34.72], R_END = [109.5, 18.5];

// ---------------------------------------------------------------------------
// Loose cursive letters for the loose-thread wordmarks, in mark units (x-height
// 8..24). Each starts at (x, 22) and ends where the next one starts.
const LOOSE = {
  e: x => ({ d: `C${x + 4} 22 ${x + 10} 18 ${x + 10} 13C${x + 10} 9.5 ${x + 5} 9 ${x + 4} 13C${x + 3} 17.5 ${x + 5} 23.75 ${x + 10} 23.75C${x + 12} 23.75 ${x + 13.5} 23 ${x + 14.5} 22`, x: x + 14.5 }),
  t: x => ({ d: `C${x + 2} 21 ${x + 4} 14 ${x + 5.5} 3C${x + 5.25} 10 ${x + 4.75} 18 ${x + 5.25} 21C${x + 5.75} 24 ${x + 8.5} 24 ${x + 11} 22`, x: x + 11, extra: `M${x + 1.5} 9.75C${x + 4.5} 9.25 ${x + 7.5} 9 ${x + 10} 9.25` }),
  h: x => ({ d: `C${x + 3} 19 ${x + 7} 8 ${x + 7} 3.5C${x + 7} 0.5 ${x + 4} 0.5 ${x + 4} 4C${x + 4} 10 ${x + 3.5} 18 ${x + 3.5} 24C${x + 4.5} 16 ${x + 7} 12 ${x + 10} 12C${x + 13} 12 ${x + 13} 15 ${x + 12.75} 19C${x + 12.5} 23 ${x + 14} 24 ${x + 17} 22`, x: x + 17 }),
  r: x => ({ d: `C${x + 2} 19 ${x + 3} 14 ${x + 3.5} 10.5C${x + 3.5} 15 ${x + 3.5} 20 ${x + 3.5} 24C${x + 3.5} 17 ${x + 6} 12.5 ${x + 10} 12`, x: x + 10, end: [x + 10, 12] }),
};
function looseWord(x, letters) {
  let d = '', extra = '', end = null;
  for (const k of letters) { const L = LOOSE[k](x); d += L.d; if (L.extra) extra += L.extra; x = L.x; if (L.end) end = L.end; }
  return { d, extra, end, x };
}

// Loose glyphs: [path from its start to the exit at (ex, 22)], in mark units.
const LA = 'M20.5 10.5C18 7.75 12.5 7.5 9.25 10.75C6 14 6.25 21.75 10.5 23.5C14.5 25 18.5 20.5 20.5 9.5C20.25 15 19.75 21.5 21.5 23.25C23 24.5 25.5 23.25 27 22';
const LA_LEAD = 'M2.75 23.5C7 23 10 12.5 15 9.5C17.5 8 19.5 8.5 20.5 10.5' + LA.slice(LA.indexOf('C'));
const LAE = 'M14.5 10.5C12.5 8 8.5 8 6.25 11C4 14 4.25 21.5 7.75 23.25C10.75 24.5 13.5 21 14.5 10C14.25 15 14 20.5 15.5 21.5C19 20.5 24 17 24 13C24 9.5 19 9 18 13C17 17.5 19 23.75 24 23.75C26 23.75 27.5 23 28.5 22';
const LAE_LEAD = 'M1.5 22.5C4.5 22 6.5 15 9.5 10.5' ; // drawn into the top of the a, used with LAE_B
const LAE_B = 'M9.5 10.5C11.5 8 13.75 8.5 14.5 10.5' + LAE.slice(LAE.indexOf('C'));

// ---------------------------------------------------------------------------
// The entries. mark: the icon glyph on the 32 grid. word: how the full name is built.
// print words: xh = [top, bottom] of the glyph x-height in mark units, left/right =
// outer extent of the glyph, gap = space before the letters, track = extra letter spacing.
// ---------------------------------------------------------------------------
// The thread e, alone: the e of the thread æ (round 8, entry 3; round 9). Options:
//   r (bowl radius), sx (width factor), w, tilt (bar angle in degrees, left end lower),
//   term: 'thread' (the bowl runs on round the bottom and out as the tail) or 'open' (an
//         open terminal; the thread comes in from the left along the baseline and rises
//         into the bar), tail: { kind: 'straight' | 'up', len }, lead (open: lead length),
//   underT (the wordmark tail runs on under the t), skew (degrees).
const ellX = (d, cx, f) => f === 1 ? d : d.replace(/(-?\d+(?:\.\d+)?) (-?\d+(?:\.\d+)?)/g, (m, x, y) => `${rnd(cx + (+x - cx) * f)} ${y}`);
function threadE1(o) {
  const cy = 16, r = o.r, T = cy - r, B = cy + r, rx = r * o.sx, x0 = o.term === 'open' ? o.lead : 0, ce = x0 + rx, a = o.tilt || 0;
  const [bx, by] = at(ce, cy, r, -a), lx = rnd(ce - (bx - ce) * o.sx), ly = rnd(2 * cy - by), rxp = rnd(ce + (bx - ce) * o.sx);
  const tail = X => o.tail.kind === 'up' ? `H${rnd(X + rx * 0.6 + o.tail.len)}Q${rnd(X + rx * 0.6 + o.tail.len + 2.5)} ${B} ${rnd(X + rx * 0.6 + o.tail.len + 3)} ${rnd(B - 3.5)}` : `H${rnd(X + o.tail.len)}`;
  let d;
  if (o.term === 'open') {
    const p = ce - rx; // the bar's left end
    d = `M0 ${rnd(B)}H${rnd(p - o.lead * 0.55)}C${rnd(p - o.lead * 0.05)} ${rnd(B)} ${rnd(p - o.lead * 0.25)} ${ly} ${rnd(p + 0.5)} ${ly}H${rxp}` + ellX(arc(ce, cy, r, -a, -315), ce, o.sx);
  } else {
    d = `M${lx} ${ly}H${rxp}`.replace(`H${rxp}`, a ? `L${rxp} ${rnd(by)}` : `H${rxp}`) + ellX(arc(ce, cy, r, -a, -270), ce, o.sx) + tail(ce);
  }
  return { d, w: o.w, T, B, r, tailFrom: ce };
}
function bbox(d, w, skew = 0) {
  const t = Math.tan(skew * Math.PI / 180); let x = 0, y = 0, lo = 1e9, hi = -1e9;
  const put = (px, py) => { const sx = px + (16 - py) * t; lo = Math.min(lo, sx); hi = Math.max(hi, sx); };
  for (const [, c, args] of d.matchAll(/([MHVCQL])([^MHVCQL]*)/g)) {
    const n = args.trim().split(/[ ,]+/).map(Number);
    if (c === 'H') { x = n[0]; put(x, y); } else if (c === 'V') { y = n[0]; put(x, y); }
    else for (let i = 0; i < n.length; i += 2) { x = n[i]; y = n[i + 1]; put(x, y); }
  }
  return [lo - w / 2, hi + w / 2];
}
const shiftX = (d, dx) => d.replace(/([MHVCQL])([^MHVCQL]*)/g, (m, c, args) => {
  const n = args.trim().split(/[ ,]+/).map(Number);
  return c + (c === 'V' ? n : n.map((v, i) => c === 'H' || i % 2 === 0 ? rnd(v + dx) : v)).join(' ');
});
function fitE(o, room) {
  for (let r = o.r; ; r -= 0.125) {
    const g = threadE1(Object.assign({}, o, { r })), [l, rr] = bbox(g.d, g.w, o.skew);
    if (rr - l <= room || r < 3) { const dx = rnd(16 - (l + rr) / 2); return Object.assign(g, { d: shiftX(g.d, dx), left: l + dx, right: rr + dx, dx }); }
  }
}
const REG = 3.25, MED = 3.75;
const BASE = { term: 'thread', tail: { kind: 'straight', len: 3 }, w: REG, sx: 1, r: 9, tilt: 0, skew: 0 };
const DEFS = [
  { hold: "Holds as drawn, no master: one bowl has room for its counter, and the tail shows as a short line.", id: 'terminal', name: 'Thread e, the terminal as the thread', o: {},
    note: 'The e of the thread æ as it was: the bowl runs on round the bottom and straight out. Regular weight, round, level bar.' },
  { hold: "Holds as drawn, no master. At 16 px the tail is barely there, so it reads as a plain bold e.", id: 'short', name: 'Thread e, short tail, medium', o: { w: MED, tail: { kind: 'straight', len: 1 } },
    note: 'The tail only just clears the bowl, so the e is nearly round and sits large in the square.' },
  { hold: "Holds as drawn, no master, but the e is smaller in the square because the tail takes width.", id: 'long', name: 'Thread e, long tail', o: { tail: { kind: 'straight', len: 6 } },
    note: 'The thread runs well out past the e, so the mark reads as a line as much as a letter. The e is smaller in the icon.' },
  { hold: "Holds as drawn, no master: the flick shows as a hook at the lower right.", id: 'up', name: 'Thread e, tail curving up, medium', o: { w: MED, tail: { kind: 'up', len: 1 } },
    note: 'The tail flicks up past the bowl, like a pen lifting off.' },
  { hold: "Holds as drawn, no master (the icon is the same as the medium straight tail; only the wordmark differs).", id: 'under-t', name: 'Thread e, tail under the t, medium', o: { w: MED, tail: { kind: 'straight', len: 3 }, underT: true },
    note: 'As round 9, entry 5: in the wordmark the tail runs on under the t and into its foot. The icon keeps a straight tail.' },
  { hold: "Holds as drawn, no master. The tilt of the bar is about half a pixel at 16 px, so it shows only from 32 px.", id: 'narrow-tilt', name: 'Thread e, narrow, tilted bar, medium', o: { w: MED, sx: 0.88, tilt: 8, tail: { kind: 'straight', len: 3 } },
    note: 'The e at 88% width, with the bar tilted 8° (left end lower), which gives the e a forward lean without slanting it.' },
  { hold: "Needs a master: the lead-in becomes a smudge at the foot. The master has a shorter lead and a larger e.", master: { lead: 4.5 }, id: 'open', name: 'Thread e, open terminal, thread in from the left, medium', o: { w: MED, term: 'open', lead: 9 },
    note: 'The open-terminal e of the one-stroke æ (round 9, entry 4): the thread comes in along the baseline and rises into the bar; the e ends open.' },
  { hold: "Holds as drawn, no master, a little soft on the slanted edges.", id: 'slant', name: 'Thread e, slanted 9°, medium', o: { w: MED, skew: 9, tail: { kind: 'straight', len: 3 } },
    note: 'The first entry at medium weight, slanted 9°, wordmark and all.' },
];
const MASTER_O = { r: 10, w: 3.25 };
const entries = DEFS.map(D => {
  const o = Object.assign({}, BASE, D.o);
  const build = (oo, room) => {
    const g = fitE(oo, room);
    const c = { mark: { stroke: [{ d: g.d, w: g.w }] }, skew: oo.skew };
    c.word = { kind: 'print', letters: 'ther', xh: [g.T, g.B], left: g.left, right: g.right, gap: 1.75, track: 0 };
    if (oo.underT) { c.word.right = bbox(g.d.replace(/H[\d.]+$/, ''), g.w)[1]; c.word.underT = { x: g.tailFrom + g.dx, y: g.B }; }
    return c;
  };
  const c = Object.assign(build(o, 28), { id: D.id, name: D.name, note: D.note, hold: D.hold || '', fam: 1 });
  if (D.master) c.master = build(Object.assign({}, o, MASTER_O, D.master), 30.5);
  return c;
});

// ---------------------------------------------------------------------------
// Rendering. col: theme colors, null for one color (currentColor), 'css' for the favicon.
function paint(col) {
  const css = col === 'css';
  const ink = css ? '' : col ? col.ink : 'currentColor', acc = css ? '' : col ? col.accent : 'currentColor';
  return { st: (k, v) => css ? `class="${k}s"` : `stroke="${k === 'a' ? acc : ink}"`, fl: k => css ? `class="${k}"` : `fill="${k === 'a' ? acc : ink}"`, ink, acc };
}
const sp = (d, w, P) => `<path d="${d}" fill="none" ${P.st('i')} stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round"/>`;

// The loose glyph and word (mark units). The exit of the glyph is at its last point.
function looseParts(L) {
  const s = L.slant || 0, exit = L.glyph.match(/(-?[\d.]+) (-?[\d.]+)$/).slice(1).map(Number);
  const word = looseWord(exit[0], L.letters.split(''));
  return {
    glyph: slant(L.glyph, s), glyphNode: L.node ? dot(exit[0] + 1.75, exit[1] - 0.75, L.node, s) : '',
    word: slant(L.glyph + word.d, s) + (word.extra ? slant(word.extra, s) : ''),
    wordNode: L.node ? dot(word.end[0] + 1.25, word.end[1] - 1.5, L.node, s) : '',
    right: word.x + 6 + Math.tan(s * Math.PI / 180) * 12,
  };
}

function markBody(c, col, noSkew = false) {
  const P = paint(col);
  if (c.loose) { const L = looseParts(c.loose); return sp(L.glyph, c.loose.w, P) + (L.glyphNode ? `<g ${P.fl('a')}>${L.glyphNode}</g>` : ''); }
  const m = c.mark;
  let s = '';
  for (const p of m.stroke) s += sp(p.d, p.w, P);
  if (m.accent) s += `<g ${P.fl('a')}>${m.accent}</g>`;
  if (m.tx) s = `<g transform="translate(${m.tx} 0)">${s}</g>`;
  return c.skew && !noSkew ? `<g transform="translate(0 16) skewX(${-c.skew}) translate(0 -16)">${s}</g>` : s;
}

// The full wordmark. Returns [viewBox, body].
function wordBody(c, col) {
  const P = paint(col);
  if (c.loose) {
    const L = looseParts(c.loose);
    const body = sp(L.word, c.loose.w, P) + (L.wordNode ? `<g ${P.fl('a')}>${L.wordNode}</g>` : '');
    return [`-3 -2 ${rnd(L.right + 3)} 30`, body];
  }
  const W = c.word, k = 19 / (W.xh[1] - W.xh[0]), ty = 18.5 - W.xh[0] * k, sw = rnd(c.mark.stroke[0].w * k);
  const ox = 1 - W.left * k, keys = W.letters === 'ether' ? ['e1', 't', 'h', 'e2', 'r'] : ['t', 'h', 'e2', 'r'];
  const first = LET[keys[0]], dx = rnd(ox + W.right * k + W.gap - (first.l - sw / 2)) - (W.letters === 'ether' ? 0 : 0);
  const ut = W.underT ? `<path d="M${rnd(W.underT.x)} ${W.underT.y}H${rnd((dx + 34.5 - ox) / k)}" fill="none" ${P.st('i')} stroke-width="${c.mark.stroke[0].w}" stroke-linecap="round"/>` : '';
  let s = `<g transform="translate(${rnd(ox)} ${rnd(ty)}) scale(${rnd(k * 1000) / 1000})">${markBody(c, col, true)}${ut}</g>`;
  const L0 = s.length;
  // both: the second e is the mark again, at the place of the print e; the r moves to make room.
  const gx = rnd(dx + LET.e2.l - sw / 2 - W.left * k), gw = (W.right - W.left) * k, rShift = W.both ? rnd(gx + W.left * k + gw + W.gap - (dx + LET.r.l - sw / 2)) : 0;
  keys.forEach((key, i) => {
    if (W.both && key === 'e2') { s += `<g transform="translate(${gx} ${rnd(ty)}) scale(${rnd(k * 1000) / 1000})">${markBody(c, col, true)}</g>`; return; }
    s += `<path transform="translate(${rnd(dx + (key === 'r' ? rShift : 0))} 0)" d="${LET[key].d}" fill="none" ${P.st('i')} stroke-width="${sw}" stroke-linecap="round" stroke-linejoin="round"/>`;
  });
  if (c.wordSkew) s = s.slice(0, L0) + `<g transform="translate(0 28) skewX(${-c.wordSkew}) translate(0 -28)">${s.slice(L0)}</g>`;
  const tr = i => dx + i * W.track + (i === keys.length - 1 ? rShift : 0);
  if (W.extra === 'e1') s += `<circle cx="${rnd(E1_END[0] + tr(0))}" cy="${E1_END[1]}" r="${rnd(sw * 0.62)}" ${P.fl('a')}/>`;
  if (W.extra === 'r') s += `<circle cx="${rnd(R_END[0] + tr(keys.length - 1) + 0.75)}" cy="${R_END[1] - 0.5}" r="${rnd(sw * 0.62)}" ${P.fl('a')}/>`;
  const w = rnd(tr(keys.length - 1) + LET.r.r + sw / 2 + (W.extra === 'r' ? 2.5 : 0) + 1 + (c.wordSkew ? (28 - 18.5 + sw / 2) * Math.tan(c.wordSkew * Math.PI / 180) : 0));
  return c.skew ? [`-4 0 ${rnd(w + 8)} 46`, `<g transform="translate(0 28) skewX(${-c.skew}) translate(0 -28)">${s}</g>`] : [`0 0 ${w} 46`, s];
}
const svg = (vb, body, extra = '') => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${vb}"${extra}>${body}</svg>`;
const mark = (c, col, attrs = '') => svg('0 0 32 32', markBody(c, col), attrs);
const wordmark = (c, col, attrs = '') => { const [vb, b] = wordBody(c, col); return svg(vb, b, attrs); };
const appIcon = (c, attrs = '') => svg('0 0 512 512', `<rect width="512" height="512" rx="112" fill="${DARK.bg}"/><g transform="translate(72 72) scale(11.5)">${markBody(c, DARK)}</g>`, attrs);
const favicon = c => svg('0 0 32 32', `<style>.i{fill:${LIGHT.ink}}.is{stroke:${LIGHT.ink}}.a{fill:${LIGHT.accent}}.as{stroke:${LIGHT.accent}}` +
  `@media (prefers-color-scheme:dark){.i{fill:${DARK.ink}}.is{stroke:${DARK.ink}}.a{fill:${DARK.accent}}.as{stroke:${DARK.accent}}}</style>` + markBody(c, 'css'));

// ---------------------------------------------------------------------------
// The thread-type e marks of rounds 1 to 4, as drawn there, without their node (no dot
// anywhere), centred. xh is the e's own height (stroke centres), which the letters match;
// slanted marks get letters slanted by the same angle.
const SRC = [
  { src: "thread", name: "Round 1, Thread", d: 'M4.5 22C12 22 22.5 18.5 22.5 11.5A6.5 6.5 0 0 0 9.5 11.5C9.5 19.5 14 25.5 21.5 25.5', w: 3.5, tx: 2.5, xh: [5.0, 25.5], left: 5.25, right: 26.75, skew: 0 },
  { src: "round-2/thread-bold", name: "Round 2, Thread bold", d: 'M4 22.5C11.5 22.5 23 19 23 12A7 7 0 0 0 9 12C9 20.5 14 25.75 20.5 25.75', w: 4.25, tx: 2.5, xh: [5, 25.75], left: 4.38, right: 27.62, skew: 0 },
  { src: "round-2/thread-spiral", name: "Round 2, Thread spiral", d: 'M15.5 20C19.5 18.75 23 16 23 11.5A6.75 6.75 0 0 0 9.5 11.5C9.5 20 14 25.5 21 25.5', w: 3.75, tx: -0.25, xh: [4.75, 25.5], left: 7.38, right: 24.62, skew: 0 },
  { src: "round-2/thread-ball", name: "Round 2, Thread ball", d: 'M4.5 22C12 22 22.5 18.5 22.5 11.5A6.5 6.5 0 0 0 9.5 11.5C9.5 19.5 14 25.5 23 25.5', w: 3.75, tx: 2.25, xh: [5.0, 25.5], left: 4.88, right: 27.12, skew: 0 },
  { src: "round-2/hybrid-through", name: "Round 2, Through-line", d: 'M3 16H27A8.5 8.5 0 1 0 22.09 23.7', w: 3.75, tx: 1.0, xh: [7.5, 24.5], left: 2.12, right: 29.88, skew: 0 },
  { src: "round-2/hybrid-sweep", name: "Round 2, Sweep", d: 'M3.5 25.5C8.5 25.5 9 16 14 16H27A8.5 8.5 0 1 0 22.09 23.7', w: 3.75, tx: 0.75, xh: [7.5, 25.5], left: 2.38, right: 29.62, skew: 0 },
  { src: "round-3/cursive-upright", name: "Round 3, Cursive upright", d: 'M4.5 22C10 22 20 19.5 21.75 13C22.75 9 20 5.5 16 5.5C11.75 5.5 9.25 9.25 9.25 14C9.25 21 13.5 26 19.75 26', w: 4.0, tx: 2.77, xh: [5.5, 26.0], left: 5.27, right: 26.73, skew: 0 },
  { src: "round-3/cursive-12", name: "Round 3, Cursive 12°", d: 'M2.72 22C8.22 22 18.76 19.5 21.89 13C23.74 9 21.73 5.5 17.73 5.5C13.48 5.5 10.18 9.25 9.18 14C7.69 21 10.87 26 15.87 26C17.62 26 19.03 25.25 20.25 24.25', w: 4.0, tx: 3.35, xh: [5.5, 26.0], left: 4.07, right: 27.93, skew: 12 },
  { src: "round-3/cursive-20", name: "Round 3, Cursive 20°", d: 'M0.63 22.5C6.13 22.5 18.54 20 23.02 12.5C25.66 8 23.69 4.5 18.94 4.5C14.19 4.5 10.14 8.75 8.23 14C5.5 21.5 8.27 26.25 15.77 26.25', w: 4.0, tx: 3.58, xh: [4.5, 26.25], left: 2.21, right: 29.78, skew: 20 },
  { src: "round-3/cursive-italic", name: "Round 3, Cursive italic", d: 'M0.31 22C5.31 22 15.14 19.5 19.85 13C22.72 9 22.58 5.5 19.58 5.5C16.33 5.5 12.34 9.25 9.81 14C6.09 21 6.68 26 14.68 26', w: 4.0, tx: 4.89, xh: [5.5, 26.0], left: 3.2, right: 28.81, skew: 28 },
  { src: "round-3/cursive-rising", name: "Round 3, Cursive rising", d: 'M1.45 27C7.24 25 16.51 19.5 20.78 14C23.52 10.5 22.55 5 17.3 5C12.8 5 10.02 8.75 9.35 13.5C8.37 20.5 11.66 25.5 18.16 25.5', w: 4.0, tx: 4.14, xh: [5, 27], left: 3.59, right: 28.41, skew: 8 },
  { src: "round-4/thread-e-round", name: "Round 4, Thread e, round", d: 'M5.5 15.5H22.5C22.5 10.81 18.69 7 14 7C9.31 7 5.5 10.81 5.5 15.5C5.5 20.19 9.31 24 14 24H21.5', w: 3.75, tx: 2.0, xh: [7, 24], left: 5.62, right: 26.38, skew: 0 },
  { src: "round-4/thread-e-slant", name: "Round 4, Thread e, slanted", d: 'M5.34 15.5H22.5C23.17 10.81 20.03 7 15.34 7C10.65 7 6.17 10.81 5.34 15.5C4.51 20.19 7.65 24 12.34 24H21.5', w: 3.5, tx: 2.1, xh: [7, 24], left: 5.56, right: 26.44, skew: 10 },
  { src: "round-4/thread-e-geo", name: "Round 4, Thread e, geometric", d: 'M5.75 15.5H21.75C21.75 11.08 18.17 7.5 13.75 7.5C9.33 7.5 5.75 11.08 5.75 15.5C5.75 19.92 9.33 23.5 13.75 23.5H21.25', w: 4.5, tx: 2.25, xh: [7.5, 23.5], left: 5.75, right: 26.25, skew: 0 },
  { src: "round-4/thread-e-lead", name: "Round 4, Thread e, lead-in", d: 'M3.5 22.5C6 22.5 6.25 15.5 8.75 15.5H24.25C24.25 11.22 20.78 7.75 16.5 7.75C12.22 7.75 8.75 11.22 8.75 15.5C8.75 19.78 12.22 23.25 16.5 23.25H22.5', w: 3.75, tx: 2.12, xh: [7.75, 23.25], left: 3.75, right: 28.25, skew: 0 },
  { src: "round-4/thread-e-light", name: "Round 4, Thread e, light", d: 'M4 15H23C23 9.75 18.75 5.5 13.5 5.5C8.25 5.5 4 9.75 4 15C4 20.25 8.25 24.5 13.5 24.5H22', w: 3.1, tx: 2.5, xh: [5.5, 24.5], left: 4.95, right: 27.05, skew: 0 },
];
const list = SRC.map(R => ({ id: R.src.replace('round-', 'r').replace('/', '-').replace(/^thread$/, 'r1-thread'), name: R.name, src: R.src,
  mark: { stroke: [{ d: R.d, w: R.w }], tx: R.tx }, wordSkew: R.skew,
  word: { kind: 'print', letters: 'ther', xh: R.xh, left: R.left, right: R.right, gap: 1.75, track: 0 } }));
for (const c of list) {
  const dir = path.join(here, c.id); fs.mkdirSync(dir, { recursive: true });
  const files = { 'mark.svg': mark(c, LIGHT), 'mark-dark.svg': mark(c, DARK), 'wordmark.svg': wordmark(c, LIGHT), 'wordmark-dark.svg': wordmark(c, DARK) };
  for (const [f, v] of Object.entries(files)) fs.writeFileSync(path.join(dir, f), v + '\n');
}
const row = (c, col, cls) => `<div class="pane ${cls}">${mark(c, col, ' width="120" height="120"')}${wordmark(c, col, ' height="120"')}<span class="gap"></span>${mark(c, col, ' width="48" height="48"')}${wordmark(c, col, ' height="48"')}</div>`;
const groups = [['Round 1', 'The first Thread: one line that loops once, like a hand-written e.'], ['Round 2', 'The Thread variations and the two running-line hybrids.'], ['Round 3', 'The cursive e marks: hand-written e in one line, upright and slanted.'], ['Round 4', 'The round where the thread marks were made to look more like an e.']];
let n = 0;
const body = groups.map(([g, t]) => `<h2 class="grp">${g}</h2><p class="grp">${t}</p>` + list.filter(c => c.name.startsWith(g + ',')).map(c => `<section id="${c.id}"><h2><span class="num">${++n}</span>${c.name}</h2>${row(c, LIGHT, 'light')}${row(c, DARK, 'dark')}</section>`).join('')).join('');
const html = `<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Logo concepts, round 10b: ether with the early thread e marks</title>
<style>
body{margin:0;background:#0C0D0F;color:#E4E5E8;font:14px/1.5 system-ui,sans-serif}
main{max-width:1500px;margin:0 auto;padding:32px 40px 80px}
h1{font-size:20px;margin:0 0 6px}.sub{color:#A0A3AB;margin:0 0 20px}
h2.grp{font-size:15px;margin:36px 0 4px;color:#E4E5E8}p.grp{color:#A0A3AB;margin:0 0 10px}
section{margin:16px 0 22px}section h2{font-size:14px;font-weight:600;margin:0 0 8px;display:flex;gap:10px;align-items:center}
.num{background:#23252B;border-radius:5px;padding:1px 7px;font-size:12px;color:#A0A3AB}
.pane{display:flex;gap:24px;align-items:center;padding:18px 24px;border-radius:10px;margin:0 0 8px;overflow-x:auto}
.pane.light{background:#FFFFFF}.pane.dark{background:#131417;border:1px solid #23252B}.pane .gap{width:24px;flex:none}
</style></head><body><main>
<h1>Logo concepts, round 10b: "ether" with the thread e of the first rounds</h1>
<p class="sub">2026-12-20 · the name stays Ether · only the first e of "ether" is the logo e; the second e is a plain e in the same weight · each mark beside its wordmark at 120 px and 48 px tall, light and dark · the marks are as drawn in rounds 1 to 4, without their node, so each ends in its plain line · slanted marks get letters slanted by the same angle · nothing here replaces the app icons yet</p>
${body}
</main></body></html>
`;
fs.writeFileSync(path.join(here, 'index.html'), html);
console.log(`wrote ${list.length} e marks and index.html`);
