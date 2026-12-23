import { describe, expect, it } from 'vitest';
import { closedPanel, fabPlace, pageContext, panel, refsOf, shown, type Panel, type PanelAction } from './quick';

const data = {
  space: "Ana's space",
  projects: [{ id: 'p1', name: 'Billing' }],
  work: [
    { id: 'w1', key: 'BIL-210', project: 'p1', state: 'doing' },
    { id: 'w2', key: 'BIL-220', project: 'p1', state: 'done' },
    { id: 'w3', key: 'WEB-4', project: 'p2', state: 'todo' },
  ],
  threads: [{ id: 't1', title: 'Retry failed payouts' }],
  agents: [{ id: 'a1', name: 'Rook' }],
  waiting: 2,
  online: 3,
};

describe('pageContext', () => {
  it('names a project tab, its view and its items', () => {
    expect(pageContext('/projects/p1/work', {}, data)).toBe('Billing · Work board · 2 items');
    expect(pageContext('/projects/p1/work', { view: 'list' }, data)).toBe('Billing · Work list · 2 items');
    expect(pageContext('/projects/p1/work', { view: 'list', item: 'w2' }, data)).toBe(
      'Billing · Work list · BIL-220 selected',
    );
    expect(pageContext('/projects/p1/overview', {}, data)).toBe('Billing · Overview');
    expect(pageContext('/projects/p1/agents', {}, data)).toBe('Billing · Agents');
    expect(pageContext('/projects/p1/settings/members', {}, data)).toBe('Billing · Settings · Members');
    expect(pageContext('/projects/gone/work', {}, {})).toBe('A project · Work board');
  });

  it('names the other pages with what they show', () => {
    expect(pageContext('/threads', {}, data)).toBe('Threads · 1 thread');
    expect(pageContext('/threads/s1/t1', {}, data)).toBe('Thread · Retry failed payouts');
    expect(pageContext('/threads/s1/t9', {}, data)).toBe('A thread');
    expect(pageContext('/inbox', {}, data)).toBe('Inbox · 2 waiting');
    expect(pageContext('/work', {}, data)).toBe('Work · 2 open items');
    expect(pageContext('/work/gone', {}, data)).toBe('A work item');
    expect(pageContext('/space', {}, data)).toBe("Ana's space");
    expect(pageContext('/search', { q: ' flaky ' }, data)).toBe('Search · “flaky”');
    expect(pageContext('/search', {}, data)).toBe('Search');
    expect(pageContext('/agents/a1', {}, data)).toBe('Agents · Rook');
    expect(pageContext('/settings/nodes', {}, data)).toBe('Settings · Nodes and storage · 3 online');
    expect(pageContext('/settings/my-models', {}, data)).toBe('Settings · My models');
    expect(pageContext('/settings', {}, data)).toBe('Settings');
    expect(pageContext('/archived', {}, data)).toBe('Archived projects');
    expect(pageContext('/elsewhere', {}, data)).toBe('Ether');
  });

  it('leaves out counts that are not loaded yet', () => {
    expect(pageContext('/', {}, {})).toBe('New chat');
    expect(pageContext('/inbox', {}, {})).toBe('Inbox');
    expect(pageContext('/settings/nodes', {}, {})).toBe('Settings · Nodes and storage');
  });
});

describe('panel', () => {
  const run = (...acts: PanelAction[]) => acts.reduce(panel, closedPanel());

  it('opens floating, minimizes and comes back with the same chat', () => {
    const p = run({ type: 'open' }, { type: 'select', active: 's/q1' });
    expect(p).toEqual({ open: true, mode: 'float', minimized: false, active: 's/q1' });
    expect(shown(p)).toBe(true);
    const min = panel(p, { type: 'minimize' });
    expect(min.minimized).toBe(true);
    expect(shown(min)).toBe(false);
    expect(panel(min, { type: 'toggle' })).toEqual(p);
  });

  it('docks at the right and floats again', () => {
    const docked = run({ type: 'open' }, { type: 'dock' });
    expect(docked).toMatchObject({ open: true, mode: 'dock', minimized: false });
    expect(panel(docked, { type: 'float' }).mode).toBe('float');
    // Minimize from the dock floats the panel, so the launch button can bring it back.
    expect(panel(docked, { type: 'minimize' })).toMatchObject({ mode: 'float', minimized: true });
  });

  it('closes, forgets the chat and keeps the mode', () => {
    const p: Panel = { open: true, mode: 'dock', minimized: false, active: 's/q1' };
    expect(panel(p, { type: 'close' })).toEqual({ open: false, mode: 'dock', minimized: false, active: null });
    // The shortcut closes a shown panel and opens a closed one.
    expect(panel(p, { type: 'toggle' }).open).toBe(false);
    expect(shown(run({ type: 'toggle' }))).toBe(true);
    // A closed panel does not minimize.
    expect(run({ type: 'minimize' })).toEqual(closedPanel());
  });

  it('opens on a chosen chat, or a new one', () => {
    expect(run({ type: 'open', active: 's/ask' }).active).toBe('s/ask');
    expect(run({ type: 'open', active: 's/ask' }, { type: 'select', active: null }).active).toBeNull();
  });
});

describe('refsOf', () => {
  it('finds the items an answer names, once each, in order', () => {
    const text = 'BIL-220 waits on BIL-210. BIL-220 again, and XYZ-1 is not ours.';
    expect(refsOf(text, data.work).map((w) => w.key)).toEqual(['BIL-220', 'BIL-210']);
    expect(refsOf(text, undefined)).toEqual([]);
  });
});

describe('the floating Quick chat button', () => {
  it('stays off a page whose composer is at the bottom', () => {
    expect(fabPlace('/threads/sp-1/t1', false)).toBe('hidden');
    expect(fabPlace('/threads/sp-1/t1', true)).toBe('hidden');
    // Threads home on a phone has its one-line composer at the bottom.
    expect(fabPlace('/', true)).toBe('hidden');
    expect(fabPlace('/threads', true)).toBe('hidden');
  });

  it('sits at the bottom right on a desktop, above the tab bar on a phone', () => {
    expect(fabPlace('/', false)).toBe('corner');
    expect(fabPlace('/projects/p1/work', false)).toBe('corner');
    expect(fabPlace('/inbox', true)).toBe('above-tabs');
    expect(fabPlace('/work', true)).toBe('above-tabs');
    expect(fabPlace('/work/w1', true)).toBe('hidden');
    expect(fabPlace('/work/w1', false)).toBe('corner');
  });
});
