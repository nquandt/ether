import type { SetupState } from '../api/client';
import { useSetup } from '../api/hooks';
import { useIsPhone } from '../lib/format';
import { useCtx } from './me';

/** What is done of the setup, while the owner still has the list; else undefined. */
export function useSetupList(): SetupState | undefined {
  const { me } = useCtx();
  const setup = useSetup().data;
  return me.person.owner && setup && !setup.checklist_done ? setup : undefined;
}

/** The page `path` is the setup: it offers no other work, so no Quick chat. */
export function useSettingUp(path: string): boolean {
  const phone = useIsPhone();
  return useSetupList() !== undefined && ['/', '/setup/token', ...(phone ? ['/threads'] : [])].includes(path);
}
