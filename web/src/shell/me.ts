import { createContext, useContext } from 'react';
import type { MeInfo } from '../api/client';

export type Ctx = {
  me: MeInfo;
  /** No node answers: the app shows the last data it saw, read-only. */
  offline: boolean;
  openMenu: () => void;
};

export const MeContext = createContext<Ctx | null>(null);

export function useCtx(): Ctx {
  const c = useContext(MeContext);
  if (!c) throw new Error('useCtx outside the signed-in app');
  return c;
}

/** The name of a person's space, as the sidebar shows it. */
export function spaceName(name: string): string {
  const first = name.trim().split(/\s+/)[0] ?? name;
  return `${first}'s space`;
}
