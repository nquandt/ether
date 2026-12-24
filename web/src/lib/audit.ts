import type { AuditEntry, AuditFilter } from '../api/client';
import { capital, plural } from './format';

/** The audit page: its filters, its lines and its file links. Pure functions. */

const HOUR = 3_600_000;

export const TIMES = [
  { value: 'day', label: 'Last 24 hours', ms: 24 * HOUR },
  { value: 'week', label: 'Last 7 days', ms: 7 * 24 * HOUR },
  { value: 'month', label: 'Last 30 days', ms: 30 * 24 * HOUR },
  { value: 'all', label: 'All that Ether keeps', ms: null },
] as const;
export type AuditTime = (typeof TIMES)[number]['value'];

export const KINDS = [
  { value: '', label: 'All kinds' },
  { value: 'model', label: 'Model calls' },
  { value: 'git', label: 'Git calls' },
  { value: 'network', label: 'Network connections' },
  { value: 'tool', label: 'Ether tools' },
] as const;

export const RESULTS = [
  { value: '', label: 'All results' },
  { value: 'ok', label: 'OK' },
  { value: 'failed', label: 'Refused or failed' },
] as const;

/** What a person picked: '' is no filter. */
export type AuditPick = {
  person: string;
  agent: string;
  project: string;
  kind: (typeof KINDS)[number]['value'];
  result: (typeof RESULTS)[number]['value'];
  time: AuditTime;
};

export const NO_PICK: AuditPick = { person: '', agent: '', project: '', kind: '', result: '', time: 'week' };

/** The filter for the API. `now` is the time of the pick, so that the pages of one list fit together. */
export function auditFilter(p: AuditPick, now: number): AuditFilter {
  const ms = TIMES.find((t) => t.value === p.time)?.ms;
  return {
    ...(p.person && { person: p.person }),
    ...(p.agent && { agent: p.agent }),
    ...(p.project && { project: p.project }),
    ...(p.kind && { kind: p.kind }),
    ...(p.result && { result: p.result }),
    ...(ms && { from: now - ms }),
  };
}

/** The address of the file with all that the filter takes. */
export function exportHref(f: AuditFilter, format: 'csv' | 'json'): string {
  const q = new URLSearchParams({ format });
  for (const [k, v] of Object.entries(f)) if (v != null) q.set(k, String(v));
  return `/api/v1/audit/export?${q}`;
}

const DONE: Record<string, string> = { call: 'Called', refs: 'Read the branches of', fetch: 'Fetched', push: 'Pushed to', connect: 'Connected to', tool: 'Used the tool' };
const TRIED: Record<string, string> = { call: 'Called', refs: 'Asked for the branches of', fetch: 'Tried to fetch', push: 'Tried to push to', connect: 'Tried to connect to', tool: 'Tried the tool' };

/** What was done: "Pushed to github.com/acme/app". */
export function auditTitle(e: AuditEntry): string {
  return `${(e.ok ? DONE : TRIED)[e.action] ?? e.action} ${e.target}`;
}

/** Who did it, and where: "Rook for Ana · Billing". */
export function auditWho(e: AuditEntry): string {
  const person = e.person && (e.person_name ?? 'Someone');
  const agent = e.agent && (e.agent_name ?? 'An agent');
  const who = agent && person ? `${agent} for ${person}` : agent || person || 'Unknown';
  return e.project_name ? `${who} · ${e.project_name}` : who;
}

export function bytes(n: number): string {
  if (n < 1000) return plural(n, 'byte');
  if (n < 1e6) return `${(n / 1000).toFixed(1)} KB`;
  return `${(n / 1e6).toFixed(1)} MB`;
}

/** Millionths of a dollar: a model call often costs less than one cent. */
export function dollars(micros: number): string {
  if (micros > 0 && micros < 100) return 'less than $0.0001';
  return `$${(micros / 1e6).toFixed(micros < 1e6 ? 4 : 2)}`;
}

/** The other facts of an entry, each with its name. */
export function auditFacts(e: AuditEntry): [string, string][] {
  const out: [string, string][] = [['Time', new Date(e.created).toLocaleString()]];
  out.push(['Result', capital(e.result)]);
  if (e.tokens != null) out.push(['Tokens', e.tokens.toLocaleString()]);
  if (e.cost_micros != null) out.push(['Cost at list prices', dollars(e.cost_micros)]);
  if (e.ms != null) out.push(['Took', e.ms < 1000 ? `${e.ms} ms` : `${(e.ms / 1000).toFixed(1)} s`]);
  if (e.bytes_up != null) out.push(['Sent', bytes(e.bytes_up)]);
  if (e.bytes_down != null) out.push(['Received', bytes(e.bytes_down)]);
  out.push(['Run', e.run]);
  return out;
}

export function keepText(days: number): string {
  return days > 0 ? `Ether deletes an entry after ${plural(days, 'day')}.` : 'Ether does not delete entries.';
}
