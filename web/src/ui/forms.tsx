import { useEffect, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import type { Agent, BackendKind, GitConn, Project } from '../api/client';
import { api, call } from '../api/client';
import { keys, useAct, useAgents, useBackends, useGit, usePiLogins, useRepos } from '../api/hooks';
import { useCtx } from '../shell/me';
import { ErrorLine, Field, Seg } from './bits';
import { Copy } from './icons';

const kinds: { value: BackendKind; label: string }[] = [
  { value: 'anthropic', label: 'Anthropic' },
  { value: 'openai', label: 'OpenAI' },
  { value: 'openai_compatible', label: 'Endpoint' },
  { value: 'pi_login', label: 'Pi login' },
  { value: 'echo', label: 'Try-out' },
];

const kindNames: Record<BackendKind, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  openai_compatible: 'Endpoint',
  pi_login: 'Pi login',
  github_copilot: 'GitHub Copilot',
  echo: 'Echo',
};

export function kindName(k: BackendKind): string {
  return kindNames[k];
}

/** Adds a model backend (POST /backends). */
export function ModelForm({ onDone }: { onDone?: () => void }) {
  const { me } = useCtx();
  const owner = me.person.owner;
  const [kind, setKind] = useState<BackendKind>(owner ? 'anthropic' : 'pi_login');
  const [name, setName] = useState('');
  const [secret, setSecret] = useState('');
  const [baseUrl, setBaseUrl] = useState('');
  const [models, setModels] = useState('');
  const [provider, setProvider] = useState('');
  const logins = usePiLogins();
  const add = useAct(() => {
    const list = models
      .split(',')
      .map((m) => m.trim())
      .filter(Boolean);
    const echo = kind === 'echo';
    return call(
      api.POST('/backends', {
        body: {
          name: name.trim() || (kind === 'pi_login' && provider ? `${provider} login` : kindNames[kind]),
          kind,
          secret: secret || null,
          base_url: kind === 'openai_compatible' ? baseUrl.trim() : null,
          provider: kind === 'pi_login' ? provider : null,
          models: echo ? ['echo'] : list,
          default_model: echo ? 'echo' : (list[0] ?? ''),
        },
      }),
    );
  });

  useEffect(() => {
    if (kind === 'pi_login' && !provider && logins.data?.length) {
      setProvider((logins.data.find((l) => l.ready) ?? logins.data[0])?.provider ?? '');
    }
  }, [kind, provider, logins.data]);

  const needsModel = kind !== 'echo';
  const ok =
    (!needsModel || models.trim()) &&
    (kind !== 'anthropic' && kind !== 'openai' ? true : secret.trim()) &&
    (kind !== 'openai_compatible' || baseUrl.trim()) &&
    (kind !== 'pi_login' || provider);

  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        add.mutate(undefined, { onSuccess: () => onDone?.() });
      }}
    >
      <div>
        <Seg value={kind} options={owner ? kinds : kinds.filter((k) => k.value === 'pi_login')} onChange={setKind} />
      </div>
      {kind === 'echo' && (
        <p className="muted" style={{ fontSize: 14 }}>
          A model that answers with fixed text. It needs no account, so you can try Ether first and add a real model later.
        </p>
      )}
      {kind === 'pi_login' && (
        <Field label="Pi provider" hint="A login that Pi holds on this node (pi auth login). Only for your own threads, never for agents.">
          <select className="inp" value={provider} onChange={(e) => setProvider(e.target.value)}>
            {(logins.data ?? []).map((l) => (
              <option key={l.provider} value={l.provider}>
                {l.provider}
                {l.ready ? '' : ' (not signed in on this node)'}
              </option>
            ))}
          </select>
        </Field>
      )}
      {kind === 'openai_compatible' && (
        <Field label="Endpoint URL" hint="Any endpoint with the OpenAI chat shape.">
          <input className="inp" value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} placeholder="https://" />
        </Field>
      )}
      {(kind === 'anthropic' || kind === 'openai' || kind === 'openai_compatible') && (
        <Field label={kind === 'openai_compatible' ? 'API key (optional)' : 'API key'} hint="Ether keeps it as a secret and never shows it again.">
          <input className="inp" type="password" value={secret} onChange={(e) => setSecret(e.target.value)} autoComplete="off" />
        </Field>
      )}
      {needsModel && (
        <div className="two">
          <Field label="Models" hint="One or more, with commas. The first is the default.">
            <input className="inp" value={models} onChange={(e) => setModels(e.target.value)} />
          </Field>
          <Field label="Name">
            <input className="inp" value={name} onChange={(e) => setName(e.target.value)} placeholder={kindNames[kind]} />
          </Field>
        </div>
      )}
      <ErrorLine error={add.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={!ok || add.blocked}>
          {kind === 'echo' ? 'Add the try-out model' : 'Add the model'}
        </button>
      </div>
    </form>
  );
}

/**
 * The person's GitHub Copilot login: a device sign-in on GitHub, then the
 * default model. Only for the person's own threads, never for agents.
 */
export function CopilotLogin() {
  const { me } = useCtx();
  const qc = useQueryClient();
  const backends = useBackends();
  const mine = backends.data?.find((b) => b.kind === 'github_copilot' && b.person === me.person.id);
  const start = useMutation({
    mutationFn: () => call(api.POST('/copilot/sign-in')),
    onMutate: () => qc.removeQueries({ queryKey: keys.copilotSignIn }),
  });
  const waiting = !!start.data;
  // The node polls GitHub; the page follows the node.
  const status = useQuery({
    queryKey: keys.copilotSignIn,
    queryFn: () => call(api.GET('/copilot/sign-in')),
    enabled: waiting,
    refetchInterval: (q) => (q.state.data && q.state.data.state !== 'pending' ? false : 2000),
  });
  const state = waiting ? (status.data?.state ?? 'pending') : undefined;
  useEffect(() => {
    if (state === 'signed_in') {
      start.reset();
      void qc.invalidateQueries();
    }
  }, [state, start, qc]);
  const cancel = useMutation({
    mutationFn: () => call(api.DELETE('/copilot/sign-in')),
    onSettled: () => start.reset(),
  });
  const signOut = useAct(() => call(api.DELETE('/copilot')));
  const setModel = useAct((m: string) =>
    call(api.PATCH('/backends/{id}', { params: { path: { id: mine?.id ?? '' } }, body: { default_model: m } })),
  );

  if (waiting && start.data) {
    const d = start.data;
    const done = state !== 'pending';
    return (
      <div className="form">
        <Field label="Enter this code on GitHub" hint="Ether waits until you approve it on GitHub.">
          <span className="copy-line" style={{ maxWidth: 420 }}>
            <span style={{ fontFamily: 'var(--mono, monospace)', fontSize: 16 }}>{d.user_code}</span>
            <button type="button" className="f-ib" aria-label="Copy" onClick={() => void navigator.clipboard?.writeText(d.user_code)}>
              <Copy />
            </button>
          </span>
        </Field>
        <a href={d.verification_uri} target="_blank" rel="noreferrer">
          {d.verification_uri}
        </a>
        {!done && <p className="muted" style={{ fontSize: 14 }}>Waiting for GitHub…</p>}
        {done && status.data?.error && <p className="err">{status.data.error}</p>}
        <ErrorLine error={status.error} />
        <div className="acts">
          {done ? (
            <button type="button" className="f-btn" onClick={() => start.mutate()}>
              Try again
            </button>
          ) : (
            <button type="button" className="f-btn" disabled={cancel.isPending} onClick={() => cancel.mutate()}>
              Cancel
            </button>
          )}
        </div>
      </div>
    );
  }

  if (mine) {
    return (
      <div className="form">
        <p style={{ fontSize: 14 }}>
          GitHub Copilot · Signed in as <b>{mine.account ?? 'you'}</b>
        </p>
        <Field label="Default model" hint="For your own threads only, never for agents.">
          <select className="inp" value={mine.default_model} disabled={setModel.isPending} onChange={(e) => setModel.mutate(e.target.value)}>
            {mine.models.map((m) => (
              <option key={m} value={m}>
                {m}
              </option>
            ))}
          </select>
        </Field>
        <ErrorLine error={setModel.error ?? signOut.error} />
        <div className="acts">
          <button type="button" className="f-btn" onClick={() => start.mutate()} disabled={start.isPending}>
            Sign in again
          </button>
          <button type="button" className="f-btn danger" disabled={signOut.isPending} onClick={() => signOut.mutate(undefined)}>
            Sign out of Copilot
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="acts" style={{ alignItems: 'center' }}>
      <button type="button" className="f-btn" disabled={start.isPending} onClick={() => start.mutate()}>
        Sign in with GitHub Copilot
      </button>
      <span className="faint" style={{ fontSize: 12 }}>
        Your Copilot subscription, for your own threads only.
      </span>
      <ErrorLine error={start.error} />
    </div>
  );
}

/** Connects a Git host with a token, or (owner) a GitHub App (POST /git). */
export function GitForm({ onDone }: { onDone?: () => void }) {
  const { me } = useCtx();
  const owner = me.person.owner;
  const [host, setHost] = useState<'github' | 'azure_devops'>('github');
  const [auth, setAuth] = useState<'pat' | 'app'>('pat');
  const [token, setToken] = useState('');
  const [org, setOrg] = useState('');
  const [personal, setPersonal] = useState(false);
  const [appId, setAppId] = useState('');
  const [privateKey, setPrivateKey] = useState('');
  const [installation, setInstallation] = useState('');
  const [repo, setRepo] = useState('');
  const app = host === 'github' && auth === 'app';
  const add = useAct(() =>
    call(
      api.POST('/git', {
        body: app
          ? {
              host,
              auth: 'app',
              app_id: appId.trim(),
              private_key: privateKey,
              installation_id: installation.trim() ? Number(installation.trim()) : null,
              repo: repo.trim() || null,
            }
          : { host, token, org: host === 'azure_devops' ? org.trim() : null, personal },
      }),
    ),
  );
  const ok = app
    ? appId.trim() && privateKey.trim() && (!installation.trim() || /^\d+$/.test(installation.trim()))
    : token.trim() && (host !== 'azure_devops' || org.trim());
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        add.mutate(undefined, { onSuccess: () => onDone?.() });
      }}
    >
      <div>
        <Seg
          value={host}
          options={[
            { value: 'github', label: 'GitHub' },
            { value: 'azure_devops', label: 'Azure DevOps' },
          ]}
          onChange={setHost}
        />
      </div>
      {host === 'github' && owner && (
        <div>
          <Seg
            value={auth}
            options={[
              { value: 'pat', label: 'Token' },
              { value: 'app', label: 'GitHub App' },
            ]}
            onChange={setAuth}
          />
        </div>
      )}
      {host === 'azure_devops' && (
        <Field label="Organization URL">
          <input className="inp" value={org} onChange={(e) => setOrg(e.target.value)} placeholder="https://dev.azure.com/…" />
        </Field>
      )}
      {app ? (
        <>
          <div className="two">
            <Field label="App ID" hint="On the app's settings page in GitHub.">
              <input className="inp" value={appId} onChange={(e) => setAppId(e.target.value)} autoComplete="off" />
            </Field>
            <Field label="Installation ID (optional)" hint="Else Ether finds it from the repository, or the only one.">
              <input className="inp" value={installation} onChange={(e) => setInstallation(e.target.value)} inputMode="numeric" />
            </Field>
          </div>
          <Field label="Repository (optional)" hint="owner/name of a repository where the app is installed.">
            <input className="inp" value={repo} onChange={(e) => setRepo(e.target.value)} placeholder="owner/repo" />
          </Field>
          <Field label="Private key" hint="The .pem file that GitHub made for the app. Paste its text.">
            <textarea
              className="inp"
              rows={5}
              value={privateKey}
              onChange={(e) => setPrivateKey(e.target.value)}
              placeholder="-----BEGIN RSA PRIVATE KEY-----"
              spellCheck={false}
              style={{ fontFamily: 'monospace', fontSize: 12 }}
            />
          </Field>
          <div className="note-box">
            <b>What the app needs</b>
            Repository permissions · Contents, Pull requests: read and write · Checks, Issues, Metadata: read · installed on the repos
            Ether may use
          </div>
          <p className="muted" style={{ fontSize: 13, lineHeight: '19px' }}>
            Agents push and open PRs as the app&apos;s bot. Ether keeps the key as a secret, gets a short-lived installation token for
            each repository and never puts a token in a sandbox. Your own threads keep using your own token.
          </p>
        </>
      ) : (
        <>
          <Field label="Personal access token">
            <input className="inp" type="password" value={token} onChange={(e) => setToken(e.target.value)} autoComplete="off" />
          </Field>
          <div className="note-box">
            <b>What the token needs</b>
            {host === 'github'
              ? 'Fine-grained token · only the repos Ether may use · Contents, Pull requests, Checks: read and write'
              : 'Code: read and write · Pull requests: read and write · Build: read'}
          </div>
          <p className="muted" style={{ fontSize: 13, lineHeight: '19px' }}>
            Ether uses the token as you, checks it first, keeps it as a secret and never puts it in a sandbox. A token stays valid until
            it expires or you revoke it.
          </p>
          {owner && (
            <label className="check">
              <input type="checkbox" checked={personal} onChange={(e) => setPersonal(e.target.checked)} />
              Only for my own threads
            </label>
          )}
        </>
      )}
      <ErrorLine error={add.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={!ok || add.isPending || add.blocked}>
          {add.isPending ? 'Checking…' : 'Check and save'}
        </button>
      </div>
    </form>
  );
}

function shortName(repo: string): string {
  const n = repo.split('/').pop() ?? repo;
  return n.replace(/[-_]+/g, ' ').replace(/^\w/, (c) => c.toUpperCase());
}

/** Makes a project from a repo (POST /projects). */
export function ProjectForm({ onDone }: { onDone?: (p: Project) => void }) {
  const { me } = useCtx();
  const team = me.deployment.mode === 'team';
  const git = useGit();
  const agents = useAgents();
  const conns = git.data ?? [];
  const [conn, setConn] = useState('');
  const connId = conn || conns[0]?.id;
  const current: GitConn | undefined = conns.find((c) => c.id === connId);
  const repos = useRepos(connId);
  const [filter, setFilter] = useState('');
  const [repo, setRepo] = useState('');
  const [name, setName] = useState('');
  const [key, setKey] = useState('');
  const [agent, setAgent] = useState('');
  const picked = repos.data?.find((r) => r.full_name === repo);

  const add = useAct(async () => {
    const agentId = agent || (team ? agents.data?.[0]?.id : undefined) || null;
    const p = await call(
      api.POST('/projects', {
        body: {
          name: name.trim() || shortName(repo),
          key: key.trim() || null,
          host: current?.host ?? 'github',
          repo,
          default_branch: picked?.default_branch ?? null,
          agent: agentId,
        },
      }),
    );
    // The agent may work on the new project.
    const a = agents.data?.find((x) => x.id === agentId);
    if (a && !a.projects.includes(p.id)) {
      await call(
        api.PATCH('/agents/{id}', { params: { path: { id: a.id } }, body: { projects: [...a.projects, p.id] } }),
      ).catch(() => undefined);
    }
    return p;
  });

  if (conns.length === 0) return <p className="muted">Connect a Git host first.</p>;
  const list = (repos.data ?? []).filter((r) => r.full_name.toLowerCase().includes(filter.toLowerCase()));

  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        add.mutate(undefined, { onSuccess: (p) => onDone?.(p) });
      }}
    >
      {conns.length > 1 && (
        <Field label="Connection">
          <select className="inp" value={connId} onChange={(e) => setConn(e.target.value)}>
            {conns.map((c) => (
              <option key={c.id} value={c.id}>
                {c.login} · {c.host === 'github' ? 'GitHub' : 'Azure DevOps'}
              </option>
            ))}
          </select>
        </Field>
      )}
      <Field label="Repository">
        <input className="inp" value={filter} onChange={(e) => setFilter(e.target.value)} placeholder="Filter the repos" />
      </Field>
      <div className="note-box" style={{ maxHeight: 220, overflowY: 'auto', padding: 4 }}>
        {repos.isPending && <p style={{ padding: 8 }}>Loading the repos…</p>}
        <ErrorLine error={repos.error} />
        {list.slice(0, 200).map((r) => (
          <button
            type="button"
            key={r.full_name}
            className={'file-row' + (r.full_name === repo ? ' on' : '')}
            onClick={() => setRepo(r.full_name)}
          >
            <span className="mono" style={{ flex: 1, fontSize: 12.5, color: 'var(--foreground)' }}>
              {r.full_name}
            </span>
            <span className="faint" style={{ fontSize: 12 }}>
              {r.private ? 'private' : 'public'} · {r.default_branch}
            </span>
          </button>
        ))}
        {repos.data && list.length === 0 && <p style={{ padding: 8 }}>No repo matches.</p>}
      </div>
      <div className="two">
        <Field label="Name">
          <input className="inp" value={name} onChange={(e) => setName(e.target.value)} placeholder={repo ? shortName(repo) : ''} />
        </Field>
        <Field label="Key" hint="Work item keys start with it, for example BIL-12.">
          <input className="inp mono" value={key} onChange={(e) => setKey(e.target.value)} maxLength={6} />
        </Field>
      </div>
      {(team || (agents.data?.length ?? 0) > 0) && (
        <Field label="Acts as" hint={team ? 'In a team, a project acts as an agent.' : 'It acts as you unless you choose an agent.'}>
          <select className="inp" value={agent} onChange={(e) => setAgent(e.target.value)}>
            {!team && <option value="">You ({me.person.name})</option>}
            {(agents.data ?? []).map((a) => (
              <option key={a.id} value={a.id}>
                {a.name}
              </option>
            ))}
          </select>
        </Field>
      )}
      <ErrorLine error={add.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={!repo || add.blocked || (team && !agents.data?.length)}>
          Make the project
        </button>
        {team && !agents.data?.length && <span className="faint">Add an agent first.</span>}
      </div>
    </form>
  );
}

/** Adds an agent (POST /agents) or changes one (PATCH /agents/{id}). */
export function AgentForm({ agent, projects, onDone }: { agent?: Agent; projects: Project[]; onDone?: (a: Agent) => void }) {
  const backends = useBackends();
  const usable = (backends.data ?? []).filter((b) => !b.person);
  const [name, setName] = useState(agent?.name ?? '');
  const [backend, setBackend] = useState(agent?.backend ?? '');
  const [model, setModel] = useState(agent?.model ?? '');
  const [budget, setBudget] = useState(agent ? String(agent.budget_cents / 100) : '50');
  const [persona, setPersona] = useState(agent?.persona ?? '');
  const [chosen, setChosen] = useState<string[]>(agent?.projects ?? []);
  const be = usable.find((b) => b.id === (backend || usable[0]?.id));

  const save = useAct(() => {
    const cents = Math.round(parseFloat(budget || '0') * 100);
    if (agent) {
      return call(
        api.PATCH('/agents/{id}', {
          params: { path: { id: agent.id } },
          body: { persona, backend: be?.id ?? null, model: model || null, budget_cents: cents, projects: chosen },
        }),
      );
    }
    return call(
      api.POST('/agents', {
        body: {
          name: name.trim(),
          backend: be?.id ?? '',
          model: model || null,
          persona: persona || null,
          budget_cents: cents,
          projects: chosen,
        },
      }),
    );
  });

  if (backends.data && usable.length === 0) {
    return <p className="muted">An agent needs a model with an API key or an endpoint. A personal login is only for its person.</p>;
  }

  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate(undefined, { onSuccess: (a) => onDone?.(a) });
      }}
    >
      {!agent && (
        <Field label="Name">
          <input className="inp" value={name} onChange={(e) => setName(e.target.value)} autoFocus />
        </Field>
      )}
      <div className="two">
        <Field label="Model backend">
          <select className="inp" value={be?.id ?? ''} onChange={(e) => setBackend(e.target.value)}>
            {usable.map((b) => (
              <option key={b.id} value={b.id}>
                {b.name}
              </option>
            ))}
          </select>
        </Field>
        <Field label="Model">
          <select className="inp" value={model || be?.default_model || ''} onChange={(e) => setModel(e.target.value)}>
            {(be?.models ?? []).map((m) => (
              <option key={m} value={m}>
                {m}
              </option>
            ))}
          </select>
        </Field>
      </div>
      <Field label="Budget per month ($)" hint="Ether warns at 80% and stops the agent at 100%.">
        <input className="inp" type="number" min="0" step="1" value={budget} onChange={(e) => setBudget(e.target.value)} />
      </Field>
      <Field label="Instructions" hint="Every run of the agent gets them.">
        <textarea className="inp" value={persona} onChange={(e) => setPersona(e.target.value)} />
      </Field>
      {projects.length > 0 && (
        <Field label="Projects it may work on">
          <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
            {projects.map((p) => (
              <label key={p.id} className="check">
                <input
                  type="checkbox"
                  checked={chosen.includes(p.id)}
                  onChange={(e) => setChosen(e.target.checked ? [...chosen, p.id] : chosen.filter((x) => x !== p.id))}
                />
                {p.name}
              </label>
            ))}
          </div>
        </Field>
      )}
      <ErrorLine error={save.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={(!agent && !name.trim()) || !be || save.blocked}>
          {agent ? 'Save' : 'Add the agent'}
        </button>
      </div>
    </form>
  );
}
