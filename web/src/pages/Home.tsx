import { useState, type ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { api, call } from '../api/client';
import { isActive, needsYou, useAct, useAgents, useBackends, useInbox, useProjects, useSetup, useStorage, useThreads } from '../api/hooks';
import { plural, useIsPhone } from '../lib/format';
import { showNudge } from '../lib/storage';
import { useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Dot, ErrorLine } from '../ui/bits';
import { StartComposer } from '../ui/Composer';
import { AgentForm, CopilotSignInButton, GitForm, kindName, ModelForm, ProjectForm } from '../ui/forms';
import { Check, ChevRight, InboxIc } from '../ui/icons';
import { ThreadRow } from '../ui/rows';
import { PausedView } from './Paused';

/** Threads home: the start composer, then what needs you and what runs. */
export function Home() {
  const { me, offline } = useCtx();
  const phone = useIsPhone();
  const setup = useSetup();
  const threads = useThreads();
  const projects = useProjects();
  const inbox = useInbox();
  const waiting = needsYou(inbox.data).length;
  const list = threads.data ?? [];
  const running = list.filter(isActive);
  const recent = list.filter((t) => !isActive(t)).slice(0, 12);
  const checklist = me.person.owner && setup.data && !setup.data.checklist_done;

  if (offline && !threads.data) return <PausedView />;

  const lists = (
    <>
      {waiting > 0 && (
        <Link to="/inbox" className="banner warn" style={{ margin: phone ? '0 0 8px' : '0 0 12px', color: 'var(--foreground)' }}>
          <InboxIc />
          <span className="grow">{plural(waiting, 'thing')} in your inbox</span>
          <ChevRight />
        </Link>
      )}
      {running.length > 0 && (
        <>
          <p className={phone ? 'c-h' : 'f-h'} style={{ padding: phone ? '8px 0 4px' : '8px 16px 6px' }}>
            Running
          </p>
          {running.map((t) => (
            <ThreadRow key={t.id} t={t} projects={projects.data} phone={phone} />
          ))}
        </>
      )}
      {recent.length > 0 && (
        <>
          <p className={phone ? 'c-h' : 'f-h'} style={{ padding: phone ? '14px 0 4px' : '18px 16px 6px' }}>
            Recent
          </p>
          {recent.map((t) => (
            <ThreadRow key={t.id} t={t} projects={projects.data} phone={phone} />
          ))}
        </>
      )}
    </>
  );

  if (phone) {
    return (
      <>
        <PhoneTop />
        <div className="scroll" style={{ padding: '0 16px 16px' }}>
          <h1 className="c-title" style={{ padding: '4px 0 12px' }}>
            Threads
          </h1>
          {checklist && setup.data && <Checklist done={setup.data} />}
          <StartComposer placeholder="What should we work on?" />
          <div style={{ height: 12 }} />
          {lists}
        </div>
      </>
    );
  }

  return (
    <div className="f-col scroll" style={{ alignItems: 'center' }}>
      <div className="page" style={{ padding: '56px 24px 40px', gap: 16 }}>
        {checklist && setup.data && <Checklist done={setup.data} />}
        <h1 style={{ fontSize: 26, lineHeight: '32px', fontWeight: 700, letterSpacing: '-0.02em', textAlign: 'center' }}>
          What should we work on?
        </h1>
        <StartComposer />
        <div style={{ paddingTop: 8 }}>{lists}</div>
      </div>
    </div>
  );
}

type Done = { has_model: boolean; has_git: boolean; has_project: boolean; mode?: string | null };

/** The first-run checklist on Threads home, until the owner marks it done. */
function Checklist({ done }: { done: Done }) {
  const { me } = useCtx();
  const team = me.deployment.mode === 'team';
  const agents = useAgents();
  const projects = useProjects();
  const backends = useBackends();
  const hasAgent = (agents.data?.length ?? 0) > 0;
  const [open, setOpen] = useState<string | null>(null);
  const finish = useAct(() => call(api.PATCH('/deployment', { body: { checklist_done: true } })));
  // Optional: cloud storage. It never counts toward "All done".
  const storage = useStorage();
  const dismiss = useAct(() => call(api.PATCH('/me', { body: { storage_nudge_dismissed: true } })));
  const nudge = showNudge(storage.data, me.person.storage_nudge_dismissed);

  // The model step: a personal login first (row 9). In a team only a shared
  // model completes it, since agents cannot use a personal login.
  const model = (backends.data ?? []).find((b) => (team ? !b.person : true) && (!b.person || b.person === me.person.id));
  const steps: { id: string; title: string; sub: string; ok: boolean; doneSub?: string; change?: boolean; form: ReactNode }[] = [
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
      change: true,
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
      title: 'Connect GitHub',
      sub: 'So threads can read repos and open pull requests.',
      ok: done.has_git,
      form: <GitForm onDone={() => setOpen(null)} />,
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
    title: 'Add a project',
    sub: 'A repo the team works on, with its own work items.',
    ok: done.has_project,
    form: <ProjectForm onDone={() => setOpen(null)} />,
  });
  const left = steps.filter((s) => !s.ok).length;
  const next = steps.find((s) => !s.ok)?.id;

  return (
    <div className="f-box" style={{ padding: 0, marginBottom: 12 }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10, padding: '14px 18px' }}>
        <b style={{ fontSize: 15, flex: 1 }}>Set up Ether</b>
        <span className="faint" style={{ fontSize: 13 }}>
          {left === 0 ? 'All done' : `${steps.length - left} of ${steps.length}`}
        </span>
      </div>
      {steps.map((s) => {
        const shown = open === s.id || (open === null && s.id === next);
        return (
          <div key={s.id} style={{ borderTop: '1px solid var(--border)', position: 'relative' }}>
            <button
              className="list-row"
              style={{ margin: 0, width: '100%', borderRadius: 0, minHeight: 56, padding: s.ok && s.change ? '0 104px 0 18px' : '0 18px' }}
              onClick={() => setOpen(shown ? '' : s.id)}
            >
              {s.ok ? (
                <span className="plan">
                  <span className="pm ok">
                    <Check />
                  </span>
                </span>
              ) : (
                <Dot tone={s.id === next ? 'warn' : 'faint'} />
              )}
              <span style={{ display: 'flex', flexDirection: 'column', flex: 1, minWidth: 0 }}>
                <span className="t" style={{ color: s.ok ? 'var(--muted-foreground)' : undefined }}>
                  {s.title}
                </span>
                {!s.ok && <span className="d">{s.sub}</span>}
                {s.ok && s.doneSub && <span className="d">{s.doneSub}</span>}
              </span>
            </button>
            {s.ok && s.change && (
              <Link to="/settings" className="f-btn" style={{ position: 'absolute', right: 18, top: 12 }}>
                Change
              </Link>
            )}
            {shown && !s.ok && <div style={{ padding: '4px 18px 18px' }}>{s.form}</div>}
          </div>
        );
      })}
      {nudge && (
        <div style={{ borderTop: '1px solid var(--border)', display: 'flex', alignItems: 'center', gap: 10, minHeight: 56, padding: '8px 18px' }}>
          <Dot tone="faint" />
          <span style={{ display: 'flex', flexDirection: 'column', flex: 1, minWidth: 0 }}>
            <span className="t" style={{ fontSize: 14, fontWeight: 500 }}>
              Add cloud storage <span className="faint">· optional</span>
            </span>
            <span className="faint" style={{ fontSize: 13 }}>
              Your data is only on this computer. More than one computer needs it.
            </span>
          </span>
          <Link to="/settings" className="f-btn">
            Add
          </Link>
          <button type="button" className="f-btn" disabled={dismiss.blocked} onClick={() => dismiss.mutate(undefined)}>
            Not now
          </button>
        </div>
      )}
      <ErrorLine error={dismiss.error} />
      <div style={{ display: 'flex', alignItems: 'center', gap: 10, padding: '12px 18px', borderTop: '1px solid var(--border)' }}>
        <span className="faint grow" style={{ fontSize: 13 }}>
          Later: <Link to="/nodes">pair more nodes</Link>
          {!team && (
            <>
              {' · '}
              <Link to="/agents">add an agent</Link>
            </>
          )}
        </span>
        <button className={'f-btn' + (left === 0 ? ' pri' : '')} disabled={finish.blocked} onClick={() => finish.mutate(undefined)}>
          {left === 0 ? 'Done' : 'Hide the list'}
        </button>
      </div>
      <ErrorLine error={finish.error} />
    </div>
  );
}
