// Measures what step files add to a step (docs/design/step-files.md,
// "Cost"). Not a test: `node test/step-cost.ts [tracked] [cached] [ignored]`.
// The store is in memory, so the numbers have no network in them.

import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import { change } from "../src/workspace.ts";
import { box, must, origin, Store, temp } from "./step-store.ts";

const [tracked = 3000, cached = 40000, ignored = 300] = process.argv.slice(2).map(Number);
const ROUNDS = 15;

function fill(dir: string, count: number, size: number, per: number): void {
  for (let i = 0; i < count; i++) {
    const d = join(dir, `d${Math.floor(i / per)}`);
    if (i % per === 0) mkdirSync(d, { recursive: true });
    writeFileSync(join(d, `f${i}.txt`), `${i}\n`.padEnd(size, "x"));
  }
}

const store = new Store();
const from = await origin((d) => fill(join(d, "src"), tracked, 5000, 30));
const b = await box(store, from);
fill(join(b.work, "node_modules"), cached, 500, 20);
fill(join(b.work, "local"), ignored, 10_000, 50);
writeFileSync(join(b.work, "README.md"), "a tracked file is changed\n");
const index = join(temp("cost-"), "index");

/** The medians of the diff alone (the step before step files) and of the step files; what went up in the last round. */
async function measure(name: string, before: (i: number) => void | Promise<void>, rounds = ROUNDS): Promise<void> {
  const diffs: number[] = [];
  const steps: number[] = [];
  let puts = 0;
  let bytes = 0;
  for (let i = 0; i < rounds; i++) {
    await before(i);
    const t0 = performance.now();
    const c = await change(b.work, index, b.points);
    const t1 = performance.now();
    [puts, bytes] = [store.puts, store.bytes];
    await b.files.step(new Map([["", c]]));
    steps.push(performance.now() - t1);
    diffs.push(t1 - t0);
    [puts, bytes] = [store.puts - puts, store.bytes - bytes];
  }
  const mid = (l: number[]): string => l.sort((x, y) => x - y)[Math.floor(l.length / 2)].toFixed(0).padStart(6);
  console.log(`${name.padEnd(36)} diff ${mid(diffs)} ms, step files ${mid(steps)} ms, ${puts} pieces, ${bytes} bytes`);
}

console.log(`${process.platform}: ${tracked} tracked files, ${cached} files in node_modules, ${ignored} ignored files`);
await measure("the first step", () => {}, 1);
// Past the time in which a file may change twice in one clock tick.
await new Promise((r) => setTimeout(r, 2100));
await measure("read again once", () => {}, 1);
await measure("nothing changed", () => {});
await measure("one ignored file changed", (i) => writeFileSync(join(b.work, "local/d0/f0.txt"), `round ${i}\n`));
await measure("one local commit", async (i) => {
  writeFileSync(join(b.work, "committed.txt"), `round ${i}\n`);
  await must(b.work, "add", "committed.txt");
  await must(b.work, "commit", "-q", "-m", "round");
});
