import { readFileSync } from "node:fs";
import { join } from "node:path";
import { Type } from "typebox";

// Recall for the Assistant: search every space and project that the person
// can read (archived ones too), then read the threads that matter. The calls
// go to the node's gateway with the run token, as the model calls do; the
// node answers only for what the person can read now.

function gateway(): { base: string; token: string } {
  const dir = process.env.PI_CODING_AGENT_DIR ?? "/root/.pi/agent";
  const models = JSON.parse(readFileSync(join(dir, "models.json"), "utf8"));
  const p = models.providers.ether;
  return { base: p.baseUrl, token: p.apiKey };
}

async function ask(path: string, body: unknown): Promise<string> {
  const g = gateway();
  const r = await fetch(`${g.base}/ether/${path}`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Bearer ${g.token}` },
    body: JSON.stringify(body),
  });
  const text = await r.text();
  if (!r.ok) return `Recall failed (${r.status}): ${text}`;
  return text;
}

export default function (pi) {
  pi.registerTool({
    name: "recall_search",
    label: "Recall",
    description:
      "Search the person's history: every thread, message, decision (questions and answers), plan, work item and PR title in their own space and in every project they are a member of, archived projects included. Returns snippets with the space, thread, date and project. Then read the threads you need with recall_read_thread before you answer.",
    promptSnippet: "Search the person's past threads, decisions, plans and projects",
    parameters: Type.Object({
      q: Type.String({ description: "Words to find, for example: house roof cost" }),
      from: Type.Optional(Type.String({ description: "From this day, YYYY-MM-DD" })),
      to: Type.Optional(Type.String({ description: "Up to this day, YYYY-MM-DD (included)" })),
      project: Type.Optional(Type.String({ description: "A project ID from an earlier result" })),
      kind: Type.Optional(
        Type.String({ description: "Kinds, split by commas: message, thread, decision, plan, work_item, pr" }),
      ),
    }),
    async execute(_id, params) {
      const text = await ask("recall", {
        q: params.q,
        from: params.from,
        to: params.to,
        space: params.project,
        kind: params.kind,
      });
      return { content: [{ type: "text", text }], details: {} };
    },
  });

  pi.registerTool({
    name: "recall_read_thread",
    label: "Read thread",
    description:
      "Read one thread that recall_search found: its title, project, plan, PR and all its messages with dates.",
    promptSnippet: "Read a past thread",
    parameters: Type.Object({
      space: Type.String({ description: "The space of the hit" }),
      thread: Type.String({ description: "The thread ID of the hit" }),
    }),
    async execute(_id, params) {
      const text = await ask("thread", { space: params.space, thread: params.thread });
      return { content: [{ type: "text", text }], details: {} };
    },
  });
}
