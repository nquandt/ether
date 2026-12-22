// When a long thread keeps its end in view.

/** How far from the end (in pixels) still counts as "at the end". */
export const NEAR = 48;

export interface Place {
  top: number;
  height: number;
  full: number;
}

export function atEnd(p: Place): boolean {
  return p.full - p.height - p.top <= NEAR;
}

/**
 * Whether the thread follows its end after a scroll. Only a scroll up stops
 * it: new content can arrive between a scroll to the end and its event, so
 * "not at the end" alone does not say that the reader moved.
 */
export function follows(before: boolean, last: number, p: Place): boolean {
  return atEnd(p) || (before && p.top >= last);
}
