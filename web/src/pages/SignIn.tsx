import { useState, type ReactNode } from 'react';
import { useSearch } from '@tanstack/react-router';
import { useQueryClient } from '@tanstack/react-query';
import { api, call } from '../api/client';
import { useOidc } from '../api/hooks';
import { useIsPhone } from '../lib/format';
import { ErrorLine, Field } from '../ui/bits';

/** A page outside the app: no sidebar, one centered column. */
export function Bare({ children, side }: { children: ReactNode; side?: ReactNode }) {
  const phone = useIsPhone();
  if (phone) {
    return (
      <div className="o ph t-dark" style={{ height: '100dvh', overflowY: 'auto' }}>
        <div style={{ padding: '24px 20px 40px', display: 'flex', flexDirection: 'column', gap: 8 }}>{children}</div>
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

function ClaimForm({ code: initial }: { code?: string }) {
  const qc = useQueryClient();
  const [code, setCode] = useState(initial ?? '');
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await call(api.POST('/claim', { body: { code, name, email: email || null } }));
      qc.clear();
      window.location.assign('/');
    } catch (err) {
      setError(err);
      setBusy(false);
    }
  };

  return (
    <form className="form" onSubmit={submit} style={{ maxWidth: 420, paddingTop: 10 }}>
      <Field label="Your name">
        <input className="inp" value={name} onChange={(e) => setName(e.target.value)} autoFocus={!!initial} required />
      </Field>
      <Field label="Email" hint="Optional.">
        <input className="inp" type="email" value={email} onChange={(e) => setEmail(e.target.value)} />
      </Field>
      <Field label="Code" hint="The code works one time, for 10 minutes.">
        <input
          className="inp mono"
          value={code}
          onChange={(e) => setCode(e.target.value)}
          placeholder="ABCD-1234"
          autoFocus={!initial}
          required
        />
      </Field>
      <ErrorLine error={error} />
      <div className="acts">
        <button className="f-btn pri lg" disabled={busy || !code.trim() || !name.trim()}>
          Sign in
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
