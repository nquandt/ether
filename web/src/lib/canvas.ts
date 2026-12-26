/**
 * A design canvas: `canvas.json` says where each board (a saved page) is, and
 * the notes between them. An agent or an import wrote it, so nothing in it is
 * trusted: only numbers and short texts come out, and all else is left out.
 */
import type { ThreadFile } from '../api/client';

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Board extends Rect {
  /** The name in the canvas, such as `Main.dc.html`. */
  name: string;
  title: string;
}

export interface Note {
  id: string;
  x: number;
  y: number;
  text: string;
  /** Pixels of the canvas. */
  size: number;
  maxW: number | null;
}

export interface Canvas {
  title: string;
  /** In the order that the canvas gives. */
  boards: Board[];
  notes: Note[];
  /** The canvas has more than Ether shows. */
  more: boolean;
}

/** More boards or notes than this are left out. */
export const MAX_BOARDS = 200;
export const MAX_NOTES = 500;
/** The most boards that are live pages at one time. */
export const MAX_LIVE = 24;

const FAR = 1_000_000;
const MAX_SIDE = 20_000;
const MAX_TITLE = 200;
const MAX_TEXT = 5_000;

type Json = Record<string, unknown>;

const isObject = (v: unknown): v is Json => typeof v === 'object' && v !== null && !Array.isArray(v);
const near = (v: unknown): number | null => (typeof v === 'number' && Math.abs(v) <= FAR ? v : null);
const side = (v: unknown): number | null => (typeof v === 'number' && v > 0 && v <= MAX_SIDE ? v : null);
const text = (v: unknown, max: number): string => (typeof v === 'string' ? v.trim().slice(0, max) : '');

/** The sizes of the kinds of notes: a heading reads from far away. */
const SIZES: Record<string, number> = { title1: 96, title2: 64, title3: 40 };
const NOTE = 24;

/** Whether a file has the name of a canvas. Its content decides if it is one. */
export function namedCanvas(f: Pick<ThreadFile, 'name' | 'kind'>): boolean {
  return f.kind === 'json' && baseName(f.name).toLowerCase() === 'canvas.json';
}

/** Reads a canvas; null for a text that is none. */
export function parseCanvas(source: string): Canvas | null {
  let all: unknown;
  try {
    all = JSON.parse(source);
  } catch {
    return null;
  }
  if (!isObject(all) || !isObject(all.boards)) return null;
  const boards = new Map<string, Board>();
  const found = Object.entries(all.boards);
  for (const [name, b] of found) {
    if (boards.size >= MAX_BOARDS) break;
    if (!isObject(b) || !name || name.length > MAX_TITLE) continue;
    const [x, y, w, h] = [near(b.x), near(b.y), side(b.w), side(b.h)];
    if (x == null || y == null || w == null || h == null) continue;
    boards.set(name, { name, x, y, w, h, title: text(b.title, MAX_TITLE) || baseName(name) });
  }
  if (boards.size === 0) return null;

  const ordered = new Map<string, Board>();
  for (const name of Array.isArray(all.order) ? all.order : []) {
    const b = typeof name === 'string' ? boards.get(name) : undefined;
    if (b) ordered.set(b.name, b);
  }
  for (const b of boards.values()) ordered.set(b.name, b);

  const notes: Note[] = [];
  const written = isObject(all.notes) ? Object.entries(all.notes) : [];
  for (const [id, n] of written) {
    if (notes.length >= MAX_NOTES) break;
    if (!isObject(n)) continue;
    const [x, y, words] = [near(n.x), near(n.y), text(n.text, MAX_TEXT)];
    if (x == null || y == null || !words) continue;
    const size = typeof n.kind === 'string' && Object.hasOwn(SIZES, n.kind) ? SIZES[n.kind]! : NOTE;
    notes.push({ id, x, y, text: words, size, maxW: side(n.maxW) });
  }
  return {
    title: text(all.title, MAX_TITLE),
    boards: [...ordered.values()],
    notes,
    more: found.length > MAX_BOARDS || written.length > MAX_NOTES,
  };
}

function baseName(name: string): string {
  return name.slice(Math.max(name.lastIndexOf('/'), name.lastIndexOf('\\')) + 1);
}

/** A name as the node keeps it (`clean_name` in files.rs): some characters become a space. */
function asSaved(name: string): string {
  return name
    .replace(/[<>:"|?*\n\t]/g, ' ')
    .replace(/\s+/g, ' ')
    .replace(/^[. ]+|[. ]+$/g, '');
}

/**
 * The saved file of each board. A thread keeps files without their folder, so
 * a board counts by its whole name, then by the last part when only one file
 * and one board have it.
 *
 * The version of a board is the newest one until the canvas was saved again:
 * a board can change without its canvas, and an agent saves the canvas and
 * its boards in any order. So the newest canvas shows the newest boards.
 * `read`: the canvases of the thread. A later one with another title, and
 * without this board, does not end the time of the board.
 */
export function boardFiles(boards: readonly Board[], files: readonly ThreadFile[], canvas: ThreadFile, read?: ReadonlyMap<string, Canvas>): Map<string, ThreadFile> {
  const later = files.filter((f) => f.name === canvas.name && f.version > canvas.version);
  const title = read?.get(canvas.id)?.title;
  const ends = (f: ThreadFile, base: string) => {
    const c = read?.get(f.id);
    return !c || c.title === title || c.boards.some((b) => asSaved(baseName(b.name)) === base);
  };
  const nexts = new Map<string, number>();
  const names = new Map<string, ThreadFile>();
  const bases = new Map<string, Set<string>>();
  for (const f of files) {
    const base = baseName(f.name);
    bases.set(base, (bases.get(base) ?? new Set()).add(f.name));
    const now = names.get(f.name);
    const next = nexts.get(base) ?? Math.min(...later.filter((l) => ends(l, base)).map((l) => l.created));
    nexts.set(base, next);
    const inTime = f.created < next;
    // In time, the newest; when no version is in time, the oldest there is.
    const better = !now || (inTime ? now.created >= next || f.version > now.version : now.created >= next && f.version < now.version);
    if (better) names.set(f.name, f);
  }
  const wanted = new Map<string, number>();
  for (const b of boards) wanted.set(asSaved(baseName(b.name)), (wanted.get(asSaved(baseName(b.name))) ?? 0) + 1);

  const out = new Map<string, ThreadFile>();
  for (const b of boards) {
    const base = asSaved(baseName(b.name));
    const same = bases.get(base);
    const f = names.get(b.name) ?? (wanted.get(base) === 1 && same?.size === 1 ? names.get([...same][0]!) : undefined);
    if (f && f.name !== canvas.name) out.set(b.name, f);
  }
  return out;
}

/** One saved version of a canvas. */
export interface CanvasFile {
  f: ThreadFile;
  canvas: Canvas;
  /** The same for each version of one canvas: agents call every canvas `canvas.json`, so its title tells them apart. */
  key: string;
  /** Each file that is a board of it, by the name of the file. */
  boards: ReadonlyMap<string, Board>;
}

/** The canvases of a thread, and which of them each file belongs to. */
export interface Shelf {
  /** By the ID of the file, the oldest first. */
  canvases: ReadonlyMap<string, CanvasFile>;
  read: ReadonlyMap<string, Canvas>;
  /** The canvas that a file is, or is a board of. */
  of: (f: ThreadFile) => CanvasFile | undefined;
}

export const NO_CANVAS: Shelf = { canvases: new Map(), read: new Map(), of: () => undefined };

/** `read`: the canvases by the ID of their file; a file that is none is not in it. */
export function shelfOf(files: readonly ThreadFile[], read: ReadonlyMap<string, Canvas>): Shelf {
  const all: CanvasFile[] = [];
  for (const f of files) {
    const canvas = read.get(f.id);
    if (!canvas) continue;
    const saved = boardFiles(canvas.boards, files, f, read);
    const boards = new Map(canvas.boards.flatMap((b) => (saved.has(b.name) ? [[saved.get(b.name)!.name, b] as const] : [])));
    all.push({ f, canvas, key: `${f.name}\n${canvas.title}`, boards });
  }
  if (all.length === 0) return NO_CANVAS;
  all.sort((a, b) => a.f.created - b.f.created || a.f.version - b.f.version);
  const canvases = new Map(all.map((c) => [c.f.id, c]));
  return {
    canvases,
    read,
    of: (f) => {
      const own = canvases.get(f.id);
      if (own) return own;
      // The last canvas before the file was saved; a board can also come before its canvas.
      const has = all.filter((c) => c.boards.has(f.name));
      return has.filter((c) => c.f.created <= f.created).at(-1) ?? has[0];
    },
  };
}

/** The board that a file is, in its canvas. */
export function boardOf(f: ThreadFile, shelf: Shelf): Board | undefined {
  return shelf.of(f)?.boards.get(f.name);
}

/** The name that people see: a canvas and its boards have titles. */
export function shownName(f: ThreadFile, shelf: Shelf): string {
  return shelf.canvases.get(f.id)?.canvas.title || boardOf(f, shelf)?.title || f.name;
}

// ---- The view: `x` and `y` are where the point 0,0 of the canvas is in the window, `z` is the scale. ----

export interface View {
  x: number;
  y: number;
  z: number;
}

export interface Size {
  w: number;
  h: number;
}

export const MAX_ZOOM = 4;
const MIN_ZOOM = 0.05;

/** The room that a note takes. A guess: the text is not measured. */
function noteBox(n: Note): Rect {
  const long = Math.max(...n.text.split('\n').map((l) => l.length)) * n.size * 0.55;
  const w = Math.min(n.maxW ?? Infinity, long, MAX_SIDE);
  const lines = n.text.split('\n').reduce((s, l) => s + Math.max(1, Math.ceil((l.length * n.size * 0.55) / Math.max(w, 1))), 0);
  return { x: n.x, y: n.y, w, h: Math.min(lines * n.size * 1.25, MAX_SIDE) };
}

/**
 * The free height above each board, in the pixels of the canvas: its title
 * has one size on the screen, so far away it would lie over what is above.
 */
export function roomAbove(c: Pick<Canvas, 'boards' | 'notes'>): Map<string, number> {
  const all: Rect[] = [...c.boards, ...c.notes.map(noteBox)];
  return new Map(
    c.boards.map((b) => {
      const above = all.filter((r) => r !== b && r.y < b.y && r.x < b.x + b.w && r.x + r.w > b.x);
      return [b.name, Math.max(0, Math.min(...above.map((r) => b.y - r.y - r.h)))];
    }),
  );
}

/** The rectangle around all boards and notes. */
export function boundsOf(c: Pick<Canvas, 'boards' | 'notes'>): Rect {
  const all: Rect[] = [...c.boards, ...c.notes.map(noteBox)];
  const x = Math.min(...all.map((r) => r.x));
  const y = Math.min(...all.map((r) => r.y));
  return { x, y, w: Math.max(...all.map((r) => r.x + r.w)) - x, h: Math.max(...all.map((r) => r.y + r.h)) - y };
}

/** The view that shows a rectangle whole, in the middle. `pad`: free pixels around it. `most`: the largest scale. */
export function fit(r: Rect, s: Size, pad = 32, most = 1): View {
  const z = Math.min(most, Math.max(1, s.w - 2 * pad) / r.w, Math.max(1, s.h - 2 * pad) / r.h);
  return { z, x: (s.w - r.w * z) / 2 - r.x * z, y: (s.h - r.h * z) / 2 - r.y * z };
}

/** The scale stays between "all is visible" (or 5 %) and 400 %. */
export function zoomAt(v: View, by: number, at: { x: number; y: number }, all: number): View {
  const z = Math.min(MAX_ZOOM, Math.max(Math.min(MIN_ZOOM, all), v.z * by));
  const k = z / v.z;
  return { z, x: at.x - (at.x - v.x) * k, y: at.y - (at.y - v.y) * k };
}

/** Keeps a part of the canvas in the window: nobody gets lost in the empty space. */
export function keepIn(v: View, r: Rect, s: Size, part = 80): View {
  const [left, top] = [v.x + r.x * v.z, v.y + r.y * v.z];
  const [w, h] = [r.w * v.z, r.h * v.z];
  const dx = Math.min(s.w - part, Math.max(Math.min(part, s.w - part) - w, left)) - left;
  const dy = Math.min(s.h - part, Math.max(Math.min(part, s.h - part) - h, top)) - top;
  return dx === 0 && dy === 0 ? v : { ...v, x: v.x + dx, y: v.y + dy };
}

/** The same middle of the canvas in a window of another size. */
export function resized(v: View, from: Size, to: Size): View {
  return { ...v, x: v.x + (to.w - from.w) / 2, y: v.y + (to.h - from.h) / 2 };
}

/** How far a wheel event moves, in pixels. Some browsers count lines or pages. */
export function wheelPixels(delta: number, mode: number, page: number): number {
  return mode === 1 ? delta * 16 : mode === 2 ? delta * page : delta;
}

/** The scale of one wheel event with Ctrl, or of a pinch on a touchpad. */
export function wheelZoom(pixels: number): number {
  return Math.exp(-Math.max(-60, Math.min(60, pixels)) * 0.01);
}

/**
 * The boards that are live pages: the ones in the window (and a little around
 * it), the nearest to its middle first, then the ones that were live before,
 * so that a way back does not load them again. At most `cap`.
 */
export function liveBoards(boards: readonly Board[], v: View, s: Size, before: ReadonlySet<string>, cap = MAX_LIVE): Set<string> {
  const around = 200;
  const seen = boards
    .map((b) => ({ b, left: v.x + b.x * v.z, top: v.y + b.y * v.z, w: b.w * v.z, h: b.h * v.z }))
    .filter((r) => r.left < s.w + around && r.left + r.w > -around && r.top < s.h + around && r.top + r.h > -around)
    .map((r) => ({ name: r.b.name, far: Math.hypot(r.left + r.w / 2 - s.w / 2, r.top + r.h / 2 - s.h / 2) }))
    .sort((a, b) => a.far - b.far);
  const out = new Set(seen.slice(0, cap).map((r) => r.name));
  for (const name of before) {
    if (out.size >= cap) break;
    out.add(name);
  }
  return out;
}
