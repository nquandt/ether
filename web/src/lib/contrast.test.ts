import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { check, luminance, ratio, tokens } from './contrast';

const css = readFileSync(new URL('../styles/ether.css', import.meta.url), 'utf8');

describe('contrast math', () => {
  it('matches the WCAG reference values', () => {
    expect(luminance('#FFFFFF')).toBeCloseTo(1, 6);
    expect(luminance('#000000')).toBe(0);
    expect(ratio('#000000', '#FFFFFF')).toBeCloseTo(21, 6);
    expect(ratio('#FFFFFF', '#FFFFFF')).toBe(1);
    // #767676 on white is the classic 4.54:1 gray.
    expect(ratio('#767676', '#FFFFFF')).toBeCloseTo(4.54, 2);
    expect(ratio('#FFFFFF', '#767676')).toBeCloseTo(4.54, 2);
  });

  it('reads the tokens of a theme', () => {
    const t = tokens('.t-x{--a:#010203;--b-c:#FFFFFF;--s:0 1px rgba(0,0,0,0.1)}', 't-x');
    expect(t).toEqual({ a: '#010203', 'b-c': '#FFFFFF', s: '0 1px rgba(0,0,0,0.1)' });
  });
});

describe.each(['t-dark', 't-light'])('the %s palette', (theme) => {
  const t = tokens(css, theme);

  it('has text at 4.5:1 and parts that carry meaning at 3:1', () => {
    const fails = check(t)
      .filter((r) => !r.ok)
      .map((r) => `--${r.fg} on --${r.bg} (${r.what}): ${r.ratio.toFixed(2)} < ${r.min}`);
    expect(fails).toEqual([]);
  });

  it('shows the person’s bubble on the page', () => {
    // The bubble is also known by its place (at the right), so WCAG does not
    // ask 3:1 of its fill; it must still show. It was 1.00 in the light theme.
    expect(ratio(t.user!, t.background!)).toBeGreaterThanOrEqual(1.2);
    expect(ratio(t.foreground!, t.user!)).toBeGreaterThanOrEqual(4.5);
  });

  it('draws the selected segment with tokens, not a color of its own', () => {
    // The light ring was #D6D8DD, the old --input, and stayed when --input
    // changed.
    const shadow = t['segment-shadow'] ?? '';
    expect(shadow).not.toMatch(/#[0-9a-f]{3,8}\b|rgba?\(|hsla?\(/i);
  });
});
