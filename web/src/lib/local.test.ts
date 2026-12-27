import { describe, expect, it } from 'vitest';
import { localControl, localState, localText, type Local } from './local';

const l = (p: Partial<Local>): Local => ({ computer: 'STUDIO', folder: '/w', conn: 1, seen: 1_000_000, open: true, working: false, control: true, ...p });

describe('a local session', () => {
  it('says what its terminal does', () => {
    expect(localState(l({}), 1_000_000)).toBe('open');
    expect(localState(l({ working: true }), 1_060_000)).toBe('working');
    expect(localState(l({ working: true }), 1_200_000)).toBe('lost');
    expect(localState(l({ open: false }), 9_000_000)).toBe('closed');
    const question = { id: 'q', text: 'Run it?', options: ['Yes', 'No'] };
    expect(localState(l({ working: true, question }), 1_000_000)).toBe('asks');
    expect(localState(l({ working: true, question }), 1_200_000)).toBe('lost');
    expect(localControl(l({}), 1_000_000)).toBe(true);
    expect(localControl(l({}), 1_200_000)).toBe(false);
    expect(localControl(l({ open: false }), 1_000_000)).toBe(false);
    expect(localControl(l({ control: false }), 1_000_000)).toBe(false);
    expect(localText(l({ working: true }), 1_000_000)).toBe('Working · terminal on STUDIO');
  });

  it('sleeps after a restart, and a message can start it', () => {
    const now = 1_000_000;
    expect(localState(l({ asleep: true }), now)).toBe('sleeping');
    expect(localControl(l({ asleep: true }), now)).toBe(true);
    // The computer went away too.
    expect(localControl(l({ asleep: true }), 1_200_000)).toBe(false);
    // It could not start: a person has to look.
    const question = { id: 'start-1', text: 'It could not start', options: ['Try again'] };
    expect(localState(l({ asleep: true, question }), now)).toBe('asks');
  });
});
