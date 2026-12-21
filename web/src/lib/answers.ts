type Step = { kind: string; title: string; created: number };
type Msg = { id: string; author: string; created: number };

/**
 * The questions that the person's messages answer, by message ID. The first
 * person message after a question step is its answer, as the board shows it:
 * "Rook asked … You answered: Keep as redirect." The step title is
 * "<worker> asks: <text>"; the question is the text after "asks: ".
 */
export function answeredQuestions(steps: Step[], messages: Msg[]): Map<string, string> {
  const out = new Map<string, string>();
  const qs = steps.filter((s) => s.kind === 'question').sort((a, b) => a.created - b.created);
  const people = messages.filter((m) => m.author === 'person').sort((a, b) => a.created - b.created);
  qs.forEach((q, i) => {
    const next = qs[i + 1]?.created ?? Infinity;
    const m = people.find((p) => p.created >= q.created && p.created < next && !out.has(p.id));
    if (!m) return;
    const at = q.title.indexOf('asks: ');
    out.set(m.id, at >= 0 ? q.title.slice(at + 6) : q.title);
  });
  return out;
}
