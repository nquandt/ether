import { useState, type ReactNode } from 'react';
import { useNavigate, useSearch } from '@tanstack/react-router';
import { api, call } from '../api/client';
import { useAct, useGit } from '../api/hooks';
import { githubAppNote, notInstalled } from '../lib/githubApp';
import { ErrorLine, Field, Seg } from './bits';
import { Check, Close } from './icons';

/** Goes to GitHub with a form post: GitHub takes the manifest of a new app only that way. */
function postTo(action: string, manifest: string) {
  const form = document.createElement('form');
  form.method = 'post';
  form.action = action;
  const field = document.createElement('input');
  field.type = 'hidden';
  field.name = 'manifest';
  field.value = manifest;
  form.append(field);
  document.body.append(form);
  form.submit();
  form.remove();
}

/** Opens the page of GitHub that installs the app of a connection. */
export function useInstallApp(first = false) {
  return useAct(async (id: string) => {
    const page = await call(api.POST('/git/github-app/{id}/install', { params: { path: { id } }, body: { first_run: first } }));
    window.location.assign(page.url);
  });
}

/**
 * "Create the GitHub App": GitHub makes the app with the right permissions,
 * and Ether gets the key from GitHub. An app that Ether made and that is on no
 * account yet is offered first. `first`: from the setup list. `children`: the
 * other ways, next to the button.
 */
export function CreateGithubApp({ first, children }: { first?: boolean; children?: ReactNode }) {
  const [where, setWhere] = useState<'me' | 'org'>('me');
  const [org, setOrg] = useState('');
  const waiting = notInstalled(useGit().data ?? []);
  const install = useInstallApp(first);
  const create = useAct(async () => {
    const form = await call(api.POST('/git/github-app', { body: { org: where === 'org' ? org.trim() : null, first_run: !!first } }));
    postTo(form.action, form.manifest);
  });
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        create.mutate(undefined);
      }}
    >
      {first && waiting && (
        <div className="note-box">
          <b>{waiting.login} is not installed yet</b>
          Ether has this GitHub App. Install it on the repos that Ether may use.
          <div className="acts" style={{ marginTop: 10 }}>
            <button type="button" className="f-btn pri" disabled={install.blocked} onClick={() => install.mutate(waiting.id)}>
              Install on GitHub
            </button>
          </div>
          <ErrorLine error={install.error} />
        </div>
      )}
      <p className="muted" style={{ fontSize: 13, lineHeight: '19px' }}>
        {first && <b>Recommended. </b>}
        GitHub makes the app with the right permissions and gives its key to Ether. Then you choose the repos that Ether may use. You can
        change the repos at any time in GitHub.
      </p>
      <div>
        <Seg
          value={where}
          options={[
            { value: 'me', label: 'My account' },
            { value: 'org', label: 'An organization' },
          ]}
          onChange={setWhere}
          label="Who owns the app on GitHub"
        />
      </div>
      {where === 'org' && (
        <Field label="Organization" hint="Its name in the GitHub address. You must be an owner of it.">
          <input className="inp" value={org} onChange={(e) => setOrg(e.target.value)} placeholder="acme" autoComplete="off" spellCheck={false} />
        </Field>
      )}
      <div className="note-box">
        <b>What the app may do</b>
        Read and write: Contents, Pull requests · Read: Checks, Issues, Metadata · only on the repos that you choose
      </div>
      <ErrorLine error={create.error} />
      <div className="acts">
        <button className={first && waiting ? 'f-btn' : 'f-btn pri'} disabled={create.blocked || (where === 'org' && !org.trim())}>
          {create.isPending ? 'Opening GitHub…' : 'Create the GitHub App'}
        </button>
        {children}
      </div>
    </form>
  );
}

/** How "Create the GitHub App" ended: GitHub sent the browser back to this page. */
export function GithubAppNote() {
  const { github_app } = useSearch({ strict: false }) as { github_app?: string };
  const navigate = useNavigate();
  const note = githubAppNote(github_app);
  if (!note) return null;
  return (
    <div className={`banner ${note.ok ? '' : 'warn'} app-note`} role={note.ok ? 'status' : 'alert'}>
      {note.ok && <Check />}
      <span className="grow">
        <b>{note.title}</b> <span className="muted">{note.text}</span>
      </span>
      <button type="button" className="f-ib" aria-label="Close" onClick={() => void navigate({ to: '.', search: {}, replace: true })}>
        <Close size={14} />
      </button>
    </div>
  );
}
