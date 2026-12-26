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
  for (const t of cfg.tools) {
    pi.registerTool({
      name: t.name,
      label: t.name,
      description: t.description,
      promptSnippet: t.description.split(". ")[0],
      parameters: Type.Unsafe(t.parameters),
      async execute(id, params) {
        // In a sandbox the runner puts the bytes of the file in the call. A
        // terminal has no runner: `saved` is the same code (src/saved.ts).
        let args = params;
        if (cfg.saved && t.name === "ether_file_save") {
          const { withFile } = await import(pathToFileURL(cfg.saved).href);
          args = await withFile(params, process.cwd(), id);
        }
        const r = await fetch(`${cfg.url}/tool/${encodeURIComponent(t.name)}`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ id, args }),
        });
        // The runner keeps the answer open with spaces until the node answers.
        const out = JSON.parse(await r.text());
        if (out.is_error) throw new Error(out.text);
        return { content: [{ type: "text", text: out.text }], details: {} };
      },
    });
  }
}
