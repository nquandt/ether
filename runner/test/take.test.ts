// A parent takes the change of a helper (docs/design/helpers.md): what the
// helper changed itself, and the merge into the files of the parent.

import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";

import type { Manifest } from "../src/manifest.ts";
import type { TakeRepo } from "../src/protocol.ts";
import { take } from "../src/take.ts";
import { change } from "../src/workspace.ts";
import { box, must, origin, Store, temp } from "./step-store.ts";
import type { Box } from "./step-store.ts";

function put(work: string, path: string, data: string | Buffer): void {
  mkdirSync(dirname(join(work, path)), { recursive: true });
  writeFileSync(join(work, path), data);
}
const read = (work: string, path: string): string => readFileSync(join(work, path), "utf8");
const LINES = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";

/** A clone, and its commit. */
async function clone(from: string): Promise<{ dir: string; start: string }> {
  const dir = join(temp("clone-"), "w");
  await must(temp(), "clone", "-q", from, dir);
  return { dir, start: await must(dir, "rev-parse", "HEAD") };
}

async function patch(dir: string, start: string): Promise<Buffer> {
  return (await change(dir, join(temp(), "index"), { base: start, start })).patch;
}

/** The change of a helper in one folder of `work`: `before` and `after` as patches. */
class Taking {
  readonly pieces = new Map<string, Buffer>();
  readonly change: TakeRepo[] = [];
  add(folder: string, start: string, before: Buffer, after: Buffer): this {
    const ref = (b: Buffer): string[] => {
      const r = `p${this.pieces.size}`;
      this.pieces.set(r, b);
      return b.length ? [r] : [];
    };
    this.change.push({ folder, start, before: ref(before), after: ref(after) });
    return this;
  }
  into(work: string, folders: string[]): Promise<{ text: string; is_error: boolean }> {
    const repos = folders.map((folder) => ({ folder, dir: join(work, folder), base: "main" }));
    const fetch = (refs: string[]): Promise<Buffer> => Promise.resolve(Buffer.concat(refs.map((r) => this.pieces.get(r)!)));
    return take(work, repos, this.change, join(temp(), "index"), fetch);
  }
}

/** A parent and a helper that started with the parent's change. */
async function pair(): Promise<{ from: string; parent: string; helper: string; start: string; before: Buffer }> {
  const from = await origin((d) => writeFileSync(join(d, "lines.txt"), LINES));
  const [p, h] = [await clone(from), await clone(from)];
  for (const c of [p, h]) {
    put(c.dir, "README.md", "hello\nthe parent\n");
    put(c.dir, "plan.txt", "the plan\n");
  }
  return { from, parent: p.dir, helper: h.dir, start: p.start, before: await patch(h.dir, h.start) };
}

test("the helper's own change goes in, with its commits as content, and the parent's work stays", async () => {
  const { parent, helper, start, before } = await pair();
  put(helper, "lines.txt", LINES.replace("2\n", "two\n"));
  await must(helper, "add", "-A");
  await must(helper, "commit", "-q", "-m", "A commit of the helper");
  put(helper, "new/data.bin", Buffer.from([0, 255, 1]));
  rmSync(join(helper, "plan.txt"));
  put(helper, "local/x", "ignored\n");
  put(helper, ".env", "TOKEN=x\n");
  // The parent went on in the same file, and staged a part.
  put(parent, "lines.txt", LINES.replace("9\n", "nine\n"));
  put(parent, "README.md", "hello\nthe parent, later\n");
  put(parent, ".env", "OWN=1\n");
  await must(parent, "add", "README.md");
  const head = await must(parent, "rev-parse", "HEAD");
  const staged = await must(parent, "diff", "--cached");

  const t = new Taking().add("", start, before, await patch(helper, start));
  const got = await t.into(parent, [""]);
  assert.equal(got.is_error, false, got.text);
  assert.match(got.text, /- lines\.txt \+1 -1\n- new\/data\.bin \(binary\)\n- plan\.txt \+0 -1/);
  assert.equal(read(parent, "lines.txt"), LINES.replace("2\n", "two\n").replace("9\n", "nine\n"));
  assert.deepEqual(readFileSync(join(parent, "new/data.bin")), Buffer.from([0, 255, 1]));
  assert.ok(!existsSync(join(parent, "plan.txt")));
  assert.equal(read(parent, "README.md"), "hello\nthe parent, later\n");
  assert.equal(read(parent, ".env"), "OWN=1\n");
  assert.ok(!existsSync(join(parent, "local/x")));
  assert.equal(await must(parent, "rev-parse", "HEAD"), head);
  assert.equal(await must(parent, "diff", "--cached"), staged);

  // Twice: it has it all.
  const again = await t.into(parent, [""]);
  assert.deepEqual([again.is_error, /already/.test(again.text)], [false, true], again.text);
  // More work of the helper: only the new part comes.
  put(helper, "more.txt", "more\n");
  const more = await new Taking().add("", start, before, await patch(helper, start)).into(parent, [""]);
  assert.match(more.text, /:\n- more\.txt \+1 -0\n\n/);
});

test("a conflict changes nothing in any repository, and names the files", async () => {
  const { from, parent, helper, start, before } = await pair();
  const work = dirname(parent);
  const second = await clone(from);
  await must(work, "clone", "-q", from, "two");
  put(second.dir, "fits.txt", "fits\n");
  put(helper, "lines.txt", LINES.replace("5\n", "helper\n"));
  put(helper, "other.txt", "other\n");
  put(parent, "lines.txt", LINES.replace("5\n", "parent\n"));
  const before2 = await must(parent, "status", "--porcelain");
  const t = new Taking()
    .add("two", second.start, Buffer.alloc(0), await patch(second.dir, second.start))
    .add("w", start, before, await patch(helper, start));
  const got = await t.into(work, ["two", "w"]);
  assert.equal(got.is_error, true);
  assert.match(got.text, /Nothing was taken/);
  assert.match(got.text, /in these files:\n- w\/lines\.txt\n\n/);
  assert.equal(read(parent, "lines.txt"), LINES.replace("5\n", "parent\n"));
  assert.equal(await must(parent, "status", "--porcelain"), before2);
  assert.ok(!existsSync(join(work, "two/fits.txt")));
  const kept = read(work, ".ether/keep/helper-change-w.patch");
  assert.ok(kept.includes("+helper") && kept.includes("other.txt") && !kept.includes("the plan"), kept);

  // The parent makes room: both go in.
  put(parent, "lines.txt", LINES);
  const now = await t.into(work, ["two", "w"]);
  assert.equal(now.is_error, false, now.text);
  assert.match(now.text, /- two\/fits\.txt \+1 -0\n- w\/lines\.txt \+1 -1\n- w\/other\.txt \+1 -0/);
});

test("an ignored or untracked file of the parent is never written over", async () => {
  const { parent, helper, start, before } = await pair();
  put(helper, "local/data", "helper\n");
  await must(helper, "add", "-f", "local/data");
  put(helper, "free.txt", "helper\n");
  put(helper, "place/file", "helper\n");
  put(parent, "local/data", "parent\n");
  put(parent, "free.txt", "parent\n");
  const t = new Taking().add("", start, before, await patch(helper, start));
  const got = await t.into(parent, [""]);
  assert.equal(got.is_error, true, got.text);
  assert.match(got.text, /- free\.txt\n- local\/data\n/);
  assert.deepEqual([read(parent, "local/data"), read(parent, "free.txt")], ["parent\n", "parent\n"]);

  // An ignored file where the helper has a folder, and the other way around.
  put(parent, "local/data", "helper\n");
  put(parent, "free.txt", "helper\n");
  put(parent, ".git/info/exclude", "/place\n");
  put(parent, "place", "a file\n");
  const place = await t.into(parent, [""]);
  assert.equal(place.is_error, true, place.text);
  assert.match(place.text, /in these files:\n- place\n/);
  assert.equal(read(parent, "place"), "a file\n");
  rmSync(join(helper, "place"), { recursive: true });
  put(helper, "place", "helper\n");
  rmSync(join(parent, "place"));
  put(parent, "place/mine", "parent\n");
  const folder = await new Taking().add("", start, before, await patch(helper, start)).into(parent, [""]);
  assert.equal(folder.is_error, true, folder.text);
  assert.match(folder.text, /- place\n/);
  assert.equal(read(parent, "place/mine"), "parent\n");
});

test("a helper from a newer base: only its own change comes, and no ref moves", async () => {
  const from = await origin((d) => writeFileSync(join(d, "lines.txt"), LINES));
  const parent = await clone(from);
  put(from, "upstream.txt", "new on the base\n");
  await must(from, "add", "-A");
  await must(from, "commit", "-q", "-m", "second");
  const helper = await clone(from);
  assert.notEqual(helper.start, parent.start);
  put(helper.dir, "lines.txt", LINES.replace("1\n", "one\n"));
  const refs = await must(parent.dir, "for-each-ref");
  const t = new Taking().add("", helper.start, Buffer.alloc(0), await patch(helper.dir, helper.start));
  const got = await t.into(parent.dir, [""]);
  assert.match(got.text, /:\n- lines\.txt \+1 -1\n\n/);
  assert.ok(!existsSync(join(parent.dir, "upstream.txt")));
  assert.equal(await must(parent.dir, "for-each-ref"), refs);

  const gone = await new Taking().add("", "0".repeat(39) + "1", Buffer.alloc(0), Buffer.alloc(0)).into(parent.dir, [""]);
  assert.deepEqual([gone.is_error, /not in this clone/.test(gone.text)], [true, true], gone.text);
  const same = await patch(helper.dir, helper.start);
  const nothing = await new Taking().add("", helper.start, same, same).into(parent.dir, [""]);
  assert.deepEqual([nothing.is_error, /changed no file/.test(nothing.text)], [false, true], nothing.text);
  const none = await new Taking().add("api", helper.start, Buffer.alloc(0), Buffer.alloc(0)).into(parent.dir, [""]);
  assert.match(none.text, /folder api is not there/);
});

test("a repository that the helper cloned inside of its own does not come along", async () => {
  const { from, parent, helper, start, before } = await pair();
  await must(helper, "clone", "-q", from, "inner");
  put(helper, "a.txt", "a\n");
  const got = await new Taking().add("", start, before, await patch(helper, start)).into(parent, [""]);
  assert.match(got.text, /:\n- a\.txt \+1 -0\n\n/);
  assert.ok(!existsSync(join(parent, "inner")));
});

/** What the helper in `b` changed itself, after a step. */
async function own(b: Box): Promise<{ refs: string[]; own: string | undefined }> {
  const s = await b.step();
  return { refs: s.refs, own: await b.files.own("", s.change) };
}

test("a helper keeps what it started with, over its steps and in a new sandbox", async () => {
  const from = await origin();
  const store = new Store();
  // The parent's step, and what the node makes of it for the helper.
  const p = await box(store, from);
  put(p.work, "plan.txt", "the plan\n");
  const m = store.read((await p.step()).refs);
  const patch = m.repos[0].patch!;
  const start = (given: Manifest["repos"][number]["given"]): string[] => {
    const data = Buffer.from(JSON.stringify({ ...m, repos: [{ ...m.repos[0], given }] }));
    const ref = `m${store.pieces.size}`;
    store.pieces.set(ref, { data, sealed: false });
    return [ref];
  };

  const a = await box(store, from, start(patch), { helper: true });
  assert.equal((await own(a)).own, "");
  put(a.work, "mine.txt", "one\ntwo\n");
  put(a.work, ".env", "TOKEN=x\n");
  put(a.work, "local/x", "ignored\n");
  const one = await own(a);
  assert.equal(one.own, "2\t0\tmine.txt\n");
  assert.deepEqual(store.read(one.refs).repos[0].given, patch);
  // The node keeps what the newest manifest names, and nothing else.
  store.keepOnly(one.refs);
  const b = await box(store, from, one.refs, { helper: true });
  assert.equal(b.told, "");
  put(b.work, "plan.txt", "the plan\nmore\n");
  assert.equal((await own(b)).own, "2\t0\tmine.txt\n1\t0\tplan.txt\n");

  // Not known: the manifest is of a runner that did not keep it, or the change did not come back.
  const old = await own(await box(store, from, start(undefined), { helper: true }));
  assert.equal(old.own, undefined);
  assert.ok(!("given" in store.read(old.refs).repos[0]));
  store.pieces.delete(patch.pieces[0].ref);
  assert.equal((await own(await box(store, from, start(patch), { helper: true }))).own, undefined);

  // With no change of the parent, and for a run that is no helper.
  const plain = await box(store, from, null, { helper: true });
  put(plain.work, "x.txt", "x\n");
  const first = await own(plain);
  assert.equal(first.own, "1\t0\tx.txt\n");
  assert.equal(store.read(first.refs).repos[0].given, null);
  const run = await own(await box(store, from));
  assert.equal(run.own, undefined);
  assert.ok(!("given" in store.read(run.refs).repos[0]));
});
