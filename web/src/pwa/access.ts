// A sign-in proxy in front of the node (Cloudflare Access, or any proxy that
// sends the browser to a login page) whose session ran out.
//
// Such a proxy answers every request with a redirect to its login page on
// another origin. A fetch that follows it fails like a lost connection (a CORS
// error), so the app took it for "no node" and showed the read-only copy. Here
// the API calls do not follow redirects (redirect: 'manual'): the node's API
// never redirects a call, so a redirect means a sign-in proxy. A call that
// fails with no answer while the device is online is checked once more with a
// static file of the app: if that is redirected too, it is the proxy.
//
// Nothing here names a proxy, a team domain or a host: the same code runs on
// localhost, a LAN, Tailscale or behind Access, and only reacts to what the
// answers say.

/** What a failed or odd answer says. */
export type AnswerInfo = {
  /** Response.type: 'opaqueredirect' for a redirect not followed. */
  type: string;
  status: number;
  contentType: string | null;
  redirected: boolean;
  /** The URL of the answer (after redirects, if any were followed). */
  url: string;
};

export function answerInfo(res: Response): AnswerInfo {
  return {
    type: res.type,
    status: res.status,
    contentType: res.headers.get('content-type'),
    redirected: res.redirected,
    url: res.url,
  };
}

/**
 * Whether an answer to a call of this app comes from a sign-in proxy: a
 * redirect (seen or not followed), an answer from another origin, or a 401 or
 * 403 that is not the node's JSON error.
 */
export function isSignInAnswer(a: AnswerInfo, origin: string): boolean {
  if (a.type === 'opaqueredirect') return true;
  if (a.status >= 300 && a.status < 400) return true;
  if (a.url && sameOrigin(a.url, origin) === false) return true;
  const json = (a.contentType ?? '').toLowerCase().includes('json');
  return (a.status === 401 || a.status === 403) && !json;
}

function sameOrigin(url: string, origin: string): boolean | null {
  try {
    return new URL(url, origin).origin === origin;
  } catch {
    return null;
  }
}

/** The answer of the static file that tells a proxy from a node that is off. */
export type Probe = 'sign-in' | 'answer' | 'none';

/**
 * What a call that got no answer means: 'access' when the device is online and
 * the static file is redirected to a sign-in page too; 'offline' otherwise (no
 * node, or no connection), as before.
 */
export function classifyNoAnswer(online: boolean, probe: Probe): 'access' | 'offline' {
  return online && probe === 'sign-in' ? 'access' : 'offline';
}

/** A call stopped by a sign-in proxy whose session ran out. */
export class AccessError extends Error {
  constructor(public host: string) {
    super(`Your sign-in to ${host} expired.`);
  }
}

export type AccessFetchDeps = {
  fetch: (req: Request) => Promise<Response>;
  origin: string;
  host: string;
  online: () => boolean;
  probe: () => Promise<Probe>;
};

/**
 * The fetch of the API client: no redirects followed, and an AccessError for
 * an answer of a sign-in proxy, so the app shows "Sign in again" and not the
 * offline banner.
 */
export function accessFetch(d: AccessFetchDeps): (req: Request) => Promise<Response> {
  return async (req) => {
    let res: Response;
    try {
      res = await d.fetch(new Request(req, { redirect: 'manual' }));
    } catch (e) {
      // A cancelled call (AbortError) says nothing; no answer is a TypeError.
      if (!(e instanceof TypeError)) throw e;
      const online = d.online();
      if (classifyNoAnswer(online, online ? await d.probe() : 'none') === 'access') throw new AccessError(d.host);
      throw e;
    }
    if (isSignInAnswer(answerInfo(res), d.origin)) throw new AccessError(d.host);
    return res;
  };
}

/** The static file of the probe; the service worker never answers it. */
export const PROBE_PATH = '/version.json';

/** Fetches the probe file the way the API calls go: no redirects followed. */
export async function probeOnce(origin: string, f: typeof fetch = fetch): Promise<Probe> {
  try {
    const res = await f(`${PROBE_PATH}?probe=${Date.now()}`, {
      cache: 'no-store',
      redirect: 'manual',
      credentials: 'same-origin',
    });
    return isSignInAnswer(answerInfo(res), origin) ? 'sign-in' : 'answer';
  } catch {
    return 'none';
  }
}

/** The query parameter that marks a return from "Sign in again". */
export const REAUTH_PARAM = 'reauth';

/**
 * Where "Sign in again" goes: the page the person is on, on this origin, as a
 * top-level navigation. The proxy catches it, sends the browser to its login,
 * and back to this same URL after. A same-origin URL keeps an installed app
 * (an iPhone home-screen app) in its own window. No login URL of a proxy is
 * built here: that needs the proxy's own ids, and the redirect knows them.
 */
export function reauthTarget(href: string): string {
  const u = new URL(href);
  u.searchParams.set(REAUTH_PARAM, '1');
  return `${u.pathname}${u.search}${u.hash}`;
}

/** The URL without the return mark, or null when it has none. */
export function withoutReauthMark(href: string): string | null {
  const u = new URL(href);
  if (!u.searchParams.has(REAUTH_PARAM)) return null;
  u.searchParams.delete(REAUTH_PARAM);
  return `${u.pathname}${u.search}${u.hash}`;
}
