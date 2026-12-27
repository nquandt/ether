import assert from "node:assert/strict";
import { createServer as createTcp, connect, type AddressInfo, type Server } from "node:net";
import { test } from "node:test";
import { gate } from "../src/gate.ts";

const listen = async (s: Server): Promise<number> => {
  await new Promise<void>((ok) => s.listen(0, "127.0.0.1", ok));
  return (s.address() as AddressInfo).port;
};

/** Sends an upgrade in two parts, then closes its own direction; gives the answer. */
const upgrade = async (port: number, parts: [string, string]): Promise<string> => {
  const s = connect({ port, host: "127.0.0.1", allowHalfOpen: true });
  s.write(`POST /exec/e1/start HTTP/1.1\r\nHost: docker\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n${parts[0]}`);
  await new Promise((ok) => setImmediate(ok));
  s.end(parts[1]);
  let t = "";
  for await (const b of s) t += (b as Buffer).toString();
  return t;
};

test("an upgrade keeps its body and the bytes after it", async () => {
  // The other end shows the raw bytes that it gets.
  const end = createTcp({ allowHalfOpen: true }, (s) => {
    let t = "";
    let open = false;
    s.on("data", (b: Buffer) => {
      t += b.toString();
      if (!open && t.includes("\r\n\r\n")) {
        open = true;
        s.write("HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n");
      }
    });
    s.on("end", () => s.end(`${/content-length: \d+/i.exec(t)?.[0].toLowerCase()} ${t.slice(t.indexOf("\r\n\r\n") + 4)}`));
  });
  const to = await listen(end);
  const g = gate({
    connect: () => new Promise((ok) => { const s = connect({ port: to, host: "127.0.0.1", allowHalfOpen: true }, () => ok(s)); }),
    look: async () => undefined,
  });
  const port = await listen(g);
  const chunked = "Transfer-Encoding: chunked\r\n\r\n";
  const cases: [string, string, string][] = [
    ["Content-Length: 2\r\n\r\n{}AF", "TER", "content-length: 2 {}AFTER"],
    ["Content-Length: 2\r\n\r\n", "{}AFTER", "content-length: 2 {}AFTER"],
    [`${chunked}2\r`, "\n{}\r\n0\r\n\r\nAFTER", "content-length: 2 {}AFTER"],
    [`${chunked}0\r\n\r\n`, "AFTER", "content-length: 0 AFTER"],
    ["\r\n", "AFTER", "content-length: 0 AFTER"],
  ];
  try {
    for (const [a, b, want] of cases) assert.equal((await upgrade(port, [a, b])).split("\r\n\r\n")[1], want, JSON.stringify(a));
    // Newer Node closes such a request itself, with no answer.
    assert.match(await upgrade(port, ["Content-Length: 9\r\n\r\n{}", ""]), /^(HTTP\/1\.1 400 |$)/);
    assert.match(await upgrade(port, ["Content-Length: 99999999999\r\n\r\n", ""]), /^(HTTP\/1\.1 413 |$)/);
  } finally {
    g.close();
    end.close();
  }
});
