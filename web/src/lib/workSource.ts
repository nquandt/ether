/** How the work items from an outside tool read. Pure functions. */

import { agoWords, plural } from './format';

type Sync = { at: number; ok?: number | null; error?: string | null; items: number; more: boolean };

/** The line on the board: where the items are from, and how old they are. */
export function syncLine(sync: Sync | null | undefined): { text: string; bad: boolean } {
  if (!sync) return { text: 'Azure DevOps · not read yet', bad: false };
  if (sync.error) return { text: sync.ok ? `Azure DevOps · last read ${agoWords(sync.ok)}` : 'Azure DevOps · not read yet', bad: true };
  return { text: `Azure DevOps · read ${agoWords(sync.at)}`, bad: false };
}

/** What the last good read found. */
export function foundLine(sync: Sync): string {
  if (sync.more)
    return `The ${plural(sync.items, 'open item')} that changed last. There are more: an area path or a tag makes the list shorter.`;
  return `${plural(sync.items, 'open item')}.`;
}

type Said = { id: string; author_name: string; body: string; created: number; agent: boolean; outside: boolean };

/** The comments of Ether and of the outside tool as one talk, the oldest first. */
export function talk(
  here: readonly { id: string; author: string; author_name: string; body: string; created: number }[],
  there: readonly { id: number; author_name: string; body: string; created: number }[],
): Said[] {
  return [
    ...here.map((c) => ({ ...c, agent: c.author !== 'person', outside: false })),
    ...there.map((c) => ({ ...c, id: `there-${c.id}`, agent: false, outside: true })),
  ].sort((a, b) => a.created - b.created);
}
