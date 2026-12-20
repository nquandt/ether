import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const read = (p: string) => readFileSync(new URL(p, import.meta.url), 'utf8');

describe('phone layout', () => {
  const html = read('../index.html');
  const design = read('./styles/ether.css');
  const app = read('./styles/app.css');

  it('fills the screen of a notched phone and does not zoom', () => {
    const viewport = /<meta name="viewport" content="([^"]+)"/.exec(html)?.[1] ?? '';
    const parts = viewport.split(',').map((s) => s.trim());
    expect(parts).toContain('width=device-width');
    expect(parts).toContain('initial-scale=1');
    expect(parts).toContain('viewport-fit=cover');
    expect(html).toContain('<meta name="apple-mobile-web-app-capable" content="yes" />');
    expect(html).toContain('<meta name="apple-mobile-web-app-status-bar-style" content="black-translucent" />');
  });

  it('names the phone shell with a class the design CSS does not use', () => {
    // The design CSS has `.ph`, the desktop panel header; on the shell it
    // centered and squeezed every page.
    expect(design).toMatch(/(^|\n)\.ph\{/);
    expect(design).not.toMatch(/\.ph-app\b/);
    expect(app).not.toMatch(/\.o\.ph[\s,{.]/);
  });

  it('keeps the content out of the safe areas', () => {
    expect(app).toContain('--sat: env(safe-area-inset-top, 0px)');
    expect(app).toContain('--sab: env(safe-area-inset-bottom, 0px)');
    expect(app).toMatch(/\.o\.ph-app \{[^}]*padding: var\(--sat\) var\(--sar\) 0 var\(--sal\)/);
    expect(app).toMatch(/\.o\.ph-app \.c-tabbar \{[^}]*padding-bottom: var\(--sab\)/);
    expect(app).toMatch(/\.o\.ph-app\.no-tabs \{[^}]*padding-bottom: var\(--sab\)/);
  });
});
