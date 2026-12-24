// The Nodes page: what a node leads, its sandboxes and its certificate, in words.

const DAY = 86_400_000;
/** A certificate that ends sooner needs a look (CERT_WARN_MS in system.rs). */
const SOON = 30 * DAY;

/**
 * What a node leads: projects, agents and people, by name. The spaces that
 * Ether itself keeps (`shared`) and the ones this person cannot name are not
 * listed; a node with only these leads the shared data.
 */
export function leadsText(ids: string[], name: (id: string) => string | undefined): string {
  const names = ids.map(name).filter((n): n is string => !!n);
  if (names.length > 0) return [...new Set(names)].join(', ');
  return ids.length > 0 ? 'Shared data' : 'Nothing now';
}

/** "2 of 4 in use", or that it offers none. */
export function slotsText(n: { slots?: number | null; running?: number | null }): string {
  return n.slots == null ? 'None' : `${n.running ?? 0} of ${n.slots} in use`;
}

/** How long a certificate is still good, and whether that needs a look. */
export function certText(expires: number | null | undefined, now: number): { text: string; soon: boolean } | null {
  if (!expires) return null;
  if (expires <= now) return { text: 'certificate expired', soon: true };
  const d = Math.floor((expires - now) / DAY);
  const left = d === 0 ? 'ends today' : `ends in ${d} ${d === 1 ? 'day' : 'days'}`;
  return { text: `certificate ${left}`, soon: expires - now <= SOON };
}
