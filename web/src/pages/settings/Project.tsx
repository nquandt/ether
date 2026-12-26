import { useState, type ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import type { EventKind, LateEvent, MissedRun, OutsideItem, Project } from '../../api/client';
import { api, call } from '../../api/client';
import { useAct, useAgents, useOutside, usePeople, useSchedules, useTriggers } from '../../api/hooks';
import { text } from '../../lib/changed';
import { ago, initials, useIsPhone } from '../../lib/format';
import { authorNames } from '../../lib/project';
import { listProblem, listText, type FormRepo } from '../../lib/repos';
import { everyText, lateText, missedText, nextText } from '../../lib/schedule';
import { canArchive } from '../../lib/search';
import { projectPages, shownPage, type ProjectPageId } from '../../lib/settingsPages';
import { useCtx } from '../../shell/me';
import { Confirm, ErrorLine, Field, Group, QueryState } from '../../ui/bits';
import { Changed, useEdit } from '../../ui/changed';
import { Close, External, Plus } from '../../ui/icons';
import { Picker } from '../../ui/Picker';
import { RepoList } from '../../ui/RepoList';
import { Card, PageHead, SettingsFrame, useSaved } from '../../ui/SettingsFrame';
import { ProjectAudit } from './Audit';
import { ProjectHelpersCard } from './Helpers';
import { ProjectSandboxPage } from './Sandbox';
import { WorkItemsPage } from './WorkItems';

/** The Settings tab of a project, as Settings: one topic on each page. */
export function ProjectSettings({ p, asked }: { p: Project; asked: string | undefined }) {
  const phone = useIsPhone();
  const pages = projectPages(useAdmin(p));
  const page = shownPage<ProjectPageId>(pages, asked, phone);
  const View = page && VIEWS[page.id];
  return (
    <SettingsFrame
      label="Project settings"
      groups={[{ key: 'project', pages }]}
      page={page?.id ?? null}
      link={(x) =>
        x
          ? { to: '/projects/$id/settings/$page', params: { id: p.id, page: x } }
          : { to: '/projects/$id/$tab', params: { id: p.id, tab: 'settings' }, search: {} }
      }
    >
      {page && View && (
        <>
          <PageHead title={page.title} scope="project" who={`For everyone in the project ${p.name}`} />
          <View p={p} />
        </>
      )}
    </SettingsFrame>
  );
}

const VIEWS: Record<ProjectPageId, (x: { p: Project }) => ReactNode> = {
  general: General,
  work: HowWorkIsDone,
  items: WorkItems,
  sandbox: Sandbox,
  members: Members,
  automation: Automation,
  outside: Outside,
  audit: ProjectAudit,
};

/** The owner and the person who made the project change its repos and trusted authors, remove anyone and archive it. */
function useAdmin(p: Project): boolean {
  const { me } = useCtx();
  return canArchive(p, { id: me.person.id, owner: me.person.owner });
}

function General({ p }: { p: Project }) {
  const admin = useAdmin(p);
  const [name, setName] = useSaved(p.name);
  const [about, setAbout] = useSaved(p.description ?? '');
  const [repos, setRepos] = useState<FormRepo[]>(p.repos ?? []);
  // The list goes along only when it changed: only an admin of the project may change it.
  const sameRepos = listText(repos) === listText(p.repos);
  const save = useEdit(p.version, (version) =>
    call(
      api.PATCH('/projects/{id}', {
        params: { path: { id: p.id } },
        body: { name: name.trim(), description: about.trim(), ...(sameRepos ? {} : { repos }), version },
      }),
    ),
  );
  const fields = [
    { label: 'Name', mine: name, of: text('name') },
    { label: 'Description', mine: about, of: text('description') },
    { label: 'Repositories', mine: listText(repos), of: (o: Record<string, unknown>) => listText(o.repos) },
  ];
  const load = (c: Record<string, unknown>) => {
    setName(text('name')(c));
    setAbout(text('description')(c));
    setRepos((c.repos as FormRepo[] | undefined) ?? []);
  };
  return (
    <>
        <Card>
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
            <Field label="Description" hint="What the project is for, in a line. People see it when they look for a project.">
              <input className="inp" maxLength={300} value={about} onChange={(e) => setAbout(e.target.value)} />
            </Field>
            {admin ? (
              <>
                <p className="muted">
                  Repositories: a run has all of them, each in its own folder, and opens one PR in each that it changes. A change here is for
                  new runs. An agent can read all of them: do not put a public repository with authors from outside and a private one in one
                  project, unless people trust that.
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
              {!(name === p.name && about === (p.description ?? '') && sameRepos) && (
                <button className="f-btn pri" disabled={save.blocked || repos.length === 0 || listProblem(repos) != null}>
                  Save
                </button>
              )}
            </div>
          </form>
        </Card>
        {admin && <ArchiveCard p={p} />}
    </>
  );
}

function Sandbox({ p }: { p: Project }) {
  return <ProjectSandboxPage p={p} admin={useAdmin(p)} />;
}

function WorkItems({ p }: { p: Project }) {
  return <WorkItemsPage p={p} admin={useAdmin(p)} />;
}

function HowWorkIsDone({ p }: { p: Project }) {
  const { me } = useCtx();
  const agents = useAgents();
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
  const acts = p.acts_as.kind === 'agent' ? p.acts_as.agent : '';
  const team = me.deployment.mode === 'team';
  const admin = useAdmin(p);
  return (
    <>
    <Card>
      <div className="form">
        <Field label="Acts as" hint="Who pushes, opens PRs and pays for the model. A project with more than one member needs an agent.">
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
        {acts && (
          <p className="s-note">
            Its model, budget and rules are on{' '}
            <Link to="/agents/$id" params={{ id: acts }}>
              the page of the agent
            </Link>
            .
          </p>
        )}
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
    </Card>
    <ProjectHelpersCard p={p} admin={admin} />
    </>
  );
}

function Members({ p }: { p: Project }) {
  const { me } = useCtx();
  const people = usePeople();
  const [member, setMember] = useState('');
  const add = useAct(() => call(api.PATCH('/projects/{id}', { params: { path: { id: p.id } }, body: { add_member: member } })));
  const remove = useAct((m: string) => call(api.PATCH('/projects/{id}', { params: { path: { id: p.id } }, body: { remove_member: m } })));
  const hide = useAct((hidden: boolean) => call(api.PATCH('/projects/{id}', { params: { path: { id: p.id } }, body: { hidden } })));
  // A member who is not an admin removes only themselves.
  const admin = useAdmin(p);
  const others = (people.data ?? []).filter((x) => !p.members.includes(x.id));
  return (
    <Card>
      <div className="form">
        <div>
          {p.members.map((m) => {
            const x = people.data?.find((y) => y.id === m);
            return (
              <div key={m} className="list-row">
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
            <button
              className="f-btn"
              disabled={!member || add.blocked}
              onClick={() => add.mutate(undefined, { onSuccess: () => setMember('') })}
            >
              Add
            </button>
          </div>
        )}
        <ErrorLine error={add.error} />
        <ErrorLine error={remove.error} />
        {p.acts_as.kind === 'agent' ? (
          <Field
            label="Who finds this project"
            hint="People who are not members see only its name, its description and who made it. A request comes to the Inbox of each member."
          >
            <Picker
              label="Who finds this project"
              value={p.hidden ? 'members' : 'all'}
              disabled={!admin || hide.blocked}
              onChange={(v) => hide.mutate(v === 'members')}
              options={[
                { value: 'all', label: 'Everyone in this Ether, and they can ask to join' },
                { value: 'members', label: 'Only its members' },
              ]}
            />
          </Field>
        ) : (
          <p className="s-note">Only you find this project. To let other people join, choose an agent in How work is done.</p>
        )}
        <ErrorLine error={hide.error} />
      </div>
    </Card>
  );
}

function Automation({ p }: { p: Project }) {
  return (
    <>
      <Card title="Schedules">
        <ScheduleList p={p} />
      </Card>
      <Card title="Event triggers">
        <TriggerList p={p} />
      </Card>
    </>
  );
}

function Outside({ p }: { p: Project }) {
  const admin = useAdmin(p);
  return (
    <>
      <Card>
        <TrustedAuthors p={p} admin={admin} />
      </Card>
      <OutsideList p={p} />
    </>
  );
}

/** Archive: the project becomes read-only and leaves the main list; nothing is deleted. */
function ArchiveCard({ p }: { p: Project }) {
  const [asking, setAsking] = useState(false);
  const archive = useAct(() => call(api.POST('/projects/{id}/archive', { params: { path: { id: p.id } } })));
  const unarchive = useAct(() => call(api.POST('/projects/{id}/unarchive', { params: { path: { id: p.id } } })));
  const archived = p.archived != null;
  return (
    <Card>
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
    </Card>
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
  const remove = useAct((sid: string) => call(api.DELETE('/projects/{id}/schedules/{sid}', { params: { path: { id: p.id, sid } } })));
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
      <div>
        {(list.data ?? []).map((s) => (
          <div key={s.id} className="list-row">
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
          {authorNames(names).join(', ') !== saved && (
            <button className="f-btn pri" disabled={save.blocked}>
              Save
            </button>
          )}
        </div>
      )}
    </form>
  );
}

/** New issues and PRs from people who are not trusted: a person starts or dismisses each. */
function OutsideList({ p }: { p: Project }) {
  const list = useOutside(p.id);
  const items = list.data ?? [];
  return (
    <Card title="From outside">
      <p className="s-note">
        New issues and PRs from people who are not trusted authors. Read one before you start it: the agent gets this text, marked as data
        from outside.
      </p>
      <QueryState q={list} what="the list" />
      {list.data && items.length === 0 && <p className="muted">Nothing waits.</p>}
      {items.length > 0 && (
        <div>
          {items.map((i) => (
            <OutsideRow key={i.id} p={p} i={i} />
          ))}
        </div>
      )}
    </Card>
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
        <p style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', maxHeight: 320, overflow: 'auto' }}>{i.body || 'No text.'}</p>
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
  const remove = useAct((tid: string) => call(api.DELETE('/projects/{id}/triggers/{tid}', { params: { path: { id: p.id, tid } } })));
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
      <div>
        {(list.data ?? []).map((t) => (
          <div key={t.id} className="list-row">
            <span className="t">{t.name}</span>
            <span className="d">
              {t.on === 'issue' ? issue : 'New pull request'} · {lateText(t.late)}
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
