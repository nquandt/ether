import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer, request } from "node:http";
import { request as requestTls } from "node:https";
import { connect } from "node:net";
import type { AddressInfo, Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Duplex } from "node:stream";
import { after, test } from "node:test";

import { authority, Router } from "../src/router.ts";

const openssl = (() => {
  try {
    execFileSync("openssl", ["version"], { stdio: "pipe" });
    return false;
  } catch {
    return "no openssl here";
  }
})();
const dir = mkdtempSync(join(tmpdir(), "ether-names-"));
const hosts = join(dir, "hosts");
writeFileSync(hosts, "127.0.0.1 localhost\n");
const app = createServer((req, res) => res.end(`${req.method} ${req.url} ${req.headers.host} ${req.headers["x-forwarded-proto"]}`));
app.on("upgrade", (_q, s: Duplex) => {
  s.write("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\nhello");
  s.pipe(s);
});
const router = new Router({ dir: join(dir, "ca"), hosts, address: "127.0.0.1", http: 0, https: 0 });
after(() => {
  router.close();
  app.close();
  rmSync(dir, { recursive: true, force: true });
});

const NAME = "web.shop.ether.test";

test("a container has an HTTPS name with a certificate that verifies", { skip: openssl }, async () => {
  await new Promise<void>((ok) => app.listen(0, "127.0.0.1", ok));
  const seen: string[] = [];
  const reach = (container: string, port: number): Promise<Socket> =>
    new Promise((ok, fail) => {
      seen.push(`${container}:${port}`);
      if (container === "down") return fail(new Error("closed"));
      const s = connect({ port: (app.address() as AddressInfo).port, host: "127.0.0.1", allowHalfOpen: true }, () => ok(s));
    });
  await router.serve({ [NAME]: { container: "c1", port: 3000 }, "down.ether.test": { container: "down", port: 80 } }, reach);
  assert.match(readFileSync(hosts, "utf8"), /^127\.0\.0\.1 localhost\n# Ether[^\n]*\n127\.0\.0\.1 web\.shop\.ether\.test\n/);
  const ca = authority(join(dir, "ca"));
  const [http, https] = router.ports;
  const get = (name: string, tls = true, headers = {}): Promise<{ code: number; text: string }> =>
    new Promise((ok, fail) => {
      const to = { host: "127.0.0.1", path: "/a//b?q=%2F", agent: false as const, headers: { host: name, ...headers } };
      const r = (tls ? requestTls({ ...to, port: https, servername: name, ca }) : request({ ...to, port: http })) as ReturnType<typeof request>;
      r.on("response", (res) => {
        let t = "";
        res.on("data", (b: Buffer) => (t += b.toString()));
        res.on("end", () => ok({ code: res.statusCode!, text: t }));
      });
      r.on("upgrade", (_res, s, first) => {
        s.destroy();
        ok({ code: 101, text: first.toString() });
      });
      r.on("error", fail);
      r.end();
    });
  assert.deepEqual(await get(NAME), { code: 200, text: `GET /a//b?q=%2F ${NAME} https` });
  assert.deepEqual(await get(NAME, false), { code: 200, text: `GET /a//b?q=%2F ${NAME} http` });
  assert.equal((await get(NAME, true, { Connection: "Upgrade", Upgrade: "websocket" })).code, 101);
  assert.ok(seen.every((s) => s === "c1:3000"));
  const down = await get("down.ether.test");
  assert.equal(down.code, 502);
  assert.match(down.text, /does not listen at port 80.*ether\.port/);
  const other = await get("x.ether.test", false);
  assert.match(other.text, /no container has the name[^]*web\.shop/);
  await assert.rejects(get("x.ether.test"), "no certificate for a name that is not there");

  await router.serve({}, reach);
  assert.equal(readFileSync(hosts, "utf8"), "127.0.0.1 localhost\n");
});

test("the authority is good for no real site", { skip: openssl }, () => {
  const d = join(dir, "ca");
  authority(d);
  const at = (f: string): string => join(d, f);
  writeFileSync(at("req.cnf"), "[req]\ndistinguished_name=dn\nprompt=no\n[dn]\nO=x\n");
  const verify = (san: string): string => {
    writeFileSync(at("ext"), `subjectAltName=${san}\n`);
    execFileSync("openssl", ["req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-config", at("req.cnf"), "-keyout", at("k"), "-out", at("csr")], { stdio: "pipe" });
    execFileSync("openssl", ["x509", "-req", "-in", at("csr"), "-CA", at("ca.crt"), "-CAkey", at("ca.key"), "-set_serial", "7", "-extfile", at("ext"), "-out", at("crt")], { stdio: "pipe" });
    try {
      return execFileSync("openssl", ["verify", "-CAfile", at("ca.crt"), at("crt")], { stdio: "pipe" }).toString();
    } catch (e) {
      return String((e as { stderr: Buffer }).stderr) + String((e as { stdout: Buffer }).stdout);
    }
  };
  assert.match(verify("DNS:a.ether.test"), /OK/);
  assert.match(verify("DNS:github.com"), /permitted subtree violation/);
  assert.match(verify("IP:140.82.112.3"), /excluded subtree violation/);
});
