import { describe, expect, it } from 'vitest';
import {
  bindingOf,
  COMMANDS,
  isMac,
  isTyping,
  keyCaps,
  keyText,
  match,
  RESERVED_MOD,
  SEQ_MS,
  sheet,
  withKeys,
  type Ctx,
  type KeyEv,
  type Pending,
  hiddenCommands,
} from './shortcuts';

const ev = (key: string, mods: Partial<KeyEv> = {}): KeyEv => ({
  key,
  ctrlKey: false,
  metaKey: false,
  altKey: false,
  shiftKey: false,
  ...mods,
});
const pc: Ctx = { mac: false, now: 1000, typing: false };
const run = (e: KeyEv, ctx: Partial<Ctx> = {}, pending: Pending = null) => match(pending, e, { ...pc, ...ctx }).run;

describe('the list', () => {
  it('has no two commands on the same keys', () => {
    const seen = new Map<string, string>();
    for (const c of COMMANDS) {
      if (!c.keys) continue;
      const b = bindingOf(c.keys);
      expect(seen.get(b), `${c.id} and ${seen.get(b)} share ${b}`).toBeUndefined();
      seen.set(b, c.id);
    }
  });

  it('has no one-key shortcut on the first key of a sequence', () => {
    const firsts = COMMANDS.flatMap((c) => (c.keys && 'seq' in c.keys ? [c.keys.seq[0]] : []));
    const singles = COMMANDS.flatMap((c) => (c.keys && 'key' in c.keys ? [c.keys.key.toLowerCase()] : []));
    expect(firsts.filter((k) => singles.includes(k))).toEqual([]);
  });

  it('takes no Ctrl or Cmd key that the browser keeps (new window, tab, close)', () => {
    const mods = COMMANDS.flatMap((c) => (c.keys && 'mod' in c.keys ? [c.keys.mod] : []));
    expect(mods.filter((k) => RESERVED_MOD.includes(k))).toEqual([]);
    expect(mods.sort()).toEqual(['j', 'k']);
  });

  it('has unique ids', () => {
    expect(new Set(COMMANDS.map((c) => c.id)).size).toBe(COMMANDS.length);
  });
});

describe('match', () => {
  it('runs Ctrl+K and Ctrl+J, or Cmd on a Mac, from a text field too', () => {
    expect(run(ev('k', { ctrlKey: true }))).toBe('palette');
    expect(run(ev('J', { ctrlKey: true }))).toBe('quick-chat');
    expect(run(ev('j', { ctrlKey: true }), { typing: true })).toBe('quick-chat');
    expect(run(ev('j', { metaKey: true }), { mac: true })).toBe('quick-chat');
    expect(run(ev('j', { metaKey: true }))).toBeUndefined();
    expect(run(ev('j', { ctrlKey: true }), { mac: true })).toBeUndefined();
    expect(run(ev('j', { ctrlKey: true, shiftKey: true }))).toBeUndefined();
    expect(run(ev('j', { ctrlKey: true, altKey: true }))).toBeUndefined();
  });

  it('leaves the browser its keys: Ctrl+N, T and W do nothing here', () => {
    for (const k of ['n', 't', 'w']) {
      const m = match(null, ev(k, { ctrlKey: true }), pc);
      expect(m).toEqual({ pending: null, prevent: false });
    }
  });

  it('runs a chord once per press: not while held, not when another listener took it', () => {
    const held = match(null, ev('k', { ctrlKey: true, repeat: true }), pc);
    expect(held.run).toBeUndefined();
    expect(held.prevent).toBe(true);
    expect(run(ev('k', { ctrlKey: true, defaultPrevented: true }))).toBeUndefined();
  });

  it('runs one-key shortcuts when the person does not type', () => {
    expect(run(ev('n'))).toBe('new-chat');
    expect(run(ev('/'))).toBe('search');
    expect(run(ev('?', { shiftKey: true }))).toBe('shortcuts');
    expect(run(ev('c'))).toBe('focus-composer');
  });

  it('never fires a one-key shortcut or a sequence while the person types', () => {
    for (const k of ['n', '/', '?', 'c', 'g']) {
      const m = match(null, ev(k), { ...pc, typing: true });
      expect(m).toEqual({ pending: null, prevent: false });
    }
    // The second key of a sequence typed into a field does not finish it.
    expect(run(ev('i'), { typing: true }, { key: 'g', at: 900 })).toBeUndefined();
  });

  it('leaves Shift+letter, Escape and Enter alone', () => {
    expect(run(ev('N', { shiftKey: true }))).toBeUndefined();
    expect(match(null, ev('Escape'), pc).prevent).toBe(false);
    expect(match(null, ev('Enter'), pc).prevent).toBe(false);
  });

  it('runs "G then I" when the second key comes in time', () => {
    const first = match(null, ev('g'), pc);
    expect(first.run).toBeUndefined();
    expect(first.pending).toEqual({ key: 'g', at: 1000 });
    expect(match(first.pending, ev('i'), { ...pc, now: 1500 }).run).toBe('go-inbox');
    expect(match(first.pending, ev('n'), { ...pc, now: 1500 }).run).toBe('go-nodes');
    // Too late: N is New chat again.
    expect(match(first.pending, ev('n'), { ...pc, now: 1000 + SEQ_MS + 1 }).run).toBe('new-chat');
    // Another key ends the sequence.
    const other = match(first.pending, ev('x'), { ...pc, now: 1200 });
    expect(other).toEqual({ pending: null, prevent: false });
  });

  it('does nothing while an input method composes', () => {
    expect(run(ev('n', { isComposing: true }))).toBeUndefined();
  });
});

describe('typing', () => {
  it('is a text field, the composer, a select or editable text', () => {
    expect(isTyping({ tagName: 'TEXTAREA' })).toBe(true);
    expect(isTyping({ tagName: 'INPUT', type: 'text' })).toBe(true);
    expect(isTyping({ tagName: 'INPUT' })).toBe(true);
    expect(isTyping({ tagName: 'INPUT', type: 'search' })).toBe(true);
    expect(isTyping({ tagName: 'SELECT' })).toBe(true);
    expect(isTyping({ tagName: 'DIV', isContentEditable: true })).toBe(true);
  });

  it('is not a button, a checkbox or the page', () => {
    expect(isTyping({ tagName: 'BUTTON' })).toBe(false);
    expect(isTyping({ tagName: 'INPUT', type: 'checkbox' })).toBe(false);
    expect(isTyping({ tagName: 'BODY' })).toBe(false);
    expect(isTyping(null)).toBe(false);
  });
});

describe('names', () => {
  it('shows Cmd on a Mac and Ctrl elsewhere', () => {
    expect(isMac('MacIntel')).toBe(true);
    expect(isMac('iPhone')).toBe(true);
    expect(isMac('Win32')).toBe(false);
    expect(keyCaps({ mod: 'k' }, true)).toEqual(['⌘K']);
    expect(keyCaps({ mod: 'k' }, false)).toEqual(['Ctrl+K']);
    expect(keyText({ seq: ['g', 'i'] }, false)).toBe('G then I');
    expect(keyCaps({ key: 'Escape' }, false)).toEqual(['Esc']);
  });

  it('puts the shortcut in a tooltip', () => {
    expect(withKeys('Quick chat', 'quick-chat', false)).toBe('Quick chat (Ctrl+J)');
    expect(withKeys('Quick chat', 'quick-chat', true)).toBe('Quick chat (⌘J)');
    expect(withKeys('Inbox', 'go-inbox', false)).toBe('Inbox (G then I)');
    expect(withKeys('New project', 'new-project', false)).toBe('New project');
  });

  it('builds the sheet from the list: every command with keys, by group', () => {
    const s = sheet(true);
    expect(s.map((g) => g.group)).toEqual(['Create', 'Go to', 'Run', 'While typing']);
    const rows = s.flatMap((g) => g.rows);
    expect(rows).toHaveLength(COMMANDS.filter((c) => c.keys).length);
    expect(rows.find((r) => r.id === 'palette')?.caps).toEqual(['⌘K']);
    expect(rows.find((r) => r.id === 'go-inbox')).toMatchObject({ caps: ['G', 'I'], seq: true });
  });

  it('has no Nodes in a company, neither as keys nor in the sheet', () => {
    const hidden = hiddenCommands(true, true);
    const first = match(null, ev('g'), { ...pc, hidden });
    expect(match(first.pending, ev('n'), { ...pc, now: 1500, hidden }).run).not.toBe('go-nodes');
    expect(sheet(true, hidden).flatMap((g) => g.rows).map((r) => r.id)).not.toContain('go-nodes');
    // Only an owner checks the services for updates.
    expect(hidden).not.toContain('check-updates');
    expect(hiddenCommands(true, false)).toContain('check-updates');
    // A personal Ether hides nothing, from a member too.
    expect(hiddenCommands(false, false)).toEqual([]);
  });
});
