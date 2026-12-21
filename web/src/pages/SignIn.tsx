import { useEffect, useReducer, useState, type ReactNode } from 'react';
import { useLocation, useSearch } from '@tanstack/react-router';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { api, call } from '../api/client';
import { useOidc, useSetup } from '../api/hooks';
import { useIsPhone, useTheme } from '../lib/format';
import { expiresText, pairLink, pairStep, qrPath, type Way } from '../lib/pairing';
import { looksLikeCode, normalizeCode } from '../lib/settings';
import { ErrorLine, Field } from '../ui/bits';
import { LogoMark } from '../ui/Logo';

/** A page outside the app: no sidebar, one centered column. */
export function Bare({ children, side }: { children: ReactNode; side?: ReactNode }) {
  const phone = useIsPhone();
  const theme = useTheme();
  if (phone) {
    return (
      <div className={`o ph-app no-tabs ${theme}`}>
        <div className="scroll">
          <div style={{ padding: '24px 20px 40px', display: 'flex', flexDirection: 'column', gap: 8 }}>{children}</div>
        </div>
      </div>
    );
  }
  return (
    <div className={`o f-desk ${theme}`}>
      <aside className="f-side">
        <div className="f-brand">
          <span className="f-mark">
            <LogoMark size={20} />
          </span>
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
      <Field
        label="Code"
        hint={
          <>
            From <code className="cmd">ether claim</code> on the node, or from an invite. It works one time, for 10
            minutes.
          </>
        }
      >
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
          A sign-in code for the owner: it signs the owner of this Ether in on this browser.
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
/** This browser signs in another way: its request to be approved goes, so
 * nobody is asked about it. `keepalive`: the page is left at the same time. */
function dropPairing() {
  void api.DELETE('/pair', { keepalive: true }).catch(() => undefined);
}

function OidcSignIn({ code, noError }: { code?: string; noError?: boolean }) {
  const oidc = useOidc();
  return (
    <>
      {!noError && <OidcError />}
      {oidc.data?.configured && (
        <div className="acts" style={{ paddingTop: 10 }}>
          <a className="f-btn pri lg" href={oidcStart({ code })} onClick={dropPairing}>
            Sign in with {oidc.data.name}
          </a>
        </div>
      )}
    </>
  );
}

/** The page title, with a link to the other way on the right (the locked
 * PairPhone board: "Type code" at the top). */
function Title({ children, other }: { children: ReactNode; other?: ReactNode }) {
  return (
    <div style={{ display: 'flex', alignItems: 'baseline', gap: 12, flexWrap: 'wrap' }}>
      <h1 style={{ fontSize: 28, lineHeight: '34px', fontWeight: 700, letterSpacing: '-0.02em', flex: 1 }}>{children}</h1>
      {other}
    </div>
  );
}

const lead = { fontSize: 15, lineHeight: '22px' } as const;

/**
 * The new device asks the node for a pairing request and shows its code and
 * a QR code of the approval link (the locked PairPhone board). It waits for
 * the answer with a long poll; an approval signs this browser in.
 */
function PairPanel() {
  const qc = useQueryClient();
  const [view, send] = useReducer(pairStep, { step: 'starting' });
  const [round, setRound] = useState(0);
  const [now, setNow] = useState(() => Date.now());
  const start = useQuery({
    queryKey: ['pair-start', round],
    queryFn: () => call(api.POST('/pair')),
    staleTime: Infinity,
    gcTime: 10 * 60_000,
    retry: false,
  });
  useEffect(() => {
    if (start.data) send({ type: 'started', id: start.data.id, code: start.data.code, expires: start.data.expires });
  }, [start.data]);
  useEffect(() => {
    if (start.error) send({ type: 'error', error: start.error });
  }, [start.error]);

  const waitingId = view.step === 'waiting' ? view.id : null;
  // Wait for the answer: the node answers when the request changes, or
  // after 25 s with "pending"; then ask again.
  useEffect(() => {
    if (!waitingId) return;
    const stop = new AbortController();
    void (async () => {
      while (!stop.signal.aborted) {
        try {
          const st = await call(api.POST('/pair/status', { params: { query: { wait: 25 } }, signal: stop.signal }));
          if (stop.signal.aborted) return;
          send({ type: 'status', outcome: st.outcome, name: st.person?.name });
          if (st.outcome !== 'pending') return;
        } catch (e) {
          if (!stop.signal.aborted) send({ type: 'error', error: e });
          return;
        }
      }
    })();
    return () => stop.abort();
  }, [waitingId]);
  // The expiry line counts down, and ends the request on time.
  useEffect(() => {
    if (!waitingId) return;
    const t = window.setInterval(() => {
      const n = Date.now();
      setNow(n);
      send({ type: 'tick', now: n });
    }, 1000);
    return () => window.clearInterval(t);
  }, [waitingId]);

  const again = () => {
    send({ type: 'restart' });
    setRound(round + 1);
  };

  if (view.step === 'signed_in') {
    return (
      <div className="form" style={{ maxWidth: 420, paddingTop: 10 }}>
        <p role="status" style={{ fontSize: 17, fontWeight: 600 }}>
          Welcome back{view.name ? `, ${view.name}` : ''}.
        </p>
        <p className="muted" style={{ fontSize: 14 }}>
          Your other device approved this one.
        </p>
        <div className="acts">
          <a
            className="f-btn pri lg"
            href="/"
            autoFocus
            onClick={() => {
              qc.clear();
            }}
          >
            Continue
          </a>
        </div>
      </div>
    );
  }
  if (view.step === 'denied' || view.step === 'expired' || view.step === 'failed') {
    const text =
      view.step === 'denied'
        ? 'The request was denied on the other device.'
        : view.step === 'expired'
          ? 'The code expired before anyone approved it.'
          : null;
    return (
      <div className="form" style={{ maxWidth: 420, paddingTop: 10 }}>
        {text && <p role="status">{text}</p>}
        {view.step === 'failed' && <ErrorLine error={view.error} />}
        <div className="acts">
          <button className="f-btn pri lg" onClick={again}>
            Show a new code
          </button>
        </div>
      </div>
    );
  }
  if (view.step === 'starting') {
    return (
      <p className="faint" role="status" style={{ fontSize: 13, paddingTop: 10 }}>
        Asking the node for a code…
      </p>
    );
  }
  const link = pairLink(window.location.origin, view.id);
  const qr = qrPath(link);
  return (
    <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 10, padding: '16px 0 8px' }}>
      <a
        href={link}
        aria-label="QR code of the approval link"
        style={{ background: '#fff', borderRadius: 18, padding: 18, width: 236, height: 236, display: 'block', flex: 'none' }}
      >
        <svg viewBox={`0 0 ${qr.size} ${qr.size}`} width="200" height="200" shapeRendering="crispEdges" aria-hidden="true">
          <path d={qr.path} fill="#111214" />
        </svg>
      </a>
      <p className="mono" aria-label={`Code ${view.code.split('').join(' ')}`} style={{ fontSize: 26, letterSpacing: '0.16em', fontWeight: 500, paddingTop: 6 }}>
        {view.code}
      </p>
      <p className="faint" role="timer" style={{ fontSize: 13 }}>
        {expiresText(view.expires, now)}
      </p>
    </div>
  );
}

/** Why a sign-in at the OIDC provider came back refused. */
function OidcError() {
  const error = new URLSearchParams(window.location.search).get('oidc_error');
  return error ? <p className="err">{error}</p> : null;
}

/** Enterprise sign-in: the deployment sets Microsoft Entra ID, and its
 * Entra groups say who gets in. No codes and no invites; a signed-in device
 * can still approve this one. */
function EntraSignIn() {
  const [pair, setPair] = useState(false);
  const path = useLocation().pathname;
  return (
    <Bare>
      <Title
        other={
          pair ? undefined : (
            <button type="button" className="f-btn" onClick={() => setPair(true)}>
              Approve from a device
            </button>
          )
        }
      >
        Sign in to Ether
      </Title>
      <p className="muted" style={lead}>
        Sign in with your work account. Members of this Ether&apos;s Entra groups get in at their first sign-in; nobody needs an invite or a code.
      </p>
      <OidcSignIn />
      {pair && (
        <>
          <p className="faint" style={{ fontSize: 13 }}>
            Approve from a signed-in device
          </p>
          <p className="muted" style={lead}>
            On a device where you are signed in to Ether, approve this one: answer the prompt there, or scan this QR code with it. Approve only if
            both devices show the same code.
          </p>
          <PairPanel key={path} />
        </>
      )}
    </Bare>
  );
}

/** `/claim?code=…` and `/sign-in?code=…`: the links that `ether setup`,
 * `ether claim` and invites print. Before anyone claimed Ether it is the
 * claim page; after, the sign-in page with the code. */
export function Claim() {
  const { code } = useSearch({ strict: false }) as { code?: string };
  const setup = useSetup();
  const theme = useTheme();
  if (setup.data?.entra) return <EntraSignIn />;
  if (setup.data?.claimed) return <SignIn way="code" code={code} />;
  if (!setup.data && !setup.error) return <div className={`o f-desk ${theme}`} />;
  return (
    <Bare>
      <Title>Claim Ether</Title>
      <p className="muted" style={lead}>
        The first person who claims Ether is its owner. Use the code that <code className="cmd">ether setup</code>{' '}
        printed on the node.
      </p>
      <OidcSignIn code={code} />
      <ClaimForm code={code} />
    </Bare>
  );
}

/**
 * The sign-in page. Before anyone claimed Ether: run ether setup. After: two
 * ways, "Approve from a signed-in device" (the default: a QR code and a code
 * to compare) and "Enter a code" (from ether claim on the node, or an
 * invite). Sign-in with the OIDC provider, if set, is on both.
 */
export function SignIn({ unclaimed, approving, way: initial, code }: { unclaimed?: boolean; approving?: boolean; way?: Way; code?: string }) {
  // A device that opened another device's approval link does not ask to be
  // approved itself.
  const [way, setWay] = useState<Way>(initial ?? (approving ? 'code' : 'approve'));
  const path = useLocation().pathname;
  const setup = useSetup();
  const theme = useTheme();
  // The approve way asks the node for a request as soon as it shows: first
  // learn how people sign in here.
  if (setup.isPending) return <div className={`o f-desk ${theme}`} />;
  if (setup.data?.entra) return <EntraSignIn />;
  if (unclaimed) {
    return (
      <Bare>
        <Title>Claim Ether</Title>
        <p className="muted" style={lead}>
          Nobody has claimed this Ether yet. On the node, run <code className="cmd">ether setup</code>. It prints a link
          and a one-time code.
        </p>
        <div className="code" style={{ alignSelf: 'flex-start', margin: '6px 0' }}>
          ether setup
        </div>
        <ClaimForm />
      </Bare>
    );
  }
  const switchTo = (w: Way) => {
    // Leaving the waiting request: it goes, so nobody is asked about it.
    if (w === 'code') dropPairing();
    setWay(w);
  };
  const other =
    way === 'approve' ? (
      <button type="button" className="f-btn" onClick={() => switchTo('code')}>
        Enter a code
      </button>
    ) : (
      <button type="button" className="f-btn" onClick={() => switchTo('approve')}>
        Approve from a device
      </button>
    );
  return (
    <Bare>
      <Title other={other}>Sign in to Ether</Title>
      {approving && (
        <p className="banner warn" role="status" style={{ margin: '4px 0' }}>
          This link approves a new device. Sign in on this device first, then open the link again.
        </p>
      )}
      <OidcError />
      {way === 'approve' ? (
        <>
          <p className="faint" style={{ fontSize: 13 }}>
            Approve from a signed-in device
          </p>
          <p className="muted" style={lead}>
            On a device where you are signed in to Ether, approve this one: answer the prompt there, or scan this QR code with it. Approve only if
            both devices show the same code.
          </p>
          <PairPanel key={path} />
        </>
      ) : (
        <>
          <p className="faint" style={{ fontSize: 13 }}>
            Enter a code
          </p>
          <p className="muted" style={lead}>
            On the node, <code className="cmd">ether claim</code> prints a sign-in code for the owner. An owner can also
            invite you from Settings, People.
          </p>
          <ClaimForm code={code} />
        </>
      )}
      <OidcSignIn noError />
    </Bare>
  );
}
