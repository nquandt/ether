/** How the Work list reads, as on the Project board. */

import { prsText } from './repos';

type Pr = { number: number; checks: string; review?: string | null };
type Item = { state: string; prs?: Pr[] };
type Th = { state: string; worker: string };

/** An item needs the person when its thread asks or stopped, or its PR failed CI. */
export function needsYou(i: Item, t: Th | undefined): boolean {
  if (i.state === 'done') return false;
  return t?.state === 'needs_you' || t?.state === 'failed' || (i.prs ?? []).some((p) => p.checks === 'failed');
}

/** The groups of the list, in the board's order; an item is in one group. */
export function workGroups<I extends Item>(items: I[], threadOf: (i: I) => Th | undefined) {
  const needs = items.filter((i) => needsYou(i, threadOf(i)));
  const rest = items.filter((i) => !needs.includes(i));
  return [
    { key: 'needs', label: 'Needs you', items: needs },
    { key: 'review', label: 'In review', items: rest.filter((i) => i.state === 'review') },
    { key: 'doing', label: 'In progress', items: rest.filter((i) => i.state === 'doing') },
    { key: 'todo', label: 'Todo', items: rest.filter((i) => i.state === 'todo') },
    { key: 'done', label: 'Done', items: rest.filter((i) => i.state === 'done') },
  ];
}

/** The short line after the title: what is going on with the item now. */
export function workLine(i: Item, t: Th | undefined): string {
  const prs = i.prs ?? [];
  const pr = prs.length > 0 ? ` · ${prsText(prs)}` : '';
  const some = (is: (p: Pr) => boolean) => prs.some(is);
  if (t?.state === 'needs_you') return `${t.worker} asks you`;
  if (t?.state === 'failed') return `${t.worker} stopped`;
  if (t?.state === 'running') return `${t.worker} is working${pr}`;
  if (prs.length > 0) {
    // One PR that is behind holds the item; good news needs all of them.
    if (some((p) => p.checks === 'failed')) return `CI failed${pr}`;
    if (prs.every((p) => p.review === 'approved')) return `Approved${pr}`;
    if (some((p) => p.review === 'changes_requested')) return `Changes requested${pr}`;
    if (some((p) => p.checks === 'pending')) return `Checks running${pr}`;
    if (prs.every((p) => p.checks === 'passed')) return `CI passed${pr}`;
    return prsText(prs);
  }
  return '';
}

/**
 * The line under a phone row of the Work list, as on the ProjectPhone
 * board: the key, then what goes on, or who works on it
 * ("BIL-220 · Rook asks you", "BIL-217 · Sam").
 */
export function phoneWorkLine(i: Item & { key: string }, t: Th | undefined): string {
  const what = workLine(i, t) || t?.worker || '';
  return what ? `${i.key} · ${what}` : i.key;
}

/** Groups that the phone list folds into one link ("Todo · 4"). */
export const foldedOnPhone = ['todo', 'done'];

/** A thread state in words, for the peek. */
export function threadStateText(state: string): string {
  switch (state) {
    case 'needs_you':
      return 'needs you';
    case 'running':
      return 'working';
    default:
      return state;
  }
}

/** How many threads the sidebar lists under Recent. */
export const RECENT = 8;

/** The threads of the sidebar: the ones that changed last, the newest first, without the archived ones. */
export function recentThreads<T extends { updated: number; archived?: boolean }>(threads: readonly T[], max = RECENT): T[] {
  return threads.filter((t) => !t.archived).sort((a, b) => b.updated - a.updated).slice(0, max);
}

/** The groups of a thread list. An older server does not say `archived`. */
export function threadGroups<T extends { state: string; archived?: boolean }>(threads: readonly T[]) {
  const works = (t: T) => t.state === 'running' || t.state === 'needs_you';
  return {
    running: threads.filter((t) => works(t)),
    recent: threads.filter((t) => !works(t) && !t.archived),
    archived: threads.filter((t) => !works(t) && t.archived),
  };
}
