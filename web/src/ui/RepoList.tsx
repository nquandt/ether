import { useState } from 'react';
import { useGit, useRepos } from '../api/hooks';
import { ownGit } from '../lib/picker';
import { listProblem, type FormRepo } from '../lib/repos';
import { useCtx } from '../shell/me';
import { ErrorLine, Field } from './bits';
import { Close } from './icons';
import { Picker } from './Picker';

/**
 * The repositories of a project: the chosen ones with their base branch, and
 * the repositories of a Git connection to choose from.
 */
export function RepoList({ value, onChange }: { value: FormRepo[]; onChange: (v: FormRepo[]) => void }) {
  const { me } = useCtx();
  const git = useGit();
  const conns = ownGit(git.data ?? [], me.person);
  const [conn, setConn] = useState('');
  const current = conns.find((c) => c.id === conn) ?? conns[0];
  const repos = useRepos(current?.id);
  const [filter, setFilter] = useState('');
  const host = current?.host ?? 'github';
  const is = (a: FormRepo, h: string, name: string) => a.host === h && a.name.toLowerCase() === name.toLowerCase();
  const list = (repos.data ?? []).filter((r) => r.full_name.toLowerCase().includes(filter.toLowerCase()));
  const problem = listProblem(value);

  return (
    <div className="form" role="group" aria-label="Repositories">
      {value.length > 0 && (
        <ul style={{ display: 'flex', flexDirection: 'column', gap: 6, listStyle: 'none', margin: 0, padding: 0 }}>
          {value.map((r) => (
            <li key={`${r.host}:${r.name}`} style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
              <span className="mono" style={{ flex: 1, minWidth: 0, fontSize: 12.5, overflowWrap: 'anywhere' }}>
                {r.name}
              </span>
              <input
                className="inp mono"
                style={{ width: 140, flex: 'none' }}
                aria-label={`Base branch of ${r.name}`}
                title="Base branch"
                value={r.default_branch}
                onChange={(e) => onChange(value.map((x) => (x === r ? { ...r, default_branch: e.target.value } : x)))}
              />
              <button type="button" className="f-ib" aria-label={`Remove ${r.name}`} onClick={() => onChange(value.filter((x) => x !== r))}>
                <Close size={14} />
              </button>
            </li>
          ))}
        </ul>
      )}
      {problem && (
        <p className="err" role="alert">
          {problem}
        </p>
      )}
      {conns.length > 1 && (
        <Field label="Connection">
          <Picker
            label="Connection"
            value={current?.id ?? ''}
            onChange={setConn}
            options={conns.map((c) => ({
              value: c.id,
              label: c.login,
              hint: c.host === 'github' ? 'GitHub' : 'Azure DevOps',
            }))}
          />
        </Field>
      )}
      {git.data && !current && <p className="muted">Connect your Git account to add a repository: Settings, Git.</p>}
      {current && (
        <>
          <Field label={value.length === 0 ? 'Repositories' : 'Add a repository'}>
            <input className="inp" value={filter} onChange={(e) => setFilter(e.target.value)} placeholder="Filter the repos" />
          </Field>
          <div className="note-box" style={{ maxHeight: 220, overflowY: 'auto', padding: 4 }}>
            {repos.isPending && <p style={{ padding: 8 }}>Loading the repos…</p>}
            <ErrorLine error={repos.error} />
            {list.slice(0, 200).map((r) => {
              const on = value.some((x) => is(x, host, r.full_name));
              return (
                <button
                  type="button"
                  key={r.full_name}
                  className={'file-row' + (on ? ' on' : '')}
                  aria-pressed={on}
                  onClick={() =>
                    onChange(
                      on
                        ? value.filter((x) => !is(x, host, r.full_name))
                        : [...value, { host, name: r.full_name, default_branch: r.default_branch || 'main' }],
                    )
                  }
                >
                  <span className="mono" style={{ flex: 1, fontSize: 12.5, color: 'var(--foreground)' }}>
                    {r.full_name}
                  </span>
                  <span className="faint" style={{ fontSize: 12 }}>
                    {r.private ? 'private' : 'public'} · {r.default_branch}
                  </span>
                </button>
              );
            })}
            {repos.data && list.length === 0 && <p style={{ padding: 8 }}>No repo matches.</p>}
          </div>
        </>
      )}
    </div>
  );
}
