import { describe, expect, it } from 'vitest';
import { shouldPersistQuery } from './queryPersistence';

const query = (key: string, status = 'success') => ({ state: { status }, queryKey: [key] });

describe('persisted query cache policy', () => {
  it('never persists private copy previews', () => {
    expect(shouldPersistQuery(query('thread-copy'))).toBe(false);
  });

  it('keeps ordinary successful queries but not failed ones', () => {
    expect(shouldPersistQuery(query('thread'))).toBe(true);
    expect(shouldPersistQuery(query('thread', 'error'))).toBe(false);
  });
});
