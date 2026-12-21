// Draws Ether's icons from the logo mark: the thread e (design/logo-2026-12-20/
// final/). The mark is one stroked line on a 32 grid; this script writes it as
// SVG and as PNG in the sizes that installs and browsers need. No image tool:
// the PNGs come from the distance of each sample to the line, so the round
// caps and joins are the same as in the SVG. Run: node scripts/icons.mjs
// (writes to public/). The app draws the same mark in src/ui/Logo.tsx.
import { writeFileSync } from 'node:fs';
import { deflateSync } from 'node:zlib';

const TILE = [0x13, 0x14, 0x17]; // --background of the dark theme
const INK = [0xe4, 0xe5, 0xe8]; // --foreground of the dark theme
const LIGHT_INK = '#18191C'; // --foreground of the light theme

// The mark on the 32 grid (the same path as src/ui/Logo.tsx).
const D = 'M4.5 22C12 22 22.5 18.5 22.5 11.5A6.5 6.5 0 0 0 9.5 11.5C9.5 19.5 14 25.5 23 25.5';
const W = 3.75; // stroke width
const TX = 2.25; // shift to centre the mark across

// On the 512 app tile the mark is scaled by 11.5 from (72, 72), so its far
// end stays inside the maskable safe zone (a circle of radius 204.8).
const S = 11.5;
const O = 72;
const RADIUS = 112; // corner radius of the tile

/** The mark's line as points on the 512 grid: the curves cut into short pieces. */
function polyline() {
  const p = (x, y) => [O + (x + TX) * S, O + y * S];
  const pts = [p(4.5, 22)];
  const cubic = (a, b, c, d) => {
    for (let i = 1; i <= 64; i++) {
      const t = i / 64;
      const u = 1 - t;
      const f = (k) => u * u * u * a[k] + 3 * u * u * t * b[k] + 3 * u * t * t * c[k] + t * t * t * d[k];
      pts.push(p(f(0), f(1)));
    }
  };
  cubic([4.5, 22], [12, 22], [22.5, 18.5], [22.5, 11.5]);
  // The arc: centre (16, 11.5), radius 6.5, over the top from the right to the left.
  for (let i = 1; i <= 64; i++) {
    const a = (-Math.PI * i) / 64;
    pts.push(p(16 + 6.5 * Math.cos(a), 11.5 + 6.5 * Math.sin(a)));
  }
  cubic([9.5, 11.5], [9.5, 19.5], [14, 25.5], [23, 25.5]);
  return pts;
}

const LINE = polyline();
const HALF = (W * S) / 2;

function ink(x, y) {
  for (let i = 1; i < LINE.length; i++) {
    const [ax, ay] = LINE[i - 1];
    const [bx, by] = LINE[i];
    const dx = bx - ax;
    const dy = by - ay;
    const t = Math.max(0, Math.min(1, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)));
    if (Math.hypot(x - ax - t * dx, y - ay - t * dy) <= HALF) return true;
  }
  return false;
}

function inTile(x, y, rounded) {
  if (x < 0 || y < 0 || x > 512 || y > 512) return false;
  if (!rounded) return true;
  const cx = Math.min(Math.max(x, RADIUS), 512 - RADIUS);
  const cy = Math.min(Math.max(y, RADIUS), 512 - RADIUS);
  return Math.hypot(x - cx, y - cy) <= RADIUS;
}

const CRC = new Uint32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});

function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = CRC[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
}

/** An RGBA PNG of the tile with the mark, `size` px wide; 4x4 samples per pixel. */
function png(size, rounded) {
  const N = 4;
  const rows = [];
  for (let py = 0; py < size; py++) {
    const row = Buffer.alloc(1 + size * 4);
    for (let px = 0; px < size; px++) {
      let tile = 0;
      let lit = 0;
      for (let sy = 0; sy < N; sy++) {
        for (let sx = 0; sx < N; sx++) {
          const x = ((px + (sx + 0.5) / N) * 512) / size;
          const y = ((py + (sy + 0.5) / N) * 512) / size;
          if (!inTile(x, y, rounded)) continue;
          tile++;
          if (ink(x, y)) lit++;
        }
      }
      const o = 1 + px * 4;
      for (let i = 0; i < 3; i++) {
        row[o + i] = tile ? Math.round((TILE[i] * (tile - lit) + INK[i] * lit) / tile) : 0;
      }
      row[o + 3] = Math.round((tile * 255) / (N * N));
    }
    rows.push(row);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(Buffer.concat(rows), { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

const hex = (c) => '#' + c.map((v) => v.toString(16).padStart(2, '0')).join('').toUpperCase();
const path = (stroke) =>
  `<path d="${D}" fill="none"${stroke} stroke-width="${W}" stroke-linecap="round" stroke-linejoin="round"/>`;
const tile = (rx) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">
<rect width="512" height="512"${rx ? ` rx="${rx}"` : ''} fill="${hex(TILE)}"/>
<g transform="translate(${O} ${O}) scale(${S}) translate(${TX} 0)">${path(` stroke="${hex(INK)}"`)}</g>
</svg>
`;
// The tab icon: the mark alone, dark on a light tab bar and light on a dark one.
const favicon = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">
<style>path{stroke:${LIGHT_INK}}@media (prefers-color-scheme:dark){path{stroke:${hex(INK)}}}</style>
<g transform="translate(${TX} 0)">${path('')}</g>
</svg>
`;

const out = new URL('../public/', import.meta.url);
writeFileSync(new URL('favicon.svg', out), favicon);
writeFileSync(new URL('icon.svg', out), tile(RADIUS));
// Small tab icons for browsers without SVG icons: the tile, so the mark shows
// on any tab bar.
writeFileSync(new URL('favicon-16.png', out), png(16, true));
writeFileSync(new URL('favicon-32.png', out), png(32, true));
writeFileSync(new URL('icon-192.png', out), png(192, true));
writeFileSync(new URL('icon-512.png', out), png(512, true));
// Maskable: the platform cuts its own shape, so the tile fills the square.
writeFileSync(new URL('icon-maskable.svg', out), tile(0));
writeFileSync(new URL('icon-maskable-512.png', out), png(512, false));
// iOS rounds the corners itself and shows transparency as black.
writeFileSync(new URL('apple-touch-icon.png', out), png(180, false));
