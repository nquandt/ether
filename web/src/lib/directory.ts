/** How the directory of the projects reads. Pure functions; pages/Directory.tsx is the page. */

import { plural } from './format';

export type Entry = {
  id: string;
  name: string;
  key: string;
  description: string;
  members: number;
  admin?: string | null;
  standing: 'open' | 'closed' | 'asked' | 'declined';
};

/** The projects with the text in their name, key or description. */
export function matching<E extends Entry>(list: E[], text: string): E[] {
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  return list.filter((e) => {
    const all = `${e.name} ${e.key} ${e.description}`.toLowerCase();
    return words.every((w) => all.includes(w));
  });
}

/** Those that the person can ask to join, then those that they can open. */
export function parts<E extends Entry>(list: E[]): { title: string; list: E[] }[] {
  return [
    { title: 'You can ask to join', list: list.filter((e) => e.standing !== 'open') },
    { title: 'You can open', list: list.filter((e) => e.standing === 'open') },
  ].filter((p) => p.list.length > 0);
}

/** "Made by Ana · 3 members". */
export function madeBy(e: Entry): string {
  return [e.admin ? `Made by ${e.admin}` : '', plural(e.members, 'member')].filter(Boolean).join(' · ');
}
