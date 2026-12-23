import { describe, expect, it } from 'vitest';
import { certText, leadsText, slotsText } from './nodes';

const NOW = 1_800_000_000_000;
const DAY = 86_400_000;

describe('the Nodes page', () => {
  it('names what a node leads, without the spaces of Ether itself', () => {
    const name = (id: string) => ({ a: 'Billing', b: "Sam's space" })[id];
    expect(leadsText(['deployment', 'a', 'default', 'b', 'me-x'], name)).toBe("Billing, Sam's space");
    expect(leadsText(['deployment'], name)).toBe('Shared data');
    expect(leadsText([], name)).toBe('Nothing now');
  });
  it('counts the sandboxes', () => {
    expect(slotsText({ slots: 4, running: 2 })).toBe('2 of 4 in use');
    expect(slotsText({ slots: 2 })).toBe('0 of 2 in use');
    expect(slotsText({ slots: null })).toBe('None');
  });
  it('says when a certificate ends, and marks one that ends soon', () => {
    expect(certText(null, NOW)).toBeNull();
    expect(certText(NOW + 60 * DAY, NOW)).toEqual({ text: 'certificate ends in 60 days', soon: false });
    expect(certText(NOW + DAY, NOW)).toEqual({ text: 'certificate ends in 1 day', soon: true });
    expect(certText(NOW + 5000, NOW)).toEqual({ text: 'certificate ends today', soon: true });
    expect(certText(NOW - 1, NOW)).toEqual({ text: 'certificate expired', soon: true });
  });
});
