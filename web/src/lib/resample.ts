/** The rate of the speech model. */
export const RATE = 16_000;

/** The reach of the filter on each side, in samples of the lower rate. */
const REACH = 8;
/** Points of the filter for each of these samples. */
const FINE = 256;
/** A little under half of the lower rate, so that nothing folds back. */
const CUT = 0.45;

const FILTER = Float32Array.from({ length: REACH * FINE + 2 }, (_, i) => {
  const x = i / FINE;
  if (x >= REACH) return 0;
  const sinc = x === 0 ? 2 * CUT : Math.sin(2 * Math.PI * CUT * x) / (Math.PI * x);
  return sinc * (0.5 + 0.5 * Math.cos((Math.PI * x) / REACH));
});

/** Makes 16-bit samples at `RATE` of sound that comes in pieces at `from`. */
export class Resampler {
  /** The input that later samples still need, and the place of the next one in it. */
  private kept: Float32Array = new Float32Array(0);
  private at = 0;
  private step: number;
  /** The step in the filter for one input sample. */
  private scale: number;

  constructor(from: number) {
    this.step = from / RATE;
    this.scale = Math.min(1, RATE / from);
  }

  push(piece: Float32Array): Int16Array {
    const all = new Float32Array(this.kept.length + piece.length);
    all.set(this.kept);
    all.set(piece, this.kept.length);
    const reach = REACH / this.scale;
    const out: number[] = [];
    for (; this.at + reach < all.length; this.at += this.step) {
      let sum = 0;
      for (let i = Math.max(0, Math.ceil(this.at - reach)); i <= this.at + reach; i++) {
        const x = Math.abs(i - this.at) * this.scale * FINE;
        const n = Math.floor(x);
        const a = FILTER[n] ?? 0;
        sum += (all[i] ?? 0) * (a + ((FILTER[n + 1] ?? 0) - a) * (x - n));
      }
      out.push(Math.round(Math.max(-1, Math.min(1, sum * this.scale)) * 32767));
    }
    const drop = Math.max(0, Math.min(all.length, Math.floor(this.at - reach)));
    this.kept = all.slice(drop);
    this.at -= drop;
    return Int16Array.from(out);
  }
}
