import { useState } from 'react';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import type { Agent, ListedAgent } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useAgentRuns, useAgents, useBackends, useProjects, useThreads } from '../api/hooks';
import { agentLine, budgetOf, isRunning, projectForAgent, runState } from '../lib/agents';
import { waitsText } from '../lib/helpers';
import { ago, money, plural, useIsPhone } from '../lib/format';
import { useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Dot, Empty, ErrorLine, Field } from '../ui/bits';
import { AgentForm } from '../ui/forms';
import { Back, Plus } from '../ui/icons';

export function AgentsPage() {
  const params = useParams({ strict: false }) as { id?: string };
  const phone = useIsPhone();
  const navigate = useNavigate();
  const { me } = useCtx();
  const agents = useAgents();
  const projects = useProjects();
  const [adding, setAdding] = useState(false);
  const list = agents.data ?? [];
  const sel = list.find((a) => a.id === params.id) ?? (phone || adding ? undefined : list[0]);

  const running = list.filter(isRunning).length;
  const count = list.length > 0 && `${phone ? plural(list.length, 'agent') : list.length}${running ? ` · ${running} running` : ''}`;

  const rows = (
    <div className={phone ? 'scroll' : 'f-list scroll'} style={{ padding: '6px 0' }}>
      {list.map((a) => (
        <AgentRow key={a.id} a={a} on={sel?.id === a.id} phone={phone} onClick={() => setAdding(false)} />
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
    <Profile key={sel.id} a={sel} />
  ) : null;

  if (phone) {
    return (
      <>
        <PhoneTop title="Agents">{addBtn}</PhoneTop>
        {count && <p className="a-count">{count}</p>}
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
          <b role="heading" aria-level={1}>Agents</b>
          {count && <span className="faint" style={{ fontSize: 13 }}>{count}</span>}
          <span className="grow" />
          {addBtn}
        </div>
        {rows}
      </div>
      <div className="f-col">{detail}</div>
    </>
  );
}

export function AgentRow({ a, on, phone, onClick }: { a: ListedAgent; on: boolean; phone: boolean; onClick: () => void }) {
  const projects = useProjects();
  const line = agentLine(a, (id) => projects.data?.find((p) => p.id === id)?.name);
  return (
    <Link
      to="/agents/$id"
      params={{ id: a.id }}
      className={phone ? 'c-row' : 'f-row' + (on ? ' on' : '')}
      style={phone ? undefined : { margin: '0 8px' }}
      onClick={onClick}
    >
      <span className="f-av ag" style={{ width: 30, height: 30, fontSize: 11 }}>
        {a.name.slice(0, 2).toUpperCase()}
      </span>
      <span className="tx">
        <span className="t">{a.name}</span>
        <span className="d" style={{ display: 'flex', alignItems: 'center', gap: 7 }}>
          {line.tone && <Dot tone={line.tone} />}
          <span className="cut">{line.text}</span>
        </span>
      </span>
      {a.last_run != null && <span className="w">{ago(a.last_run)}</span>}
    </Link>
  );
}

function Profile({ a }: { a: ListedAgent }) {
  const { me } = useCtx();
  const phone = useIsPhone();
  const projects = useProjects();
  const backends = useBackends();
  const [editing, setEditing] = useState(false);
  const toggle = useAct((stopped: boolean) => call(api.PATCH('/agents/{id}', { params: { path: { id: a.id } }, body: { stopped } })));
  const b = budgetOf(a);
  const names = a.projects.map((id) => projects.data?.find((p) => p.id === id)?.name).filter(Boolean);
  const team = projects.data?.filter((p) => p.archived == null && p.acts_as.kind === 'agent' && p.acts_as.agent === a.id).map((p) => p.name) ?? [];
  const be = backends.data?.find((x) => x.id === a.backend);
  const owner = me.person.owner;
  const state = a.stopped ? 'Stopped' : isRunning(a) ? 'Running' : a.working ? 'Waits' : 'Idle';
  const canAsk = !a.stopped && projectForAgent(a, projects.data) !== undefined;
  const ask = canAsk && (
    <Link className={'f-btn pri' + (phone ? ' wide' : '')} to="/" search={{ agent: a.id }}>
      Ask {a.name}
    </Link>
  );
  const acts = owner && (
    <>
      <button className="f-btn" onClick={() => setEditing(true)} disabled={editing}>
        Edit
      </button>
      <button className={'f-btn' + (a.stopped ? ' pri' : ' danger')} disabled={toggle.blocked} onClick={() => toggle.mutate(!a.stopped)}>
        {a.stopped ? 'Resume' : 'Stop all its runs'}
      </button>
    </>
  );

  return (
    <>
      {!phone && (
        <div className="f-head">
          <span className="muted">Agents</span>
          <span className="sep faint">/</span>
          <b>{a.name}</b>
          <span className="grow" />
          {ask}
          {acts}
        </div>
      )}
      <div className="scroll" style={{ display: 'flex', justifyContent: 'center' }}>
        <div className="page" style={{ padding: phone ? '8px 16px 24px' : '32px 24px', gap: 18 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 14 }}>
            <span className="f-av ag" style={{ width: 44, height: 44, borderRadius: 12, fontSize: 15 }}>
              {a.name.slice(0, 2).toUpperCase()}
            </span>
            <span style={{ flex: 1, minWidth: 0 }}>
              <h2 style={{ fontSize: 22, fontWeight: 700 }}>{a.name}</h2>
              <span className="muted" style={{ fontSize: 14 }}>
                {state} · {team.length ? `team agent of ${team.join(', ')}` : 'agent'}
              </span>
            </span>
          </div>
          {phone && ask}
          {phone && acts && <div className="acts">{acts}</div>}
          <ErrorLine error={toggle.error} />
          <div className="a-tiles">
            <div className="f-tile">
              <b>{money(b.spent)}</b>
              <span>{b.of}</span>
              <div className="m-bar a-budget" role="img" aria-label={`${b.pct}% of the budget`}>
                <i style={{ width: `${Math.min(100, b.pct)}%`, background: b.near ? 'var(--warn)' : undefined }} />
              </div>
              <span style={b.near ? { color: 'var(--warn)' } : undefined}>
                {b.near && `${b.pct}% used · `}
                {b.near ? 'resets' : 'Resets'} {b.resets}
              </span>
            </div>
            <div className="f-tile">
              <b>{a.merged_this_month}</b>
              <span>
                {a.merged_this_month === 1 ? 'pull request' : 'pull requests'} merged in {b.month}
              </span>
            </div>
          </div>
          {editing ? (
            <AgentForm agent={a} projects={projects.data ?? []} onDone={() => setEditing(false)} />
          ) : (
            <div className="f-kv">
              <span>Model</span>
              <span>
                {a.model}
                {be ? ` · ${be.name}` : ''}
              </span>
              <span>Projects</span>
              <span>{names.length ? names.join(', ') : 'None'}</span>
              <span>Merges</span>
              <span>Never. A person merges its pull requests.</span>
              <span>Instructions</span>
              <span style={{ whiteSpace: 'pre-wrap' }}>{a.persona || 'None'}</span>
            </div>
          )}
          <AgentIdPart key={a.id} a={a} owner={owner} />
          <RecentRuns agent={a.id} />
        </div>
      </div>
    </>
  );
}

/** The newest runs of an agent, with number and cost. Each opens its thread. */
function RecentRuns({ agent }: { agent: string }) {
  const phone = useIsPhone();
  const runs = useAgentRuns(agent);
  const threads = useThreads();
  const rows = (runs.data ?? []).slice(0, 10);
  if (rows.length === 0) return null;
  return (
    <div className="a-runs">
      <p className="f-h" style={{ padding: '6px 0' }}>
        Recent runs
      </p>
      {rows.map((r) => {
        const t = threads.data?.find((x) => x.space === r.space && x.id === r.thread);
        return (
          <Link key={r.id} className={phone ? 'c-row' : 'list-row a-run'} to="/threads/$space/$id" params={{ space: r.space, id: r.thread }}>
            <span className="tx">
              <span className="t">
                {r.number != null && <span className="muted">Run {r.number} · </span>}
                {t?.title ?? 'A thread'}
              </span>
              <span className="d">
                {waitsText(r) ?? runState(r.state)} · {money(r.spent_cents)}
              </span>
            </span>
            <span className="w">{ago(r.started)}</span>
          </Link>
        );
      })}
    </div>
  );
}

/**
 * The agent's Microsoft Entra Agent ID: the agent identity's client ID and
 * its agent user. A project run of the agent acts on Azure DevOps as that
 * agent user; with none, the run stops and says to set it up. An owner sets
 * it (deploy/azure/agent-id-setup.sh prints both values).
 */
function AgentIdPart({ a, owner }: { a: Agent; owner: boolean }) {
  const [editing, setEditing] = useState(false);
  const [identity, setIdentity] = useState(a.agent_id?.identity_client_id ?? '');
  const [user, setUser] = useState(a.agent_id?.user ?? '');
  const save = useAct((body: { identity_client_id: string; user: string }) =>
    call(api.PATCH('/agents/{id}', { params: { path: { id: a.id } }, body: { agent_id: body } })),
  );
  const check = useAct(() => call(api.POST('/agents/{id}/check', { params: { path: { id: a.id } } })));
  const set = a.agent_id;
  return (
    <div>
      <p className="f-h" style={{ padding: '6px 0' }}>
        Agent ID
      </p>
      {editing ? (
        <form
          className="form"
          onSubmit={(e) => {
            e.preventDefault();
            save.mutate({ identity_client_id: identity.trim(), user: user.trim() }, { onSuccess: () => setEditing(false) });
          }}
        >
          <Field label="Agent identity client ID" hint="The agent identity made from this deployment's blueprint.">
            <input className="inp mono" value={identity} onChange={(e) => setIdentity(e.target.value)} autoComplete="off" />
          </Field>
          <Field label="Agent user" hint="Its object ID or user principal name.">
            <input className="inp mono" value={user} onChange={(e) => setUser(e.target.value)} autoComplete="off" />
          </Field>
          <div className="acts">
            <button className="f-btn pri" type="submit" disabled={save.blocked || !identity.trim() || !user.trim()}>
              Save
            </button>
            {set && (
              <button
                className="f-btn danger"
                type="button"
                disabled={save.blocked}
                onClick={() => save.mutate({ identity_client_id: '', user: '' }, { onSuccess: () => setEditing(false) })}
              >
                Remove
              </button>
            )}
            <button className="f-btn" type="button" onClick={() => setEditing(false)}>
              Cancel
            </button>
          </div>
        </form>
      ) : (
        <>
          <div className="f-kv">
            {set ? (
              <>
                <span>Agent identity</span>
                <span className="mono">{set.identity_client_id}</span>
                <span>Agent user</span>
                <span className="mono">{set.user}</span>
              </>
            ) : (
              <>
                <span>Not set up</span>
                <span style={{ whiteSpace: 'normal' }}>Its project runs on Azure DevOps stop until an owner sets it up.</span>
              </>
            )}
          </div>
          <p className="muted" style={{ fontSize: 13 }}>
            On Azure DevOps a project run acts as this agent user: the seat, the pushes and the pull requests are its own.
          </p>
          {owner && (
            <div className="acts" style={{ paddingTop: 8 }}>
              <button
                className="f-btn"
                onClick={() => {
                  check.reset();
                  setEditing(true);
                }}
              >
                {set ? 'Change' : 'Set up'}
              </button>
              {set && (
                <button className="f-btn" disabled={check.blocked} onClick={() => check.mutate(undefined)}>
                  {check.isPending ? 'Checking' : 'Check'}
                </button>
              )}
            </div>
          )}
          {check.data && (
            <p className="muted" role="status" style={{ fontSize: 13 }}>
              It works: {check.data.org} knows this agent as {check.data.acts_as}, and it can read {check.data.repos}{' '}
              {check.data.repos === 1 ? 'repository' : 'repositories'}.
            </p>
          )}
        </>
      )}
      <ErrorLine error={save.error} />
      <ErrorLine error={check.error} />
    </div>
  );
}
