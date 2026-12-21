// A small JSON Schema check: the parts that the protocol schema uses ($ref,
// oneOf, const, enum, type, minimum, required, properties,
// additionalProperties, items). The node has the same check in Rust.

import { readFileSync } from "node:fs";

type S = { [k: string]: unknown };

export const SCHEMA = JSON.parse(
  readFileSync(new URL("../protocol/v1.schema.json", import.meta.url), "utf8"),
) as S & { $defs: Record<string, S> };

function typeOf(v: unknown): string {
  if (v === null) return "null";
  if (Array.isArray(v)) return "array";
  if (typeof v === "number") return Number.isInteger(v) ? "integer" : "number";
  return typeof v;
}

/** The errors of `v` against `s` (empty: valid). */
export function check(s: S, v: unknown, at = "$"): string[] {
  if (typeof s.$ref === "string") {
    const name = s.$ref.replace("#/$defs/", "");
    const d = SCHEMA.$defs[name];
    if (!d) return [`${at}: no $def ${name}`];
    return check(d, v, at);
  }
  if (Array.isArray(s.oneOf)) {
    const ok = (s.oneOf as S[]).filter((o) => check(o, v, at).length === 0).length;
    return ok === 1 ? [] : [`${at}: matches ${ok} of oneOf`];
  }
  const errs: string[] = [];
  if ("const" in s && v !== s.const) errs.push(`${at}: not ${JSON.stringify(s.const)}`);
  if (Array.isArray(s.enum) && !s.enum.includes(v)) errs.push(`${at}: not in enum`);
  if (s.type !== undefined) {
    const types = Array.isArray(s.type) ? (s.type as string[]) : [s.type as string];
    const t = typeOf(v);
    if (!types.includes(t) && !(t === "integer" && types.includes("number"))) errs.push(`${at}: ${t}, not ${types.join("|")}`);
  }
  if (typeof s.minimum === "number" && typeof v === "number" && v < s.minimum) errs.push(`${at}: below ${s.minimum}`);
  if (typeOf(v) === "object") {
    const o = v as Record<string, unknown>;
    for (const r of (s.required as string[] | undefined) ?? []) if (!(r in o)) errs.push(`${at}: no ${r}`);
    const props = (s.properties as Record<string, S> | undefined) ?? {};
    for (const [k, x] of Object.entries(o)) {
      if (k in props) errs.push(...check(props[k], x, `${at}.${k}`));
      else if (s.additionalProperties === false) errs.push(`${at}: extra ${k}`);
      else if (typeof s.additionalProperties === "object") errs.push(...check(s.additionalProperties as S, x, `${at}.${k}`));
    }
  }
  if (Array.isArray(v) && s.items) v.forEach((x, i) => errs.push(...check(s.items as S, x, `${at}[${i}]`)));
  return errs;
}

/** The frame types of `up` or `down`, in the schema's order. */
export function types(side: "up" | "down"): string[] {
  return (SCHEMA.$defs[side].oneOf as S[]).map((r) => {
    const name = String(r.$ref).replace("#/$defs/", "");
    const props = SCHEMA.$defs[name].properties as Record<string, S>;
    return String(props.type.const);
  });
}

/** The property names of a frame type or a $def. */
export function propsOf(def: string): string[] {
  return Object.keys((SCHEMA.$defs[def].properties as S | undefined) ?? {});
}
