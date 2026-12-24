// The tool `ether_file_save`: the model gives a path in the sandbox, and the
// runner puts the bytes of that file in the call. So the content of a file
// never goes through the model.

import { constants } from "node:fs";
import { open, realpath } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, isAbsolute, relative, resolve, sep } from "node:path";

import type { Json } from "./protocol.ts";
import { holdsSecret, isSecretName } from "./secrets.ts";

/** The route of the tool (`SAVE` in the node's registry). */
export const SAVE = "ether_file_save";
/** The largest file (`MAX_FILE` in the node's files.rs). */
export const MAX_SAVED = 10 * 1024 * 1024;

const inside = (dir: string, path: string): boolean => {
  const r = relative(dir, path);
  return r === "" || (r !== ".." && !r.startsWith(`..${sep}`) && !isAbsolute(r));
};

/**
 * The input of the call with the bytes of its file. `data` and `call` come
 * only from here, whatever the model wrote. The file must be in one of
 * `places`. Fails with a text for the model.
 */
export async function withFile(args: Json, work: string, call: string, places = [work, tmpdir()]): Promise<Json> {
  const given = args !== null && typeof args === "object" && !Array.isArray(args) ? args : {};
  const path = given.path;
  if (typeof path !== "string" || path.trim() === "") throw new Error("give the path of the file");
  const bytes = await read(path, work, places);
  return { path, name: given.name ?? null, data: bytes.toString("base64"), call };
}

async function read(path: string, work: string, places: string[]): Promise<Buffer> {
  let real: string;
  try {
    real = await realpath(resolve(work, path));
  } catch {
    throw new Error(`there is no file ${path}`);
  }
  // Not the files of the system or of the home folder: a page that the agent
  // read could ask for them. The real path counts, so a link does not lead
  // out either.
  const dirs = await Promise.all(places.map((d) => realpath(d).catch(() => null)));
  if (!dirs.some((d) => d !== null && inside(d, real))) {
    throw new Error(`${path} is not in the work folder: copy the file there first`);
  }
  let f;
  try {
    // A pipe with this name does not hold the call.
    f = await open(real, constants.O_RDONLY | (constants.O_NONBLOCK ?? 0));
  } catch {
    throw new Error(`${path} cannot be read`);
  }
  try {
    const s = await f.stat();
    if (!s.isFile()) throw new Error(`${path} is not a file`);
    if (s.size > MAX_SAVED) throw tooLarge(path);
    // One byte more than allowed: the file can grow while it is read.
    const b = Buffer.alloc(Math.min(s.size, MAX_SAVED) + 1);
    let n = 0;
    while (n < b.length) {
      const { bytesRead } = await f.read(b, n, b.length - n, n);
      if (bytesRead === 0) break;
      n += bytesRead;
    }
    if (n > s.size) throw new Error(`${path} changes now: save it when it is ready`);
    if (n === 0) throw new Error(`${path} is empty`);
    const bytes = b.subarray(0, n);
    for (const name of [basename(real), basename(path)]) {
      if (isSecretName(name) && holdsSecret(name, () => bytes)) {
        throw new Error(`${path} can hold a secret (a key or a password), so it is not shown to people`);
      }
    }
    return bytes;
  } finally {
    await f.close();
  }
}

const tooLarge = (path: string): Error => new Error(`${path} is too large: at most ${MAX_SAVED / 1024 / 1024} MB for one file`);
