// A gate for the Docker API: an HTTP proxy that looks at each request before
// it goes on. The sandbox's Docker socket (docker.ts) and the broker in the
// services VM (services/src/broker.ts) are both one.
//
// - Each request is read by the parser here and written anew for the engine,
//   on a connection of its own. So the engine sees exactly the request that
//   was looked at, and nothing can follow it on that connection.
// - An attach, an exec and a build change the connection into a byte stream
//   (`Upgrade`). The two are joined only after the engine said yes, and only
//   for a request that `look` permits: after a no, the rest of the client's
//   bytes would be read as new requests.

import { createServer, request } from "node:http";
import type { ClientRequest, IncomingMessage, Server, ServerResponse } from "node:http";
import type { Duplex } from "node:stream";

import { join } from "./stream.ts";

/** The largest JSON body. */
const JSON_MAX = 4 * 1024 * 1024;
/** Headers of one connection; the gate writes its own. */
const HOP = new Set(["connection", "keep-alive", "proxy-connection", "te", "trailer", "transfer-encoding", "upgrade", "expect"]);

/** The answer in place of the engine's. The Docker client shows its text. */
export class Refusal extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** A request that waits at the gate. */
export interface Ask {
  method: string;
  /** Decoded, with no version: `/containers/create`. */
  path: string;
  query: URLSearchParams;
  /** The protocol that the client wants the connection to change to. */
  upgrade: string | null;
  /** Each `Content-Type` of the request, as one text. */
  type: string;
  /** Reads the JSON body, once. No body: null. */
  json(): Promise<Record<string, unknown> | null>;
  /** The request's bytes, for a gate that answers it by itself. */
  body: NodeJS.ReadableStream;
}

/**
 * What goes on: the request as it is, or with another JSON body. Or the
 * gate's own answer: JSON, or for an upgrade the stream to join.
 */
export type Verdict =
  | {
      json: unknown;
      /** Changes the engine's JSON answer, when it said yes. */
      reply?: (answer: Record<string, unknown>) => void;
    }
  | { answer: unknown }
  | { stream: Duplex }
  | undefined;

export interface GateOptions {
  /** A new connection to the engine, or to the next gate. */
  connect: () => Promise<Duplex>;
  /** Throws a `Refusal` to stop the request. */
  look: (ask: Ask) => Promise<Verdict>;
  /** Once the engine took the request, before the client hears of it. May throw a `Refusal` too. */
  after?: (ask: Ask, status: number) => Promise<void>;
  /** After a joined stream ended. */
  closed?: (ask: Ask) => void;
}

/** The path as the engine reads it, with no version. A path that two readers could read in two ways is refused. */
export function pathOf(url: string): { path: string; query: URLSearchParams } {
  const at = url.indexOf("?");
  const raw = at < 0 ? url : url.slice(0, at);
  let path: string;
  try {
    path = decodeURIComponent(raw);
  } catch {
    throw new Refusal(400, "the path is not valid");
  }
  // A name of an image can have an encoded slash: it reads the same.
  if (!path.startsWith("/") || /[\\\0#?%]|\/\/|\/\.{1,2}(\/|$)/.test(path)) throw new Refusal(400, "the path is not valid");
  return { path: path.replace(/^\/v\d+\.\d+(?=\/)/, ""), query: new URLSearchParams(at < 0 ? "" : url.slice(at + 1)) };
}

/** The JSON of a request, read whole. */
export async function readJson(from: AsyncIterable<Buffer>, max = JSON_MAX): Promise<Record<string, unknown> | null> {
  const parts: Buffer[] = [];
  let n = 0;
  for await (const b of from) {
    n += b.length;
    if (n > max) throw new Refusal(413, "the request is too large");
    parts.push(b);
  }
  const text = Buffer.concat(parts).toString("utf8").trim();
  if (!text) return null;
  let v: unknown;
  try {
    v = JSON.parse(text);
  } catch {
    throw new Refusal(400, "the body is not JSON");
  }
  if (v === null) return null;
  if (typeof v !== "object" || Array.isArray(v)) throw new Refusal(400, "the body is not a JSON object");
  return v as Record<string, unknown>;
}

/** Each value of the header `name`: a later one counts for some reader. */
function every(m: IncomingMessage, name: string): string {
  return m.rawHeaders.filter((_, i) => i % 2 === 1 && m.rawHeaders[i - 1].toLowerCase() === name).join(", ");
}

/** The headers that go on, in their order. */
function pass(m: IncomingMessage, without: string[] = []): string[] {
  const named = String(m.headers.connection ?? "").toLowerCase().split(",").map((s) => s.trim());
  const out: string[] = [];
  for (let i = 0; i < m.rawHeaders.length; i += 2) {
    const k = m.rawHeaders[i].toLowerCase();
    if (!HOP.has(k) && !named.includes(k) && !without.includes(k)) out.push(m.rawHeaders[i], m.rawHeaders[i + 1]);
  }
  return out;
}

function reason(e: unknown): Refusal {
  return e instanceof Refusal ? e : new Refusal(502, (e as Error).message || "the engine did not answer");
}

/** Node 22 (the images) leaves the body of an upgrade on the socket; later ones read it. */
const RAW_BODY = Number(process.versions.node.split(".")[0]) < 24;

/**
 * The body of a request that asked for an upgrade. What came after it stays
 * in the socket: Node ends a socket that has nothing left to read, and then
 * takes nothing back.
 */
async function bodyOf(req: IncomingMessage, sock: Duplex): Promise<Buffer> {
  const parts: Buffer[] = [];
  let sum = 0;
  const add = (b: Buffer): void => {
    sum += b.length;
    if (sum > JSON_MAX) throw new Refusal(413, "the request is too large");
    parts.push(b);
  };
  if (!RAW_BODY) {
    for await (const b of req as AsyncIterable<Buffer>) add(b);
    return Buffer.concat(parts);
  }
  const take = async (n: number): Promise<Buffer> => {
    for (;;) {
      const b = sock.read(n) as Buffer | null;
      if (b?.length === n) return b;
      if (b || sock.readableEnded || sock.destroyed) throw new Refusal(400, "the body is not whole");
      await new Promise<void>((ok) => {
        const all = ["readable", "end", "close"];
        const go = (): void => {
          for (const e of all) sock.off(e, go);
          ok();
        };
        for (const e of all) sock.on(e, go);
      });
    }
  };
  const size = (n: number): number => {
    if (!Number.isInteger(n) || n < 0) throw new Refusal(400, "the length of the body is not valid");
    if (n > JSON_MAX) throw new Refusal(413, "the request is too large");
    return n;
  };
  if (!/chunked/i.test(String(req.headers["transfer-encoding"] ?? ""))) {
    const n = size(Number(req.headers["content-length"] ?? 0));
    if (n) add(await take(n));
    return Buffer.concat(parts);
  }
  const line = async (): Promise<string> => {
    let l = "";
    while (!l.endsWith("\r\n")) {
      l += (await take(1)).toString("latin1");
      if (l.length > 1024) throw new Refusal(400, "the body is not valid");
    }
    return l.slice(0, -2);
  };
  for (;;) {
    const n = size(Number.parseInt(await line(), 16));
    if (n) {
      add(await take(n));
      await take(2);
      continue;
    }
    while ((await line()) !== "") {}
    return Buffer.concat(parts);
  }
}

export function gate(o: GateOptions): Server {
  /** One request to the engine, on a connection of its own. */
  const send = async (req: IncomingMessage, headers: string[]): Promise<ClientRequest> => {
    const s = await o.connect();
    // Node's client takes any stream here.
    return request({ method: req.method, path: req.url, headers: headers as never, createConnection: () => s as never });
  };

  const serve = async (req: IncomingMessage, res: ServerResponse): Promise<void> => {
    const refuse = (e: unknown): void => {
      const r = reason(e);
      if (res.headersSent) return void res.destroy();
      // The client first sends all of its body, and then reads the answer.
      req.resume();
      const b = Buffer.from(JSON.stringify({ message: r.message }));
      res.writeHead(r.status, { "Content-Type": "application/json", "Content-Length": b.length });
      res.end(b);
    };
    try {
      let json: Record<string, unknown> | null | undefined;
      const { path, query } = pathOf(req.url ?? "");
      const ask: Ask = {
        method: req.method ?? "GET",
        path,
        query,
        upgrade: null,
        type: every(req, "content-type"),
        json: async () => (json = await readJson(req)),
        body: req,
      };
      const v = await o.look(ask);
      if (v && "answer" in v) {
        const b = Buffer.from(JSON.stringify(v.answer));
        res.writeHead(200, { "Content-Type": "application/json", "Content-Length": b.length });
        return void res.end(b);
      }
      // A body that was read goes on as it was read, not as it was sent.
      if (v && "stream" in v) {
        v.stream.destroy();
        throw new Refusal(400, "this call needs an upgrade");
      }
      const out = v ? v.json : json;
      const text = out === undefined ? null : Buffer.from(out === null ? "" : JSON.stringify(out));
      const headers = pass(req, text ? ["content-length"] : []);
      headers.push("Connection", "close");
      if (text) headers.push("Content-Length", String(text.length));
      else if (req.headers["transfer-encoding"]) headers.push("Transfer-Encoding", "chunked");
      const up = await send(req, headers);
      let answered = false;
      up.on("error", (e) => (answered ? res.destroy() : refuse(e)));
      res.on("close", () => up.destroy());
      up.on("response", (r) => {
        void (async () => {
          try {
            await o.after?.(ask, r.statusCode ?? 0);
          } catch (e) {
            r.resume();
            return refuse(e);
          }
          const code = r.statusCode ?? 502;
          if (v?.reply && code < 300) {
            const a = (await readJson(r)) ?? {};
            v.reply(a);
            const b = Buffer.from(JSON.stringify(a));
            res.writeHead(code, { "Content-Type": "application/json", "Content-Length": b.length });
            return void res.end(b);
          }
          answered = true;
          res.writeHead(r.statusCode ?? 502, r.statusMessage, pass(r));
          res.flushHeaders();
          r.on("error", () => res.destroy());
          r.pipe(res);
        })().catch(refuse);
      });
      if (text) up.end(text);
      else req.pipe(up);
    } catch (e) {
      refuse(e);
    }
  };

  const change = async (req: IncomingMessage, sock: Duplex, head: Buffer): Promise<void> => {
    sock.on("error", () => sock.destroy());
    if (head.length) sock.unshift(head);
    // Until the two are joined, the client's bytes stay unread.
    const hold = (): void => {};
    sock.on("readable", hold);
    const refuse = (e: unknown): void => {
      const r = reason(e);
      const b = JSON.stringify({ message: r.message });
      sock.end(`HTTP/1.1 ${r.status} Refused\r\nContent-Type: application/json\r\nContent-Length: ${Buffer.byteLength(b)}\r\nConnection: close\r\n\r\n${b}`);
      sock.off("readable", hold);
      sock.resume();
    };
    const lines = (m: IncomingMessage, more: string[]): string => {
      const h = [...pass(m, ["content-length"]), ...more];
      let t = `HTTP/1.1 ${m.statusCode} ${m.statusMessage}\r\n`;
      for (let i = 0; i < h.length; i += 2) t += `${h[i]}: ${h[i + 1]}\r\n`;
      return `${t}\r\n`;
    };
    try {
      const proto = String(req.headers.upgrade);
      const none = (): never => {
        throw new Refusal(400, "this request takes no upgrade");
      };
      const ask: Ask = { method: req.method ?? "GET", ...pathOf(req.url ?? ""), upgrade: proto, type: every(req, "content-type"), json: none, body: sock };
      const v = await o.look(ask);
      if (v && "stream" in v) {
        sock.write(`HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: ${proto}\r\n\r\n`);
        sock.off("readable", hold);
        return join(sock, v.stream);
      }
      if (v) none();
      const body = await bodyOf(req, sock);
      const headers = [...pass(req, ["content-length"]), "Connection", "Upgrade", "Upgrade", proto];
      // With no length, Node sends an empty body in chunks.
      if (body.length || req.method !== "GET") headers.push("Content-Length", String(body.length));
      const up = await send(req, headers);
      up.on("error", refuse);
      up.on("upgrade", (r, s, first) => {
        up.off("error", refuse);
        sock.write(lines(r, ["Connection", "Upgrade", "Upgrade", String(r.headers.upgrade ?? proto)]));
        if (first.length) s.unshift(first);
        sock.off("readable", hold);
        join(sock, s);
        s.on("close", () => o.closed?.(ask));
      });
      up.on("response", (r) => {
        up.off("error", refuse);
        sock.write(lines(r, ["Connection", "close"]));
        r.pipe(sock);
        sock.off("readable", hold);
        sock.resume();
      });
      up.end(body);
    } catch (e) {
      refuse(e);
    }
  };

  const s = createServer((req, res) => void serve(req, res));
  s.on("upgrade", (req, sock, head) => void change(req, sock, head));
  // `docker wait` and `docker logs -f` can be quiet for hours.
  s.requestTimeout = 0;
  s.timeout = 0;
  s.keepAliveTimeout = 60_000;
  return s;
}
