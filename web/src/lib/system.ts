// The System section of Settings (a company's deployment): the state of the
// services, the sandboxes and the store in plain words.

import type { components } from '../api/schema';
import { agoWords, capital, plural } from './format';
import { certText } from './nodes';

type S = components['schemas'];
export type SystemView = S['SystemView'];
type Service = SystemView['services'][number];

const KIND: Record<NonNullable<Service['kind']>, string> = {
  web: 'Web app',
  gateway: 'Gateway',
  web_and_gateway: 'Web app and gateway',
};

/** What a service is, its version, whether it answers and when its certificate ends: "Gateway · 1.2.0 · on · certificate ends in 60 days". */
export function serviceLine(s: Service, now = Date.now()): string {
  const cert = certText(s.cert_expires, now)?.text;
  return [s.kind ? KIND[s.kind] : 'Service', s.version, s.online ? 'on' : 'does not answer', cert].filter(Boolean).join(' · ');
}

/** "2 running · 1 suspended · 4 runs at the same time at most". */
export function sandboxLine(c: SystemView['sandboxes']): string {
  if (!c) return 'None: no gateway offers sandboxes now';
  return `${c.running} running · ${c.suspended} suspended · ${plural(c.limit, 'run')} at the same time at most`;
}

const STORE: Record<string, string> = { folder: 'A folder', azure: 'Azure Blob', s3: 'S3-compatible' };

/** The kind of the store, when it was last up to date, and whether Ether encrypts it. */
export function storeStateLine(s: SystemView['store']): string {
  const saved = s.in_sync ? 'up to date' : s.last_save ? `last saved ${agoWords(s.last_save)}` : 'not saved yet';
  return `${STORE[s.kind] ?? capital(s.kind)} · ${saved} · ${s.encrypted ? 'encrypted' : 'not encrypted'}`;
}
