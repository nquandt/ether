import { describe, expect, it } from 'vitest';
import {
  FILTER_AT,
  filterOptions,
  groupOptions,
  modelOptions,
  moveActive,
  ownGit,
  ownModels,
  placeMenu,
  shownOrder,
  typeAhead,
} from './picker';
import type { PickOption } from './picker';

const models: PickOption[] = [
  { value: 'a|gpt-5', label: 'gpt-5', group: 'OpenAI' },
  { value: 'b|claude-sonnet', label: 'claude-sonnet', group: 'Anthropic' },
  { value: 'a|gpt-5-mini', label: 'gpt-5-mini', group: 'OpenAI' },
  { value: 'b|claude-haiku', label: 'claude-haiku', group: 'Anthropic', disabled: true },
  { value: 'b|claude-opus', label: 'claude-opus', group: 'Anthropic' },
];

describe('filterOptions', () => {
  it('keeps every option for an empty query', () => {
    expect(filterOptions(models, '  ')).toEqual(models);
  });
  it('matches every word, in any case, in the label or the group', () => {
    expect(filterOptions(models, 'GPT mini').map((o) => o.label)).toEqual(['gpt-5-mini']);
    expect(filterOptions(models, 'anthropic opus').map((o) => o.label)).toEqual(['claude-opus']);
    expect(filterOptions(models, 'nothing')).toEqual([]);
  });
});

describe('groupOptions', () => {
  it('keeps the order each group first shows, loose options first', () => {
    const g = groupOptions([{ value: '', label: 'None' }, ...models]);
    expect(g.map((x) => x.group)).toEqual([null, 'OpenAI', 'Anthropic']);
    expect(g[1]!.items.map((o) => o.label)).toEqual(['gpt-5', 'gpt-5-mini']);
    expect(shownOrder(models).map((o) => o.label)).toEqual([
      'gpt-5',
      'gpt-5-mini',
      'claude-sonnet',
      'claude-haiku',
      'claude-opus',
    ]);
  });
});

describe('moveActive', () => {
  const list = shownOrder(models); // index 3 (claude-haiku) is disabled
  it('moves down and up, wraps, and skips disabled options', () => {
    expect(moveActive(list, -1, 'ArrowDown')).toBe(0);
    expect(moveActive(list, 2, 'ArrowDown')).toBe(4);
    expect(moveActive(list, 4, 'ArrowDown')).toBe(0);
    expect(moveActive(list, 0, 'ArrowUp')).toBe(4);
    expect(moveActive(list, 4, 'ArrowUp')).toBe(2);
  });
  it('goes to the ends with Home and End, and by pages', () => {
    expect(moveActive(list, 2, 'Home')).toBe(0);
    expect(moveActive(list, 0, 'End')).toBe(4);
    expect(moveActive(list, 0, 'PageDown', 3)).toBe(2);
    expect(moveActive(list, 4, 'PageUp', 3)).toBe(1);
  });
  it('keeps the index for other keys and gives -1 for an empty list', () => {
    expect(moveActive(list, 2, 'x')).toBe(2);
    expect(moveActive([], 0, 'ArrowDown')).toBe(-1);
  });
});

describe('typeAhead', () => {
  const list = shownOrder(models);
  it('jumps to the next label with the letter, and wraps', () => {
    expect(typeAhead(list, 0, 'c')).toBe(2);
    expect(typeAhead(list, 2, 'c')).toBe(4); // skips the disabled claude-haiku
    expect(typeAhead(list, 4, 'g')).toBe(0);
  });
  it('stays on a match while the prefix grows', () => {
    expect(typeAhead(list, 0, 'gpt-5-')).toBe(1);
    expect(typeAhead(list, 4, 'claude-o')).toBe(4);
    expect(typeAhead(list, 1, 'zzz')).toBe(1);
  });
});

describe('placeMenu', () => {
  const vp = { width: 1000, height: 800 };
  it('opens below when it fits', () => {
    const p = placeMenu({ top: 100, bottom: 130, left: 50, width: 120 }, vp, { width: 240, height: 300 });
    expect(p).toEqual({ top: 136, left: 50, maxHeight: 656 });
  });
  it('opens above a trigger near the bottom, and stays inside the edge', () => {
    const p = placeMenu({ top: 700, bottom: 730, left: 900, width: 80 }, vp, { width: 240, height: 300 });
    expect(p).toEqual({ bottom: 106, left: 752, maxHeight: 686 });
  });
});

describe('ownGit', () => {
  const app = { id: 'app', auth: 'app', person: null };
  const entra = { id: 'entra', auth: 'entra', person: null };
  const mine = { id: 'mine', auth: 'pat', person: 'ben' };
  const other = { id: 'other', auth: 'pat', person: 'ana' };
  it('leaves a shared connection to the owners, but not a Microsoft Entra one', () => {
    const all = [app, entra, mine, other];
    expect(ownGit(all, { id: 'ben', owner: false })).toEqual([entra, mine]);
    expect(ownGit(all, { id: 'ana', owner: true })).toEqual([app, entra, other]);
  });
});

describe('ownModels', () => {
  const shared = { kind: 'anthropic', person: null };
  const mine = { kind: 'anthropic', person: 'ana' };
  const other = { kind: 'github_copilot', person: 'ben' };
  const echo = { kind: 'echo', person: null };
  it('in a team leaves out the shared models of the agents', () => {
    expect(ownModels([shared, mine, other, echo], 'ana', true)).toEqual([mine, echo]);
  });
  it('for one person keeps the shared models', () => {
    expect(ownModels([shared, mine, other, echo], 'ana', false)).toEqual([shared, mine, echo]);
  });
});

describe('modelOptions', () => {
  it('groups by backend only when there is more than one, and marks the default', () => {
    const one = modelOptions([{ id: 'x', name: 'Echo', models: ['echo', 'echo-2'], default_model: 'echo' }]);
    expect(one).toEqual([
      { value: 'x|echo', label: 'echo', group: undefined, hint: 'default' },
      { value: 'x|echo-2', label: 'echo-2', group: undefined, hint: undefined },
    ]);
    const two = modelOptions([
      { id: 'x', name: 'Echo', models: ['echo'], default_model: 'echo' },
      { id: 'y', name: 'OpenAI', models: ['gpt-5'], default_model: 'gpt-5' },
    ]);
    expect(two.map((o) => o.group)).toEqual(['Echo', 'OpenAI']);
  });
  it('a list past FILTER_AT options gets a filter field', () => {
    expect(FILTER_AT).toBe(8);
  });
});
