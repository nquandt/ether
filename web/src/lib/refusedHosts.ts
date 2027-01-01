export type RefusalState = 'open' | 'locked' | 'allow' | 'owner';

export function refusalPresentation(row: { open: boolean; locked: boolean; can_allow: boolean }): RefusalState {
  if (row.open) return 'open';
  if (row.locked) return 'locked';
  if (row.can_allow) return 'allow';
  return 'owner';
}
