// The generic Ether tools extension for Pi. ether-runner writes it into Pi's
// agent folder, next to ether-tools.json (the runner's loopback address and
// the tool list from stage), and loads it with `-e`. Each tool's execute
// calls the runner on loopback; the runner sends a tool_call to the node
// and returns the node's tool_result. ask_person is such a tool too: no UI
// dialog. Pi loads this file itself (not part of the runner's build).

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { Type } from "typebox";

interface EtherTool {
  name: string;
  description: string;
  parameters: Record<string, unknown>;
}

export default function (pi) {
  const dir = process.env.PI_CODING_AGENT_DIR ?? "/root/.pi/agent";
  // `ether chat` runs more than one Pi on one agent folder: each has its own file.
  const file = process.env.ETHER_TOOLS ?? join(dir, "ether-tools.json");
  const cfg: { url: string; saved?: string; tools: EtherTool[] } = JSON.parse(readFileSync(file, "utf8"));
  // A wait for helpers in a terminal lasts for minutes. A message of the
  // person ends it: the agent sees the message now, and the helpers go on.
  // `unread`: messages that the agent did not get yet. One can come just before
  // the wait starts: that wait ends at once.
  const waits = new Set<AbortController>();
  let unread = 0;
  if (cfg.saved) {
    pi.on("input", (e) => {
      if (e.streamingBehavior !== "steer") return;
      unread++;
      for (const w of waits) w.abort();
    });
    pi.on("message_start", (e) => {
      if (e.message.role === "user" && unread > 0) unread--;
    });
    pi.on("agent_end", () => {
      unread = 0;
    });
  }
  for (const t of cfg.tools) {
    pi.registerTool({
      name: t.name,
      label: t.name,
      description: t.description,
      promptSnippet: t.description.split(". ")[0],
      parameters: Type.Unsafe(t.parameters),
      async execute(id, params, signal, _onUpdate, ctx) {
        // In a sandbox the runner puts the bytes of the file in the call. A
        // terminal has no runner: `saved` is the same code (src/saved.ts).
        let args = params;
        if (cfg.saved && t.name === "ether_file_save") {
          const { withFile } = await import(pathToFileURL(cfg.saved).href);
          args = await withFile(params, process.cwd(), id);
        }
        const call = async (signal?: AbortSignal) => {
          const r = await fetch(`${cfg.url}/tool/${encodeURIComponent(t.name)}`, {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify({ id, args }),
            signal,
          });
          // The runner keeps the answer open with spaces until the node answers.
          return JSON.parse(await r.text());
        };
        let out;
        if (cfg.saved && (t.name.startsWith("ether_subagent_") || t.name.startsWith("ether_helper_"))) {
          // `signal`: the person stopped the agent.
          const wrote = new AbortController();
          if (t.name === "ether_subagent_wait" || t.name === "ether_helper_wait") {
            waits.add(wrote);
            // The person can also take a message back: then Pi has none.
            if (unread > 0 && ctx.hasPendingMessages()) wrote.abort();
          }
          try {
            out = await call(AbortSignal.any([wrote.signal, ...(signal ? [signal] : [])]));
          } catch (e) {
            if (!wrote.signal.aborted || signal?.aborted) throw e;
            out = { text: "The person wrote a message, so this wait ended. The subagents still work. Read the message first; you can wait again later." };
          } finally {
            waits.delete(wrote);
          }
        } else {
          out = await call();
        }
        if (out.is_error) throw new Error(out.text);
        return { content: [{ type: "text", text: out.text }], details: {} };
      },
    });
  }
}
