import { useState, type ReactNode } from 'react';
import { Link, useNavigate, useSearch } from '@tanstack/react-router';
import { api, call } from '../api/client';
import { needsYou, useAct, useAgents, useBackends, useCards, useCompany, useGit, useInbox, useProjects, useStorage, useListedThreads } from '../api/hooks';
import { storagePage, type SettingsPageId } from '../lib/settingsPages';
import { plural, useIsPhone } from '../lib/format';
import { onNoAccount } from '../lib/githubApp';
import { gitAuthLabel } from '../lib/settings';
import { showNudge } from '../lib/storage';
import { splitArchived } from '../lib/search';
import { hasThreadTags, threadTags, withThreadTag } from '../lib/threadTags';
import { spaceName, useCtx } from '../shell/me';
import { useSetupList } from '../shell/setup';
import { PhoneTop } from '../shell/Shell';
import { Dot, Empty, ErrorLine, QueryState } from '../ui/bits';
import { StartComposer } from '../ui/Composer';
import { GithubAppNote } from '../ui/githubApp';
import { AgentForm, CopilotSignInButton, GitForm, kindName, ModelForm, ProjectForm } from '../ui/forms';
import { Check, ChevRight } from '../ui/icons';
import { OWN_SPACE, PlacePicker } from '../ui/PlacePicker';
import { ThreadList, ThreadTagFilter } from '../ui/rows';
import { PausedView } from './Paused';

/** How many done threads the list of a phone shows before "All threads". */
const RECENT = 12;

/** Threads in the sidebar: every thread that the person sees. A phone has one page for it and the composer. */
export function ThreadsPage() {
  const phone = useIsPhone();
  const threads = useListedThreads();
  const projects = useProjects();
  const navigate = useNavigate();
  const search = useSearch({ strict: false }) as { in?: string; tag?: string | string[] };
  const tags = threadTags(search.tag);
  const { me, offline } = useCtx();
  if (phone) return <Home />;
  if (offline && !threads.data) return <PausedView />;
  const active = splitArchived(projects.data).active;
  const list = (threads.data ?? []).filter(
    (t) => (!search.in || (search.in === OWN_SPACE ? !t.project : t.project === search.in)) && hasThreadTags(t.tags ?? [], tags),
  );
  const changeTags = (next: string[]) => void navigate({ to: '/threads', search: { in: search.in, tag: next.length ? next : undefined }, replace: true });
  return (
    <div className="f-col">
      <div className="f-head">
        <b role="heading" aria-level={1}>
          Threads
        </b>
        <span className="grow" />
        <PlacePicker
          value={search.in}
          projects={active}
          space={spaceName(me.person.name)}
          onChange={(p) => void navigate({ to: '/threads', search: { in: p }, replace: true })}
        />
      </div>
      <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
        <div className="page" style={{ padding: '12px 24px 40px', gap: 0 }}>
          <QueryState q={threads} what="your threads" />
          <ThreadTagFilter tags={tags} onChange={changeTags} />
          <ThreadList threads={list} projects={projects.data} here={!!search.in} onTag={(tag) => changeTags(withThreadTag(tags, tag))} />
          {threads.data && list.length === 0 && (
            <Empty title={tags.length > 0 ? 'No threads with these tags' : search.in ? 'No threads here yet' : 'No threads yet'}>Start one with New chat.</Empty>
          )}
        </div>
      </div>
    </div>
  );
}

/** The start page: the composer and what needs you. On a phone also the threads, which the sidebar has elsewhere. */
export function Home() {
  const { agent, tag } = useSearch({ strict: false }) as { agent?: string; tag?: string | string[] };
  const navigate = useNavigate();
  const tags = threadTags(tag);
  const { offline } = useCtx();
  const phone = useIsPhone();
  const checklist = useSetupList();
  const threads = useListedThreads();
  const projects = useProjects();
  const inbox = useInbox();
  const cards = useCards();
  const waiting = [...(cards.data ?? []), ...needsYou(inbox.data)];

  if (offline && !threads.data) return <PausedView />;

  const needs = (
    <>
      {waiting.length > 0 && (
        // The Inbox in one line, as on the Start boards: the count, then the first question.
        <Link to="/inbox" className="banner warn need-line" style={{ margin: phone ? '0 0 8px' : '0 0 12px' }}>
          <Dot tone="warn" />
          <b>{waiting.length} need you</b>
          <span className="muted grow">
            {waiting[0]!.title}
            {waiting.length > 1 && ` and ${waiting.length - 1} more`}
          </span>
          <span className="to">Inbox</span>
          <ChevRight />
        </Link>
      )}
    </>
  );
  // Only a phone shows them here.
  const threadRows = (threads.data ?? []).filter((thread) => hasThreadTags(thread.tags ?? [], tags));
  const changeTags = (next: string[]) => void navigate({ to: '/', search: { agent, tag: next.length ? next : undefined }, replace: true });
  const lists = (
    <>
      <QueryState q={threads} what="your threads" />
      {needs}
      <ThreadTagFilter tags={tags} onChange={changeTags} />
      <ThreadList threads={threadRows} projects={projects.data} max={RECENT} onTag={(value) => changeTags(withThreadTag(tags, value))} />
    </>
  );

  // StartPhone board: the title, the lists, and a one-line composer docked
  // at the bottom, above the tab bar.
  if (phone) {
    if (checklist) {
      return (
        <>
          <PhoneTop title={checklist.has_model && checklist.has_git && checklist.has_project ? 'Setup' : 'Finish setting up'} />
          <div className="scroll" style={{ padding: '0 16px 16px' }}>
            <Checklist done={checklist} phone />
          </div>
        </>
      );
    }
    return (
      <>
        <PhoneTop title="Threads" place="All projects" />
        <div className="scroll" style={{ padding: '8px 16px 16px' }}>{lists}</div>
        <StartComposer key={agent} docked agent={agent} />
      </>
    );
  }

  return (
    <div className="f-col scroll" style={{ alignItems: 'center' }}>
      {/* The composer sits about a fifth down the page, near where the eyes rest. */}
      {!checklist && <span style={{ flex: '0 0 16%' }} />}
      <div className="page" style={{ padding: '56px 24px 40px', gap: 16 }}>
        {/* Row 9: the setup list stays here alone until it is done or hidden. */}
        {checklist ? (
          <Checklist done={checklist} />
        ) : (
          <>
            <h1 style={{ fontSize: 26, lineHeight: '32px', fontWeight: 700, letterSpacing: '-0.02em', textAlign: 'center' }}>
              What should we work on?
            </h1>
            <StartComposer key={agent} agent={agent} />
            <div style={{ paddingTop: 8 }}>{needs}</div>
          </>
        )}
      </div>
    </div>
  );
}

type Done = { has_model: boolean; has_git: boolean; has_project: boolean; mode?: string | null };

/** The first-run checklist on Threads home, until the owner marks it done. On a phone the top bar has its title. */
function Checklist({ done, phone }: { done: Done; phone?: boolean }) {
  const { me } = useCtx();
  const team = me.deployment.mode === 'team';
  const agents = useAgents();
  const projects = useProjects();
  const backends = useBackends();
  const git = useGit();
  const conn = (git.data ?? []).find((c) => (!c.person || c.person === me.person.id) && !onNoAccount(c));
  const hasAgent = (agents.data?.length ?? 0) > 0;
  const [open, setOpen] = useState<string | null>(null);
  const finish = useAct(() => call(api.PATCH('/deployment', { body: { checklist_done: true } })));
  // Optional: cloud storage. It never counts toward "All done".
  const storage = useStorage();
  const company = useCompany();
  const dismiss = useAct(() => call(api.PATCH('/me', { body: { storage_nudge_dismissed: true } })));
  const nudge = showNudge(storage.data, me.person.storage_nudge_dismissed);

  // The model step: a personal login first (row 9). In a team only a shared
  // model completes it, since agents cannot use a personal login.
  const model = (backends.data ?? []).find((b) => (team ? !b.person : true) && (!b.person || b.person === me.person.id));
  const steps: { id: string; title: string; sub: string; ok: boolean; doneSub?: string; change?: SettingsPageId; wait?: string; form: ReactNode }[] = [
    {
      id: 'model',
      title: 'Connect a model',
      sub: team
        ? 'Agents need a shared model: an API key, an endpoint, or the try-out model.'
        : 'Your GitHub Copilot plan, an API key, an endpoint, a Pi login, or the try-out model.',
      ok: done.has_model,
      doneSub: model
        ? model.person
          ? [kindName(model.kind), model.account ?? model.provider, 'for your own sessions only'].filter(Boolean).join(' · ')
          : [model.name, 'shared'].join(' · ')
        : undefined,
      change: model?.person ? 'my-models' : 'shared-models',
      form: (
        <div className="form">
          {!team && <CopilotSignInButton note="For your own sessions only." />}
          {!team && <p className="s-sub">Or add a model</p>}
          <ModelForm onDone={() => setOpen(null)} />
        </div>
      ),
    },
    {
      id: 'git',
      title: 'Connect GitHub or Azure DevOps',
      sub: team ? 'So agents can read repos and open pull requests.' : 'So Ether can read your repos and open PRs as you.',
      ok: done.has_git,
      doneSub: conn
        ? [conn.login, conn.host === 'github' ? 'GitHub' : 'Azure DevOps', gitAuthLabel(conn.auth)].join(' · ')
        : undefined,
      change: conn?.person ? 'my-accounts' : 'shared-git',
      form: <GitForm first onDone={() => setOpen(null)} />,
    },
  ];
  if (team) {
    steps.push({
      id: 'agent',
      title: 'Add an agent',
      sub: 'In a team, projects act as an agent with its own budget.',
      ok: hasAgent,
      form: <AgentForm projects={projects.data ?? []} onDone={() => setOpen(null)} />,
    });
  }
  steps.push({
    id: 'project',
    title: 'Make your first project',
    sub: team ? 'A repo the team works on. It acts as an agent.' : 'Pick a repo. It acts as you.',
    ok: done.has_project,
    wait: done.has_git ? undefined : 'Connect a Git host first.',
    doneSub: projects.data?.length ? projects.data.map((p) => p.name).join(', ') : undefined,
    form: <ProjectForm onDone={() => setOpen(null)} />,
  });
  const left = steps.filter((s) => !s.ok).length;
  const next = steps.find((s) => !s.ok && !s.wait)?.id;

  // Row 9, FirstRunSetup: plain rows with a mark each (done, now, later),
  // the open step's form under it, and what can wait.
  return (
    <div className="setup" style={{ display: 'flex', flexDirection: 'column', marginBottom: 24 }}>
      {!phone && <h1 className="setup-h">{left === 0 ? 'Ether is set up' : 'Finish setting up'}</h1>}
      <p className="muted" style={{ fontSize: 15, lineHeight: '22px', padding: '4px 0 8px' }}>
        {left === 0
          ? 'Every step is done. Hide this list to start.'
          : `${plural(steps.length, 'step')} to your first thread.${phone ? '' : ' Ether keeps this list here until it is done.'}`}
      </p>
      <GithubAppNote />
      {steps.map((s) => {
        const now = s.id === next;
        const shown = !s.ok && !s.wait && (open === s.id || (open === null && now));
        return (
          <div key={s.id} className="setup-step">
            <div className="setup-row">
              <StepMark state={s.ok ? 'done' : now ? 'now' : 'later'} />
              <span style={{ display: 'flex', flexDirection: 'column', gap: 1, flex: 1, minWidth: 0 }}>
                <span className="t" style={{ color: s.ok ? 'var(--muted-foreground)' : undefined }}>
                  {s.title}
                </span>
                <span className="d">{s.ok ? (s.doneSub ?? 'Done') : s.wait ? `${s.sub} ${s.wait}` : s.sub}</span>
              </span>
              {s.ok ? (
                s.change && (
                  <Link to="/settings/$page" params={{ page: s.change }} className="f-btn">
                    Change
                  </Link>
                )
              ) : (
                !shown && (
                  <button className="f-btn" disabled={!!s.wait} title={s.wait} onClick={() => setOpen(s.id)}>
                    Start
                  </button>
                )
              )}
            </div>
            {shown && <div className="setup-form">{s.form}</div>}
          </div>
        );
      })}
      <p className="f-h" style={{ padding: '24px 0 4px' }}>
        Later, when you want
      </p>
      {nudge && (
        <div className="f-row" style={{ margin: 0, paddingLeft: 0, paddingRight: 0, cursor: 'default' }}>
          <span className="tx">
            <span className="t">
              Add cloud storage <span className="faint">· optional</span>
            </span>
            <span className="d">{company ? "The data is only on the server's own disk." : 'Your data is only on this computer. More than one computer needs it.'}</span>
          </span>
          <Link to="/settings/$page" params={{ page: storagePage(company) }} className="f-btn">
            Add
          </Link>
          <button type="button" className="f-btn" disabled={dismiss.blocked} onClick={() => dismiss.mutate(undefined)}>
            Not now
          </button>
        </div>
      )}
      <ErrorLine error={dismiss.error} />
      {company === false && (
        <Link to="/settings/$page" params={{ page: 'nodes' }} className="f-row" style={{ margin: 0, paddingLeft: 0, paddingRight: 0 }}>
          <span className="tx">
            <span className="t">Pair another computer</span>
            <span className="d">More sandboxes, and work continues when one computer sleeps</span>
          </span>
          <span className="faint">
            <ChevRight />
          </span>
        </Link>
      )}
      {!team && (
        <Link to="/agents" className="f-row" style={{ margin: 0, paddingLeft: 0, paddingRight: 0 }}>
          <span className="tx">
            <span className="t">Add an agent</span>
            <span className="d">Needed before a second person joins a project</span>
          </span>
          <span className="faint">
            <ChevRight />
          </span>
        </Link>
      )}
      <div className="acts" style={{ paddingTop: 12, justifyContent: 'flex-end' }}>
        <button className={'f-btn' + (left === 0 ? ' pri' : '')} disabled={finish.blocked} onClick={() => finish.mutate(undefined)}>
          {left === 0 ? 'Done' : 'Hide the list'}
        </button>
      </div>
      <ErrorLine error={finish.error} />
    </div>
  );
}

/** The mark of a setup step: a check when done, a ring with a dot now, an empty ring later. */
function StepMark({ state }: { state: 'done' | 'now' | 'later' }) {
  if (state === 'done') {
    return (
      <span className="setup-mark done" aria-label="Done">
        <Check />
      </span>
    );
  }
  return <span className={'setup-mark ' + state} aria-hidden="true">{state === 'now' && <span />}</span>;
}
