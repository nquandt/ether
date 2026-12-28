import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Link, useNavigate } from '@tanstack/react-router';
import { api, call, isOffline } from '../api/client';
import { useAgents, useBackends, useComputers, useGit, useProjects, useRepos, useStart } from '../api/hooks';
import { folderOptions, placeOptions, placeProblem, SANDBOX, startIds, startThere, typedFolders } from '../lib/computers';
import { letter } from '../lib/format';
import { agentOptions, projectForAgent } from '../lib/agents';
import { modelOptions, ownGit, ownModels } from '../lib/picker';
import { newCid } from '../lib/outbox';
import { allRepos, listProblem, ownerOf, reposText, sameRepo } from '../lib/repos';
import { useReach } from '../lib/reach';
import { useTyping } from '../lib/typing';
import { spaceName, useCtx } from '../shell/me';
import { ErrorLine } from './bits';
import { finishFirst, MicButton, MicLine, useDictate } from './dictate';
import { AgentIc, ArrowUp, BranchIc, Close, CubeIc, FolderIc, NodeIc, Plus } from './icons';
import { Picker } from './Picker';

/**
 * A text field that sends on Enter and grows with its text. It is off while
 * no node answers, because nothing new can be saved; with `queues`, it stays
 * on, because what it sends waits in the browser. With a speech engine it
 * has a microphone (see dictate.tsx); wrap `onSend` in `finishFirst`.
 * `bar` is the row under the text: it puts the microphone next to its send
 * button. Without it, the microphone is next to the text.
 */
export function TextBox({
  value,
  onChange,
  onSend,
  placeholder,
  autoFocus,
  focusOn,
  queues,
  bar,
}: {
  value: string;
  onChange: (v: string) => void;
  onSend: () => void;
  placeholder: string;
  autoFocus?: boolean;
  focusOn?: string;
  queues?: boolean;
  bar?: (mic: ReactNode) => ReactNode;
}) {
  const ref = useRef<HTMLTextAreaElement>(null);
  const off = useReach() !== 'live' && !queues;
  const mic = useDictate(value, onChange, ref);
  const { show } = mic;
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${el.scrollHeight}px`;
    show(el);
  }, [value, show]);
  useEffect(() => {
    if (!focusOn) return;
    const f = () => ref.current?.focus();
    window.addEventListener(focusOn, f);
    return () => window.removeEventListener(focusOn, f);
  }, [focusOn]);
  const button = <MicButton d={mic} disabled={off} />;
  const box = (
    <div className="tb">
      <textarea
        ref={ref}
        rows={1}
        value={value}
        autoFocus={autoFocus}
        disabled={off}
        aria-label={placeholder}
        placeholder={off ? 'Changes are off while Ether does not answer' : placeholder}
        onChange={(e) => onChange(e.target.value)}
        onSelect={mic.touched}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            if (value.trim()) onSend();
          }
        }}
        style={{ flex: 1, width: '100%' }}
      />
      {!bar && button}
      <MicLine d={mic} />
    </div>
  );
  if (!bar) return box;
  return (
    <>
      {box}
      {bar(button)}
    </>
  );
}

/** The person's own space, as the place of a new thread. */
export const PERSONAL = '';

/**
 * Starts a thread: where (a project or the person's space), repo, model. In
 * the person's space the agent can also work on a computer of theirs.
 * `docked` is the phone's one-line field at the bottom of Threads home
 * (StartPhone board): + shows the pickers above it.
 */
export function StartComposer({
  project: fixed,
  placeholder,
  docked,
  agent: asked,
  first = '',
}: {
  /** The text that it starts with. */
  first?: string;
  project?: string;
  placeholder?: string;
  docked?: boolean;
  /** "Ask <agent>": the new thread is for this agent, in a project that it may work in. */
  agent?: string;
}) {
  const { me } = useCtx();
  const navigate = useNavigate();
  const projects = useProjects();
  const backends = useBackends();
  const git = useGit();
  const [text, setText] = useState(first);
  const agents = useAgents();
  const [where, setWhere] = useState<string | null>(null);
  const askedAgent = agents.data?.find((a) => a.id === asked);
  const scope = where ?? fixed ?? (askedAgent && projectForAgent(askedAgent, projects.data)?.id) ?? PERSONAL;
  const setScope = (v: string) => {
    setWhere(v);
    setAgent('');
  };
  const [agent, setAgent] = useState(asked ?? '');
  const [picked, setPicked] = useState<{ host: 'github' | 'azure_devops'; name: string }[]>([]);
  const [backend, setBackend] = useState('');
  const [model, setModel] = useState('');
  const conns = ownGit(git.data ?? [], me.person);
  const repos = useRepos(scope === PERSONAL ? conns : []);
  const project = projects.data?.find((p) => p.id === scope);
  const crew = project ? agentOptions(project, agents.data ?? [], me.person.id) : [];
  // '' is the choice of the project.
  const chosen = crew.find((o) => o.value === agent)?.value ?? '';
  const asks =
    askedAgent && project && (chosen === asked || (!chosen && project.acts_as.kind === 'agent' && project.acts_as.agent === asked))
      ? `Ask ${askedAgent.name}`
      : undefined;
  const mine = ownModels(backends.data ?? [], me.person.id, me.deployment.mode === 'team');
  const noModel = scope === PERSONAL && !!backends.data && mine.length === 0;
  const be = mine.find((b) => b.id === backend) ?? mine[0];

  const computers = useComputers(me.person.space).data ?? [];
  const [computer, setComputer] = useState(SANDBOX);
  const [folder, setFolder] = useState('');
  const there = scope === PERSONAL ? computer : SANDBOX;
  const machine = computers.find((c) => c.id === there);
  // A path below a permitted folder can be one that the list does not have.
  const free = (machine?.below ?? []).length > 0 && folder;
  const dir = free || (machine?.folders.find((f) => f === folder) ?? machine?.folders[0] ?? '');
  const [ids] = useState(() => startIds(newCid));

  const problem = scope !== PERSONAL ? null : there ? placeProblem(computers, there, dir) : listProblem(picked);

  // The text that the field started with is not typed.
  const place = { project: scope || null, agent: chosen || null, repos: scope === PERSONAL ? picked : [] };
  // It gets a sandbox ready.
  useTyping(text === first ? '' : text, noModel || problem != null || there ? null : place);

  const start = useStart(async () => {
    const what = {
      text: text.trim(),
      backend: scope === PERSONAL && be ? be.id : null,
      model: scope === PERSONAL && be ? model || be.default_model : null,
    };
    if (!there) {
      const view = await call(api.POST('/threads', { body: { ...what, ...place } }));
      return { ...view.thread, view };
    }
    const space = me.person.space;
    const body = { ...what, folder: dir };
    const id = ids.of(JSON.stringify([there, body]));
    const path = { space, id: there };
    try {
      const thread = await startThere(
        () => call(api.POST('/s/{space}/computers/{id}/starts', { params: { path }, body: { ...body, id } })),
        () => call(api.GET('/s/{space}/computers/{id}/starts/{start}', { params: { path: { ...path, start: id } } })),
      );
      ids.done();
      return { space, id: thread, view: undefined };
    } catch (e) {
      if (!isOffline(e)) ids.done();
      throw e;
    }
  }, (t) => t.view);

  // "Ask <agent>" shows whom and where, also on the phone.
  const [opts, setOpts] = useState(asked !== undefined);
  const send = finishFirst(() =>
    start.mutate(undefined, {
      onSuccess: (t) => {
        setText('');
        void navigate({ to: '/threads/$space/$id', params: { space: t.space, id: t.id } });
      },
    }),
  );

  const pills = (
    <>
      {fixed === undefined && (
        <Picker
          variant="pill"
          label="Where"
          icon={<span className="l">{letter(project?.name ?? me.person.name)}</span>}
          value={scope}
          onChange={setScope}
          options={[
            { value: PERSONAL, label: spaceName(me.person.name) },
            ...(projects.data ?? []).filter((p) => p.archived == null).map((p) => ({ value: p.id, label: p.name, group: 'Projects', hint: reposText(p.repos) })),
          ]}
        />
      )}
      {crew.length > 0 && (
        <Picker variant="pill" label="Agent" icon={<AgentIc size={14} />} value={chosen} onChange={setAgent} options={crew} />
      )}
      {scope === PERSONAL && (computers.length > 0 || there) && (
        <Picker
          variant="pill"
          label="Works on"
          icon={<NodeIc size={14} />}
          value={there}
          onChange={(c) => {
            setComputer(c);
            setFolder('');
          }}
          options={placeOptions(computers, there)}
        />
      )}
      {machine && (
        <Picker
          variant="pill"
          label="Folder"
          icon={<FolderIc size={14} />}
          value={dir}
          onChange={setFolder}
          options={folderOptions(machine, dir)}
          typed={machine.below?.length ? (text) => typedFolders(machine, text) : undefined}
          none="Choose a folder"
        />
      )}
      {scope === PERSONAL &&
        !there &&
        picked.map((r) => (
          <span key={`${r.host}:${r.name}`} className="f-pill soft">
            <BranchIc size={14} />
            <span className="mono" style={{ fontSize: 12 }}>
              {r.name}
            </span>
            <button type="button" aria-label={`Remove ${r.name}`} style={{ cursor: 'pointer' }} onClick={() => setPicked(picked.filter((x) => x !== r))}>
              <Close size={12} />
            </button>
          </span>
        ))}
      {scope === PERSONAL && !there && conns.length > 0 && (
        <Picker
          variant="pill"
          label={picked.length === 0 ? 'Repository' : 'Add a repository'}
          icon={<BranchIc size={14} />}
          mono
          value=""
          onChange={(v) => {
            const r = repos.list.find((x) => `${x.host}:${x.full_name}` === v);
            if (r) setPicked([...picked, { host: r.host, name: r.full_name }]);
          }}
          options={[
            { value: '', label: picked.length === 0 ? 'No repo' : 'Add a repo' },
            ...repos.list.filter((r) => !picked.some((p) => sameRepo(p, { host: r.host, name: r.full_name }))).map((r) => ({
              value: `${r.host}:${r.full_name}`,
              label: r.full_name,
              group: ownerOf(r.full_name),
              hint: r.private ? 'private' : undefined,
            })),
          ]}
        />
      )}
      {project && (
        <span className="f-pill soft" title={allRepos(project.repos)}>
          <BranchIc size={14} />
          <span className="mono" style={{ fontSize: 12 }}>
            {reposText(project.repos)}
          </span>
        </span>
      )}
      {scope === PERSONAL && be && (
        <Picker
          variant="pill"
          label="Model"
          icon={<CubeIc size={14} />}
          value={`${be.id}|${model || be.default_model}`}
          onChange={(v) => {
            const [b, m] = v.split('|');
            setBackend(b ?? '');
            setModel(m ?? '');
          }}
          options={modelOptions(mine)}
        />
      )}
    </>
  );

  const starting = start.isPending && machine && (
    <p className="s-note" role="status">
      {machine.name} starts the agent…
    </p>
  );

  if (docked) {
    return (
      <div className="c-comp dock">
        {opts && (
          <div className="dock-opts" role="group" aria-label="Where and with what">
            {pills}
          </div>
        )}
        <div className="c-field">
          <button
            type="button"
            className="c-round more"
            aria-label={opts ? 'Hide the options' : 'Options: where, repo, model'}
            aria-expanded={opts}
            onClick={() => setOpts(!opts)}
          >
            {opts ? <Close /> : <Plus />}
          </button>
          <TextBox
            value={text}
            onChange={setText}
            onSend={send}
            focusOn="ether:compose"
            placeholder={placeholder ?? asks ?? 'Start a task or ask'}
          />
          <button className="c-round send" disabled={!text.trim() || start.blocked || noModel || problem != null} onClick={send} aria-label="Start">
            <ArrowUp />
          </button>
        </div>
        {noModel && <NoOwnModel />}
        {starting}
        <ErrorLine error={problem ?? start.error} />
      </div>
    );
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 8, width: '100%' }}>
      <div className="f-composer" style={{ minHeight: 120 }}>
        <TextBox
          value={text}
          onChange={setText}
          onSend={send}
          autoFocus
          focusOn="ether:compose"
          placeholder={placeholder ?? asks ?? 'Describe a task or ask a question'}
          bar={(mic) => (
            <div className="bar">
              {pills}
              <span className="bar-end">
                {mic}
                <button className="send" disabled={!text.trim() || start.blocked || noModel || problem != null} onClick={send} aria-label="Start">
                  <ArrowUp />
                </button>
              </span>
            </div>
          )}
        />
      </div>
      {noModel && <NoOwnModel />}
      {starting}
      <ErrorLine error={problem ?? start.error} />
    </div>
  );
}

/** Why your own chat cannot start yet: it has no model of your own. */
export function NoOwnModel() {
  return (
    <p className="s-note">
      Your own chats use a model of your own, not the agents' shared models. <Link to="/settings/$page" params={{ page: 'my-models' }}>Add one in Settings</Link>.
    </p>
  );
}
