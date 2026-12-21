/**
 * Version checks of edit forms. A form keeps the `version` of the object
 * when it opened and sends it with the save. If someone else saved first,
 * the node answers 409 `changed` with the object as it is now: the form
 * keeps what the person typed and offers "Review changes" (load the new
 * values and show what differs) and "Save mine anyway" (save over it).
 */
import { ApiError } from '../api/client';

/** The current object of a 409 `changed` answer, or null for any other result. */
export function changedOf(e: unknown): Record<string, unknown> | null {
  if (!(e instanceof ApiError) || e.status !== 409 || e.code !== 'changed') return null;
  const c = e.current;
  return c && typeof c === 'object' ? (c as Record<string, unknown>) : {};
}

/** The version of an object, or undefined when it has none. */
export function versionOf(o: unknown): number | undefined {
  if (!o || typeof o !== 'object') return undefined;
  const v = (o as { version?: unknown }).version;
  return typeof v === 'number' ? v : undefined;
}

/** One field of a form whose saved value changed. */
export type Diff = { label: string; theirs: string; mine: string };

/** A field of a form: its label, the person's value and the value in an object. */
export type FormField = { label: string; mine: string; of: (o: Record<string, unknown>) => string };

/**
 * The fields whose value in `current` differs from what the person typed.
 * Empty and missing read the same.
 */
export function diffFields(fields: FormField[], current: Record<string, unknown>): Diff[] {
  const out: Diff[] = [];
  for (const f of fields) {
    const theirs = f.of(current).trim();
    const mine = f.mine.trim();
    if (theirs !== mine) out.push({ label: f.label, theirs, mine });
  }
  return out;
}

/** A string field of an object, '' when missing. */
export const text =
  (key: string) =>
  (o: Record<string, unknown>): string => {
    const v = o[key];
    return v == null ? '' : String(v);
  };
