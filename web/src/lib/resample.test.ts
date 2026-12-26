import { describe, expect, it } from 'vitest';
import { RATE, Resampler } from './resample';

const tone = (hz: number, rate: number, seconds = 1) => Float32Array.from({ length: rate * seconds }, (_, i) => 0.5 * Math.sin((2 * Math.PI * hz * i) / rate));
const loud = (a: Int16Array) => Math.sqrt(a.reduce((n, s) => n + s * s, 0) / a.length) / 32767;

describe('the sound for the model', () => {
  it.each([48_000, 44_100, 16_000])('has 16000 samples in a second of %i', (rate) => {
    const out = new Resampler(rate).push(tone(440, rate));
    expect(Math.abs(out.length - RATE)).toBeLessThan(40);
    expect(loud(out)).toBeCloseTo(0.5 / Math.SQRT2, 1);
    // The same tone, at the same time.
    const want = tone(440, RATE);
    for (let i = 100; i < 200; i++) expect(Math.abs((out[i] ?? 0) / 32767 - (want[i] ?? 0))).toBeLessThan(0.02);
  });

  it('is the same in pieces of any size', () => {
    const sound = tone(440, 44_100);
    const whole = new Resampler(44_100).push(sound);
    const r = new Resampler(44_100);
    const parts: number[] = [];
    for (let i = 0; i < sound.length; i += 997) parts.push(...r.push(sound.subarray(i, i + 997)));
    // The last sample is at the edge of the filter.
    expect(Math.abs(parts.length - whole.length)).toBeLessThanOrEqual(1);
    expect(Math.max(...parts.map((s, i) => Math.abs(s - (whole[i] ?? s))))).toBeLessThanOrEqual(1);
  });

  it('takes out what is too high for the model', () => {
    expect(loud(new Resampler(48_000).push(tone(12_000, 48_000)).subarray(50))).toBeLessThan(0.01);
  });
});
