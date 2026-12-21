import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { api, call } from '../api/client';
import { useAct, useBackends, useGit, useProjects, useRepos } from '../api/hooks';
import { letter } from '../lib/format';
import { useReach } from '../lib/reach';
import { spaceName, useCtx } from '../shell/me';
import { ErrorLine } from './bits';
import { ArrowUp, BranchIc, CubeIc } from './icons';

/**
 * A text field that sends on Enter and grows with its text. It is off while
 * no node answers, because nothing new can be saved; with `queues`, it stays
 * on, because what it sends waits in the browser.
 */
export function TextBox({
  value,
  onChange,
  onSend,
  placeholder,
  autoFocus,
  focusOn,
  queues,
}: {
  value: string;
  onChange: (v: string) => void;
  onSend: () => void;
  placeholder: string;
  autoFocus?: boolean;
  focusOn?: string;
  queues?: boolean;
}) {
  const ref = useRef<HTMLTextAreaElement>(null);
  const off = useReach() !== 'live' && !queues;
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${el.scrollHeight}px`;
  }, [value]);
  useEffect(() => {
    if (!focusOn) return;
    const f = () => ref.current?.focus();
    window.addEventListener(focusOn, f);
    return () => window.removeEventListener(focusOn, f);
  }, [focusOn]);
  return (
    <textarea
      ref={ref}
      rows={1}
      value={value}
      autoFocus={autoFocus}
      disabled={off}
      aria-label={placeholder}
      placeholder={off ? 'Changes are off while no node answers' : placeholder}
      onChange={(e) => onChange(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
          e.preventDefault();
          if (value.trim()) onSend();
        }
      }}
      style={{ flex: 1, width: '100%' }}
    />
  );
}

function Pill({ icon, children }: { icon: ReactNode; children: ReactNode }) {
  return (
    <span className="f-pill soft">
      {icon}
      {children}
    </span>
  );
}

const PERSONAL = '';

/** Starts a thread: where (a project or the person's space), repo, model. */
export function StartComposer({ project: fixed, placeholder }: { project?: string; placeholder?: string }) {
  const { me } = useCtx();
  const navigate = useNavigate();
  const projects = useProjects();
  const backends = useBackends();
  const git = useGit();
  const [text, setText] = useState('');
  const [scope, setScope] = useState(fixed ?? PERSONAL);
  const [repo, setRepo] = useState('');
  const [backend, setBackend] = useState('');
  const [model, setModel] = useState('');
  const conn = git.data?.find((c) => c.person === me.person.id) ?? git.data?.[0];
  const repos = useRepos(scope === PERSONAL ? conn?.id : undefined);
  const project = projects.data?.find((p) => p.id === scope);
  const mine = (backends.data ?? []).filter((b) => !b.person || b.person === me.person.id);
  const be = mine.find((b) => b.id === backend) ?? mine[0];

  const start = useAct(() =>
    call(
      api.POST('/threads', {
        body: {
          text: text.trim(),
          project: scope || null,
          repo: scope === PERSONAL ? repo || null : null,
          backend: scope === PERSONAL && be ? be.id : null,
          model: scope === PERSONAL && be ? model || be.default_model : null,
        },
      }),
    ),
  );

  const send = () =>
    start.mutate(undefined, {
      onSuccess: (v) => {
        setText('');
        void navigate({ to: '/threads/$space/$id', params: { space: v.thread.space, id: v.thread.id } });
      },
    });

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 8, width: '100%' }}>
      <div className="f-composer" style={{ minHeight: 120 }}>
        <TextBox
          value={text}
          onChange={setText}
          onSend={send}
          autoFocus
          focusOn="ether:compose"
          placeholder={placeholder ?? 'Describe the task, or ask a question'}
        />
        <div className="bar">
          {!fixed && (
            <Pill icon={<span className="l">{letter(project?.name ?? me.person.name)}</span>}>
              <select value={scope} onChange={(e) => setScope(e.target.value)} aria-label="Where">
                <option value={PERSONAL}>{spaceName(me.person.name)}</option>
                {(projects.data ?? []).map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
            </Pill>
          )}
          {scope === PERSONAL && conn && (
            <Pill icon={<BranchIc size={14} />}>
              <select value={repo} onChange={(e) => setRepo(e.target.value)} aria-label="Repository">
                <option value="">No repo</option>
                {(repos.data ?? []).map((r) => (
                  <option key={r.full_name} value={r.full_name}>
                    {r.full_name}
                  </option>
                ))}
              </select>
            </Pill>
          )}
          {project && (
            <Pill icon={<BranchIc size={14} />}>
              <span className="mono" style={{ fontSize: 12 }}>
                {project.repo}
              </span>
            </Pill>
          )}
          {scope === PERSONAL && be && (
            <Pill icon={<CubeIc size={14} />}>
              <select
                value={`${be.id}|${model || be.default_model}`}
                onChange={(e) => {
                  const [b, m] = e.target.value.split('|');
                  setBackend(b ?? '');
                  setModel(m ?? '');
                }}
                aria-label="Model"
              >
                {mine.flatMap((b) =>
                  b.models.map((m) => (
                    <option key={`${b.id}|${m}`} value={`${b.id}|${m}`}>
                      {mine.length > 1 ? `${m} · ${b.name}` : m}
                    </option>
                  )),
                )}
              </select>
            </Pill>
          )}
          <span className="grow" />
          <button className="send" disabled={!text.trim() || start.blocked} onClick={send} aria-label="Start">
            <ArrowUp />
          </button>
        </div>
      </div>
      <ErrorLine error={start.error} />
    </div>
  );
}
