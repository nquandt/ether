import { useState } from 'react';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import type { ListedItem, ListedThread, Project } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useAgents, usePeople, useProjects, useSchedules, useListedThreads, useThreads, useTriggers, useWork, useWorkSource } from '../api/hooks';
import { ago, plural, useIsPhone } from '../lib/format';
import { allRepos, reposText } from '../lib/repos';
import { hasThreadTags, threadTags, withThreadTag } from '../lib/threadTags';
import { capTodo, foldedOnPhone, itemTone, needsYou, phoneWorkLine, workGroups, workLine } from '../lib/work';
import { syncLine } from '../lib/workSource';
import { PhoneTop } from '../shell/Shell';
import { TABS, type Tab } from '../lib/places';
import { GoOnce } from '../shell/places';
import { useAssigned, WhoAv } from '../ui/assignee';
import { Dot, Empty, ErrorLine, Field, Seg } from '../ui/bits';
import { StartComposer } from '../ui/Composer';
import { AskIc, Close, FilterIc, Plus } from '../ui/icons';
import { ThreadList, ThreadRow, ThreadTagFilter } from '../ui/rows';
import { AgentRow } from './Agents';
import { ProjectSettings } from './settings/Project';
import { Peek, threadOf } from './WorkItem';

/** The columns of the board. "Needs you" shows only when it has an item, as in the list. */
const COLS = ['needs', 'todo', 'doing', 'review', 'done'];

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
  return { work, threads, agents, items, crew, threadOf: (i: ListedItem) => threadOf(i, threads.data) };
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
          place={p.name}
          end={
            tab === 'work' &&
            p.archived == null && (
              <button className="c-ic" onClick={newItem} aria-label="New item" title="New item">
                <Plus size={24} />
              </button>
            )
          }
        />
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
          <div className="ov-rows c-flush">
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
              <span key={`${r.host}:${r.name}`} style={{ display: 'block', padding: 0, border: 0 }}>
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
  const tags = threadTags(search.tag);
  const navigate = useNavigate();
  const threads = useListedThreads();
  const list = (threads.data ?? []).filter((t) => t.project === p.id && hasThreadTags(t.tags ?? [], tags));
  const changeTags = (next: string[]) => void navigate({ to: '/projects/$id/$tab', params: { id: p.id, tab: 'threads' }, search: { ...search, tag: next.length ? next : undefined }, replace: true });
  const after = search.after ? list.find((t) => t.id === search.after) : undefined;
  return (
    <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
      <div className="page" style={{ padding: phone ? '12px 16px' : '24px 24px', gap: 12 }}>
        {p.archived == null && (
          <StartComposer
            key={after?.id}
            project={p.id}
            first={after && `Go on from the thread "${after.title}". `}
            placeholder={search.ask ? `Ask about ${p.name}: the code, the work, the PRs` : `Start a thread in ${p.name}`}
          />
        )}
        <ThreadTagFilter tags={tags} onChange={changeTags} />
        <ThreadList threads={list} here onTag={(tag) => changeTags(withThreadTag(tags, tag))} />
        {threads.data && list.length === 0 && <Empty title={tags.length > 0 ? 'No threads with these tags' : 'No threads in this project yet'} />}
      </div>
    </div>
  );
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
  i: ListedItem;
  t: ListedThread | undefined;
  /** The name of its project, on a page of more than one. */
  project?: string;
  needs?: boolean;
  on?: boolean;
  onOpen: () => void;
  flush?: boolean;
}) {
  const who = useAssigned()(i, t);
  const action = t && (t.state === 'needs_you' ? 'Answer' : needsYou(i, t) ? `Ask ${t.worker} to fix` : null);
  return (
    <div className={'list-row w-row' + (on ? ' on' : '') + (flush ? ' flush' : '')}>
      {needs && (
        <span className="lead-dot">
          <Dot tone={itemTone(i, t)} />
        </span>
      )}
      <span className="id">{i.key}</span>
      <button className="w-open t" onClick={onOpen}>
        {i.title}
      </button>
      <span className="d">
        {t?.state === 'running' && <Dot tone="info" />}
        <span className="cut">{workLine(i, t)}</span>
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
      <WhoAv who={who} />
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
  const [allTodo, setAllTodo] = useState(false);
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

  const assigned = useAssigned();
  const card = (i: ListedItem) => {
    const t = tOf(i);
    const line = workLine(i, t, true);
    const needs = needsYou(i, t);
    return (
      <button key={i.id} className={'f-card' + (sel?.id === i.id ? ' on' : '')} onClick={() => setSearch({ item: i.id })}>
        <span className="id">
          <span style={{ flex: 1 }}>{i.key}</span>
          <WhoAv who={assigned(i, t)} />
        </span>
        <span className="tt">{i.title}</span>
        {line && (
          <span className="mt">
            {(needs || t?.state === 'running') && <Dot tone={itemTone(i, t)} />}
            {line}
          </span>
        )}
      </button>
    );
  };

  if (phone) {
    return (
      <>
        {adding && <NewItem p={p} close={() => setAdding(false)} />}
        {p.work_source && (
          <p className="w-sync-row">
            <SyncLine p={p} />
          </p>
        )}
        <PhoneWorkList items={items} threadOf={tOf} />
        {work.data && all.length === 0 && !adding && <Empty title="No work items yet" />}
        {/* A link to an item in the list opens its page here. */}
        {search.item && <GoOnce key={search.item} to={{ to: '/work/$item', params: { item: search.item } }} />}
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
          <SyncLine p={p} />
          {/* The repo and the count. */}
          <span className="faint w-count" title={allRepos(p.repos)}>
            <span className="mono">{reposText(p.repos)}</span> · {plural(items.length, 'item')}
          </span>
        </div>
        {adding && <NewItem p={p} close={() => setAdding(false)} />}
        <div className="scroll">
          {view === 'board' ? (
            <div className="board w-board">
              {COLS.map((k) => {
                const g = workGroups(items, tOf).find((x) => x.key === k);
                if (!g || (k === 'needs' && g.items.length === 0)) return null;
                return (
                  <div key={k} className="col">
                    <p className="ch">
                      {g.label}
                      <span>{g.items.length}</span>
                    </p>
                    {g.items.map(card)}
                  </div>
                );
              })}
            </div>
          ) : (
            <div style={{ padding: '0 0 12px' }}>
              {workGroups(items, tOf).map((g) => {
                if (g.items.length === 0) return null;
                const folded = g.key === 'done' && !showDone && !q;
                const { shown, more } = capTodo(g, allTodo || !!q);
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
                      shown.map((i) => (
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
                    {more > 0 && (
                      <button className="f-more w-more" onClick={() => setAllTodo(true)}>
                        {more} more
                      </button>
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
 * blue dot marks a run. A row opens the page of the item.
 */
export function PhoneWorkList({
  items,
  threadOf: tOf,
}: {
  items: ListedItem[];
  threadOf: (i: ListedItem) => ListedThread | undefined;
}) {
  const assigned = useAssigned();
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
                <Link key={i.id} className="c-row" to="/work/$item" params={{ item: i.id }}>
                  {needs && (
                    <span
                      className="c-dot"
                      style={{ background: `var(--${itemTone(i, t)})` }}
                    />
                  )}
                  <span className="tx">
                    <span className="t" style={needs ? { fontWeight: 600 } : undefined}>
                      {i.title}
                    </span>
                    <span className="d" style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                      {t?.state === 'running' && <span className="c-live" />}
                      <span className="cut">{phoneWorkLine(i, t, assigned(i, t)?.name)}</span>
                    </span>
                  </span>
                  <span className="w">{ago(i.updated)}</span>
                </Link>
              );
            })}
          </div>
        );
      })}
    </div>
  );
}

/** The outside tool that the items come from, and how old they are; its page in the settings says more. */
function SyncLine({ p }: { p: Project }) {
  const view = useWorkSource(p.id, p.work_source != null);
  if (!p.work_source || !view.data) return null;
  const { text, bad } = syncLine(view.data.sync);
  return (
    <Link className="faint w-count w-sync" to="/projects/$id/settings/$page" params={{ id: p.id, page: 'items' }} title={view.data.sync?.error ?? undefined}>
      {bad && <Dot tone="danger" />}
      {bad ? `${text} · the last read did not work` : text}
    </Link>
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
