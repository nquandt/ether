/**
 * The notifications of this device, as Settings shows them (My devices). The
 * browser part is in pwa/push.ts, the node part in crates/ether-notifications.
 */

export type PushFacts = {
  /** The browser has push messages and a service worker for Ether. */
  supported: boolean;
  /** An iPhone or iPad. */
  apple: boolean;
  /** Ether is open as an app and not in a browser tab. */
  app: boolean;
  permission: NotificationPermission;
  /** The address that the browser has now, and the one that the node has. */
  here: string | null;
  node: string | null;
};

export type PushState = 'on' | 'off' | 'blocked' | 'home-screen' | 'unsupported';

export function pushState(f: PushFacts): PushState {
  // Safari on an iPhone gives push messages only to an app on the Home Screen.
  if (!f.supported) return f.apple && !f.app ? 'home-screen' : 'unsupported';
  if (f.permission === 'denied') return 'blocked';
  return f.permission === 'granted' && f.node !== null && f.here === f.node ? 'on' : 'off';
}

/** What Settings says about each state. */
export const pushText: Record<PushState, string> = {
  on: 'This device gets a notification when something needs you: a question, an approval, a review or a problem.',
  off: 'Get a notification on this device when something needs you: a question, an approval, a review or a problem.',
  blocked:
    'Notifications of Ether are blocked on this device. Allow them in the settings of the browser or of the device, and come back here.',
  'home-screen':
    'On an iPhone or iPad, notifications work only when Ether is on the Home Screen. In Safari, use Share and then "Add to Home Screen". Open Ether from there and turn the notifications on here.',
  unsupported: 'This browser cannot get notifications from Ether.',
};

/**
 * Whether the browser must give the node a new address: the notifications are
 * on at the node, and the browser has another address or none.
 */
export const mustRenew = (f: PushFacts): boolean =>
  f.supported && f.permission === 'granted' && f.node !== null && f.here !== f.node;

/** A key in the form that the browser takes. */
export function keyBytes(key: string): Uint8Array<ArrayBuffer> {
  const text = atob(key.replace(/-/g, '+').replace(/_/g, '/'));
  return Uint8Array.from(text, (c) => c.charCodeAt(0));
}

/** The page of a message of the service worker, if it is one of Ether. */
export function pathOf(data: unknown): string | null {
  const m = data as { type?: unknown; path?: unknown } | null;
  if (m?.type !== 'ether-open' || typeof m.path !== 'string') return null;
  return m.path.startsWith('/') && !m.path.startsWith('//') ? m.path : null;
}

export type Shown = {
  tag: string;
  /** The page that a tap opens, if the browser tells it. */
  path: string | null;
};

/**
 * The notifications that are done: their item needs the person no more. The
 * end of a turn and a question of a local session have no item (their tag
 * starts with "nt_"): these are done when the person is on their thread.
 */
export const doneTags = (shown: Shown[], open: string[], here: string | null): string[] =>
  shown.filter((n) => (n.tag.startsWith('nt_') ? n.path !== null && n.path === here : n.tag !== 'test' && !open.includes(n.tag))).map((n) => n.tag);
