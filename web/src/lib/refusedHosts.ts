export type RefusalState = 'open' | 'locked' | 'allow' | 'owner';
export type RefusedHostScope = 'project' | 'all';

export function defaultRefusedHostScope(projectId?: string | null): RefusedHostScope {
  return projectId ? 'project' : 'all';
}

export function projectForRefusedHost(projectId: string | null | undefined, scope: RefusedHostScope): string | undefined {
  return projectId && scope === 'project' ? projectId : undefined;
}

export const REFUSED_HOSTS_SHOWN = 5;

export function refusedHostRows<T>(rows: T[]): { shown: T[]; remaining: number } {
  return {
    shown: rows.slice(0, REFUSED_HOSTS_SHOWN),
    remaining: Math.max(0, rows.length - REFUSED_HOSTS_SHOWN),
  };
}

export function refusalPresentation(row: { open: boolean; locked: boolean; can_allow: boolean }): RefusalState {
  if (row.open) return 'open';
  if (row.locked) return 'locked';
  if (row.can_allow) return 'allow';
  return 'owner';
}
