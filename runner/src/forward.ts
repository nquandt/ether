// The runner's loopback port inside the sandbox (127.0.0.1 only):
//
// - `POST /gw/<any>/<path>`: a model call. Pi's models.json points here; the
//   call goes over the connection to the node's gateway, which uses the run
//   token bound to the connection. No token is in the sandbox.
// - `POST /tool/<name>`: an Ether tool, called by the generic Pi extension
//   (assets/ether-tools.ts). It goes up as a durable tool_call; the node
//   answers with tool_result. A tool with a `route` (the Assistant's recall
//   tools) goes instead to the node's gateway tool `ether/<route>` as a
//   model_call: the node answers it with the run token bound to the
//   connection, so the call acts as the run and sees only what the run may.
//   Such a call is live, as a model call is.
// - A broken connection: a model or routed call with no answer head yet is
//   sent again once the runner is connected (to the same gateway or the one
//   that adopted the sandbox); one that was already answering fails, and so
//   does every Git call (Git and the harness retry or fail).
// - `GET|POST /git/<any>/<host>/<owner>/<repo>.git/...`: Git smart HTTP for
//   the work folder's clone, fetch and push. The call goes over the
//   connection to the node's Git route, which adds the Git credential and
//   applies the push policy: no Git credential is in the sandbox. The body
//   streams up in parts; the answer streams back as a model call's does.

import { randomUUID } from "node:crypto";
import { createServer } from "node:http";
import type { IncomingMessage, Server, ServerResponse } from "node:http";

import { SAVE, withFile } from "./saved.ts";
import type { DurableNoSeq, Json, ModelBody, ModelCall, ModelEnd, ModelHead, Tool, ToolResult } from "./protocol.ts";

/** The request headers of a Git call that go to the node's Git route. */
const GIT_PASS = ["content-type", "content-encoding", "accept", "accept-encoding", "git-protocol"];
/** The bytes of a Git request body in one git_body frame. */
const GIT_PART = 256 * 1024;
import type { Conn } from "./conn.ts";

/** The largest model request taken (the gateway has its own, lower limit). */
const MAX_BODY = 64 * 1024 * 1024;
/** The request headers that go to the gateway. */
const PASS = ["content-type", "accept", "anthropic-version", "anthropic-beta"];

interface ModelWait {
  res: ServerResponse;
  head: boolean;
  /** The call, to send again after a break; none for a Git call. */
  frame?: ModelCall;
}

interface ToolWait {
  resolve: (r: ToolResult) => void;
}

/** A routed tool call: the gateway's answer, gathered. */
interface RoutedWait {
  frame: ModelCall;
  status: number;
  parts: Buffer[];
  resolve: (r: { text: string; is_error: boolean }) => void;
}

export class Forward {
  private server: Server | null = null;
  private models = new Map<string, ModelWait>();
  private tools = new Map<string, ToolWait>();
  private routed = new Map<string, RoutedWait>();
  private routes = new Map<string, string>();
  private work = ".";
  private n = 0;
  private readonly conn: Conn;
  private readonly durable: (f: DurableNoSeq) => void;
  port = 0;

  /**
   * `durable` sends a tool call in order with the harness's events (the
   * runner queues it behind the events and checkpoints before it).
   */
  constructor(conn: Conn, durable?: (f: DurableNoSeq) => void) {
    this.conn = conn;
    this.durable = durable ?? ((f) => void conn.sendDurable(f));
  }

  /** The base URL for Pi and the extension. */
  get url(): string {
    return `http://127.0.0.1:${this.port}`;
  }

  /**
   * The tools of the stage: a tool with a route goes to the node's gateway.
   * `work` is the work folder, where the paths of files start.
   */
  setTools(tools: Tool[], work = "."): void {
    this.work = work;
    this.routes.clear();
    for (const t of tools) if (t.route) this.routes.set(t.name, t.route);
  }

  /** The tool calls that wait for a result. */
  pendingTools(): string[] {
    return [...this.tools.keys()];
  }

  listen(): Promise<void> {
    return new Promise((resolve, reject) => {
      const s = createServer((req, res) => {
        this.handle(req, res).catch((e: Error) => {
          if (!res.headersSent) res.writeHead(500, { "content-type": "text/plain" });
          res.end(String(e.message));
        });
      });
      s.on("error", reject);
      s.listen(0, "127.0.0.1", () => {
        const a = s.address();
        this.port = typeof a === "object" && a ? a.port : 0;
        this.server = s;
        resolve();
      });
    });
  }

  close(): void {
    this.server?.close();
    this.server?.closeAllConnections();
  }

  private async body(req: IncomingMessage): Promise<Buffer> {
    const parts: Buffer[] = [];
    let n = 0;
    for await (const c of req) {
      n += (c as Buffer).length;
      if (n > MAX_BODY) throw new Error("the request is too large");
      parts.push(c as Buffer);
    }
    return Buffer.concat(parts);
  }

  private async handle(req: IncomingMessage, res: ServerResponse): Promise<void> {
    const url = req.url ?? "/";
    const q = url.indexOf("?");
    const path = q < 0 ? url : url.slice(0, q);
    const query = q < 0 ? null : url.slice(q + 1);
    if (req.method === "POST" && path.startsWith("/gw/")) {
      // The segment after /gw/ stands where the run token was; the node puts
      // in the token of this connection.
      const rest = path.slice("/gw/".length);
      const slash = rest.indexOf("/");
      if (slash < 0) {
        res.writeHead(404).end();
        return;
      }
      return this.model(req, res, rest.slice(slash + 1), query);
    }
    if ((req.method === "GET" || req.method === "POST") && path.startsWith("/git/")) {
      // As for /gw: the segment after /git/ stands where the run token was.
      const rest = path.slice("/git/".length);
      const slash = rest.indexOf("/");
      if (slash < 0) {
        res.writeHead(404).end();
        return;
      }
      return this.gitCall(req, res, req.method, rest.slice(slash + 1), query);
    }
    if (req.method === "POST" && path.startsWith("/tool/")) {
      return this.tool(req, res, decodeURIComponent(path.slice("/tool/".length)));
    }
    res.writeHead(404).end();
  }

  private async model(req: IncomingMessage, res: ServerResponse, path: string, query: string | null): Promise<void> {
    const body = await this.body(req);
    const headers: Record<string, string> = {};
    for (const [k, v] of Object.entries(req.headers)) {
      if (typeof v === "string" && (PASS.includes(k) || k.startsWith("openai-"))) headers[k] = v;
    }
    await this.conn.whenReady();
    const call = `m${++this.n}`;
    const frame: ModelCall = { type: "model_call", call, path, query, headers, body: body.toString("base64") };
    this.models.set(call, { res, head: false, frame });
    res.on("close", () => this.models.delete(call));
    const sent = this.conn.sendLive(frame);
    if (!sent) {
      this.models.delete(call);
      res.writeHead(502, { "content-type": "text/plain" }).end("no connection to the node");
    }
  }

  private async gitCall(
    req: IncomingMessage,
    res: ServerResponse,
    method: "GET" | "POST",
    path: string,
    query: string | null,
  ): Promise<void> {
    const headers: Record<string, string> = {};
    for (const [k, v] of Object.entries(req.headers)) {
      if (typeof v === "string" && GIT_PASS.includes(k)) headers[k] = v;
    }
    await this.conn.whenReady();
    const call = `g${++this.n}`;
    this.models.set(call, { res, head: false });
    res.on("close", () => this.models.delete(call));
    if (!this.conn.sendLive({ type: "git_call", call, method, path, query, headers })) {
      this.models.delete(call);
      res.writeHead(502, { "content-type": "text/plain" }).end("no connection to the node");
      return;
    }
    // The body streams up as it comes: a push pack can be large.
    for await (const c of req) {
      const b = c as Buffer;
      for (let i = 0; i < b.length; i += GIT_PART) {
        this.conn.sendLive({ type: "git_body", call, data: b.subarray(i, i + GIT_PART).toString("base64") });
      }
    }
    this.conn.sendLive({ type: "git_end", call });
  }

  private async tool(req: IncomingMessage, res: ServerResponse, name: string): Promise<void> {
    const raw = (await this.body(req)).toString("utf8");
    let args: Json = null;
    try {
      args = (JSON.parse(raw || "{}") as { args?: Json }).args ?? null;
    } catch {
      res.writeHead(400).end("not JSON");
      return;
    }
    const route = this.routes.get(name);
    if (route !== undefined) {
      let r: { text: string; is_error: boolean };
      try {
        // The model gives only the path; the bytes come from the sandbox. The
        // ID is new for each call, and the same when the frame goes again.
        const input = route === SAVE ? await withFile(args, this.work, randomUUID()) : args;
        r = await this.routedCall(route, input);
      } catch (e) {
        r = { text: (e as Error).message, is_error: true };
      }
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(r));
      return;
    }
    const call = `k-${randomUUID()}`;
    const result = new Promise<ToolResult>((resolve) => this.tools.set(call, { resolve }));
    this.durable({ type: "tool_call", call, name, args });
    // A person may take long to answer: send the head now and a space each
    // 30 s, so no client timeout ends the call. JSON allows the spaces.
    res.writeHead(200, { "content-type": "application/json" });
    const keep = setInterval(() => res.write(" "), 30000);
    keep.unref();
    const r = await result;
    clearInterval(keep);
    res.end(JSON.stringify({ text: r.text, is_error: r.is_error }));
  }

  /**
   * A routed tool call: a model_call on `ether/<route>` with the arguments
   * as the body. A refusal of the node (a status other than 2xx) is an
   * error result with the node's reason.
   */
  private async routedCall(route: string, args: Json): Promise<{ text: string; is_error: boolean }> {
    await this.conn.whenReady();
    const call = `r${++this.n}`;
    const frame: ModelCall = {
      type: "model_call",
      call,
      path: `ether/${route}`,
      query: null,
      headers: { "content-type": "application/json" },
      body: Buffer.from(JSON.stringify(args ?? {})).toString("base64"),
    };
    const done = new Promise<{ text: string; is_error: boolean }>((resolve) =>
      this.routed.set(call, { frame, status: 0, parts: [], resolve }),
    );
    const sent = this.conn.sendLive(frame);
    if (!sent) {
      this.routed.delete(call);
      return { text: "no connection to the node", is_error: true };
    }
    return done;
  }

  /** A frame for a model call or a tool call; false if it is not one. */
  onDown(d: ModelHead | ModelBody | ModelEnd | ToolResult): void {
    if (d.type === "tool_result") {
      const w = this.tools.get(d.call);
      if (!w) return;
      this.tools.delete(d.call);
      w.resolve(d);
      return;
    }
    const r = this.routed.get(d.call);
    if (r) {
      if (d.type === "model_head") r.status = d.status;
      else if (d.type === "model_body") r.parts.push(Buffer.from(d.data, "base64"));
      else {
        this.routed.delete(d.call);
        const text = Buffer.concat(r.parts).toString("utf8");
        if (d.error) r.resolve({ text: `the call to the node failed: ${d.error}`, is_error: true });
        else if (r.status >= 200 && r.status < 300) r.resolve({ text, is_error: false });
        else r.resolve({ text: `the node refused the call (${r.status}): ${text}`, is_error: true });
      }
      return;
    }
    const w = this.models.get(d.call);
    if (!w) return;
    if (d.type === "model_head") {
      w.head = true;
      const h: Record<string, string> = {};
      if (d.content_type) h["content-type"] = d.content_type;
      w.res.writeHead(d.status, h);
    } else if (d.type === "model_body") {
      w.res.write(Buffer.from(d.data, "base64"));
    } else {
      this.models.delete(d.call);
      if (d.error) w.res.destroy(new Error(d.error));
      else w.res.end();
    }
  }

  /**
   * The connection broke. A model or routed call with no answer head yet
   * waits and is sent again once connected; the rest fail (the harness and
   * Git retry or fail).
   */
  lost(): void {
    const again: ModelCall[] = [];
    for (const [call, r] of this.routed) {
      if (r.status === 0 && r.parts.length === 0) {
        again.push(r.frame);
        continue;
      }
      this.routed.delete(call);
      r.resolve({ text: "the connection to the node broke", is_error: true });
    }
    for (const [call, w] of this.models) {
      if (!w.head && w.frame) {
        again.push(w.frame);
        continue;
      }
      this.models.delete(call);
      if (w.head) w.res.destroy();
      else w.res.writeHead(502, { "content-type": "text/plain" }).end("the connection to the node broke");
    }
    if (again.length === 0) return;
    this.conn.whenReady().then(
      () => {
        for (const f of again) {
          if (!this.routed.has(f.call) && !this.models.has(f.call)) continue;
          // A second break before the send: the next lost() takes it.
          this.conn.sendLive(f);
        }
      },
      () => this.failAll(again),
    );
  }

  /** The runner ends: the waiting calls fail. */
  private failAll(calls: ModelCall[]): void {
    for (const f of calls) {
      const r = this.routed.get(f.call);
      if (r) {
        this.routed.delete(f.call);
        r.resolve({ text: "the connection to the node broke", is_error: true });
      }
      const w = this.models.get(f.call);
      if (w) {
        this.models.delete(f.call);
        if (!w.res.headersSent) w.res.writeHead(502, { "content-type": "text/plain" });
        w.res.end("the connection to the node broke");
      }
    }
  }
}
