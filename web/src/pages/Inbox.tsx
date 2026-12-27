import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import type { InboxItem, Thread, ToolCard } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useAgents, useBackends, useCards, useGit, useInbox, useProjects, useThread, useThreads, useWork } from '../api/hooks';
import { ago, agoWords, capital, letter, useIsPhone } from '../lib/format';
import {
  bodyAndCommand,
  budgetText,
  ciText,
  closesItself,
  headText,
  isProblem,
  itemLine,
  itemTone,
  needLine,
  openItems,
  partOf,
  resolvedText,
  runText,
  updates,
  updatesSummary,
  UPDATES_SHOWN,
  waitText,
  type Part,
  type Update,
} from '../lib/inbox';
import { spaceName, useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Dot, ErrorLine, QueryState, Seg } from '../ui/bits';
import { TextBox } from '../ui/Composer';
import { finishFirst } from '../ui/dictate';
import { CardPane, CardRow } from '../ui/ToolCards';
import { Alarm, Back, ChevRight, Close, Copy } from '../ui/icons';

/**
 * The Inbox, as on the Inbox boards: a large title, "N need you", the items
 * that need the person (questions, reviews and problems), then Updates:
 * finished runs, opened PRs, and the items already answered, dismissed or
 * snoozed. Three segments show all of it, what needs the person, or only the
 * problems. The desktop shows the selected item next to the list; the phone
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
  const [part, setPart] = useState<Part>('all');
  const agents = useAgents();
  const now = Date.now();
  const every = openItems(inbox.data, now);
  const waiting = [...(cards.data ?? [])].sort((a, b) => b.created - a.created);
  // The card that the person just answered stays open, to show its result.
  const [answered, setAnswered] = useState<ToolCard | null>(null);
  const projectName = (id: string | null | undefined) =>
    id ? (projects.data?.find((p) => p.id === id)?.name ?? 'Project') : spaceName(me.person.name);
  // A connection, a model sign-in or an agent is in no project.
  const where = (i: InboxItem) => (closesItself(i) && !i.project ? undefined : projectName(i.project));
  const threadOf = (i: InboxItem) => (i.thread ? threads.data?.find((t) => t.space === i.space && t.id === i.thread) : undefined);
  const line = (i: InboxItem) => {
    const t = threadOf(i);
    const extra = i.kind === 'review' ? ciText(t?.prs) : i.kind === 'budget' ? budgetText(agents.data?.find((a) => a.id === i.agent)) : '';
    return itemLine(i, t?.worker, where(i), extra);
  };
  const { open, ups } = partOf(part, every, updates(inbox.data, threads.data, projectName, now));
  // A card needs the person: it is no problem of the deployment.
  const cardRows = part === 'problems' ? [] : waiting;
  const parts = every.length + waiting.length > 0 && (
    <div className="ib-parts">
      <Seg
        value={part}
        onChange={setPart}
        label="Show"
        options={[
          { value: 'needs', label: 'Needs you' },
          { value: 'problems', label: 'Problems' },
          { value: 'all', label: 'All' },
        ]}
      />
    </div>
  );
  const none = part === 'problems' && every.length + waiting.length > 0 && !every.some(isProblem) && <p className="muted ib-none">No problems.</p>;
  const current = (inbox.data ?? []).find((i) => i.id === sel) ?? (phone ? undefined : open[0]);
  const card =
    cardRows.find((c) => c.id === sel) ??
    (answered && answered.id === sel ? answered : sel == null && !phone ? cardRows[0] : undefined);
  const onAnswered = (c: ToolCard) => {
    setAnswered(c);
    setSel(c.id);
  };
  const loading = (
    <div style={{ padding: phone ? '8px 20px' : '8px 24px' }}>
      <QueryState q={inbox} what="the inbox" />
    </div>
  );
  const sub = inbox.data ? needLine(every.length + waiting.length) : '';

  if (phone) {
    const sum = updatesSummary(ups);
    return (
      <>
        <PhoneTop title="Inbox" sub={sub} />
        <div className="scroll">
          {parts}
          {loading}
          {none}
          {cardRows.map((c) => (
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
              current && <ItemView key={current.id} i={current} t={threadOf(current)} where={where(current)} onDone={() => setSel(null)} />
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
        {parts}
        {loading}
        {none}
        {cardRows.map((c) => (
          <CardRow key={c.id} c={c} on={card?.id === c.id} onOpen={() => setSel(c.id)} />
        ))}
        {open.map((i) => (
          <button key={i.id} className={'f-row' + (!card && current?.id === i.id ? ' on' : '')} onClick={() => setSel(i.id)}>
            <span className="dot" style={{ background: `var(--${itemTone(i)})` }} />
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
          <ItemView key={current.id} i={current} t={threadOf(current)} where={where(current)} onDone={() => setSel(null)} />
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
        <span className="c-dot" style={{ background: `var(--${itemTone(i)})` }} />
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
      <span className="c-dot" style={{ background: `var(--${itemTone(i)})` }} />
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

/**
 * The one main action of a problem that the person corrects somewhere: the
 * page of the connection or the model, the agent again, or its budget. Ether
 * closes the item when the cause is gone.
 */
function Remedy({ i, onDone }: { i: InboxItem; onDone: () => void }) {
  const { me } = useCtx();
  const git = useGit();
  const backends = useBackends();
  const resume = useAct((id: string) => call(api.PATCH('/agents/{id}', { params: { path: { id } }, body: { stopped: false } })));
  if (!i.about) return null;
  const { cause, subject } = i.about;
  const mine = (list: { id: string; person?: string | null }[] | undefined) => list?.find((x) => x.id === subject)?.person === me.person.id;
  switch (cause) {
    case 'git_connection':
      return (
        <Link className="f-btn lg pri" to="/settings/$page" params={{ page: mine(git.data) ? 'my-accounts' : 'shared-git' }}>
          Connect again
        </Link>
      );
    case 'model_sign_in':
      return (
        <Link className="f-btn lg pri" to="/settings/$page" params={{ page: mine(backends.data) ? 'my-models' : 'shared-models' }}>
          Sign in again
        </Link>
      );
    case 'agent_stopped':
      return (
        <>
          <button className="f-btn lg pri" disabled={resume.blocked} onClick={() => resume.mutate(subject, { onSuccess: onDone })}>
            Resume
          </button>
          <ErrorLine error={resume.error} />
        </>
      );
    case 'budget_used':
      return (
        <Link className="f-btn lg pri" to="/agents/$id" params={{ id: subject }}>
          Raise the budget
        </Link>
      );
    case 'package_feed':
      return (
        <Link className="f-btn lg pri" to="/settings/$page" params={{ page: 'private-packages' }}>
          Give a new credential
        </Link>
      );
  }
}

/** What the run of a question does while it waits, and how far it is. */
function RunFoot({ i, thread, who }: { i: InboxItem; thread: string; who: string }) {
  const run = useThread(i.space, thread).data?.run;
  if (!run || (i.run && run.id !== i.run)) return null;
  return (
    <p className="ib-foot">
      {i.kind === 'question' && run.state === 'needs_input' ? `${waitText(who, run)} ` : ''}
      {runText(run)}
    </p>
  );
}

/**
 * One inbox item, as on the Inbox board: a header with who asks and where,
 * Snooze, Open the thread and Dismiss; then when and from which thread, the
 * item in large type, its body, the choices or the one action of a problem,
 * and an answer box for a question.
 */
function ItemView({ i, t, where, onDone }: { i: InboxItem; t: Thread | undefined; where: string | undefined; onDone: () => void }) {
  const phone = useIsPhone();
  const work = useWork();
  const agents = useAgents();
  const worker = t?.worker ?? agents.data?.find((a) => a.id === (i.agent ?? i.about?.subject))?.name;
  const key = t?.work_item ? work.data?.find((w) => w.id === t.work_item)?.key : undefined;
  const head = headText(i, worker, where, key);
  const act = useAnswer(i);
  const body = bodyAndCommand(i);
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
      {i.agent && i.about?.cause !== 'budget_used' && (
        <Link className="f-btn" to="/agents/$id" params={{ id: i.agent }}>
          Open the agent
        </Link>
      )}
      {i.kind === 'paused' && i.project && !i.thread && (
        <Link className="f-btn" to="/projects/$id/settings/$page" params={{ id: i.project, page: 'outside' }}>
          Open the project
        </Link>
      )}
      {i.kind === 'join' && i.project && done && (
        <Link className="f-btn" to="/projects/$id" params={{ id: i.project }}>
          Open the project
        </Link>
      )}
      {!done && i.kind !== 'join' && (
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
            {worker ? (
              <span className="f-av ag" style={{ width: 22, height: 22, fontSize: 10 }} aria-hidden="true">
                {letter(worker)}
              </span>
            ) : (
              <Dot tone={done ? 'faint' : itemTone(i)} />
            )}
            <span className="tx">{head}</span>
          </span>
          <span className="grow" />
          {actions}
          {open}
        </div>
      )}
      <div className="scroll">
        <div className="ib-item" style={phone ? { padding: '8px 16px 24px' } : undefined}>
          <p className="ib-when">
            {phone ? `${head} · ` : ''}
            {phone ? agoWords(i.created) : capital(agoWords(i.created))}
            {t ? ` · ${t.title}` : ''}
          </p>
          <h2 className="ib-title">{i.title}</h2>
          {body.text && <p className="ib-body">{body.text}</p>}
          {body.command && !done && (
            <div className="copy-line">
              <span>{body.command}</span>
              <button className="f-ib" aria-label="Copy the command" onClick={() => void navigator.clipboard?.writeText(body.command ?? '')}>
                <Copy />
              </button>
            </div>
          )}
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
            <p className="muted">{i.answer ? `Answered: ${i.answer}` : `${resolvedText(i)}.`}</p>
          ) : (
            <>
              {i.about && (
                <div className="acts" style={{ gap: 10, paddingTop: 6 }}>
                  <Remedy i={i} onDone={onDone} />
                </div>
              )}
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
                    onSend={finishFirst(() => send({ answer: text.trim() }))}
                    placeholder="Or write an answer"
                  />
                </div>
              )}
              {i.thread && <RunFoot i={i} thread={i.thread} who={worker ?? 'The run'} />}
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
