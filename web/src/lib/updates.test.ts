import { describe, expect, it } from 'vitest';
import { compareVersions, newestAvailable, nodeLine, policyText, type NodeUpdate } from './updates';

const node = (n: Partial<NodeUpdate>): NodeUpdate => ({
  id: 'n1',
  name: 'node-1',
  version: '0.1.0',
  state: 'idle',
  supervised: true,
  checked: 1,
  ...n,
});

describe('updates', () => {
  it('says the policy in words', () => {
    expect(policyText({ kind: 'notify' })).toMatch(/Update now/);
    expect(policyText({ kind: 'auto' })).toBe('Update by itself');
    expect(policyText({ kind: 'auto', window: { start: '02:00', end: '04:00' } })).toBe(
      'Update by itself between 02:00 and 04:00 UTC',
    );
    expect(policyText({ kind: 'pinned', version: '0.2.0' })).toBe('Run exactly 0.2.0');
  });

  it("says a node's state", () => {
    expect(nodeLine(node({ checked: 0 }))).toBe('not checked yet');
    expect(nodeLine(node({}))).toBe('up to date');
    expect(nodeLine(node({ available: '0.2.0' }))).toBe('0.2.0 is available');
    expect(nodeLine(node({ available: '0.2.0', state: 'staged' }))).toBe('0.2.0 is ready to install');
    expect(nodeLine(node({ available: '0.2.0', detail: 'waiting for 1 run(s) on this node to end' }))).toMatch(/waiting/);
    expect(nodeLine(node({ state: 'failed', error: 'the signature does not match any trusted key' }))).toMatch(/signature/);
  });

  it('picks the newest available version', () => {
    expect(compareVersions('0.10.0', '0.9.0')).toBeGreaterThan(0);
    expect(compareVersions('1.0.0-rc.1', '1.0.0')).toBeLessThan(0);
    expect(newestAvailable([node({ available: '0.2.0' }), node({ available: '0.10.0' }), node({})])).toBe('0.10.0');
    expect(newestAvailable([node({})])).toBeNull();
  });
});
