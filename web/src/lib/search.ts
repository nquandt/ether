/** Search (recall) and archived projects, as the pages show them. */

export const KINDS = [
  { value: '', label: 'All' },
  { value: 'message', label: 'Messages' },
  { value: 'decision', label: 'Decisions' },
  { value: 'plan', label: 'Plans' },
  { value: 'work_item', label: 'Work items' },
  { value: 'pr', label: 'PRs' },
] as const;

export type SearchForm = { q?: string; kind?: string; from?: string; to?: string; space?: string; tag?: string[] };

/** True when the text has a word to search for. */
export function hasWords(q: string | undefined): boolean {
  return /[\p{L}\p{N}]/u.test(q ?? '');
}

/** The query of `GET /search`: only filled fields; null with no words or tags. */
export function searchQuery(f: SearchForm): SearchForm | null {
  const words = hasWords(f.q);
  const tags = f.tag?.map((tag) => tag.trim()).filter(Boolean) ?? [];
  if (!words && tags.length === 0) return null;
  const out: SearchForm = {};
  if (words) out.q = (f.q ?? '').trim();
  if (tags.length > 0) out.tag = tags;
  for (const k of ['kind', 'from', 'to', 'space'] as const) {
    const v = f[k]?.trim();
    if (v) out[k] = v;
  }
  return out;
}

const kindNames: Record<string, string> = {
  message: 'Message',
  thread: 'Thread',
  decision: 'Decision',
  plan: 'Plan',
  work_item: 'Work item',
  pr: 'PR',
};

export function kindLabel(kind: string): string {
  return kindNames[kind] ?? kind;
}

type HitPlace = {
  kind: string;
  project?: string | null;
  project_name?: string | null;
  archived: boolean;
  who?: string | null;
};

/** The line under a hit: what it is, who wrote it, and where. */
export function hitLine(h: HitPlace, ownSpace: string): string {
  const where = h.project ? (h.project_name ?? 'Project') + (h.archived ? ' (archived)' : '') : ownSpace;
  const who = h.who ? ` · ${h.who}` : '';
  return `${kindLabel(h.kind)}${who} · ${where}`;
}

type Proj = { id: string; archived?: number | null };

/** The projects of the main list, and the archived ones. */
export function splitArchived<P extends Proj>(projects: P[] | undefined): { active: P[]; archived: P[] } {
  const all = projects ?? [];
  return {
    active: all.filter((p) => p.archived == null),
    archived: all.filter((p) => p.archived != null).sort((a, b) => (b.archived ?? 0) - (a.archived ?? 0)),
  };
}

/** The owner of the deployment and the person who made a project (its first member) archive it. */
export function canArchive(p: { members: string[] }, me: { id: string; owner: boolean }): boolean {
  return me.owner || p.members[0] === me.id;
}
