# Logo concepts (2026-12-20)

Five concepts for the Ether logo. The owner picks one. Nothing here changes the app yet: `web/public` keeps its current icons and manifest until then.

Open [index.html](index.html) in a browser. It needs no build step and makes no network requests. It shows each concept at 16, 32, 64, 180 and 512 px on light and dark, as an app icon with the maskable safe zone, pixel by pixel at 16 px, in a browser tab, on a phone home screen, and as lockups.

| Concept | The idea |
| --- | --- |
| [Relay](relay/) | A lowercase e whose stroke hands off to a node. The smallest step from today's "e" tile. |
| [Thread](thread/) | One line that loops once, like a hand-written e, and ends at a node. |
| [Arch](arch/) | An open doorway with a node inside: your own place. |
| [Tether](tether/) | An epsilon (first letter of aither) of two bowls held by one short line. |
| [Cairn](cairn/) | Three stacked stones; the top one, in the accent color, leads. **Recommended.** |

All five share one wordmark, "ether" in lowercase, drawn as monoline paths (no font needed). The colors come from the app theme in `web/src/styles/ether.css`: ink `#18191C` / `#E4E5E8` and the blue accent `#3D5CC2` / `#7B98E6` for one detail.

## Files in each concept folder

| File | Use |
| --- | --- |
| `mark.svg`, `mark-dark.svg` | The mark for light and dark backgrounds |
| `mark-mono.svg` | One color (`currentColor`) |
| `favicon.svg` | The mark; it switches colors with the browser's light or dark theme |
| `app-icon.svg` | The dark rounded tile for the PWA and the home screen; the mark sits inside the maskable safe zone |
| `lockup.svg`, `lockup-dark.svg`, `lockup-mono.svg` | Mark and wordmark side by side |

`build.cjs` writes all of these and `index.html` from the hand-drawn paths in it. Run `node build.cjs` after a change.

## How the chosen concept will be applied

1. Copy its `favicon.svg` to `web/public/icon.svg` (the `<link rel="icon">` in `web/index.html` already points there).
2. Make the PNGs from its `app-icon.svg`: `icon-192.png` (192 px) and `icon-512.png` (512 px).
3. Make `apple-touch-icon.png` (180 px) from `app-icon.svg`. iOS rounds the corners itself, so this one uses the square tile with no corner radius.
4. Make `icon-maskable-512.png` from `app-icon.svg` with a full-bleed square background: the platform cuts the shape, and the mark already stays inside the central 80% circle (the safe zone).
5. Keep `background_color` and `theme_color` in `manifest.webmanifest` as they are; they already match the tile.
6. Replace the letter tile in the sidebar brand with the mark.
