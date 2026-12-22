/**
 * How the Inbox reads, as on the Inbox boards: a large title, "N need you",
 * the items that need the person, then Updates: what happened that does not
 * need them (finished runs, opened PRs, answered, dismissed and snoozed
 * items).
 */

import { prsText } from './repos';

type Kind = 'question' | 'review' | 'failed' | 'budget' | 'paused' | 'certificate' | 'problem';

export type Item = {
  id: string;
  kind: Kind;
  title: string;
  created: number;
  resolved?: number | null;
  snoozed_until?: number | null;
  answer?: string | null;
  thread?: string | null;
  project?: string | null;
};

type Pr = { number: number };
export type Th = {
  id: string;
  space: string;
  title: string;
  state: string;
  worker: string;
  project?: string | null;
  updated: number;
  prs?: Pr[];
};

/**
 * The kinds of a problem: amber or red on the boards, never a question.
 * `problem` is an outside effect (a PR, a comment) that Ether gave up on:
 * its Retry tries it again.
 */
export const problemKinds: Kind[] = ['failed', 'budget', 'paused', 'certificate', 'problem'];

/** "3 need you", "1 needs you", "Nothing needs you". */
export function needLine(n: number): string {
  if (n === 0) return 'Nothing needs you';
  return n === 1 ? '1 needs you' : `${n} need you`;
}

/** Items that wait for the person, newest first: not answered, not snoozed. */
export function openItems<I extends Item>(items: I[] | undefined, now: number): I[] {
  return (items ?? [])
    .filter((i) => i.resolved == null && (i.snoozed_until ?? 0) <= now)
    .sort((a, b) => b.created - a.created);
}

/** The line under an item that needs you: who asks and where ("Rook · Billing"). */
export function itemLine(i: Item, who: string | undefined, where: string, kindName: string): string {
  if (problemKinds.includes(i.kind) || !who) return `${kindName} · ${where}`;
  return `${who} · ${where}`;
}

export type Update =
  | { key: string; at: number; title: string; line: string; item: string }
  | { key: string; at: number; title: string; line: string; thread: { space: string; id: string } };

/**
 * Updates, newest first: answered, dismissed and snoozed items, and runs of
 * a project that finished or opened a PR. Chats of the personal space are
 * not updates; they are in Threads.
 */
export function updates(
  items: Item[] | undefined,
  threads: Th[] | undefined,
  where: (project: string | null | undefined) => string,
  now: number,
): Update[] {
  const out: Update[] = [];
  for (const i of items ?? []) {
    if (i.resolved != null) {
      const what = i.answer ? `Answered: ${i.answer}` : 'Dismissed';
      out.push({ key: `i-${i.id}`, at: i.resolved, title: i.title, line: `${what} · ${where(i.project)}`, item: i.id });
    } else if ((i.snoozed_until ?? 0) > now) {
      out.push({ key: `i-${i.id}`, at: i.created, title: i.title, line: `Snoozed · ${where(i.project)}`, item: i.id });
    }
  }
  for (const t of threads ?? []) {
    const prs = prsText(t.prs);
    if (!t.project && !prs) continue;
    if (t.state !== 'done' && t.state !== 'idle') continue;
    if (t.state === 'idle' && !prs) continue;
    const worker = t.worker || 'Assistant';
    const title = prs ? `${worker} opened ${prs}` : `${worker} finished`;
    out.push({
      key: `t-${t.id}`,
      at: t.updated,
      title,
      line: `${where(t.project)} · ${t.title}`,
      thread: { space: t.space, id: t.id },
    });
  }
  return out.sort((a, b) => b.at - a.at);
}

/** The phone's one row for all updates: "12 updates", "CI fixed on #96, Quill finished, and 10 more". */
export function updatesSummary(list: Update[]): { title: string; line: string } {
  const n = list.length;
  const title = n === 1 ? '1 update' : `${n} updates`;
  const first = list.slice(0, 2).map((u) => u.title);
  const more = n - first.length;
  const line = more > 0 ? `${first.join(', ')}, and ${more} more` : first.join(' and ');
  return { title, line };
}

/** How many updates the desktop list shows before "N more updates". */
export const UPDATES_SHOWN = 3;
