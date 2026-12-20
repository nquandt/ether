import { Type } from "typebox";

export default function (pi) {
  pi.registerTool({
    name: "ask_person",
    label: "Ask",
    description:
      "Ask the person who gave you the task a question, and wait for the answer. Use ask_person only when you cannot decide safely by yourself.",
    promptSnippet: "Ask the person a question and wait for the answer",
    parameters: Type.Object({
      question: Type.String({ description: "One short question" }),
      options: Type.Optional(Type.Array(Type.String(), { description: "Two to four answers to choose from" })),
    }),
    async execute(_id, params, _signal, _onUpdate, ctx) {
      const opts = params.options && params.options.length ? params.options : undefined;
      const answer = opts
        ? await ctx.ui.select(params.question, opts)
        : await ctx.ui.input(params.question, "");
      return { content: [{ type: "text", text: answer ?? "(no answer)" }], details: {} };
    },
  });
}
