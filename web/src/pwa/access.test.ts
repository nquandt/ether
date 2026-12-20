import { describe, expect, it } from 'vitest';
import {
  AccessError,
  accessFetch,
  classifyNoAnswer,
  isSignInAnswer,
  probeOnce,
  reauthTarget,
  withoutReauthMark,
  type AnswerInfo,
  type Probe,
} from './access';

const origin = 'https://ether.example.com';
const json: AnswerInfo = { type: 'basic', status: 200, contentType: 'application/json', redirected: false, url: `${origin}/api/v1/me` };

/** A stand-in for a Response; Node cannot make an opaque redirect. */
function answer(a: Partial<AnswerInfo>): Response {
  const x = { ...json, ...a };
  return {
    type: x.type,
    status: x.status,
    ok: x.status >= 200 && x.status < 300,
    redirected: x.redirected,
    url: x.url,
    headers: new Headers(x.contentType ? { 'content-type': x.contentType } : {}),
  } as unknown as Response;
}

describe('isSignInAnswer', () => {
  it('takes a redirect for a sign-in proxy', () => {
    expect(isSignInAnswer({ ...json, type: 'opaqueredirect', status: 0, url: '' }, origin)).toBe(true);
    expect(isSignInAnswer({ ...json, status: 302, contentType: null }, origin)).toBe(true);
    expect(isSignInAnswer({ ...json, redirected: true, url: 'https://team.example.net/cdn-cgi/access/login' }, origin)).toBe(true);
  });

  it('takes a 401 or 403 that is not JSON for a proxy, and the node error for the node', () => {
    expect(isSignInAnswer({ ...json, status: 403, contentType: 'text/html' }, origin)).toBe(true);
    expect(isSignInAnswer({ ...json, status: 401, contentType: null }, origin)).toBe(true);
    expect(isSignInAnswer({ ...json, status: 401 }, origin)).toBe(false);
    expect(isSignInAnswer({ ...json, status: 403 }, origin)).toBe(false);
  });

  it('leaves plain answers and node errors alone', () => {
    expect(isSignInAnswer(json, origin)).toBe(false);
    expect(isSignInAnswer({ ...json, status: 502, contentType: 'text/html' }, origin)).toBe(false);
    expect(isSignInAnswer({ ...json, status: 404 }, origin)).toBe(false);
    expect(isSignInAnswer({ ...json, url: '' }, origin)).toBe(false);
  });
});

describe('classifyNoAnswer', () => {
  it('is the proxy only when online and the static file is redirected too', () => {
    expect(classifyNoAnswer(true, 'sign-in')).toBe('access');
    expect(classifyNoAnswer(true, 'answer')).toBe('offline');
    expect(classifyNoAnswer(true, 'none')).toBe('offline');
    expect(classifyNoAnswer(false, 'sign-in')).toBe('offline');
  });
});

describe('accessFetch', () => {
  const make = (result: () => Promise<Response>, opts: { online?: boolean; probe?: Probe } = {}) => {
    const seen: Request[] = [];
    let probes = 0;
    const f = accessFetch({
      fetch: (r) => {
        seen.push(r);
        return result();
      },
      origin,
      host: 'ether.example.com',
      online: () => opts.online ?? true,
      probe: () => {
        probes++;
        return Promise.resolve(opts.probe ?? 'answer');
      },
    });
    return { f, seen, probes: () => probes };
  };
  const req = () => new Request(`${origin}/api/v1/me`);

  it('follows no redirect, and passes plain answers through', async () => {
    const ok = answer({});
    const t = make(() => Promise.resolve(ok));
    await expect(t.f(req())).resolves.toBe(ok);
    expect(t.seen[0]?.redirect).toBe('manual');
    expect(t.probes()).toBe(0);
  });

  it('gives an AccessError for a redirected call', async () => {
    const t = make(() => Promise.resolve(answer({ type: 'opaqueredirect', status: 0, url: '' })));
    const e = await t.f(req()).catch((x: unknown) => x);
    expect(e).toBeInstanceOf(AccessError);
    expect((e as AccessError).message).toBe('Your sign-in to ether.example.com expired.');
  });

  it('keeps the node error answers as they are', async () => {
    const t = make(() => Promise.resolve(answer({ status: 401 })));
    await expect(t.f(req())).resolves.toMatchObject({ status: 401 });
  });

  it('on no answer while online, asks the probe: redirected means the proxy', async () => {
    const t = make(() => Promise.reject(new TypeError('Failed to fetch')), { probe: 'sign-in' });
    await expect(t.f(req())).rejects.toBeInstanceOf(AccessError);
    expect(t.probes()).toBe(1);
  });

  it('on no answer with the probe answered or failed, stays a lost connection', async () => {
    for (const probe of ['answer', 'none'] as const) {
      const t = make(() => Promise.reject(new TypeError('Failed to fetch')), { probe });
      await expect(t.f(req())).rejects.toBeInstanceOf(TypeError);
    }
  });

  it('does not probe while the device is offline, nor for a cancelled call', async () => {
    const off = make(() => Promise.reject(new TypeError('Failed to fetch')), { online: false, probe: 'sign-in' });
    await expect(off.f(req())).rejects.toBeInstanceOf(TypeError);
    expect(off.probes()).toBe(0);
    const abort = new DOMException('aborted', 'AbortError');
    const cancelled = make(() => Promise.reject(abort), { probe: 'sign-in' });
    await expect(cancelled.f(req())).rejects.toBe(abort);
    expect(cancelled.probes()).toBe(0);
  });
});

describe('probeOnce', () => {
  it('fetches the static file with no redirect followed and reads the answer', async () => {
    let init: RequestInit | undefined;
    const f = ((_: string, i?: RequestInit) => {
      init = i;
      return Promise.resolve(answer({ type: 'opaqueredirect', status: 0, url: '' }));
    }) as typeof fetch;
    await expect(probeOnce(origin, f)).resolves.toBe('sign-in');
    expect(init?.redirect).toBe('manual');
    expect(init?.cache).toBe('no-store');
    await expect(probeOnce(origin, (() => Promise.resolve(answer({}))) as typeof fetch)).resolves.toBe('answer');
    await expect(probeOnce(origin, (() => Promise.reject(new TypeError('x'))) as typeof fetch)).resolves.toBe('none');
  });
});

describe('the reauth target', () => {
  it('is the same page on this origin, marked', () => {
    expect(reauthTarget(`${origin}/threads/s1/t1`)).toBe('/threads/s1/t1?reauth=1');
    expect(reauthTarget(`${origin}/work?tab=open#x`)).toBe('/work?tab=open&reauth=1#x');
    expect(reauthTarget(`${origin}/?reauth=1`)).toBe('/?reauth=1');
  });

  it('never names another origin', () => {
    expect(reauthTarget('https://ether.example.com/').startsWith('/')).toBe(true);
  });

  it('loses the mark after the return', () => {
    expect(withoutReauthMark(`${origin}/threads/s1/t1?reauth=1`)).toBe('/threads/s1/t1');
    expect(withoutReauthMark(`${origin}/work?tab=open&reauth=1#x`)).toBe('/work?tab=open#x');
    expect(withoutReauthMark(`${origin}/work`)).toBeNull();
  });
});
