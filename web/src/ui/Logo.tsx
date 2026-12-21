// Ether's logo mark: the thread e, one line that loops once like a hand-written
// e (design/logo-2026-12-20/final/). It draws in currentColor, so the theme
// tokens color it. scripts/icons.mjs draws the same path for the app icons.

/** The mark on its 32 grid. */
export const MARK_PATH = 'M4.5 22C12 22 22.5 18.5 22.5 11.5A6.5 6.5 0 0 0 9.5 11.5C9.5 19.5 14 25.5 23 25.5';

export function LogoMark({ size = 24 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 32 32" aria-hidden="true" style={{ display: 'block' }}>
      <path
        d={MARK_PATH}
        transform="translate(2.25 0)"
        fill="none"
        stroke="currentColor"
        strokeWidth={3.75}
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}
