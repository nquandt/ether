# Logo concepts (2026-12-20)

Five concepts for the Ether logo. The owner picks one. Nothing here changes the app yet: `web/public` keeps its current icons and manifest until then.

Open [index.html](index.html) in a browser. It needs no build step and makes no network requests. It shows each concept at 16, 32, 64, 180 and 512 px on light and dark, as an app icon with the maskable safe zone, pixel by pixel at 16 px, in a browser tab, on a phone home screen, and as lockups.

| Concept | The idea |
| --- | --- |
| [Relay](relay/) | A lowercase e whose stroke hands off to a node. The smallest step from today's "e" tile. |
| [Thread](thread/) | One line that loops once, like a hand-written e, and ends at a node. |
| [Arch](arch/) | An open doorway with a node inside: your own place. |
| [Tether](tether/) | An epsilon (first letter of aither) of two bowls held by one short line. |
| [Cairn](cairn/) | Three stacked stones; the top one, in the accent color, leads. Round-1 pick; the owner was not convinced. |

All five share one wordmark, "ether" in lowercase, drawn as monoline paths (no font needed). The colors come from the app theme in `web/src/styles/ether.css`: ink `#18191C` / `#E4E5E8` and the blue accent `#3D5CC2` / `#7B98E6` for one detail.

## Round 2

Owner feedback on round 1: Relay and Thread are liked, Cairn is a maybe, Arch and Tether are out. Round 2 in [round-2/](round-2/) has eight marks: three variations of Relay, three of Thread, and two hybrids that put Relay's hand-off node on a single running line. Open [round-2/index.html](round-2/index.html); it adds a row with all eight side by side at 16 and 32 px. Round 1 is kept as it was.

| Mark | Family | The idea |
| --- | --- | --- |
| [Relay bold](round-2/relay-bold/) | Relay | Heavier stroke, larger node, wider gap to it. **Top pick.** |
| [Relay inline](round-2/relay-inline/) | Relay | Flat ends; the node sits in the mouth of the e, on its circle |
| [Relay ball](round-2/relay-ball/) | Relay | The node is joined to the stroke as a ball terminal |
| [Thread bold](round-2/thread-bold/) | Thread | Heavier stroke, larger loop. **Runner-up.** |
| [Thread spiral](round-2/thread-spiral/) | Thread | The line starts inside the loop: no crossing, an open counter |
| [Thread ball](round-2/thread-ball/) | Thread | The loop ends in the node, a ball terminal |
| [Through-line](round-2/hybrid-through/) | Hybrid | Relay's round e; its bar runs in from outside as one thread, then hands off |
| [Sweep](round-2/hybrid-sweep/) | Hybrid | A line sweeps up from the baseline into the bar of a round e, then hands off |

- **Top pick, Relay bold:** it is the clearest of the eight at 16 px, with an open e and a node that stays a separate dot.
- **Runner-up, Thread bold:** it is the Thread with the most character that still holds at 16 px.
- **Small sizes:** Relay bold and Thread bold need no separate small-size master. Thread spiral, Thread ball and Sweep are drawn at 3.75 units and fill in at 16 px. If one of them is picked, its favicon needs a 16 px master at 4.25 to 4.5 units.

Each round-2 folder has the same files as round 1 (below). `round-2/build.cjs` writes them.

## Round 3

The owner asked for two new directions before choosing. Open [round-3/index.html](round-3/index.html). Its comparison row shows all eight round-3 marks at 16 and 32 px, with Relay bold and Thread bold from round 2 at the right for reference. Rounds 1 and 2 are kept as they were.

| Mark | Family | The idea |
| --- | --- | --- |
| [Cursive upright](round-3/cursive-upright/) | Cursive | An upright hand-written e in one line, handing off to a node. **Runner-up.** |
| [Cursive 12°](round-3/cursive-12/) | Cursive | Slanted 12°, a small upward flick at the exit before the node |
| [Cursive 20°](round-3/cursive-20/) | Cursive | Slanted 20°, a larger loop, the node joined to the end of the line |
| [Cursive italic](round-3/cursive-italic/) | Cursive | A steep 28° italic, a narrow loop, a long exit to the node |
| [Cursive rising](round-3/cursive-rising/) | Cursive | A long rising entry stroke from the baseline into a round loop, slanted 8° |
| [Dot, gap](round-3/dot-gap/) | Dot first | A node, a small gap, then the line becomes the bar of the e |
| [Dot, joined](round-3/dot-joined/) | Dot first | A larger node with the line attached, running into the bar |
| [Dot, rising](round-3/dot-rising/) | Dot first | The node sits low at the left and the line climbs from it into the bar. **Top pick.** |

- **Top pick, Dot, rising:** it joins Relay's node and Thread's running line, and the e stays clear at 16 px.
- **Runner-up, Cursive upright:** it is the most legible cursive mark at 16 px.
- **Small sizes:** all round-3 marks are drawn at 3.9 to 4 units, which holds at 16 px, except Cursive italic. Its narrow loop fills in, so if it is picked, its favicon needs a 16 px master at 4.5 units.
- **Dropped:** a dot-first e whose line runs into the bowl rather than the bar. A one-stroke e that enters the bowl from the left has to open at the lower left, so it reads as a mirrored e.

The cursive marks are drawn upright with curves only and slanted in `round-3/build.cjs`, so each slant is an exact shear of the same drawing.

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
