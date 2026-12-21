// Round 9: variations of the thread æ (round 8, entry 3), each with its matching thread a. Each entry is a full wordmark ("aether" or "æther")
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
// Thread æ variations. One generator draws the æ and its matching a from options:
//   path: 'base' (the a bowl opens into a line along the baseline), 'enter' (a line comes
//         in from the left, goes round the bowl and on), 'exit' (the a is closed; only the
//         e's bottom runs out), 'one' (one stroke with no lift: stem, baseline, bowl,
//         baseline, up into the e's bar, round the e to an open terminal)
//   tail: { kind: 'straight' | 'up' | 'none', len }; underT: the wordmark tail runs under the t
//   join: 'gap' (the e's bar runs back to the stem), 'thread' (the bar stops short; the
//         baseline thread is the only link)
//   w, sx (e width factor), skew (degrees), gap (stem to e), ra
// Returns { strokes, d } in mark units with x0 = 0; fit() centres it.
const ellX = (d, cx, f) => f === 1 ? d : d.replace(/(-?\d+(?:\.\d+)?) (-?\d+(?:\.\d+)?)/g, (m, x, y) => `${rnd(cx + (+x - cx) * f)} ${y}`);
function threadGlyph(o, withE) {
  const cy = 16, ra = o.ra, T = cy - ra, B = cy + ra, w = o.w;
  const lead = o.path === 'enter' ? o.lead : 0;
  const xa = lead + ra, s = xa + ra, re = ra * (o.re || 1), rx = re * o.sx, eL = s + o.gap, ce = eL + rx, eR = ce + rx;
  const tail = (X, t) => !t || t.kind === 'none' ? '' : t.kind === 'up' ? `H${rnd(X + t.len)}Q${rnd(X + t.len + 2.25)} ${B} ${rnd(X + t.len + 2.75)} ${rnd(B - 3)}` : `H${rnd(X + t.len)}`;
  const stem = `M${rnd(s)} ${rnd(T)}V${rnd(B)}`;
  const bowlOpen = `M${rnd(s)} ${cy}` + arc(xa, cy, ra, 0, -270);
  const bowlEnter = `M0 ${rnd(B)}H${rnd(xa)}` + arc(xa, cy, ra, 90, -270);
  const eClosed = (from) => `M${rnd(from)} ${cy}H${rnd(eR)}` + ellX(arc(ce, cy, re, 0, -270), ce, o.sx);
  const eOpen = ellX(arc(ce, cy, re, 0, -315), ce, o.sx);
  let d;
  if (!withE) { // the matching a: the same a, the thread runs out past the stem
    const X = s, t = o.tail.kind === 'none' ? { kind: 'straight', len: 2.5 } : o.tail;
    if (o.path === 'one') d = `M${rnd(s)} ${rnd(T)}V${rnd(B)}H${rnd(xa)}` + arc(xa, cy, ra, 90, -270) + `H${rnd(X)}` + tail(X, t);
    else if (o.path === 'exit') d = `M${rnd(s + 0.01)} ${cy}` + arc(xa, cy, ra, 0, 360) + stem + tail(X, t);
    else d = (o.path === 'enter' ? bowlEnter : bowlOpen) + `H${rnd(X)}` + tail(X, t) + stem;
    return { d, w, T, B, ra, tailFrom: X };
  }
  const from = o.join === 'gap' ? s : eL;
  if (o.path === 'one') {
    const x1 = s + 0.25, x2 = eL;
    d = `M${rnd(s)} ${rnd(T)}V${rnd(B)}H${rnd(xa)}` + arc(xa, cy, ra, 90, -270) + `H${rnd(x1)}` +
      `C${rnd(x1 + (x2 - x1) * 0.7)} ${rnd(B)} ${rnd(x2 - (x2 - x1) * 0.45)} ${cy} ${rnd(x2 + 0.5)} ${cy}H${rnd(eR)}` + eOpen;
  } else if (o.path === 'exit') {
    d = `M${rnd(s + 0.01)} ${cy}` + arc(xa, cy, ra, 0, 360) + stem + eClosed(from) + tail(ce, o.tail);
  } else {
    d = (o.path === 'enter' ? bowlEnter : bowlOpen) + `H${rnd(ce)}` + stem + eClosed(from) + tail(ce, o.tail);
  }
  return { d, w, T, B, ra, tailFrom: ce };
}
// Outer extents of an absolute M/H/V/C/Q path (arc controls stay inside the box).
function bbox(d, w, skew = 0) {
  const t = Math.tan(skew * Math.PI / 180); let x = 0, y = 0, lo = 1e9, hi = -1e9;
  const put = (px, py) => { const sx = px + (16 - py) * t; lo = Math.min(lo, sx); hi = Math.max(hi, sx); };
  for (const [, c, args] of d.matchAll(/([MHVCQ])([^MHVCQ]*)/g)) {
    const n = args.trim().split(/[ ,]+/).map(Number);
    if (c === 'H') { x = n[0]; put(x, y); } else if (c === 'V') { y = n[0]; put(x, y); }
    else for (let i = 0; i < n.length; i += 2) { x = n[i]; y = n[i + 1]; put(x, y); }
  }
  return [lo - w / 2, hi + w / 2];
}
const shiftX = (d, dx) => d.replace(/([MHVCQ])([^MHVCQ]*)/g, (m, c, args) => {
  const n = args.trim().split(/[ ,]+/).map(Number);
  return c + (c === 'V' ? n : n.map((v, i) => c === 'H' || i % 2 === 0 ? rnd(v + dx) : v)).join(' ');
});
// Largest ra (from o.ra down) whose outer width fits `room`; centred on 16.
function fitThread(o, withE, room) {
  for (let ra = o.ra; ; ra -= 0.125) {
    const g = threadGlyph(Object.assign({}, o, { ra }), withE), [l, r] = bbox(g.d, g.w, o.skew);
    if (r - l <= room || ra < 3) {
      const dx = rnd(16 - (l + r) / 2);
      return Object.assign(g, { d: shiftX(g.d, dx), left: l + dx, right: r + dx, dx });
    }
  }
}
const REG = 3.25, MED = 3.75, HEAVY = 4.5;
const BASE = { path: 'base', tail: { kind: 'straight', len: 1.5 }, join: 'gap', w: REG, sx: 1, gap: 1.5, ra: 5.75, skew: 0 };
const DEFS = [
  { hold: "Fills in as drawn: the e's counter closes. The master holds.", id: 'base', name: 'Thread æ, as in round 8', o: {},
    oe: 'Gap: the e\'s bar runs back to the stem; the e\'s bowl stays 1.5 units clear of it.',
    note: 'The reference: the a bowl opens into the baseline, which runs under the stem into the bottom of the e and out.' },
  { hold: "Fills in as drawn, and the lead-in line merges with the bowl. The master holds.", id: 'enter', name: 'Thread æ, entering from the left', o: { path: 'enter', lead: 2.5, tail: { kind: 'straight', len: 0.75 } },
    oe: 'Gap, as in the reference.',
    note: 'The thread comes in along the baseline before the a, goes all the way round the bowl and on into the e, with a short tail. The a bowl is closed, so it reads as a more surely.' },
  { hold: "Holds as drawn, without a master: the closed a and the plain e keep their counters.", noMaster: true, id: 'exit', name: 'Thread æ, out of the e only', o: { path: 'exit', tail: { kind: 'straight', len: 3 } },
    oe: 'Gap: the closed a and its stem, then the e on its bar.',
    note: 'The a is a plain closed a; only the e\'s bottom runs out as a thread, with a long tail. The calmest of the set; the thread is a signature at the end.' },
  { hold: "Holds as drawn, without a master: the 3-unit space before the e keeps the two bowls apart.", noMaster: true, id: 'one', name: 'Thread æ, one stroke', o: { path: 'one', gap: 3, tail: { kind: 'none' } },
    oe: 'Thread: the e\'s bowl stays 3 units clear of the stem; the line that links them rises off the baseline into the e\'s bar.',
    note: 'One line with no lift: down the stem, along the baseline, round the a, along the baseline again, up into the e\'s bar and round the e to an open terminal.' },
  { hold: "Fills in as drawn, as the reference. The master holds.", id: 'under-t', name: 'Thread æ, tail under the t', o: { tail: { kind: 'straight', len: 3 }, underT: true },
    oe: 'Gap, as in the reference.',
    note: 'In the wordmark the tail runs on under the t and joins its foot, so the thread ties æ to the rest of the name. The icon keeps a long straight tail.' },
  { hold: "Fills in as drawn, and the flick becomes a smudge. The master holds; the flick shows as a hook.", id: 'up', name: 'Thread æ, tail curving up', o: { tail: { kind: 'up', len: 6.25 } },
    oe: 'Gap, as in the reference.',
    note: 'The tail turns up at the end like a pen flick. It gives the mark a clear end at small sizes.' },
  { hold: "Fills in as drawn. The master holds.", id: 'thread-link', name: 'Thread æ, the thread as the only link', o: { join: 'thread', gap: 2, w: MED, tail: { kind: 'straight', len: 1.5 } },
    oe: 'Thread: the e\'s bar stops at the e; nothing but the baseline joins a and e.',
    note: 'Medium weight. With the bar off the stem, the stem stands alone between the two bowls, and the æ reads as two letters on one line.' },
  { hold: "Fills in as drawn. With the master it holds, but it is the darkest of the set.", id: 'heavy', name: 'Thread æ, heavy, narrow e', o: { w: HEAVY, sx: 0.85, gap: 1.75, tail: { kind: 'straight', len: 1.25 } },
    oe: 'Gap; the narrow e leaves more room between the bowls at this weight.',
    note: 'The heaviest thread æ, with the e at 85% width so the counters stay open.' },
  { hold: "Fills in as drawn. The master (also slanted) holds, a little soft at the slant.", id: 'slant', name: 'Thread æ, slanted 9°', o: { skew: 9, tail: { kind: 'straight', len: 2 } },
    oe: 'Gap, as in the reference.',
    note: 'The reference shape slanted 9°, wordmark and all. The slant makes the baseline thread read as motion.' },
  { hold: "Fills in as drawn. The master holds.", id: 'narrow', name: 'Thread æ, medium, narrow e', o: { w: MED, sx: 0.88, tail: { kind: 'straight', len: 1.5 } },
    oe: 'Gap, as in the reference.',
    note: 'Medium weight with a slightly narrow e: the æ is less wide, so it sits larger in the icon square.' },
];
const MASTER_O = { ra: 7, gap: 1, w: 3 };
const entries = DEFS.map((D, i) => {
  const o = Object.assign({}, BASE, D.o);
  const build = (oo, withE, room) => {
    const g = fitThread(oo, withE, room);
    const c = { mark: { stroke: [{ d: g.d, w: g.w }] }, skew: oo.skew };
    c.word = { kind: 'print', letters: withE ? 'ther' : 'ether', xh: [g.T, g.B], left: g.left, right: g.right, gap: 1.75, track: 0 };
    if (oo.underT && withE) { const r = bbox(g.d.replace(/H[\d.]+$/, ''), g.w)[1]; c.word.right = r; c.word.underT = { x: g.tailFrom + g.dx, y: g.B }; }
    return c;
  };
  const c = Object.assign(build(o, true, 28), { id: D.id, name: D.name, oe: D.oe, note: D.note, hold: D.hold || '', fam: 1 });
  c.a = build(o, false, 28);
  const mo = Object.assign({}, o, MASTER_O, { w: Math.min(o.w, MASTER_O.w + (o.w > REG ? 0.5 : 0)), gap: Math.min(o.gap, o.path === 'one' ? 2 : 1),
    tail: o.tail.kind === 'none' ? o.tail : Object.assign({}, o.tail, { len: Math.min(o.tail.len, 1) }), lead: 1 });
  if (!D.noMaster) c.master = build(mo, true, 30.5);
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
  keys.forEach((key, i) => { s += `<path transform="translate(${rnd(dx + i * W.track - (W.letters === 'ther' ? 0 : 0))} 0)" d="${LET[key].d}" fill="none" ${P.st('i')} stroke-width="${sw}" stroke-linecap="round" stroke-linejoin="round"/>`; });
  const tr = i => dx + i * W.track;
  if (W.extra === 'e1') s += `<circle cx="${rnd(E1_END[0] + tr(0))}" cy="${E1_END[1]}" r="${rnd(sw * 0.62)}" ${P.fl('a')}/>`;
  if (W.extra === 'r') s += `<circle cx="${rnd(R_END[0] + tr(keys.length - 1) + 0.75)}" cy="${R_END[1] - 0.5}" r="${rnd(sw * 0.62)}" ${P.fl('a')}/>`;
  const w = rnd(tr(keys.length - 1) + LET.r.r + sw / 2 + (W.extra === 'r' ? 2.5 : 0) + 1);
  return c.skew ? [`-4 0 ${rnd(w + 8)} 46`, `<g transform="translate(0 28) skewX(${-c.skew}) translate(0 -28)">${s}</g>`] : [`0 0 ${w} 46`, s];
}
const svg = (vb, body, extra = '') => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${vb}"${extra}>${body}</svg>`;
const mark = (c, col, attrs = '') => svg('0 0 32 32', markBody(c, col), attrs);
const wordmark = (c, col, attrs = '') => { const [vb, b] = wordBody(c, col); return svg(vb, b, attrs); };
const appIcon = (c, attrs = '') => svg('0 0 512 512', `<rect width="512" height="512" rx="112" fill="${DARK.bg}"/><g transform="translate(72 72) scale(11.5)">${markBody(c, DARK)}</g>`, attrs);
const favicon = c => svg('0 0 32 32', `<style>.i{fill:${LIGHT.ink}}.is{stroke:${LIGHT.ink}}.a{fill:${LIGHT.accent}}.as{stroke:${LIGHT.accent}}` +
  `@media (prefers-color-scheme:dark){.i{fill:${DARK.ink}}.is{stroke:${DARK.ink}}.a{fill:${DARK.accent}}.as{stroke:${DARK.accent}}}</style>` + markBody(c, 'css'));

const M16 = c => c.master || c; // the 16 px master when there is one
for (const c of entries) {
  const dir = path.join(here, c.id);
  fs.mkdirSync(dir, { recursive: true });
  const files = {
    'mark.svg': mark(c, LIGHT), 'mark-dark.svg': mark(c, DARK), 'mark-mono.svg': mark(c, null),
    'favicon.svg': favicon(M16(c)), 'app-icon.svg': appIcon(c),
    'wordmark.svg': wordmark(c, LIGHT), 'wordmark-dark.svg': wordmark(c, DARK), 'wordmark-mono.svg': wordmark(c, null),
  };
  Object.assign(files, { 'a-mark.svg': mark(c.a, LIGHT), 'a-mark-dark.svg': mark(c.a, DARK), 'a-wordmark.svg': wordmark(c.a, LIGHT), 'a-wordmark-dark.svg': wordmark(c.a, DARK) });
  if (c.master) Object.assign(files, { 'mark-16.svg': mark(c.master, LIGHT), 'mark-16-dark.svg': mark(c.master, DARK), 'mark-16-mono.svg': mark(c.master, null) });
  for (const [f, s] of Object.entries(files)) fs.writeFileSync(path.join(dir, f), s + '\n');
}

const REC = "<b>Notes for choosing.</b> Ten variations of the thread æ (round 8, entry 3), each the first glyph of \"æther\" and shown next to its matching thread a (same path, tail and weight, without the e). No node or dot anywhere. <b>What varies:</b> the thread path (along the baseline, entering from the left, out of the e only, one stroke with no lift); the tail (short, long, curving up, straight, running under the t in the wordmark); the join (the e's bar back to the stem, or the thread as the only link); the weight (regular, medium, heavy, and one slanted 9°); the e (round, narrow; closed, or with an open terminal in the one-stroke version). <b>œ:</b> no e touches the stem from the side. Eight keep a 1.5 to 1.75 unit gap with the bar running back to the stem; two (one stroke, thread as the only link) keep the bar off the stem, so the baseline thread is the only link. <b>16 px:</b> two hold as drawn, without a master: Out of the e only and One stroke. The other eight fill in at the e's counter and have a wider 16 px master (mark-16.svg), shown next to the scaled-down full mark; the favicon and the tab use it. The heavy one is dark even with its master.";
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

// Preview page.
const sizes = [16, 32, 64, 180, 512];
const wh = n => ` width="${n}" height="${n}"`;
const otherApps = ['#6DBE8C', '#DDB063', '#E38EBB', '#5EC2BB', '#B49EEB', '#EC8B82', '#8DA9EE'];
const r7 = (id, f, h) => fs.readFileSync(path.join(here, '..', 'round-7', id, f), 'utf8').trim().replace('<svg ', `<svg height="${h}" `);
function section(c, i) {
  const row = fn => sizes.map(n => `<figure>${fn(n)}<figcaption>${n}</figcaption></figure>`).join('');
  const T = M16(c);
  const tab = (t, col) => `<div class="tabbar ${t}"><div class="tab on">${mark(T, col, wh(16))}<span>Threads · Aether</span><i>×</i></div><div class="tab"><span class="ph-ic"></span><span>Pull request #42</span><i>×</i></div><div class="tab"><span class="ph-ic"></span><span>Docs</span><i>×</i></div></div>`;
  const home = t => {
    const tiles = otherApps.map((col, k) => `<div class="app"><div class="ico" style="background:${col}"></div><span>App ${k + 1}</span></div>`);
    tiles.splice(5, 0, `<div class="app"><div class="ico me">${appIcon(c, wh(60))}</div><span>Aether</span></div>`);
    return `<div class="phone ${t}"><div class="status"><span>9:41</span></div><div class="grid">${tiles.join('')}</div></div>`;
  };
  const px = cc => `<span class="light">${mark(cc, LIGHT, wh(16) + ' class="px16"')}</span><span class="dark">${mark(cc, DARK, wh(16) + ' class="px16"')}</span><span class="light">${appIcon(cc, wh(16) + ' class="px16"')}</span>`;
  return `<section id="${c.id}">
<header><span class="num">${i + 1}</span><div><h2>${c.name}</h2><p class="line"><b>œ:</b> ${c.oe}</p><p class="line"><b>16 px:</b> ${c.hold}</p></div></header>
<p class="why">${c.note}</p>
<h3>The full wordmark: light, dark, one color</h3><div class="words"><div class="light">${wordmark(c, LIGHT, ' height="72"')}</div><div class="dark">${wordmark(c, DARK, ' height="72"')}</div><div class="light mono">${wordmark(c, null, ' height="40"')}${wordmark(c, null, ' height="22"')}</div><div class="dark mono">${wordmark(c, null, ' height="40"')}${wordmark(c, null, ' height="22"')}</div></div>
<h3>The matching thread a (left) and the thread æ (right), wordmark and icon</h3><div class="words"><div class="light">${mark(c.a, LIGHT, wh(56))}${wordmark(c.a, LIGHT, ' height="48"')}</div><div class="light">${mark(c, LIGHT, wh(56))}${wordmark(c, LIGHT, ' height="48"')}</div><div class="dark">${mark(c.a, DARK, wh(56))}${wordmark(c.a, DARK, ' height="48"')}</div><div class="dark">${mark(c, DARK, wh(56))}${wordmark(c, DARK, ' height="48"')}</div></div>
<h3>The icon: the first glyph of the wordmark, light</h3><div class="sizes light">${row(n => mark(c, LIGHT, wh(n)))}</div>
<h3>The icon, dark</h3><div class="sizes dark">${row(n => mark(c, DARK, wh(n)))}</div>
<h3>App icon (PWA, apple-touch-icon; the dashed circle is the maskable safe zone)</h3><div class="sizes light">${row(n => `<span class="safe" style="width:${n}px;height:${n}px">${appIcon(c, wh(n))}${n >= 64 ? '<b></b>' : ''}</span>`)}</div>
<h3>16 px, pixel by pixel: the full mark scaled down${c.master ? ', then the 16 px master' : ' (no master needed)'}</h3><div class="px">${px(c)}${c.master ? `<i class="sep"></i>${px(c.master)}` : ''}</div>
${c.master ? `<h3>The 16 px master at 16, 32 and 64 (for 16 px use only; larger sizes use the full mark)</h3><div class="sizes light">${[16, 32, 64].map(n => `<figure>${mark(c.master, LIGHT, wh(n))}<figcaption>${n}</figcaption></figure>`).join('')}${[16, 32, 64].map(n => `<figure class="dk">${mark(c.master, DARK, wh(n))}<figcaption>${n}</figcaption></figure>`).join('')}</div>` : ''}
<h3>Browser tab${c.master ? ' (with the 16 px master)' : ''}</h3><div class="tabs">${tab('light', LIGHT)}${tab('dark', DARK)}</div>
<h3>Phone home screen</h3><div class="phones">${home('light')}${home('dark')}</div>
</section>`;
}
function compare(list) {
  const cell = (cls, col) => list.map(c => `<div class="${cls}"><div class="r">${mark(c, col, wh(16))}${mark(c, col, wh(32))}</div>${mark(c, col, wh(16) + ' class="px16"')}<span class="n">${c.name.replace(/^(aether|æther|a\.ether|•aether), /, '')}</span></div>`).join('');
  return `<div class="cmp">${cell('light', LIGHT)}</div><div class="cmp">${cell('dark', DARK)}</div>`;
}
const compareMasters = () => { const l = entries.filter(c => c.master); const cell = (cls, col) => l.map(c => `<div class="${cls}"><div class="r">${mark(c.master, col, wh(16))}${mark(c.master, col, wh(32))}</div>${mark(c.master, col, wh(16) + ' class="px16"')}<span class="n">${c.name}</span></div>`).join(''); return `<div class="cmp">${cell('light', LIGHT)}</div><div class="cmp">${cell('dark', DARK)}</div>`; };
const r7icons = () => `<div class="cmp">${entries.map(c => `<div class="light"><div class="r">${mark(c.a, LIGHT, wh(16))}${mark(c.a, LIGHT, wh(32))}</div><span class="n">${c.name.replace('Thread æ', 'Thread a')}</span></div>`).join('')}</div>`;
const allWords = `<div class="allw">${entries.map((c, i) => `<a href="#${c.id}" class="light">${wordmark(c, LIGHT, ' height="34"')}<span>${i + 1}</span></a><a href="#${c.id}" class="dark">${wordmark(c, DARK, ' height="34"')}<span>${i + 1}</span></a>`).join('')}</div>`;
const css2 = css.replace('.cmp{display:grid;grid-template-columns:repeat(10,1fr);', '.cmp{display:grid;grid-template-columns:repeat(auto-fill,minmax(104px,1fr));') + `
.words{display:grid;grid-template-columns:1fr 1fr;gap:12px;margin-bottom:12px}
.words>div{padding:24px 20px;border-radius:10px;display:flex;align-items:center;gap:20px;line-height:0;overflow:hidden}
.words svg{max-width:100%}
.allw{display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-bottom:24px}
.allw a{display:flex;align-items:center;justify-content:space-between;padding:12px 16px;border-radius:8px;line-height:0;text-decoration:none}
.px .sep{width:1px;background:#2B2D34;margin:0 8px}
figure.dk{background:#131417;padding:8px;border-radius:8px}
.line b,.why b{color:#C9CBD1}
.allw a span{font-size:11px;line-height:14px;color:#8E919A}
`;
const html = `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Logo concepts, round 9: thread æ variations · 2026-12-20</title>
<style>${css2}</style>
</head>
<body>
<main>
<h1>Logo concepts, round 9: thread æ variations</h1>
<p class="sub">2026-12-20 · each wordmark contains its mark: the icon is the first glyph of the full name, cut out, never a picture placed beside a plain word · variations of the thread æ, the first glyph of "æther" · no node or dot anywhere · ${entries.length} entries, each next to its matching thread a, with a 16 px master where the æ fills in · an exploration of the aether spelling only; the name in the repo and the app stays Ether · colors from the app theme · nothing here replaces the app icons yet</p>
<nav>${entries.map(c => `<a href="#${c.id}">${mark(c, DARK, wh(20))}${c.name}</a>`).join('')}</nav>
<div class="rec">${REC}</div>
<h3>All wordmarks, light and dark</h3>${allWords}
<h3>The matching thread a icons, for comparison</h3>${r7icons()}<h3>All æ icons (full mark) at 16 px and 32 px, light and dark</h3>${compare(entries)}<h3>The 16 px masters</h3>${compareMasters()}
${entries.map((c, i) => section(c, i)).join('\n')}
</main>
<script>${js}</script>
</body>
</html>
`;
fs.writeFileSync(path.join(here, 'index.html'), html);
console.log('wrote', entries.length, 'entries and index.html');
