import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import type { InboxItem, ToolCard } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useCards, useInbox, useProjects, useThreads } from '../api/hooks';
import { ago, agoWords, capital, useIsPhone } from '../lib/format';
import { itemLine, needLine, openItems, updates, updatesSummary, UPDATES_SHOWN, type Update } from '../lib/inbox';
import { spaceName, useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Dot, ErrorLine, QueryState, type Tone } from '../ui/bits';
import { TextBox } from '../ui/Composer';
import { CardPane, CardRow } from '../ui/ToolCards';
import { Alarm, Back, ChevRight, Close } from '../ui/icons';

// The calm rules of the boards: amber needs you, red failed.
const tone: Record<InboxItem['kind'], Tone> = {
  question: 'warn',
  review: 'warn',
  failed: 'danger',
  budget: 'warn',
  paused: 'warn',
  certificate: 'danger',
  problem: 'danger',
};

const kindName: Record<InboxItem['kind'], string> = {
  question: 'Question',
  review: 'Review',
  failed: 'Failed',
  budget: 'Budget',
  paused: 'Paused',
  certificate: 'Certificate',
  problem: 'Problem',
};

/**
 * The Inbox, as on the Inbox boards: a large title, "N need you", the items
 * that need the person (questions, reviews and problems), then Updates:
 * finished runs, opened PRs, and the items already answered, dismissed or
 * snoozed. The desktop shows the selected item next to the list; the phone
 * answers a question in its row and opens an item over the list.
 */
export function InboxPage() {
  const phone = useIsPhone();
  const inbox = useInbox();
  const cards = useCards();
  const threads = useThreads();
  const projects = useProjects();
  const { me } = useCtx();
  const [sel, setSel] = useState<string | null>(null);
  const [allUpdates, setAllUpdates] = useState(false);
  const now = Date.now();
  const open = openItems(inbox.data, now);
  const waiting = cards.data ?? [];
  // The card that the person just answered stays open, to show its result.
  const [answered, setAnswered] = useState<ToolCard | null>(null);
  const projectName = (id: string | null | undefined) =>
    id ? (projects.data?.find((p) => p.id === id)?.name ?? 'Project') : spaceName(me.person.name);
  const where = (i: InboxItem) => projectName(i.project);
  const who = (i: InboxItem) => (i.thread ? threads.data?.find((t) => t.id === i.thread)?.worker : undefined);
  const line = (i: InboxItem) => itemLine(i, who(i), where(i), kindName[i.kind]);
  const ups = updates(inbox.data, threads.data, projectName, now);
  const current = (inbox.data ?? []).find((i) => i.id === sel) ?? (phone ? undefined : open[0]);
  const card =
    waiting.find((c) => c.id === sel) ??
    (answered && answered.id === sel ? answered : sel == null && !phone ? waiting[0] : undefined);
  const onAnswered = (c: ToolCard) => {
    setAnswered(c);
    setSel(c.id);
  };
  const loading = (
    <div style={{ padding: phone ? '8px 20px' : '8px 24px' }}>
      <QueryState q={inbox} what="the inbox" />
    </div>
  );
  const sub = inbox.data ? needLine(open.length + waiting.length) : '';

  if (phone) {
    const sum = updatesSummary(ups);
    return (
      <>
        <PhoneTop title="Inbox" sub={sub} />
        <div className="scroll">
          {loading}
          {waiting.map((c) => (
            <CardRow key={c.id} c={c} phone onOpen={() => setSel(c.id)} />
          ))}
          {open.map((i) => (
            <PhoneItem key={i.id} i={i} line={line(i)} onOpen={() => setSel(i.id)} />
          ))}
          {ups.length > 0 && (
            <>
              <p className="c-h">Updates</p>
              {allUpdates ? (
                ups.map((u) => <UpdateRow key={u.key} u={u} phone onOpen={setSel} />)
              ) : (
                <button className="c-row" onClick={() => setAllUpdates(true)} aria-expanded={false}>
                  <span className="tx">
                    <span className="t">{sum.title}</span>
                    <span className="d">{sum.line}</span>
                  </span>
                  <span className="faint" style={{ display: 'inline-flex' }}>
                    <ChevRight size={18} />
                  </span>
                </button>
              )}
            </>
          )}
        </div>
        {(card || current) && (
          <div className="side-pane">
            <div className="c-nav">
              <button className="c-back" style={{ border: 0, background: 'none' }} onClick={() => setSel(null)}>
                <Back />
                Inbox
              </button>
            </div>
            {card ? (
              <CardPane key={card.id} card={card} phone onDone={onAnswered} />
            ) : (
              current && <ItemView key={current.id} i={current} where={where(current)} onDone={() => setSel(null)} />
            )}
          </div>
        )}
      </>
    );
  }

  const shown = allUpdates ? ups : ups.slice(0, UPDATES_SHOWN);
  return (
    <>
      <section className="f-list scroll ib-list" aria-label="Inbox">
        <h1 className="f-ptitle">Inbox</h1>
        <p className="f-psub">{sub}</p>
        {loading}
        {waiting.map((c) => (
          <CardRow key={c.id} c={c} on={card?.id === c.id} onOpen={() => setSel(c.id)} />
        ))}
        {open.map((i) => (
          <button key={i.id} className={'f-row' + (!card && current?.id === i.id ? ' on' : '')} onClick={() => setSel(i.id)}>
            <span className="dot" style={{ background: `var(--${tone[i.kind]})` }} />
            <span className="tx">
              <span className="t b">{i.title}</span>
              <span className="d">{line(i)}</span>
            </span>
            <span className="w">{ago(i.created)}</span>
          </button>
        ))}
        {ups.length > 0 && (
          <>
            <p className="f-h">Updates</p>
            {shown.map((u) => (
              <UpdateRow key={u.key} u={u} on={!card && current?.id === ('item' in u ? u.item : '')} onOpen={setSel} />
            ))}
            {!allUpdates && ups.length > UPDATES_SHOWN && (
              <button className="f-more ib-more" onClick={() => setAllUpdates(true)}>
                {ups.length - UPDATES_SHOWN} more updates
              </button>
            )}
          </>
        )}
      </section>
      <div className="f-col">
        {card ? (
          <CardPane key={card.id} card={card} phone={false} onDone={onAnswered} />
        ) : current ? (
          <ItemView key={current.id} i={current} where={where(current)} onDone={() => setSel(null)} />
        ) : (
          <div className="f-head" />
        )}
      </div>
    </>
  );
}

/** A row of Updates: an item opens in place, a run opens its thread. */
function UpdateRow({ u, on, phone, onOpen }: { u: Update; on?: boolean; phone?: boolean; onOpen: (id: string) => void }) {
  const cls = phone ? 'c-row' : 'f-row' + (on ? ' on' : '');
  const body = (
    <>
      <span className="tx">
        <span className="t">{u.title}</span>
        <span className="d">{u.line}</span>
      </span>
      <span className="w">{ago(u.at)}</span>
    </>
  );
  if ('thread' in u) {
    return (
      <Link className={cls} to="/threads/$space/$id" params={u.thread}>
        {body}
      </Link>
    );
  }
  return (
    <button className={cls} onClick={() => onOpen(u.item)}>
      {body}
    </button>
  );
}

/**
 * An item that needs you on the phone, as on the InboxPhone board: a
 * question shows its text and its choices in the row, and Reply opens it.
 */
function PhoneItem({ i, line, onOpen }: { i: InboxItem; line: string; onOpen: () => void }) {
  const act = useAnswer(i);
  const inline = i.kind === 'question' && i.options.length > 0;
  if (!inline) {
    return (
      <button className="c-row" onClick={onOpen}>
        <span className="c-dot" style={{ background: `var(--${tone[i.kind]})` }} />
        <span className="tx">
          <span className="t" style={{ fontWeight: 600 }}>
            {i.title}
          </span>
          <span className="d">{line}</span>
        </span>
        <span className="w">{ago(i.created)}</span>
      </button>
    );
  }
  return (
    <div className="c-row ib-q">
      <span className="c-dot" style={{ background: `var(--${tone[i.kind]})` }} />
      <span className="tx">
        <button className="ib-open" onClick={onOpen}>
          <span className="t" style={{ fontWeight: 600 }}>
            {i.title}
          </span>
          <span className="d">{line}</span>
          {i.body && <span className="ib-snip">{i.body}</span>}
        </button>
        <span className="ib-acts">
          {i.options.map((o) => (
            <button key={o} className="c-tb" disabled={act.blocked} onClick={() => act.mutate({ answer: o })}>
              {o}
            </button>
          ))}
          <button className="c-tb q" onClick={onOpen}>
            Reply
          </button>
        </span>
        <ErrorLine error={act.error} />
      </span>
      <span className="w">{ago(i.created)}</span>
    </div>
  );
}

function useAnswer(i: InboxItem) {
  return useAct((body: { answer?: string; snooze_until?: number }) =>
    call(api.POST('/s/{space}/inbox/{id}', { params: { path: { space: i.space, id: i.id } }, body })),
  );
}

function tomorrow(): number {
  const d = new Date();
  d.setDate(d.getDate() + 1);
  d.setHours(9, 0, 0, 0);
  return d.getTime();
}

/** What the item is and where, for the header: "Question · Billing". */
function headText(i: InboxItem, where: string): string {
  return `${kindName[i.kind]} · ${where}`;
}

/**
 * One inbox item, as on the Inbox board: a header with Snooze, Open the
 * thread and Dismiss; then when and from which thread, the item in large
 * type, its body, the choices, and an answer box for a question.
 */
function ItemView({ i, where, onDone }: { i: InboxItem; where: string; onDone: () => void }) {
  const phone = useIsPhone();
  const act = useAnswer(i);
  const [text, setText] = useState('');
  const [snoozing, setSnoozing] = useState(false);
  const done = i.resolved != null;
  const snoozed = !done && (i.snoozed_until ?? 0) > Date.now();
  const send = (body: { answer?: string; snooze_until?: number }) => act.mutate(body, { onSuccess: onDone });

  const actions = !done && !snoozed && (
    <>
      {snoozing ? (
        <>
          <button className="f-btn" disabled={act.blocked} onClick={() => send({ snooze_until: Date.now() + 3_600_000 })}>
            In an hour
          </button>
          <button className="f-btn" disabled={act.blocked} onClick={() => send({ snooze_until: tomorrow() })}>
            Tomorrow
          </button>
          <button className="f-ib" onClick={() => setSnoozing(false)} aria-label="Do not snooze">
            <Close />
          </button>
        </>
      ) : (
        <button className="f-btn" onClick={() => setSnoozing(true)}>
          <Alarm />
          Snooze
        </button>
      )}
    </>
  );
  const open = (
    <>
      {i.thread && (
        <Link className="f-btn" to="/threads/$space/$id" params={{ space: i.space, id: i.thread }}>
          Open the thread
        </Link>
      )}
      {i.agent && !i.thread && (
        <Link className="f-btn" to="/agents/$id" params={{ id: i.agent }}>
          Open the agent
        </Link>
      )}
      {i.kind === 'paused' && i.project && !i.thread && (
        <Link className="f-btn" to="/projects/$id/settings/$page" params={{ id: i.project, page: 'outside' }}>
          Open the project
        </Link>
      )}
      {!done && (
        <button className="f-ib" disabled={act.blocked} onClick={() => send({})} aria-label="Dismiss" title="Dismiss">
          <Close />
        </button>
      )}
    </>
  );

  return (
    <>
      {!phone && (
        <div className="f-head">
          <span className="st">
            <Dot tone={done ? 'faint' : tone[i.kind]} />
            <span className="tx">{headText(i, where)}</span>
          </span>
          <span className="grow" />
          {actions}
          {open}
        </div>
      )}
      <div className="scroll">
        <div className="ib-item" style={phone ? { padding: '8px 16px 24px' } : undefined}>
          <p className="ib-when">
            {phone ? `${headText(i, where)} · ` : ''}
            {phone ? agoWords(i.created) : capital(agoWords(i.created))}
          </p>
          <h2 className="ib-title">{i.title}</h2>
          {i.body && <p className="ib-body">{i.body}</p>}
          {snoozed && (
            <div className="acts">
              <span className="muted">
                Snoozed until{' '}
                {new Date(i.snoozed_until ?? 0).toLocaleString(undefined, {
                  weekday: 'short',
                  hour: '2-digit',
                  minute: '2-digit',
                })}
                .
              </span>
              <button className="f-btn" disabled={act.blocked} onClick={() => act.mutate({ snooze_until: 0 })}>
                Bring it back now
              </button>
            </div>
          )}
          {done ? (
            <p className="muted">{i.answer ? `Answered: ${i.answer}` : 'Dismissed.'}</p>
          ) : (
            <>
              {i.options.length > 0 && (
                <div className="acts" style={{ gap: 10, paddingTop: 6 }}>
                  {i.options.map((o, n) => (
                    <button
                      key={o}
                      className={'f-btn lg' + (n === 0 ? ' pri' : '')}
                      disabled={act.blocked}
                      onClick={() => send({ answer: o })}
                    >
                      {o}
                    </button>
                  ))}
                </div>
              )}
              {i.kind === 'question' && (
                <div className="f-composer" style={{ minHeight: 0 }}>
                  <TextBox
                    value={text}
                    onChange={setText}
                    onSend={() => send({ answer: text.trim() })}
                    placeholder="Or write an answer"
                  />
                </div>
              )}
            </>
          )}
          {phone && (
            <div className="acts">
              {actions}
              {open}
            </div>
          )}
          <ErrorLine error={act.error} />
        </div>
      </div>
    </>
  );
}
