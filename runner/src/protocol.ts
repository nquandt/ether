// The frames of the runner protocol. The source is the JSON Schema in
// ../protocol/v1.schema.json; test/protocol.test.ts checks these types
// against it, and the node checks its Rust types against the same file.

/** The newest protocol version of this runner. */
export const PROTOCOL_VERSION = 2;
/** The versions this runner speaks. Version 2 adds `moved` and the epoch in `welcome`. */
export const PROTOCOL_VERSIONS = [1, 2] as const;

export type Json = null | boolean | number | string | Json[] | { [k: string]: Json };

export interface RunnerState {
  staged: boolean;
  turn: string | null;
  pending_tools: string[];
  parked: boolean;
}

export interface Hello {
  type: "hello";
  versions: number[];
  run: string;
  epoch: number;
  runner: { version: string };
  harness: { name: string; version: string; session_formats: number[] };
  image: string | null;
  ack: number;
  ops: string[];
  state: RunnerState;
  /** The dials since the start, or since the connection broke. */
  dials?: Dials;
}

/** How the runner's dials went until this one opened. */
export interface Dials {
  /** All of them, with the one that opened. */
  count: number;
  /** Those with no answer, or no `welcome`, until now. */
  unanswered: number;
  /** Those that failed or were closed. */
  failed: number;
  /** From the first dial to this hello. */
  ms: number;
}

export interface TextEv { type: "text"; seq: number; delta: string }
export interface MessageEv {
  type: "message";
  seq: number;
  text: string;
  tokens: number;
  cost: number;
  stop_reason: string;
  error: string | null;
}
export interface ToolStartEv { type: "tool_start"; seq: number; id: string; name: string; args: Json }
/** A command of the agent gives no output for `quiet_ms`; null: it gives output again. Only to a node whose `ops` name `tool_quiet`. */
export interface ToolQuietEv { type: "tool_quiet"; seq: number; id: string; quiet_ms: number | null }
export interface ToolEndEv {
  type: "tool_end";
  seq: number;
  id: string;
  name: string;
  args: Json;
  result: string;
  is_error: boolean;
}
/** The parts of the start of a sandbox that the runner knows; `ready`: the harness runs. */
export type SetupWhat = "clone" | "tools" | "command" | "ready";
/** A step of the start of the sandbox, for the thread. */
export interface SetupEv {
  type: "setup";
  seq: number;
  state: "running" | "done" | "failed";
  title: string;
  detail: string | null;
  what?: SetupWhat;
}
/** `steers`: how many messages the agent read after the prompt of the turn. */
export interface SettledEv { type: "settled"; seq: number; aborted: boolean; steers?: number }
export interface ErrorEv { type: "error"; seq: number; reason: string }
export interface ParkedEv { type: "parked"; seq: number; ckpt: number | null }
/** How the ship of one repository ended. */
export interface ShippedRepo { folder: string; head: string | null; pushed: boolean; error: string | null; kept_out?: string[]; commits?: number }
export interface ShippedEv {
  type: "shipped";
  seq: number;
  head: string | null;
  pushed: boolean;
  error: string | null;
  kept_out?: string[];
  /** One entry for each repository that `stage.repos` named and that is there; the fields above are then empty. */
  repos?: ShippedRepo[];
}
export interface ReadyEv { type: "ready"; seq: number; run: string; head: string | null; error: string | null }
export interface ToolCallEv { type: "tool_call"; seq: number; call: string; name: string; args: Json }
export interface CkptPart { type: "ckpt"; seq: number; part: number; parts: number; sha256: string; data: string }
export interface ModelCall {
  type: "model_call";
  call: string;
  path: string;
  query: string | null;
  headers: Record<string, string>;
  body: string;
}
export interface GitCall {
  type: "git_call";
  call: string;
  method: "GET" | "POST";
  path: string;
  query: string | null;
  headers: Record<string, string>;
}
export interface GitBody { type: "git_body"; call: string; data: string }
export interface GitEnd { type: "git_end"; call: string }
export interface Ping { type: "ping" }
export interface Pong { type: "pong" }
export interface Unknown { type: "unknown"; op: string }

export type Up =
  | Hello
  | TextEv
  | MessageEv
  | ToolStartEv
  | ToolEndEv
  | ToolQuietEv
  | SetupEv
  | SettledEv
  | ErrorEv
  | ParkedEv
  | ShippedEv
  | ReadyEv
  | ToolCallEv
  | CkptPart
  | ModelCall
  | GitCall
  | GitBody
  | GitEnd
  | FilePut
  | FileGet
  | Ping
  | Pong
  | Unknown;

/// The durable frames: kept in the spool until the node acks them.
export type Durable = TextEv | MessageEv | ToolStartEv | ToolEndEv | ToolQuietEv | SetupEv | SettledEv | ErrorEv | ParkedEv | ShippedEv | ReadyEv | ToolCallEv;
/// A durable frame before the spool gives it its sequence.
export type DurableNoSeq = Durable extends infer D ? (D extends { seq: number } ? Omit<D, "seq"> : never) : never;

export interface Checkpoint {
  harness: string;
  format: number;
  reason: "message" | "tool" | "park";
  session: string | null;
  base: string | null;
  start: string | null;
  diff_base: string;
  diff_start: string;
  numstat: string;
  sha_session: string;
  sha_diff_base: string;
  sha_diff_start: string;
  /** The step's files, if the node takes them (docs/design/step-files.md). */
  files?: { manifest: string[] };
  /** The change of each repository, if `stage.repos` named them; the points and diffs above are then empty. */
  repos?: CheckpointRepo[];
}

export interface CheckpointRepo {
  folder: string;
  base: string | null;
  start: string | null;
  diff_base: string;
  diff_start: string;
  numstat: string;
  /** Of a subagent: the numstat of what it changed itself. */
  own?: string;
}

/** A piece of a file for the store; the node seals it if `sealed`. */
export interface FilePut { type: "file_put"; call: string; sealed: boolean; data: string }
export interface FileGet { type: "file_get"; call: string; ref: string }
export interface FileRef { type: "file_ref"; call: string; ref: string | null; error: "no_key" | "size" | "store" | null }
export interface FileData { type: "file_data"; call: string; data: string | null; error: "missing" | "sealed" | "store" | null }

/** What the node says about step files: the newest manifest, and the limits in bytes. */
export interface StageFiles {
  manifest: string[] | null;
  change: boolean;
  secrets: boolean;
  max_file: number;
  max_total: number;
  max_secret: number;
  max_count: number;
  max_pack: number;
  /** The run is a subagent: keep the change that it started with. */
  helper?: boolean;
}

/**
 * An Ether tool for the harness. With `route`, the node's gateway tool
 * (`ether/<route>`) answers it: each call goes up as a `model_call` on that
 * path, with the run token bound to the connection. Without, it goes up as a
 * durable `tool_call` that the run answers.
 */
export interface Tool { name: string; description: string; parameters: { [k: string]: Json }; route?: string }

export interface GitBlock {
  remote: string;
  base: string;
  branch: string;
  author: { name: string; email: string };
  partial?: boolean;
  reference?: string | null;
  /** The last message kept its changes: no branch has them, so they must come back. */
  kept?: boolean;
}

export interface SavedDiff { base: string; start: string; patch: string }

/** One repository of the run, in its own folder of the work folder. */
export interface StageRepo extends GitBlock {
  folder: string;
  diff: SavedDiff | null;
  /** The saved change and commits belong to this run's branch. */
  change: boolean;
}

export interface Stage {
  type: "stage";
  work: string;
  instructions: string;
  model: string;
  /** The model in Pi's models.json. A node before 0.1.8 does not send it. */
  model_entry?: { [k: string]: Json };
  api: string;
  tools: Tool[];
  session: { harness: string; format: number; data: string } | null;
  answer: string | null;
  restore: string | null;
  git: GitBlock | null;
  diff: SavedDiff | null;
  files?: StageFiles;
  /** The run's repositories; `git` and `diff` are then null. Only to a runner whose `ops` name `repos`. */
  repos?: StageRepo[];
  /** Only a `ship` follows, and no turn: no project setup and no harness. */
  ship_only?: boolean;
  /** The project's setup command, after the install of the tools. Only to a runner whose `ops` name `setup_command`. */
  setup?: { command: string; limit_ms: number };
}

export interface Welcome { type: "welcome"; version: number; ops: string[]; ack: number; epoch?: number }
export interface Refused { type: "refused"; code: "version" | "fenced" | "run" | "hello"; reason: string }
/** The next run of the thread uses this sandbox: refresh it, start the harness with `stage`, answer `ready`. */
export interface Next { type: "next"; run: string; stage: Stage }
export interface Turn { type: "turn"; id: string; text: string }
export interface Steer { type: "steer"; text: string }
export interface Park { type: "park" }
export interface Ship { type: "ship"; message: string; messages?: Record<string, string> }
export interface Cancel { type: "cancel" }
export interface Stop { type: "stop" }
export interface Superseded { type: "superseded" }
export interface Moved { type: "moved"; after_ms: number }
export interface Ack { type: "ack"; seq: number }
export interface ToolResult { type: "tool_result"; call: string; text: string; is_error: boolean; take?: TakeRepo[] }
/** The change of a subagent in one repository: the refs of the patch that it started with and of the one that it has now, both against `start`. */
export interface TakeRepo { folder: string; start: string; before: string[]; after: string[]; branch?: string }
export interface ModelHead { type: "model_head"; call: string; status: number; content_type: string | null }
export interface ModelBody { type: "model_body"; call: string; data: string }
export interface ModelEnd { type: "model_end"; call: string; error: string | null }

export type Down =
  | Welcome
  | Refused
  | Stage
  | Next
  | Turn
  | Steer
  | Park
  | Ship
  | Cancel
  | Stop
  | Superseded
  | Moved
  | Ack
  | ToolResult
  | ModelHead
  | ModelBody
  | ModelEnd
  | FileRef
  | FileData
  | Ping
  | Pong
  | Unknown;

export const UP_TYPES = [
  "hello",
  "text",
  "message",
  "tool_start",
  "tool_end",
  "tool_quiet",
  "setup",
  "settled",
  "error",
  "parked",
  "shipped",
  "ready",
  "tool_call",
  "ckpt",
  "model_call",
  "git_call",
  "git_body",
  "git_end",
  "file_put",
  "file_get",
  "ping",
  "pong",
  "unknown",
] as const satisfies readonly Up["type"][];

export const DOWN_TYPES = [
  "welcome",
  "refused",
  "stage",
  "next",
  "turn",
  "steer",
  "park",
  "ship",
  "cancel",
  "stop",
  "superseded",
  "moved",
  "ack",
  "tool_result",
  "model_head",
  "model_body",
  "model_end",
  "file_ref",
  "file_data",
  "ping",
  "pong",
  "unknown",
] as const satisfies readonly Down["type"][];

// Each list names every type of its union (and the `satisfies` above: no
// other): a missing one is a type error here.
type Missing<U, L extends readonly string[]> = Exclude<U, L[number]>;
const _upComplete: [Missing<Up["type"], typeof UP_TYPES>] extends [never] ? true : never = true;
const _downComplete: [Missing<Down["type"], typeof DOWN_TYPES>] extends [never] ? true : never = true;
export const _complete = _upComplete && _downComplete;

/** What this runner can do besides the frame types, for `ops` in `hello`. */
export const ABILITIES = ["repos", "setup_command", "take"] as const;
/** What a node can do besides the frame types, in `ops` of `welcome`: it takes `setup` frames for the clone and for `ready`. */
export const NODE_START = "start";

export function isDownType(t: string): t is Down["type"] {
  return (DOWN_TYPES as readonly string[]).includes(t);
}
