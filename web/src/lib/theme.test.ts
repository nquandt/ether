import { describe, expect, it } from 'vitest';
import { asChoice, themeClass } from './theme';

describe('theme choice', () => {
  it('follows the device on System, and holds on Light or Dark', () => {
    expect(themeClass('system', true)).toBe('t-light');
    expect(themeClass('system', false)).toBe('t-dark');
    expect(themeClass('light', false)).toBe('t-light');
    expect(themeClass('dark', true)).toBe('t-dark');
  });

  it('reads anything unknown as System', () => {
    expect(asChoice('light')).toBe('light');
    expect(asChoice('dark')).toBe('dark');
    expect(asChoice('system')).toBe('system');
    expect(asChoice(null)).toBe('system');
    expect(asChoice('sepia')).toBe('system');
  });
});
