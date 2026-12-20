import { describe, expect, it } from 'vitest';
import qrcode from 'qrcode-generator';
import { deviceRow, expiresText, pairIdOf, pairLink, pairStep, qrPath, requestLine, type PairView } from './pairing';

const NOW = new Date(2026, 11, 20, 15, 0, 0).getTime();
const MIN = 60_000;

describe('the approval link', () => {
  it('opens /pair/<id> on the origin of the new device', () => {
    expect(pairLink('https://ether.example.org', 'pair_01abc')).toBe('https://ether.example.org/pair/pair_01abc');
    expect(pairLink('http://127.0.0.1:4747/', 'pair_x')).toBe('http://127.0.0.1:4747/pair/pair_x');
  });

  it('escapes the ID and reads it back from the path', () => {
    const link = pairLink('https://e.example', 'a b/c');
    const path = new URL(link).pathname;
    expect(pairIdOf(path)).toBe('a b/c');
    expect(pairIdOf('/pair/pair_01abc')).toBe('pair_01abc');
    expect(pairIdOf('/pair/')).toBeNull();
    expect(pairIdOf('/pairings/x')).toBeNull();
  });
});

describe('the QR code', () => {
  it('is the link, as a square of modules in one path', () => {
    const link = pairLink('https://ether.example.org', 'pair_018f2a3b4c5d6e7f8a9b');
    const { size, path } = qrPath(link);
    // The same encoder with the same settings: the same modules.
    const ref = qrcode(0, 'M');
    ref.addData(link, 'Byte');
    ref.make();
    expect(size).toBe(ref.getModuleCount());
    expect(size).toBeGreaterThanOrEqual(21);
    expect((size - 17) % 4).toBe(0);
    let dark = 0;
    for (let r = 0; r < size; r++) for (let c = 0; c < size; c++) if (ref.isDark(r, c)) dark++;
    expect(path.split('M').length - 1).toBe(dark);
    // The finder pattern's corner is dark.
    expect(path.startsWith('M0 0h1v1h-1z')).toBe(true);
  });
});

describe('the expiry line', () => {
  it('counts whole minutes up and ends at zero', () => {
    expect(expiresText(NOW + 10 * MIN, NOW)).toBe('The code expires in 10 min');
    expect(expiresText(NOW + 9 * MIN + 59_000, NOW)).toBe('The code expires in 9 min');
    // A browser clock behind the node's never shows more than the 10 minutes.
    expect(expiresText(NOW + 11 * MIN, NOW)).toBe('The code expires in 10 min');
    expect(expiresText(NOW + 30_000, NOW)).toBe('The code expires in less than a minute');
    expect(expiresText(NOW, NOW)).toBe('The code expired');
  });
});

describe('the pairing panel state', () => {
  const waiting: PairView = { step: 'waiting', id: 'p1', code: 'K7F-29Q', expires: NOW + 10 * MIN };

  it('waits after the request starts, and a pending answer keeps waiting', () => {
    let v = pairStep({ step: 'starting' }, { type: 'started', id: 'p1', code: 'K7F-29Q', expires: NOW + 10 * MIN });
    expect(v).toEqual(waiting);
    v = pairStep(v, { type: 'status', outcome: 'pending' });
    expect(v).toEqual(waiting);
  });

  it('ends signed in, denied or expired', () => {
    expect(pairStep(waiting, { type: 'status', outcome: 'signed_in', name: 'Ana' })).toEqual({ step: 'signed_in', name: 'Ana' });
    expect(pairStep(waiting, { type: 'status', outcome: 'denied' })).toEqual({ step: 'denied' });
    expect(pairStep(waiting, { type: 'status', outcome: 'expired' })).toEqual({ step: 'expired' });
  });

  it('expires on the clock, not before', () => {
    expect(pairStep(waiting, { type: 'tick', now: NOW + 10 * MIN - 1 })).toBe(waiting);
    expect(pairStep(waiting, { type: 'tick', now: NOW + 10 * MIN })).toEqual({ step: 'expired' });
  });

  it('ignores late answers once it ended, and starts again on request', () => {
    const denied: PairView = { step: 'denied' };
    expect(pairStep(denied, { type: 'status', outcome: 'signed_in', name: 'Ana' })).toBe(denied);
    expect(pairStep(denied, { type: 'started', id: 'p2', code: 'AAA-BBB', expires: NOW })).toBe(denied);
    expect(pairStep(denied, { type: 'restart' })).toEqual({ step: 'starting' });
  });

  it('shows a failed request', () => {
    const e = new Error('no');
    expect(pairStep({ step: 'starting' }, { type: 'error', error: e })).toEqual({ step: 'failed', error: e });
    expect(pairStep({ step: 'expired' }, { type: 'error', error: e })).toEqual({ step: 'expired' });
  });
});

describe('rows', () => {
  it('describes a request to compare', () => {
    expect(requestLine({ label: 'Safari on iPhone', created: NOW - 2 * MIN, code: 'K7F-29Q' }, NOW)).toBe(
      'Safari on iPhone · 2m ago · code K7F-29Q',
    );
    expect(requestLine({ label: 'Chrome on Windows', created: NOW - 10_000, code: 'AAA-BBB' }, NOW)).toBe(
      'Chrome on Windows · just now · code AAA-BBB',
    );
  });

  it('describes a device', () => {
    const base = { label: 'Safari on iPhone', created: NOW - 3 * 3_600_000, last_used: NOW - 3 * 3_600_000 };
    expect(deviceRow({ ...base, this_device: true }, NOW)).toEqual({
      title: 'Safari on iPhone',
      detail: 'This device · signed in 3h ago',
    });
    expect(deviceRow({ ...base, name: "Ana's phone", this_device: false }, NOW)).toEqual({
      title: "Ana's phone",
      detail: 'Safari on iPhone · signed in 3h ago · used today',
    });
    const old = { ...base, created: NOW - 40 * 86_400_000, last_used: NOW - 26 * 3_600_000, this_device: false };
    // The date is in the browser's locale.
    expect(deviceRow(old, NOW).detail).toMatch(/^signed in \S.* · used yesterday$/);
  });
});
