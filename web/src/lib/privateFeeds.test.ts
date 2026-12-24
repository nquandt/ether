import { describe, expect, it } from 'vitest';
import { feedAddress, feedReaders, feedReady, splitAddress, startOf, type FeedForm } from './privateFeeds';

const form = (change: Partial<FeedForm>): FeedForm => ({
  ...startOf('github_npm'),
  credential: 't',
  ca: '',
  everywhere: false,
  projects: ['p1'],
  ...change,
});

describe('a new private feed', () => {
  it('takes a pasted address apart', () => {
    expect(splitAddress(' https://npm.example.com/team/npm/ ')).toEqual({
      host: 'npm.example.com',
      path: '/team/npm',
    });
    expect(splitAddress('https://nuget.pkg.github.com/acme/index.json')).toEqual({ host: 'nuget.pkg.github.com', path: '/acme' });
    expect(splitAddress('https://nuget.example.com/feed/v3/index.json').path).toBe('/feed');
    expect(splitAddress('npm.example.com')).toEqual({
      host: 'npm.example.com',
    });
  });

  it('is ready with a name, a place, a sign-in and its readers', () => {
    expect(feedReady(form({}))).toBe(true);
    for (const no of [{ name: ' ' }, { host: '' }, { credential: '' }, { projects: [] }, { auth: 'basic' as const }]) {
      expect(feedReady(form(no))).toBe(false);
    }
    expect(feedReady(form({ projects: [], everywhere: true }))).toBe(true);
    expect(feedReady(form({ auth: 'none', credential: '' }))).toBe(true);
    expect(feedReady(form({ credential: '' }), true)).toBe(true);
  });
});

describe('a private feed in words', () => {
  const projects = ['a', 'b', 'c', 'd'].map((id) => ({
    id,
    name: id.toUpperCase(),
  }));

  it('says where it is', () => {
    expect(feedAddress({ host: 'npm.example.com', path: null })).toBe('npm.example.com');
    expect(feedAddress({ host: 'npm.example.com', path: '/team' })).toBe('npm.example.com/team');
  });

  it('says who reads it', () => {
    const of = (ids: string[], everywhere = false) => feedReaders({ everywhere, projects: ids }, projects);
    expect(of([], true)).toBe('Every run, also personal chats');
    expect(of(['a', 'gone'])).toBe('A');
    expect(of(['a', 'b', 'c'])).toBe('A, B, C');
    expect(of(['a', 'b', 'c', 'd'])).toBe('A, B and 2 more');
    expect(of(['gone'])).toBe('No project');
    expect(feedReaders({ everywhere: false, projects: ['a'] }, undefined)).toBe('');
  });
});
