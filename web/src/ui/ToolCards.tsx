import { useState, type ReactNode } from 'react';
import { Link, useRouter } from '@tanstack/react-router';
import { api, call, type ToolCard } from '../api/client';
import { useAct } from '../api/hooks';
import { ownLinks } from '../lib/cards';
import { ago, agoWords, capital } from '../lib/format';
import { Dot, ErrorLine } from './bits';

/** A line of Ether, where a link goes to a page of this app. */
export function OwnLine({ text }: { text: string }) {
  const router = useRouter();
  return (
    <>
      {ownLinks(text).map((p, i) =>
        p.href ? (
          <a
            key={i}
            className="own-link"
            href={p.href}
            onClick={(e) => {
              if (e.metaKey || e.ctrlKey || e.shiftKey || e.button !== 0) return;
              e.preventDefault();
              router.history.push(p.href!);
            }}
          >
            {p.text}
          </a>
        ) : (
          <span key={i}>{p.text}</span>
        ),
      )}
    </>
  );
}

/**
 * `onDone` runs before the lists refresh: a decided card leaves the list, and
 * the pane that shows it would be gone before a callback of `mutate`.
 */
export function useCardAnswer(c: ToolCard, onDone?: (c: ToolCard) => void) {
  return useAct(async (approve: boolean) => {
    const done = await call(api.POST('/cards/{id}', { params: { path: { id: c.id } }, body: { approve } }));
    onDone?.(done);
    return done;
  });
}

/** The exact input of a card, in words. */
function CardLines({ c }: { c: ToolCard }) {
  return (
    <dl className="tc-lines">
      {c.lines.map((l, i) => (
        <div key={i}>
          <dt>{l.label}</dt>
          <dd>{l.text}</dd>
        </div>
      ))}
    </dl>
  );
}

/** What became of a card, or why it did not work. */
function CardState({ c }: { c: ToolCard }) {
  if (c.state === 'approved')
    return (
      <p className="tc-done">
        <OwnLine text={c.result?.split('\n\n')[0] ?? 'Approved.'} />
      </p>
    );
  if (c.state === 'declined') return <p className="muted">You declined it. Nothing was done.</p>;
  if (c.state === 'failed') return <p className="err">It did not work: {c.result}</p>;
  return null;
}

/**
 * A card: what Approve does, with the exact text. `onClose`: a proposed
 * action of a quick chat closes again and stays a button; a write that the
 * Assistant waits with is declined.
 */
export function ToolCardBox({ c, small, onClose }: { c: ToolCard; small?: boolean; onClose?: () => void }) {
  const act = useCardAnswer(c);
  const open = c.state !== 'approved' && c.state !== 'declined';
  const btn = small ? 'q-act' : 'f-btn';
  return (
    <section className={'box tc' + (small ? ' sm' : '') + (open ? ' warn' : '')} aria-label={c.title}>
      <div className="bt">
        <span className="grow">{c.title}</span>
      </div>
      <CardLines c={c} />
      <CardState c={c} />
      <ErrorLine error={act.error} />
      <div className="tc-acts">
        {open && (
          <button type="button" className={`${btn} pri`} disabled={act.blocked} onClick={() => act.mutate(true)}>
            {act.isPending && act.variables ? 'Working…' : c.state === 'failed' ? 'Approve again' : 'Approve'}
          </button>
        )}
        {open && !onClose && (
          <button type="button" className={btn} disabled={act.blocked} onClick={() => act.mutate(false)}>
            Decline
          </button>
        )}
        {onClose && (
          <button type="button" className={btn} onClick={onClose}>
            {open ? 'Not now' : 'Close'}
          </button>
        )}
      </div>
    </section>
  );
}

/** A card in the list of the Inbox. */
export function CardRow({ c, on, phone, onOpen }: { c: ToolCard; on?: boolean; phone?: boolean; onOpen: () => void }) {
  return (
    <button className={phone ? 'c-row' : 'f-row' + (on ? ' on' : '')} onClick={onOpen}>
      <span className={phone ? 'c-dot' : 'dot'} style={{ background: `var(--${c.state === 'failed' ? 'danger' : 'warn'})` }} />
      <span className="tx">
        <span className={phone ? 't' : 't b'} style={phone ? { fontWeight: 600 } : undefined}>
          {c.title}
        </span>
        <span className="d">Assistant · {c.state === 'failed' ? 'It did not work' : 'Approval'}</span>
      </span>
      <span className="w">{ago(c.created)}</span>
    </button>
  );
}

/** A card opened in the Inbox. */
export function CardPane({ card, phone, onDone }: { card: ToolCard; phone: boolean; onDone: (c: ToolCard) => void }) {
  const [c, setC] = useState(card);
  // A new state from the list (another device answered) wins over ours.
  const now = card.decided && card.decided > (c.decided ?? 0) ? card : c;
  const act = useCardAnswer(now, (done) => {
    setC(done);
    onDone(done);
  });
  const open = now.state === 'waiting' || now.state === 'failed';
  const answer = (approve: boolean) => act.mutate(approve);
  const thread: ReactNode = (
    <Link className="f-btn" to="/threads/$space/$id" params={{ space: now.space, id: now.thread }}>
      Open the thread
    </Link>
  );
  return (
    <>
      {!phone && (
        <div className="f-head">
          <span className="st">
            <Dot tone={open ? (now.state === 'failed' ? 'danger' : 'warn') : 'faint'} />
            <span className="tx">Approval · Assistant</span>
          </span>
          <span className="grow" />
          {thread}
        </div>
      )}
      <div className="scroll">
        <div className="ib-item" style={phone ? { padding: '8px 16px 24px' } : undefined}>
          <p className="ib-when">{phone ? `Approval · ${agoWords(now.created)}` : capital(agoWords(now.created))}</p>
          <h2 className="ib-title">{now.title}</h2>
          <CardLines c={now} />
          <CardState c={now} />
          {open && (
            <div className="acts" style={{ gap: 10, paddingTop: 6 }}>
              <button className="f-btn lg pri" disabled={act.blocked} onClick={() => answer(true)}>
                {now.state === 'failed' ? 'Approve again' : 'Approve'}
              </button>
              <button className="f-btn lg" disabled={act.blocked} onClick={() => answer(false)}>
                Decline
              </button>
            </div>
          )}
          {phone && <div className="acts">{thread}</div>}
          <ErrorLine error={act.error} />
        </div>
      </div>
    </>
  );
}
