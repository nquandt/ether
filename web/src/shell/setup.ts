import { useSearch } from '@tanstack/react-router';
import type { SetupState } from '../api/client';
import { useSetup } from '../api/hooks';
import { useIsPhone } from '../lib/format';
import { useCtx } from './me';

/**
 * What is done of the setup, while the owner still has the list; else undefined.
 * "Ask <agent>" shows the composer, also while the setup is not done.
 */
export function useSetupList(): SetupState | undefined {
  const { me } = useCtx();
  const { agent } = useSearch({ strict: false }) as { agent?: string };
  const setup = useSetup().data;
  return !agent && me.person.owner && setup && !setup.checklist_done ? setup : undefined;
}

/** The page `path` is the setup: it offers no other work, so no Quick chat. */
export function useSettingUp(path: string): boolean {
  const phone = useIsPhone();
  return useSetupList() !== undefined && ['/', '/setup/token', ...(phone ? ['/threads'] : [])].includes(path);
}
