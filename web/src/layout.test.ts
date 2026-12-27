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
    expect(app).toMatch(/\.o\.ph-app \{[^}]*padding: var\(--top\) var\(--sar\) 0 var\(--sal\)/);
    expect(app).toMatch(/\.o\.ph-app \.c-tabbar \{[^}]*padding-bottom: var\(--tabs-pad\)/);
    expect(app).toContain('--tabs-pad: max(0px, var(--sab) - 14px)');
    expect(app).toMatch(/\.o\.ph-app\.no-tabs \{[^}]*padding-bottom: var\(--sab\)/);
  });
});

// CSS rules of one selector, joined (a selector can appear more than once).
function rules(css: string, selector: string): string {
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(`(?:^|\\n|\\})\\s*${esc}\\s*\\{([^}]*)\\}`, 'g');
  return [...css.matchAll(re)].map((m) => m[1]).join(';');
}

describe('shell height', () => {
  const app = read('./styles/app.css');

  it('pins the phone shell to the edges of the page', () => {
    const ph = rules(app, '.o.ph-app');
    expect(ph).toMatch(/position:\s*fixed/);
    expect(ph).toMatch(/inset:\s*0/);
    expect(ph).not.toMatch(/height:/);
  });

  it('gives the page the full screen in a home-screen app on iOS, and only there', () => {
    // 100% and 100dvh are one status bar too short there: an empty strip
    // showed under the tab bar. In a Safari tab 100vh goes under the toolbar.
    const code = app.replace(/\/\*[\s\S]*?\*\//g, '');
    const ios =
      /@supports \(-webkit-touch-callout: none\) \{\s*@media \(display-mode: standalone\), \(display-mode: fullscreen\) \{\s*html,\s*body,\s*#root \{\s*height: 100vh;\s*\}\s*\}/;
    expect(code).toMatch(ios);
    expect(code.replace(ios, '')).not.toMatch(/\d+[dsl]?vh/);
  });

  it('starts the top row below the blur of iOS 27 in a home-screen app, and only there', () => {
    expect(app).toContain('--top: calc(var(--sat) + var(--top-gap))');
    expect(app).toContain('--top-gap: 0px');
    expect(app).toMatch(/\(display-mode: standalone\) and \(orientation: portrait\)[^{]*\{\s*:root \{\s*--top-gap: 28px;/);
    // The title and its place are 44 px high. The blur has no visible effect in its last 3 px of 35.
    const row = Number(/height: (\d+)px/.exec(rules(app, '.o.ph-app .ph-top'))?.[1]);
    expect(28 + (row - 44) / 2).toBeGreaterThanOrEqual(32);
  });

  it('fills #root with the desktop shell', () => {
    expect(rules(app, '.o.f-desk')).toMatch(/height:\s*100%/);
  });
});

describe('composer', () => {
  const design = read('./styles/ether.css');
  const app = read('./styles/app.css');

  it('is one box: the global .bar of the design does not draw inside it', () => {
    expect(design).toMatch(/(^|\n)\.bar\{[^}]*border-bottom:1px solid/);
    const bar = rules(app, '.o .f-composer .bar');
    expect(bar).toMatch(/border-bottom:\s*0/);
    expect(bar).toMatch(/padding:\s*0/);
    expect(bar).toMatch(/min-height:\s*0/);
  });

  it('grows on the phone, in a thread too', () => {
    const field = rules(app, '.o.ph-app .c-field:has(textarea)');
    expect(field).toMatch(/height:\s*auto/);
    expect(field).toMatch(/align-items:\s*flex-end/);
    expect(rules(app, '.o.ph-app .c-field textarea')).toMatch(/max-height:/);
  });

  it('has no resize grip in the phone field', () => {
    expect(rules(app, '.o.ph-app .c-field textarea')).toMatch(/resize:\s*none/);
    expect(rules(app, '.o .f-composer textarea')).toMatch(/resize:\s*none/);
  });
});

describe('scroll bars', () => {
  const app = read('./styles/app.css');

  it('are thin and use the theme colors', () => {
    expect(rules(app, '.o ::-webkit-scrollbar')).toMatch(/width:\s*10px/);
    expect(rules(app, '.o ::-webkit-scrollbar-thumb')).toMatch(/background-color:\s*var\(--scroll-thumb\)/);
    expect(rules(app, '.o ::-webkit-scrollbar-thumb')).toMatch(/border:\s*2px solid transparent/);
    expect(rules(app, '.o ::-webkit-scrollbar-thumb:hover')).toMatch(/var\(--scroll-thumb-hover\)/);
    expect(rules(app, '.o ::-webkit-scrollbar-button')).toMatch(/display:\s*none/);
    expect(app).toMatch(/--scroll-thumb:\s*color-mix\([^)]*var\(--muted-foreground\)/);
    // Firefox: the standard properties, only where ::-webkit-scrollbar is unknown
    // (Chrome would drop the rules above and draw arrow buttons).
    expect(app).toMatch(/@supports not selector\(::-webkit-scrollbar\) \{[^@]*scrollbar-width:\s*thin;[^@]*scrollbar-color:\s*var\(--scroll-thumb\) transparent/);
  });
});

describe('desktop headers', () => {
  const app = read('./styles/app.css');
  const thread = read('./pages/Thread.tsx');

  it('never draw outside their column', () => {
    expect(app).toMatch(/\.o \.f-head,\s*\.o \.pane-head \{\s*min-width: 0;\s*overflow: hidden;/);
    expect(app).toMatch(/\.o\.f-desk \.f-col,\s*\.o\.f-desk \.f-list \{\s*container-type:\s*inline-size/);
    expect(rules(app, '.o .f-head > .crumb')).toMatch(/flex-shrink:\s*1000/);
  });

  it('drop the less important parts in a narrow column', () => {
    expect(app).toMatch(/@container \(max-width: 720px\) \{\s*\.o \.f-head \.hd-label \{\s*display: none/);
    expect(app).toMatch(/@container \(max-width: 680px\) \{\s*\.o \.f-head \.hd-wide \{\s*display: none/);
    expect(thread).toContain('className="hd-label"');
    expect(thread).toContain('className="hd-wide"');
    expect(thread).toContain('hd-narrow');
  });
});

describe('a file next to the conversation', () => {
  const app = read('./styles/app.css');
  const canvas = read('./ui/Canvas.tsx');
  const pane = read('./pages/FilePane.tsx');

  it('does not lose the handle to a frame during a drag', () => {
    expect(pane).toContain("classList.add('resizing')");
    expect(rules(app, 'body.resizing iframe')).toMatch(/pointer-events:\s*none/);
    expect(rules(app, '.o .pane-grip')).toMatch(/touch-action:\s*none/);
  });

  it('moves the canvas also when the drag starts on a board', () => {
    expect(app).toMatch(/\.o \.cv-b > iframe,\s*\.o \.cv-b > img \{[^}]*pointer-events:\s*none/);
    expect(rules(app, '.o .cv')).toMatch(/touch-action:\s*none/);
  });

  it('shows the boards with no scripts and no origin', () => {
    expect(canvas.match(/<iframe[^>]*>/g)).toHaveLength(1);
    expect(canvas).toMatch(/<iframe[^>]* sandbox="" /);
    expect(canvas).not.toMatch(/srcDoc|dangerouslySetInnerHTML|allow-scripts/);
  });
});
