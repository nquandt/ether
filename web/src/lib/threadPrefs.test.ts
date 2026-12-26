import { describe, expect, it } from 'vitest';
import { DEFAULTS, panelShown, readPrefs, writePrefs } from './threadPrefs';

const store = (kept: Record<string, string> = {}) => ({
  getItem: (k: string) => kept[k] ?? null,
  setItem: (k: string, v: string) => void (kept[k] = v),
});

describe('thread preferences', () => {
  it('stay per person', () => {
    const s = store();
    writePrefs(s, 'p-1', { level: 'verbose', panelClosed: true, fileWidth: 640 });
    expect(readPrefs(s, 'p-1')).toEqual({ level: 'verbose', panelClosed: true, fileWidth: 640 });
    expect(readPrefs(s, 'p-2')).toEqual(DEFAULTS);
  });

  it('fall back when the kept value is not one', () => {
    expect(readPrefs(store({ 'ether-thread-view:p': '{"level":"huge","fileWidth":"wide"}' }), 'p')).toEqual(DEFAULTS);
    expect(readPrefs(store({ 'ether-thread-view:p': 'no json' }), 'p')).toEqual(DEFAULTS);
    expect(readPrefs(store({ 'ether-thread-view:p': 'null' }), 'p')).toEqual(DEFAULTS);
  });

  it('do not break a browser that keeps nothing', () => {
    const refuses = () => {
      throw new Error('denied');
    };
    expect(readPrefs({ getItem: refuses, setItem: refuses }, 'p')).toEqual(DEFAULTS);
    expect(() => writePrefs({ getItem: refuses, setItem: refuses }, 'p', DEFAULTS)).not.toThrow();
  });
});

describe('panelShown', () => {
  const at = { asked: null, closed: false, content: true, wide: true };
  it('opens by itself with something to say and room', () => {
    expect(panelShown(at)).toBe(true);
    expect(panelShown({ ...at, content: false })).toBe(false);
    expect(panelShown({ ...at, wide: false })).toBe(false);
    expect(panelShown({ ...at, closed: true })).toBe(false);
  });
  it('does what the button said', () => {
    expect(panelShown({ asked: true, closed: true, content: false, wide: false })).toBe(true);
    expect(panelShown({ ...at, asked: false })).toBe(false);
  });
});
