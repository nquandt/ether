import { useState } from 'react';
import { Link, Navigate, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import type { EventKind, ItemState, LateEvent, MissedRun, Project, Thread, WorkItem } from '../api/client';
import { api, call } from '../api/client';
import {
  useAct,
  useAgents,
  usePeople,
  useProjects,
  useSchedules,
  useThreads,
  useTriggers,
  useWork,
} from '../api/hooks';
import { ago, initials, useIsPhone } from '../lib/format';
import { threadStateText, workGroups, workLine } from '../lib/work';
import { useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Dot, Empty, ErrorLine, Field, Seg, useEscape } from '../ui/bits';
import { StartComposer } from '../ui/Composer';
import { ProjectForm } from '../ui/forms';
import { Close, External, Plus } from '../ui/icons';
import { ThreadRow } from '../ui/rows';

/** Work in the sidebar: the work of the first project. */
export function WorkHome() {
  const projects = useProjects();
  const phone = useIsPhone();
  const first = projects.data?.[0];
  if (first) return <Navigate to="/projects/$id/$tab" params={{ id: first.id, tab: 'work' }} search={{}} replace />;
  if (!projects.data) return <div className="f-col" />;
  return (
    <div className="f-col scroll" style={{ alignItems: 'center' }}>
      {phone && <PhoneTop />}
      <div className="page" style={{ padding: phone ? '0 16px 24px' : '56px 24px 40px', gap: 14 }}>
        <h1 style={{ fontSize: 24, fontWeight: 700 }}>No projects yet</h1>
        <p className="muted">Work items live in a project. A project is a repo the team works on.</p>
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

export function ProjectPage() {
  const { id, tab } = useParams({ from: '/projects/$id/$tab' });
  const phone = useIsPhone();
  const projects = useProjects();
  const agents = useAgents();
  const people = usePeople();
  const p = projects.data?.find((x) => x.id === id);
  if (!p) {
    return (
      <div className="f-col">
        <div className="f-head">{projects.data ? <span className="muted">No such project.</span> : null}</div>
      </div>
    );
  }
  const tabs = (
    <span className="f-utabs" style={phone ? { margin: 0, height: 40 } : undefined}>
      {(['threads', 'work', 'settings'] as const).map((t) => (
        <Link key={t} to="/projects/$id/$tab" params={{ id, tab: t }} search={{}} className={tab === t ? 'on' : ''}>
          {t === 'threads' ? 'Threads' : t === 'work' ? 'Work' : 'Settings'}
        </Link>
      ))}
    </span>
  );
  const body =
    tab === 'threads' ? <ProjectThreads p={p} /> : tab === 'settings' ? <ProjectSettings p={p} /> : <WorkBoard p={p} />;

  if (phone) {
    return (
      <>
        <PhoneTop />
        <h1 className="c-title" style={{ padding: '4px 16px 2px' }}>
          {p.name}
        </h1>
        <div style={{ padding: '0 16px', borderBottom: '1px solid var(--border)' }}>{tabs}</div>
        <div style={{ flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column', position: 'relative' }}>{body}</div>
      </>
    );
  }
  return (
    <div className="f-col">
      <div className="f-head">
        <b>{p.name}</b>
        <span className="st mono" style={{ fontSize: 12 }}>
          {p.repo}
        </span>
        {tabs}
        <span className="grow" />
        <span className="st">acts as {actsAsName(p, agents.data, people.data)}</span>
      </div>
      <div style={{ flex: 1, minHeight: 0, display: 'flex', position: 'relative' }}>{body}</div>
    </div>
  );
}

function ProjectThreads({ p }: { p: Project }) {
  const phone = useIsPhone();
  const threads = useThreads();
  const projects = useProjects();
  const list = (threads.data ?? []).filter((t) => t.project === p.id);
  return (
    <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
      <div className="page" style={{ padding: phone ? '12px 16px' : '24px 24px', gap: 12 }}>
        <StartComposer project={p.id} placeholder={`Start a thread in ${p.name}`} />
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

function WorkBoard({ p }: { p: Project }) {
  const phone = useIsPhone();
  const search = useSearch({ from: '/projects/$id/$tab' });
  const navigate = useNavigate();
  const work = useWork();
  const threads = useThreads();
  const [adding, setAdding] = useState(false);
  const items = (work.data ?? []).filter((w) => w.project === p.id);
  const view = search.view === 'list' ? 'list' : 'board';
  const sel = items.find((w) => w.id === search.item);
  const setSearch = (s: { item?: string; view?: string }) =>
    void navigate({ to: '/projects/$id/$tab', params: { id: p.id, tab: 'work' }, search: { ...search, ...s }, replace: true });

  const card = (i: WorkItem) => {
    const t = threadOf(i, threads.data);
    return (
      <button key={i.id} className={'f-card' + (sel?.id === i.id ? ' on' : '')} onClick={() => setSearch({ item: i.id })}>
        <span className="id">
          {i.key}
          {t?.state === 'running' && <Dot tone="info" />}
          {t?.state === 'needs_you' && <Dot tone="warn" />}
          {t?.state === 'failed' && <Dot tone="danger" />}
        </span>
        <span className="tt">{i.title}</span>
        {(t || i.pr) && <span className="mt">{workLine(i, t) || t?.worker}</span>}
      </button>
    );
  };

  return (
    <>
      <div style={{ flex: 1, minWidth: 0, display: 'flex', flexDirection: 'column' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10, padding: phone ? '10px 16px' : '14px 24px 6px' }}>
          <Seg
            value={view}
            options={[
              { value: 'board', label: 'Board' },
              { value: 'list', label: 'List' },
            ]}
            onChange={(v) => setSearch({ view: v })}
          />
          <span className="grow" />
          <button className="f-btn" onClick={() => setAdding(!adding)}>
            <Plus />
            New item
          </button>
        </div>
        {adding && <NewItem p={p} close={() => setAdding(false)} />}
        <div className="scroll">
          {view === 'board' ? (
            <div className="board" style={phone ? undefined : { gridTemplateColumns: 'repeat(4, minmax(0, 220px))' }}>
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
            <div style={{ padding: '4px 0' }}>
              {workGroups(items, (i) => threadOf(i, threads.data)).map((g) => {
                if (g.items.length === 0) return null;
                return (
                  <div key={g.key}>
                    <p className="f-h" style={{ padding: '14px 24px 4px', display: 'flex', gap: 8 }}>
                      {g.label}
                      <span style={{ fontWeight: 500 }}>{g.items.length}</span>
                    </p>
                    {g.items.map((i) => {
                      const t = threadOf(i, threads.data);
                      return (
                        <button
                          key={i.id}
                          className={'list-row' + (sel?.id === i.id ? ' on' : '')}
                          onClick={() => setSearch({ item: i.id })}
                        >
                          {g.key === 'needs' && (
                            <span style={{ position: 'absolute', left: 4, display: 'flex' }}>
                              <Dot tone={t?.state === 'needs_you' ? 'warn' : 'danger'} />
                            </span>
                          )}
                          <span className="id">{i.key}</span>
                          <span className="t" style={{ maxWidth: '50%' }}>
                            {i.title}
                          </span>
                          <span className="d">{workLine(i, t)}</span>
                          <span className="w">{ago(i.updated)}</span>
                        </button>
                      );
                    })}
                  </div>
                );
              })}
            </div>
          )}
          {work.data && items.length === 0 && !adding && (
            <Empty title="No work items yet">
              <button className="f-btn pri" onClick={() => setAdding(true)}>
                <Plus />
                New item
              </button>
            </Empty>
          )}
        </div>
      </div>
      {sel && <Peek i={sel} t={threadOf(sel, threads.data)} close={() => setSearch({ item: undefined })} />}
    </>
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
            <select
              className="inp"
              style={{ height: 30, width: 'auto' }}
              value={i.state}
              onChange={(e) => patch.mutate(e.target.value as ItemState)}
            >
              {cols.map((c) => (
                <option key={c.state} value={c.state}>
                  {c.label}
                </option>
              ))}
            </select>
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
          {i.pr && (
            <>
              <span>Pull request</span>
              <span>
                <a href={i.pr.url} target="_blank" rel="noreferrer">
                  #{i.pr.number} · checks {i.pr.checks} <External />
                </a>
              </span>
            </>
          )}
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
  const [branch, setBranch] = useState(p.default_branch);
  const [member, setMember] = useState('');
  const save = useAct(() =>
    call(api.PATCH('/projects/{id}', { params: { path: { id: p.id } }, body: { name: name.trim(), default_branch: branch.trim() } })),
  );
  const setActs = useAct((v: string) =>
    call(
      api.PATCH('/projects/{id}', {
        params: { path: { id: p.id } },
        body: v === '' ? { acts_as_owner: true } : { agent: v },
      }),
    ),
  );
  const add = useAct(() => call(api.PATCH('/projects/{id}', { params: { path: { id: p.id } }, body: { add_member: member } })));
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
            save.mutate(undefined);
          }}
        >
          <div className="two">
            <Field label="Name">
              <input className="inp" value={name} onChange={(e) => setName(e.target.value)} />
            </Field>
            <Field label="Default branch">
              <input className="inp mono" value={branch} onChange={(e) => setBranch(e.target.value)} />
            </Field>
          </div>
          <div className="f-kv">
            <span>Repo</span>
            <span className="mono">{p.repo}</span>
            <span>Key</span>
            <span className="mono">{p.key}</span>
          </div>
          <ErrorLine error={save.error} />
          <div className="acts">
            <button className="f-btn pri" disabled={save.blocked || (name === p.name && branch === p.default_branch)}>
              Save
            </button>
          </div>
        </form>

        <div className="form">
          <Field
            label="Acts as"
            hint="Who pushes, opens PRs and pays for the model. A project with more than one member needs an agent."
          >
            <select className="inp" value={acts} disabled={setActs.blocked} onChange={(e) => setActs.mutate(e.target.value)}>
              {!team && <option value="">Its owner</option>}
              {(agents.data ?? []).map((a) => (
                <option key={a.id} value={a.id}>
                  {a.name}
                </option>
              ))}
            </select>
          </Field>
          <ErrorLine error={setActs.error} />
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
                </div>
              );
            })}
          </div>
          {others.length > 0 && (
            <div className="acts">
              <select className="inp" style={{ width: 'auto', minWidth: 200 }} value={member} onChange={(e) => setMember(e.target.value)}>
                <option value="">Add a member…</option>
                {others.map((x) => (
                  <option key={x.id} value={x.id}>
                    {x.name}
                  </option>
                ))}
              </select>
              <button className="f-btn" disabled={!member || add.blocked} onClick={() => add.mutate(undefined, { onSuccess: () => setMember('') })}>
                Add
              </button>
            </div>
          )}
          <ErrorLine error={add.error} />
        </div>

        <ScheduleList p={p} />
        <TriggerList p={p} />
      </div>
    </div>
  );
}

function missedText(m: MissedRun): string {
  switch (m.kind) {
    case 'run_once':
      return 'missed: run once';
    case 'skip':
      return 'missed: skip';
    case 'run_if_late':
      return `missed: run if late by less than ${Math.round(m.within_ms / 60_000)} min`;
    case 'run_each':
      return `missed: run each, up to ${m.cap}`;
  }
}

function everyText(ms: number): string {
  const min = Math.round(ms / 60_000);
  if (min % 1440 === 0) return `every ${min / 1440} d`;
  if (min % 60 === 0) return `every ${min / 60} h`;
  return `every ${min} min`;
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
              {everyText(s.every_ms)} · next {new Date(s.next).toLocaleString()} · {missedText(s.missed)}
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
        <Field label="When Ether was paused" hint="What to do with the times that passed while no node was on.">
          <select className="inp" value={missed} onChange={(e) => setMissed(e.target.value as MissedRun['kind'])}>
            <option value="run_once">Run once</option>
            <option value="skip">Skip</option>
            <option value="run_if_late">Run if late by less than N minutes</option>
            <option value="run_each">Run each missed time, up to N</option>
          </select>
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
  const issue = p.host === 'azure_devops' ? 'New work item' : 'New issue';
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
              {t.late.kind === 'deliver_late'
                ? 'late: deliver'
                : `late: drop if older than ${Math.round(t.late.ms / 3_600_000)} h`}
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
          <select className="inp" value={on} onChange={(e) => setOn(e.target.value as EventKind)}>
            <option value="issue">{issue}</option>
            <option value="pull_request">New pull request</option>
          </select>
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
