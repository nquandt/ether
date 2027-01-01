import { describe, expect, it } from 'vitest';
import { groupSubagents, noSubagents } from './subagents';

type Row = { id: string; space: string; helper?: { parent: string; parent_run: string } | null };
const root = (id: string, space = 'team'): Row => ({ id, space });
const child = (id: string, parent: string, space = 'team'): Row => ({ id, space, helper: { parent, parent_run: 'run' } });

it('leaves subagents out where a count or a short list is about threads', () => {
  expect(noSubagents([root('a'), child('b', 'a'), root('c')]).map((t) => t.id)).toEqual(['a', 'c']);
});

describe('groupSubagents', () => {
  it('keeps each subagent under its parent wherever the parent is in the input', () => {
    const laterParent = root('parent-2');
    const firstParent = root('parent-1');
    const firstChild = child('child-1', 'parent-1');
    const secondChild = child('child-2', 'parent-2');

    const grouped = groupSubagents([laterParent, firstChild, firstParent, secondChild]);

    expect(grouped.roots).toEqual([laterParent, firstParent]);
    expect(grouped.children.get('team\0parent-1')).toEqual([firstChild]);
    expect(grouped.children.get('team\0parent-2')).toEqual([secondChild]);
  });

  it('does not show an orphan or a child whose parent is in another space', () => {
    const grouped = groupSubagents([root('parent', 'one'), child('orphan', 'gone'), child('other-space', 'parent', 'two')]);

    expect(grouped.roots).toEqual([root('parent', 'one')]);
    expect(grouped.children.size).toBe(0);
  });
});
