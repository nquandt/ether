import { Fragment, useState } from 'react';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import type { EventKind, ItemState, LateEvent, MissedRun, OutsideItem, Project, Thread, WorkItem } from '../api/client';
import { api, call } from '../api/client';
import {
  useAct,
  useAgents,
  useOutside,
  usePeople,
  useProjects,
  useSchedules,
  useThreads,
  useTriggers,
  useWork,
} from '../api/hooks';
import { ago, initials, plural, useIsPhone } from '../lib/format';
import { canArchive } from '../lib/search';
import { authorNames } from '../lib/project';
import { text } from '../lib/changed';
import { allRepos, listProblem, listText, reposText, type FormRepo } from '../lib/repos';
import { foldedOnPhone, phoneWorkLine, threadStateText, workGroups, workLine } from '../lib/work';
import { everyText, lateText, missedText, nextText } from '../lib/schedule';
import { useCtx } from '../shell/me';
import { GoOnce, usePlaces } from '../shell/places';
import { PhoneTop } from '../shell/Shell';
import { TABS, type Tab } from '../lib/places';
import { Confirm, Dot, Empty, ErrorLine, Field, Group, Seg, useEscape } from '../ui/bits';
import { Changed, useEdit } from '../ui/changed';
import { StartComposer } from '../ui/Composer';
import { ProjectForm } from '../ui/forms';
import { AskIc, Close, External, FilterIc, Plus } from '../ui/icons';
import { Picker } from '../ui/Picker';
import { RepoList } from '../ui/RepoList';
import { ThreadRow } from '../ui/rows';
import { AgentRow } from './Agents';

/** Work in the sidebar: the work of the project that was open last, else of the first. */
export function WorkHome() {
  const projects = useProjects();
  const phone = useIsPhone();
  const { last } = usePlaces();
  const active = projects.data?.filter((p) => p.archived == null) ?? [];
  const first = active.find((p) => p.id === last) ?? active[0];
  if (first) return <GoOnce to={{ to: '/projects/$id/$tab', params: { id: first.id, tab: 'work' }, search: {} }} />;
  if (!projects.data) return <div className="f-col" />;
  return (
    <div className="f-col scroll" style={{ alignItems: 'center' }}>
      {phone && <PhoneTop />}
      <div className="page" style={{ padding: phone ? '0 16px 24px' : '56px 24px 40px', gap: 14 }}>
        <h1 style={{ fontSize: 24, fontWeight: 700 }}>No projects yet</h1>
        <p className="muted">Work items live in a project. A project has one or more repositories that the team works on.</p>
        <ProjectForm />
      </div>
    </div>
  );
}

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
  const { id, tab } = useParams({ from: '/projects/$id/$tab' });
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
      <ProjectSettings p={p} />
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
              <ThreadRow key={t.id} t={t} projects={[p]} phone={phone} />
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
  const projects = useProjects();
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
        <div>
          {list.map((t) => (
            <ThreadRow key={t.id} t={t} projects={projects.data} phone={phone} />
          ))}
        </div>
        {threads.data && list.length === 0 && <Empty title="No threads in this project yet" />}
      </div>
    </div>
  );
}

function threadOf(i: WorkItem, threads: Thread[] | undefined): Thread | undefined {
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
function WorkRow({
  i,
  t,
  needs,
  on,
  onOpen,
  flush,
}: {
  i: WorkItem;
  t: Thread | undefined;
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
function PhoneWorkList({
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

function Peek({ i, t, close }: { i: WorkItem; t: Thread | undefined; close: () => void }) {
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

function ProjectSettings({ p }: { p: Project }) {
  const { me } = useCtx();
  const agents = useAgents();
  const people = usePeople();
  const [name, setName] = useState(p.name);
  const [repos, setRepos] = useState<FormRepo[]>(p.repos ?? []);
  const [member, setMember] = useState('');
  // The list goes along only when it changed: only an admin of the project may change it.
  const sameRepos = listText(repos) === listText(p.repos);
  const save = useEdit(p.version, (version) =>
    call(
      api.PATCH('/projects/{id}', {
        params: { path: { id: p.id } },
        body: { name: name.trim(), ...(sameRepos ? {} : { repos }), version },
      }),
    ),
  );
  const fields = [
    { label: 'Name', mine: name, of: text('name') },
    { label: 'Repositories', mine: listText(repos), of: (o: Record<string, unknown>) => listText(o.repos) },
  ];
  const load = (c: Record<string, unknown>) => {
    setName(text('name')(c));
    setRepos((c.repos as FormRepo[] | undefined) ?? []);
  };
  const setActs = useAct((v: string) =>
    call(
      api.PATCH('/projects/{id}', {
        params: { path: { id: p.id } },
        body: v === '' ? { acts_as_owner: true } : { agent: v },
      }),
    ),
  );
  const setDone = useAct((v: string) =>
    call(
      api.PATCH('/projects/{id}', {
        params: { path: { id: p.id } },
        body: { when_done: v === 'keep' ? 'keep' : 'open_pr' },
      }),
    ),
  );
  const add = useAct(() => call(api.PATCH('/projects/{id}', { params: { path: { id: p.id } }, body: { add_member: member } })));
  const remove = useAct((m: string) => call(api.PATCH('/projects/{id}', { params: { path: { id: p.id } }, body: { remove_member: m } })));
  // The owner and the person who made the project remove anyone; a member removes themselves.
  const admin = canArchive(p, { id: me.person.id, owner: me.person.owner });
  const acts = p.acts_as.kind === 'agent' ? p.acts_as.agent : '';
  const others = (people.data ?? []).filter((x) => !p.members.includes(x.id));
  const team = me.deployment.mode === 'team';

  return (
    <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
      <div className="page" style={{ padding: '24px', gap: 28 }}>
        <form
          className="form"
          onSubmit={(e) => {
            e.preventDefault();
            save.save();
          }}
        >
          <Field label="Name">
            <input className="inp" value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          {admin ? (
            <>
              <p className="muted">
                Repositories: a run has all of them, each in its own folder, and opens one PR in each that it changes. A
                change here is for new runs. An agent can read all of them: do not put a public repository with authors
                from outside and a private one in one project, unless people trust that.
              </p>
              <RepoList value={repos} onChange={setRepos} />
            </>
          ) : (
            <p className="mono">{listText(p.repos)}</p>
          )}
          <div className="f-kv">
            <span>Key</span>
            <span className="mono">{p.key}</span>
          </div>
          <Changed edit={save} fields={fields} load={load} />
          <div className="acts">
            <button className="f-btn pri" disabled={save.blocked || repos.length === 0 || listProblem(repos) != null || (name === p.name && sameRepos)}>
              Save
            </button>
          </div>
        </form>

        <div className="form">
          <Field
            label="Acts as"
            hint="Who pushes, opens PRs and pays for the model. A project with more than one member needs an agent."
          >
            <Picker
              label="Acts as"
              value={acts}
              disabled={setActs.blocked}
              onChange={(v) => setActs.mutate(v)}
              options={[
                ...(team ? [] : [{ value: '', label: 'Its owner' }]),
                ...(agents.data ?? []).map((a) => ({ value: a.id, label: a.name, group: 'Agents' })),
              ]}
            />
          </Field>
          <ErrorLine error={setActs.error} />
          <Field
            label="When a message is done"
            hint="What happens with its changes. You can ask for the other one in a message, and open the PR from the thread later."
          >
            <Picker
              label="When a message is done"
              value={p.when_done ?? 'open_pr'}
              disabled={setDone.blocked}
              onChange={(v) => setDone.mutate(v)}
              options={[
                { value: 'open_pr', label: 'Push and open a PR' },
                { value: 'keep', label: 'Keep the changes until a person asks' },
              ]}
            />
          </Field>
          <ErrorLine error={setDone.error} />
        </div>

        <div className="form">
          <p className="f-h" style={{ padding: 0 }}>
            Members
          </p>
          <div>
            {p.members.map((m) => {
              const x = people.data?.find((y) => y.id === m);
              return (
                <div key={m} className="list-row" style={{ margin: 0, width: '100%' }}>
                  <span className="f-av" style={{ width: 26, height: 26, borderRadius: 13, fontSize: 10 }}>
                    {initials(x?.name ?? '?')}
                  </span>
                  <span className="t">{x?.name ?? 'Someone'}</span>
                  <span className="d">{x?.owner ? 'owner' : ''}</span>
                  {p.members.length > 1 && (admin || m === me.person.id) && (
                    <button className="f-btn" disabled={remove.blocked} onClick={() => remove.mutate(m)}>
                      {m === me.person.id ? 'Leave' : 'Remove'}
                    </button>
                  )}
                </div>
              );
            })}
          </div>
          {others.length > 0 && (
            <div className="acts">
              <Picker
                label="Add a member"
                style={{ width: 'auto', minWidth: 200 }}
                value={member}
                onChange={setMember}
                options={[{ value: '', label: 'Add a member…' }, ...others.map((x) => ({ value: x.id, label: x.name }))]}
              />
              <button className="f-btn" disabled={!member || add.blocked} onClick={() => add.mutate(undefined, { onSuccess: () => setMember('') })}>
                Add
              </button>
            </div>
          )}
          <ErrorLine error={add.error} />
          <ErrorLine error={remove.error} />
        </div>

        <ScheduleList p={p} />
        <TriggerList p={p} />
        <TrustedAuthors p={p} admin={admin} />
        <OutsideList p={p} />
        {canArchive(p, { id: me.person.id, owner: me.person.owner }) && <ArchiveSection p={p} />}
      </div>
    </div>
  );
}

/** Archive: the project becomes read-only and leaves the main list; nothing is deleted. */
function ArchiveSection({ p }: { p: Project }) {
  const [asking, setAsking] = useState(false);
  const archive = useAct(() => call(api.POST('/projects/{id}/archive', { params: { path: { id: p.id } } })));
  const unarchive = useAct(() => call(api.POST('/projects/{id}/unarchive', { params: { path: { id: p.id } } })));
  const archived = p.archived != null;
  return (
    <div className="form">
      <Group
        label={archived ? 'Archived' : 'Archive'}
        hint={
          archived
            ? 'The project is read-only. Unarchive it to start threads and change work again.'
            : 'The project becomes read-only and leaves the main list. Nothing is deleted: its threads stay, and search still finds them.'
        }
      >
        <div className="acts">
          {archived ? (
            <button className="f-btn" disabled={unarchive.blocked} onClick={() => unarchive.mutate(undefined)}>
              Unarchive
            </button>
          ) : (
            <button className="f-btn" disabled={archive.blocked} onClick={() => setAsking(true)}>
              Archive project
            </button>
          )}
        </div>
      </Group>
      <Confirm
        open={asking}
        title={`Archive ${p.name}?`}
        effect="It becomes read-only: no new threads, messages, work items or schedule runs until you unarchive it."
        action="Archive"
        busy={archive.blocked}
        onConfirm={() => archive.mutate(undefined, { onSuccess: () => setAsking(false) })}
        onCancel={() => setAsking(false)}
      />
      <ErrorLine error={archive.error ?? unarchive.error} />
    </div>
  );
}

/** Schedules: a new thread with a task at a fixed interval. */
function ScheduleList({ p }: { p: Project }) {
  const list = useSchedules(p.id);
  const [name, setName] = useState('');
  const [task, setTask] = useState('');
  const [every, setEvery] = useState('1440');
  const [missed, setMissed] = useState<MissedRun['kind']>('run_once');
  const [n, setN] = useState('120');
  const policy = (): MissedRun => {
    const v = Math.max(1, Number(n) || 1);
    if (missed === 'run_if_late') return { kind: 'run_if_late', within_ms: v * 60_000 };
    if (missed === 'run_each') return { kind: 'run_each', cap: v };
    return { kind: missed };
  };
  const add = useAct(() =>
    call(
      api.POST('/projects/{id}/schedules', {
        params: { path: { id: p.id } },
        body: { name: name.trim(), task: task.trim(), every_minutes: Number(every) || 0, missed: policy() },
      }),
    ),
  );
  const remove = useAct((sid: string) =>
    call(api.DELETE('/projects/{id}/schedules/{sid}', { params: { path: { id: p.id, sid } } })),
  );
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        add.mutate(undefined, {
          onSuccess: () => {
            setName('');
            setTask('');
          },
        });
      }}
    >
      <p className="f-h" style={{ padding: 0 }}>
        Schedules
      </p>
      <div>
        {(list.data ?? []).map((s) => (
          <div key={s.id} className="list-row" style={{ margin: 0, width: '100%' }}>
            <span className="t">{s.name}</span>
            <span className="d">
              {everyText(s.every_ms)} · next {nextText(s.next)} · {missedText(s.missed)}
            </span>
            <button type="button" className="f-ib" aria-label="Remove" onClick={() => remove.mutate(s.id)}>
              <Close />
            </button>
          </div>
        ))}
      </div>
      <div className="two">
        <Field label="Name">
          <input className="inp" value={name} onChange={(e) => setName(e.target.value)} />
        </Field>
        <Field label="Every (minutes)">
          <input className="inp" inputMode="numeric" value={every} onChange={(e) => setEvery(e.target.value)} />
        </Field>
      </div>
      <Field label="Task" hint="The first message of each run's thread.">
        <textarea className="inp" value={task} onChange={(e) => setTask(e.target.value)} />
      </Field>
      <div className="two">
        <Field label="When Ether was paused" hint="What to do with the times that passed while Ether was off.">
          <Picker<MissedRun['kind']>
            label="When Ether was paused"
            value={missed}
            onChange={setMissed}
            options={[
              { value: 'run_once', label: 'Run once' },
              { value: 'skip', label: 'Skip' },
              { value: 'run_if_late', label: 'Run if late by less than N minutes' },
              { value: 'run_each', label: 'Run each missed time, up to N' },
            ]}
          />
        </Field>
        {(missed === 'run_if_late' || missed === 'run_each') && (
          <Field label="N">
            <input className="inp" inputMode="numeric" value={n} onChange={(e) => setN(e.target.value)} />
          </Field>
        )}
      </div>
      <ErrorLine error={add.error ?? remove.error} />
      <div className="acts">
        <button className="f-btn" disabled={!name.trim() || !task.trim() || add.blocked}>
          <Plus />
          Add schedule
        </button>
      </div>
    </form>
  );
}

/** Who else, besides the people who can write to the repo, may start and steer agents. */
function TrustedAuthors({ p, admin }: { p: Project; admin: boolean }) {
  const saved = (p.trusted_authors ?? []).join(', ');
  const [names, setNames] = useState(saved);
  const [was, setWas] = useState(saved);
  // Another person changed the list: show it.
  if (was !== saved) {
    setWas(saved);
    setNames(saved);
  }
  const save = useAct(() =>
    call(
      api.PATCH('/projects/{id}', {
        params: { path: { id: p.id } },
        body: { trusted_authors: authorNames(names), version: p.version },
      }),
    ),
  );
  const github = (p.repos ?? []).some((r) => r.host === 'github');
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate(undefined);
      }}
    >
      <Field
        label="Trusted authors"
        hint={
          (github
            ? 'People who can write to the repo and the members of this project start and steer agents with issues, PRs, comments and reviews. Add more GitHub logins here, also bots, separated by commas.'
            : 'The members of the Azure DevOps project’s teams start and steer agents with work items, PRs, comments and votes. Add more sign-in names here, separated by commas.') +
          ' What anyone else writes starts nothing and does not reach an agent.'
        }
      >
        <input
          className="inp mono"
          value={names}
          disabled={!admin}
          placeholder={github ? 'octocat, renovate[bot]' : 'ana@example.com'}
          onChange={(e) => setNames(e.target.value)}
        />
      </Field>
      <ErrorLine error={save.error} />
      {admin && (
        <div className="acts">
          <button className="f-btn" disabled={save.blocked || authorNames(names).join(', ') === saved}>
            Save
          </button>
        </div>
      )}
    </form>
  );
}

/** New issues and PRs from people who are not trusted: a person starts or dismisses each. */
function OutsideList({ p }: { p: Project }) {
  const list = useOutside(p.id);
  const items = list.data ?? [];
  if (items.length === 0) return null;
  return (
    <div className="form">
      <Group
        label="From outside"
        hint="New issues and PRs from people who are not trusted authors. Read one before you start it: the agent gets this text, marked as data from outside."
      >
        <div>
          {items.map((i) => (
            <OutsideRow key={i.id} p={p} i={i} />
          ))}
        </div>
      </Group>
    </div>
  );
}

function OutsideRow({ p, i }: { p: Project; i: OutsideItem }) {
  const act = useAct((start: boolean) =>
    call(api.POST('/projects/{id}/outside/{oid}', { params: { path: { id: p.id, oid: i.id } }, body: { start } })),
  );
  return (
    <div style={{ padding: '8px 0', display: 'grid', gap: 6 }}>
      <details>
        <summary>
          #{i.number} {i.title}{' '}
          <span className="muted">
            · {i.author || 'unknown'} · {ago(i.at)}
            {i.unchecked ? ' · Ether could not check the author yet' : ''}
          </span>
        </summary>
        <p style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', maxHeight: 320, overflow: 'auto' }}>
          {i.body || 'No text.'}
        </p>
      </details>
      <div className="acts">
        <a className="f-btn" href={i.url} target="_blank" rel="noreferrer">
          Open
          <External />
        </a>
        <button className="f-btn" disabled={act.blocked} onClick={() => act.mutate(true)}>
          Start a run
        </button>
        <button className="f-btn" disabled={act.blocked} onClick={() => act.mutate(false)}>
          Dismiss
        </button>
      </div>
      <ErrorLine error={act.error} />
    </div>
  );
}

/** Event triggers: a new thread for each new issue or PR in the repo. */
function TriggerList({ p }: { p: Project }) {
  const list = useTriggers(p.id);
  const [name, setName] = useState('');
  const [task, setTask] = useState('');
  const [on, setOn] = useState<EventKind>('issue');
  const [drop, setDrop] = useState('');
  const late = (): LateEvent => {
    const h = Number(drop);
    return h > 0 ? { kind: 'drop_older_than', ms: h * 3_600_000 } : { kind: 'deliver_late' };
  };
  const add = useAct(() =>
    call(
      api.POST('/projects/{id}/triggers', {
        params: { path: { id: p.id } },
        body: { name: name.trim(), task: task.trim(), on, late: late() },
      }),
    ),
  );
  const remove = useAct((tid: string) =>
    call(api.DELETE('/projects/{id}/triggers/{tid}', { params: { path: { id: p.id, tid } } })),
  );
  const ado = (p.repos ?? []).filter((r) => r.host === 'azure_devops').length;
  const issue = ado === 0 ? 'New issue' : ado === (p.repos ?? []).length ? 'New work item' : 'New issue or work item';
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        add.mutate(undefined, {
          onSuccess: () => {
            setName('');
            setTask('');
          },
        });
      }}
    >
      <p className="f-h" style={{ padding: 0 }}>
        Event triggers
      </p>
      <div>
        {(list.data ?? []).map((t) => (
          <div key={t.id} className="list-row" style={{ margin: 0, width: '100%' }}>
            <span className="t">{t.name}</span>
            <span className="d">
              {t.on === 'issue' ? issue : 'New pull request'} ·{' '}
              {lateText(t.late)}
            </span>
            <button type="button" className="f-ib" aria-label="Remove" onClick={() => remove.mutate(t.id)}>
              <Close />
            </button>
          </div>
        ))}
      </div>
      <div className="two">
        <Field label="Name">
          <input className="inp" value={name} onChange={(e) => setName(e.target.value)} />
        </Field>
        <Field label="On">
          <Picker<EventKind>
            label="On"
            value={on}
            onChange={setOn}
            options={[
              { value: 'issue', label: issue },
              { value: 'pull_request', label: 'New pull request' },
            ]}
          />
        </Field>
      </div>
      <Field label="Task" hint="The first message of each run's thread; the event follows it.">
        <textarea className="inp" value={task} onChange={(e) => setTask(e.target.value)} />
      </Field>
      <Field label="Drop if older than (hours)" hint="Empty: an event that came while Ether was paused still runs.">
        <input className="inp" inputMode="numeric" value={drop} onChange={(e) => setDrop(e.target.value)} />
      </Field>
      <ErrorLine error={add.error ?? remove.error} />
      <div className="acts">
        <button className="f-btn" disabled={!name.trim() || !task.trim() || add.blocked}>
          <Plus />
          Add trigger
        </button>
      </div>
    </form>
  );
}
