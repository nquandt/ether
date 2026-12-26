import { describe, expect, it } from 'vitest';
import { localState, localText, type Local } from './local';

const l = (p: Partial<Local>): Local => ({ computer: 'STUDIO', folder: '/w', conn: 1, seen: 1_000_000, open: true, working: false, ...p });

describe('a local session', () => {
  it('says what its terminal does', () => {
    expect(localState(l({}), 1_000_000)).toBe('open');
    expect(localState(l({ working: true }), 1_060_000)).toBe('working');
    expect(localState(l({ working: true }), 1_200_000)).toBe('lost');
    expect(localState(l({ open: false }), 9_000_000)).toBe('closed');
    expect(localText(l({ working: true }), 1_000_000)).toBe('Working · terminal on STUDIO');
  });
});
