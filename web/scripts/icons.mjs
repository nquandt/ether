// Draws Ether's app icons: the "e" mark of the sidebar (a light tile with a
// dark "e"), as SVG and as PNG in the sizes that installs need. No font and no
// image tool: the "e" is a ring with a gap and a bar, drawn the same way in
// both formats. Run: node scripts/icons.mjs (writes to public/).
import { writeFileSync } from 'node:fs';
import { deflateSync } from 'node:zlib';

const TILE = [0xe4, 0xe5, 0xe8]; // --foreground of the dark theme
const INK = [0x13, 0x14, 0x17]; // --background of the dark theme

// The mark on a 512 grid.
const C = 256; // centre
const RI = 80; // inner radius of the ring
const RO = 120; // outer radius
const GAP = 0.75; // the ring is open from angle 0 to GAP (radians, y down)
const BAR = [138, 236, 374, 276]; // x0, y0, x1, y1
const RADIUS = 120; // corner radius of the tile

function ink(x, y) {
  if (x >= BAR[0] && x <= BAR[2] && y >= BAR[1] && y <= BAR[3]) return true;
  const dx = x - C;
  const dy = y - C;
  const r = Math.hypot(dx, dy);
  if (r < RI || r > RO) return false;
  let a = Math.atan2(dy, dx);
  if (a < 0) a += 2 * Math.PI;
  return !(a > 0 && a < GAP);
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

/** An RGBA PNG of the mark, `size` px wide; 4x4 samples per pixel. */
function png(size, rounded) {
  const S = 4;
  const rows = [];
  for (let py = 0; py < size; py++) {
    const row = Buffer.alloc(1 + size * 4);
    for (let px = 0; px < size; px++) {
      let tile = 0;
      let dark = 0;
      for (let sy = 0; sy < S; sy++) {
        for (let sx = 0; sx < S; sx++) {
          const x = ((px + (sx + 0.5) / S) * 512) / size;
          const y = ((py + (sy + 0.5) / S) * 512) / size;
          if (!inTile(x, y, rounded)) continue;
          tile++;
          if (ink(x, y)) dark++;
        }
      }
      const o = 1 + px * 4;
      for (let i = 0; i < 3; i++) {
        row[o + i] = tile ? Math.round((TILE[i] * (tile - dark) + INK[i] * dark) / tile) : 0;
      }
      row[o + 3] = Math.round((tile * 255) / (S * S));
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
const R = (RI + RO) / 2;
const sx = C + R * Math.cos(GAP);
const sy = C + R * Math.sin(GAP);
const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">
<rect width="512" height="512" rx="${RADIUS}" fill="${hex(TILE)}"/>
<path d="M${sx.toFixed(2)} ${sy.toFixed(2)}A${R} ${R} 0 1 1 ${C + R} ${C}" fill="none" stroke="${hex(INK)}" stroke-width="${RO - RI}"/>
<rect x="${BAR[0]}" y="${BAR[1]}" width="${BAR[2] - BAR[0]}" height="${BAR[3] - BAR[1]}" fill="${hex(INK)}"/>
</svg>
`;

const out = new URL('../public/', import.meta.url);
writeFileSync(new URL('icon.svg', out), svg);
writeFileSync(new URL('icon-192.png', out), png(192, true));
writeFileSync(new URL('icon-512.png', out), png(512, true));
// Maskable: the platform cuts its own shape, so the tile fills the square.
writeFileSync(new URL('icon-maskable-512.png', out), png(512, false));
// iOS rounds the corners itself and shows transparency as black.
writeFileSync(new URL('apple-touch-icon.png', out), png(180, false));
