// The notifications of this device: the browser part. The rules are in
// lib/push.ts; the service worker (web/sw.js) shows them.

import { api, call } from '../api/client';
import { keyBytes, type PushFacts, type Shown } from '../lib/push';

const nav = navigator as Navigator & { standalone?: boolean };

const isApple = (): boolean => /iPhone|iPad|iPod/.test(nav.userAgent) || (nav.platform === 'MacIntel' && nav.maxTouchPoints > 1);

const isApp = (): boolean => nav.standalone === true || window.matchMedia('(display-mode: standalone)').matches;

async function registration(): Promise<ServiceWorkerRegistration | null> {
  if (!('serviceWorker' in nav) || !('PushManager' in window) || !('Notification' in window)) return null;
  return (await nav.serviceWorker.getRegistration()) ?? null;
}

/** What the browser says; `node` is the address that the node has. */
export async function pushFacts(node: string | null): Promise<PushFacts> {
  const reg = await registration();
  const sub = await reg?.pushManager.getSubscription();
  return {
    supported: !!reg,
    apple: isApple(),
    app: isApp(),
    permission: reg ? Notification.permission : 'default',
    here: sub?.endpoint ?? null,
    node,
  };
}

/** Gives the node a new address of this browser. */
export async function subscribe(key: string): Promise<void> {
  const reg = await registration();
  if (!reg) throw new Error('This browser cannot get notifications from Ether.');
  // An old address can belong to another key.
  await (await reg.pushManager.getSubscription())?.unsubscribe();
  const sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: keyBytes(key) });
  const { endpoint, keys } = sub.toJSON();
  await call(
    api.PUT('/me/push', {
      body: { endpoint: endpoint!, p256dh: keys!.p256dh!, auth: keys!.auth!, origin: window.location.origin },
    }),
  );
}

/** Asks the person. Call it in the tap itself: later, Safari refuses it. */
export const askPermission = (): Promise<NotificationPermission> => Notification.requestPermission();

/** Turns the notifications on, if the person said yes. A "no" shows as the state "blocked". */
export async function turnOn({ key, answer }: { key: string; answer: Promise<NotificationPermission> }): Promise<void> {
  if ((await answer) === 'granted') await subscribe(key);
}

/** After a sign-out nothing of the person stays on the device. */
export async function clearShown(): Promise<void> {
  setBadge(0);
  await closeNotifications((await shown()).map((n) => n.tag));
}

export async function turnOff(): Promise<void> {
  await call(api.DELETE('/me/push'));
  await (await (await registration())?.pushManager.getSubscription())?.unsubscribe();
}

/** The number on the app icon. Only with notifications: without them it would stay wrong while Ether is closed. */
export function setBadge(n: number): void {
  if (!('setAppBadge' in nav) || !('Notification' in window) || Notification.permission !== 'granted') return;
  void nav.setAppBadge(n).catch(() => undefined);
}

export async function shown(): Promise<Shown[]> {
  const list = await (await registration())?.getNotifications();
  return (list ?? []).map((n) => {
    // web/sw.js puts the page in the data; what Safari shows itself has none.
    const to = (n.data as { navigate?: string } | null)?.navigate;
    return { tag: n.tag, path: to ? new URL(to, window.location.origin).pathname : null };
  });
}

export async function closeNotifications(tags: string[]): Promise<void> {
  const list = await (await registration())?.getNotifications();
  for (const n of list ?? []) if (tags.includes(n.tag)) n.close();
}
