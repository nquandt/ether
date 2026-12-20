// The rules of the in-app updater (./updater.ts). No DOM here, so the tests
// run them in plain Node.

/** What the updater knows of the answer to `GET /version.json`. */
export type VersionResponse = {
  ok: boolean;
  status: number;
  /** Response.type: 'basic' for a same-origin answer, 'opaqueredirect' with redirect: 'manual'. */
  type: string;
  redirected: boolean;
  contentType: string | null;
};

/**
 * The build id in a `/version.json` answer, or null for "no information".
 * A sign-in proxy in front of the node (Cloudflare Access) answers an expired
 * session with a redirect or a login page: a redirect, an opaque answer, a
 * status other than 200, a body that is not JSON, or JSON with no `build`
 * string all count as no information, never as a new build.
 */
export function parseVersion(res: VersionResponse, body: unknown): string | null {
  if (!res.ok || res.status !== 200 || res.redirected) return null;
  if (res.type !== 'basic') return null;
  if (!(res.contentType ?? '').toLowerCase().includes('json')) return null;
  if (typeof body !== 'object' || body === null) return null;
  const id = (body as { build?: unknown }).build;
  return typeof id === 'string' && id.trim() !== '' ? id : null;
}

/** Build ids are opaque: any other id counts, so a rollback is picked up too. */
export function isOtherBuild(current: string, remote: string | null): boolean {
  return remote !== null && remote !== current;
}

/** Kept in sessionStorage just before the updater reloads for a build. */
export type ReloadAttempt = { target: string; from: string };

export function parseAttempt(raw: string | null): ReloadAttempt | null {
  if (!raw) return null;
  try {
    const v = JSON.parse(raw) as Partial<ReloadAttempt>;
    return typeof v.target === 'string' && typeof v.from === 'string' ? { target: v.target, from: v.from } : null;
  } catch {
    return null;
  }
}

/**
 * The loop guard: at most one automatic reload per (running build, new build)
 * in a session. If the page comes back on the old build after that reload (a
 * stale cache served the old page), it does not reload again; the prompt
 * stays, so the person can try by hand.
 */
export function mayAutoReload(attempt: ReloadAttempt | null, current: string, target: string): boolean {
  return !(attempt && attempt.target === target && attempt.from === current);
}

export type ReloadState = {
  /** `/version.json` names another build than the running one. */
  updateKnown: boolean;
  /** No service worker installs or waits: a new one, if any, controls the page. */
  workerSettled: boolean;
  /** The app is in the background. */
  hidden: boolean;
  /** A reload would lose something: a draft, an open form, a message on its way. */
  busy: boolean;
  /** The app has just started or come back, and the person has not touched it yet. */
  untouched: boolean;
  /** The loop guard allows an automatic reload for this build. */
  autoReloadAllowed: boolean;
};

/**
 * - 'none': nothing to do.
 * - 'wait': a new build is known, but its worker still installs; decide again
 *   when it takes over.
 * - 'reload': reload now.
 * - 'prompt': keep the page and show "A new version of Ether is ready · Reload".
 */
export type ReloadDecision = 'none' | 'wait' | 'reload' | 'prompt';

export function decideReload(s: ReloadState): ReloadDecision {
  if (!s.updateKnown) return 'none';
  if (!s.workerSettled) return 'wait';
  if (!s.autoReloadAllowed || s.busy) return 'prompt';
  if (s.hidden || s.untouched) return 'reload';
  return 'prompt';
}
