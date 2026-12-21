# Logo concepts (2026-12-20)

**Decision (2026-12-21):** the name stays Ether. The logo is Round 2's **Thread ball** e, without its node: one line that loops once, like a hand-written e. It is the icon, and it is the first e of the wordmark "ether"; the other letters are plain, in the same weight. Owner: "I think number 4 is what we should go with" (round 10b, #4). The brand kit is in [final/](final/), with a page at [final/index.html](final/index.html). See also `docs/decisions.md`.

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

## Round 4

Owner feedback on round 3: more options; make the thread marks look more like an e; more variations of the dot to the left of the e; and marks with no letter at all. Open [round-4/index.html](round-4/index.html). It has two comparison rows: the 15 round-4 marks, then the earlier marks for reference (Relay bold and Thread bold from round 2, the dot-first and cursive marks from round 3). This round makes no picks; the owner chooses.

| Mark | Group | The idea |
| --- | --- | --- |
| [Thread e, round](round-4/thread-e-round/) | Thread e | A round e whose terminal runs out flat along the bottom to the node |
| [Thread e, slanted](round-4/thread-e-slant/) | Thread e | The same e slanted 10°, a little lighter |
| [Thread e, geometric](round-4/thread-e-geo/) | Thread e | A heavy geometric e; the terminal leaves as a straight line to a larger node |
| [Thread e, lead-in](round-4/thread-e-lead/) | Thread e | A short entry tail rises into the bar; the e ends as a line to the node |
| [Thread e, light](round-4/thread-e-light/) | Thread e | A large, light e with a long exit line and a small node |
| [Dot alone, bar height](round-4/dot-bar-large/) | Dot first | A large free node at bar height, then a plain e |
| [Dot alone, baseline](round-4/dot-baseline/) | Dot first | The node rests on the baseline before the e |
| [Dot alone, x-height](round-4/dot-xheight/) | Dot first | A small node high at the left, level with the top of the e |
| [Dot joined, heavy](round-4/dot-joined-heavy/) | Dot first | A heavy e and a large node on a short line into the bar |
| [Dot free, line, light](round-4/dot-line-light/) | Dot first | A small free node, a gap, then a long thin line into the bar of a light e |
| [Handover](round-4/handover/) | No letter | Two nodes joined by one arc: work passes from one machine to the next |
| [Field](round-4/field/) | No letter | Three waves of one medium; the middle one carries the work |
| [Room](round-4/room/) | No letter | A space with one open corner; the node steps through it |
| [Orbit](round-4/orbit/) | No letter | Your space at the centre, one agent on its path around it |
| [Mesh](round-4/mesh/) | No letter | Three nodes joined in one closed loop; one leads |

- **Small sizes:** Thread e, light and Dot free, line, light thin out at 16 px, so either one needs a 16 px master at 3.75 to 4 units. The other marks hold at 16 px as drawn.
- **Possible readings:** at 16 px, Thread e, lead-in can read as "æ". Orbit is close to a ringed planet, Mesh to a warning triangle, Handover to an arch or a magnet, and Field to a water sign.

## Round 5

Owner idea: what if the name were spelled aether? Then the mark could be "a." (the short form of a.ether), just an a, or the æ ligature. This round explores that spelling only; nothing in the repo or the app is renamed. Open [round-5/index.html](round-5/index.html). It has two comparison rows: the 13 round-5 marks, then Thread e round, Dot joined heavy and Room from round 4 for reference. Every lockup uses the word aether. This round makes no picks; the owner chooses.

| Mark | Group | The idea |
| --- | --- | --- |
| [a., round](round-5/a-dot-round/) | a. | A round single-storey a and a free node on the baseline |
| [a., two-storey](round-5/a-dot-double/) | a. | A two-storey a, as text faces draw it, and a free node |
| [a., joined](round-5/a-dot-joined/) | a. | The foot of the stem curls out into the node |
| [a., heavy](round-5/a-dot-heavy/) | a. | A compact, heavy a with a large node |
| [a·, middle dot](round-5/a-dot-mid/) | a. | A large, light a; a small node at the middle of the letter |
| [• a, free](round-5/dot-a-free/) | • a / thread a | A large free node on the left, then a round a |
| [• a, joined at the base](round-5/dot-a-baseline/) | • a / thread a | The node on the baseline; its line runs in under the a and becomes the bowl |
| [• a, ball terminal](round-5/dot-a-ball/) | • a / thread a | A two-storey a whose top stroke starts at the node |
| [Thread a](round-5/thread-a/) | • a / thread a | The bowl runs on under the stem as a line to the node |
| [æ, classic](round-5/ae-classic/) | æ | A two-storey a and an e that share one stroke; no node |
| [æ, geometric](round-5/ae-geo/) | æ | A whole round a and an e joined by its bar; the e ends in the node |
| [æ, thread](round-5/ae-thread/) | æ | A round a; its stem runs into the bar of the e, which runs out to the node |
| [æ, grown from the lead-in](round-5/ae-lead/) | æ | Round 4's Thread e lead-in, with the lead-in drawn as a small a |
| ["aether"](round-5/wm-aether/) | Wordmark | Round a; paired with a., round |
| ["aether", two-storey a](round-5/wm-aether-two/) | Wordmark | Two-storey a; paired with a., two-storey |
| ["a.ether"](round-5/wm-a-ether/) | Wordmark | The node is the dot; paired with a., heavy |
| ["æther"](round-5/wm-ae-ther/) | Wordmark | The ligature with a two-storey a; paired with æ, classic |

The wordmark folders also hold `wordmark.svg`, `wordmark-dark.svg` and `wordmark-mono.svg`.

- **Small sizes:** the a marks at 3.75 units or more hold at 16 px as drawn. a·, middle dot and the æ marks close up at 16 px; any of them would need a heavier 16 px master, or an a. mark as the favicon.
- **Possible readings:** a round a and an e that touch read as "œ". That is why æ, geometric and æ, thread keep a small gap between the stem and the e, and why the æther wordmark uses the two-storey a. Also: • a, joined at the base can read as an underlined a, and a·, middle dot as a list bullet.

## Round 6

Owner feedback on round 5: if the logo keeps dots, marks or ligatures, the full name should contain those shapes. So each entry here is one full wordmark ("aether" or "æther") whose first glyph is the mark. The icon is that glyph cut out of the word; no icon is placed beside a plain word. A second note from the owner asked for fresh a and æ ideas, and for a loose thread again, so groups 5 and 6 cover those. This round explores the aether spelling only; nothing in the repo or the app is renamed. Open [round-6/index.html](round-6/index.html). This round makes no picks; the owner chooses.

Groups: 1 the joined-at-the-base a in three weights; 2 other round-5 marks as the first a; 3 æther with the æ as the mark; 4 the node repeated once inside the word; 5 fresh a and æ constructions; 6 loose thread.

| Entry | Group | The idea |
| --- | --- | --- |
| [aether, joined at the base, regular](round-6/base-regular/) | 1 | The screenshot mark as the first a; letters at its weight |
| [aether, joined at the base, light and open](round-6/base-light/) | 1 | Lighter stroke, wider spacing |
| [aether, joined at the base, heavy and tight](round-6/base-heavy/) | 1 | Heavier stroke, larger node, tighter spacing |
| [a.ether](round-6/a-dot/) | 2 | Round a and its node, then ether |
| [aether, thread a](round-6/thread-a/) | 2 | The bowl runs under the stem to the node before the e |
| [•aether](round-6/dot-a/) | 2 | A free node in front of the round a |
| [aether, ball terminal a](round-6/ball-a/) | 2 | Two-storey a whose top stroke starts at the node |
| [æther, thread æ](round-6/ae-thread/) | 3 | The æ is the mark; its e runs out to the node |
| [æther, geometric æ](round-6/ae-geo/) | 3 | Round a and an e on its bar; the e ends in the node |
| [aether, the e ends in a node](round-6/base-e-node/) | 4 | A small second node at the end of the first e |
| [aether, the word ends in a node](round-6/base-r-node/) | 4 | A small second node at the end of the r |
| [Orbit a](round-6/fresh-alpha/) | 5 | The a as one loop that crosses itself and lands on the node |
| [Handover a](round-6/fresh-handover/) | 5 | Top and bottom halves meet at a node on the stem |
| [Counter a](round-6/fresh-counter/) | 5 | A heavy a whose counter holds the node |
| [Room a](round-6/fresh-room/) | 5 | A square bowl open at the lower left; the node steps out |
| [Meeting æ](round-6/fresh-ae-meet/) | 5 | The a and the e meet at the stem; the node is the meeting point |
| [Orbit æ](round-6/fresh-ae-orbit/) | 5 | One line from a node: a loop for the a, then the bar of the e |
| [Loose a, to a node](round-6/loose-a-node/) | 6 | Relaxed hand-drawn a trailing to the node; the word ends at a node |
| [Loose a, lead-in, open](round-6/loose-a-lead/) | 6 | An entry stroke, the a, an open trail; no node |
| [Loose a, slanted](round-6/loose-a-slant/) | 6 | The loose a slanted 12° |
| [Loose a, heavy](round-6/loose-a-heavy/) | 6 | The loose a at a heavy weight for small sizes |
| [Loose æ, to a node](round-6/loose-ae-node/) | 6 | One line: a, stem, the loop of the e, out to the node |
| [Loose æ, lead-in, slanted, open](round-6/loose-ae-lead/) | 6 | An entry stroke, a slanted æ, an open trail |

Each folder holds `wordmark.svg`, `wordmark-dark.svg`, `wordmark-mono.svg` (the full name) and the icon files (`mark*.svg`, `favicon.svg`, `app-icon.svg`). In the print entries, the letters after the mark are the earlier wordmark letters, drawn at the mark's own stroke weight and x-height. The loose entries write the whole word in one line, starting from the mark.

- **16 px:** these icons hold as drawn: groups 1, 2 and 4, and the Orbit, Handover, Counter and Room a. Every æ icon fills in, and so do the loose a marks at 3.25 to 3.5 units; they would need a heavier 16 px master or an a mark as the favicon. Loose a, heavy is the one loose mark that keeps its counter open.
- **Possible readings:** the Orbit a can read as a Greek alpha. In thread æ, the node before the t can read as a full stop (æ.ther). One repeated node stays quiet when it is smaller than the first; a third would be busy.

## Round 7

Owner feedback on round 6: consider no dot at all, since the dot makes some of it difficult. Every entry here has no node or dot. As in round 6, each entry is a full wordmark whose first glyph is the icon. Open [round-7/index.html](round-7/index.html). This round makes no picks.

Groups: 1 round-6 favourites without the node, re-balanced; 2 a detail from the stroke itself; 3 loose thread without a node; 4 a quiet baseline.

| Entry | Group | The idea |
| --- | --- | --- |
| [Joined at the base, regular](round-7/base-regular/) | 1 | The line runs in along the baseline and becomes the bowl |
| [Joined at the base, heavy](round-7/base-heavy/) | 1 | The same, heavier, with a slightly smaller bowl |
| [Thread a](round-7/thread-a/) | 1 | The bowl runs on under the stem and trails out |
| [Counter a](round-7/counter-a/) | 1 | A heavy a; the counter is plain negative space |
| [Handover a](round-7/handover-a/) | 1 | The bottom of the bowl stops short of the stem |
| [Room a](round-7/room-a/) | 1 | A square bowl with one opening at the foot of the stem |
| [Overlap a](round-7/overlap-a/) | 2 | The stem stands inside the bowl; a sliver shows past it |
| [Cut a](round-7/cut-a/) | 2 | One cut through the bowl at the upper left |
| [Contrast a](round-7/contrast-a/) | 2 | A light bowl and a heavy stem |
| [Loose a, heavy](round-7/loose-a/) | 3 | A hand-drawn a trailing into the word, open end |
| [Loose æ, heavy](round-7/loose-ae/) | 3 | One heavy hand-drawn line for æ, open end |
| [Clean aether](round-7/clean-aether/) | 4 | A round a with the curved foot of the t; plain letters |

- **16 px:** most entries hold as drawn. The exceptions: the overlap and the cut shrink to about a pixel, so Overlap a and Cut a read as a plain a at 16 px. The e loop of Loose æ, heavy fills in, so it would need a small-size master.
- **Dropped:** an a whose bowl and stem do not quite meet. With any gap it reads as "ol".
- **Possible readings:** the joined-at-the-base marks can read as an underlined a.

## Round 8

Owner feedback on round 7: what about æ in a lot of these shapes? Each round-7 shape is drawn again as an æ, used as the first glyph of "æther", and the icon is that æ. Each entry shows its round-7 a next to it. No node or dot anywhere. Open [round-8/index.html](round-8/index.html). This round makes no picks.

A round a with an e that touches its stem reads as "œ". The table says how each shape avoids it: **gap** (the e hangs on the stem by its bar, clear of it), **shared stem** (a two-storey a, the classic æ) or **top join** (handwriting).

| Entry | œ fix | 16 px master | a vs æ |
| --- | --- | --- | --- |
| [æ, joined at the base, regular](round-8/base-regular/) | gap | yes | The entry line is shorter; the a is the clearer icon at 16 px |
| [æ, joined at the base, heavy](round-8/base-heavy/) | gap | yes | The e counter closes first; the heavy a did not need a master |
| [æ, thread](round-8/thread-a/) | gap | yes | The thread joins both bowls along the baseline |
| [æ, counter](round-8/counter-a/) | gap | yes | A dark block at 16 px; the a is the stronger icon |
| [æ, handover](round-8/handover-a/) | gap | yes | The gap in the a now faces the e |
| [æ, room](round-8/room-a/) | gap | no | Two square rooms; square counters hold at 16 px |
| [æ, overlap](round-8/overlap-a/) | gap | yes | The sliver past the stem sits between a and e; an overlapping e read as œ |
| [æ, cut](round-8/cut-a/) | gap | yes | The cut stays on the a; it closes at 16 px, as in round 7 |
| [æ, contrast](round-8/contrast-a/) | gap | yes | The heavy stem is the spine between two light bowls |
| [æ, loose, heavy](round-8/loose-a/) | top join | yes | The loose a keeps its counter at 16 px; the æ needs a simpler loop |
| [æ, clean](round-8/clean-aether/) | shared stem | yes | The quiet curve moves into the two-storey a |

**16 px.** An æ puts two bowls in one square, so each bowl gets about half the pixels of an a. Only Room æ holds as drawn. The other ten have a 16 px master (`mark-16.svg`, with dark and one-color versions): a wider glyph that uses the full grid, with the gap and the entry line cut back. The page shows each master next to the scaled-down full mark; `favicon.svg` uses the master. Even with masters, Counter æ and both joined-at-the-base marks are dark at 16 px.

## Round 9

Owner feedback on round 8: variations of number 3, the thread æ. Ten variations, each the first glyph of "æther", shown next to its matching thread a (the same path, tail and weight, without the e; files `a-mark.svg` and `a-wordmark.svg`). No node or dot anywhere. Open [round-9/index.html](round-9/index.html). This round makes no picks.

| Entry | What varies | œ fix | Holds at 16 px without a master |
| --- | --- | --- | --- |
| [As in round 8](round-9/base/) | the reference: baseline thread, straight tail, regular | gap | no |
| [Entering from the left](round-9/enter/) | the thread comes in before the a; short tail | gap | no |
| [Out of the e only](round-9/exit/) | closed a; only the e's bottom runs out; long tail | gap | **yes** |
| [One stroke](round-9/one/) | one line, no lift; rises into the e's bar; open e terminal | thread only | **yes** |
| [Tail under the t](round-9/under-t/) | in the wordmark the tail runs under the t into its foot | gap | no |
| [Tail curving up](round-9/up/) | the tail flicks up past the e | gap | no |
| [Thread as the only link](round-9/thread-link/) | the e's bar stops short of the stem; medium | thread only | no |
| [Heavy, narrow e](round-9/heavy/) | heavy, e at 85% width | gap | no |
| [Slanted 9°](round-9/slant/) | the reference slanted, wordmark and all | gap | no |
| [Medium, narrow e](round-9/narrow/) | medium, e at 88% width | gap | no |

**œ.** No e touches the stem from the side. "Gap": the e's bar runs back to the stem and its bowl stays 1.5 to 1.75 units clear. "Thread only": the bar stops at the e, and the baseline thread is the only link.

**16 px.** The eight that fill in have a wider `mark-16.svg` master (with dark and one-color versions), shown next to the scaled-down full mark; `favicon.svg` uses it. The heavy one is dark even with its master.

## Round 10

Owner decision on round 9: "the e from that æ we liked, and go with ether." The name stays Ether, and the mark is the thread e, used as the icon and as the first glyph of "ether". Eight variations; the page also shows "Ether" once, with a drawn capital E whose bottom arm runs out like the thread. No node or dot anywhere. Open [round-10/index.html](round-10/index.html). This round makes no picks.

| Entry | What varies | Holds at 16 px without a master |
| --- | --- | --- |
| [The terminal as the thread](round-10/terminal/) | the e of the thread æ as it was: the bowl runs round the bottom and straight out; regular | yes |
| [Short tail, medium](round-10/short/) | the tail just clears the bowl | yes (reads as a plain bold e) |
| [Long tail](round-10/long/) | the thread runs well past the e; regular | yes (the e is smaller) |
| [Tail curving up, medium](round-10/up/) | the tail flicks up past the bowl | yes |
| [Tail under the t, medium](round-10/under-t/) | in the wordmark the tail runs under the t into its foot | yes |
| [Narrow, tilted bar, medium](round-10/narrow-tilt/) | e at 88% width, bar tilted 8° | yes (the tilt shows from 32 px) |
| [Open terminal, medium](round-10/open/) | the thread comes in from the left and rises into the bar; the e ends open | no: has a `mark-16.svg` master |
| [Slanted 9°, medium](round-10/slant/) | the medium e slanted, wordmark and all | yes |

**In the wordmark** the thread e reads as the plain first e of "ether" at text sizes; the thread shows from about 40 px tall, and most clearly in the tail-under-the-t version.

## Round 10b

Owner request: show "ether" with the thread-type e of the first rounds, with only the first letter as the logo e. Open [round-10b/index.html](round-10b/index.html). It is a compact page: each mark beside its wordmark at 120 px and 48 px tall, light and dark; the second e of "ether" is a plain e in the same weight. The marks are as drawn in rounds 1 to 4, without their node, so each ends in its plain line; slanted marks get letters slanted by the same angle. This round makes no picks.

| Round | Thread-type e marks |
| --- | --- |
| 1 | [Thread](round-10b/r1-thread/) |
| 2 | [Thread bold](round-10b/r2-thread-bold/), [Thread spiral](round-10b/r2-thread-spiral/), [Thread ball](round-10b/r2-thread-ball/), [Through-line](round-10b/r2-hybrid-through/), [Sweep](round-10b/r2-hybrid-sweep/) |
| 3 | [Cursive upright](round-10b/r3-cursive-upright/), [Cursive 12°](round-10b/r3-cursive-12/), [Cursive 20°](round-10b/r3-cursive-20/), [Cursive italic](round-10b/r3-cursive-italic/), [Cursive rising](round-10b/r3-cursive-rising/) |
| 4 | [Thread e, round](round-10b/r4-thread-e-round/), [slanted](round-10b/r4-thread-e-slant/), [geometric](round-10b/r4-thread-e-geo/), [lead-in](round-10b/r4-thread-e-lead/), [light](round-10b/r4-thread-e-light/) |

The round-3 dot-first marks are left out: without their node they are a lead-in e, which round 4's Thread e, lead-in already covers.

## Final

The brand kit for the chosen mark, in [final/](final/). `final/build.cjs` writes it.

| File | Use |
| --- | --- |
| `mark.svg`, `mark-dark.svg`, `mark-mono.svg` | The mark on the 32 grid; mono uses `currentColor` |
| `favicon.svg` | The mark, switching ink with `prefers-color-scheme` |
| `app-icon.svg` | The rounded app tile (dark) |
| `app-icon-maskable.svg` | Full-bleed square for maskable PWA icons and apple-touch-icon; the mark stays inside the safe zone |
| `wordmark.svg`, `wordmark-dark.svg`, `wordmark-mono.svg` | "ether" with the mark as the first e |

The mark holds at 16 px as drawn, so there is no 16 px master.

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
