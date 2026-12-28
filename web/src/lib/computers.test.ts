import { describe, expect, it } from 'vitest';
import { ApiError, type Computer, type StartNow } from '../api/client';
import { folderOptions, placeOptions, placeProblem, SANDBOX, startIds, startThere, typedFolders } from './computers';

const studio: Computer = { id: 'c1', name: 'STUDIO', folders: ['/work/shop'], connected: true };
const laptop: Computer = { ...studio, id: 'c2', name: 'LAPTOP', connected: false };

describe('where the agent works', () => {
  it('is a sandbox or a computer that is connected', () => {
    const o = placeOptions([studio, laptop], SANDBOX);
    expect(o.map((x) => [x.label, !!x.disabled])).toEqual([
      ['Sandbox', false],
      ['STUDIO', false],
      ['LAPTOP', true],
    ]);
    expect(placeProblem([studio, laptop], SANDBOX, '')).toBeNull();
    expect(placeProblem([studio, laptop], 'c1', '/work/shop')).toBeNull();
    expect(placeProblem([studio, laptop], 'c1', '')).toBe('Choose a folder on STUDIO.');
    expect(placeProblem([studio, laptop], 'c2', '/work/shop')).toContain('not connected');
  });

  it('does not change to a sandbox when the computer goes', () => {
    expect(placeOptions([], 'c1').map((x) => x.value)).toEqual([SANDBOX, 'c1']);
    expect(placeProblem([], 'c1', '/work/shop')).not.toBeNull();
  });

  it('names a folder by its last part', () => {
    const o = folderOptions({ folders: ['/work/shop', 'C:\\work\\site', '/'] });
    expect(o.map((x) => x.label)).toEqual(['shop', 'site', '/']);
    expect(o[1]?.hint).toBe('C:\\work\\site');
    const long = folderOptions({ folders: [`/work/${'deep/'.repeat(20)}shop`] })[0]?.hint;
    expect(long).toHaveLength(32);
    expect(long).toMatch(/^….*deep\/shop$/);
  });

  it('shows the folders below a permitted one, and takes a typed path', () => {
    const c = { folders: ['/r/shop'], below: [{ folder: '/r', found: ['/r/shop', '/r/team/site'] }] };
    expect(folderOptions(c).map((x) => x.label)).toEqual(['shop', 'team/site']);
    expect(folderOptions(c, '/r/new').map((x) => x.label)).toEqual(['shop', 'team/site', 'new']);
    const of = (text: string) => typedFolders(c, text).map((x) => x.value);
    expect(of('new/app')).toEqual(['/r/new/app']);
    expect(of('~/r/new')).toEqual(['~/r/new']);
    expect(of('team/site')).toEqual([]);
    const win = { folders: [], below: [{ folder: 'C:\\r', found: ['C:\\r\\team\\site'] }] };
    expect(folderOptions(win)[0]?.label).toBe('team\\site');
    expect(typedFolders(win, 'new')[0]?.value).toBe('C:\\r\\new');
    expect(typedFolders(win, 'c:\\r\\x')[0]?.value).toBe('c:\\r\\x');
    // Only named folders: there is nothing to type.
    expect(typedFolders({ folders: ['/r/shop'] }, 'new')).toEqual([]);
  });
});

describe('a start on a computer', () => {
  const at = (stage: StartNow['stage'], more: Partial<StartNow> = {}): StartNow => ({ stage, ...more });
  const wait = () => Promise.resolve();

  it('waits for the thread, also when an answer is lost', async () => {
    const looks: (StartNow | Error)[] = [at('waiting'), new TypeError('Failed to fetch'), at('starting'), at('started', { thread: 'th_1' })];
    const look = () => {
      const next = looks.shift()!;
      return next instanceof Error ? Promise.reject(next) : Promise.resolve(next);
    };
    expect(await startThere(() => Promise.resolve(at('waiting')), look, wait)).toBe('th_1');
    expect(looks).toEqual([]);
  });

  it('says why it did not start', async () => {
    const failed = () => Promise.resolve(at('failed', { problem: 'STUDIO did not take it' }));
    await expect(startThere(() => Promise.resolve(at('waiting')), failed, wait)).rejects.toThrow('STUDIO did not take it');
    const refused = () => Promise.reject(new ApiError(409, 'refused', 'not connected'));
    await expect(startThere(refused, failed, wait)).rejects.toThrow('not connected');
    const never = () => Promise.resolve(at('starting'));
    await expect(startThere(never, never, wait)).rejects.toThrow('no answer');
  });

  it('keeps its ID until Ether answered', () => {
    let n = 0;
    const ids = startIds(() => `id-${++n}`);
    expect([ids.of('a'), ids.of('a'), ids.of('b')]).toEqual(['id-1', 'id-1', 'id-2']);
    ids.done();
    expect(ids.of('b')).toBe('id-3');
  });
});
