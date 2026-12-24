// The file of an ether_file_save call: the runner reads it from the sandbox,
// and refuses what is not a file of the run.

import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, truncateSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { after, test } from "node:test";

import type { Conn } from "../src/conn.ts";
import { Forward } from "../src/forward.ts";
import type { ModelCall, Up } from "../src/protocol.ts";
import { MAX_SAVED, SAVE, withFile } from "../src/saved.ts";

const work = mkdtempSync(join(tmpdir(), "ether-saved-"));
after(() => rmSync(work, { recursive: true, force: true }));
const put = (name: string, data: string | Buffer): string => {
  const p = join(work, name);
  mkdirSync(join(p, ".."), { recursive: true });
  writeFileSync(p, data);
  return p;
};

test("the call gets the bytes of the file, whatever the model wrote", async () => {
  const bytes = Buffer.from([0, 255, 10, 13]);
  const full = put("out/a.bin", bytes);
  for (const path of ["out/a.bin", full]) {
    const v = await withFile({ path, name: "A.bin", data: "bW9kZWw=", call: "x" }, work, "c1");
    assert.deepEqual(v, { path, name: "A.bin", data: bytes.toString("base64"), call: "c1" });
  }
  assert.deepEqual(await withFile({ path: "out/a.bin" }, work, "c2"), {
    path: "out/a.bin",
    name: null,
    data: bytes.toString("base64"),
    call: "c2",
  });
});

test("what is no file of the run is refused with a reason", async () => {
  put("empty.txt", "");
  put(".env", "TOKEN=x");
  put("server.pem", "-----BEGIN PRIVATE KEY-----");
  put("chain.pem", "-----BEGIN CERTIFICATE-----");
  mkdirSync(join(work, "folder"));
  const refused = async (args: unknown, why: RegExp): Promise<void> => {
    await assert.rejects(withFile(args as null, work, "c"), why);
  };
  await refused(null, /give the path/);
  await refused({ path: "" }, /give the path/);
  await refused({ path: "nothing.txt" }, /there is no file/);
  await refused({ path: "folder" }, /not a file|cannot be read/);
  await refused({ path: "empty.txt" }, /is empty/);
  await refused({ path: ".env" }, /can hold a secret/);
  await refused({ path: "server.pem" }, /can hold a secret/);
  await withFile({ path: "chain.pem" }, work, "c");
  // The home folder is there on each computer, and is not the work folder.
  await refused({ path: homedir() }, /not in the work folder/);
});

test("a link does not lead out of the work folder", async () => {
  // A folder link needs no rights on Windows ("junction").
  symlinkSync(resolve(import.meta.dirname, ".."), join(work, "link"), "junction");
  await assert.rejects(withFile({ path: "link/package.json" }, work, "c", [work]), /not in the work folder/);
});

test("a file over the limit is refused, and one at the limit goes", async () => {
  const p = put("large.bin", "x");
  truncateSync(p, MAX_SAVED);
  const v = (await withFile({ path: p }, work, "c")) as { data: string };
  assert.equal(Buffer.from(v.data, "base64").length, MAX_SAVED);
  truncateSync(p, MAX_SAVED + 1);
  await assert.rejects(withFile({ path: p }, work, "c"), /too large: at most 10 MB/);
});

test("the tool call goes to the node with the bytes, and a refusal does not", async () => {
  put("page.html", "<p>Hi");
  const live: Up[] = [];
  const conn = {
    whenReady: () => Promise.resolve(),
    sendLive(f: ModelCall) {
      live.push(f);
      queueMicrotask(() => {
        fwd.onDown({ type: "model_head", call: f.call, status: 200, content_type: "text/plain" });
        fwd.onDown({ type: "model_body", call: f.call, data: Buffer.from("saved").toString("base64") });
        fwd.onDown({ type: "model_end", call: f.call, error: null });
      });
      return true;
    },
  };
  const fwd: Forward = new Forward(conn as unknown as Conn);
  fwd.setTools([{ name: SAVE, description: "Save.", parameters: { type: "object" }, route: SAVE }], work);
  await fwd.listen();
  try {
    const call = async (args: object): Promise<unknown> => {
      const r = await fetch(`${fwd.url}/tool/${SAVE}`, { method: "POST", body: JSON.stringify({ id: "t1", args }) });
      return r.json();
    };
    assert.deepEqual(await call({ path: "page.html" }), { text: "saved", is_error: false });
    const f = live[0] as ModelCall;
    assert.equal(f.path, "ether/ether_file_save");
    const sent = JSON.parse(Buffer.from(f.body, "base64").toString("utf8")) as { data: string; call: string };
    assert.equal(Buffer.from(sent.data, "base64").toString("utf8"), "<p>Hi");
    assert.match(sent.call, /^[0-9a-f-]{36}$/);
    assert.deepEqual(await call({ path: "none" }), { text: "there is no file none", is_error: true });
    assert.equal(live.length, 1);
  } finally {
    fwd.close();
  }
});
