import { describe, expect, it } from 'vitest';
import { refusalPresentation } from './refusedHosts';

describe('public-host refusal presentation', () => {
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
