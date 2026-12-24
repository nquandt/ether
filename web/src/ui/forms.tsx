import { useEffect, useRef, useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import type { Agent, AzureMode, BackendKind, Project } from '../api/client';
import { api, call } from '../api/client';
import { keys, useAct, useAgents, useAzureModels, useBackends, useGit, usePiLogins, useSetup } from '../api/hooks';
import { addProject } from '../lib/project';
import { listProblem, type FormRepo } from '../lib/repos';
import { text } from '../lib/changed';
import { ownGit } from '../lib/picker';
import { azureForms, azureModel, defaultGitAuth, gitAuthOptions, type GitAuth, type GitHostName } from '../lib/settings';
import { useCtx } from '../shell/me';
import { ErrorLine, Field, Seg } from './bits';
import { Changed, useEdit } from './changed';
import { CreateGithubApp } from './githubApp';
import { Copy } from './icons';
import { Picker } from './Picker';
import { RepoList } from './RepoList';

const kinds: { value: BackendKind; label: string }[] = [
  { value: 'anthropic', label: 'Anthropic' },
  { value: 'openai', label: 'OpenAI' },
  { value: 'azure_openai', label: 'Azure OpenAI' },
  { value: 'openai_compatible', label: 'Endpoint' },
  { value: 'pi_login', label: 'Pi login' },
  { value: 'echo', label: 'Try-out' },
];

const kindNames: Record<BackendKind, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  azure_openai: 'Azure OpenAI',
  openai_compatible: 'Endpoint',
  pi_login: 'Pi login',
  github_copilot: 'GitHub Copilot',
  echo: 'Echo',
};

export function kindName(k: BackendKind): string {
  return kindNames[k];
}

/**
 * Adds a model backend (POST /backends). `scope`: `shared` offers the models
 * for the whole Ether (an owner), `personal` the person's own API key or a Pi
 * login, for their own chats only, `all` both (an owner; a member gets the
 * personal ones). A company's servers hold no Pi login.
 */
export function ModelForm({ onDone, scope = 'all' }: { onDone?: () => void; scope?: 'all' | 'shared' | 'personal' }) {
  const { me } = useCtx();
  const owner = me.person.owner;
  const company = !!useSetup().data?.entra;
  const own = scope === 'personal' || !owner;
  const offered =
    own
      ? kinds.filter((k) => k.value === 'anthropic' || k.value === 'openai' || (k.value === 'pi_login' && !company))
      : scope === 'shared'
        ? kinds.filter((k) => k.value !== 'pi_login')
        : kinds;
  const [kind, setKind] = useState<BackendKind>(offered[0]?.value ?? 'pi_login');
  const [name, setName] = useState('');
  const [secret, setSecret] = useState('');
  const [baseUrl, setBaseUrl] = useState('');
  const [models, setModels] = useState('');
  const [provider, setProvider] = useState('');
  const [azure, setAzure] = useState<AzureMode>('foundry');
  const [behind, setBehind] = useState('');
  const isAzure = kind === 'azure_openai';
  const known = useAzureModels(isAzure);
  const azureText = azureForms[azure];
  // The model behind the deployment or alias: the picked one, else the one
  // with the same name.
  const catalog = behind || azureModel(models, known.data ?? []);
  const logins = usePiLogins();
  const add = useAct(() => {
    const list = models
      .split(',')
      .map((m) => m.trim())
      .filter(Boolean);
    const echo = kind === 'echo';
    if (isAzure) {
      const model = models.trim();
      return call(
        api.POST('/backends', {
          body: {
            name: name.trim() || kindNames[kind],
            kind,
            azure,
            base_url: baseUrl.trim(),
            models: [model],
            default_model: model,
            catalog: { [model]: catalog },
          },
        }),
      );
    }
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
          personal: own,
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
    ((kind !== 'openai_compatible' && !isAzure) || baseUrl.trim()) &&
    (!isAzure || catalog) &&
    (kind !== 'pi_login' || provider);

  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        add.mutate(undefined, { onSuccess: () => onDone?.() });
      }}
    >
      {offered.length > 1 && (
        <div>
          <Seg value={kind} options={offered} onChange={setKind} label="Kind of model" />
        </div>
      )}
      {kind === 'echo' && (
        <p className="muted" style={{ fontSize: 14 }}>
          A model that answers with fixed text. It needs no account, so you can try Ether first and add a real model later.
        </p>
      )}
      {kind === 'pi_login' && (
        <Field label="Pi provider" hint="A login that Pi holds on this node (pi auth login). For your own threads only, never for agents.">
          <Picker
            label="Pi provider"
            value={provider}
            onChange={setProvider}
            options={(logins.data ?? []).map((l) => ({
              value: l.provider,
              label: l.provider,
              hint: l.ready ? undefined : 'not signed in on this node',
            }))}
          />
        </Field>
      )}
      {kind === 'openai_compatible' && (
        <Field label="Endpoint URL" hint="Any endpoint with the OpenAI chat shape.">
          <input className="inp" value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} placeholder="https://" />
        </Field>
      )}
      {(kind === 'anthropic' || kind === 'openai' || kind === 'openai_compatible') && (
        <Field label={kind === 'openai_compatible' ? 'API key (optional)' : 'API key'} hint={`${own ? 'Your own key, for your own chats only. ' : ''}Ether keeps it as a secret and never shows it again.`}>
          <input className="inp" type="password" value={secret} onChange={(e) => setSecret(e.target.value)} autoComplete="off" />
        </Field>
      )}
      {isAzure && (
        <>
          <p className="muted" style={{ fontSize: 14 }}>
            Ether signs in to Azure with its own managed identity, so there is no API key.
          </p>
          <Seg
            value={azure}
            options={[
              { value: 'foundry', label: azureForms.foundry.label },
              { value: 'ai_gateway', label: azureForms.ai_gateway.label },
            ]}
            onChange={setAzure}
            label="Connection"
          />
          <Field label="Endpoint" hint={azureText.endpointHint}>
            <input className="inp" value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} placeholder={azureText.endpoint} />
          </Field>
          <div className="two">
            <Field label={azureText.model} hint={azureText.modelHint}>
              <input className="inp" value={models} onChange={(e) => setModels(e.target.value)} />
            </Field>
            <Field label="Name">
              <input className="inp" value={name} onChange={(e) => setName(e.target.value)} placeholder={kindNames[kind]} />
            </Field>
          </div>
          <Field label="Azure OpenAI model" hint="The model behind that name. Ether takes its thinking, tool and price settings.">
            <Picker
              label="Azure OpenAI model"
              value={catalog}
              onChange={setBehind}
              options={(known.data ?? []).map((m) => ({ value: m, label: m }))}
            />
          </Field>
          <p className="muted" style={{ fontSize: 14 }}>
            The identity needs the role {azureText.role}. Ether asks the model for one word before it saves.
          </p>
          <ErrorLine error={known.error} />
        </>
      )}
      {needsModel && !isAzure && (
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
          {kind === 'echo' ? 'Add the try-out model' : kind === 'pi_login' ? 'Add the Pi login' : 'Add the model'}
        </button>
      </div>
    </form>
  );
}

/**
 * A GitHub Copilot device sign-in of the signed-in person: `begin()` starts
 * it (also "Sign in again"); `panel` shows the code and follows the node
 * while it waits. The login is only for the person's own threads.
 */
export function useCopilotSignIn() {
  const qc = useQueryClient();
  const start = useAct(() => {
    qc.removeQueries({ queryKey: keys.copilotSignIn });
    return call(api.POST('/copilot/sign-in'));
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
  const { reset } = start;
  useEffect(() => {
    if (state === 'signed_in') {
      reset();
      void qc.invalidateQueries();
    }
  }, [state, reset, qc]);
  const cancel = useAct(() => call(api.DELETE('/copilot/sign-in')));

  const panel = waiting && start.data && (
    <DeviceCode
      code={start.data.user_code}
      uri={start.data.verification_uri}
      done={state !== 'pending'}
      failed={status.data?.error}
      error={status.error ?? cancel.error}
      again={start.blocked ? undefined : () => start.mutate(undefined)}
      cancel={cancel.blocked ? undefined : () => cancel.mutate(undefined, { onSettled: () => reset() })}
    />
  );
  return { begin: () => start.mutate(undefined), blocked: start.blocked, error: start.error, panel };
}

/**
 * The code of a device sign-in, to enter on GitHub, while the node waits.
 * `again` and `cancel` are undefined while their call runs.
 */
function DeviceCode(p: {
  code: string;
  uri: string;
  done: boolean;
  failed?: string | null;
  error: unknown;
  again?: () => void;
  cancel?: () => void;
}) {
  return (
    <div className="form">
      <Field label="Enter this code on GitHub" hint="Ether waits until you approve it on GitHub.">
        <span className="copy-line" style={{ maxWidth: 420 }}>
          <span style={{ fontFamily: 'var(--mono, monospace)', fontSize: 16 }}>{p.code}</span>
          <button type="button" className="f-ib" aria-label="Copy the code" onClick={() => void navigator.clipboard?.writeText(p.code)}>
            <Copy />
          </button>
        </span>
      </Field>
      <a href={p.uri} target="_blank" rel="noreferrer">
        {p.uri}
        <span className="faint"> (opens in a new tab)</span>
      </a>
      <p className="muted" style={{ fontSize: 14 }} role="status" aria-live="polite">
        {p.done ? '' : 'Waiting for GitHub…'}
      </p>
      {p.done && p.failed && (
        <p className="err" role="alert">
          {p.failed}
        </p>
      )}
      <ErrorLine error={p.error} />
      <div className="acts">
        {p.done ? (
          <button type="button" className="f-btn" disabled={!p.again} onClick={p.again}>
            Try again
          </button>
        ) : (
          <button type="button" className="f-btn" disabled={!p.cancel} onClick={p.cancel}>
            Cancel
          </button>
        )}
      </div>
    </div>
  );
}

/**
 * A sign-in of the person to GitHub with a GitHub App of this Ether:
 * `begin(app)` starts it with the app of a connection (undefined: the first
 * one), `panel` shows the code. It makes the person's own Git connection.
 */
export function useGithubSignIn(onDone?: () => void) {
  const qc = useQueryClient();
  const start = useAct((app: string | undefined) => {
    qc.removeQueries({ queryKey: keys.githubSignIn });
    return call(api.POST('/git/sign-in', { body: { app } }));
  });
  const waiting = !!start.data;
  // The node polls GitHub; the page follows the node.
  const status = useQuery({
    queryKey: keys.githubSignIn,
    queryFn: () => call(api.GET('/git/sign-in')),
    enabled: waiting,
    refetchInterval: (q) => (q.state.data && q.state.data.state !== 'pending' ? false : 2000),
  });
  // An answer for an earlier try says nothing about this one.
  const now = status.data?.attempt === start.data?.attempt ? status.data : undefined;
  const state = waiting ? (now?.state ?? 'pending') : undefined;
  const { reset } = start;
  const done = useRef(onDone);
  done.current = onDone;
  useEffect(() => {
    if (state === 'signed_in') {
      reset();
      void qc.invalidateQueries();
      done.current?.();
    }
  }, [state, reset, qc]);
  const cancel = useAct(() => call(api.DELETE('/git/sign-in')));
  const panel = waiting && start.data && (
    <DeviceCode
      code={start.data.user_code}
      uri={start.data.verification_uri}
      done={state !== 'pending'}
      failed={now?.error}
      error={status.error ?? cancel.error}
      again={start.blocked ? undefined : () => start.mutate(start.variables)}
      cancel={cancel.blocked ? undefined : () => cancel.mutate(undefined, { onSettled: () => reset() })}
    />
  );
  return { begin: (app?: string) => start.mutate(app), blocked: start.blocked, error: start.error, panel };
}

/** "Sign in with GitHub": one button for each GitHub App of this Ether. */
export function GithubSignInButtons({ s, apps }: { s: ReturnType<typeof useGithubSignIn>; apps: { id: string; login: string }[] }) {
  return apps.map((a) => (
    <button key={a.id} type="button" className="f-btn" disabled={s.blocked} onClick={() => s.begin(a.id)}>
      Sign in with GitHub{apps.length > 1 ? ` (${a.login})` : ''}
    </button>
  ));
}

/** "Sign in with GitHub Copilot", then the device code while it waits. */
export function CopilotSignInButton({ note = 'Your Copilot plan, for your own threads only.' }: { note?: string }) {
  const s = useCopilotSignIn();
  if (s.panel) return s.panel;
  return (
    <div className="form" style={{ gap: 6 }}>
      <div className="acts" style={{ alignItems: 'center' }}>
        <button type="button" className="f-btn" disabled={s.blocked} onClick={s.begin}>
          Sign in with GitHub Copilot
        </button>
        <span className="faint" style={{ fontSize: 12 }}>
          {note}
        </span>
      </div>
      <ErrorLine error={s.error} />
    </div>
  );
}

/**
 * Connects a Git host with a token, or (owner) a GitHub App or, on Azure
 * DevOps, Microsoft Entra (POST /git): project runs act as their agent's
 * Agent ID, personal runs as the person. `personal`: a token for
 * the person's own threads only. Else an owner connects a shared one.
 * `first`: the setup list offers the GitHub App, and a link to the page of a token.
 * Ether makes the GitHub App itself; `paste`: the fields for an app that exists.
 */
export function GitForm({ onDone, personal: mine, first }: { onDone?: () => void; personal?: boolean; first?: boolean }) {
  const { me } = useCtx();
  const owner = me.person.owner && !mine;
  const [host, setHostOnly] = useState<GitHostName>('github');
  // The GitHub App is the main path (row 9, FirstRunSetup); a token is the other way.
  const [auth, setAuth] = useState<GitAuth>(defaultGitAuth(owner));
  const [token, setToken] = useState('');
  const [org, setOrg] = useState('');
  const personal = !!mine || !me.person.owner;
  const [paste, setPaste] = useState(false);
  const [appId, setAppId] = useState('');
  const [privateKey, setPrivateKey] = useState('');
  const [installation, setInstallation] = useState('');
  const [repo, setRepo] = useState('');
  const setHost = (h: GitHostName) => {
    setHostOnly(h);
    setAuth(defaultGitAuth(owner, h));
  };
  const app = host === 'github' && auth === 'app';
  const entra = host === 'azure_devops' && auth === 'entra';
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
          : entra
            ? { host, auth: 'entra', org: org.trim() || null }
            : { host, token, org: host === 'azure_devops' ? org.trim() : null, personal },
      }),
    ),
  );
  const ok = app
    ? appId.trim() && privateKey.trim() && (!installation.trim() || /^\d+$/.test(installation.trim()))
    : entra || (token.trim() && (host !== 'azure_devops' || org.trim()));
  const pick = (
    <>
      <div>
        <Seg
          value={host}
          options={[
            { value: 'github', label: 'GitHub' },
            { value: 'azure_devops', label: 'Azure DevOps' },
          ]}
          onChange={setHost}
          label="Git host"
        />
      </div>
      {owner && !(first && host === 'github') && (
        <div>
          <Seg value={auth} options={gitAuthOptions(host)} onChange={setAuth} label="How Ether signs in" />
        </div>
      )}
    </>
  );
  if (app && !paste) {
    return (
      <div className="form">
        {pick}
        <CreateGithubApp first={first}>
          <button type="button" className="f-btn" onClick={() => setPaste(true)}>
            I have an app already
          </button>
          {first && (
            <Link to="/setup/token" className="f-btn">
              Use a token instead
            </Link>
          )}
        </CreateGithubApp>
      </div>
    );
  }
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        add.mutate(undefined, { onSuccess: () => onDone?.() });
      }}
    >
      {pick}
      {host === 'azure_devops' && (
        <Field label={entra ? 'Organization URL (optional)' : 'Organization URL'} hint={entra ? "Else the deployment's setting." : undefined}>
          <input className="inp" value={org} onChange={(e) => setOrg(e.target.value)} placeholder="https://dev.azure.com/…" />
        </Field>
      )}
      {app ? (
        <>
          <div className="two">
            <Field label="App ID" hint="On the app's settings page in GitHub.">
              <input className="inp" value={appId} onChange={(e) => setAppId(e.target.value)} autoComplete="off" />
            </Field>
            <Field label="Installation ID (optional)" hint="Leave it and the repository empty to use every installation.">
              <input className="inp" value={installation} onChange={(e) => setInstallation(e.target.value)} inputMode="numeric" />
            </Field>
          </div>
          <Field label="Repository (optional)" hint="owner/name: only the installation on this repository.">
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
      ) : entra ? (
        <>
          <div className="note-box">
            <b>Who acts</b>
            A project run: its agent&apos;s Agent ID agent user (set on the agent&apos;s page) · a personal run: the person, with their own
            Microsoft account · each agent user needs Basic access and, on each repo, Contribute, Create branch, Contribute to pull requests
          </div>
          <p className="muted" style={{ fontSize: 13, lineHeight: '19px' }}>
            Ether keeps no secret: it gets a short-lived token from the deployment&apos;s identity, renews it before it expires and adds
            it on the Git route, never in a sandbox. Ether checks it now with your own Microsoft account.
          </p>
        </>
      ) : (
        <>
          <Field label="Personal access token">
            <input className="inp" type="password" value={token} onChange={(e) => setToken(e.target.value)} autoComplete="off" />
          </Field>
          <div className="note-box">
            <b>What the token needs</b>
            {tokenNeeds(host)}
          </div>
          <p className="muted" style={{ fontSize: 13, lineHeight: '19px' }}>
            Ether uses the token as you, checks it first, keeps it as a secret and never puts it in a sandbox. A token stays valid until
            it expires or you revoke it.
          </p>
          {personal && <p className="s-note">For your own threads only, never for agents.</p>}
        </>
      )}
      <ErrorLine error={add.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={!ok || add.blocked}>
          {add.isPending ? 'Checking…' : first && app ? 'Connect with the GitHub App' : 'Check and save'}
        </button>
        {app && (
          <button type="button" className="f-btn" onClick={() => setPaste(false)}>
            Back
          </button>
        )}
      </div>
    </form>
  );
}

/** What a personal access token for a Git host needs. */
export function tokenNeeds(host: GitHostName): string {
  return host === 'github'
    ? 'Fine-grained token · only the repos Ether may use · Contents, Pull requests, Checks: read and write'
    : 'Code: read and write · Pull requests: read and write · Build: read';
}

function shortName(repo: string): string {
  const n = repo.split('/').pop() ?? repo;
  return n.replace(/[-_]+/g, ' ').replace(/^\w/, (c) => c.toUpperCase());
}

/** Makes a project from one or more repos (POST /projects). */
export function ProjectForm({ onDone }: { onDone?: (p: Project) => void }) {
  const { me } = useCtx();
  const team = me.deployment.mode === 'team';
  const git = useGit();
  const agents = useAgents();
  const conns = ownGit(git.data ?? [], me.person);
  const [repos, setRepos] = useState<FormRepo[]>([]);
  const first = repos[0] ? shortName(repos[0].name) : '';
  const [name, setName] = useState('');
  const [key, setKey] = useState('');
  const [agent, setAgent] = useState('');

  const add = useAct(async () => {
    const agentId = agent || (team ? agents.data?.[0]?.id : undefined) || null;
    return addProject(
      api,
      {
        name: name.trim() || first,
        key: key.trim() || null,
        repos,
        agent: agentId,
      },
      // The agent may work on the new project.
      agents.data?.find((x) => x.id === agentId),
    );
  });

  if (conns.length === 0) return <p className="muted">Connect your Git account first: Settings, My accounts or Shared Git.</p>;

  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        add.mutate(undefined, { onSuccess: (p) => onDone?.(p) });
      }}
    >
      <RepoList value={repos} onChange={setRepos} />
      <div className="two">
        <Field label="Name">
          <input className="inp" value={name} onChange={(e) => setName(e.target.value)} placeholder={first} />
        </Field>
        <Field label="Key" hint="Work item keys start with it, for example BIL-12.">
          <input className="inp mono" value={key} onChange={(e) => setKey(e.target.value)} maxLength={6} />
        </Field>
      </div>
      {(team || (agents.data?.length ?? 0) > 0) && (
        <Field label="Acts as" hint={team ? 'In a team, a project acts as an agent.' : 'It acts as you unless you choose an agent.'}>
          <Picker
            label="Acts as"
            value={agent}
            onChange={setAgent}
            options={[
              ...(team ? [] : [{ value: '', label: `You (${me.person.name})` }]),
              ...(agents.data ?? []).map((a) => ({ value: a.id, label: a.name, group: 'Agents' })),
            ]}
          />
        </Field>
      )}
      <ErrorLine error={add.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={repos.length === 0 || listProblem(repos) != null || add.blocked || (team && !agents.data?.length)}>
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

  const save = useEdit(
    agent?.version,
    (version) => {
      const cents = Math.round(parseFloat(budget || '0') * 100);
      if (agent) {
        return call(
          api.PATCH('/agents/{id}', {
            params: { path: { id: agent.id } },
            body: { persona, backend: be?.id ?? null, model: model || null, budget_cents: cents, projects: chosen, version },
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
    },
    (a) => onDone?.(a),
  );
  const projectNames = (ids: string[]) =>
    projects
      .filter((p) => ids.includes(p.id))
      .map((p) => p.name)
      .join(', ');
  const money = (c: Record<string, unknown>) => String(Number(c.budget_cents ?? 0) / 100);
  const fields = [
    { label: 'Model backend', mine: be?.name ?? '', of: (c: Record<string, unknown>) => usable.find((b) => b.id === c.backend)?.name ?? '' },
    { label: 'Model', mine: model, of: text('model') },
    { label: 'Budget per month ($)', mine: budget, of: money },
    { label: 'Instructions', mine: persona, of: text('persona') },
    { label: 'Projects', mine: projectNames(chosen), of: (c: Record<string, unknown>) => projectNames((c.projects as string[] | undefined) ?? []) },
  ];
  const load = (c: Record<string, unknown>) => {
    setBackend(text('backend')(c));
    setModel(text('model')(c));
    setBudget(money(c));
    setPersona(text('persona')(c));
    setChosen((c.projects as string[] | undefined) ?? []);
  };

  if (backends.data && usable.length === 0) {
    return <p className="muted">An agent needs a model with an API key or an endpoint. A personal login is only for its person.</p>;
  }

  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        save.save();
      }}
    >
      {!agent && (
        <Field label="Name">
          <input className="inp" value={name} onChange={(e) => setName(e.target.value)} autoFocus />
        </Field>
      )}
      <div className="two">
        <Field label="Model backend">
          <Picker
            label="Model backend"
            value={be?.id ?? ''}
            onChange={setBackend}
            options={usable.map((b) => ({ value: b.id, label: b.name }))}
          />
        </Field>
        <Field label="Model">
          <Picker
            label="Model"
            value={model || be?.default_model || ''}
            onChange={setModel}
            options={(be?.models ?? []).map((m) => ({
              value: m,
              label: m,
              hint: m === be?.default_model ? 'default' : undefined,
            }))}
          />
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
      <Changed edit={save} fields={fields} load={load} />
      <div className="acts">
        <button className="f-btn pri" disabled={(!agent && !name.trim()) || !be || save.blocked}>
          {agent ? 'Save' : 'Add the agent'}
        </button>
      </div>
    </form>
  );
}
