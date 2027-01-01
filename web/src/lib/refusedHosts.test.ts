import { describe, expect, it } from 'vitest';
import { refusalPresentation, refusedHostRows } from './refusedHosts';

describe('public-host refusal presentation', () => {
  it('shows all five hosts without a more link', () => {
    const rows = Array.from({ length: 5 }, (_, i) => `host-${i}.example.com`);
    expect(refusedHostRows(rows)).toEqual({ shown: rows, remaining: 0 });
  });

  it('shows five of six hosts and counts one more', () => {
    const rows = Array.from({ length: 6 }, (_, i) => `host-${i}.example.com`);
    expect(refusedHostRows(rows)).toEqual({ shown: rows.slice(0, 5), remaining: 1 });
  });

  it('shows five of twenty hosts and counts the other fifteen', () => {
    const rows = Array.from({ length: 20 }, (_, i) => `host-${i}.example.com`);
    expect(refusedHostRows(rows)).toEqual({ shown: rows.slice(0, 5), remaining: 15 });
  });
  it('does not offer an action for a host that is open now', () => {
    expect(refusalPresentation({ open: true, locked: false, can_allow: false })).toBe('open');
  });

  it('explains a deployment lock without an action', () => {
    expect(refusalPresentation({ open: false, locked: true, can_allow: false })).toBe('locked');
  });

  it('offers the confirmation only when the owner action is eligible', () => {
    expect(refusalPresentation({ open: false, locked: false, can_allow: true })).toBe('allow');
    expect(refusalPresentation({ open: false, locked: false, can_allow: false })).toBe('owner');
  });
});
