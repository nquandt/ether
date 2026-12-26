import { describe, expect, it } from 'vitest';
import { doneTags, keyBytes, mustRenew, pathOf, pushState, type PushFacts } from './push';

const on: PushFacts = { supported: true, apple: false, app: false, permission: 'granted', here: 'https://p/1', node: 'https://p/1' };

describe('the notifications of this device', () => {
  it('are on only when the browser and the node have the same address', () => {
    expect(pushState(on)).toBe('on');
    expect(pushState({ ...on, here: 'https://p/2' })).toBe('off');
    expect(pushState({ ...on, here: null })).toBe('off');
    // Another person signed in, or the session is new.
    expect(pushState({ ...on, node: null })).toBe('off');
    expect(pushState({ ...on, permission: 'default' })).toBe('off');
    expect(pushState({ ...on, permission: 'denied' })).toBe('blocked');
  });

  it('need the Home Screen on an iPhone', () => {
    const iphone = { ...on, apple: true, supported: false, node: null, here: null };
    expect(pushState(iphone)).toBe('home-screen');
    expect(pushState({ ...iphone, app: true })).toBe('unsupported');
    expect(pushState({ ...iphone, apple: false })).toBe('unsupported');
  });

  it('get a new address only when they were on', () => {
    expect(mustRenew(on)).toBe(false);
    expect(mustRenew({ ...on, here: null })).toBe(true);
    expect(mustRenew({ ...on, here: 'https://p/2' })).toBe(true);
    expect(mustRenew({ ...on, node: null })).toBe(false);
    expect(mustRenew({ ...on, here: null, permission: 'denied' })).toBe(false);
  });
});

it('reads a key', () => {
  expect([...keyBytes('-_8B')]).toEqual([251, 255, 1]);
});

it('opens only a page of Ether', () => {
  expect(pathOf({ type: 'ether-open', path: '/threads/a/b' })).toBe('/threads/a/b');
  expect(pathOf({ type: 'ether-open', path: '//example.com' })).toBeNull();
  expect(pathOf({ type: 'ether-open', path: 'https://example.com' })).toBeNull();
  expect(pathOf({ type: 'other', path: '/inbox' })).toBeNull();
  expect(pathOf(null)).toBeNull();
});

it('closes the notifications of items that are done', () => {
  const shown = ['a', 'b', 'test'].map((tag) => ({ tag, path: '/inbox' }));
  expect(doneTags(shown, ['b'], '/inbox')).toEqual(['a']);
});

it('closes the end of a turn only on its thread', () => {
  const shown = [
    { tag: 'nt_1', path: '/threads/s/1' },
    { tag: 'nt_2', path: '/threads/s/2' },
    { tag: 'nt_3', path: null },
  ];
  expect(doneTags(shown, [], '/')).toEqual([]);
  expect(doneTags(shown, [], null)).toEqual([]);
  expect(doneTags(shown, [], '/threads/s/1')).toEqual(['nt_1']);
});
