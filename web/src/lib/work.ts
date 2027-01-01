/** How the work items read, on the board, in the lists and on the page of one. */

import { ciText, failedText, openPrs, passedText, stepText, type Progress, type RowPr } from './progress';
import { hostLabel, prsText } from './repos';

type Item = { state: string; prs?: RowPr[] };
type Th = { state: string; worker: string } & Progress;

/** An open PR of the item failed CI. */
export function ciFailed(i: Item): boolean {
  return i.state !== 'done' && openPrs(i.prs).some((p) => p.checks === 'failed');
}

/** An item needs the person when its thread asks or stopped, or its PR failed CI. */
export function needsYou(i: Item, t: Th | undefined): boolean {
  if (i.state === 'done') return false;
  return t?.state === 'needs_you' || t?.state === 'failed' || ciFailed(i);
}

/** The run that a node did not take yet. An older run has no number and does not say it. */
const waits = (t: Th) => t.run_number != null && t.step == null;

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

/**
 * The short line of an item: what is going on with it now. `short`: for a
 * card and the phone, without the question and the step.
 */
export function workLine(i: Item, t: Th | undefined, short = false): string {
  const prs = i.prs ?? [];
  const pr = prs.length > 0 ? ` · ${prsText(prs)}` : '';
  // A done item is at rest, whatever its thread says.
  const rest = i.state === 'done';
  if (!rest && t?.state === 'needs_you') return !short && t.question ? `${t.worker} asks: ${t.question}` : `${t.worker} asks you`;
  if (!rest && t?.state === 'failed') return `${t.worker} stopped`;
  if (t?.state === 'running') {
    if (waits(t)) return `Queued for ${t.worker}`;
    if (t.run_number == null) return `${t.worker} is working${pr}`;
    return [`Run ${t.run_number}`, short ? '' : stepText(t)].filter(Boolean).join(' · ');
  }
  if (prs.length === 0) return '';
  // Only a PR that is open can hold the item.
  const open = openPrs(prs);
  if (open.length === 0) return `${prs.some((p) => p.state === 'merged') ? 'Merged' : 'Closed'}${pr}`;
  if (open.some((p) => p.checks === 'failed')) return short ? `CI failed${pr}` : failedText(open);
  if (open.some((p) => p.review === 'changes_requested')) return `Changes requested${pr}`;
  if (open.some((p) => p.checks === 'pending')) return `${ciText(open)}${pr}`;
  if (open.every((p) => p.review === 'approved')) return `Approved${pr}`;
  if (open.every((p) => p.checks === 'passed')) return `CI passed${pr}`;
  return prsText(prs);
}

/**
 * The line under a phone row of the Work list, as on the ProjectPhone
 * board: the key, who has the item, and what goes on
 * ("BIL-220 · Rook asks you", "BIL-212 · Rook · approved · PR #7").
 */
export function phoneWorkLine(i: Item & { key: string }, t: Th | undefined, who = t?.worker): string {
  const what = workLine(i, t, true);
  if (!what || !who) return [i.key, what || who].filter(Boolean).join(' · ');
  if (what.startsWith(`${who} `) || what.startsWith('Queued')) return `${i.key} · ${what}`;
  // In the middle of a line only a name such as "CI" keeps its large letter.
  const low = /^[A-Z][a-z]/.test(what) ? what[0]!.toLowerCase() + what.slice(1) : what;
  return `${i.key} · ${who} · ${low}`;
}

const STATE: Record<string, string> = { todo: 'Todo', doing: 'In progress', review: 'In review', done: 'Done' };

/** The status line of the page of an item: "In review · Rook · PR #218". */
export function statusLine(i: Item, who: string | undefined): string {
  return [STATE[i.state] ?? i.state, who, prsText(i.prs)].filter(Boolean).join(' · ');
}

/** The color of an item: what it asks for comes before its state. */
export function itemTone(i: Item, t: Th | undefined): 'warn' | 'danger' | 'info' | 'violet' | 'ok' | 'faint' {
  if (needsYou(i, t)) return t?.state === 'needs_you' ? 'warn' : 'danger';
  if (i.state === 'done') return 'ok';
  if (t?.state === 'running') return 'info';
  return i.state === 'review' ? 'violet' : i.state === 'doing' ? 'info' : 'faint';
}

type HostPr = RowPr & { host?: 'github' | 'azure_devops'; url: string; repo?: string };

/** What a person decides on an item now, with the PRs to open for it. */
export type Decision = {
  kind: 'answer' | 'merge' | 'review' | 'fix' | 'changes';
  tone: 'ok' | 'warn' | 'danger' | 'plain';
  lead: string;
  text: string;
  /** The buttons that open a PR on its host. Ether never merges. */
  links: { label: string; url: string }[];
  /** The button that goes to the agent, in the thread. */
  ask?: string;
};

/**
 * The decision box of an item: its question, or its open PRs. None while the
 * agent works or the checks run: there is nothing to decide then.
 */
export function decisionOf(i: { state: string; prs?: HostPr[] }, t: Th | undefined): Decision | null {
  const agent = t?.worker ?? '';
  if (i.state === 'done') return null;
  if (t?.state === 'needs_you') {
    return { kind: 'answer', tone: 'warn', lead: `${agent} asks you.`, text: t.question ?? '', links: [], ask: 'Answer' };
  }
  if (t?.state === 'running') return null;
  const open = openPrs(i.prs);
  const links = (verb: string) =>
    open.map((p) => {
      const host = hostLabel(p.host ?? 'github');
      const which = open.length > 1 ? ` ${p.repo?.split('/').pop() ?? ''} #${p.number}` : '';
      return { label: `${verb}${which} in ${host}`, url: p.url };
    });
  const ask = (what: string) => (t ? `Ask ${agent} ${what}` : undefined);
  if (t?.state === 'failed') {
    return { kind: 'fix', tone: 'danger', lead: `${agent} stopped.`, text: 'The thread says why.', links: links('Open'), ask: ask('to fix') };
  }
  if (open.length === 0) return null;
  if (open.some((p) => p.checks === 'failed')) {
    return { kind: 'fix', tone: 'danger', lead: 'CI failed', text: failedText(open).replace(/^CI failed /, ''), links: links('Open'), ask: ask('to fix') };
  }
  if (open.some((p) => p.review === 'changes_requested')) {
    return { kind: 'changes', tone: 'warn', lead: 'A reviewer asked for changes.', text: '', links: links('Open'), ask: ask('for a change') };
  }
  if (open.some((p) => p.checks === 'pending')) return null;
  const passed = passedText(open);
  if (open.every((p) => p.review === 'approved')) {
    const own = agent ? ` ${agent} cannot merge its own work.` : '';
    return {
      kind: 'merge',
      tone: 'ok',
      lead: 'Ready to merge.',
      text: `Approved${passed ? ` and ${passed}` : ''}.${own}`,
      links: links('Merge'),
      ask: ask('for a change'),
    };
  }
  return {
    kind: 'review',
    tone: 'plain',
    lead: 'Ready for review.',
    text: `${passed ? `${passed[0]!.toUpperCase()}${passed.slice(1)}.` : 'The pull request has no checks.'} Nobody approved it yet.`,
    links: links('Review'),
    ask: ask('for a change'),
  };
}

/** The line over the docked buttons on the phone: "Approved · 5 checks passed". */
export function decisionLine(d: Decision, prs: RowPr[] | undefined): string {
  if (d.kind === 'merge' || d.kind === 'review') {
    return [d.kind === 'merge' ? 'Approved' : 'Not approved yet', passedText(prs)].filter(Boolean).join(' · ');
  }
  return d.lead === 'CI failed' ? `${d.lead} ${d.text}` : d.lead.replace(/\.$/, '');
}

/** How many Todo items a list shows before "N more". */
const TODO_MAX = 8;

/** The items of a group that show, and how many more there are. Only Todo has a limit. */
export function capTodo<I>(g: { key: string; items: I[] }, all: boolean): { shown: I[]; more: number } {
  // One line more takes the same room as "1 more".
  if (g.key !== 'todo' || all || g.items.length <= TODO_MAX + 1) return { shown: g.items, more: 0 };
  return { shown: g.items.slice(0, TODO_MAX), more: g.items.length - TODO_MAX };
}

/** Groups that the phone list folds into one link ("Todo · 4"). */
export const foldedOnPhone = ['todo', 'done'];

/** How many threads the sidebar lists under Recent. */
export const RECENT = 8;

/** The threads of the sidebar: the ones that changed last, the newest first, without the archived ones. */
export function recentThreads<T extends { updated: number; archived?: boolean; helper?: unknown }>(threads: readonly T[], max = RECENT): T[] {
  return threads.filter((t) => !t.archived && !t.helper).sort((a, b) => b.updated - a.updated).slice(0, max);
}

/** The groups of a thread list. An older server does not say `archived`. */
export function threadGroups<T extends { state: string; archived?: boolean; prs?: RowPr[] }>(threads: readonly T[]) {
  // A thread whose CI runs is not at rest: Ether watches it, and fixes a failure.
  const works = (t: T) => t.state === 'running' || t.state === 'needs_you' || (!t.archived && t.state !== 'failed' && ciText(t.prs) !== '');
  return {
    running: threads.filter((t) => works(t)),
    recent: threads.filter((t) => !works(t) && !t.archived),
    archived: threads.filter((t) => !works(t) && t.archived),
  };
}
