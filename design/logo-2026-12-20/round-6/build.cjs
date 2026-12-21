// Round 6: the mark inside the name. Each entry is a full wordmark ("aether" or "æther")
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
const baseMark = (w, r = 3.25) => ({ stroke: [{ d: 'M5.75 24H19' + arc(19, 16, 8, 90, -270) + 'M27 8V24', w }], accent: dot(5.75, 24, r) });
const baseWord = (w, gap, track, extra) => ({ kind: 'print', letters: 'ether', xh: [8, 24], left: 2.5, right: 27 + w / 2, gap, track, extra });

const entries = [
  // 1. The screenshot's mark as the first a, the rest drawn to match.
  { id: 'base-regular', fam: 1, name: 'aether, joined at the base, regular',
    line: 'The node on the baseline runs in under the a; the letters take its weight and round ends.',
    why: 'The mark from the screenshot is the first letter of the word, not a picture beside it. The node sits on the baseline in front of the word, the line under the a is its first stroke, and the rest of the letters share its stroke, round ends and x-height.',
    mark: baseMark(3.75), word: baseWord(3.75, 4, 0) },
  { id: 'base-light', fam: 1, name: 'aether, joined at the base, light and open',
    line: 'A lighter stroke and wider letter spacing.',
    why: 'Lighter and more open, for headers and print, where the word has room. The icon is the lighter a; at 16 px it is the thinnest of the three.',
    mark: baseMark(3.25, 3), word: baseWord(3.25, 4.75, 1.75) },
  { id: 'base-heavy', fam: 1, name: 'aether, joined at the base, heavy and tight',
    line: 'A heavier stroke, a larger node and tighter spacing.',
    why: 'The heaviest of the three: it holds best at 16 px and on the app icon, and the word reads as one block. Spacing is tight but the letters do not touch.',
    mark: baseMark(4.25, 3.6), word: baseWord(4.25, 3.5, -0.5) },
  // 2. Other round-5 marks as the first a.
  { id: 'a-dot', fam: 2, name: 'a.ether',
    line: 'The round a with its node after it, so the word reads a.ether.',
    why: 'The node sits between the a and the rest of the word, so the full name is written a.ether and the icon is its first two characters, a and the dot.',
    mark: { stroke: [{ d: aBowl(12, 16, 8) + 'M20 8V24', w: 4 }], accent: dot(27.25, 23, 3) },
    word: { kind: 'print', letters: 'ether', xh: [8, 24], left: 2, right: 30.25, gap: 3.5, track: 0 } },
  { id: 'thread-a', fam: 2, name: 'aether, thread a',
    line: 'The bowl runs on under the stem to the node, and the node leads into the e.',
    why: 'The thread a of round 5 as the first letter: the line leaves the bowl along the baseline and stops at the node, just before the e, so the node also marks where a and ether join.',
    mark: { stroke: [{ d: 'M19 16' + arc(11.5, 16, 7.5, 0, -270) + 'H23M19 8.5V23.5', w: 3.75 }], accent: dot(26.5, 23.5, 2.9) },
    word: { kind: 'print', letters: 'ether', xh: [8.5, 23.5], left: 2.1, right: 29.4, gap: 3.5, track: 0 } },
  { id: 'dot-a', fam: 2, name: '•aether',
    line: 'A free node in front of the round a.',
    why: 'The node comes first, as in the dot-first marks: the word starts at a point and then the letters follow. The icon is the node and the a.',
    mark: { stroke: [{ d: aBowl(19.5, 16, 7.5) + 'M27 8.5V23.5', w: 4 }], accent: dot(6, 16, 3.4) },
    word: { kind: 'print', letters: 'ether', xh: [8.5, 23.5], left: 2.6, right: 29, gap: 4, track: 0 } },
  { id: 'ball-a', fam: 2, name: 'aether, ball terminal a',
    line: 'A two-storey a whose top stroke starts at the node.',
    why: 'The two-storey a with the node as its ball. It is the only entry with a two-storey a, so the a is a little more bookish than the round e and h that follow it.',
    mark: { tx: 2.5, stroke: [{ d: 'M8.5 10C10 8.5 12 8 14.5 8C19 8 22 10.25 22 14.5V24M22 16.25H14.25C10 16.25 7.25 18 7.25 20.25C7.25 22.5 9.25 24.25 12.5 24.25C16.25 24.25 19.75 22.75 22 20', w: 3.75 }], accent: dot(6.75, 11.25, 3.1) },
    word: { kind: 'print', letters: 'ether', xh: [8, 24], left: 6.15, right: 26.4, gap: 4, track: 0 } },
  // 3. Ligatures.
  { id: 'ae-thread', fam: 3, name: 'æther, thread æ',
    line: 'The æ is the mark: a round a, its stem runs into the bar of the e, and the e runs out to the node.',
    why: 'The full name is spelled æther and its first glyph is the icon. The node sits at the end of the æ, just before the t, so it reads as the point where the æ hands over to the rest of the word.',
    mark: { tx: 0.25, stroke: [{ d: aBowl(8.25, 16, 5.25) + 'M13.5 10.75V21.25' + threadE(20.5, 16, 5.5, 24.5, 'M13.5 16'), w: 3 }], accent: dot(27.5, 21.5, 2.4) },
    word: { kind: 'print', letters: 'ther', xh: [10.75, 21.25], left: 1.75, right: 30.15, gap: 2, track: 0 } },
  { id: 'ae-geo', fam: 3, name: 'æther, geometric æ',
    line: 'A whole round a and an e joined by its bar; the e ends in the node.',
    why: 'The geometric æ as the first glyph. The node is the ball at the end of the e, the one blue detail in the word.',
    mark: { tx: 0.75, stroke: [{ d: aBowl(8.5, 16, 5.5) + 'M14 10.5V21.5' + plainE(21.5, 16, 5.75, 40, 14), w: 3.25 }], accent: dot(...at(21.5, 16, 5.75, 40), 2.5) },
    word: { kind: 'print', letters: 'ther', xh: [10.5, 21.5], left: 2.1, right: 29.6, gap: 3.5, track: 0 } },
  // 4. The node repeats once inside the word.
  { id: 'base-e-node', fam: 4, name: 'aether, the e ends in a node',
    line: 'Joined at the base, regular, and the first e ends in a small node.',
    why: 'The node appears twice: in front of the a, and as the end of the first e. The second node is smaller than the first so that the first stays the lead.',
    mark: baseMark(3.75), word: baseWord(3.75, 4, 0, 'e1') },
  { id: 'base-r-node', fam: 4, name: 'aether, the word ends in a node',
    line: 'Joined at the base, regular, and the arm of the r ends in a node.',
    why: 'The word starts at a node and ends at one, like a thread run from one point to another. The end node is small and sits at the top right, away from the first.',
    mark: baseMark(3.75), word: baseWord(3.75, 4, 0, 'r') },
  // 5. Fresh constructions.
  { id: 'fresh-alpha', fam: 5, name: 'Orbit a',
    line: 'The a as one continuous loop that crosses itself, like an orbit, and lands on the node.',
    why: 'One line: down from the top right, round the bowl, back across itself and down to the node. It is the a written as a path an agent travels, and it stays one shape at every size.',
    mark: { tx: -1, stroke: [{ d: 'M27 8C23 20 19 24 13 24C7 24 5 20 5 16C5 11 8.5 8 13 8C19 8 23 13 26 21', w: 3.75 }], accent: dot(27, 24, 3) },
    word: { kind: 'print', letters: 'ether', xh: [8, 24], left: 2.1, right: 29, gap: 3.5, track: 0 } },
  { id: 'fresh-handover', fam: 5, name: 'Handover a',
    line: 'The upper and lower halves of the a meet at a node on the stem, where the work is passed on.',
    why: 'The a is two strokes: the top half with the upper stem, and the bottom half with the lower stem. They meet at the node, so the letter shows a hand-over at its centre.',
    mark: { tx: 4, stroke: [{ d: 'M4 16' + arc(12, 16, 8, 180, 360) + 'M20 8V11.5M4 16' + arc(12, 16, 8, 180, 0) + 'M20 20.5V24', w: 3.75 }], accent: dot(20, 16, 3.25) },
    word: { kind: 'print', letters: 'ether', xh: [8, 24], left: 6.1, right: 27.25, gap: 3.5, track: 0 } },
  { id: 'fresh-counter', fam: 5, name: 'Counter a',
    line: 'A heavy a whose counter holds the node: the space inside the letter is the point.',
    why: 'Negative space: the bowl is a thick ring and the node sits in its counter, like a room with someone in it. It is the boldest mark of the round and the strongest as an app icon.',
    mark: { tx: 3, stroke: [{ d: aBowl(13, 16, 7) + 'M20 9V23', w: 5.5 }], accent: dot(13, 16, 2.5) },
    word: { kind: 'print', letters: 'ether', xh: [9, 23], left: 6.25, right: 25.75, gap: 3.5, track: 0 } },
  { id: 'fresh-room', fam: 5, name: 'Room a',
    line: 'The bowl is a rounded room with one open corner at the lower left; the node steps out through it.',
    why: 'Round 4\'s Room drawn as an a: a square bowl on a full stem, open at the lower left, with the node in the opening. Square, calm and app-icon friendly, and different from every round letter so far.',
    mark: { tx: 1.5, stroke: [{ d: 'M22 8V24M22 11.5A3.5 3.5 0 0 0 18.5 8H9.5A3.5 3.5 0 0 0 6 11.5V16.5M12.5 24H18.5A3.5 3.5 0 0 0 22 20.5', w: 3.5 }], accent: dot(7, 23, 3) },
    word: { kind: 'print', letters: 'ether', xh: [8, 24], left: 5.5, right: 25.25, gap: 3.5, track: 0 } },
  { id: 'fresh-ae-meet', fam: 5, name: 'Meeting æ',
    line: 'The a and the e are two paths that meet at the stem; the node is the meeting point.',
    why: 'The shared stem of the æ is where two paths meet: the bowl of the a from the left, the bar of the e to the right. The node marks the meeting point at the middle of the stem.',
    mark: { tx: 0.5, stroke: [{ d: aBowl(9, 16, 5.5) + 'M14.5 10.5V21.5' + plainE(21.75, 16, 5.75, 40, 14.5), w: 3.25 }], accent: dot(14.5, 16, 2.75) },
    word: { kind: 'print', letters: 'ther', xh: [10.5, 21.5], left: 2.4, right: 29.6, gap: 3.5, track: 0 } },
  { id: 'fresh-ae-orbit', fam: 5, name: 'Orbit æ',
    line: 'One line from a node: a loop for the a, then straight on into the bar of the e.',
    why: 'The orbit a and the e in one stroke: the line starts at the node, loops round to make the a, and its exit becomes the bar of the e. No shared stem, so it cannot be read as œ.',
    mark: { tx: 1, stroke: [{ d: 'M15 21.5C13 17 11.5 10.5 8.5 10.5C5.5 10.5 3.5 13 3.5 16C3.5 19 5.5 21.5 8.5 21.5C11.5 21.5 13.25 18.5 15 16H26.75A5.75 5.75 0 1 0 ' + at(21, 16, 5.75, 40).join(' '), w: 3.25 }], accent: dot(15.25, 22.25, 2.5) },
    word: { kind: 'print', letters: 'ther', xh: [10.5, 21.5], left: 2.9, right: 29.35, gap: 3.5, track: 0 } },
  // 6. Loose thread.
  { id: 'loose-a-node', fam: 6, name: 'Loose a, to a node',
    line: 'A relaxed hand-drawn a; the line trails out to the node. The word ends at a node too.',
    why: 'The line comes down into the bowl, goes up into the stem and trails away to the right. In the wordmark the trail carries on and writes ether in one line, ending at the node.',
    loose: { glyph: LA, w: 3.5, node: 2.6, letters: 'ether' } },
  { id: 'loose-a-lead', fam: 6, name: 'Loose a, lead-in, open',
    line: 'The line wanders in from the lower left, forms the a and trails out open; no node.',
    why: 'The loosest a: an entry stroke rises across into the top of the bowl, as in handwriting. No node, so the blue detail disappears; the mark is all thread.',
    loose: { glyph: LA_LEAD, w: 3.25, node: 0, letters: 'ether' } },
  { id: 'loose-a-slant', fam: 6, name: 'Loose a, slanted',
    line: 'The loose a slanted 12°, trailing out to the node.',
    why: 'The same line with a forward slant, so it reads as written in a hurry, a note rather than a sign. The slant carries through the whole word.',
    loose: { glyph: LA, w: 3.5, node: 2.6, letters: 'ether', slant: 12 } },
  { id: 'loose-a-heavy', fam: 6, name: 'Loose a, heavy',
    line: 'The loose a at a heavy weight, for the small sizes.',
    why: 'The loose a drawn heavier so the counter stays open at 16 px; the word keeps the same weight and ends at a node.',
    loose: { glyph: LA, w: 4.25, node: 3, letters: 'ether' } },
  { id: 'loose-ae-node', fam: 6, name: 'Loose æ, to a node',
    line: 'One relaxed line makes the a, then loops into the e and trails out to the node.',
    why: 'The æ as one hand-drawn line: the a, up the stem, straight into the loop of the e and away. In the wordmark the line goes on to write ther.',
    loose: { glyph: LAE, w: 3.25, node: 2.5, letters: 'ther' } },
  { id: 'loose-ae-lead', fam: 6, name: 'Loose æ, lead-in, slanted, open',
    line: 'The line wanders in from the left, writes æ slanted 10° and trails out open.',
    why: 'The loosest of the set: an entry stroke, a slanted æ, no node. It is the closest to handwriting and the furthest from an icon.',
    loose: { glyph: LAE_LEAD + LAE_B, w: 3.25, node: 0, letters: 'ther', slant: 10 } },
];
const FAMS = {
  1: '1. "aether" whose first a is the • a joined at the base',
  2: '2. Other round-5 marks as the first a',
  3: '3. "æther": the æ is the mark',
  4: '4. The node repeats once inside the word',
  5: '5. Fresh a and æ constructions',
  6: '6. Loose thread, for a and æ',
};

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

function markBody(c, col) {
  const P = paint(col);
  if (c.loose) { const L = looseParts(c.loose); return sp(L.glyph, c.loose.w, P) + (L.glyphNode ? `<g ${P.fl('a')}>${L.glyphNode}</g>` : ''); }
  const m = c.mark;
  let s = '';
  for (const p of m.stroke) s += sp(p.d, p.w, P);
  if (m.accent) s += `<g ${P.fl('a')}>${m.accent}</g>`;
  return m.tx ? `<g transform="translate(${m.tx} 0)">${s}</g>` : s;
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
  let s = `<g transform="translate(${rnd(ox)} ${rnd(ty)}) scale(${rnd(k * 1000) / 1000})">${markBody(c, col)}</g>`;
  keys.forEach((key, i) => { s += `<path transform="translate(${rnd(dx + i * W.track - (W.letters === 'ther' ? 0 : 0))} 0)" d="${LET[key].d}" fill="none" ${P.st('i')} stroke-width="${sw}" stroke-linecap="round" stroke-linejoin="round"/>`; });
  const tr = i => dx + i * W.track;
  if (W.extra === 'e1') s += `<circle cx="${rnd(E1_END[0] + tr(0))}" cy="${E1_END[1]}" r="${rnd(sw * 0.62)}" ${P.fl('a')}/>`;
  if (W.extra === 'r') s += `<circle cx="${rnd(R_END[0] + tr(keys.length - 1) + 0.75)}" cy="${R_END[1] - 0.5}" r="${rnd(sw * 0.62)}" ${P.fl('a')}/>`;
  const w = rnd(tr(keys.length - 1) + LET.r.r + sw / 2 + (W.extra === 'r' ? 2.5 : 0) + 1);
  return [`0 0 ${w} 46`, s];
}
const svg = (vb, body, extra = '') => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${vb}"${extra}>${body}</svg>`;
const mark = (c, col, attrs = '') => svg('0 0 32 32', markBody(c, col), attrs);
const wordmark = (c, col, attrs = '') => { const [vb, b] = wordBody(c, col); return svg(vb, b, attrs); };
const appIcon = (c, attrs = '') => svg('0 0 512 512', `<rect width="512" height="512" rx="112" fill="${DARK.bg}"/><g transform="translate(72 72) scale(11.5)">${markBody(c, DARK)}</g>`, attrs);
const favicon = c => svg('0 0 32 32', `<style>.i{fill:${LIGHT.ink}}.is{stroke:${LIGHT.ink}}.a{fill:${LIGHT.accent}}.as{stroke:${LIGHT.accent}}` +
  `@media (prefers-color-scheme:dark){.i{fill:${DARK.ink}}.is{stroke:${DARK.ink}}.a{fill:${DARK.accent}}.as{stroke:${DARK.accent}}}</style>` + markBody(c, 'css'));

for (const c of entries) {
  const dir = path.join(here, c.id);
  fs.mkdirSync(dir, { recursive: true });
  const files = {
    'mark.svg': mark(c, LIGHT), 'mark-dark.svg': mark(c, DARK), 'mark-mono.svg': mark(c, null),
    'favicon.svg': favicon(c), 'app-icon.svg': appIcon(c),
    'wordmark.svg': wordmark(c, LIGHT), 'wordmark-dark.svg': wordmark(c, DARK), 'wordmark-mono.svg': wordmark(c, null),
  };
  for (const [f, s] of Object.entries(files)) fs.writeFileSync(path.join(dir, f), s + '\n');
}

const REC = '<b>Notes for choosing.</b> Every entry is one full wordmark. Its first glyph is the mark, and the icon is that glyph cut out, so there is no icon placed beside a plain word. In the print entries the letters after the mark take the mark\'s stroke weight, round ends and x-height. The loose entries write the whole word in one line, starting from the mark. <b>16 px:</b> these hold as drawn: the three joined-at-the-base marks (the light one is the thinnest), a.ether, thread a, •a, the ball terminal a, the Orbit, Handover, Counter and Room a, and both repeat-node entries (same icon as joined at the base). These fill in at 16 px and need a heavier small-size master, or an a mark as the favicon: every æ icon (thread, geometric, meeting, orbit, both loose æ), and the loose a marks at 3.25 to 3.5 units. Loose a, heavy is the one loose mark that keeps its counter open. <b>Possible readings and busy spots:</b> the Orbit a can read as a Greek alpha. In æther, thread æ, the node before the t can read as a full stop (æ.ther). With the node at the end of the e, the word has two blue points; it stays quiet because the second node is smaller, but a third would be too many. The loose words are the most personal and the least legible at small sizes; they suit a header or a splash more than a menu bar.';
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
function section(c, i) {
  const row = fn => sizes.map(n => `<figure>${fn(n)}<figcaption>${n}</figcaption></figure>`).join('');
  const tab = (t, col) => `<div class="tabbar ${t}"><div class="tab on">${mark(c, col, wh(16))}<span>Threads · Aether</span><i>×</i></div><div class="tab"><span class="ph-ic"></span><span>Pull request #42</span><i>×</i></div><div class="tab"><span class="ph-ic"></span><span>Docs</span><i>×</i></div></div>`;
  const home = t => {
    const tiles = otherApps.map((col, k) => `<div class="app"><div class="ico" style="background:${col}"></div><span>App ${k + 1}</span></div>`);
    tiles.splice(5, 0, `<div class="app"><div class="ico me">${appIcon(c, wh(60))}</div><span>Aether</span></div>`);
    return `<div class="phone ${t}"><div class="status"><span>9:41</span></div><div class="grid">${tiles.join('')}</div></div>`;
  };
  return `<section id="${c.id}">
<header><span class="num">${i + 1}</span><div><h2>${c.name}</h2><p class="line">${c.line}</p></div></header>
<p class="why">${c.why}</p>
<h3>The full wordmark: light, dark, one color</h3><div class="words"><div class="light">${wordmark(c, LIGHT, ' height="72"')}</div><div class="dark">${wordmark(c, DARK, ' height="72"')}</div><div class="light mono">${wordmark(c, null, ' height="40"')}${wordmark(c, null, ' height="22"')}</div><div class="dark mono">${wordmark(c, null, ' height="40"')}${wordmark(c, null, ' height="22"')}</div></div>
<h3>The icon: the first glyph of the wordmark, light</h3><div class="sizes light">${row(n => mark(c, LIGHT, wh(n)))}</div>
<h3>The icon, dark</h3><div class="sizes dark">${row(n => mark(c, DARK, wh(n)))}</div>
<h3>App icon (PWA, apple-touch-icon; the dashed circle is the maskable safe zone)</h3><div class="sizes light">${row(n => `<span class="safe" style="width:${n}px;height:${n}px">${appIcon(c, wh(n))}${n >= 64 ? '<b></b>' : ''}</span>`)}</div>
<h3>16 px, pixel by pixel (drawn into a 16 px canvas, then enlarged)</h3><div class="px"><span class="light">${mark(c, LIGHT, wh(16) + ' class="px16"')}</span><span class="dark">${mark(c, DARK, wh(16) + ' class="px16"')}</span><span class="light">${appIcon(c, wh(16) + ' class="px16"')}</span></div>
<h3>Browser tab</h3><div class="tabs">${tab('light', LIGHT)}${tab('dark', DARK)}</div>
<h3>Phone home screen</h3><div class="phones">${home('light')}${home('dark')}</div>
</section>`;
}
function compare(list) {
  const cell = (cls, col) => list.map(c => `<div class="${cls}"><div class="r">${mark(c, col, wh(16))}${mark(c, col, wh(32))}</div>${mark(c, col, wh(16) + ' class="px16"')}<span class="n">${c.name.replace(/^(aether|æther|a\.ether|•aether), /, '')}</span></div>`).join('');
  return `<div class="cmp">${cell('light', LIGHT)}</div><div class="cmp">${cell('dark', DARK)}</div>`;
}
const allWords = `<div class="allw">${entries.map((c, i) => `<a href="#${c.id}" class="light">${wordmark(c, LIGHT, ' height="34"')}<span>${i + 1}</span></a><a href="#${c.id}" class="dark">${wordmark(c, DARK, ' height="34"')}<span>${i + 1}</span></a>`).join('')}</div>`;
const css2 = css.replace('.cmp{display:grid;grid-template-columns:repeat(10,1fr);', '.cmp{display:grid;grid-template-columns:repeat(auto-fill,minmax(104px,1fr));') + `
.words{display:grid;grid-template-columns:1fr 1fr;gap:12px;margin-bottom:12px}
.words>div{padding:24px 20px;border-radius:10px;display:flex;align-items:center;gap:20px;line-height:0;overflow:hidden}
.words svg{max-width:100%}
.allw{display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-bottom:24px}
.allw a{display:flex;align-items:center;justify-content:space-between;padding:12px 16px;border-radius:8px;line-height:0;text-decoration:none}
.allw a span{font-size:11px;line-height:14px;color:#8E919A}
`;
const html = `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Logo concepts, round 6: the mark inside the name · 2026-12-20</title>
<style>${css2}</style>
</head>
<body>
<main>
<h1>Logo concepts, round 6: the mark inside the name</h1>
<p class="sub">2026-12-20 · each wordmark contains its mark: the icon is the first glyph of the full name, cut out, never a picture placed beside a plain word · ${entries.length} entries in six groups · an exploration of the aether spelling only; the name in the repo and the app stays Ether · colors from the app theme · nothing here replaces the app icons yet</p>
<nav>${entries.map(c => `<a href="#${c.id}">${mark(c, DARK, wh(20))}${c.name}</a>`).join('')}</nav>
<div class="rec">${REC}</div>
<h3>All wordmarks, light and dark</h3>${allWords}
<h3>All icons side by side at 16 px and 32 px, light and dark</h3>${compare(entries)}
${entries.map((c, i) => (i === 0 || entries[i - 1].fam !== c.fam ? `<h2 class="grp">${FAMS[c.fam]}</h2>` : '') + section(c, i)).join('\n')}
</main>
<script>${js}</script>
</body>
</html>
`;
fs.writeFileSync(path.join(here, 'index.html'), html);
console.log('wrote', entries.length, 'entries and index.html');
