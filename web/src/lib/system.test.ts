import { describe, expect, it } from 'vitest';
import { sandboxLine, serviceLine, storeStateLine } from './system';

describe('the System section', () => {
  it('names a service by what it does', () => {
    expect(serviceLine({ name: 'a', kind: 'web', version: '1.2.0', online: true })).toBe('Web app · 1.2.0 · on');
    expect(serviceLine({ name: 'b', kind: 'gateway', version: '1.2.0', online: false })).toBe('Gateway · 1.2.0 · does not answer');
    expect(serviceLine({ name: 'c', kind: null, version: null, online: true })).toBe('Service · on');
    expect(serviceLine({ name: 'd', kind: 'gateway', version: '1.2.0', online: true, cert_expires: 86_400_000 * 60 }, 0)).toBe(
      'Gateway · 1.2.0 · on · certificate ends in 60 days',
    );
  });
  it('counts the sandboxes', () => {
    expect(sandboxLine({ running: 2, suspended: 1, limit: 4 })).toBe('2 running · 1 suspended · 4 runs at the same time at most');
    expect(sandboxLine(null)).toBe('None: no gateway offers sandboxes now');
  });
  it('says whether the store is up to date', () => {
    expect(storeStateLine({ kind: 'azure', in_sync: true, last_save: 1, encrypted: true })).toBe('Azure Blob · up to date · encrypted');
    expect(storeStateLine({ kind: 'folder', in_sync: false, last_save: null, encrypted: false })).toBe(
      'A folder · not saved yet · not encrypted',
    );
  });
});
