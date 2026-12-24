import { useState } from 'react';
import { Link, useLocation } from '@tanstack/react-router';
import { useQuery } from '@tanstack/react-query';
import type { PairRequest } from '../api/client';
import { api, call } from '../api/client';
import { useAct, usePairings } from '../api/hooks';
import { pairIdOf, requestLine, waitingText } from '../lib/pairing';
import { useCtx } from '../shell/me';
import { ErrorLine, QueryState } from './bits';

/** Approve or deny a pairing request. The approval signs the new device in
 * as the signed-in person; the code goes with it, so the node checks that
 * the approver saw this request's code. */
function useAnswer(r: PairRequest, onAnswered?: (r: PairRequest) => void) {
  return useAct(async (approve: boolean) => {
    const x = await call(api.POST('/pairings/{id}', { params: { path: { id: r.id } }, body: { approve, code: r.code } }));
    onAnswered?.(x);
    return x;
  });
}

/** The question, the device and the code, and Approve / Deny. */
export function PairRequestRow({ r, onLater }: { r: PairRequest; onLater?: () => void }) {
  const { me } = useCtx();
  const answer = useAnswer(r);
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 6, flex: 1, minWidth: 0 }}>
      <span style={{ fontWeight: 600 }}>A new device wants to sign in as you ({me.person.name})</span>
      <span className="muted" style={{ fontSize: 13 }}>
        {requestLine(r)}
      </span>
      <span className="muted" style={{ fontSize: 13 }}>
        Approve only if the new device shows <b className="mono" style={{ fontSize: 13 }}>
          {r.code}
        </b>. It is signed in as you.
      </span>
      <div className="acts" style={{ paddingTop: 2 }}>
        <button className="f-btn pri" disabled={answer.blocked} onClick={() => answer.mutate(true)}>
          Approve
        </button>
        <button className="f-btn" disabled={answer.blocked} onClick={() => answer.mutate(false)}>
          Deny
        </button>
        {onLater && (
          <button className="f-btn" onClick={onLater}>
            Not now
          </button>
        )}
      </div>
      <ErrorLine error={answer.error} />
    </div>
  );
}

/**
 * The prompt on every signed-in device: an amber banner (it needs you) for
 * the new device that waits, or one with a count for more. "Not now" hides it on this device; it stays
 * in Settings, My devices until it expires. The approval page of the
 * QR link shows it instead, and My devices shows it too: one
 * prompt on a page, not two.
 */
export function PairBanners() {
  const loc = useLocation();
  const pairings = usePairings();
  const [later, setLater] = useState<string[]>([]);
  if (pairIdOf(loc.pathname) || loc.pathname === '/settings/my-devices') return null;
  const open = (pairings.data ?? []).filter((r) => !later.includes(r.id));
  if (open.length > 1) {
    return (
      <div className="banner warn pair-many" role="alert">
        <span className="grow">
          <b>{waitingText(open.length)}</b> <span className="muted">Check the code of each one before you approve it.</span>
        </span>
        <Link to="/settings/$page" params={{ page: 'my-devices' }} className="f-btn">
          Look at them
        </Link>
        <button className="f-btn" onClick={() => setLater([...later, ...open.map((r) => r.id)])}>
          Not now
        </button>
      </div>
    );
  }
  return (
    <>
      {open.map((r) => (
        <div key={r.id} className="banner warn" role="alert" style={{ alignItems: 'flex-start' }}>
          <PairRequestRow r={r} onLater={() => setLater([...later, r.id])} />
        </div>
      ))}
    </>
  );
}

/** `/pair/<id>`: the page that the QR code on a new device opens. */
export function PairApprovePage() {
  const loc = useLocation();
  const id = pairIdOf(loc.pathname) ?? '';
  const q = useQuery({
    queryKey: ['pairing', id],
    queryFn: () => call(api.GET('/pairings/{id}', { params: { path: { id } } })),
    retry: false,
  });
  // The answer is kept: the new device then picks up or drops the request,
  // so a refetch may no longer find it.
  const [answered, setAnswered] = useState<PairRequest | null>(null);
  const r = answered ?? q.data;
  return (
    <div className="page" style={{ padding: '32px 24px 48px', gap: 16, maxWidth: 520 }}>
      <h1 style={{ fontSize: 24, lineHeight: '30px', fontWeight: 700 }}>Sign in a new device</h1>
      {!answered && <QueryState q={q} what="the sign-in request" />}
      {r && <PairOutcome r={r} onAnswered={setAnswered} />}
    </div>
  );
}

function PairOutcome({ r, onAnswered }: { r: PairRequest; onAnswered: (r: PairRequest) => void }) {
  const answer = useAnswer(r, onAnswered);
  if (r.state === 'approved') {
    return (
      <p role="status">
        {r.approved_by_you ? `Approved. ${r.label} is signed in as you.` : 'Someone else approved this request.'}
      </p>
    );
  }
  if (r.state === 'denied') return <p role="status">Denied. The device is not signed in.</p>;
  if (r.expired) return <p role="status">This request expired. The new device can show a new code.</p>;
  return (
    <>
      <p className="muted" style={{ fontSize: 15, lineHeight: '22px' }}>
        {r.label} wants to sign in to Ether as you. Approve only if it shows this code:
      </p>
      <p className="mono" style={{ fontSize: 28, letterSpacing: '0.14em', fontWeight: 600, textAlign: 'center', padding: '8px 0' }}>
        {r.code}
      </p>
      <div className="acts">
        <button className="f-btn pri lg" disabled={answer.blocked} onClick={() => answer.mutate(true)}>
          Approve
        </button>
        <button className="f-btn lg" disabled={answer.blocked} onClick={() => answer.mutate(false)}>
          Deny
        </button>
      </div>
      <ErrorLine error={answer.error} />
    </>
  );
}
