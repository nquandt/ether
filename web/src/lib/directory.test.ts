import { describe, expect, it } from 'vitest';
import { madeBy, matching, parts, type Entry } from './directory';

const entry = (name: string, more: Partial<Entry> = {}): Entry => ({
  id: name,
  name,
  key: name.slice(0, 3).toUpperCase(),
  description: '',
  members: 1,
  admin: 'Ana',
  standing: 'closed',
  ...more,
});

describe('the directory of the projects', () => {
  const list = [
    entry('Billing', { description: 'Invoices and tax' }),
    entry('Docs', { standing: 'open' }),
    entry('Site', { standing: 'asked' }),
  ];
  const names = (l: Entry[]) => l.map((e) => e.name);

  it('finds a project by all words, in its name, key and description', () => {
    expect(names(matching(list, ' TAX bil '))).toEqual(['Billing']);
    expect(names(matching(list, 'tax docs'))).toEqual([]);
    expect(matching(list, ' ')).toHaveLength(3);
  });

  it('puts the projects to ask for first, and shows no empty part', () => {
    expect(parts(list).map((p) => names(p.list))).toEqual([['Billing', 'Site'], ['Docs']]);
    expect(parts([])).toEqual([]);
  });

  it('says who made it', () => {
    expect(madeBy(list[0]!)).toBe('Made by Ana · 1 member');
    expect(madeBy(entry('X', { admin: null, members: 3 }))).toBe('3 members');
  });
});
