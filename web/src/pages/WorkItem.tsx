import { Fragment, useState } from 'react';
import { Link, useCanGoBack, useNavigate, useParams, useRouter } from '@tanstack/react-router';
import type { ItemState, ListedItem, Project, ListedThread } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useComments, usePeople, useProjects, useSourceComments, useStart, useThreads, useWork } from '../api/hooks';
import { agoWords, capital, initials, letter, money, plural, useIsPhone } from '../lib/format';
import { decisionLine, decisionOf, itemTone, statusLine, type Decision } from '../lib/work';
import { talk } from '../lib/workSource';
import { useCtx } from '../shell/me';
import { AssigneePicker, useAssigned } from '../ui/assignee';
import { Dot, Empty, ErrorLine, QueryState, useEscape } from '../ui/bits';
import { Back, Close, External } from '../ui/icons';
import { TextBox } from '../ui/Composer';
import { finishFirst } from '../ui/dictate';
import { Markdown } from '../ui/Markdown';
import { Picker } from '../ui/Picker';
import { PausedView } from './Paused';

const STATES: { value: ItemState; label: string }[] = [
  { value: 'todo', label: 'Todo' },
  { value: 'doing', label: 'In progress' },
  { value: 'review', label: 'In review' },
  { value: 'done', label: 'Done' },
];

export function threadOf(i: { thread?: string | null }, threads: ListedThread[] | undefined): ListedThread | undefined {
  return i.thread ? threads?.find((t) => t.id === i.thread) : undefined;
}

/** The composer of the thread that the click opens gets the cursor. */
const compose = () => setTimeout(() => window.dispatchEvent(new Event('ether:compose')), 0);

/** The buttons of a decision: the PR on its host, and the agent in the thread. */
function DecisionActs({ d, t, wide }: { d: Decision; t: ListedThread | undefined; wide?: boolean }) {
  const size = wide ? ' wide' : '';
  return (
    <>
      {d.links.map((l, n) => (
        <a key={l.url} className={`f-btn${size}${n === 0 && d.kind !== 'fix' && d.kind !== 'changes' ? ' pri' : ''}`} href={l.url} target="_blank" rel="noreferrer">
          {l.label}
          <External size={14} />
        </a>
      ))}
      {d.ask && t && (
        <Link
          className={`f-btn${size}${d.kind === 'answer' ? ' pri' : ''}`}
          to="/threads/$space/$id"
          params={{ space: t.space, id: t.id }}
          onClick={compose}
        >
          {d.ask}
        </Link>
      )}
    </>
  );
}

/** What a person decides now, as on the WorkItem board. Ether never merges: the button opens the PR. */
function DecisionBox({ d, t }: { d: Decision; t: ListedThread | undefined }) {
  return (
    <div className={`w-dec ${d.tone}`} role="group" aria-label="Your decision">
      <p>
        <b>{d.lead}</b> {d.text}
      </p>
      <div className="acts">
        <DecisionActs d={d} t={t} />
      </div>
    </div>
  );
}

/** Title, status, decision, text and facts: the same in the peek and on the page. */
function ItemBody({ i, t, project, docked }: { i: ListedItem; t: ListedThread | undefined; project: Project | undefined; docked?: boolean }) {
  const navigate = useNavigate();
  const people = usePeople();
  const { offline } = useCtx();
  const who = useAssigned()(i, t);
  const start = useStart(
    () => call(api.POST('/work/{id}/start', { params: { path: { id: i.id } } })),
    (v) => v,
  );
  const patch = useAct((state: ItemState) => call(api.PATCH('/work/{id}', { params: { path: { id: i.id } }, body: { state } })));
  const d = decisionOf(i, t);
  const prs = i.prs ?? [];
  const owner = i.created_by && (people.data?.find((p) => p.id === i.created_by)?.name ?? 'Someone');
  const archived = project?.archived != null;
  const from = i.source;
  return (
    <>
      <h2 className="w-title">{i.title}</h2>
      <p className="w-status">
        <Dot tone={itemTone(i, t)} />
        <span>{statusLine(i, who?.name)}</span>
      </p>
      {d && !docked && <DecisionBox d={d} t={t} />}
      {d && docked && d.text && d.lead !== 'CI failed' && <p className={`w-say ${d.tone}`}>{d.kind === 'answer' ? d.text : `${d.lead} ${d.text}`}</p>}
      {i.body && (from ? <Markdown text={i.body} /> : <p className="w-body">{i.body}</p>)}
      {((!i.thread && !archived) || from) && (
        <div className="acts">
          {!i.thread && !archived && (
          <button
            className="f-btn pri"
            disabled={start.blocked}
            onClick={() =>
              start.mutate(undefined, {
                onSuccess: (v) => void navigate({ to: '/threads/$space/$id', params: { space: v.thread.space, id: v.thread.id } }),
              })
            }
          >
            {i.assignee?.kind === 'agent' && who ? `Start with ${who.name}` : 'Start'}
          </button>
          )}
          {from && (
            <a className="f-btn" href={from.url} target="_blank" rel="noreferrer">
              Open in Azure DevOps
              <External size={14} />
            </a>
          )}
        </div>
      )}
      <div className="f-kv w-facts">
        <span>State</span>
        <span>
          {from?.live ? (
            STATES.find((s) => s.value === i.state)?.label
          ) : (
            <Picker<ItemState> label="State" className="w-pick" disabled={archived || offline} value={i.state} onChange={(s) => patch.mutate(s)} options={STATES} />
          )}
        </span>
        {from && (
          <>
            <span>Azure DevOps</span>
            <span>
              {from.live
                ? [from.kind, from.state, from.assigned_to].filter(Boolean).join(' · ')
                : 'Not connected now: this is an item of Ether'}
            </span>
          </>
        )}
        <span>Assignee</span>
        <span>{project ? <AssigneePicker i={i} project={project} /> : (who?.name ?? 'Nobody')}</span>
        {owner && (
          <>
            <span>Owner</span>
            <span>{owner}</span>
          </>
        )}
        {t && (
          <>
            <span>Thread</span>
            <span>
              <Link to="/threads/$space/$id" params={{ space: t.space, id: t.id }}>
                {t.title}
              </Link>
            </span>
          </>
        )}
        {prs.map((pr) => (
          <Fragment key={pr.url}>
            <span>Pull request</span>
            <span>
              <a href={pr.url} target="_blank" rel="noreferrer">
                {prs.length > 1 && `${pr.repo} `}#{pr.number} · {prState(pr)} <External />
              </a>
            </span>
          </Fragment>
        ))}
        {i.runs > 0 && (
          <>
            <span>Spend</span>
            <span>
              {money(i.spent_cents)} · {plural(i.runs, 'run')}
            </span>
          </>
        )}
        <span>Updated</span>
        <span>{capital(agoWords(i.updated))}</span>
      </div>
      <ErrorLine error={start.error ?? patch.error} />
      <Comments key={i.id} item={i.id} closed={archived} outside={from?.live === true} />
    </>
  );
}

/**
 * What people and agents say about the item, the oldest first, and a box to
 * add to it. `outside`: with what people say in Azure DevOps.
 */
function Comments({ item, closed, outside }: { item: string; closed: boolean; outside: boolean }) {
  const comments = useComments(item);
  const there = useSourceComments(item, outside);
  const [text, setText] = useState('');
  const add = useAct(() => call(api.POST('/work/{id}/comments', { params: { path: { id: item } }, body: { body: text.trim() } })));
  const send = finishFirst(() => {
    if (text.trim() && !add.blocked) add.mutate(undefined, { onSuccess: () => setText('') });
  });
  const list = talk(comments.data ?? [], (outside && there.data) || []);
  if (closed && !list.length) return null;
  return (
    <section className="w-coms" aria-label="Comments">
      <h3>Comments</h3>
      {comments.isError && <QueryState q={comments} what="the comments" />}
      {outside && there.isError && <QueryState q={there} what="the comments in Azure DevOps" />}
      {list.map((c) => (
        <article key={c.id} className="w-com">
          <span className={'f-av' + (c.agent ? ' ag' : '')} aria-hidden="true">
            {c.agent ? letter(c.author_name) : initials(c.author_name)}
          </span>
          <div>
            <p className="who">
              <b>{c.author_name}</b>{' '}
              <span className="muted">
                {agoWords(c.created)}
                {c.outside && ' · in Azure DevOps'}
              </span>
            </p>
            <Markdown text={c.body} />
          </div>
        </article>
      ))}
      {!closed && (
        <div className="f-composer w-add">
          <TextBox value={text} onChange={setText} onSend={send} placeholder={outside ? 'Add a comment, also in Azure DevOps' : 'Add a comment'} />
          <button className="f-btn" disabled={!text.trim() || add.blocked} onClick={send}>
            Comment
          </button>
        </div>
      )}
      <ErrorLine error={add.error} />
    </section>
  );
}

/** "merged", "closed", or the checks of an open PR. */
function prState(pr: { state: string; checks: string }): string {
  if (pr.state !== 'open') return pr.state;
  return pr.checks === 'none' ? 'no checks' : pr.checks === 'pending' ? 'checks run' : `checks ${pr.checks}`;
}

/** The side pane of a list or the board, with a link to the full page. */
export function Peek({ i, t, close }: { i: ListedItem; t: ListedThread | undefined; close: () => void }) {
  useEscape(true, close);
  const projects = useProjects();
  return (
    <div className="peek">
      <div className="pane-head">
        <span className="mono faint" style={{ fontSize: 12, flex: 1 }}>
          {i.key}
        </span>
        <Link className="f-btn" to="/work/$item" params={{ item: i.id }}>
          Open full page
        </Link>
        <button className="f-ib" onClick={close} aria-label="Close">
          <Close />
        </button>
      </div>
      <div className="scroll w-item">
        <ItemBody i={i} t={t} project={projects.data?.find((p) => p.id === i.project)} />
      </div>
    </div>
  );
}

/** "< Work": the list that the person came from, else the Work tab of the project. */
function BackToWork({ project }: { project: string | undefined }) {
  const router = useRouter();
  const canGoBack = useCanGoBack();
  const to = project
    ? ({ to: '/projects/$id/$tab', params: { id: project, tab: 'work' }, search: {} } as const)
    : ({ to: '/work', search: {} } as const);
  return (
    <Link
      {...to}
      className="c-back"
      onClick={(e) => {
        if (!canGoBack) return;
        e.preventDefault();
        router.history.back();
      }}
    >
      <Back />
      Work
    </Link>
  );
}

/** A work item on its own page (WorkItemPhone board; on a desktop "Open full page"). */
export function WorkItemPage() {
  const { item } = useParams({ from: '/work/$item' });
  const phone = useIsPhone();
  const { offline } = useCtx();
  const work = useWork();
  const threads = useThreads();
  const projects = useProjects();
  const i = work.data?.find((x) => x.id === item);
  if (offline && !work.data) return <PausedView />;
  const p = projects.data?.find((x) => x.id === i?.project);
  const t = i && threadOf(i, threads.data);
  const gone = work.data && !i && <Empty title="No such work item">It is deleted, or you cannot read its project.</Empty>;

  if (phone) {
    const d = i && decisionOf(i, t);
    return (
      <>
        <div className="c-nav">
          <BackToWork project={i?.project} />
          <span style={{ flex: 1 }} />
          {i && <span className="mono faint w-key">{i.key}</span>}
        </div>
        <div className="scroll w-item">
          <QueryState q={work} what="the work item" />
          {i && <ItemBody i={i} t={t} project={p} docked />}
          {gone}
        </div>
        {d && (
          <div className="w-dock" role="group" aria-label="Your decision">
            <p>{decisionLine(d, i.prs)}</p>
            <DecisionActs d={d} t={t} wide />
          </div>
        )}
      </>
    );
  }
  return (
    <div className="f-col">
      <div className="f-head">
        <span className="crumb muted">
          {p ? (
            <Link to="/projects/$id/$tab" params={{ id: p.id, tab: 'work' }} search={{}}>
              {p.name}
            </Link>
          ) : (
            <Link to="/work" search={{}}>
              Work
            </Link>
          )}
          <span className="sep faint">/</span>
        </span>
        <b role="heading" aria-level={1} className="mono w-key">
          {i?.key ?? 'Work item'}
        </b>
      </div>
      <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
        <div className="page w-item">
          <QueryState q={work} what="the work item" />
          {i && <ItemBody i={i} t={t} project={p} />}
          {gone}
        </div>
      </div>
    </div>
  );
}
