import { useState } from 'react';
import type { PrivateFeed } from '../../api/client';
import { api, call } from '../../api/client';
import { useAct, usePrivateFeeds, useProjects } from '../../api/hooks';
import {
  AUTHS,
  FEED_KINDS,
  feedAddress,
  feedReaders,
  feedReady,
  GITHUB_TOKEN,
  splitAddress,
  startOf,
  type FeedForm,
  type FeedKind,
} from '../../lib/privateFeeds';
import { Confirm, ErrorLine, Field, Group, QueryState, Seg, useConfirm } from '../../ui/bits';
import { Card } from '../../ui/SettingsFrame';
import { AddButton, EmptyLine, EtherHead, ExpandRow } from './parts';

/** The private package feeds of this Ether. Only an owner has this page. */
export function PrivateFeedsPage() {
  const feeds = usePrivateFeeds();
  const [add, setAdd] = useState(false);
  return (
    <>
      <EtherHead title="Private packages">
        Runs read these feeds with a credential that never enters a sandbox. A repository needs only its normal .npmrc or nuget.config, with
        no token.
      </EtherHead>
      <Card
        title="Feeds"
        action={
          <AddButton open={add} onClick={() => setAdd(!add)}>
            Add
          </AddButton>
        }
      >
        {add && <NewFeed onDone={() => setAdd(false)} />}
        <QueryState q={feeds} what="the feeds" />
        {feeds.data?.map((f) => (
          <FeedRow key={f.id} f={f} />
        ))}
        {feeds.data?.length === 0 && !add && (
          <EmptyLine>
            Public packages work with no setting. Add a feed here for packages that need a sign-in, for example GitHub Packages.
          </EmptyLine>
        )}
      </Card>
    </>
  );
}

function FeedRow({ f }: { f: PrivateFeed }) {
  const projects = useProjects();
  const confirm = useConfirm();
  const [open, setOpen] = useState(false);
  const [edit, setEdit] = useState(false);
  const params = { path: { id: f.id } };
  const del = useAct(() => call(api.DELETE('/private-feeds/{id}', { params })));
  const check = useAct(() => call(api.POST('/private-feeds/{id}/check', { params })));
  const said = check.data;
  return (
    <ExpandRow title={f.name} detail={feedReaders(f, projects.data)} open={open} onToggle={() => setOpen(!open)}>
      <p className="s-note">
        Address: <b>{feedAddress(f)}</b>
      </p>
      <div className="acts">
        <button className="f-btn" aria-label={`Check ${f.name}`} disabled={check.blocked} onClick={() => check.mutate(undefined)}>
          {check.isPending ? 'Checking' : 'Check'}
        </button>
        <button className="f-btn" aria-label={`Change ${f.name}`} aria-expanded={edit} onClick={() => setEdit(!edit)}>
          {edit ? 'Cancel' : 'Change'}
        </button>
        <button className="f-btn danger" aria-label={`Remove ${f.name}`} disabled={del.blocked} onClick={() => confirm.ask('del')}>
          Remove
        </button>
      </div>
      <p role="status" className={said && said.result !== 'good' ? 'err' : 's-note'} hidden={!said}>
        {said?.text}
      </p>
      <Confirm
        open={confirm.is('del')}
        title={`Remove ${f.name}?`}
        effect="Runs can no longer get packages from it, also those that work now. Ether forgets the credential."
        action="Remove"
        busy={del.blocked}
        onConfirm={() => del.mutate(undefined, { onSettled: confirm.close })}
        onCancel={confirm.close}
      />
      <ErrorLine error={del.error ?? check.error} />
      {edit && <ChangeFeed f={f} onDone={() => setEdit(false)} />}
    </ExpandRow>
  );
}

function NewFeed({ onDone }: { onDone: () => void }) {
  const [kind, setKind] = useState<FeedKind>('github_npm');
  const [f, setF] = useState<FeedForm>({
    ...startOf('github_npm'),
    credential: '',
    ca: '',
    everywhere: false,
    projects: [],
  });
  const add = useAct(() => call(api.POST('/private-feeds', { body: f })));
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        add.mutate(undefined, { onSuccess: onDone });
      }}
    >
      <div>
        <Seg
          value={kind}
          options={FEED_KINDS}
          onChange={(k) => {
            setKind(k);
            setF({ ...f, ...startOf(k) });
          }}
          label="Kind of feed"
        />
      </div>
      {kind === 'other' && (
        <>
          <Field label="Name">
            <input className="inp" value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} />
          </Field>
          <Group label="Sign-in">
            <Seg value={f.auth} options={AUTHS} onChange={(auth) => setF({ ...f, auth, credential: '' })} label="Sign-in" />
          </Group>
        </>
      )}
      <Fields f={f} set={setF} github={kind !== 'other'} />
      <ErrorLine error={add.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={!feedReady(f) || add.blocked}>
          Add the feed
        </button>
      </div>
    </form>
  );
}

function ChangeFeed({ f: old, onDone }: { f: PrivateFeed; onDone: () => void }) {
  const [f, setF] = useState<FeedForm>({
    name: old.name,
    host: old.host,
    path: old.path ?? '',
    auth: old.auth,
    user: old.user ?? '',
    credential: '',
    ca: old.ca ?? '',
    everywhere: old.everywhere ?? false,
    projects: old.projects ?? [],
  });
  const save = useAct(() => {
    const { name, path, user, credential, ca, everywhere, projects } = f;
    const body = {
      name,
      path,
      user: old.auth === 'basic' ? user : null,
      credential: credential.trim() || null,
      ca,
      everywhere,
      projects,
    };
    return call(
      api.PATCH('/private-feeds/{id}', {
        params: { path: { id: old.id } },
        body,
      }),
    );
  });
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate(undefined, { onSuccess: onDone });
      }}
    >
      <Field label="Name">
        <input className="inp" value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} />
      </Field>
      <Fields f={f} set={setF} github={old.host.endsWith('.pkg.github.com')} edit />
      <ErrorLine error={save.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={!feedReady(f, true) || save.blocked}>
          Save
        </button>
      </div>
    </form>
  );
}

function Fields({ f, set, github, edit }: { f: FeedForm; set: (f: FeedForm) => void; github: boolean; edit?: boolean }) {
  const projects = useProjects();
  const live = (projects.data ?? []).filter((p) => !p.archived);
  const secret = f.auth === 'basic' && !github ? 'Password or token' : 'Token';
  return (
    <>
      {!github && !edit && (
        <Field label="Address" hint="Paste the address from .npmrc or nuget.config. The feed must use HTTPS.">
          <input
            className="inp"
            value={f.host + f.path}
            placeholder="https://packages.example.com/npm"
            onChange={(e) => set({ ...f, host: e.target.value, path: '' })}
            onBlur={() => set({ ...f, ...splitAddress(f.host + f.path) })}
          />
        </Field>
      )}
      {!github && edit && (
        <Field label={`Path on ${f.host} (optional)`} hint="Runs read only the packages under this path.">
          <input className="inp" value={f.path} placeholder="/npm" onChange={(e) => set({ ...f, path: e.target.value })} />
        </Field>
      )}
      {f.auth === 'basic' && (
        <Field label={github ? 'GitHub user of the token' : 'User name'}>
          <input className="inp" autoComplete="off" value={f.user} onChange={(e) => set({ ...f, user: e.target.value })} />
        </Field>
      )}
      {f.auth !== 'none' && (
        <Field
          label={edit ? `New ${secret.toLowerCase()} (optional)` : secret}
          hint={github ? GITHUB_TOKEN : 'Use one that can only read packages.'}
        >
          <input
            className="inp"
            type="password"
            autoComplete="new-password"
            value={f.credential}
            onChange={(e) => set({ ...f, credential: e.target.value })}
          />
        </Field>
      )}
      {!github && (
        <Field label="Certificate authority (optional)" hint="Only if your company signs the certificate of the feed itself. In PEM form.">
          <textarea
            className="inp"
            rows={3}
            value={f.ca}
            placeholder="-----BEGIN CERTIFICATE-----"
            onChange={(e) => set({ ...f, ca: e.target.value })}
          />
        </Field>
      )}
      <Group label="Who can read it" hint="Everyone who can start a run there can read these packages.">
        <Seg
          value={f.everywhere ? 'all' : 'some'}
          options={[
            { value: 'some', label: 'Chosen projects' },
            { value: 'all', label: 'Every run' },
          ]}
          onChange={(v) => set({ ...f, everywhere: v === 'all' })}
          label="Who can read it"
        />
        {!f.everywhere && (
          <div
            style={{
              display: 'flex',
              flexDirection: 'column',
              gap: 6,
              marginTop: 8,
            }}
          >
            {live.map((p) => (
              <label key={p.id} className="check">
                <input
                  type="checkbox"
                  checked={f.projects.includes(p.id)}
                  onChange={(e) =>
                    set({
                      ...f,
                      projects: e.target.checked ? [...f.projects, p.id] : f.projects.filter((x) => x !== p.id),
                    })
                  }
                />
                {p.name}
              </label>
            ))}
            {projects.data && live.length === 0 && <span className="muted">There is no project yet.</span>}
          </div>
        )}
      </Group>
    </>
  );
}
