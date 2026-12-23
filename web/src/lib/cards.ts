/**
 * Cards: the writes of the Assistant that wait for the person, as in the
 * decision "Agent tools". What to show where; ui/ToolCards.tsx draws them.
 */

type State = 'proposed' | 'waiting' | 'approved' | 'declined' | 'failed';
export type Card = { id: string; state: State; label?: string | null; run?: string | null; created: number };

/** The most action buttons under an answer (MAX_ACTIONS in tools/cards.rs). */
export const MAX_ACTIONS = 3;

/** The cards that a thread shows: those that the person can still answer. */
export function openCards<C extends Card>(cards: C[] | undefined): C[] {
  return (cards ?? []).filter((c) => c.state === 'waiting' || c.state === 'failed').sort((a, b) => a.created - b.created);
}

/** The actions that the last answer proposes, as buttons. */
export function actionCards<C extends Card>(cards: C[] | undefined): C[] {
  return (cards ?? [])
    .filter((c) => c.state === 'proposed' && !!c.label)
    .sort((a, b) => a.created - b.created)
    .slice(0, MAX_ACTIONS);
}

export type Piece = { text: string; href?: string };

/**
 * A line of Ether with its links ("Made work item [HOU-1](/projects/...)").
 * Only a path of this app is a link: the rest stays text, whatever a model
 * or an issue wrote into it.
 */
export function ownLinks(line: string): Piece[] {
  const out: Piece[] = [];
  let at = 0;
  for (const m of line.matchAll(/\[([^[\]]+)\]\((\/(?:threads|projects|work)\/[A-Za-z0-9_\-/?=&.]*)\)/g)) {
    if (m.index > at) out.push({ text: line.slice(at, m.index) });
    out.push({ text: m[1] ?? '', href: m[2] });
    at = m.index + m[0].length;
  }
  if (at < line.length) out.push({ text: line.slice(at) });
  return out;
}

type Project = { id: string; name: string; archived?: number | null };

/**
 * The project that a quick chat is about: the one of the page it was asked
 * from ("Billing · Work board"), else the one of the page now.
 */
export function chatProject<P extends Project>(context: string | null | undefined, path: string, projects: P[] | undefined): P | undefined {
  const open = (projects ?? []).filter((p) => p.archived == null);
  const asked = open.filter((p) => context === p.name || context?.startsWith(`${p.name} · `));
  // "Web · Old · Work" fits "Web" and "Web · Old": the longest name is it.
  asked.sort((a, b) => b.name.length - a.name.length);
  if (asked[0]) return asked[0];
  const parts = path.split('/');
  return parts[1] === 'projects' ? open.find((p) => p.id === parts[2]) : undefined;
}
