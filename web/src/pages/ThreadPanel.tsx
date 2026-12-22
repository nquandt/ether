/**
 * The side panel of a thread: the plan, what the thread made, what it
 * belongs to, and the facts of the run. On a phone it is a sheet.
 */
import type { ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import type { ThreadView } from '../api/client';
import { useCompany } from '../api/hooks';
import { LEVELS, type Level } from '../lib/feed';
import { agoWords, capital, money, plural } from '../lib/format';
import { hostName } from '../lib/host';
import { outputsOf, type Output } from '../lib/outputs';
import { planMarks, planProgress } from '../lib/plan';
import { allRepos, runBranch } from '../lib/repos';
import { spaceName, useCtx } from '../shell/me';
import { Dot, PlanList, Seg } from '../ui/bits';
import { BranchIc, ChevRight, Close, CubeIc, External, FileIc, FolderIc, PrIc, WorkIc } from '../ui/icons';

/** Whether the panel has more to say than the facts of the run: it then opens by itself. */
export function panelContent(v: ThreadView): boolean {
  return (v.run?.plan.length ?? 0) > 0 || outputsOf(v).length > 0 || v.work_item != null || v.thread.source != null;
}

export function ThreadPanel({
  v,
  close,
  phone,
  openDiff,
  level,
  setLevel,
  stop,
}: {
  v: ThreadView;
  close: () => void;
  phone: boolean;
  openDiff: () => void;
  level: Level;
  setLevel: (l: Level) => void;
  /** The Stop button of a live run, on a phone. */
  stop?: ReactNode;
}) {
  const plan = v.run?.plan ?? [];
  const outputs = outputsOf(v);
  const body = (
    <>
      {plan.length > 0 && v.run && (
        <Section title="Plan" note={`${planProgress(plan)} done`}>
          <PlanBar plan={plan} runState={v.run.state} />
          <PlanList plan={plan} runState={v.run.state} />
        </Section>
      )}
      {outputs.length > 0 && (
        <Section title="Outputs">
          {outputs.map((o) => (
            <OutputRow key={o.key} o={o} openDiff={openDiff} />
          ))}
        </Section>
      )}
      <Related v={v} />
      <Facts v={v} />
    </>
  );
  if (phone) {
    return (
      <>
        <div className="m-scrim" onClick={close} />
        <div className="m-sheet tp" role="dialog" aria-label="About this thread">
          <span className="m-grab" />
          <div className="tp-lv">
            <Seg label="Detail of the steps" value={level} options={LEVELS} onChange={setLevel} />
          </div>
          {body}
          {stop}
        </div>
      </>
    );
  }
  return (
    <aside className="side-pane narrow" aria-label="About this thread">
      <div className="pane-head">
        <b style={{ fontSize: 14, flex: 1 }}>About this thread</b>
        <button className="f-ib" onClick={close} aria-label="Close" title="Close">
          <Close />
        </button>
      </div>
      <div className="scroll tp">{body}</div>
    </aside>
  );
}

function Section({ title, note, children }: { title: string; note?: string; children: ReactNode }) {
  return (
    <section className="tp-s">
      <h2>
        {title}
        {note && <span>{note}</span>}
      </h2>
      {children}
    </section>
  );
}

/** One short bar for each step of a plan, as on the ThreadPhone board. */
export function PlanBar({ plan, runState }: { plan: { state: string }[]; runState: string }) {
  return (
    <span className="plan-bar" aria-hidden="true">
      {planMarks(plan, runState).map((mark, i) => (
        <span key={i} className={mark} />
      ))}
    </span>
  );
}

function OutputRow({ o, openDiff }: { o: Output; openDiff: () => void }) {
  switch (o.kind) {
    case 'pr':
      return (
        <a className="tp-r" href={o.url} target="_blank" rel="noreferrer" title={`Open on ${o.host}`}>
          <span className="i">
            <PrIc />
          </span>
          <span className="tx">
            <span className="t">{o.title}</span>
            <span className="d">
              #{o.number}
              {o.repo && ` · ${o.repo}`} · {o.host}
            </span>
            <span className="d s">
              <Dot tone={o.tone} />
              {[o.state, ...o.notes].join(' · ')}
            </span>
          </span>
          <span className="go">
            <External />
          </span>
        </a>
      );
    case 'changes':
      return (
        <button type="button" className="tp-r" onClick={openDiff}>
          <span className="i">
            <FileIc />
          </span>
          <span className="tx">
            <span className="t">{plural(o.files, 'file')} changed</span>
            <span className="d">
              <span style={{ color: 'var(--ok)' }}>+{o.additions}</span> <span style={{ color: 'var(--danger)' }}>−{o.deletions}</span>
            </span>
          </span>
          <span className="go">
            <ChevRight />
          </span>
        </button>
      );
  }
}

const ITEM_STATE: Record<string, string> = { todo: 'Todo', doing: 'In progress', review: 'In review', done: 'Done' };

/** What the thread belongs to: its project, its work item, the issue or PR that started it, its branch. */
function Related({ v }: { v: ThreadView }) {
  const { me } = useCtx();
  const branch = runBranch(v.run);
  const src = v.thread.source;
  return (
    <Section title="Related">
      {v.project ? (
        <Link className="tp-r one" to="/projects/$id/$tab" params={{ id: v.project.id, tab: 'work' }} search={{}}>
          <RelatedText icon={<CubeIc size={16} />} text={v.project.name} note="Project" />
        </Link>
      ) : (
        <Link className="tp-r one" to="/space">
          <RelatedText icon={<FolderIc size={16} />} text={spaceName(me.person.name)} note="Private" />
        </Link>
      )}
      {v.work_item && (
        <Link
          className="tp-r one"
          to="/projects/$id/$tab"
          params={{ id: v.work_item.project, tab: 'work' }}
          search={{ view: 'list', item: v.work_item.id }}
          title={v.work_item.title}
        >
          <RelatedText icon={<WorkIc size={16} />} text={`${v.work_item.key} · ${v.work_item.title}`} note={ITEM_STATE[v.work_item.state] ?? ''} />
        </Link>
      )}
      {src && (
        <a className="tp-r one" href={src.url} target="_blank" rel="noreferrer">
          <RelatedText
            icon={<External size={16} />}
            text={`${src.kind === 'issue' ? 'Issue' : 'PR'} #${src.number} · ${src.repo}`}
            note={src.host === 'azure_devops' ? 'Azure DevOps' : hostName(src.url)}
          />
        </a>
      )}
      {branch && (
        <span className="tp-r one" title={branch}>
          <RelatedText icon={<BranchIc size={16} />} text={branch} note="Branch" code />
        </span>
      )}
    </Section>
  );
}

function RelatedText({ icon, text, note, code }: { icon: ReactNode; text: string; note: string; code?: boolean }) {
  return (
    <>
      <span className="i">{icon}</span>
      <span className={'t' + (code ? ' mono' : '')}>{text}</span>
      <span className="n">{note}</span>
    </>
  );
}

/** The facts of the run, as pairs. */
function Facts({ v }: { v: ThreadView }) {
  const company = useCompany();
  const run = v.run;
  const rows: [string, string][] = [];
  const repos = run?.repos ?? v.thread.repos ?? [];
  if (repos.length > 0) rows.push([repos.length > 1 ? 'Repos' : 'Repo', allRepos(repos)]);
  if (run) {
    rows.push(['Worker', run.worker]);
    rows.push(['Model', run.model]);
    if (run.holder_name && !company) rows.push(['Node', run.holder_name]);
    rows.push(['Spent', money(run.spent_cents)]);
    rows.push(['Tokens', run.tokens.toLocaleString()]);
    rows.push(['Step', String(run.step)]);
    rows.push(['Started', capital(agoWords(run.started))]);
  }
  if (rows.length === 0) return null;
  return (
    <Section title="Details">
      <div className="f-kv">
        {rows.map(([k, val]) => [
          <span key={k}>{k}</span>,
          <span key={k + 'v'} title={val}>
            {val}
          </span>,
        ])}
      </div>
    </Section>
  );
}
