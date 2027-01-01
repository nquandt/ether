import type { Thread } from '../api/client';

/** A stable key even when two spaces have the same thread ID. */
export const threadKey = (thread: Pick<Thread, 'space' | 'id'>): string => `${thread.space}\0${thread.id}`;

/** The list for counts, the sidebar and all else that is about the threads of people. */
export const noSubagents = <T extends Pick<Thread, 'helper'>>(threads: T[]): T[] => threads.filter((thread) => !thread.helper);

/** Group listed subagents below their visible parent; orphaned children stay hidden. */
export function groupSubagents<T extends Pick<Thread, 'space' | 'id' | 'helper'>>(threads: readonly T[]) {
  const roots = noSubagents([...threads]);
  const rootKeys = new Set(roots.map(threadKey));
  const children = new Map<string, T[]>();
  for (const thread of threads) {
    if (!thread.helper) continue;
    const parentKey = threadKey({ space: thread.space, id: thread.helper.parent });
    if (!rootKeys.has(parentKey)) continue;
    const list = children.get(parentKey) ?? [];
    list.push(thread);
    children.set(parentKey, list);
  }
  return { roots, children };
}
