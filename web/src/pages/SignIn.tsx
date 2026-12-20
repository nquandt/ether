import { useState, type ReactNode } from 'react';
import { useSearch } from '@tanstack/react-router';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { api, call } from '../api/client';
import { useOidc } from '../api/hooks';
import { useIsPhone } from '../lib/format';
import { looksLikeCode, normalizeCode } from '../lib/settings';
import { ErrorLine, Field } from '../ui/bits';

/** A page outside the app: no sidebar, one centered column. */
export function Bare({ children, side }: { children: ReactNode; side?: ReactNode }) {
  const phone = useIsPhone();
  if (phone) {
    return (
      <div className="o ph-app no-tabs t-dark">
        <div className="scroll">
          <div style={{ padding: '24px 20px 40px', display: 'flex', flexDirection: 'column', gap: 8 }}>{children}</div>
        </div>
      </div>
    );
  }
  return (
    <div className="o f-desk t-dark">
      <aside className="f-side">
        <div className="f-brand">
          <span className="f-mark">e</span>
          <span style={{ flex: 1 }}>Ether</span>
        </div>
        {side}
      </aside>
      <div className="f-panel">
        <div className="f-col scroll" style={{ alignItems: 'center' }}>
          <div style={{ width: '100%', maxWidth: 640, padding: '72px 24px 40px', display: 'flex', flexDirection: 'column', gap: 8 }}>
            {children}
          </div>
        </div>
      </div>
    </div>
  );
}

/**
 * The code first. The node says what the code does before it is used: a
 * new person (the first claim, or an invite) gives a name; a returning owner
 * goes straight in.
 */
function ClaimForm({ code: initial }: { code?: string }) {
  const qc = useQueryClient();
  const [code, setCode] = useState(initial ?? '');
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [welcome, setWelcome] = useState<string | null>(null);
  const norm = normalizeCode(code);
  const check = useQuery({
    queryKey: ['claim-check', norm],
    queryFn: () => call(api.POST('/claim/check', { body: { code: norm } })),
    enabled: looksLikeCode(norm),
    retry: false,
    staleTime: Infinity,
  });
  const kind = looksLikeCode(norm) ? check.data?.kind : undefined;
  const newPerson = kind === 'new_owner' || kind === 'invite';

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!kind) return;
    setBusy(true);
    setError(null);
    try {
      const p = await call(api.POST('/claim', { body: { code: norm, name: newPerson ? name.trim() : '', email: (newPerson && email.trim()) || null } }));
      qc.clear();
      if (kind === 'owner_sign_in') {
        setWelcome(p.name);
      } else {
        window.location.assign('/');
      }
    } catch (err) {
      setError(err);
      setBusy(false);
    }
  };

  if (welcome !== null) {
    return (
      <div className="form" style={{ maxWidth: 420, paddingTop: 10 }}>
        <p role="status" style={{ fontSize: 17, fontWeight: 600 }}>
          Welcome back, {welcome}.
        </p>
        <p className="muted" style={{ fontSize: 14 }}>
          The code signed you in as the owner of this Ether.
        </p>
        <div className="acts">
          <a className="f-btn pri lg" href="/" autoFocus>
            Continue
          </a>
        </div>
      </div>
    );
  }

  return (
    <form className="form" onSubmit={submit} style={{ maxWidth: 420, paddingTop: 10 }}>
      <Field label="Code" hint="From ether claim, ether setup or an invite. It works one time, for 10 minutes.">
        <input
          className="inp mono"
          value={code}
          onChange={(e) => setCode(e.target.value)}
          placeholder="ABCD-1234"
          autoFocus={!initial}
          autoComplete="one-time-code"
          required
        />
      </Field>
      {looksLikeCode(norm) && check.isFetching && (
        <p className="faint" role="status" style={{ fontSize: 13 }}>
          Checking the code…
        </p>
      )}
      <ErrorLine error={looksLikeCode(norm) ? check.error : null} />
      {kind === 'owner_sign_in' && (
        <p className="muted" role="status" style={{ fontSize: 14 }}>
          An owner code: it signs the owner of this Ether in on this browser.
        </p>
      )}
      {newPerson && (
        <>
          <p className="muted" role="status" style={{ fontSize: 14 }}>
            {kind === 'new_owner' ? 'You become the owner of this Ether.' : 'An invite: you join this Ether as a member.'}
          </p>
          <Field label="Your name" hint="Others in this Ether see it. You can change it later in Settings.">
            <input className="inp" value={name} onChange={(e) => setName(e.target.value)} autoFocus={!!initial} autoComplete="name" required />
          </Field>
          <Field label="Email" hint="Optional.">
            <input className="inp" type="email" value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="email" />
          </Field>
        </>
      )}
      <ErrorLine error={error} />
      <div className="acts">
        <button className="f-btn pri lg" disabled={busy || !kind || (newPerson && !name.trim())}>
          {kind === 'new_owner' ? 'Claim Ether' : kind === 'invite' ? 'Join' : 'Sign in'}
        </button>
      </div>
    </form>
  );
}

/** The URL that starts a sign-in at the OIDC provider. */
export function oidcStart(params: { code?: string; link?: boolean } = {}): string {
  const q = new URLSearchParams();
  if (params.code) q.set('code', params.code);
  if (params.link) q.set('link', 'true');
  const s = q.toString();
  return `/api/v1/oidc/start${s ? `?${s}` : ''}`;
}

/** "Sign in with <provider>" when the deployment has one, and the reason
 * when a sign-in there came back refused. */
function OidcSignIn({ code }: { code?: string }) {
  const oidc = useOidc();
  const error = new URLSearchParams(window.location.search).get('oidc_error');
  return (
    <>
      {error && <p className="err">{error}</p>}
      {oidc.data?.configured && (
        <div className="acts" style={{ paddingTop: 10 }}>
          <a className="f-btn pri lg" href={oidcStart({ code })}>
            Sign in with {oidc.data.name}
          </a>
        </div>
      )}
    </>
  );
}

/** `/claim?code=…`: the link that `ether setup` and `ether claim` print. */
export function Claim() {
  const { code } = useSearch({ from: '/claim' });
  return (
    <Bare>
      <p className="faint" style={{ fontSize: 13 }}>
        Sign in
      </p>
      <h1 style={{ fontSize: 28, lineHeight: '34px', fontWeight: 700, letterSpacing: '-0.02em' }}>Claim Ether</h1>
      <p className="muted" style={{ fontSize: 15, lineHeight: '22px' }}>
        The first person who claims Ether is its owner. A code from an invite makes you a member.
      </p>
      <OidcSignIn code={code} />
      <ClaimForm code={code} />
    </Bare>
  );
}

export function SignIn({ unclaimed }: { unclaimed?: boolean }) {
  return (
    <Bare>
      <h1 style={{ fontSize: 28, lineHeight: '34px', fontWeight: 700, letterSpacing: '-0.02em' }}>Sign in to Ether</h1>
      <p className="muted" style={{ fontSize: 15, lineHeight: '22px' }}>
        {unclaimed
          ? 'Nobody has claimed this Ether yet. On the node, run ether setup. It prints a link and a one-time code.'
          : 'On the node, run ether claim. It prints a one-time code. Paste it here. An owner can also invite you from Settings.'}
      </p>
      <div className="code" style={{ alignSelf: 'flex-start', margin: '6px 0' }}>
        {unclaimed ? 'ether setup' : 'ether claim'}
      </div>
      <OidcSignIn />
      <ClaimForm />
    </Bare>
  );
}
