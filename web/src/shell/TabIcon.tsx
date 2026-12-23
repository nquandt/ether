import { useEffect } from 'react';
import { useQuery } from '@tanstack/react-query';
import type { MeInfo, SetupState } from '../api/client';
import { keys } from '../api/hooks';
import { iconHref } from '../lib/logo';

const LINKS = 'link[rel="icon"], link[rel="apple-touch-icon"], link[rel="manifest"]';

/**
 * Points the page at the icons in the colors of this Ether, so a change shows
 * at once. The node already serves the right ones to a new page. Like
 * TabTitle, it makes no request of its own.
 */
export function TabIcon() {
  const me = useQuery<MeInfo>({ queryKey: keys.me, enabled: false });
  const setup = useQuery<SetupState>({ queryKey: keys.setup, enabled: false });
  const known = me.data ? me.data.deployment.logo : setup.data?.logo;
  const background = known?.background;
  const mark = known?.mark;
  useEffect(() => {
    for (const l of document.querySelectorAll<HTMLLinkElement>(LINKS)) {
      const now = l.getAttribute('href') ?? '';
      // An icon that a browser extension put there is not ours.
      if (!now.startsWith('/')) continue;
      const path = now.split('?')[0]!;
      const href = iconHref(path, background && mark ? { background, mark } : null);
      if (now !== href) l.setAttribute('href', href);
    }
  }, [background, mark]);
  return null;
}
