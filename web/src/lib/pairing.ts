import qrcode from 'qrcode-generator';
import { ago } from './format';

/** The link in the QR code: it opens the approval on a signed-in device. */
export function pairLink(origin: string, id: string): string {
  return `${origin.replace(/\/+$/, '')}/pair/${encodeURIComponent(id)}`;
}

/** The request ID of an approval link's path, `/pair/<id>`. */
export function pairIdOf(path: string): string | null {
  const m = /^\/pair\/([^/?#]+)\/?$/.exec(path);
  return m?.[1] ? decodeURIComponent(m[1]) : null;
}

/** "The code expires in 9 min", "… in less than a minute", "The code expired". */
export function expiresText(expires: number, now = Date.now()): string {
  const left = expires - now;
  if (left <= 0) return 'The code expired';
  if (left < 60_000) return 'The code expires in less than a minute';
  // Whole minutes left, at most the 10 of a request: the browser clock may
  // be behind the node's.
  return `The code expires in ${Math.min(10, Math.floor(left / 60_000))} min`;
}

/** The dark modules of a QR code as one SVG path, and its size in modules
 * (with no quiet zone: the white card around it is the quiet zone). */
export function qrPath(text: string): { size: number; path: string } {
  const qr = qrcode(0, 'M');
  qr.addData(text, 'Byte');
  qr.make();
  const size = qr.getModuleCount();
  let path = '';
  for (let r = 0; r < size; r++) {
    for (let c = 0; c < size; c++) {
      if (qr.isDark(r, c)) path += `M${c} ${r}h1v1h-1z`;
    }
  }
  return { size, path };
}

/** The two ways to sign in on a deployment that has an owner. */
export type Way = 'approve' | 'code';

/** What the new device shows while it waits for an approval. */
export type PairView =
  | { step: 'starting' }
  | { step: 'waiting'; id: string; code: string; expires: number }
  | { step: 'signed_in'; name: string }
  | { step: 'denied' }
  | { step: 'expired' }
  | { step: 'failed'; error: unknown };

export type PairEvent =
  | { type: 'started'; id: string; code: string; expires: number }
  | { type: 'status'; outcome: 'pending' | 'signed_in' | 'denied' | 'expired'; name?: string }
  | { type: 'tick'; now: number }
  | { type: 'error'; error: unknown }
  | { type: 'restart' };

/**
 * The state of the new device's pairing panel. A status answer moves a
 * waiting request on; a clock tick past the expiry ends it; a restart asks
 * for a new request. Answers for an ended request change nothing.
 */
export function pairStep(v: PairView, e: PairEvent): PairView {
  switch (e.type) {
    case 'restart':
      return { step: 'starting' };
    case 'started':
      return v.step === 'starting' ? { step: 'waiting', id: e.id, code: e.code, expires: e.expires } : v;
    case 'error':
      return v.step === 'starting' || v.step === 'waiting' ? { step: 'failed', error: e.error } : v;
    case 'tick':
      return v.step === 'waiting' && e.now >= v.expires ? { step: 'expired' } : v;
    case 'status':
      if (v.step !== 'waiting') return v;
      if (e.outcome === 'signed_in') return { step: 'signed_in', name: e.name ?? '' };
      if (e.outcome === 'denied') return { step: 'denied' };
      if (e.outcome === 'expired') return { step: 'expired' };
      return v;
  }
}

/** The detail line of a pairing request on a signed-in device:
 * "Safari on iPhone · 2m ago · code K7F-29Q". */
export function requestLine(r: { label: string; created: number; code: string }, now = Date.now()): string {
  const a = ago(r.created, now);
  const when = a === 'now' ? 'just now' : /^\d+[mh]$/.test(a) ? `${a} ago` : a;
  return [r.label, when, `code ${r.code}`].filter(Boolean).join(' · ');
}

/** The title and detail of a device row: its name or label, then
 * "This device · Safari on iPhone · signed in 12 Dec · used 2h ago". */
export function deviceRow(
  d: { label: string; name?: string | null; created: number; last_used: number; this_device: boolean },
  now = Date.now(),
): { title: string; detail: string } {
  const title = d.name?.trim() || d.label;
  const parts: string[] = [];
  if (d.this_device) parts.push('This device');
  if (d.name?.trim()) parts.push(d.label);
  const signed = ago(d.created, now);
  parts.push(`signed in ${agoWords(signed)}`);
  // Use is recorded once a day: "today" is as exact as it gets.
  const used = now - d.last_used < 86_400_000 ? 'used today' : `used ${agoWords(ago(d.last_used, now))}`;
  if (!d.this_device) parts.push(used);
  return { title, detail: parts.join(' · ') };
}

function agoWords(a: string): string {
  if (a === 'now') return 'just now';
  if (/^\d+[mh]$/.test(a)) return `${a} ago`;
  if (a === 'Yesterday') return 'yesterday';
  return a;
}
