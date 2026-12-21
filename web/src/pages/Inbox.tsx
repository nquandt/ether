import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import type { InboxItem } from '../api/client';
import { api, call } from '../api/client';
import { needsYou, useAct, useInbox, useProjects } from '../api/hooks';
import { ago, agoWords, capital, useIsPhone } from '../lib/format';
import { spaceName, useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Dot, Empty, ErrorLine, QueryState, Seg, type Tone } from '../ui/bits';
import { TextBox } from '../ui/Composer';
import { Alarm, Back, Close } from '../ui/icons';

type View = 'needs' | 'problems' | 'all';

const problemKinds: InboxItem['kind'][] = ['failed', 'budget', 'paused', 'certificate'];

const tone: Record<InboxItem['kind'], Tone> = {
  question: 'warn',
  review: 'violet',
  failed: 'danger',
  budget: 'warn',
  paused: 'warn',
  certificate: 'danger',
};

const kindName: Record<InboxItem['kind'], string> = {
  question: 'Question',
  review: 'Review',
  failed: 'Failed',
  budget: 'Budget',
  paused: 'Paused',
  certificate: 'Certificate',
};

export function InboxPage() {
  const phone = useIsPhone();
  const inbox = useInbox();
  const projects = useProjects();
  const { me } = useCtx();
  const [view, setView] = useState<View>('needs');
  const [sel, setSel] = useState<string | null>(null);
  const open = needsYou(inbox.data);
  const items =
    view === 'needs'
      ? open
      : view === 'problems'
        ? open.filter((i) => problemKinds.includes(i.kind))
        : [...(inbox.data ?? [])].sort((a, b) => b.created - a.created);
  const current = (inbox.data ?? []).find((i) => i.id === sel) ?? (phone ? undefined : items[0]);
  const where = (i: InboxItem) =>
    i.project ? (projects.data?.find((p) => p.id === i.project)?.name ?? 'Project') : spaceName(me.person.name);

  const seg = (
    <Seg
      value={view}
      options={[
        { value: 'needs', label: `Needs you${open.length ? ` · ${open.length}` : ''}` },
        { value: 'problems', label: 'Problems' },
        { value: 'all', label: 'All' },
      ]}
      onChange={(v) => {
        setView(v);
        setSel(null);
      }}
    />
  );

  const failed = (
    <div style={{ padding: '8px 24px' }}>
      <QueryState q={inbox} what="the inbox" />
    </div>
  );
  const empty = inbox.data && items.length === 0 && (
    <Empty title={view === 'all' ? 'The inbox is empty' : 'Nothing needs you'}>
      Questions, reviews and problems from runs show up here.
    </Empty>
  );

  if (view === 'problems' && !phone) {
    return (
      <div className="f-col">
        <div className="f-head">
          <b role="heading" aria-level={1}>Inbox</b>
          <span className="grow" />
          {seg}
        </div>
        <div className="cards scroll">
          {items.map((i) => (
            <ProblemCard key={i.id} i={i} where={where(i)} />
          ))}
        </div>
        {failed}
        {empty}
      </div>
    );
  }

  const list = (
    <div className={phone ? 'scroll' : 'f-list scroll'} style={{ padding: '6px 0' }}>
      {items.map((i) => (
        <button
          key={i.id}
          className={phone ? 'c-row' : 'f-row' + (current?.id === i.id ? ' on' : '')}
          style={phone ? undefined : { margin: '0 8px', width: 'calc(100% - 16px)' }}
          onClick={() => setSel(i.id)}
        >
          <span className="tx">
            <span className="t">{i.title}</span>
            <span className="d" style={{ display: 'flex', alignItems: 'center', gap: 7 }}>
              <Dot tone={i.resolved != null ? 'faint' : tone[i.kind]} />
              {kindName[i.kind]} · {where(i)}
            </span>
          </span>
          <span className="w">{ago(i.created)}</span>
        </button>
      ))}
      {failed}
      {empty}
    </div>
  );

  if (phone) {
    return (
      <>
        <PhoneTop />
        <h1 className="c-title" style={{ padding: '4px 16px 10px' }}>
          Inbox
        </h1>
        <div style={{ padding: '0 16px 8px' }}>{seg}</div>
        {list}
        {current && (
          <div className="side-pane">
            <div className="c-nav">
              <button className="c-back" style={{ border: 0, background: 'none' }} onClick={() => setSel(null)}>
                <Back />
                Inbox
              </button>
            </div>
            <ItemView key={current.id} i={current} where={where(current)} onDone={() => setSel(null)} />
          </div>
        )}
      </>
    );
  }

  return (
    <>
      <div className="f-list" style={{ display: 'flex', flexDirection: 'column' }}>
        <div className="f-head" style={{ paddingLeft: 20 }}>
          <b role="heading" aria-level={1}>Inbox</b>
          <span className="grow" />
          {seg}
        </div>
        {list}
      </div>
      <div className="f-col">
        {current ? (
          <ItemView key={current.id} i={current} where={where(current)} onDone={() => setSel(null)} />
        ) : (
          <div className="f-head" />
        )}
      </div>
    </>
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

function ProblemCard({ i, where }: { i: InboxItem; where: string }) {
  const act = useAnswer(i);
  const cls = tone[i.kind] === 'danger' ? 'pcard danger' : 'pcard warn';
  return (
    <div className={cls}>
      <div className="pt">
        <Dot tone={tone[i.kind]} />
        <span className="grow">{i.title}</span>
        <span className="where">{where}</span>
      </div>
      {i.body && <div className="pb">{i.body}</div>}
      <div className="acts" style={{ paddingTop: 4 }}>
        {i.options.map((o, n) => (
          <button key={o} className={'f-btn' + (n === 0 ? ' pri' : '')} disabled={act.blocked} onClick={() => act.mutate({ answer: o })}>
            {o}
          </button>
        ))}
        {i.thread && (
          <Link className="f-btn" to="/threads/$space/$id" params={{ space: i.space, id: i.thread }}>
            Open
          </Link>
        )}
        {i.kind === 'budget' && i.agent && (
          <Link className="f-btn" to="/agents/$id" params={{ id: i.agent }}>
            Agent page
          </Link>
        )}
        <button className="f-btn" disabled={act.blocked} onClick={() => act.mutate({})}>
          Dismiss
        </button>
      </div>
      <ErrorLine error={act.error} />
    </div>
  );
}
