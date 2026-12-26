/**
 * Where a reader is in a thread. The place is a spot in the content, not a
 * number of pixels: the text wraps in another way when a panel opens, and
 * parts of a thread load late. The places are kept per entry of the browser's
 * history, so Back opens a thread where the reader left it, and a new visit
 * starts at the end.
 */

/** A spot: the item of the feed, the way down to the element at the top edge, and how far that element is over the edge. */
export interface Anchor {
  item: string;
  /** The index of each child, from the item down. */
  path: number[];
  /** The part of the element (0 to 1) that is above the edge. */
  part: number;
  /** Pixels from the edge down to an element that starts below it; less than 0: up to the end of one that is above it. */
  gap: number;
}

/** `end`: the reader follows the end. `top`: for a thread whose item is not there. */
export type Place = { end: true } | { end: false; top: number; anchor: Anchor | null };

export interface Box {
  top: number;
  height: number;
}

/** The place of an edge on an element. */
export function spotOn(box: Box, edge: number): Pick<Anchor, 'part' | 'gap'> {
  if (box.top >= edge) return { part: 0, gap: box.top - edge };
  const end = box.top + box.height;
  return end > edge ? { part: (edge - box.top) / box.height, gap: 0 } : { part: 1, gap: end - edge };
}

/** How many pixels to scroll so that the spot is at the edge again. */
export function scrollBy(box: Box, edge: number, at: Pick<Anchor, 'part' | 'gap'>): number {
  return box.top + box.height * at.part - at.gap - edge;
}

/**
 * The index of the element at an edge: the first of `n` that ends below it,
 * -1 when each ends above. They are in order, from the top down.
 */
export function firstBelow(n: number, bottom: (i: number) => number, edge: number): number {
  let lo = 0;
  let hi = n;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (bottom(mid) > edge) hi = mid;
    else lo = mid + 1;
  }
  return lo < n ? lo : -1;
}

/** The most places that stay. A person does not go back further. */
export const MAX_PLACES = 50;
const KEY = 'ether-places-in-threads';

type Store = Pick<Storage, 'getItem' | 'setItem'>;

const isNum = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);

function placeOf(v: unknown): Place | null {
  const p = v as { end?: unknown; top?: unknown; anchor?: unknown } | null;
  if (p?.end === true) return { end: true };
  if (!p || !isNum(p.top)) return null;
  const a = p.anchor as Partial<Anchor> | null | undefined;
  const good = a && typeof a.item === 'string' && Array.isArray(a.path) && a.path.every(isNum) && isNum(a.part) && isNum(a.gap);
  return { end: false, top: p.top, anchor: good ? { item: a.item!, path: a.path!, part: a.part!, gap: a.gap! } : null };
}

/** The places of this tab: in memory, and in the session of the tab for a reload. */
export class PlacesInThreads {
  private at: Map<string, Place> | null = null;
  private readonly store: () => Store;

  constructor(store: () => Store) {
    this.store = store;
  }

  private all(): Map<string, Place> {
    if (this.at) return this.at;
    this.at = new Map();
    try {
      const kept = JSON.parse(this.store().getItem(KEY) ?? '[]') as unknown;
      for (const e of Array.isArray(kept) ? kept : []) {
        const place = Array.isArray(e) && typeof e[0] === 'string' ? placeOf(e[1]) : null;
        if (place) this.at.set((e as [string])[0], place);
      }
    } catch {
      // Not ours, or no storage: the places start empty.
    }
    return this.at;
  }

  get(key: string): Place | undefined {
    return this.all().get(key);
  }

  /** Keeps a place in memory; `save` writes it. */
  set(key: string, p: Place): void {
    const all = this.all();
    all.delete(key);
    all.set(key, p);
    for (const old of all.keys()) {
      if (all.size <= MAX_PLACES) break;
      all.delete(old);
    }
  }

  save(): void {
    try {
      this.store().setItem(KEY, JSON.stringify([...this.all()]));
    } catch {
      // Private mode or a full store: the places last until a reload.
    }
  }
}

export const places = new PlacesInThreads(() => window.sessionStorage);

// ---- In the page ----

const boxOf = (el: Element): Box => el.getBoundingClientRect();

/** The items of a feed with a box: each has its key on a wrapper (`display: contents`). */
function items(feed: Element): { key: string; el: Element }[] {
  const out: { key: string; el: Element }[] = [];
  for (const w of feed.children) {
    const key = w.getAttribute('data-item');
    const el = w.firstElementChild;
    if (key != null && el) out.push({ key, el });
  }
  return out;
}

/** An element whose children are lines of text, not blocks. */
const isLines = (el: Element) => [...el.childNodes].some((n) => n.nodeType === 3 && n.nodeValue?.trim());

/** The spot at the top edge of the scroller. */
export function anchorAt(scroller: Element, feed: Element): Anchor | null {
  const edge = boxOf(scroller).top;
  const all = items(feed);
  const i = firstBelow(all.length, (n) => boxOf(all[n]!.el).top + boxOf(all[n]!.el).height, edge);
  // Below the last item of the feed are the boxes of the run: they count from its end.
  const item = all.at(i);
  if (!item) return null;
  let el = item.el;
  const path: number[] = [];
  // Down to the paragraph at the edge: a long message wraps as a whole, and
  // a part of it stays exact only within one paragraph.
  while (i >= 0 && boxOf(el).top < edge && !isLines(el)) {
    // Not every child is a block in order (a row has its parts side by side).
    const n = [...el.children].findIndex((c) => boxOf(c).height > 0 && boxOf(c).top + boxOf(c).height > edge);
    if (n < 0) break;
    path.push(n);
    el = el.children[n]!;
  }
  return { item: item.key, path, ...spotOn(boxOf(el), edge) };
}

/** Scrolls so that the spot is at the top edge again. False when its item is not in the feed. */
export function goToAnchor(scroller: Element, feed: Element, a: Anchor): boolean {
  const item = items(feed).find((i) => i.key === a.item);
  if (!item) return false;
  let el = item.el;
  let whole = true;
  for (const n of a.path) {
    const next = el.children[n];
    if (!next) {
      whole = false;
      break;
    }
    el = next;
  }
  // The part counts for the element at the end of the way, not for one above it.
  scroller.scrollTop += scrollBy(boxOf(el), boxOf(scroller).top, whole ? a : { part: 0, gap: 0 });
  return true;
}
