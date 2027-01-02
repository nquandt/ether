/**
 * The side panel of a thread: the plan, what the thread made, what it
 * belongs to, and the facts of the run. On a phone it is a sheet.
 */
import type { ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import type { HelperInfo, ThreadFile, ThreadView } from '../api/client';
import { useAgents, useCompany, useNodes } from '../api/hooks';
import { pushedText } from '../lib/branch';
import { shownName, type Shelf } from '../lib/canvas';
import { savedText } from '../lib/files';
import { LEVELS, nextLevel, type Level } from '../lib/feed';
import { agoWords, capital, money, plural } from '../lib/format';
import { helperLine, helperState, helpersSpend } from '../lib/helpers';
import { hostName } from '../lib/host';
import { outputsOf, type Output } from '../lib/outputs';
import { planMarks, planProgress } from '../lib/plan';
import { allRepos, runBranch, runChanges } from '../lib/repos';
import { spaceName, useCtx } from '../shell/me';
import { Delta, Dot, PlanList } from '../ui/bits';
import { FileKindIc, FileLink } from '../ui/files';
import { BranchIc, ChevRight, Close, CubeIc, External, FileIc, FolderIc, PrIc, WorkIc } from '../ui/icons';

/** Whether the panel has more to say than the facts of the run: it then opens by itself. */
export function panelContent(v: ThreadView, files: readonly ThreadFile[], shelf: Shelf): boolean {
  return (
    (v.run?.plan.length ?? 0) > 0 ||
    outputsOf(v, files, shelf).length > 0 ||
    v.work_item != null ||
    v.thread.source != null ||
    v.helpers.length > 0 ||
    v.started_from != null ||
    v.started.length > 0
  );
}

export function ThreadPanel({
  v,
  saved,
  shelf,
  close,
  phone,
  openDiff,
  level,
  setLevel,
  state,
  stop,
}: {
  v: ThreadView;
  /** The files that the runs saved for people. */
  saved: readonly ThreadFile[];
  shelf: Shelf;
  close: () => void;
  phone: boolean;
  openDiff: () => void;
  level: Level;
  setLevel: (l: Level) => void;
  /** The dot and the state of the run, on a phone. */
  state: ReactNode;
  /** The Stop button of a live run, on a phone. */
  stop?: ReactNode;
}) {
  const plan = v.run?.plan ?? [];
  const outputs = outputsOf(v, saved, shelf);
  const about = (f: ThreadFile) => ({ name: shownName(f, shelf), text: savedText(saved, f, shelf), canvas: shelf.canvases.has(f.id) });
  const shownPlan = (
    <>
      {plan.length > 0 && v.run && (
        <Section title="Plan" note={`${planProgress(plan)} done`}>
          <PlanBar plan={plan} runState={v.run.state} />
          <PlanList plan={plan} runState={v.run.state} />
        </Section>
      )}
    </>
  );
  if (phone) {
    const files = runChanges(v.run).files.length;
    // The changes have their own button at the end of the sheet.
    const made = outputs.filter((o) => o.kind !== 'changes');
    return (
      <>
        <div className="m-scrim" onClick={close} />
        <div className="m-sheet tp" role="dialog" aria-label="About this thread">
          <span className="m-grab" />
          <div className="rs-h">
            <b>{v.run ? (v.run.number != null ? `Run ${v.run.number}` : 'Run') : 'Thread'}</b>
            <span className="rs-st">{state}</span>
          </div>
          {shownPlan}
          {made.length > 0 && (
            <Section title="Outputs">
              {made.map((o) => (
                <OutputRow space={v.thread.space} key={o.key} o={o} about={about} openDiff={openDiff} />
              ))}
            </Section>
          )}
          <Subagents space={v.thread.space} helpers={v.helpers} />
          <Related v={v} />
          <SheetRows v={v} level={level} setLevel={setLevel} />
          {(files > 0 || stop) && (
            <div className="rs-f">
              {files > 0 && (
                <button type="button" className="c-cta quiet" onClick={openDiff}>
                  {plural(files, 'change')}
                </button>
              )}
              {stop}
            </div>
          )}
        </div>
      </>
    );
  }
  const body = (
    <>
      {shownPlan}
      {outputs.length > 0 && (
        <Section title="Outputs">
          {outputs.map((o) => (
            <OutputRow space={v.thread.space} key={o.key} o={o} about={about} openDiff={openDiff} />
          ))}
        </Section>
      )}
      <Subagents space={v.thread.space} helpers={v.helpers} />
      <Related v={v} />
      <Facts v={v} />
    </>
  );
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

function Subagents({ space, helpers }: { space: string; helpers: HelperInfo[] }) {
  if (helpers.length === 0) return null;
  return (
    <Section title="Subagents">
      {helpers.map((h) => (
        <Link key={h.id} className="tp-r" to="/threads/$space/$id" params={{ space, id: h.id }}>
          <span className="i"><Dot tone={helperState(h).tone} /></span>
          <span className="tx">
            <span className="t">{h.title}</span>
            <span className="d">{helperLine(h)}</span>
          </span>
          <span className="go"><ChevRight /></span>
        </Link>
      ))}
    </Section>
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

function OutputRow({ space, o, about, openDiff }: { space: string; o: Output; about: (f: ThreadFile) => { name: string; text: string; canvas: boolean }; openDiff: () => void }) {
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
    case 'file':
      return (
        <FileLink space={space} f={o.file} className="tp-r">
          <span className="i">
            <FileKindIc f={o.file} canvas={about(o.file).canvas} />
          </span>
          <span className="tx">
            <span className="t">{about(o.file).name}</span>
            <span className="d">{about(o.file).text}</span>
          </span>
          <span className="go">
            <ChevRight />
          </span>
        </FileLink>
      );
    case 'changes':
      return (
        <button type="button" className="tp-r" onClick={openDiff}>
          <span className="i">
            <FileIc />
          </span>
          <span className="tx">
            <span className="t">{plural(o.files, 'file')} changed</span>
            <span className="d s">
              <Delta {...o} />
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

type StartedThread = ThreadView['started'][number];

const THREAD_STATE: Record<StartedThread['state'], string> = {
  idle: 'Idle',
  running: 'Running',
  needs_you: 'Needs you',
  failed: 'Failed',
  done: 'Done',
};

/** What the thread belongs to, came from, or started. */
export function Related({ v }: { v: ThreadView }) {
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
      {v.started_from &&
        (v.started_from.private ? (
          <span className="tp-r one">
            <RelatedText icon={<FolderIc size={16} />} text="Started from a private chat" note="" />
          </span>
        ) : v.started_from.space && v.started_from.id ? (
          <Link className="tp-r one" to="/threads/$space/$id" params={{ space: v.started_from.space, id: v.started_from.id }}>
            <RelatedText icon={<ChevRight />} text={`Started from ${v.started_from.title ?? 'chat'}`} note="" />
          </Link>
        ) : (
          <span className="tp-r one">
            <RelatedText icon={<FolderIc size={16} />} text={`Started from ${v.started_from.title ?? 'chat'}`} note="" />
          </span>
        ))}
      {v.started?.map((started) => (
        <Link key={`${started.space}/${started.id}`} className="tp-r one" to="/threads/$space/$id" params={{ space: started.space, id: started.id }}>
          <RelatedText icon={<ChevRight />} text={`Started ${started.title}`} note={THREAD_STATE[started.state]} />
        </Link>
      ))}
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

/** Who the run acts as, in the words of the page. */
function useActsAs(v: ThreadView): { agent: string | null; as: string | null; month: string | null } {
  const { me } = useCtx();
  const agents = useAgents();
  const acts = v.run?.acts_as;
  if (acts?.kind !== 'agent') return { agent: null, as: acts?.person === me.person.id ? 'you' : null, month: null };
  const a = agents.data?.find((x) => x.id === acts.agent);
  const month = a && a.budget_cents > 0 ? `${a.name} this month: ${money(a.spent_cents)} of ${money(a.budget_cents)}` : null;
  return { agent: acts.agent, as: a?.agent_id?.user ?? null, month };
}

/** The run on the sheet of a phone: a row for each fact that a person needs there. */
function SheetRows({ v, level, setLevel }: { v: ThreadView; level: Level; setLevel: (l: Level) => void }) {
  const company = useCompany();
  const nodes = useNodes();
  const acts = useActsAs(v);
  const { run, work_item: item } = v;
  const branch = runBranch(run);
  const pushed = pushedText(run);
  const node = nodes.data?.nodes.find((n) => n.name === run?.holder_name);
  return (
    <div className="rs-rows">
      {run &&
        (acts.agent ? (
          <Link className="rs-r" to="/agents/$id" params={{ id: acts.agent }}>
            <Fact k="Agent" go>
              {run.worker}
              {acts.as && ` · acts as ${acts.as}`}
            </Fact>
          </Link>
        ) : (
          <div className="rs-r">
            <Fact k="Agent">
              {run.worker}
              {acts.as && ` · acts as ${acts.as}`}
            </Fact>
          </div>
        ))}
      {item && (
        <Link className="rs-r" to="/projects/$id/$tab" params={{ id: item.project, tab: 'work' }} search={{ view: 'list', item: item.id }}>
          <Fact k="Work item" go>
            {item.key} · {item.title}
          </Fact>
        </Link>
      )}
      {run && (
        <div className="rs-r">
          <Fact k="Spend" more={helpersSpend(v.helpers ?? []) ?? acts.month}>
            {money(run.spent_cents)} · {run.model}
          </Fact>
        </div>
      )}
      {run?.holder_name && company === false && (
        <div className="rs-r">
          <Fact k="Node">
            {run.holder_name}
            {node && !node.online && ' · offline'}
          </Fact>
        </div>
      )}
      {branch && (
        <div className="rs-r">
          <Fact k="Branch" more={pushed}>
            <span className="mono">{branch}</span>
          </Fact>
        </div>
      )}
      <button type="button" className="rs-r" onClick={() => setLevel(nextLevel(level))} aria-label="Detail of the steps">
        <Fact k="Steps">{LEVELS.find((l) => l.value === level)?.label}</Fact>
      </button>
    </div>
  );
}

function Fact({ k, more, go, children }: { k: string; more?: string | null; go?: boolean; children: ReactNode }) {
  return (
    <>
      <span className="k">{k}</span>
      <span className="v">
        <span>{children}</span>
        {more && <span className="m">{more}</span>}
      </span>
      {go && (
        <span className="go">
          <ChevRight />
        </span>
      )}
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
    const pushed = pushedText(run);
    if (pushed) rows.push(['Pushed', capital(pushed)]);
    rows.push(['Model', run.model]);
    if (run.holder_name && !company) rows.push(['Node', run.holder_name]);
    rows.push(['Spent', [money(run.spent_cents), helpersSpend(v.helpers ?? [])].filter(Boolean).join(' ')]);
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
