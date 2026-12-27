// HTTPS names for the web ports of the containers, in the sandbox only:
// `https://<service>.<project>.ether.test`. The names are in the hosts
// file, so each program finds them. The router takes TLS and sends plain
// HTTP to the container, as the edge of a deployment does.
//
// It listens at 127.0.0.2: a container can still publish 80 or 443 at
// `localhost`. Its certificates come from an authority that this sandbox
// makes for itself. The tools here trust it, and its name constraints permit
// no other name than these: it is of no use for a real site, also for one
// who reads its key.

import { execFile, execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer, request } from "node:http";
import type { IncomingMessage, RequestListener, ServerResponse } from "node:http";
import { createServer as createTls } from "node:https";
import type { Server } from "node:net";
import { join as pathJoin } from "node:path";
import type { Duplex } from "node:stream";
import { createSecureContext } from "node:tls";
import type { SecureContext } from "node:tls";
import { promisify } from "node:util";

import type { Ports } from "../../services/src/broker.ts";
import { SUFFIX } from "./names.ts";
import { join } from "./stream.ts";

const run = promisify(execFile);
const HOP = new Set(["connection", "keep-alive", "proxy-connection", "te", "trailer", "transfer-encoding", "upgrade", "x-forwarded-proto", "x-forwarded-host"]);
const BEGIN = "# Ether: the names of the containers";
const END = "# Ether: end";

/** Makes the authority in `dir`, if it is not there; its certificate (PEM). */
export function authority(dir: string): string {
  const crt = pathJoin(dir, "ca.crt");
  if (existsSync(crt)) return readFileSync(crt, "utf8");
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const conf = pathJoin(dir, "ca.cnf");
  const all = "0.0.0.0/0.0.0.0, excluded;IP:0:0:0:0:0:0:0:0/0:0:0:0:0:0:0:0";
  writeFileSync(
    conf,
    `[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=Ether sandbox names\n[ext]\nbasicConstraints=critical,CA:true,pathlen:0\nkeyUsage=critical,keyCertSign\nsubjectKeyIdentifier=hash\nnameConstraints=critical, permitted;DNS:${SUFFIX}, excluded;IP:${all}\n`,
  );
  execFileSync("openssl", ["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-sha256", "-days", "3650", "-config", conf, "-keyout", pathJoin(dir, "ca.key"), "-out", `${crt}.new`], { stdio: "pipe" });
  chmodSync(pathJoin(dir, "ca.key"), 0o600);
  // Last: a certificate that is there has its key.
  writeFileSync(crt, readFileSync(`${crt}.new`));
  return readFileSync(crt, "utf8");
}

export interface RouterOptions {
  /** The folder of the authority. */
  dir: string;
  hosts?: string;
  address?: string;
  http?: number;
  https?: number;
}

export type Reach = (container: string, port: number) => Promise<Duplex>;

export class Router {
  private readonly o: Required<RouterOptions>;
  private names: Ports["names"] = {};
  private reach: Reach | null = null;
  private servers: Server[] = [];
  private readonly certs = new Map<string, Promise<SecureContext>>();

  constructor(o: RouterOptions) {
    this.o = { hosts: "/etc/hosts", address: "127.0.0.2", http: 80, https: 443, ...o };
  }

  /** The names from now on. The first ones start the listeners. */
  async serve(names: Ports["names"], reach: Reach): Promise<void> {
    this.names = names;
    this.reach = reach;
    if (!this.servers.length && Object.keys(names).length) await this.start();
    this.hosts();
  }

  close(): void {
    for (const s of this.servers) s.close();
  }

  /** The ports that it listens at: HTTP, HTTPS. */
  get ports(): number[] {
    return this.servers.map((s) => (s.address() as { port: number }).port);
  }

  private hosts(): void {
    const was = existsSync(this.o.hosts) ? readFileSync(this.o.hosts, "utf8") : "";
    const a = was.indexOf(BEGIN);
    const z = was.indexOf(END);
    const rest = a >= 0 && z > a ? was.slice(0, a) + was.slice(z + END.length + 1) : was;
    const mine = Object.keys(this.names).map((n) => `${this.o.address} ${n}\n`).join("");
    const now = mine ? `${rest}${rest && !rest.endsWith("\n") ? "\n" : ""}${BEGIN}\n${mine}${END}\n` : rest;
    if (now !== was) writeFileSync(this.o.hosts, now);
  }

  private async start(): Promise<void> {
    authority(this.o.dir);
    const on = (tls: boolean): RequestListener => (req, res) => void this.forward(req, res, tls);
    const plain = createServer(on(false));
    const secure = createTls({ SNICallback: (n, done) => void this.cert(n.toLowerCase()).then((c) => done(null, c), (e: Error) => done(e)) }, on(true));
    plain.on("upgrade", (q, s, h) => void this.upgrade(q, s, h, false));
    secure.on("upgrade", (q, s, h) => void this.upgrade(q, s, h, true));
    const up: Server[] = [];
    try {
      for (const [s, port] of [[plain, this.o.http], [secure, this.o.https]] as const) {
        s.requestTimeout = 0;
        await new Promise<void>((ok, fail) => {
          s.once("error", fail);
          s.listen(port, this.o.address, ok);
        });
        up.push(s);
      }
    } catch (e) {
      for (const s of up) s.close();
      throw e;
    }
    this.servers = up;
  }

  /** The certificate of one name, for as long as this runs. */
  private cert(name: string): Promise<SecureContext> {
    if (!this.names[name]) return Promise.reject(new Error(`no container has the name ${name}`));
    const had = this.certs.get(name);
    if (had) return had;
    const c = (async () => {
      const d = mkdtempSync(pathJoin(this.o.dir, "leaf-"));
      try {
        const at = (f: string): string => pathJoin(d, f);
        writeFileSync(at("req.cnf"), `[req]\ndistinguished_name=dn\nprompt=no\n[dn]\nO=Ether\n`);
        writeFileSync(at("ext"), `subjectAltName=critical,DNS:${name}\nbasicConstraints=critical,CA:false\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nauthorityKeyIdentifier=keyid\n`);
        await run("openssl", ["req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-config", at("req.cnf"), "-keyout", at("key"), "-out", at("csr")]);
        await run("openssl", ["x509", "-req", "-sha256", "-days", "365", "-in", at("csr"), "-CA", pathJoin(this.o.dir, "ca.crt"), "-CAkey", pathJoin(this.o.dir, "ca.key"), "-set_serial", `0x${Date.now().toString(16)}${process.hrtime()[1].toString(16)}`, "-extfile", at("ext"), "-out", at("crt")]);
        return createSecureContext({ key: readFileSync(at("key")), cert: readFileSync(at("crt")) });
      } finally {
        rmSync(d, { recursive: true, force: true });
      }
    })();
    this.certs.set(name, c);
    c.catch(() => this.certs.delete(name));
    return c;
  }

  private async open(req: IncomingMessage, tls: boolean, more: string[]): Promise<ReturnType<typeof request>> {
    const host = (req.headers.host ?? "").toLowerCase();
    const to = this.names[host.replace(/:\d+$/, "")];
    if (!to || !this.reach) throw new Error(`no container has the name ${host}. The names:\n${Object.keys(this.names).join("\n")}`);
    const s = await this.reach(to.container, to.port).catch(() => {
      throw new Error(`the container of ${host} does not listen at port ${to.port}. Set its web port with the label ether.port`);
    });
    const headers: string[] = [];
    for (let i = 0; i < req.rawHeaders.length; i += 2) if (!HOP.has(req.rawHeaders[i].toLowerCase())) headers.push(req.rawHeaders[i], req.rawHeaders[i + 1]);
    headers.push("X-Forwarded-Proto", tls ? "https" : "http", "X-Forwarded-Host", host, ...more);
    return request({ method: req.method, path: req.url, headers: headers as never, createConnection: () => s as never });
  }

  private async forward(req: IncomingMessage, res: ServerResponse, tls: boolean): Promise<void> {
    const bad = (e: Error): void => {
      req.resume();
      if (res.headersSent) return void res.destroy();
      res.writeHead(502, { "Content-Type": "text/plain; charset=utf-8" });
      res.end(`Ether: ${e.message}\n`);
    };
    try {
      const up = await this.open(req, tls, ["Connection", "close", ...(req.headers["transfer-encoding"] ? ["Transfer-Encoding", "chunked"] : [])]);
      up.on("error", bad);
      up.on("response", (r) => {
        const h: string[] = [];
        for (let i = 0; i < r.rawHeaders.length; i += 2) if (!HOP.has(r.rawHeaders[i].toLowerCase())) h.push(r.rawHeaders[i], r.rawHeaders[i + 1]);
        res.writeHead(r.statusCode ?? 502, r.statusMessage, h);
        // An event stream shows its start at once.
        res.flushHeaders();
        r.on("error", () => res.destroy());
        r.pipe(res);
      });
      res.on("close", () => up.destroy());
      req.pipe(up);
    } catch (e) {
      bad(e as Error);
    }
  }

  private async upgrade(req: IncomingMessage, sock: Duplex, head: Buffer, tls: boolean): Promise<void> {
    sock.on("error", () => sock.destroy());
    const bad = (e: Error): void => void sock.end(`HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Type: text/plain\r\n\r\nEther: ${e.message}\n`);
    const write = (r: IncomingMessage): void => {
      let t = `HTTP/1.1 ${r.statusCode} ${r.statusMessage}\r\n`;
      for (let i = 0; i < r.rawHeaders.length; i += 2) t += `${r.rawHeaders[i]}: ${r.rawHeaders[i + 1]}\r\n`;
      sock.write(`${t}\r\n`);
    };
    try {
      const up = await this.open(req, tls, ["Connection", "Upgrade", "Upgrade", String(req.headers.upgrade)]);
      up.on("error", bad);
      up.on("upgrade", (r, s, first) => {
        up.off("error", bad);
        write(r);
        if (first.length) s.unshift(first);
        if (head.length) sock.unshift(head);
        join(sock, s);
      });
      up.on("response", (r) => {
        r.resume();
        bad(new Error(`the container refused the upgrade (${r.statusCode})`));
      });
      up.end();
    } catch (e) {
      bad(e as Error);
    }
  }
}
