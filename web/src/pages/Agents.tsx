import { useState } from 'react';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import type { Agent } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useAgents, useBackends, useProjects, useThreads } from '../api/hooks';
import { money, useIsPhone } from '../lib/format';
import { useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Dot, Empty, ErrorLine } from '../ui/bits';
import { AgentForm } from '../ui/forms';
import { Back, Plus } from '../ui/icons';
import { ThreadRow } from '../ui/rows';

export function AgentsPage() {
  const params = useParams({ strict: false }) as { id?: string };
  const phone = useIsPhone();
  const navigate = useNavigate();
  const { me } = useCtx();
  const agents = useAgents();
  const threads = useThreads();
  const projects = useProjects();
  const [adding, setAdding] = useState(false);
  const list = agents.data ?? [];
  const sel = list.find((a) => a.id === params.id) ?? (phone || adding ? undefined : list[0]);
  const running = (a: Agent) => (threads.data ?? []).some((t) => t.worker === a.name && t.state === 'running');

  const rows = (
    <div className={phone ? 'scroll' : 'f-list scroll'} style={{ padding: '6px 0' }}>
      {list.map((a) => (
        <Link
          key={a.id}
          to="/agents/$id"
          params={{ id: a.id }}
          className={phone ? 'c-row' : 'f-row' + (sel?.id === a.id ? ' on' : '')}
          style={phone ? undefined : { margin: '0 8px' }}
          onClick={() => setAdding(false)}
        >
          <span className="f-av ag" style={{ width: 30, height: 30, fontSize: 11 }}>
            {a.name.slice(0, 2).toUpperCase()}
          </span>
          <span className="tx">
            <span className="t">{a.name}</span>
            <span className="d" style={{ display: 'flex', alignItems: 'center', gap: 7 }}>
              {a.stopped ? <Dot tone="danger" /> : running(a) ? <Dot tone="info" /> : null}
              {a.stopped ? 'Stopped' : running(a) ? 'Running' : 'Idle'} · {money(a.spent_cents)} of {money(a.budget_cents)}
            </span>
          </span>
        </Link>
      ))}
      {agents.data && list.length === 0 && (
        <Empty title="No agents yet">
          An agent has its own identity and budget. Projects in a team act as one.
        </Empty>
      )}
    </div>
  );

  const addBtn = me.person.owner && (
    <button
      className="f-btn"
      onClick={() => {
        setAdding(true);
        void navigate({ to: '/agents' });
      }}
    >
      <Plus />
      New agent
    </button>
  );

  const detail = adding ? (
    <div className="scroll" style={{ display: 'flex', justifyContent: 'center' }}>
      <div className="page" style={{ padding: phone ? '8px 16px 24px' : '32px 24px', gap: 14 }}>
        <h2 style={{ fontSize: 20, fontWeight: 600 }}>New agent</h2>
        <AgentForm
          projects={projects.data ?? []}
          onDone={(a) => {
            setAdding(false);
            void navigate({ to: '/agents/$id', params: { id: a.id } });
          }}
        />
      </div>
    </div>
  ) : sel ? (
    <Profile a={sel} />
  ) : null;

  if (phone) {
    return (
      <>
        <PhoneTop>{addBtn}</PhoneTop>
        <h1 className="c-title" style={{ padding: '4px 16px 10px' }}>
          Agents
        </h1>
        {rows}
        {detail && (
          <div className="side-pane">
            <div className="c-nav">
              <Link to="/agents" className="c-back" onClick={() => setAdding(false)}>
                <Back />
                Agents
              </Link>
            </div>
            {detail}
          </div>
        )}
      </>
    );
  }
  return (
    <>
      <div className="f-list" style={{ display: 'flex', flexDirection: 'column' }}>
        <div className="f-head" style={{ paddingLeft: 20 }}>
          <b>Agents</b>
          <span className="grow" />
          {addBtn}
        </div>
        {rows}
      </div>
      <div className="f-col">{detail}</div>
    </>
  );
}

function Profile({ a }: { a: Agent }) {
  const { me } = useCtx();
  const phone = useIsPhone();
  const threads = useThreads();
  const projects = useProjects();
  const backends = useBackends();
  const [editing, setEditing] = useState(false);
  const toggle = useAct((stopped: boolean) => call(api.PATCH('/agents/{id}', { params: { path: { id: a.id } }, body: { stopped } })));
  const mine = (threads.data ?? []).filter((t) => t.worker === a.name);
  const prs = mine.filter((t) => t.pr).length;
  const pct = a.budget_cents > 0 ? Math.min(100, Math.round((a.spent_cents / a.budget_cents) * 100)) : 0;
  const names = a.projects.map((id) => projects.data?.find((p) => p.id === id)?.name).filter(Boolean);
  const be = backends.data?.find((b) => b.id === a.backend);
  const owner = me.person.owner;

  return (
    <div className="scroll" style={{ display: 'flex', justifyContent: 'center' }}>
      <div className="page" style={{ padding: phone ? '8px 16px 24px' : '32px 24px', gap: 18 }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 14 }}>
          <span className="f-av ag" style={{ width: 44, height: 44, borderRadius: 12, fontSize: 15 }}>
            {a.name.slice(0, 2).toUpperCase()}
          </span>
          <span style={{ flex: 1 }}>
            <h2 style={{ fontSize: 22, fontWeight: 700 }}>{a.name}</h2>
            <span className="muted" style={{ fontSize: 14 }}>
              {a.stopped ? 'Stopped' : 'On'} · agent
            </span>
          </span>
          {owner && (
            <button
              className={'f-btn' + (a.stopped ? ' pri' : ' danger')}
              disabled={toggle.isPending}
              onClick={() => toggle.mutate(!a.stopped)}
            >
              {a.stopped ? 'Resume' : 'Stop all its runs'}
            </button>
          )}
        </div>
        <ErrorLine error={toggle.error} />
        <div style={{ display: 'grid', gridTemplateColumns: phone ? '1fr 1fr' : '1.4fr 1fr 1fr', gap: 12 }}>
          <div className="f-tile">
            <b>{money(a.spent_cents)}</b>
            <span>
              of {money(a.budget_cents)} this month ({a.month})
            </span>
            <div className="m-bar">
              <i style={{ width: `${pct}%`, background: pct >= 80 ? 'var(--warn)' : undefined }} />
            </div>
          </div>
          <div className="f-tile">
            <b>{mine.length}</b>
            <span>threads</span>
          </div>
          <div className="f-tile">
            <b>{prs}</b>
            <span>pull requests</span>
          </div>
        </div>
        {editing ? (
          <AgentForm agent={a} projects={projects.data ?? []} onDone={() => setEditing(false)} />
        ) : (
          <>
            <div className="f-kv">
              <span>Model</span>
              <span>
                {a.model}
                {be ? ` · ${be.name}` : ''}
              </span>
              <span>Projects</span>
              <span>{names.length ? names.join(', ') : 'None'}</span>
              <span>Instructions</span>
              <span style={{ whiteSpace: 'pre-wrap' }}>{a.persona || 'None'}</span>
            </div>
            {owner && (
              <div className="acts">
                <button className="f-btn" onClick={() => setEditing(true)}>
                  Edit
                </button>
              </div>
            )}
          </>
        )}
        {mine.length > 0 && (
          <div>
            <p className="f-h" style={{ padding: '6px 0' }}>
              Recent threads
            </p>
            {mine.slice(0, 10).map((t) => (
              <ThreadRow key={t.id} t={t} projects={projects.data} phone={phone} />
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
