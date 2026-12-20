import { useState, type ReactNode } from 'react';
import type { Mode } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useBackends, useGit, useOidc, usePeople, useVersion } from '../api/hooks';
import { ago, initials, useIsPhone } from '../lib/format';
import { useCtx } from '../shell/me';
import { PhoneTop, useSignOut } from '../shell/Shell';
import { oidcStart } from './SignIn';
import { ErrorLine, Field, Seg } from '../ui/bits';
import { CopilotLogin, GitForm, kindName, ModelForm } from '../ui/forms';
import { Copy, Plus } from '../ui/icons';

function Section({ title, action, children }: { title: string; action?: ReactNode; children: ReactNode }) {
  return (
    <section style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
        <h2 style={{ fontSize: 16, fontWeight: 600, flex: 1 }}>{title}</h2>
        {action}
      </div>
      {children}
    </section>
  );
}

export function SettingsPage() {
  const { me } = useCtx();
  const phone = useIsPhone();
  const owner = me.person.owner;
  const backends = useBackends();
  const git = useGit();
  const people = usePeople();
  const version = useVersion();
  const signOut = useSignOut();
  const [addModel, setAddModel] = useState(false);
  const [addGit, setAddGit] = useState(false);
  const delBackend = useAct((id: string) => call(api.DELETE('/backends/{id}', { params: { path: { id } } })));
  const delGit = useAct((id: string) => call(api.DELETE('/git/{id}', { params: { path: { id } } })));

  const body = (
    <div className="page" style={{ padding: phone ? '8px 16px 32px' : '32px 24px 48px', gap: 36 }}>
      <Section
        title="Models"
        action={
          <button className="f-btn" onClick={() => setAddModel(!addModel)}>
            <Plus />
            Add
          </button>
        }
      >
        {addModel && <ModelForm onDone={() => setAddModel(false)} />}
        {(backends.data ?? []).map((b) => (
          <div key={b.id} className="list-row" style={{ margin: 0, width: '100%' }}>
            <span className="t">{b.name}</span>
            <span className="d">
              {kindName(b.kind)} · {b.models.join(', ')}
              {b.account ? ` · ${b.account}` : ''}
              {b.person ? ' · only for its person' : ''}
            </span>
            {(owner || b.person === me.person.id) && (
              <button className="f-btn danger" disabled={delBackend.isPending} onClick={() => delBackend.mutate(b.id)}>
                Remove
              </button>
            )}
          </div>
        ))}
        <ErrorLine error={delBackend.error} />
        <CopilotLogin />
      </Section>

      <Section
        title="Git"
        action={
          <button className="f-btn" onClick={() => setAddGit(!addGit)}>
            <Plus />
            Connect
          </button>
        }
      >
        {addGit && <GitForm onDone={() => setAddGit(false)} />}
        {(git.data ?? []).map((g) => (
          <div key={g.id} className="list-row" style={{ margin: 0, width: '100%' }}>
            <span className="t">{g.login}</span>
            <span className="d">
              {g.host === 'github' ? 'GitHub' : 'Azure DevOps'}
              {g.org ? ` · ${g.org}` : ''} · {g.auth === 'pat' ? 'token' : 'app'}
              {g.person ? ' · only for its person' : ''}
            </span>
            {(owner || g.person === me.person.id) && (
              <button className="f-btn danger" disabled={delGit.isPending} onClick={() => delGit.mutate(g.id)}>
                Remove
              </button>
            )}
          </div>
        ))}
        <ErrorLine error={delGit.error} />
      </Section>

      <Section title="People" action={owner ? <InviteButton /> : undefined}>
        {(people.data ?? []).map((x) => (
          <div key={x.id} className="list-row" style={{ margin: 0, width: '100%' }}>
            <span className="f-av" style={{ width: 26, height: 26, borderRadius: 13, fontSize: 10 }}>
              {initials(x.name)}
            </span>
            <span className="t">{x.name}</span>
            <span className="d">
              {x.owner ? 'owner' : 'member'}
              {x.id === me.person.id ? ' · you' : ''}
            </span>
            <span className="w">{ago(x.created)}</span>
          </div>
        ))}
      </Section>

      <SignInSection />

      {owner && <DeploymentSection />}

      <Section title="This browser">
        <div className="f-kv">
          <span>Signed in as</span>
          <span>{me.person.name}</span>
          {version.data && (
            <>
              <span>Node</span>
              <span>
                {version.data.node_name} · Ether {version.data.version}
              </span>
            </>
          )}
        </div>
        <div className="acts">
          <button className="f-btn danger" onClick={() => void signOut()}>
            Sign out
          </button>
        </div>
      </Section>
    </div>
  );

  if (phone) {
    return (
      <>
        <PhoneTop />
        <h1 className="c-title" style={{ padding: '4px 16px 0' }}>
          Settings
        </h1>
        <div className="scroll">{body}</div>
      </>
    );
  }
  return (
    <div className="f-col">
      <div className="f-head">
        <b>Settings</b>
      </div>
      <div className="scroll" style={{ display: 'flex', justifyContent: 'center' }}>
        {body}
      </div>
    </div>
  );
}

function InviteButton() {
  const invite = useAct(() => call(api.POST('/invites')));
  const link = invite.data ? new URL(invite.data.link, window.location.origin).toString() : '';
  return (
    <span style={{ display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: 6 }}>
      <button className="f-btn" disabled={invite.isPending} onClick={() => invite.mutate(undefined)}>
        <Plus />
        Invite
      </button>
      {invite.data && (
        <span className="copy-line" style={{ maxWidth: 420 }}>
          <span>
            {invite.data.code} · {link}
          </span>
          <button className="f-ib" aria-label="Copy" onClick={() => void navigator.clipboard?.writeText(link)}>
            <Copy />
          </button>
        </span>
      )}
      {invite.data && <span className="faint" style={{ fontSize: 12 }}>Works one time, for 10 minutes.</span>}
      <ErrorLine error={invite.error} />
    </span>
  );
}

function DeploymentSection() {
  const { me } = useCtx();
  const [name, setName] = useState(me.deployment.name);
  const save = useAct((body: { name?: string; mode?: Mode; checklist_done?: boolean }) => call(api.PATCH('/deployment', { body })));
  return (
    <Section title="This Ether">
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          save.mutate({ name: name.trim() });
        }}
      >
        <Field label="Name">
          <div className="acts" style={{ flexWrap: 'nowrap' }}>
            <input className="inp" value={name} onChange={(e) => setName(e.target.value)} />
            <button className="f-btn" disabled={save.isPending || !name.trim() || name === me.deployment.name}>
              Save
            </button>
          </div>
        </Field>
        <Field label="Who it is for" hint="Sets who new projects act as. Projects keep their own setting.">
          <span>
            <Seg
              value={me.deployment.mode ?? 'just_me'}
              options={[
                { value: 'just_me', label: 'Just me' },
                { value: 'team', label: 'My team' },
              ]}
              onChange={(mode) => save.mutate({ mode })}
            />
          </span>
        </Field>
        {me.deployment.checklist_done && (
          <div className="acts">
            <button type="button" className="f-btn" onClick={() => save.mutate({ checklist_done: false })}>
              Show the setup list again
            </button>
          </div>
        )}
        <ErrorLine error={save.error} />
      </form>
    </Section>
  );
}

/** The OIDC provider that people sign in with: owners set it; everyone
 * can link their own account. */
function SignInSection() {
  const { me } = useCtx();
  const owner = me.person.owner;
  const oidc = useOidc();
  const [edit, setEdit] = useState(false);
  const del = useAct(() => call(api.DELETE('/oidc')));
  const info = oidc.data;
  if (!info || (!owner && !info.configured)) return null;
  return (
    <Section
      title="Sign-in"
      action={
        owner ? (
          <button className="f-btn" onClick={() => setEdit(!edit)}>
            {info.configured ? 'Change' : (
              <>
                <Plus />
                Set up
              </>
            )}
          </button>
        ) : undefined
      }
    >
      {owner && edit && <OidcForm onDone={() => setEdit(false)} />}
      {info.configured ? (
        <div className="list-row" style={{ margin: 0, width: '100%' }}>
          <span className="t">{info.name}</span>
          <span className="d">
            {info.issuer}
            {me.oidc_linked ? ' · your account is linked' : ''}
          </span>
          {!me.oidc_linked && (
            <a className="f-btn" href={oidcStart({ link: true })}>
              Link my account
            </a>
          )}
          {owner && (
            <button className="f-btn danger" disabled={del.isPending} onClick={() => del.mutate(undefined)}>
              Remove
            </button>
          )}
        </div>
      ) : (
        !edit && (
          <span className="faint" style={{ fontSize: 13 }}>
            People sign in with one-time codes. Set up an OpenID Connect provider to let them sign in with an account.
          </span>
        )
      )}
      <ErrorLine error={del.error} />
    </Section>
  );
}

function OidcForm({ onDone }: { onDone: () => void }) {
  const oidc = useOidc();
  const info = oidc.data;
  const [name, setName] = useState(info?.name ?? '');
  const [issuer, setIssuer] = useState(info?.issuer ?? '');
  const [clientId, setClientId] = useState(info?.client_id ?? '');
  const [secret, setSecret] = useState('');
  const save = useAct(() =>
    call(
      api.PUT('/oidc', {
        body: { name: name.trim(), issuer: issuer.trim(), client_id: clientId.trim(), client_secret: secret.trim() || null },
      }),
    ),
  );
  const redirect = info ? new URL(info.redirect_url, window.location.origin).toString() : '';
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate(undefined, { onSuccess: onDone });
      }}
    >
      <Field label="Name on the button" hint="For example Google or Microsoft.">
        <input className="inp" value={name} onChange={(e) => setName(e.target.value)} required />
      </Field>
      <Field label="Issuer URL" hint="Ether reads its /.well-known/openid-configuration.">
        <input className="inp mono" value={issuer} onChange={(e) => setIssuer(e.target.value)} placeholder="https://" required />
      </Field>
      <Field label="Client ID">
        <input className="inp mono" value={clientId} onChange={(e) => setClientId(e.target.value)} required />
      </Field>
      <Field
        label="Client secret"
        hint={info?.has_secret ? 'Stored. Leave empty to keep it.' : 'Optional: leave empty for a public client. Stored as a secret.'}
      >
        <input className="inp mono" type="password" value={secret} onChange={(e) => setSecret(e.target.value)} />
      </Field>
      <Field label="Redirect URL" hint="Register this URL at the provider.">
        <span className="copy-line">
          <span>{redirect}</span>
          <button type="button" className="f-ib" aria-label="Copy" onClick={() => void navigator.clipboard?.writeText(redirect)}>
            <Copy />
          </button>
        </span>
      </Field>
      <ErrorLine error={save.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={save.isPending || !name.trim() || !issuer.trim() || !clientId.trim()}>
          Save
        </button>
        <button type="button" className="f-btn" onClick={onDone}>
          Cancel
        </button>
      </div>
    </form>
  );
}
