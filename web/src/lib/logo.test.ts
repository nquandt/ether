import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';
import { iconHref, isFaint, markOn, SWATCHES } from './logo';

test('the mark is clear on every background to choose from', () => {
  for (const s of SWATCHES) expect(isFaint({ background: s.color, mark: markOn(s.color) }), s.name).toBe(false);
  expect(markOn('#000000')).toBe('#ffffff');
  expect(markOn('#ffff00')).toBe('#18191c');
});

test('new colors give an icon a new address', () => {
  expect(iconHref('/favicon.svg', { background: '#c4314b', mark: '#ffffff' })).toBe('/favicon.svg?v=c4314b-ffffff');
  expect(iconHref('/favicon.svg', null)).toBe('/favicon.svg');
});

test('the service worker keeps no icon and no manifest: their colors can change', () => {
  const sw = readFileSync(new URL('../../sw.js', import.meta.url), 'utf8');
  const html = readFileSync(new URL('../../index.html', import.meta.url), 'utf8');
  const bypass = /const BYPASS = \[([^\]]*)\]/.exec(sw)![1]!.match(/[^', ]+/g)!;
  const links = [...html.matchAll(/<link rel="(?:manifest|icon|apple-touch-icon)" href="([^"]+)"/g)].map((m) => m[1]!);
  expect(links.length).toBe(5);
  for (const l of links) expect(bypass.some((p) => l.startsWith(p)), l).toBe(true);
});
