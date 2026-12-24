import { describe, expect, it } from 'vitest';
import { foundLine, syncLine, talk } from './workSource';

const good = { at: Date.now(), ok: Date.now(), error: null, items: 3, more: false };

describe('the work items from an outside tool', () => {
  it('says how old the items are, and when a read did not work', () => {
    expect(syncLine(null).text).toBe('Azure DevOps · not read yet');
    expect(syncLine(good)).toMatchObject({ bad: false });
    expect(syncLine(good).text).toMatch(/^Azure DevOps · read /);
    expect(syncLine({ ...good, error: 'no' })).toMatchObject({ bad: true });
    expect(syncLine({ ...good, error: 'no' }).text).toMatch(/last read/);
    expect(syncLine({ ...good, ok: null, error: 'no' }).text).toBe('Azure DevOps · not read yet');
  });

  it('says that there are more items', () => {
    expect(foundLine(good)).toBe('3 open items.');
    expect(foundLine({ ...good, items: 200, more: true })).toMatch(/200 open items that changed last\. There are more/);
  });

  it('puts the comments of both places in one talk', () => {
    const here = [{ id: 'wc_1', author: 'agent', author_name: 'Rook', body: 'b', created: 2 }];
    const there = [
      { id: 7, author_name: 'Mia', body: 'c', created: 3 },
      { id: 6, author_name: 'Mia', body: 'a', created: 1 },
    ];
    const all = talk(here, there);
    expect(all.map((c) => c.body)).toEqual(['a', 'b', 'c']);
    expect(all.map((c) => c.outside)).toEqual([true, false, true]);
    expect(all[1]).toMatchObject({ agent: true, author_name: 'Rook' });
  });
});
