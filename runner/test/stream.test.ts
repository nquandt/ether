import assert from "node:assert/strict";
import { createHash, randomBytes } from "node:crypto";
import { once } from "node:events";
import { createServer } from "node:http";
import type { AddressInfo, Socket } from "node:net";
import { after, test } from "node:test";
import { pipeline } from "node:stream/promises";

import { accept, dial, frame, Refused, WsStream } from "../src/stream.ts";

const seen: { path?: string; host?: string; auth?: string }[] = [];
const takers: ((s: WsStream) => void)[] = [];
const server = createServer((_req, res) => {
  res.writeHead(409, { "content-type": "text/plain" });
  res.end("no services here\n");
});
server.on("upgrade", (req, sock, first) => {
  if (req.url === "/no") return void sock.end("HTTP/1.1 409 Conflict\r\nContent-Length: 17\r\n\r\nno services here\n");
  seen.push({ path: req.url, host: req.headers.host, auth: req.headers.authorization });
  const key = accept(req.headers["sec-websocket-key"] as string);
  sock.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${key}\r\n\r\n`);
  takers.shift()?.(new WsStream(sock as Socket, first, false));
});
server.listen(0, "127.0.0.1");
await once(server, "listening");
const url = `ws://127.0.0.1:${(server.address() as AddressInfo).port}`;
after(() => void server.close());

async function pair(way = { url, proxy: null as string | null, token: null as string | null }): Promise<[WsStream, WsStream]> {
  const other = new Promise<WsStream>((ok) => takers.push(ok));
  return [await dial(way, "/x"), await other];
}

test("the accept value is the one of RFC 6455", () => {
  assert.equal(accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
});

test("large data arrives whole in both directions, and each side ends its half", async () => {
  const [a, b] = await pair();
  const data = randomBytes(5_000_001);
  const sum = async (s: WsStream): Promise<string> => {
    const h = createHash("sha256");
    // Not `for await`: it closes a stream at its end.
    s.on("data", (c: Buffer) => h.update(c));
    await once(s, "end");
    return h.digest("hex");
  };
  const got = Promise.all([sum(a), sum(b)]);
  await Promise.all([a, b].map((s) => pipeline(async function* () {
    for (let i = 0; i < data.length; i += 100_003) yield data.subarray(i, i + 100_003);
  }, s, { end: true })));
  const want = createHash("sha256").update(data).digest("hex");
  assert.deepEqual(await got, [want, want]);
});

test("one side can still answer after the other has ended its half", async () => {
  const [a, b] = await pair();
  const all = async (s: WsStream): Promise<string> => {
    let text = "";
    s.on("data", (c: Buffer) => (text += c.toString()));
    await once(s, "end");
    return text;
  };
  a.end("question");
  assert.equal(await all(b), "question");
  b.end("answer");
  assert.equal(await all(a), "answer");
});

test("a reader that waits makes the writer wait", async () => {
  const [a, b] = await pair();
  b.pause();
  const part = Buffer.alloc(1 << 20);
  let sent = 0;
  // Far more than the buffers of two sockets hold. Each write waits for a
  // turn of the loop, so the reader could take it.
  for (; sent < 256; sent++) {
    if (a.write(part)) continue;
    const free = await Promise.race([once(a, "drain").then(() => true), new Promise((ok) => setTimeout(() => ok(false), 300))]);
    if (!free) break;
  }
  assert.ok(sent < 256, `sent ${sent} MiB with no reader`);
  a.destroy();
  b.on("error", () => {});
  b.resume();
});

test("what came before a cut goes to a slow reader first", async () => {
  const [a, b] = await pair();
  b.on("error", () => {});
  const raw = (b as unknown as { sock: Socket }).sock;
  const part = Buffer.alloc(60_000, 66);
  raw.end(Buffer.concat(Array.from({ length: 5 }, () => frame(2, part, false))));
  await once((a as unknown as { sock: Socket }).sock, "data");
  let n = 0;
  a.on("data", (c: Buffer) => {
    n += c.length;
    a.pause();
    setTimeout(() => a.resume(), 5);
  });
  const [e] = await once(a, "error");
  assert.match(String(e), /cut/);
  assert.equal(n, 300_000);
});

test("a cut connection is an error, not an end", async () => {
  const [a, b] = await pair();
  b.destroy();
  a.resume();
  const [e] = await once(a, "error");
  assert.match(String(e), /cut/);
});

test("a frame in pieces and a ping between two are read", async () => {
  const [a, b] = await pair();
  const raw = (b as unknown as { sock: Socket }).sock;
  const bytes = Buffer.concat([frame(2, Buffer.from("one"), false), frame(9, Buffer.from("p"), false), frame(2, Buffer.alloc(70_000, 65), false), frame(1, Buffer.from("end"), false)]);
  for (const cut of [1, 4, 6, 9, 12]) raw.write(bytes.subarray(cut === 1 ? 0 : [1, 4, 6, 9][[4, 6, 9, 12].indexOf(cut)], cut));
  raw.write(bytes.subarray(12));
  let n = 0;
  let head = "";
  for await (const c of a) {
    if (!head) head = String(c).slice(0, 3);
    n += (c as Buffer).length;
  }
  assert.equal(head, "one");
  assert.equal(n, 70_003);
});

test("through a proxy the Host is the node's, and a refusal has its text", async () => {
  const [a, b] = await pair({ url: "ws://node.test:8090", proxy: url.replace("ws:", "http:"), token: "t" });
  assert.deepEqual(seen.at(-1), { path: "/x", host: "node.test:8090", auth: "Bearer t" });
  a.destroy();
  b.on("error", () => {});
  await assert.rejects(dial({ url, proxy: null, token: null }, "/no"), (e) => e instanceof Refused && e.status === 409 && /no services here/.test(e.message));
});
