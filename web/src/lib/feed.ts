/**
 * The feed of a thread: its messages with the agent's steps between them, in
 * the order they happened. The steps in a row (model calls, tool calls, git
 * and notes) are one group with a one-line summary; the setup of the sandbox
 * is a group of its own. Pure; ui/steps.tsx draws it.
 *
 * The detail level does not change what is in the feed, only what is open:
 * - compact: the messages, and each group as its one line.
 * - detailed: each group open, a step a row; its output opens on a click.
 * - verbose: every output open too, and a row for each model call.
 */
import type { Message, Run, Start, Step, ThreadFile } from '../api/client';
import { answeredQuestions } from './answers';
import { NO_CANVAS, type Shelf } from './canvas';
import { newestFiles } from './files';
import { plural } from './format';
import { lasted } from './start';

export { lasted };

export type Level = 'compact' | 'detailed' | 'verbose';

export const LEVELS: { value: Level; label: string }[] = [
  { value: 'compact', label: 'Compact' },
  { value: 'detailed', label: 'Detailed' },
  { value: 'verbose', label: 'Verbose' },
];

/** The level after this one, for the one button of a narrow header. */
export function nextLevel(l: Level): Level {
  return LEVELS[(LEVELS.findIndex((x) => x.value === l) + 1) % LEVELS.length]?.value ?? 'compact';
}

type Kind = 'thought' | 'shell' | 'read' | 'edit' | 'search' | 'tool' | 'setup' | 'push' | 'pr' | 'note' | 'error';

/** One step as a row. */
export type Row = {
  id: string;
  kind: Kind;
  /** What did it, in one word: "Shell", "Read", "Thinking". */
  tool: string;
  /** What it did it to: a command, a path, a sentence. */
  text: string;
  /** The text is code (a command or a path). */
  code: boolean;
  failed: boolean;
  /** The result in a few words, when the output says it: "212 passed", "exit 1". */
  hint: string | null;
  /** The whole shell command, when the server gives it: `text` can be only its start. */
  command: string | null;
  detail: string | null;
  at: number;
  /** For a model call: how long it took (ms), when it can be told. */
  took: number | null;
  /** The thread that this step started, when the feed knows it. */
  thread?: string | null;
};

export type Group = {
  type: 'steps' | 'setup';
  /** The ID of the first step: it stays while the group grows. */
  key: string;
  rows: Row[];
  /** "Changed 2 files · ran 3 commands · thought 48s". */
  label: string;
  failed: number;
  /** The last failed step, to keep in view under a closed group. */
  problem: Row | null;
};

export type FeedItem =
  | Group
  | {
      type: 'message';
      key: string;
      m: Message;
      /** The question of the agent that this message answers. */
      asked: string | null;
      /** The message before it in the feed is by someone else: say who writes. */
      named: boolean;
    }
  /** The start of the run's newest sandbox; `where`: what its step says ("Set up on mini-1"). */
  | { type: 'start'; key: string; start: Start; where: string | null }
  /** A file that the run saved, at the time it did; `newest`: no later version of it. */
  | { type: 'file'; key: string; f: ThreadFile; newest: boolean; at: number }
  /** A question or an answer that no message of the thread holds, or a line of Ether. */
  | { type: 'line'; key: string; text: string };

/** The omitted-step notice goes after setup, before the first visible step. */
export function olderStepsNoticeIndex(feed: readonly FeedItem[]): number {
  const firstStep = feed.findIndex((item) => item.type === 'steps' || item.type === 'line');
  return firstStep < 0 ? feed.length : firstStep;
}

const VERBS: [RegExp, Kind, string][] = [
  [/^(?:Wrote|Writing) (.*)$/s, 'edit', 'Write'],
  [/^(?:Edited|Editing) (.*)$/s, 'edit', 'Edit'],
  [/^(?:Read|Reading) (.*)$/s, 'read', 'Read'],
  [/^(?:Ran|Running) (.*)$/s, 'shell', 'Shell'],
  [/^Searched (.*)$/s, 'search', 'Search'],
];

/** The server cuts a command in a title to this length (tool_title in runner.rs). */
const COMMAND_CUT = 80;

/** What a tool call did, from the title that the server gives its step. */
function toolOf(title: string): Pick<Row, 'kind' | 'tool' | 'text' | 'code'> | null {
  for (const [re, kind, tool] of VERBS) {
    const m = re.exec(title);
    if (!m) continue;
    let text = (m[1] ?? '').trim();
    if (kind === 'shell') {
      text = text.replace(/^`([\s\S]*)`$/, '$1');
      if ([...text].length === COMMAND_CUT) text += '…';
    }
    return { kind, tool, text: text || title, code: text !== '' };
  }
  return null;
}

/** The result in a few words, from the output of a step. */
export function hintOf(detail: string | null | undefined, failed: boolean): string | null {
  const t = detail ?? '';
  const exit = /exited with code (\d+)/i.exec(t);
  if (exit) return `exit ${exit[1]}`;
  if (failed) return 'Failed';
  const passed = [...t.matchAll(/\b([\d,]+) passed\b/g)].at(-1);
  return passed ? `${passed[1]} passed` : null;
}

const ROW_KIND: Partial<Record<Step['kind'], [Kind, string]>> = {
  setup: ['setup', 'Setup'],
  push: ['push', 'Git'],
  pr: ['pr', 'Git'],
  checks: ['note', 'Checks'],
  review: ['note', 'Review'],
  steer: ['note', 'You'],
  note: ['note', 'Note'],
};

function rowOf(s: Step, before: number | null): Row {
  const base = { id: s.id, command: s.command?.trim() ? s.command : null, detail: s.detail?.trim() ? s.detail : null, at: s.created, took: null };
  if (s.kind === 'model') {
    const said = s.title !== 'Model call';
    return {
      ...base,
      kind: 'thought',
      tool: 'Thinking',
      text: said ? s.title : '',
      code: false,
      failed: false,
      hint: null,
      took: before != null && s.created >= before ? s.created - before : null,
    };
  }
  const failed = s.kind === 'error';
  const tool = s.kind === 'tool' || failed ? toolOf(s.title) : null;
  if (tool) return { ...base, ...tool, failed, hint: hintOf(s.detail, failed) };
  if (s.kind === 'tool') return { ...base, kind: 'tool', tool: 'Tool', text: s.title, code: true, failed, hint: hintOf(s.detail, failed) };
  const [kind, word] = ROW_KIND[s.kind] ?? (['error', 'Error'] as [Kind, string]);
  return { ...base, kind, tool: word, text: s.title, code: false, failed, hint: null };
}

/** The size of an output that is not here, when it is worth a word. */
function sizeText(n: number): string | null {
  if (n < 1024) return null;
  return n < 1_048_576 ? `${Math.round(n / 1024)} KB` : `${(n / 1_048_576).toFixed(1)} MB`;
}

/** The tool lines of an imported message, as one group. */
function importedGroup(m: Message): Group {
  const rows = (m.tools ?? []).map((t, n): Row => {
    const kind = toolOf(t.title) ?? { kind: 'tool' as const, tool: t.thread ? 'Subagent' : 'Tool', text: t.title, code: false };
    return {
      id: `${m.id}-${n}`,
      ...kind,
      command: t.command?.trim() ? t.command : null,
      detail: t.output?.trim() ? t.output : null,
      failed: t.failed ?? false,
      hint: t.failed ? 'Failed' : sizeText(t.size ?? 0),
      at: m.created,
      took: null,
      thread: t.thread,
    };
  });
  const failed = rows.filter((r) => r.failed);
  return { type: 'steps', key: `${m.id}-tools`, rows, label: '', failed: failed.length, problem: failed.at(-1) ?? null };
}

/** The feed of an imported thread or a local session: its messages with their tool lines and files, and a line for each new day. */
export function importedFeed(messages: Message[], files: readonly ThreadFile[], day: (ms: number) => string, shelf?: Shelf): FeedItem[] {
  const out: FeedItem[] = [];
  let last = '';
  for (const i of feedOf(messages, [], null, files, shelf)) {
    const at = i.type === 'message' ? i.m.created : i.type === 'file' ? i.at : null;
    const today = at == null ? last : day(at);
    if (at != null && today !== last) {
      last = today;
      out.push({ type: 'line', key: `day-${i.key}`, text: today });
    }
    if (i.type !== 'message' || i.m.body.trim() !== '') out.push(i);
    if (i.type === 'message' && i.m.tools?.length) {
      const g = importedGroup(i.m);
      // One call after the other with no word between them is one group.
      const before = out.at(-1);
      if (before?.type === 'steps') {
        g.key = before.key;
        g.rows = [...before.rows, ...g.rows];
        g.failed += before.failed;
        g.problem ??= before.problem;
        out.pop();
      }
      g.label = stepsLabel(g.rows);
      out.push(g);
    }
  }
  return out;
}

/** The time that the model calls of these rows took: "thought 48s", or null. */
function thought(rows: Row[]): string | null {
  const calls = rows.filter((r) => r.kind === 'thought');
  const ms = calls.reduce((n, r) => n + (r.took ?? 0), 0);
  if (calls.length === 0) return null;
  return ms > 0 ? `thought ${lasted(ms)}` : 'thought';
}

/** What a group of steps did, in one line. */
export function stepsLabel(rows: Row[]): string {
  const of = (k: Kind) => rows.filter((r) => r.kind === k);
  const names = (k: Kind) => new Set(of(k).map((r) => r.text)).size;
  const tools = of('tool');
  // Keep old stored step text countable after the terminology change.
  const subagents = tools.filter((r) => r.text.startsWith('Started a subagent') || r.text.startsWith('Started a helper')).length;
  const others = tools.length - subagents;
  const parts = [
    names('edit') > 0 && `changed ${plural(names('edit'), 'file')}`,
    of('shell').length > 0 && `ran ${plural(of('shell').length, 'command')}`,
    names('read') > 0 && `read ${plural(names('read'), 'file')}`,
    of('search').length > 0 && `searched ${of('search').length === 1 ? 'once' : `${of('search').length} times`}`,
    subagents > 0 && `started ${plural(subagents, 'subagent')}`,
    others > 0 && `used ${plural(others, 'other tool')}`,
    of('setup').length > 0 && plural(of('setup').length, 'setup step'),
    of('push').length > 0 && `pushed ${of('push').length === 1 ? 'the branch' : plural(of('push').length, 'branch', 'branches')}`,
    of('pr').length > 0 && `updated ${of('pr').length === 1 ? 'the PR' : plural(of('pr').length, 'PR')}`,
    of('note').length > 0 && plural(of('note').length, 'note'),
    thought(rows),
  ].filter((p): p is string => !!p);
  // The count of failed steps is next to the line; alone, an error needs a name.
  if (parts.length === 0) parts.push(plural(rows.length, 'error'));
  const line = parts.join(' · ');
  return line.charAt(0).toUpperCase() + line.slice(1);
}

/** The line of the setup: what the server calls it ("Set up on …"), how many steps, how long. */
export function setupLabel(rows: Row[], started: number): string {
  const took = (rows.at(-1)?.at ?? started) - started;
  return [rows.find((r) => !r.failed)?.text ?? 'Set up the sandbox', plural(rows.length, 'step'), took >= 1000 ? lasted(took) : null]
    .filter(Boolean)
    .join(' · ');
}

type FeedRun = Pick<Run, 'state' | 'started' | 'error' | 'start' | 'tries' | 'waits_on'>;

type StepContext = { previousStepCreated?: number; setupLocation?: string };

/** Another node goes on with the run: a line of its own (moved_text in runner.rs). */
const MOVED = /continues this run|gave this run to|moved this run to/;

/** The end of a try, as the server names its step. */
const ENDED = /^Failed(, retrying once)?$/;

/** A title with no time at its end: the start of the sandbox has its own. */
const noTime = (title: string) => title.replace(/ \(\d[^)]* m?s\)$/, '');

/**
 * The files as the feed shows them. A canvas and its boards are one file, once
 * for each message of a person, where the last of them was saved.
 */
function filesShown(files: readonly ThreadFile[], shelf: Shelf, messages: readonly Message[]): { f: ThreadFile; at: number }[] {
  const asks = messages.filter((m) => m.author === 'person').map((m) => m.created);
  const canvases = new Map<string, { f: ThreadFile; at: number }>();
  const out: { f: ThreadFile; at: number }[] = [];
  for (const f of files) {
    const c = shelf.of(f);
    if (!c) {
      out.push({ f, at: f.created });
      continue;
    }
    const key = `${asks.filter((t) => t < f.created).length}\n${c.key}`;
    const before = canvases.get(key);
    if (before) out.splice(out.indexOf(before), 1);
    const now = { f: before && before.f.created > c.f.created ? before.f : c.f, at: f.created };
    canvases.set(key, now);
    out.push(now);
  }
  return out;
}

/**
 * The feed of a thread. The steps keep their own order (they are numbered);
 * a message or a file goes before the first step that came after it.
 */
export function feedOf(
  messages: Message[],
  steps: Step[],
  run: FeedRun | null | undefined,
  files: readonly ThreadFile[] = [],
  shelf: Shelf = NO_CANVAS,
  context: StepContext = {},
): FeedItem[] {
  const out: FeedItem[] = [];
  const asked = answeredQuestions(steps, messages);
  const answers = new Set([...asked.keys()].map((id) => messages.find((m) => m.id === id)?.body.trim()));
  const said = new Set(messages.filter((m) => m.author === 'agent').map((m) => m.body.trim()));
  const people = messages.filter((m) => m.author === 'person').map((m) => m.body.trim());
  const lastQuestion = steps.map((s) => s.kind).lastIndexOf('question');
  const open = run?.state === 'needs_input' && !run.waits_on ? lastQuestion : -1;
  const askedTexts = new Set(asked.values());

  let group: Group | null = null;
  let writer: string | null = null;
  let next = 0;
  let saved = 0;
  const newest = new Set(newestFiles(files, shelf).map((n) => n.file.id));
  const shown = filesShown(files, shelf, messages);
  const filesUntil = (time: number) => {
    for (let s = shown[saved]; s && s.at <= time; s = shown[++saved]) {
      group = null;
      out.push({ type: 'file', key: `${s.f.id}@${s.at}`, f: s.f, newest: newest.has(s.f.id), at: s.at });
    }
  };
  const messagesUntil = (time: number) => {
    for (let m = messages[next]; m && m.created <= time; m = messages[++next]) {
      filesUntil(m.created - 1);
      group = null;
      const who = `${m.author}:${m.author_id}`;
      const q = asked.get(m.id) ?? null;
      out.push({ type: 'message', key: m.id, m, asked: q, named: who !== writer });
      writer = q == null ? who : null;
    }
    filesUntil(time);
  };
  const line = (s: Step) => {
    group = null;
    writer = null;
    out.push({ type: 'line', key: s.id, text: s.title });
  };

  const start = run?.start;
  let placed = !start;
  const startHere = () => {
    if (!start || placed) return;
    placed = true;
    settingUp = false;
    group = null;
    writer = null;
    const where =
      context.setupLocation ?? steps.find((s) => s.seq === start.at && s.kind === 'setup')?.title ?? null;
    out.push({ type: 'start', key: `start-${start.at}`, start, where });
  };
  const startSays = new Set((start?.steps ?? []).filter((x) => x.state === 'failed').map((x) => x.title));
  // The box of the failed run says why each try ended.
  const boxed = new Set(run?.state === 'failed' ? [run.error, ...(run.tries ?? []).map((t) => t.error)] : []);

  let before = context.previousStepCreated ?? run?.started ?? null;
  let settingUp = true;
  steps.forEach((s, i) => {
    // A step of this very moment comes first: the server adds the step of a
    // text, then its message.
    messagesUntil(s.created - 1);
    const since = before;
    before = s.created;
    if (start && s.seq >= start.at) {
      startHere();
      if (s.kind === 'setup' || (s.kind === 'error' && startSays.has(noTime(s.title)))) return;
    }
    if (s.kind === 'note' && MOVED.test(s.title)) {
      line(s);
      return;
    }
    if (settingUp && s.kind !== 'setup' && !(s.kind === 'error' && !toolOf(s.title)) && s.kind !== 'note') {
      settingUp = false;
      group = null;
    }
    switch (s.kind) {
      // The message says it.
      case 'model':
        if (s.detail && said.has(s.detail.trim())) return;
        break;
      case 'steer':
        if (people.some((p) => p && (s.detail ?? '').includes(p))) return;
        break;
      // The box of the failed run says it.
      case 'error':
        if (ENDED.test(s.title) && boxed.has(s.detail)) return;
        break;
      case 'question': {
        const at = s.title.indexOf('asks: ');
        if (i !== open && !askedTexts.has(at >= 0 ? s.title.slice(at + 6) : s.title)) line(s);
        return;
      }
      case 'answer':
        if (!answers.has(s.title.replace(/^You answered: /, '').trim())) line(s);
        return;
    }
    if (!group) {
      group = { type: settingUp ? 'setup' : 'steps', key: s.id, rows: [], label: '', failed: 0, problem: null };
      out.push(group);
    }
    const row = rowOf(s, since);
    group.rows.push(row);
    if (row.failed) {
      group.failed += 1;
      group.problem = row;
    }
  });
  messagesUntil(Infinity);
  startHere();
  for (const g of out) {
    if (g.type === 'steps') g.label = stepsLabel(g.rows);
    if (g.type === 'setup') g.label = setupLabel(g.rows, run?.started ?? g.rows[0]?.at ?? 0);
  }
  return out;
}

/**
 * The rows that a level lists: a model call with no words is a row only in
 * verbose, elsewhere the line of the group counts its time.
 */
export function shownRows(g: Group, level: Level): Row[] {
  return level === 'verbose' ? g.rows : g.rows.filter((r) => r.kind !== 'thought' || r.text !== '');
}

/** Whether a group is open before the reader touches it. */
export function groupOpen(g: Group, level: Level): boolean {
  return level === 'verbose' || (level === 'detailed' && g.type === 'steps');
}

/** The lines of an output that show before "Show all". */
export const OUTPUT_LINES = 24;

/** An output cut to its first lines; `more`: how many lines are left out. */
export function cutOutput(text: string, max = OUTPUT_LINES): { text: string; more: number } {
  const lines = text.replace(/\s+$/, '').split('\n');
  // Not for a line or two: a button takes that room too.
  if (lines.length <= max + 2) return { text: lines.join('\n'), more: 0 };
  return { text: lines.slice(0, max).join('\n'), more: lines.length - max };
}
