import { Fragment, useState } from 'react';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import type { ItemState, Project, Thread, WorkItem } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useAgents, usePeople, useProjects, useSchedules, useThreads, useTriggers, useWork } from '../api/hooks';
import { ago, plural, useIsPhone } from '../lib/format';
import { allRepos, reposText } from '../lib/repos';
import { foldedOnPhone, phoneWorkLine, threadStateText, workGroups, workLine } from '../lib/work';
import { PhoneTop } from '../shell/Shell';
import { TABS, type Tab } from '../lib/places';
import { Dot, Empty, ErrorLine, Field, Seg, useEscape } from '../ui/bits';
import { StartComposer } from '../ui/Composer';
import { AskIc, Close, External, FilterIc, Plus } from '../ui/icons';
import { Picker } from '../ui/Picker';
import { ThreadList, ThreadRow } from '../ui/rows';
import { AgentRow } from './Agents';
import { ProjectSettings } from './settings/Project';

const cols: { state: ItemState; label: string }[] = [
  { state: 'todo', label: 'Todo' },
  { state: 'doing', label: 'In progress' },
  { state: 'review', label: 'In review' },
  { state: 'done', label: 'Done' },
];

function actsAsName(p: Project, agents: { id: string; name: string }[] | undefined, people: { id: string; name: string }[] | undefined) {
  if (p.acts_as.kind === 'agent') {
    const id = p.acts_as.agent;
    return agents?.find((a) => a.id === id)?.name ?? 'an agent';
  }
  const id = p.acts_as.person;
  return people?.find((x) => x.id === id)?.name ?? 'its owner';
}

const TAB_LABEL: Record<Tab, string> = {
  overview: 'Overview',
  threads: 'Threads',
  work: 'Work',
  agents: 'Agents',
  settings: 'Settings',
};

/** The work items and threads of a project, and its agents. */
function useProjectData(p: Project) {
  const work = useWork();
  const threads = useThreads();
  const agents = useAgents();
  const items = (work.data ?? []).filter((w) => w.project === p.id);
  const actsAs = p.acts_as.kind === 'agent' ? p.acts_as.agent : null;
  const crew = (agents.data ?? []).filter((a) => a.id === actsAs || a.projects.includes(p.id));
  return { work, threads, agents, items, crew, threadOf: (i: WorkItem) => threadOf(i, threads.data) };
}

export function ProjectPage() {
  // The pages of the Settings tab have their own address: /projects/<id>/settings/<page>.
  const { id = '', tab = 'settings', page } = useParams({ strict: false });
  const navigate = useNavigate();
  const phone = useIsPhone();
  const projects = useProjects();
  const p = projects.data?.find((x) => x.id === id);
  if (!p) {
    return (
      <div className="f-col">
        <div className="f-head">{projects.data ? <span className="muted">No such project.</span> : null}</div>
      </div>
    );
  }
  const tabs = (
    <nav className="f-utabs" aria-label="Project" style={phone ? { margin: 0, height: 40 } : undefined}>
      {TABS.map((t) => (
        <Link key={t} to="/projects/$id/$tab" params={{ id, tab: t }} search={{}} className={tab === t ? 'on' : ''}>
          {TAB_LABEL[t]}
        </Link>
      ))}
    </nav>
  );
  // Ask the project: a thread in the project, from the composer on its
  // Threads tab (the project overview with answers comes after V1).
  const ask = () =>
    void navigate({ to: '/projects/$id/$tab', params: { id, tab: 'threads' }, search: { ask: '1' } }).then(() =>
      window.dispatchEvent(new Event('ether:compose')),
    );
  const newItem = () => void navigate({ to: '/projects/$id/$tab', params: { id, tab: 'work' }, search: { new: '1' } });
  const body =
    tab === 'overview' ? (
      <ProjectOverview p={p} />
    ) : tab === 'threads' ? (
      <ProjectThreads p={p} />
    ) : tab === 'agents' ? (
      <ProjectAgents p={p} />
    ) : tab === 'settings' ? (
      <ProjectSettings key={p.id} p={p} asked={page} />
    ) : (
      <WorkBoard p={p} />
    );

  if (phone) {
    return (
      <>
        <PhoneTop
          end={
            tab === 'work' &&
            p.archived == null && (
              <button className="c-ic" onClick={newItem} aria-label="New item" title="New item">
                <Plus size={24} />
              </button>
            )
          }
        />
        <h1 className="c-title" style={{ padding: '4px 16px 2px' }}>
          {p.name}
        </h1>
        {p.archived != null && (
          <p className="muted" style={{ padding: '0 16px 4px', fontSize: 14 }}>
            Archived · read-only
          </p>
        )}
        <div className="ph-tabs">{tabs}</div>
        <div style={{ flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column', position: 'relative' }}>{body}</div>
      </>
    );
  }
  return (
    <div className="f-col">
      <div className="f-head">
        <span className="f-proj p-chip" title={`${p.name} · ${allRepos(p.repos)}`}>
          <span className="l">{p.name.slice(0, 1).toUpperCase()}</span>
          <b role="heading" aria-level={1}>
            {p.name}
          </b>
        </span>
        {tabs}
        <span className="grow" />
        {p.archived != null ? (
          <span className="st">Archived · read-only</span>
        ) : (
          <>
            <button className="f-btn" onClick={ask} title="Ask the project" aria-label="Ask the project">
              <AskIc size={16} />
              <span className="hd-label">Ask the project</span>
            </button>
            <button className="f-btn pri" onClick={newItem} title="New item" aria-label="New item">
              <Plus size={16} />
              <span className="hd-label">New item</span>
            </button>
          </>
        )}
      </div>
      <div style={{ flex: 1, minHeight: 0, display: 'flex', position: 'relative' }}>{body}</div>
    </div>
  );
}

/** Overview: the counts, what needs you, who works here, and the repo. */
function ProjectOverview({ p }: { p: Project }) {
  const phone = useIsPhone();
  const navigate = useNavigate();
  const people = usePeople();
  const schedules = useSchedules(p.id);
  const triggers = useTriggers(p.id);
  const { items, crew, threads, threadOf: tOf } = useProjectData(p);
  const groups = workGroups(items, tOf);
  const count = (k: string) => groups.find((g) => g.key === k)?.items.length ?? 0;
  const open = items.filter((i) => i.state !== 'done').length;
  const live = (threads.data ?? []).filter((t) => t.project === p.id && t.state === 'running');
  const needs = groups.find((g) => g.key === 'needs')?.items ?? [];
  const nSched = schedules.data?.length ?? 0;
  const nTrig = triggers.data?.length ?? 0;
  const memberNames = p.members.map((m) => people.data?.find((x) => x.id === m)?.name ?? 'Someone');
  const tiles: [number, string][] = [
    [needs.length, 'need you'],
    [count('doing'), 'in progress'],
    [count('review'), 'in review'],
    [open, open === 1 ? 'open item' : 'open items'],
  ];
  return (
    <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
      <div className="page" style={{ padding: phone ? '12px 16px 24px' : '24px', gap: 20 }}>
        <div style={{ display: 'grid', gridTemplateColumns: phone ? '1fr 1fr' : 'repeat(4, 1fr)', gap: 12 }}>
          {tiles.map(([n, label]) => (
            <div key={label} className="f-tile">
              <b>{n}</b>
              <span>{label}</span>
            </div>
          ))}
        </div>
        {needs.length > 0 && (
          <div>
            <p className="f-h" style={{ padding: '0 0 4px' }}>
              Needs you
            </p>
            {needs.map((i) => (
              <WorkRow key={i.id} i={i} t={tOf(i)} needs onOpen={() => openItem(navigate, p.id, i.id)} flush />
            ))}
          </div>
        )}
        {live.length > 0 && (
          <div>
            <p className="f-h" style={{ padding: '0 0 4px' }}>
              Running
            </p>
            {live.map((t) => (
              <ThreadRow key={t.id} t={t} phone={phone} here />
            ))}
          </div>
        )}
        <div className="f-kv">
          <span>{(p.repos ?? []).length > 1 ? 'Repos' : 'Repo'}</span>
          <span className="mono">
            {(p.repos ?? []).map((r) => (
              <span key={`${r.host}:${r.name}`} style={{ display: 'block' }}>
                {r.host === 'github' ? 'GitHub' : 'Azure DevOps'} · {r.name} · {r.default_branch}
              </span>
            ))}
          </span>
          <span>Acts as</span>
          <span>{actsAsName(p, crew, people.data)}</span>
          <span>Members</span>
          <span>{memberNames.join(', ') || 'None'}</span>
          <span>Agents</span>
          <span>{crew.map((a) => a.name).join(', ') || 'None'}</span>
          <span>Automations</span>
          <span>
            {plural(nSched, 'schedule')} · {plural(nTrig, 'trigger')}
          </span>
        </div>
      </div>
    </div>
  );
}

/** Agents: the agent the project acts as, and the agents that may work in it. */
function ProjectAgents({ p }: { p: Project }) {
  const phone = useIsPhone();
  const { crew, agents } = useProjectData(p);
  return (
    <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
      <div className="page" style={{ padding: phone ? '12px 0 24px' : '24px 16px', gap: 4 }}>
        {crew.map((a) => (
          <AgentRow key={a.id} a={a} on={false} phone={phone} onClick={() => undefined} />
        ))}
        {agents.data && crew.length === 0 && (
          <Empty title="No agents in this project">
            <p className="muted">Give an agent this project on its profile, or make the project act as one in Settings.</p>
          </Empty>
        )}
      </div>
    </div>
  );
}

function ProjectThreads({ p }: { p: Project }) {
  const phone = useIsPhone();
  const search = useSearch({ from: '/projects/$id/$tab' });
  const threads = useThreads();
  const list = (threads.data ?? []).filter((t) => t.project === p.id);
  return (
    <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
      <div className="page" style={{ padding: phone ? '12px 16px' : '24px 24px', gap: 12 }}>
        {p.archived == null && (
          <StartComposer
            project={p.id}
            placeholder={search.ask ? `Ask about ${p.name}: the code, the work, the PRs` : `Start a thread in ${p.name}`}
          />
        )}
        <ThreadList threads={list} here />
        {threads.data && list.length === 0 && <Empty title="No threads in this project yet" />}
      </div>
    </div>
  );
}

export function threadOf(i: WorkItem, threads: Thread[] | undefined): Thread | undefined {
  return i.thread ? threads?.find((t) => t.id === i.thread) : undefined;
}

function openItem(navigate: ReturnType<typeof useNavigate>, project: string, item: string) {
  void navigate({ to: '/projects/$id/$tab', params: { id: project, tab: 'work' }, search: { view: 'list', item } });
}

/**
 * A row of the work list, as on the Project board: the key, the title, the
 * line of what is going on, the one action that is yours, who works on it,
 * and when it changed. The whole row opens the peek.
 */
export function WorkRow({
  i,
  t,
  project,
  needs,
  on,
  onOpen,
  flush,
}: {
  i: WorkItem;
  t: Thread | undefined;
  /** The name of its project, on a page of more than one. */
  project?: string;
  needs?: boolean;
  on?: boolean;
  onOpen: () => void;
  flush?: boolean;
}) {
  const action =
    t && t.state === 'needs_you' ? 'Answer' : t && t.state === 'failed' ? `Ask ${t.worker} to fix` : null;
  const who = t?.worker;
  return (
    <div className={'list-row w-row' + (on ? ' on' : '') + (flush ? ' flush' : '')}>
      {needs && (
        <span className="lead-dot">
          <Dot tone={t?.state === 'needs_you' ? 'warn' : 'danger'} />
        </span>
      )}
      <span className="id">{i.key}</span>
      <button className="w-open t" onClick={onOpen}>
        {i.title}
      </button>
      <span className="d">
        {t?.state === 'running' && <Dot tone="info" />}
        {workLine(i, t)}
      </span>
      {action && t && (
        <Link
          className="f-btn w-act"
          to="/threads/$space/$id"
          params={{ space: t.space, id: t.id }}
          onClick={() => setTimeout(() => window.dispatchEvent(new Event('ether:compose')), 0)}
        >
          {action}
        </Link>
      )}
      {who ? (
        <span className="f-av ag" title={who}>
          {who.slice(0, 1).toUpperCase()}
        </span>
      ) : (
        <span className="f-av none" title="No one yet" />
      )}
      {project && (
        <span className="w w-proj" title={project}>
          {project}
        </span>
      )}
      <span className="w">{ago(i.updated)}</span>
    </div>
  );
}

function WorkBoard({ p }: { p: Project }) {
  const phone = useIsPhone();
  const search = useSearch({ from: '/projects/$id/$tab' });
  const navigate = useNavigate();
  const { work, items: all, threadOf: tOf } = useProjectData(p);
  const [filter, setFilter] = useState<string | null>(null);
  const [showDone, setShowDone] = useState(false);
  const adding = search.new === '1';
  const q = (filter ?? '').trim().toLowerCase();
  const items = q
    ? all.filter((i) => `${i.key} ${i.title} ${i.body ?? ''}`.toLowerCase().includes(q))
    : all;
  const view = search.view === 'list' ? 'list' : 'board';
  const sel = items.find((w) => w.id === search.item);
  const setSearch = (s: { item?: string; view?: string; new?: string }) =>
    void navigate({ to: '/projects/$id/$tab', params: { id: p.id, tab: 'work' }, search: { ...search, ...s }, replace: true });
  const setAdding = (on: boolean) => setSearch({ new: on ? '1' : undefined });

  const card = (i: WorkItem) => {
    const t = tOf(i);
    return (
      <button key={i.id} className={'f-card' + (sel?.id === i.id ? ' on' : '')} onClick={() => setSearch({ item: i.id })}>
        <span className="id">
          {i.key}
          {t?.state === 'running' && <Dot tone="info" />}
          {t?.state === 'needs_you' && <Dot tone="warn" />}
          {t?.state === 'failed' && <Dot tone="danger" />}
        </span>
        <span className="tt">{i.title}</span>
        {(t || (i.prs ?? []).length > 0) && <span className="mt">{workLine(i, t) || t?.worker}</span>}
      </button>
    );
  };

  if (phone) {
    return (
      <>
        {adding && <NewItem p={p} close={() => setAdding(false)} />}
        <PhoneWorkList items={items} threadOf={tOf} onOpen={(id) => setSearch({ item: id })} />
        {work.data && all.length === 0 && !adding && <Empty title="No work items yet" />}
        {sel && <Peek i={sel} t={tOf(sel)} close={() => setSearch({ item: undefined })} />}
      </>
    );
  }

  return (
    <>
      <div style={{ flex: 1, minWidth: 0, minHeight: 0, display: 'flex', flexDirection: 'column' }}>
        <div className="w-bar">
          <Seg
            value={view}
            options={[
              { value: 'board', label: 'Board' },
              { value: 'list', label: 'List' },
            ]}
            onChange={(v) => setSearch({ view: v })}
          />
          {filter === null ? (
            <button className="f-pill" onClick={() => setFilter('')}>
              <FilterIc size={14} />
              Filter
            </button>
          ) : (
            <span className="f-pill w-filter">
              <FilterIc size={14} />
              <input
                autoFocus
                value={filter}
                placeholder="Key or words"
                aria-label="Filter the items"
                onChange={(e) => setFilter(e.target.value)}
                onKeyDown={(e) => e.key === 'Escape' && setFilter(null)}
              />
              <button aria-label="Clear the filter" onClick={() => setFilter(null)}>
                <Close size={14} />
              </button>
            </span>
          )}
          <span className="grow" />
          {/* The repo and the count. The boards show "Synced with GitHub"
              here; work items are Ether's own for now, with no issue sync. */}
          <span className="faint w-count" title={allRepos(p.repos)}>
            <span className="mono">{reposText(p.repos)}</span> · {plural(items.length, 'item')}
          </span>
        </div>
        {adding && <NewItem p={p} close={() => setAdding(false)} />}
        <div className="scroll">
          {view === 'board' ? (
            <div className="board" style={{ gridTemplateColumns: 'repeat(4, minmax(0, 220px))' }}>
              {cols.map((c) => {
                const here = items.filter((i) => i.state === c.state);
                return (
                  <div key={c.state} className="col">
                    <p className="ch">
                      {c.label}
                      <span>{here.length}</span>
                    </p>
                    {here.map(card)}
                  </div>
                );
              })}
            </div>
          ) : (
            <div style={{ padding: '0 0 12px' }}>
              {workGroups(items, tOf).map((g) => {
                if (g.items.length === 0) return null;
                const folded = g.key === 'done' && !showDone && !q;
                return (
                  <div key={g.key}>
                    <p className="f-h w-grp">
                      {g.label}
                      <span style={{ fontWeight: 500 }}>{g.items.length}</span>
                    </p>
                    {folded ? (
                      <button className="f-more w-more" onClick={() => setShowDone(true)}>
                        Show done items
                      </button>
                    ) : (
                      g.items.map((i) => (
                        <WorkRow
                          key={i.id}
                          i={i}
                          t={tOf(i)}
                          needs={g.key === 'needs'}
                          on={sel?.id === i.id}
                          onOpen={() => setSearch({ item: i.id })}
                        />
                      ))
                    )}
                  </div>
                );
              })}
            </div>
          )}
          {work.data && all.length === 0 && !adding && (
            <Empty title="No work items yet">
              {p.archived == null && (
                <button className="f-btn pri" onClick={() => setAdding(true)}>
                  <Plus />
                  New item
                </button>
              )}
            </Empty>
          )}
          {work.data && all.length > 0 && items.length === 0 && <Empty title="No items match the filter" />}
        </div>
      </div>
      {sel && <Peek i={sel} t={tOf(sel)} close={() => setSearch({ item: undefined })} />}
    </>
  );
}

/**
 * The Work list on the phone, as on the ProjectPhone board: plain rows in
 * groups (Needs you, In review, In progress), with Todo and Done folded
 * into a link each. An amber or red dot leads an item that needs you; a
 * blue dot marks a run.
 */
export function PhoneWorkList({
  items,
  threadOf: tOf,
  onOpen,
}: {
  items: WorkItem[];
  threadOf: (i: WorkItem) => Thread | undefined;
  onOpen: (id: string) => void;
}) {
  const [open, setOpen] = useState<string[]>([]);
  return (
    <div className="scroll ph-work">
      {workGroups(items, tOf).map((g) => {
        if (g.items.length === 0) return null;
        if (foldedOnPhone.includes(g.key) && !open.includes(g.key)) {
          return (
            <button key={g.key} className="ph-fold" onClick={() => setOpen([...open, g.key])}>
              {g.label} · {g.items.length}
            </button>
          );
        }
        return (
          <div key={g.key}>
            <p className="c-h">{g.label}</p>
            {g.items.map((i) => {
              const t = tOf(i);
              const needs = g.key === 'needs';
              return (
                <button key={i.id} className="c-row" onClick={() => onOpen(i.id)}>
                  {needs && (
                    <span
                      className="c-dot"
                      style={{ background: t?.state === 'needs_you' ? 'var(--warn)' : 'var(--danger)' }}
                    />
                  )}
                  <span className="tx">
                    <span className="t" style={needs ? { fontWeight: 600 } : undefined}>
                      {i.title}
                    </span>
                    <span className="d" style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                      {t?.state === 'running' && <span className="c-live" />}
                      {phoneWorkLine(i, t)}
                    </span>
                  </span>
                </button>
              );
            })}
          </div>
        );
      })}
    </div>
  );
}

function NewItem({ p, close }: { p: Project; close: () => void }) {
  const [title, setTitle] = useState('');
  const [body, setBody] = useState('');
  const add = useAct((start: boolean) =>
    call(api.POST('/work', { body: { project: p.id, title: title.trim(), body: body.trim() || null, start } })),
  );
  const go = (start: boolean) => add.mutate(start, { onSuccess: close });
  return (
    <form
      className="form"
      style={{ padding: '8px 24px 16px', maxWidth: 640 }}
      onSubmit={(e) => {
        e.preventDefault();
        go(false);
      }}
    >
      <Field label="Title">
        <input className="inp" value={title} onChange={(e) => setTitle(e.target.value)} autoFocus />
      </Field>
      <Field label="Details">
        <textarea className="inp" value={body} onChange={(e) => setBody(e.target.value)} />
      </Field>
      <ErrorLine error={add.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={!title.trim() || add.blocked}>
          Add
        </button>
        <button type="button" className="f-btn" disabled={!title.trim() || add.blocked} onClick={() => go(true)}>
          Add and start
        </button>
        <button type="button" className="f-btn" onClick={close}>
          Cancel
        </button>
      </div>
    </form>
  );
}

export function Peek({ i, t, close }: { i: WorkItem; t: Thread | undefined; close: () => void }) {
  const navigate = useNavigate();
  useEscape(true, close);
  const start = useAct(() => call(api.POST('/work/{id}/start', { params: { path: { id: i.id } } })));
  const patch = useAct((state: ItemState) => call(api.PATCH('/work/{id}', { params: { path: { id: i.id } }, body: { state } })));
  return (
    <div className="peek">
      <div className="pane-head">
        <span className="mono faint" style={{ fontSize: 12, flex: 1 }}>
          {i.key}
        </span>
        <button className="f-ib" onClick={close} aria-label="Close">
          <Close />
        </button>
      </div>
      <div className="scroll" style={{ padding: '18px 24px', display: 'flex', flexDirection: 'column', gap: 14 }}>
        <h2 style={{ fontSize: 20, lineHeight: '27px', fontWeight: 600 }}>{i.title}</h2>
        <div className="f-kv">
          <span>State</span>
          <span style={{ overflow: 'visible' }}>
            <Picker<ItemState>
              label="State"
              style={{ height: 30, width: 'auto', minWidth: 140 }}
              value={i.state}
              onChange={(s) => patch.mutate(s)}
              options={cols.map((c) => ({ value: c.state, label: c.label }))}
            />
          </span>
          {t && (
            <>
              <span>Thread</span>
              <span>
                <Link to="/threads/$space/$id" params={{ space: t.space, id: t.id }}>
                  {t.worker} · {threadStateText(t.state)}
                </Link>
              </span>
            </>
          )}
          {(i.prs ?? []).map((pr) => (
            <Fragment key={pr.url}>
              <span>Pull request</span>
              <span>
                <a href={pr.url} target="_blank" rel="noreferrer">
                  {(i.prs ?? []).length > 1 && `${pr.repo} `}#{pr.number} · checks {pr.checks} <External />
                </a>
              </span>
            </Fragment>
          ))}
          <span>Updated</span>
          <span>{ago(i.updated)}</span>
        </div>
        {i.body && <p style={{ fontSize: 15, lineHeight: '23px', whiteSpace: 'pre-wrap' }}>{i.body}</p>}
        {!i.thread && (
          <div className="acts">
            <button
              className="f-btn pri"
              disabled={start.blocked}
              onClick={() =>
                start.mutate(undefined, {
                  onSuccess: (v) =>
                    void navigate({ to: '/threads/$space/$id', params: { space: v.thread.space, id: v.thread.id } }),
                })
              }
            >
              Start
            </button>
          </div>
        )}
        <ErrorLine error={start.error ?? patch.error} />
      </div>
    </div>
  );
}
