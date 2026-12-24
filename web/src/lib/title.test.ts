import { expect, test } from 'vitest';
import { etherName, pageOf, tabTitle } from './title';

test('a tab names the page first, then the Ether', () => {
  expect(tabTitle('Fix the login', 'Platform team', 'ether.example.com')).toBe('Fix the login · Platform team');
  expect(tabTitle('Inbox', 'Ether', 'ether.example.com')).toBe('Inbox · Ether (ether.example.com)');
  expect(tabTitle(undefined, undefined, 'localhost:4747')).toBe('Ether (localhost:4747)');
  expect(tabTitle('  ', 'Ether', 'localhost:4747')).toBe('Ether (localhost:4747)');
});

test('two deployments with the default name differ by their host', () => {
  expect(etherName('Ether', 'a.example.com')).not.toBe(etherName('Ether', 'b.example.com'));
});

test('the page of a path', () => {
  expect(pageOf('/')).toBe('New chat');
  expect(pageOf('/threads')).toBe('Threads');
  expect(pageOf('/threads/s/t')).toBe('Thread');
  expect(pageOf('/threads/s/t/files/f')).toBe('File');
  expect(pageOf('/projects/p1/board')).toBe('Project');
  expect(pageOf('/sign-in')).toBe('Sign in');
  expect(pageOf('/nothing')).toBeUndefined();
});
