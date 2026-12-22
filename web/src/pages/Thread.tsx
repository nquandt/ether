import { useCallback, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { Link, useParams } from '@tanstack/react-router';
import type { InboxItem, Message, PrRef, Run, Step, ThreadView } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useCompany, useDiff, useInbox, useThread } from '../api/hooks';
import { follows } from '../lib/follow';
import { liveText } from '../lib/runline';
import { keptText } from '../lib/kept';
import { agoWords, capital, clock, money, plural, since, useIsPhone } from '../lib/format';
import { outbox, useQueued, type QueuedView } from '../lib/outbox';
import { useReach } from '../lib/reach';
import { spaceName, useCtx } from '../shell/me';
import { COMPOSE_EVENT } from '../shell/commands';
import { Dot, ErrorLine, PlanList, QueryState, Seg, useEscape } from '../ui/bits';
import { TextBox } from '../ui/Composer';
import { Markdown } from '../ui/Markdown';
import { answeredQuestions } from '../lib/answers';
import { readableError, safeLine, sentence } from '../lib/failure';
import { hostName } from '../lib/host';
import { allRepos, parseDiff, prsText, runBranch, runChanges, runPrs } from '../lib/repos';
import { ArrowUp, Back, Close, DetailsIc, External, FileIc, Retry, StopIc } from '../ui/icons';

type Pane = 'diff' | 'details' | null;

export function ThreadPage() {
  const { space, id } = useParams({ from: '/threads/$space/$id' });
  const phone = useIsPhone();
  const { me } = useCtx();
  const q = useThread(space, id);
  const [detail, setDetail] = useState<'compact' | 'detailed'>('compact');
  const [pane, setPane] = useState<Pane>(null);
  const closePane = useCallback(() => setPane(null), []);
  useEscape(pane != null, closePane);

  if (!q.data) {
    // The phone hides the tab bar on a thread: the back link is the way out,
    // also when the thread does not load.
    const state = q.error ? <QueryState q={q} what="the thread" /> : <span className="muted">Loading…</span>;
    return (
      <div className="f-col">
        {phone ? (
          <div className="c-nav">
            <Link to="/" className="c-back" aria-label="Threads">
              <Back />
            </Link>
            <div className="mid">{state}</div>
          </div>
        ) : (
          <div className="f-head">{state}</div>
        )}
      </div>
    );
  }
  const v = q.data;
  const run = v.run ?? undefined;
  const files = runChanges(run).files.length;

  const toggle = (p: Pane) => setPane(pane === p ? null : p);

  return (
    <div style={{ display: 'flex', flex: 1, minWidth: 0, minHeight: 0, position: 'relative' }}>
      <div className="f-col">
        {phone ? (
          <div className="c-nav">
            <Link to="/" className="c-back" aria-label="Threads">
              <Back />
            </Link>
            <div className="mid">
              <b role="heading" aria-level={1}>{v.thread.title}</b>
              <span>{stateText(v)}</span>
            </div>
            <span className="grow" />
            <button className="f-ib" onClick={() => toggle('details')} aria-label="Details">
              <DetailsIc />
            </button>
          </div>
        ) : (
          <div className="f-head">
            {/* The breadcrumb of the board: where, its threads, then the title.
                One span, so a narrow header cuts it as a whole, not to bare slashes. */}
            <span className="crumb">
              {v.project ? (
                <Link to="/projects/$id/$tab" params={{ id: v.project.id, tab: 'work' }} search={{}}>
                  {v.project.name}
                </Link>
              ) : (
                <Link to="/space">{spaceName(me.person.name)}</Link>
              )}
              <span className="sep">/</span>
              {v.project ? (
                <Link to="/projects/$id/$tab" params={{ id: v.project.id, tab: 'threads' }} search={{}}>
                  Threads
                </Link>
              ) : (
                <Link to="/space">Threads</Link>
              )}
              <span className="sep">/</span>
            </span>
            <b title={v.thread.title} role="heading" aria-level={1}>{v.thread.title}</b>
            <span className="st" title={stateText(v)}>
              <StateDot v={v} />
              <span className="tx">{stateText(v)}</span>
            </span>
            <span className="grow" />
            {/* A narrow column shows one button that switches the view. */}
            <span className="hd-wide">
              <Seg
                value={detail}
                options={[
                  { value: 'compact', label: 'Compact' },
                  { value: 'detailed', label: 'Detailed' },
                ]}
                onChange={setDetail}
              />
            </span>
            <button
              className="f-btn hd-narrow"
              onClick={() => setDetail(detail === 'compact' ? 'detailed' : 'compact')}
              title="Switch between compact and detailed"
            >
              {detail === 'compact' ? 'Compact' : 'Detailed'}
            </button>
            {files > 0 && (
              <button
                className={'f-btn' + (pane === 'diff' ? ' on' : '')}
                onClick={() => toggle('diff')}
                aria-label={`Changes, ${plural(files, 'file')}`}
                title="Changes"
              >
                <FileIc />
                <span className="hd-label">Changes</span>
                <span className="muted">{files}</span>
              </button>
            )}
            {run && isLive(run) && <StopButton v={v} />}
            <button className={'f-ib' + (pane === 'details' ? ' on' : '')} onClick={() => toggle('details')} aria-label="Details">
              <DetailsIc />
            </button>
          </div>
        )}
        <ThreadScroll key={`${space}/${id}`} v={v} detail={detail}>
          <Conversation v={v} detail={detail} setDetail={setDetail} openDiff={() => setPane('diff')} />
        </ThreadScroll>
        {v.project?.archived != null ? (
          <p className="muted" style={{ textAlign: 'center', padding: '10px 24px 18px', fontSize: 14 }}>
            {v.project.name} is archived: this thread is read-only.
          </p>
        ) : (
          <ThreadComposer v={v} />
        )}
      </div>
      {pane === 'diff' && run && <DiffPane space={space} run={run} close={() => setPane(null)} />}
      {pane === 'details' && <DetailsPane v={v} close={() => setPane(null)} phone={phone} />}
    </div>
  );
}

/**
 * The scrolling part of a thread. It opens at the end, and keeps the end in
 * view while content arrives, until the reader scrolls up. A message that the
 * reader sends brings the end back.
 */
function ThreadScroll({ v, detail, children }: { v: ThreadView; detail: string; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  const last = useRef(0);
  const queued = useWaiting(v);

  const toEnd = useCallback(() => {
    const el = box.current;
    if (!el || !follow.current) return;
    el.scrollTop = el.scrollHeight;
    last.current = el.scrollTop;
  }, []);

  useLayoutEffect(() => {
    const el = box.current;
    const content = el?.firstElementChild;
    if (!el || !content) return;
    toEnd();
    const sizes = new ResizeObserver(toEnd);
    sizes.observe(el);
    sizes.observe(content);
    return () => sizes.disconnect();
  }, [toEnd]);

  // The steps open where the reader is: the page does not jump to the end.
  const shown = useRef(detail);
  useLayoutEffect(() => {
    if (shown.current === detail) return;
    shown.current = detail;
    follow.current = false;
  }, [detail]);

  const newest = queued.at(-1)?.cid;
  useLayoutEffect(() => {
    if (!newest) return;
    follow.current = true;
    toEnd();
  }, [newest, toEnd]);

  return (
    <div
      ref={box}
      className="scroll"
      style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}
      onScroll={(e) => {
        const el = e.currentTarget;
        follow.current = follows(follow.current, last.current, { top: el.scrollTop, height: el.clientHeight, full: el.scrollHeight });
        last.current = el.scrollTop;
      }}
    >
      {children}
    </div>
  );
}

function isLive(r: Run): boolean {
  return r.state === 'queued' || r.state === 'running' || r.state === 'needs_input' || r.state === 'paused';
}

function stateText(v: ThreadView): string {
  const r = v.run;
  if (!r) return v.thread.state === 'idle' ? 'No run yet' : v.thread.state;
  switch (r.state) {
    case 'queued':
      return r.waiting || 'Waiting for a sandbox';
    case 'running':
      return `${r.worker} is working · ${since(r.started)}`;
    case 'needs_input':
      return `${r.worker} asks you`;
    case 'paused':
      return 'Paused';
    case 'failed':
      return `Failed at step ${Math.max(r.step, 1)} · ${since(r.updated)}`;
    case 'stopped':
      return 'Stopped';
    case 'done':
      return runPrs(r).length > 0 ? `${prsText(runPrs(r))} open` : 'Done';
  }
}

function StateDot({ v }: { v: ThreadView }) {
  const s = v.run?.state;
  if (s === 'running' || s === 'queued') return <Dot tone="info" />;
  if (s === 'needs_input') return <Dot tone="warn" />;
  if (s === 'failed') return <Dot tone="danger" />;
  if (s === 'done') return <Dot tone="ok" />;
  return null;
}

function StopButton({ v }: { v: ThreadView }) {
  const stop = useAct(() =>
    call(api.POST('/s/{space}/threads/{id}/stop', { params: { path: { space: v.thread.space, id: v.thread.id } } })),
  );
  return (
    <button className="f-btn" disabled={stop.blocked || !!v.run?.stop_requested} onClick={() => stop.mutate(undefined)}>
      <StopIc />
      {v.run?.stop_requested ? 'Stopping…' : 'Stop'}
    </button>
  );
}

/** The open inbox item of a run, of a kind: answering it answers the run. */
function useRunItem(run: Run | undefined, kind: InboxItem['kind']): InboxItem | undefined {
  const inbox = useInbox();
  if (!run) return undefined;
  return inbox.data?.find((i) => i.run === run.id && i.kind === kind && i.resolved == null);
}

function Conversation({
  v,
  detail,
  setDetail,
  openDiff,
}: {
  v: ThreadView;
  detail: 'compact' | 'detailed';
  setDetail: (d: 'compact' | 'detailed') => void;
  openDiff: () => void;
}) {
  const { me } = useCtx();
  const run = v.run ?? undefined;
  const prs = runPrs(run);
  const changes = runChanges(run);
  const setup = v.steps.filter((s) => s.kind === 'setup');
  // A company's servers are no news to the people who work in it.
  const company = useCompany();
  const node = company ? undefined : (setup[0]?.node ?? run?.holder_name);
  // Messages after the run started come after its steps; earlier ones before.
  const before = run ? v.messages.filter((m) => m.created <= run.started) : v.messages;
  const after = run ? v.messages.filter((m) => m.created > run.started) : [];
  const asked = answeredQuestions(v.steps, v.messages);

  return (
    <div className="convo" style={{ padding: '32px 24px 20px' }}>
      {before.map((m) => (
        <MessageView key={m.id} m={m} mine={m.author_id === me.person.id} />
      ))}
      {run && (
        <>
          {detail === 'compact' ? (
            <>
              {v.steps.length > 0 && (
                <button className="f-fold q" style={{ background: 'none', cursor: 'pointer' }} onClick={() => setDetail('detailed')}>
                  {node ? `Set up on ${node}` : 'Run'} · {plural(v.steps.length, 'step')}
                </button>
              )}
              {/* A step that failed while the run went on, such as an install
                  of the project's tools; a failed run has its own box. */}
              {run.state !== 'failed' &&
                v.steps.filter((s) => s.kind === 'error').map((s) => <FailedStep key={s.id} step={s} />)}
            </>
          ) : (
            <StepList steps={v.steps} />
          )}
          {run.plan.length > 0 && <PlanList plan={run.plan} runState={run.state} />}
          {changes.files.length > 0 && (
            <button className="f-fold" style={{ background: 'none', cursor: 'pointer' }} onClick={openDiff}>
              <FileIc />
              {plural(changes.files.length, 'file')} changed
              <span style={{ color: 'var(--ok)' }}>+{changes.additions}</span>
              <span style={{ color: 'var(--danger)' }}>−{changes.deletions}</span>
            </button>
          )}
          {after.map((m) =>
            asked.has(m.id) ? (
              <p key={m.id} className="sys-msg">
                {run.worker} asked: {asked.get(m.id)} {m.author_id === me.person.id ? 'You' : m.author_name} answered
                {m.from === 'phone' ? ' from the phone' : ''}: <span style={{ color: 'var(--foreground)' }}>{m.body}</span>
              </p>
            ) : (
              <MessageView key={m.id} m={m} mine={m.author_id === me.person.id} />
            ),
          )}
          {prs.map((pr) => (
            <PrCard key={pr.url} v={v} pr={pr} run={run} inRepo={(run.repos ?? []).length > 1} />
          ))}
          <KeptBox v={v} run={run} openDiff={openDiff} />
          {run.state === 'needs_input' && run.question && <QuestionBox v={v} run={run} />}
          {run.state === 'failed' && <FailedBox v={v} run={run} showDetails={() => setDetail('detailed')} />}
          {run.state === 'stopped' && <p className="sys-msg">Stopped. The work so far is saved on the branch.</p>}
          {(run.state === 'running' || run.state === 'queued') && (
            <div className="live-line">
              <span className="f-live" />
              <span>{liveText(run)}</span>
            </div>
          )}
        </>
      )}
      <QueuedList v={v} />
    </div>
  );
}

function MessageView({ m, mine }: { m: Message; mine: boolean }) {
  if (m.author === 'system') return <SystemMessage body={m.body} />;
  if (mine) return <div className="me-msg">{m.body}</div>;
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
      <span className="faint" style={{ fontSize: 13 }}>
        {m.author_name} · {clock(m.created)}
      </span>
      {m.author === 'agent' ? (
        <div className="ag-msg md-msg">
          <Markdown text={m.body} />
        </div>
      ) : (
        <div className="me-msg" style={{ alignSelf: 'flex-start' }}>
          {m.body}
        </div>
      )}
    </div>
  );
}

/** A note from Ether in the thread (CI failed, new review comments): the first
 * paragraph as a line, the log after it folded, read as Markdown. */
function SystemMessage({ body }: { body: string }) {
  const at = body.indexOf('\n\n');
  const head = at < 0 ? body : body.slice(0, at);
  const rest = at < 0 ? '' : body.slice(at + 2).trim();
  return (
    <div className="sys-msg">
      <p>{head}</p>
      {rest && (
        <details className="sys-more">
          <summary>Show what Ether sent</summary>
          <div className="md-msg">
            <Markdown text={rest} />
          </div>
        </details>
      )}
    </div>
  );
}

function FailedStep({ step }: { step: Step }) {
  return (
    <div className="sys-msg">
      <p>{step.title}</p>
      {step.detail && (
        <details className="sys-more">
          <summary>Show the error</summary>
          <pre>{step.detail}</pre>
        </details>
      )}
    </div>
  );
}

function StepList({ steps }: { steps: Step[] }) {
  return (
    <div className="steps">
      {steps.map((s) => (
        <div key={s.id} className="sp">
          <span className="k">{s.kind}</span>
          <span className="x">
            {s.title}
            {s.detail && <pre>{s.detail}</pre>}
          </span>
          <time>{clock(s.created)}</time>
        </div>
      ))}
    </div>
  );
}

const reviewText: Record<NonNullable<PrRef['review']>, string | null> = {
  none: null,
  approved: 'Approved',
  changes_requested: 'Changes requested',
};

const checkText: Record<PrRef['checks'], string> = {
  none: 'No checks',
  pending: 'Checks running',
  passed: 'Checks passed',
  failed: 'Checks failed',
};

/** Changes that stay in the thread, with no push: the diff, and the way to a PR. */
function KeptBox({ v, run, openDiff }: { v: ThreadView; run: Run; openDiff: () => void }) {
  const open = useAct(() =>
    call(api.POST('/s/{space}/threads/{id}/pr', { params: { path: { space: v.thread.space, id: v.thread.id } } })),
  );
  const text = keptText(run);
  if (!text) return null;
  return (
    <div className="box">
      <div className="bt">
        <span className="grow">{text.title}</span>
        <button className="f-btn" onClick={openDiff}>
          View changes
        </button>
        <button className="f-btn pri" disabled={open.blocked} onClick={() => open.mutate(undefined)}>
          {open.isPending ? 'Starting…' : text.action}
        </button>
      </div>
      <span className="bs">{text.why}</span>
      <ErrorLine error={open.error} />
    </div>
  );
}

/** The fix runs Ether starts by itself on one PR (MAX_FIX_RUNS in runner.rs). */
const MAX_FIX_RUNS = 3;

/** `inRepo`: the run has several repositories, so the card says which one. */
function PrCard({ v, pr, run, inRepo }: { v: ThreadView; pr: PrRef; run: Run; inRepo: boolean }) {
  const fix = useAct((on: boolean) =>
    call(
      api.POST('/s/{space}/runs/{id}/auto-fix', {
        params: { path: { space: v.thread.space, id: run.id } },
        body: { auto_fix: on, repo: pr.repo },
      }),
    ),
  );
  const tone = pr.checks === 'failed' ? 'danger' : pr.checks === 'passed' ? 'ok' : pr.checks === 'pending' ? 'info' : 'faint';
  const review = reviewText[pr.review ?? 'none'];
  return (
    <div className="box">
      <div className="bt">
        <span className="grow">
          PR #{pr.number}
          {inRepo && (
            <>
              {' '}
              in <span className="mono">{pr.repo}</span>
            </>
          )}{' '}
          · {pr.title}
        </span>
        <a className="f-btn" href={pr.url} target="_blank" rel="noreferrer">
          Open on {hostName(pr.url)}
          <External />
        </a>
      </div>
      <div className="bs" style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
        <Dot tone={tone} />
        <span>
          {[
            checkText[pr.checks] + (pr.failed_checks.length > 0 ? `: ${pr.failed_checks.join(', ')}` : ''),
            pr.state.charAt(0).toUpperCase() + pr.state.slice(1),
            pr.review_comments > 0 ? plural(pr.review_comments, 'review comment') : null,
            (pr.outside_comments ?? 0) > 0 ? `${plural(pr.outside_comments ?? 0, 'comment')} from outside left out` : null,
            review,
          ]
            .filter(Boolean)
            .join(' · ')}
        </span>
        <span className="mono" style={{ fontSize: 12 }}>
          {pr.branch}
        </span>
      </div>
      {pr.auto_fix && pr.checks === 'failed' && (run.fix_runs ?? 0) >= MAX_FIX_RUNS && run.state === 'done' && (
        <span className="bs">
          {run.worker} tried {MAX_FIX_RUNS} fixes, and the checks still fail. Ether stopped fixing by itself: tell{' '}
          {run.worker} what to change.
        </span>
      )}
      <label className="switch">
        <input type="checkbox" checked={pr.auto_fix} disabled={fix.blocked} onChange={(e) => fix.mutate(e.target.checked)} />
        Fix failed checks and review comments by itself
      </label>
      <ErrorLine error={fix.error} />
    </div>
  );
}

/** The messages of this thread that wait in the browser, after the rest. */
/** The messages of this browser that the thread does not have yet. */
function useWaiting(v: ThreadView): QueuedView[] {
  const sent = useMemo(() => v.messages.map((m) => m.client_id), [v.messages]);
  return useQueued(v.thread.space, v.thread.id, sent);
}

function QueuedList({ v }: { v: ThreadView }) {
  const queued = useWaiting(v);
  return (
    <>
      {queued.map((q) => (
        <QueuedMessage key={q.cid} q={q} />
      ))}
    </>
  );
}

/**
 * A message that is not sent yet (row 10, OfflinePhone): faded, with what
 * happens to it. While it waits, it can be edited or removed. If the node
 * refuses it (the thread is gone), it can be copied or discarded.
 */
function QueuedMessage({ q }: { q: QueuedView }) {
  const live = useReach() === 'live';
  const [draft, setDraft] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const meta: CSSProperties = { fontSize: 13, color: 'var(--faint)', display: 'flex', gap: 10, alignItems: 'center' };
  const link: CSSProperties = { background: 'none', border: 0, padding: 0, color: 'var(--muted-foreground)', font: 'inherit', cursor: 'pointer' };

  if (draft != null) {
    const done = (save: boolean) => {
      if (save) outbox.edit(q.cid, draft);
      outbox.release(q.cid);
      setDraft(null);
    };
    return (
      <div className="queued" style={{ alignSelf: 'flex-end', width: '100%', maxWidth: 520, display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: 6 }}>
        <div className="f-composer" style={{ width: '100%' }}>
          <TextBox value={draft} onChange={setDraft} onSend={() => done(true)} placeholder="Write a message" queues autoFocus />
        </div>
        <span style={meta}>
          <button style={link} onClick={() => done(false)}>
            Cancel
          </button>
          <button className="f-btn pri" disabled={!draft.trim()} onClick={() => done(true)}>
            Save
          </button>
        </span>
      </div>
    );
  }

  return (
    <div className="queued" style={{ alignSelf: 'flex-end', maxWidth: 520, display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: 4 }}>
      <div className="me-msg" style={{ opacity: 0.7 }}>
        {q.text}
      </div>
      {q.state === 'failed' ? (
        <span style={{ ...meta, color: 'var(--danger)' }} role="status">
          <span>Not sent · {q.error}</span>
          <button
            style={link}
            onClick={() =>
              void navigator.clipboard?.writeText(q.text).then(
                () => setCopied(true),
                () => setCopied(false),
              )
            }
          >
            {copied ? 'Copied' : 'Copy'}
          </button>
          <button style={link} onClick={() => outbox.remove(q.cid)}>
            Discard
          </button>
        </span>
      ) : q.state === 'sending' ? (
        <span style={meta}>Sending…</span>
      ) : (
        <span style={meta}>
          <span>{live ? 'Not sent yet' : 'Not sent yet · sends when online'}</span>
          <button style={link} onClick={() => outbox.hold(q.cid) && setDraft(q.text)}>
            Edit
          </button>
          <button style={link} onClick={() => outbox.remove(q.cid)}>
            Remove
          </button>
        </span>
      )}
    </div>
  );
}

/** Answers a run through its inbox item when there is one, so the item
 * resolves too; otherwise as a message in the thread. */
export async function answerRun(v: ThreadView, item: InboxItem | undefined, text: string): Promise<void> {
  if (item) {
    await call(
      api.POST('/s/{space}/inbox/{id}', { params: { path: { space: item.space, id: item.id } }, body: { answer: text } }),
    );
  } else {
    await call(
      api.POST('/s/{space}/threads/{id}/messages', {
        params: { path: { space: v.thread.space, id: v.thread.id } },
        body: { text },
      }),
    );
  }
}

function QuestionBox({ v, run }: { v: ThreadView; run: Run }) {
  const item = useRunItem(run, 'question');
  const answer = useAct((text: string) => answerRun(v, item, text));
  const q = run.question;
  if (!q) return null;
  return (
    <div className="box warn">
      <div className="bt">
        <Dot tone="warn" />
        {run.worker} asks you
      </div>
      <div className="bb">{q.text}</div>
      {q.options.length > 0 && (
        <div className="acts">
          {q.options.map((o, i) => (
            <button key={o} className={'f-btn' + (i === 0 ? ' pri' : '')} disabled={answer.blocked} onClick={() => answer.mutate(o)}>
              {o}
            </button>
          ))}
        </div>
      )}
      <span className="bs">Or write your answer below.</span>
      <ErrorLine error={answer.error} />
    </div>
  );
}

/** The failure box of the ThreadFailed board: where the run stopped, why in
 * words, what is safe, and the ways on. */
function FailedBox({ v, run, showDetails }: { v: ThreadView; run: Run; showDetails: () => void }) {
  const item = useRunItem(run, 'failed');
  const retry = useAct(() => answerRun(v, item, 'Retry'));
  const step = Math.max(run.step, 1);
  return (
    <div className="box danger">
      <div className="bt">
        <Dot tone="danger" />
        The run stopped at step {step}
      </div>
      <div className="bb">
        {sentence(readableError(run.error || 'The run failed.'))}
        {(run.retries ?? 0) > 0 ? ' Ether tried once more, and it failed in the same way.' : ''}
      </div>
      <span className="bs">{safeLine(step, runBranch(run), prsText(runPrs(run)))}</span>
      <div className="acts">
        <button className="f-btn pri" disabled={retry.blocked} onClick={() => retry.mutate(undefined)}>
          <Retry />
          Retry from the last step
        </button>
        <button className="f-btn" onClick={showDetails}>
          Details
        </button>
        <span className="grow" />
        <span className="faint" style={{ fontSize: 13 }}>
          Or tell {run.worker} what to change
        </span>
      </div>
      <ErrorLine error={retry.error} />
    </div>
  );
}

function ThreadComposer({ v }: { v: ThreadView }) {
  const phone = useIsPhone();
  const [text, setText] = useState('');
  const run = v.run;
  const ph =
    run?.state === 'needs_input'
      ? 'Reply'
      : run && isLive(run)
        ? `Steer ${run.worker}`
        : run?.state === 'failed'
          ? `Tell ${run.worker} what to change, then it retries`
        : run && runPrs(run).length > 0
          ? `Tell ${run.worker} what to change`
          : 'Write a message';
  // Every message goes through the outbox: it sends at once when a node
  // answers, and waits in the browser when none does, in order.
  const go = () => {
    const t = text.trim();
    if (!t) return;
    outbox.add(v.thread.space, v.thread.id, t);
    setText('');
  };
  if (phone) {
    return (
      <div className="c-comp" style={{ paddingBottom: 12 }}>
        <div className="c-field">
          <TextBox value={text} onChange={setText} onSend={go} placeholder={ph} queues focusOn={COMPOSE_EVENT} />
          <button className="c-round send" disabled={!text.trim()} onClick={go} aria-label="Send">
            <ArrowUp />
          </button>
        </div>
      </div>
    );
  }
  return (
    <div style={{ display: 'flex', justifyContent: 'center', padding: '0 24px 18px', flex: 'none' }}>
      <div style={{ width: '100%', maxWidth: 720 }}>
        <div className="f-composer">
          <TextBox value={text} onChange={setText} onSend={go} placeholder={ph} queues focusOn={COMPOSE_EVENT} />
          <div className="bar">
            <span className="grow" />
            <button className="send" disabled={!text.trim()} onClick={go} aria-label="Send">
              <ArrowUp />
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

function DiffPane({ space, run, close }: { space: string; run: Run; close: () => void }) {
  const diff = useDiff(space, run.id, true);
  const parsed = useMemo(() => (diff.data?.repos ?? []).flatMap((r) => parseDiff(r.folder, r.text)), [diff.data]);
  const files = runChanges(run).files;
  const [sel, setSel] = useState(files[0]?.key ?? '');
  const shown = parsed.find((f) => f.key === sel) ?? parsed[0];
  const branch = runBranch(run) ?? undefined;
  const several = (run.repos ?? []).length > 1;

  return (
    <div className="side-pane">
      <div className="pane-head">
        <b style={{ fontSize: 14, flex: 1 }}>Changes</b>
        <span className="faint" style={{ fontSize: 13 }} title={branch}>
          {branch}
        </span>
        <button className="f-ib" onClick={close} aria-label="Close">
          <Close />
        </button>
      </div>
      <div style={{ padding: 8, borderBottom: '1px solid var(--border)', maxHeight: 200, overflowY: 'auto', flex: 'none' }}>
        {files.map((f) => (
          <button key={f.key} className={'file-row' + (shown?.key === f.key ? ' on' : '')} onClick={() => setSel(f.key)}>
            <span className="mono grow" style={{ fontSize: 12, color: 'var(--foreground)', overflow: 'hidden', textOverflow: 'ellipsis' }}>
              {several && <span className="faint">{f.folder}/</span>}
              {f.path}
            </span>
            <span style={{ color: 'var(--ok)', fontSize: 12 }}>+{f.additions}</span>
            <span style={{ color: 'var(--danger)', fontSize: 12 }}>−{f.deletions}</span>
          </button>
        ))}
      </div>
      <div className="scroll" style={{ padding: 12 }}>
        <ErrorLine error={diff.error} />
        {diff.isPending && <p className="muted">Loading the diff…</p>}
        {diff.data && !shown && <p className="muted">The diff is empty.</p>}
        {shown && <DiffLines lines={shown.lines} />}
      </div>
    </div>
  );
}

function DiffLines({ lines }: { lines: string[] }) {
  let a = 0;
  let b = 0;
  return (
    <div className="code diff">
      {lines.map((l, i) => {
        const h = /^@@ -(\d+)(?:,\d+)? \+(\d+)/.exec(l);
        if (h) {
          a = Number(h[1]);
          b = Number(h[2]);
          return (
            <div key={i} className="dl h">
              <span className="ln" />
              <span className="mk" />
              {l}
            </div>
          );
        }
        const k = l[0];
        const cls = k === '+' ? 'dl a' : k === '-' ? 'dl d' : 'dl';
        const n = k === '-' ? a++ : k === '+' ? b++ : (a++, b++);
        return (
          <div key={i} className={cls}>
            <span className="ln">{l === '' && i === lines.length - 1 ? '' : n}</span>
            <span className="mk">{k === '+' || k === '-' ? k : ''}</span>
            {l.slice(1)}
          </div>
        );
      })}
    </div>
  );
}

function DetailsPane({ v, close, phone }: { v: ThreadView; close: () => void; phone: boolean }) {
  const { me } = useCtx();
  const run = v.run;
  const changes = runChanges(run);
  const company = useCompany();
  const rows: [string, string][] = [];
  rows.push(['Where', v.project?.name ?? spaceName(me.person.name)]);
  const repos = run?.repos ?? v.thread.repos ?? [];
  if (repos.length > 0) rows.push([repos.length > 1 ? 'Repos' : 'Repo', allRepos(repos)]);
  if (run) {
    rows.push(['Worker', run.worker]);
    rows.push(['Model', run.model]);
    if (run.holder_name && !company) rows.push(['Node', run.holder_name]);
    const branch = runBranch(run);
    if (branch) rows.push(['Branch', branch]);
    rows.push(['Spent', money(run.spent_cents)]);
    rows.push(['Tokens', run.tokens.toLocaleString()]);
    rows.push(['Step', String(run.step)]);
    rows.push(['Started', capital(agoWords(run.started))]);
  }
  if (v.work_item) rows.push(['Work item', `${v.work_item.key} · ${v.work_item.title}`]);
  const kv = (
    <div className="f-kv">
      {rows.map(([k, val]) => [<span key={k}>{k}</span>, <span key={k + 'v'}>{val}</span>])}
    </div>
  );
  if (phone) {
    return (
      <>
        <div className="m-scrim" onClick={close} />
        <div className="m-sheet">
          <span className="m-grab" />
          <b style={{ fontSize: 17 }}>Details</b>
          {kv}
          {run && isLive(run) && <StopButton v={v} />}
          {changes.files.length > 0 && (
            <p className="muted" style={{ fontSize: 14 }}>
              {plural(changes.files.length, 'file')} changed · +{changes.additions} −{changes.deletions}
            </p>
          )}
        </div>
      </>
    );
  }
  return (
    <div className="side-pane narrow">
      <div className="pane-head">
        <b style={{ fontSize: 14, flex: 1 }}>Details</b>
        <button className="f-ib" onClick={close} aria-label="Close">
          <Close />
        </button>
      </div>
      <div className="scroll" style={{ padding: '8px 20px' }}>
        {kv}
      </div>
    </div>
  );
}
