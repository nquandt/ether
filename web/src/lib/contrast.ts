/**
 * WCAG 2 contrast of the theme colors. The palettes are in
 * styles/ether.css (`.t-dark` and `.t-light`); contrast.test.ts checks the
 * pairs below in both, so a color change that loses contrast fails CI.
 */

/** The custom properties of one theme class, e.g. `t-light`, from the CSS text. */
export function tokens(css: string, theme: string): Record<string, string> {
  const block = new RegExp(`\\.${theme}\\{([^}]*)\\}`).exec(css)?.[1];
  if (!block) throw new Error(`no .${theme} block`);
  const out: Record<string, string> = {};
  for (const m of block.matchAll(/--([\w-]+):([^;]+)/g)) out[m[1]!] = m[2]!.trim();
  return out;
}

function channel(v: number): number {
  const c = v / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

/** The relative luminance of a `#RRGGBB` color. */
export function luminance(hex: string): number {
  const m = /^#([0-9a-f]{6})$/i.exec(hex.trim());
  if (!m) throw new Error(`not a #RRGGBB color: ${hex}`);
  const n = parseInt(m[1]!, 16);
  return 0.2126 * channel((n >> 16) & 255) + 0.7152 * channel((n >> 8) & 255) + 0.0722 * channel(n & 255);
}

/** The contrast ratio of two colors, 1 to 21. */
export function ratio(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p) as [number, number];
  return (x + 0.05) / (y + 0.05);
}

/** A pair to check: the color, the surface under it, the least ratio, and why. */
export type Pair = { fg: string; bg: string; min: number; what: string };

/** Text: 4.5:1 (WCAG 1.4.3). */
const TEXT = 4.5;
/** Parts that carry meaning (field borders, the focus ring, status dots): 3:1 (WCAG 1.4.11). */
const UI = 3;

/** The token pairs that the app draws, in both themes. */
export const PAIRS: Pair[] = [
  // Text on the surfaces it sits on.
  ...['background', 'card', 'popover', 'field', 'selection', 'accent', 'user', 'segment-on', 'code'].map((bg) => ({
    fg: 'foreground',
    bg,
    min: TEXT,
    what: 'text',
  })),
  ...['background', 'card', 'popover', 'field', 'selection', 'accent', 'segment-on'].map((bg) => ({
    fg: 'muted-foreground',
    bg,
    min: TEXT,
    what: 'second line',
  })),
  ...['background', 'card', 'popover', 'field', 'selection', 'accent'].map((bg) => ({
    fg: 'faint',
    bg,
    min: TEXT,
    what: 'quiet text, placeholder',
  })),
  { fg: 'link', bg: 'background', min: TEXT, what: 'link' },
  { fg: 'primary-foreground', bg: 'primary', min: TEXT, what: 'main button' },
  { fg: 'background', bg: 'foreground', min: TEXT, what: 'send button' },
  // Status words on the page and in their tinted boxes.
  ...(['info', 'warn', 'ok', 'danger', 'violet'] as const).flatMap((s) => [
    { fg: s, bg: 'background', min: TEXT, what: `${s} text` },
    { fg: s, bg: `${s}-bg`, min: TEXT, what: `${s} text in its box` },
    { fg: 'foreground', bg: `${s}-bg`, min: TEXT, what: `text in a ${s} box` },
    { fg: 'muted-foreground', bg: `${s}-bg`, min: TEXT, what: `second line in a ${s} box` },
  ]),
  { fg: 'tag-teal', bg: 'background', min: TEXT, what: 'tag' },
  { fg: 'tag-pink', bg: 'background', min: TEXT, what: 'tag' },
  // Parts that carry meaning.
  { fg: 'input', bg: 'background', min: UI, what: 'field border' },
  { fg: 'input', bg: 'field', min: UI, what: 'field border on its fill' },
  { fg: 'ring', bg: 'background', min: UI, what: 'focus ring' },
  { fg: 'ring', bg: 'field', min: UI, what: 'focus ring on a field' },
  { fg: 'border-strong', bg: 'background', min: UI, what: 'strong border' },
  { fg: 'primary', bg: 'background', min: UI, what: 'main button fill' },
  ...(['info', 'warn', 'ok', 'danger'] as const).map((s) => ({ fg: s, bg: 'background', min: UI, what: `${s} dot` })),
];

/** Each pair of a theme with its ratio, and whether it passes. */
export function check(t: Record<string, string>): (Pair & { ratio: number; ok: boolean })[] {
  return PAIRS.map((p) => {
    const fg = t[p.fg];
    const bg = t[p.bg];
    if (!fg || !bg) throw new Error(`missing token --${fg ? p.bg : p.fg}`);
    const r = ratio(fg, bg);
    return { ...p, ratio: r, ok: r >= p.min };
  });
}
