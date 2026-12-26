import { useEffect, useSyncExternalStore } from 'react';
import { useLocation, useRouter } from '@tanstack/react-router';
import { api, call } from '../api/client';
import { needsYou, useCards, useInbox } from '../api/hooks';
import { doneTags, mustRenew, pathOf } from '../lib/push';
import { closeNotifications, pushFacts, setBadge, shown, subscribe } from '../pwa/push';

const onFocus = (change: () => void) => {
  window.addEventListener('focus', change);
  window.addEventListener('blur', change);
  return () => {
    window.removeEventListener('focus', change);
    window.removeEventListener('blur', change);
  };
};

/**
 * Keeps the notifications of this device right while Ether is open: a tap
 * opens the page, the number on the icon is the number of the Inbox, those of
 * items that are done go away, and a changed address goes to the node.
 */
export function Notifications({ live }: { live: boolean }) {
  const router = useRouter();
  const inbox = useInbox();
  const cards = useCards();
  const path = useLocation({ select: (l) => l.pathname });
  // The page that the person looks at: a page behind another window is none.
  const here = useSyncExternalStore(onFocus, () => document.hasFocus()) ? path : null;

  useEffect(() => {
    if (!('serviceWorker' in navigator)) return;
    const open = (e: MessageEvent) => {
      const path = pathOf(e.data);
      if (path) router.history.push(path);
    };
    navigator.serviceWorker.addEventListener('message', open);
    return () => navigator.serviceWorker.removeEventListener('message', open);
  }, [router]);

  useEffect(() => {
    if (!live) return;
    void (async () => {
      // A browser that never allowed notifications has nothing to keep.
      if ((await pushFacts(null)).permission !== 'granted') return;
      const node = await call(api.GET('/me/push'));
      if (mustRenew(await pushFacts(node.endpoint ?? null))) await subscribe(node.key);
    })().catch(() => undefined);
  }, [live]);

  // Only with fresh data: the kept copy does not have the newest items.
  const fresh = live && inbox.isFetchedAfterMount && cards.isFetchedAfterMount;
  const read = Math.min(inbox.dataUpdatedAt, cards.dataUpdatedAt);
  useEffect(() => {
    if (!fresh) return;
    const open = [...needsYou(inbox.data), ...(cards.data ?? [])].map((i) => i.id);
    setBadge(open.length);
    void shown()
      .then((list) => closeNotifications(doneTags(list, open, here)))
      .catch(() => undefined);
  }, [fresh, read, inbox.data, cards.data, here]);
  return null;
}
