/**
 * How the Inbox reads, as on the Inbox boards: a large title, "N need you",
 * the items that need the person, then Updates: what happened that does not
 * need them (finished runs, opened PRs, answered, dismissed and snoozed
 * items).
 */

import { money, plural } from './format';
import { prsText } from './repos';

type Kind = 'question' | 'review' | 'failed' | 'budget' | 'paused' | 'certificate' | 'problem' | 'join';
type Cause = 'git_connection' | 'model_sign_in' | 'agent_stopped' | 'budget_used' | 'package_feed';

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
  agent?: string | null;
  about?: { cause: Cause; subject: string } | null;
};

type Pr = { number: number; checks?: string; state?: string; ci_fixed?: { at: number; tries: number } | null };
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

/** The parts of the Inbox: all of it, what needs the person, only the problems. */
export type Part = 'needs' | 'problems' | 'all';

/** Whether an item is a problem and not a question or a review. */
export const isProblem = (i: Pick<Item, 'kind'>): boolean => problemKinds.includes(i.kind);

/** The open items and the updates of one part. Updates are only in `all`. */
export function partOf<I extends Item>(part: Part, open: I[], ups: Update[]): { open: I[]; ups: Update[] } {
  if (part === 'all') return { open, ups };
  return { open: part === 'problems' ? open.filter(isProblem) : open, ups: [] };
}

/** Red: something stopped. Amber: something waits for the person. */
export function itemTone(i: Pick<Item, 'kind' | 'about'>): 'warn' | 'danger' {
  switch (i.about?.cause) {
    case 'agent_stopped':
      return 'danger';
    case 'budget_used':
    case 'git_connection':
    case 'model_sign_in':
    case 'package_feed':
      return 'warn';
  }
  return i.kind === 'failed' || i.kind === 'problem' ? 'danger' : 'warn';
}

const KIND: Record<Kind, string> = {
  question: 'Question',
  review: 'Review',
  failed: 'Failed',
  budget: 'Budget',
  paused: 'Paused',
  certificate: 'Certificate',
  problem: 'Problem',
  join: 'Request to join',
};
const CAUSE: Record<Cause, string> = {
  git_connection: 'Git connection',
  model_sign_in: 'Model sign-in',
  agent_stopped: 'Agent',
  budget_used: 'Budget',
  package_feed: 'Private packages',
};

/** Whether Ether closes the item when its cause is gone. Such an item is about the whole Ether, not about a project. */
export const closesItself = (i: Pick<Item, 'kind' | 'about'>): boolean => !!i.about || i.kind === 'certificate';

/** The text of an item, and the command to run for it: its last line, on a certificate. */
export function bodyAndCommand(i: Pick<Item, 'kind'> & { body: string }): { text: string; command?: string } {
  const at = i.kind === 'certificate' ? i.body.lastIndexOf('\n\nether ') : -1;
  return at < 0 ? { text: i.body } : { text: i.body.slice(0, at), command: i.body.slice(at + 2) };
}

/** What an item is, in one or two words. */
export const kindName = (i: Pick<Item, 'kind' | 'about'>): string => (i.about ? CAUSE[i.about.cause] : KIND[i.kind]);

/** The checks of the open PRs: one that is behind counts for all. */
export function ciText(prs: Pr[] | undefined): string {
  const open = (prs ?? []).filter((p) => (p.state ?? 'open') === 'open');
  if (open.some((p) => p.checks === 'failed')) return 'CI failed';
  if (open.some((p) => p.checks === 'pending')) return 'CI running';
  return open.some((p) => p.checks === 'passed') ? 'CI passed' : '';
}

const short = (cents: number) => (cents % 100 === 0 ? '$' + cents / 100 : money(cents));

/** "$32 of $40" of an agent. */
export function budgetText(a: { spent_cents: number; budget_cents: number } | undefined): string {
  return a ? short(a.spent_cents) + ' of ' + short(a.budget_cents) : '';
}

/** The header of an open item: "Rook asks · Billing · BIL-212". */
export function headText(i: Item, who: string | undefined, where: string | undefined, key: string | undefined): string {
  const lead = who && i.kind === 'question' ? `${who} asks` : who && i.kind === 'review' ? `${who} asks for a review` : kindName(i);
  return [lead, where, key].filter(Boolean).join(' · ');
}

type RunLine = { step: number; plan: unknown[]; spent_cents: number; parked?: boolean };

/**
 * What happens to the run while its question is open. A question has no
 * limit; the run gives its sandbox back after a while and goes on with the
 * answer.
 */
export function waitText(who: string, r: Pick<RunLine, 'parked'> | null | undefined): string {
  return r?.parked
    ? `${who} is paused, uses no sandbox and keeps its work. Your answer starts it again.`
    : `${who} waits for your answer, with no time limit. After a few minutes it pauses to free its sandbox and keeps its work.`;
}

/** "Step 6 · $1.84 so far". */
export function runText(r: RunLine | null | undefined): string {
  if (!r) return '';
  return [r.step > 0 ? `Step ${r.step}` : '', `${money(r.spent_cents)} so far`].filter(Boolean).join(' · ');
}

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

/**
 * The line under an item that needs you: who asks and where, and the state of
 * the checks or the budget ("Rook · Billing · CI passed"). `where` is
 * undefined for a problem that is in no project.
 */
export function itemLine(i: Item, who: string | undefined, where: string | undefined, extra = ''): string {
  return [isProblem(i) || !who ? kindName(i) : who, where, extra].filter(Boolean).join(' · ');
}

/** How an item with no answer ended: a problem also closes by itself. */
export const resolvedText = (i: Pick<Item, 'kind' | 'about'>): string =>
  i.kind === 'join' ? kindName(i) : closesItself(i) ? 'Closed' : 'Dismissed';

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
  const line = (what: string, i: Item) => (closesItself(i) && !i.project ? `${what} · ${kindName(i)}` : `${what} · ${where(i.project)}`);
  for (const i of items ?? []) {
    if (i.resolved != null) {
      const what = i.answer ? `Answered: ${i.answer}` : resolvedText(i);
      // The answer to the person's own request; one that was declined belongs to no place of theirs.
      const text = i.kind === 'join' && !i.project ? what : line(what, i);
      out.push({ key: `i-${i.id}`, at: i.resolved, title: i.title, line: text, item: i.id });
    } else if ((i.snoozed_until ?? 0) > now) {
      out.push({ key: `i-${i.id}`, at: i.created, title: i.title, line: line('Snoozed', i), item: i.id });
    }
  }
  for (const t of threads ?? []) {
    for (const p of t.prs ?? []) {
      if (!p.ci_fixed) continue;
      out.push({
        key: `c-${t.id}-${p.number}-${p.ci_fixed.at}`,
        at: p.ci_fixed.at,
        title: `CI fixed on PR #${p.number}`,
        line: [t.worker, where(t.project), plural(p.ci_fixed.tries, 'try', 'tries')].filter(Boolean).join(' · '),
        thread: { space: t.space, id: t.id },
      });
    }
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
