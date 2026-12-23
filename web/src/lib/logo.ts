/**
 * The colors of the logo, which an owner sets for the whole Ether, so that
 * people who use more than one see which one a tab or an app is. Pure
 * functions; ui/Logo.tsx and shell/TabIcon.tsx draw with them.
 */
import { ratio } from './contrast';

export type LogoColors = { background: string; mark: string };

/** Backgrounds to choose from; each one differs from the others at tab size. */
export const SWATCHES: { name: string; color: string }[] = [
  { name: 'Red', color: '#c4314b' },
  { name: 'Orange', color: '#d9730d' },
  { name: 'Yellow', color: '#f2c230' },
  { name: 'Green', color: '#2e7d4f' },
  { name: 'Teal', color: '#0f8b8d' },
  { name: 'Blue', color: '#2f6fde' },
  { name: 'Purple', color: '#7b4fd0' },
  { name: 'Pink', color: '#d6478f' },
];

const LIGHT = '#ffffff';
const DARK = '#18191c';

/** The mark that reads best on a background: white where it is clear enough, else dark. */
export function markOn(background: string): string {
  return ratio(LIGHT, background) >= 3 ? LIGHT : DARK;
}

/** Whether the mark is hard to see on its background (WCAG 1.4.11). */
export function isFaint(c: LogoColors): boolean {
  return ratio(c.mark, c.background) < 3;
}

/**
 * The address of an icon in these colors. A browser keeps an icon by its
 * address, so new colors need a new one.
 */
export function iconHref(path: string, c: LogoColors | null | undefined): string {
  return c ? `${path}?v=${c.background.slice(1)}-${c.mark.slice(1)}` : path;
}
