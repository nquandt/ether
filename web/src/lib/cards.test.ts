import { describe, expect, it } from 'vitest';
import { actionCards, chatProject, openCards, ownLinks, type Card } from './cards';

const card = (id: string, state: Card['state'], created: number, label?: string): Card => ({ id, state, created, label });

describe('the cards of a thread', () => {
  it('shows those that the person can still answer, oldest first', () => {
    const list = [card('a', 'waiting', 3), card('b', 'approved', 1), card('c', 'failed', 2), card('d', 'proposed', 0, 'Fix')];
    expect(openCards(list).map((c) => c.id)).toEqual(['c', 'a']);
    expect(openCards(undefined)).toEqual([]);
  });

  it('gives at most 3 buttons, and none for a card without words', () => {
    const list = [1, 2, 3, 4].map((n) => card(`c${n}`, 'proposed', n, `Do ${n}`));
    expect(actionCards([...list].reverse()).map((c) => c.label)).toEqual(['Do 1', 'Do 2', 'Do 3']);
    expect(actionCards([card('x', 'proposed', 1), card('y', 'approved', 1, 'Did')])).toEqual([]);
  });
});

describe('ownLinks', () => {
  it('makes a link of a path of this app', () => {
    expect(ownLinks('Made work item [HOU-1](/projects/p1/work?item=w1): Loose tile')).toEqual([
      { text: 'Made work item ' },
      { text: 'HOU-1', href: '/projects/p1/work?item=w1' },
      { text: ': Loose tile' },
    ]);
  });

  it('leaves every other link as text', () => {
    for (const s of [
      'See [this](https://evil.example)',
      'See [this](//evil.example/threads/)',
      'See [this](/api/v1/sign-out)',
      'See [this](javascript:alert(1))',
      'Plain',
    ])
      expect(ownLinks(s)).toEqual([{ text: s }]);
  });
});

describe('chatProject', () => {
  const projects = [
    { id: 'p1', name: 'Web' },
    { id: 'p2', name: 'Web · Old' },
    { id: 'p3', name: 'Shed', archived: 5 },
  ];
  it('takes the page that the chat was asked from, then the page now', () => {
    expect(chatProject('Web · Work board · 2 items', '/projects/p2/work', projects)?.id).toBe('p1');
    expect(chatProject('Web · Old · Overview', '/', projects)?.id).toBe('p2');
    expect(chatProject('Inbox · 2 waiting', '/projects/p1/work', projects)?.id).toBe('p1');
    expect(chatProject(null, '/inbox', projects)).toBeUndefined();
    expect(chatProject('Shed · Overview', '/projects/p3', projects)).toBeUndefined();
  });
});
