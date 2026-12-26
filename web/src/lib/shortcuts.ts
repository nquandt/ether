/**
 * The keyboard shortcuts: one list for the keys the shell listens to, the
 * shortcuts shown in the command palette and in tooltips, and the Keyboard
 * shortcuts sheet. Pure functions; shell/Root.tsx listens, shell/commands.ts
 * runs what a shortcut names.
 */

/** The groups of the palette and of the sheet, in this order. */
export const GROUPS = ['Create', 'Go to', 'Run', 'Settings', 'While typing'] as const;
export type Group = (typeof GROUPS)[number];

/**
 * The keys of a shortcut: `mod` is Ctrl plus the key (Cmd on a Mac), and
 * works in text fields too; `key` is one key, and `seq` two keys one after
 * the other ("G then I"); those two never fire while the person types.
 */
export type Keys = { mod: string } | { key: string } | { seq: [string, string] };

export type CommandId =
  | 'new-chat'
  | 'new-project'
  | 'palette'
  | 'quick-chat'
  | 'search'
  | 'go-threads'
  | 'go-inbox'
  | 'go-work'
  | 'go-agents'
  | 'go-nodes'
  | 'go-settings'
  | 'focus-composer'
  | 'shortcuts'
  | 'check-updates'
  | 'theme'
  | 'send'
  | 'new-line'
  | 'close';

export type Command = {
  id: CommandId;
  title: string;
  group: Group;
  keys?: Keys;
  /** Handled by the field or the panel that has the focus: shown in the sheet, not listened to. */
  local?: true;
  /** Not a row of the palette (the palette itself, or what needs a field). */
  noPalette?: true;
  /** It saves something on the node: left out while no node answers. */
  writes?: true;
};

export const COMMANDS: readonly Command[] = [
  { id: 'new-chat', title: 'New chat', group: 'Create', keys: { key: 'n' } },
  { id: 'new-project', title: 'New project', group: 'Create', writes: true },
  { id: 'go-threads', title: 'Go to Threads', group: 'Go to', keys: { seq: ['g', 't'] } },
  { id: 'go-inbox', title: 'Go to Inbox', group: 'Go to', keys: { seq: ['g', 'i'] } },
  { id: 'go-work', title: 'Go to Work', group: 'Go to', keys: { seq: ['g', 'w'] } },
  { id: 'go-agents', title: 'Go to Agents', group: 'Go to', keys: { seq: ['g', 'a'] } },
  { id: 'go-nodes', title: 'Go to Nodes', group: 'Go to', keys: { seq: ['g', 'n'] } },
  { id: 'go-settings', title: 'Go to Settings', group: 'Go to', keys: { seq: ['g', 's'] } },
  { id: 'search', title: 'Search', group: 'Go to', keys: { key: '/' } },
  { id: 'palette', title: 'Command palette', group: 'Run', keys: { mod: 'k' }, noPalette: true },
  { id: 'quick-chat', title: 'Quick chat', group: 'Run', keys: { mod: 'j' } },
  { id: 'focus-composer', title: 'Focus the composer', group: 'Run', keys: { key: 'c' }, noPalette: true },
  { id: 'shortcuts', title: 'Keyboard shortcuts', group: 'Run', keys: { key: '?' } },
  { id: 'check-updates', title: 'Check for updates now', group: 'Settings', writes: true },
  { id: 'theme', title: 'Switch the theme', group: 'Settings', writes: true },
  { id: 'send', title: 'Send the message', group: 'While typing', keys: { key: 'Enter' }, local: true, noPalette: true },
  { id: 'new-line', title: 'New line', group: 'While typing', keys: { key: 'Shift+Enter' }, local: true, noPalette: true },
  { id: 'close', title: 'Close the palette, a dialog, quick chat or an open file', group: 'While typing', keys: { key: 'Escape' }, local: true, noPalette: true },
];

/**
 * The commands that this person does not have. A company's deployment shows no
 * nodes, and only its owners see and check its services. While the kind
 * of deployment is not known, both count as hidden.
 */
export function hiddenCommands(company: boolean | undefined, owner: boolean): readonly CommandId[] {
  if (company === false) return [];
  return owner ? ['go-nodes'] : ['go-nodes', 'check-updates'];
}

export const command = (id: CommandId): Command => COMMANDS.find((c) => c.id === id)!;

/** True on a Mac, iPhone or iPad, where the shortcuts use Cmd. */
export function isMac(platform: string): boolean {
  return /mac|iphone|ipad|ipod/i.test(platform);
}

/** Ctrl+N, T and W (Cmd on a Mac) belong to the browser: no shortcut takes them. */
export const RESERVED_MOD = ['n', 't', 'w', 'q', 'l', 'r', 'tab'];

const NAMES: Record<string, string> = { Escape: 'Esc', ' ': 'Space' };
const cap = (k: string) => NAMES[k] ?? (k.length === 1 ? k.toUpperCase() : k);

/**
 * The keys as key caps: ["Ctrl+K"] or ["⌘K"], ["N"], ["G", "I"] for a
 * sequence. Empty for a command with no keys.
 */
export function keyCaps(k: Keys | undefined, mac: boolean): string[] {
  if (!k) return [];
  if ('mod' in k) return [mac ? `⌘${cap(k.mod)}` : `Ctrl+${cap(k.mod)}`];
  if ('seq' in k) return k.seq.map(cap);
  return [cap(k.key)];
}

/** The keys in words, for a tooltip: "Ctrl+J", "N", "G then I". */
export function keyText(k: Keys | undefined, mac: boolean): string {
  return keyCaps(k, mac).join(' then ');
}

/** "Quick chat (Ctrl+J)": a title with its shortcut, or just the title. */
export function withKeys(title: string, id: CommandId, mac: boolean): string {
  const t = keyText(command(id).keys, mac);
  return t ? `${title} (${t})` : title;
}

/** The sheet: each group with its commands that have keys, in the order of the list, without the hidden ones. */
export function sheet(mac: boolean, hidden: readonly CommandId[] = []): { group: Group; rows: { id: CommandId; title: string; caps: string[]; seq: boolean }[] }[] {
  return GROUPS.map((group) => ({
    group,
    rows: COMMANDS.filter((c) => c.group === group && c.keys && !hidden.includes(c.id)).map((c) => ({
      id: c.id,
      title: c.title,
      caps: keyCaps(c.keys, mac),
      seq: !!c.keys && 'seq' in c.keys,
    })),
  })).filter((g) => g.rows.length > 0);
}

/** One string per binding, to find two commands on the same keys. */
export function bindingOf(k: Keys): string {
  if ('mod' in k) return `mod+${k.mod.toLowerCase()}`;
  if ('seq' in k) return `seq:${k.seq.join(' ').toLowerCase()}`;
  return `key:${k.key.length === 1 ? k.key.toLowerCase() : k.key}`;
}

type Target = { tagName?: string; isContentEditable?: boolean; type?: string } | null;

const NOT_TEXT = new Set(['button', 'checkbox', 'radio', 'range', 'color', 'file', 'submit', 'reset', 'image']);

/** True when the focus is in a place that takes letters: a text field, the composer, a select. */
export function isTyping(t: Target): boolean {
  if (!t) return false;
  if (t.isContentEditable) return true;
  const tag = t.tagName?.toUpperCase();
  if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
  return tag === 'INPUT' && !NOT_TEXT.has((t.type ?? 'text').toLowerCase());
}

export type KeyEv = {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  repeat?: boolean;
  isComposing?: boolean;
  defaultPrevented?: boolean;
};

/** The first key of a sequence and when it came, until the second. */
export type Pending = { key: string; at: number } | null;

/** How long the second key of a sequence may wait (ms). */
export const SEQ_MS = 1500;

export type Ctx = {
  mac: boolean;
  now: number;
  /** The focus takes letters (isTyping), or a dialog is open: one-key shortcuts stay off. */
  typing: boolean;
  /** The commands that this person does not have ({@link hiddenCommands}). */
  hidden?: readonly CommandId[];
};

export type Match = {
  pending: Pending;
  /** The command to run; none for a held key. */
  run?: CommandId;
  /** The key is a shortcut's: keep the browser and the field from it. */
  prevent: boolean;
};

const listened = COMMANDS.filter((c) => c.keys && !c.local);

/**
 * One keydown. Ctrl or Cmd chords fire from anywhere, text fields too, once
 * per press (a held key, or a key another listener took, does nothing). One
 * key and two-key sequences fire only when the person does not type.
 */
export function match(pending: Pending, e: KeyEv, ctx: Ctx): Match {
  const none: Match = { pending, prevent: false };
  if (e.isComposing || e.defaultPrevented) return none;
  const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
  const mod = ctx.mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (mod && !e.altKey && !e.shiftKey) {
    const c = listened.find((c) => c.keys && 'mod' in c.keys && c.keys.mod === key);
    if (!c) return { pending: null, prevent: false };
    return { pending: null, run: e.repeat ? undefined : c.id, prevent: true };
  }
  if (e.ctrlKey || e.metaKey || e.altKey) return { pending: null, prevent: false };
  if (ctx.typing) return { pending: null, prevent: false };
  // A letter with Shift is another key ("N" is not "n"); "?" needs Shift on most layouts.
  if (e.shiftKey && /^[a-z]$/.test(key)) return { pending: null, prevent: false };
  if (e.repeat) return { pending, prevent: false };
  if (pending && ctx.now - pending.at <= SEQ_MS) {
    const c = listened.find((c) => c.keys && 'seq' in c.keys && c.keys.seq[0] === pending.key && c.keys.seq[1] === key);
    if (c && !ctx.hidden?.includes(c.id)) return { pending: null, run: c.id, prevent: true };
  }
  if (listened.some((c) => c.keys && 'seq' in c.keys && c.keys.seq[0] === key)) {
    return { pending: { key, at: ctx.now }, prevent: true };
  }
  const c = listened.find((c) => c.keys && 'key' in c.keys && c.keys.key === key);
  if (c) return { pending: null, run: c.id, prevent: true };
  return { pending: null, prevent: false };
}
