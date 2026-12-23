import { useState } from 'react';
import { useGit, useRepos } from '../api/hooks';
import { ownGit } from '../lib/picker';
import { hostLabel, listProblem, sameRepo, type FormRepo } from '../lib/repos';
import { useCtx } from '../shell/me';
import { ErrorLine, Field } from './bits';
import { Close } from './icons';

/**
 * The repositories of a project: the chosen ones with their base branch, and
 * the repositories of all Git connections to choose from. The owner in the
 * name says which connection a run uses.
 */
export function RepoList({ value, onChange }: { value: FormRepo[]; onChange: (v: FormRepo[]) => void }) {
  const { me } = useCtx();
  const git = useGit();
  const conns = ownGit(git.data ?? [], me.person);
  const repos = useRepos(conns);
  const [filter, setFilter] = useState('');
  const both = new Set(conns.map((c) => c.host)).size > 1;
  const list = repos.list.filter((r) => r.full_name.toLowerCase().includes(filter.toLowerCase()));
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
      {git.data && conns.length === 0 && <p className="muted">Connect your Git account to add a repository: Settings, My accounts or Shared Git.</p>}
      {conns.length > 0 && (
        <>
          <Field label={value.length === 0 ? 'Repositories' : 'Add a repository'}>
            <input className="inp" value={filter} onChange={(e) => setFilter(e.target.value)} placeholder="Filter the repos" />
          </Field>
          <div className="note-box" style={{ maxHeight: 220, overflowY: 'auto', padding: 4 }}>
            {repos.pending && <p style={{ padding: 8 }}>Loading the repos…</p>}
            {repos.errors.map(({ conn, error }) => (
              <div key={conn.id} style={{ padding: 8 }}>
                <p>{conn.login}:</p>
                <ErrorLine error={error} />
              </div>
            ))}
            {list.slice(0, 200).map((r) => {
              const is = (x: FormRepo) => sameRepo(x, { host: r.host, name: r.full_name });
              const on = value.some(is);
              return (
                <button
                  type="button"
                  key={`${r.host}:${r.full_name}`}
                  className={'file-row' + (on ? ' on' : '')}
                  aria-pressed={on}
                  onClick={() =>
                    onChange(
                      on
                        ? value.filter((x) => !is(x))
                        : [...value, { host: r.host, name: r.full_name, default_branch: r.default_branch || 'main' }],
                    )
                  }
                >
                  <span className="mono" style={{ flex: 1, fontSize: 12.5, color: 'var(--foreground)' }}>
                    {r.full_name}
                  </span>
                  <span className="faint" style={{ fontSize: 12 }}>
                    {both && `${hostLabel(r.host)} · `}
                    {r.private ? 'private' : 'public'} · {r.default_branch}
                  </span>
                </button>
              );
            })}
            {!repos.pending && list.length === 0 && repos.errors.length === 0 && <p style={{ padding: 8 }}>No repo matches.</p>}
          </div>
        </>
      )}
    </div>
  );
}
