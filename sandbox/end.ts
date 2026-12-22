import { Type } from "typebox";

// What happens with the changes at the end of the agent's message. The node
// acts on the end event of the call. The same tools as `end_tools` in
// crates/ether/src/remote.rs, which a test compares.
const says = (text) => async () => ({ content: [{ type: "text", text }], details: {} });

export default function (pi) {
  pi.registerTool({
    name: "keep_changes",
    label: "Keep the changes",
    description:
      "Keep the changes of this message in the thread: Ether pushes nothing and opens no PR when the message ends. Use it when the person does not want a push or a PR now.",
    promptSnippet: "Keep the changes in the thread: no push, no PR",
    parameters: Type.Object({
      reason: Type.String({ description: "Why the changes stay, in one short sentence for the person" }),
    }),
    execute: says(
      "Noted. When this message ends, Ether pushes nothing and opens no PR. The changes stay in this thread.",
    ),
  });
  pi.registerTool({
    name: "open_pr",
    label: "Open the PR",
    description:
      "Ship the changes of this thread: Ether pushes the branch and opens the PR (or updates the open one) when the message ends. Use it only when the person asks for a push or a PR.",
    promptSnippet: "Push the branch and open the PR when the message ends",
    parameters: Type.Object({}),
    execute: says(
      "Noted. When this message ends, Ether commits and pushes the changes, and opens the PR (or updates the open one).",
    ),
  });
}
