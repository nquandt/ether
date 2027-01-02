import { describe, expect, it } from 'vitest';
import { canArchive, hasWords, hitLine, kindLabel, searchQuery, splitArchived } from './search';

describe('searchQuery', () => {
  it('needs a word or a tag', () => {
    expect(searchQuery({ q: '' })).toBeNull();
    expect(searchQuery({ q: '  -- ' })).toBeNull();
    expect(searchQuery({ tag: ['review'] })).toEqual({ tag: ['review'] });
    expect(searchQuery({ tag: [' '] })).toBeNull();
    expect(hasWords('roof')).toBe(true);
    expect(hasWords('2024')).toBe(true);
  });
  it('keeps only the filled fields', () => {
    expect(searchQuery({ q: ' roof cost ', kind: '', from: '2026-01-01', to: ' ', space: undefined })).toEqual({
      q: 'roof cost',
      from: '2026-01-01',
    });
    expect(searchQuery({ q: 'roof', kind: 'decision', space: 'prj-1', tag: ['home', 'review'] })).toEqual({
      q: 'roof',
      kind: 'decision',
      space: 'prj-1',
      tag: ['home', 'review'],
    });
  });
});

describe('hitLine', () => {
  it('names the kind, the writer and the place', () => {
    expect(hitLine({ kind: 'message', who: 'Ana', project: 'p', project_name: 'House', archived: false }, 'My space')).toBe(
      'Message · Ana · House',
    );
    expect(hitLine({ kind: 'decision', project: 'p', project_name: 'House', archived: true }, 'My space')).toBe(
      'Decision · House (archived)',
    );
    expect(hitLine({ kind: 'thread', project: null, archived: false }, 'My space')).toBe('Thread · My space');
    expect(kindLabel('work_item')).toBe('Work item');
    expect(kindLabel('new_kind')).toBe('new_kind');
  });
});

describe('splitArchived', () => {
  it('keeps archived projects out of the main list, newest archive first', () => {
    const ps = [
      { id: 'a', archived: null },
      { id: 'b', archived: 100 },
      { id: 'c' },
      { id: 'd', archived: 200 },
    ];
    const { active, archived } = splitArchived(ps);
    expect(active.map((p) => p.id)).toEqual(['a', 'c']);
    expect(archived.map((p) => p.id)).toEqual(['d', 'b']);
    expect(splitArchived(undefined)).toEqual({ active: [], archived: [] });
  });
});

describe('canArchive', () => {
  it('is the owner or the maker of the project', () => {
    const p = { members: ['ana', 'ben'] };
    expect(canArchive(p, { id: 'ana', owner: false })).toBe(true);
    expect(canArchive(p, { id: 'ben', owner: false })).toBe(false);
    expect(canArchive(p, { id: 'cy', owner: true })).toBe(true);
  });
});
