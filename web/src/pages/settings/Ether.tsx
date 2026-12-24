import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import type { Backend, Mode, Person } from '../../api/client';
import { api, call } from '../../api/client';
import { useAct, useAgents, useBackends, useGit, useOidc, usePeople, useRemoval, useSystem } from '../../api/hooks';
import { text } from '../../lib/changed';
import { initials } from '../../lib/format';
import { isFaint, markOn, SWATCHES, type LogoColors } from '../../lib/logo';
import { removalLines, removalState } from '../../lib/removal';
import { backendRow, joined, removeModelEffect } from '../../lib/settings';
import { sandboxLine, serviceLine, storeStateLine } from '../../lib/system';
import { useCtx } from '../../shell/me';
import { Confirm, Dot, ErrorLine, Field, Group, QueryState, Seg, useConfirm } from '../../ui/bits';
import { Changed, useEdit } from '../../ui/changed';
import { GithubAppNote } from '../../ui/githubApp';
import { GitForm, kindName, ModelForm } from '../../ui/forms';
import { Copy, Plus } from '../../ui/icons';
import { LogoTile } from '../../ui/Logo';
import { Card, useSaved } from '../../ui/SettingsFrame';
import { AddButton, DefaultModel, EmptyLine, EtherHead, ExpandRow, GitRow, ModelList } from './parts';
import { StorageCard } from './Storage';

// The pages of Settings that are for everyone in this Ether.

export function SharedModelsPage() {
  const { me } = useCtx();
  const owner = me.person.owner;
  const backends = useBackends();
  const [add, setAdd] = useState(false);
  const shared = (backends.data ?? []).filter((b) => !b.person);
  return (
    <>
      <EtherHead title="Shared models">
        Agents use these. Your own chats use{' '}
        <Link to="/settings/$page" params={{ page: 'my-models' }}>
          your own models
        </Link>
        .
      </EtherHead>
      <Card
        title="Models"
        action={
          owner ? (
            <AddButton open={add} onClick={() => setAdd(!add)}>
              Add
            </AddButton>
          ) : undefined
        }
      >
        {add && <ModelForm scope="shared" onDone={() => setAdd(false)} />}
        <QueryState q={backends} what="the models" />
        {shared.map((b) => (
          <SharedModelRow key={b.id} b={b} />
        ))}
        {backends.data && shared.length === 0 && (
          <EmptyLine>
            Agents need a shared model: an API key or an endpoint.{owner ? '' : ' An owner adds it.'} A personal login is only for its
            person.
          </EmptyLine>
        )}
      </Card>
    </>
  );
}

function SharedModelRow({ b }: { b: Backend }) {
  const { me } = useCtx();
  const owner = me.person.owner;
  const agents = useAgents();
  const [open, setOpen] = useState(false);
  const confirm = useConfirm();
  const del = useAct(() => call(api.DELETE('/backends/{id}', { params: { path: { id: b.id } } })));
  const row = backendRow(b, kindName(b.kind), me.person.id);
  const using = (agents.data ?? []).filter((a) => a.backend === b.id);
  const forgets = b.has_secret ? ' Ether forgets its key.' : '';
  return (
    <ExpandRow title={row.title} detail={row.detail} open={open} onToggle={() => setOpen(!open)}>
      {using.length > 0 && <p className="s-note">Used by {using.map((a) => a.name).join(', ')}.</p>}
      <DefaultModel b={b} canChange={owner} />
      <ModelList models={b.models} />
      {owner && (
        <div className="acts">
          <button
            type="button"
            className="f-btn danger"
            aria-label={`Remove the model ${row.title}`}
            disabled={del.blocked}
            onClick={() => confirm.ask('del')}
          >
            Remove
          </button>
        </div>
      )}
      <Confirm
        open={confirm.is('del')}
        title={`Remove ${row.title}?`}
        effect={
          agents.data
            ? `${removeModelEffect(b.id, agents.data)}${forgets}`
            : `Agents that use it stop working until you pick another model.${forgets}`
        }
        action="Remove"
        busy={del.blocked}
        onConfirm={() => del.mutate(undefined, { onSettled: confirm.close })}
        onCancel={confirm.close}
      />
      <ErrorLine error={del.error} />
    </ExpandRow>
  );
}

export function SharedGitPage() {
  const { me } = useCtx();
  const owner = me.person.owner;
  const git = useGit();
  const [add, setAdd] = useState(false);
  const shared = (git.data ?? []).filter((g) => !g.person);
  return (
    <>
      <EtherHead title="Shared Git">
        Agents push and open pull requests through these. Your own threads use{' '}
        <Link to="/settings/$page" params={{ page: 'my-accounts' }}>
          your own accounts
        </Link>
        .
      </EtherHead>
      <GithubAppNote />
      <Card
        title="Connections"
        action={
          owner ? (
            <AddButton open={add} onClick={() => setAdd(!add)}>
              Connect
            </AddButton>
          ) : undefined
        }
      >
        {add && <GitForm onDone={() => setAdd(false)} />}
        <QueryState q={git} what="the Git connections" />
        {shared.map((g) => (
          <GitRow key={g.id} g={g} />
        ))}
        {git.data && shared.length === 0 && (
          <EmptyLine>Agents push and open pull requests through a shared connection: a GitHub App or a token.</EmptyLine>
        )}
      </Card>
    </>
  );
}

export function PeoplePage() {
  return (
    <>
      <EtherHead title="People and sign-in" />
      <PeopleCard />
      <SignInCard />
    </>
  );
}

function PeopleCard() {
  const { me } = useCtx();
  const owner = me.person.owner;
  const people = usePeople();
  const invite = useAct(() => call(api.POST('/invites')));
  // With Entra sign-in the groups say who gets in: no invites.
  const entra = useOidc().data?.fixed;
  const link = invite.data ? new URL(invite.data.link, window.location.origin).toString() : '';
  return (
    <Card
      title="People"
      action={
        owner && !entra ? (
          <button className="f-btn" disabled={invite.blocked} onClick={() => invite.mutate(undefined)}>
            <Plus />
            Invite
          </button>
        ) : undefined
      }
    >
      {invite.data && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <span className="copy-line">
            <span>
              {invite.data.code} · {link}
            </span>
            <button className="f-ib" aria-label="Copy the invite link" onClick={() => void navigator.clipboard?.writeText(link)}>
              <Copy />
            </button>
          </span>
          <span className="s-note">Works one time, for 10 minutes. Send the link to the person you invite.</span>
        </div>
      )}
      <ErrorLine error={invite.error} />
      <QueryState q={people} what="the people" />
      {(people.data ?? []).map((x) => (
        <PersonRow key={x.id} x={x} />
      ))}
    </Card>
  );
}

/** A person. An owner can remove the others, and let them back in. */
function PersonRow({ x }: { x: Person }) {
  const { me } = useCtx();
  const confirm = useConfirm();
  const path = { params: { path: { id: x.id } } };
  const remove = useAct(() => call(api.DELETE('/people/{id}/access', path)));
  const restore = useAct(() => call(api.PUT('/people/{id}/access', path)));
  const mine = x.id === me.person.id;
  const state = removalState(x);
  const plan = useRemoval(x.id, confirm.is('del'));
  const role = x.removed ? (state === 'running' ? 'Removed · Ether stops their work' : 'Removed') : x.inactive ? 'No access' : x.owner ? 'Owner' : 'Member';
  const error = remove.error ?? restore.error;
  return (
    <div>
      <div className="list-row" style={{ cursor: 'default' }}>
        <span className="f-av" style={{ width: 26, height: 26, borderRadius: 13, fontSize: 10 }} aria-hidden="true">
          {initials(x.name)}
        </span>
        <span className="t">{x.name}</span>
        <span className="d">
          {role}
          {mine ? ' · you' : ''}
        </span>
        <span className="w">{joined(x.created)}</span>
        {me.person.owner && !mine && (
          <>
            {state === 'old' && (
              <button
                type="button"
                className="f-btn danger"
                title="An older version of Ether removed this person. Their accounts and memberships are still here."
                aria-label={`Finish the removal of ${x.name}`}
                disabled={remove.blocked || restore.blocked}
                onClick={() => confirm.ask('del')}
              >
                Finish
              </button>
            )}
            <button
              type="button"
              className={x.removed ? 'f-btn' : 'f-btn danger'}
              aria-label={x.removed ? `Let ${x.name} back in` : `Remove ${x.name}`}
              disabled={remove.blocked || restore.blocked}
              onClick={() => (x.removed ? restore.mutate(undefined) : confirm.ask('del'))}
            >
              {x.removed ? 'Let back in' : 'Remove'}
            </button>
          </>
        )}
      </div>
      <div style={{ padding: confirm.is('del') || error ? '0 16px 12px' : 0 }}>
        {confirm.is('del') && <QueryState q={plan} what="what the removal does" />}
        <Confirm
          open={confirm.is('del') && !!plan.data}
          title={state === 'old' ? `Finish the removal of ${x.name}?` : `Remove ${x.name}?`}
          effect={
            <>
              {plan.data && (
                <ul className="effects">
                  {removalLines(plan.data).map((l) => (
                    <li key={l}>{l}</li>
                  ))}
                </ul>
              )}
              An owner can let them back in, but they then start with no project and no account.
            </>
          }
          action="Remove"
          busy={remove.blocked}
          onConfirm={() => remove.mutate(undefined, { onSettled: confirm.close })}
          onCancel={confirm.close}
        />
        <ErrorLine error={error} />
      </div>
    </div>
  );
}

/** The OIDC provider that people sign in with: owners set it. Each person
 * links their own account in Profile. */
function SignInCard() {
  const { me } = useCtx();
  const owner = me.person.owner;
  const oidc = useOidc();
  const [edit, setEdit] = useState(false);
  const confirm = useConfirm();
  const del = useAct(() => call(api.DELETE('/oidc')));
  const info = oidc.data;
  if (!owner && !info?.configured) return null;
  if (info?.fixed) return <EntraCard />;
  return (
    <Card
      title="How people sign in"
      action={
        owner && info ? (
          <button className="f-btn" aria-expanded={edit} onClick={() => setEdit(!edit)}>
            {edit ? (
              'Cancel'
            ) : info.configured ? (
              'Change'
            ) : (
              <>
                <Plus />
                Set up
              </>
            )}
          </button>
        ) : undefined
      }
    >
      <QueryState q={oidc} what="the sign-in provider" />
      {owner && edit && <OidcForm onDone={() => setEdit(false)} />}
      {info?.configured ? (
        <>
          <div className="list-row">
            <span className="t">{info.name}</span>
            <span className="d">{info.issuer}</span>
            {owner && (
              <button
                className="f-btn danger"
                aria-label={`Remove the sign-in provider ${info.name}`}
                disabled={del.blocked}
                onClick={() => confirm.ask('del')}
              >
                Remove
              </button>
            )}
          </div>
          <Confirm
            open={confirm.is('del')}
            title={`Remove sign-in with ${info.name}?`}
            effect="People can no longer sign in with their account. They sign in by approval from a signed-in device, or with a code: ether claim for the owner, an invite for a member."
            action="Remove"
            busy={del.blocked}
            onConfirm={() => del.mutate(undefined, { onSettled: confirm.close })}
            onCancel={confirm.close}
          />
        </>
      ) : (
        info &&
        !edit && (
          <EmptyLine>
            People sign in by approval from a signed-in device, or with a one-time code. Set up an OpenID Connect provider to let them sign
            in with an account.
          </EmptyLine>
        )
      )}
      <ErrorLine error={del.error} />
    </Card>
  );
}

/** Sign-in with Microsoft Entra ID, set by the deployment: read-only. */
function EntraCard() {
  const info = useOidc().data;
  if (!info) return null;
  const how =
    info.credential === 'key_vault_secret'
      ? 'a client secret in Key Vault'
      : "a federated credential for the deployment's identity (no secret)";
  return (
    <Card title="How people sign in">
      <div className="list-row">
        <span className="t">{info.name}</span>
        <span className="d">{info.issuer}</span>
      </div>
      <p className="muted" style={{ fontSize: 13 }}>
        Set by the deployment, so it cannot change here. Members of the deployment&apos;s Entra admin group are owners, members of its users
        group are members; they join at their first sign-in, and the groups are checked again at each sign-in. Claim codes and invites are
        off. The app registration {info.client_id} signs in with {how}.
      </p>
    </Card>
  );
}

const modeText: Record<Mode, { label: string; effect: string }> = {
  just_me: { label: 'Just me', effect: 'New projects act as you.' },
  team: { label: 'My team', effect: 'New projects act as an agent, with its own model and budget.' },
};

/** The colors of the logo, for everybody: they show which Ether a tab or an app is. */
function LogoForm() {
  const { me } = useCtx();
  const saved = me.deployment.logo ?? null;
  const [colors, setColors] = useState<LogoColors | null>(saved);
  const save = useAct((logo: LogoColors) => call(api.PATCH('/deployment', { body: { logo } })));
  const pick = (background: string) => setColors({ background, mark: markOn(background) });
  const same = colors?.background === saved?.background && colors?.mark === saved?.mark;
  return (
    <Group
      label="Logo colors"
      hint="Everybody sees them in the app, on the browser tab and on the app icon. An app that is already on a home screen can keep its old icon: on an iPhone, remove it and add it again."
    >
      <div className="logo-colors">
        <LogoTile colors={colors} />
        <button type="button" className="f-btn" aria-pressed={!colors} disabled={!colors} onClick={() => setColors(null)}>
          Standard
        </button>
        {SWATCHES.map((s) => (
          <button
            key={s.name}
            type="button"
            className="swatch"
            title={s.name}
            aria-label={s.name}
            aria-pressed={colors?.background === s.color}
            style={{ background: s.color }}
            onClick={() => pick(s.color)}
          />
        ))}
      </div>
      <div className="logo-colors">
        <label>
          <input type="color" value={colors?.background ?? '#131417'} onChange={(e) => pick(e.target.value)} />
          Background
        </label>
        <label>
          <input
            type="color"
            value={colors?.mark ?? '#e4e5e8'}
            onChange={(e) => setColors({ background: colors?.background ?? '#131417', mark: e.target.value })}
          />
          Letter
        </label>
      </div>
      {colors && isFaint(colors) && <span className="fh">The letter is hard to see on this background.</span>}
      {!same && (
        <div className="acts">
          <button
            type="button"
            className="f-btn"
            disabled={save.blocked}
            onClick={() => save.mutate(colors ?? { background: '', mark: '' })}
          >
            Save the colors
          </button>
          <button type="button" className="f-btn" onClick={() => setColors(saved)}>
            Cancel
          </button>
        </div>
      )}
      <ErrorLine error={save.error} />
    </Group>
  );
}

export function GeneralPage() {
  const { me } = useCtx();
  const [name, setName] = useSaved(me.deployment.name);
  const [pending, setPending] = useState<Mode | null>(null);
  const save = useAct((body: { mode?: Mode; checklist_done?: boolean }) => call(api.PATCH('/deployment', { body })));
  const rename = useEdit(me.deployment.version, (version) => call(api.PATCH('/deployment', { body: { name: name.trim(), version } })));
  const fields = [{ label: 'Name', mine: name, of: text('name') }];
  const mode = me.deployment.mode ?? 'just_me';
  return (
    <>
      <EtherHead title="General" />
      <Card>
        <form
          className="form"
          onSubmit={(e) => {
            e.preventDefault();
            rename.save();
          }}
        >
          <Field label="Name">
            <input className="inp" value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          <div className="acts">
            {name.trim() !== me.deployment.name && (
              <button className="f-btn pri" disabled={rename.blocked || !name.trim()}>
                Save
              </button>
            )}
          </div>
          <Changed edit={rename} fields={fields} load={(c) => setName(text('name')(c))} />
        </form>
      </Card>
      <Card>
        <LogoForm key={JSON.stringify(me.deployment.logo)} />
      </Card>
      <Card>
        <Group label="Who it is for" hint="Sets who new projects act as. Projects keep their own setting.">
          <span>
            <Seg
              value={pending ?? mode}
              options={[
                { value: 'just_me', label: modeText.just_me.label },
                { value: 'team', label: modeText.team.label },
              ]}
              disabled={save.blocked}
              onChange={(m) => setPending(m === mode ? null : m)}
            />
          </span>
        </Group>
        <Confirm
          open={pending !== null}
          title={pending ? `Switch to ${modeText[pending].label}?` : ''}
          effect={pending ? `${modeText[pending].effect} Projects you have keep their own setting.` : undefined}
          action="Switch"
          busy={save.blocked}
          onConfirm={() => pending && save.mutate({ mode: pending }, { onSettled: () => setPending(null) })}
          onCancel={() => setPending(null)}
        />
        <ErrorLine error={save.error} />
      </Card>
      {me.deployment.checklist_done && (
        <div className="acts">
          <button type="button" className="f-btn" disabled={save.blocked} onClick={() => save.mutate({ checklist_done: false })}>
            Show the setup list again
          </button>
        </div>
      )}
    </>
  );
}

/** The page of a company's owner: the services and the storage. */
export function SystemPage() {
  return (
    <>
      <EtherHead title="System" />
      <ServicesCard />
      <StorageCard />
    </>
  );
}

/**
 * What an owner of a company's deployment needs to run it: the services, the
 * sandboxes, the store and the problems (GET /system; members are refused).
 */
function ServicesCard() {
  const system = useSystem();
  const d = system.data;
  return (
    <Card title="Services">
      <QueryState q={system} what="the state of the system" />
      {d && (
        <>
          {d.problems.map((p) => (
            <p key={p} className="err">
              {p}
            </p>
          ))}
          <div>
            {d.services.map((s, i) => (
              <div key={i} className="list-row" style={{ cursor: 'default' }}>
                <Dot tone={s.online ? 'ok' : 'danger'} />
                <span className="t">{s.name}</span>
                <span className="d">{serviceLine(s)}</span>
              </div>
            ))}
          </div>
          <div className="f-kv">
            <span>Sandboxes</span>
            <span>{sandboxLine(d.sandboxes)}</span>
            <span>Store</span>
            <span>{storeStateLine(d.store)}</span>
            <span>Problems</span>
            <span>{d.problems.length === 0 ? 'None' : d.problems.length}</span>
          </div>
        </>
      )}
    </Card>
  );
}

function OidcForm({ onDone }: { onDone: () => void }) {
  const oidc = useOidc();
  const info = oidc.data;
  const [name, setName] = useState(info?.name ?? '');
  const [issuer, setIssuer] = useState(info?.issuer ?? '');
  const [clientId, setClientId] = useState(info?.client_id ?? '');
  const [secret, setSecret] = useState('');
  const save = useEdit(
    info?.version,
    (version) =>
      call(
        api.PUT('/oidc', {
          body: { name: name.trim(), issuer: issuer.trim(), client_id: clientId.trim(), client_secret: secret.trim() || null, version },
        }),
      ),
    onDone,
  );
  const fields = [
    { label: 'Name on the button', mine: name, of: text('name') },
    { label: 'Issuer URL', mine: issuer, of: text('issuer') },
    { label: 'Client ID', mine: clientId, of: text('client_id') },
  ];
  const load = (c: Record<string, unknown>) => {
    setName(text('name')(c));
    setIssuer(text('issuer')(c));
    setClientId(text('client_id')(c));
  };
  const redirect = info ? new URL(info.redirect_url, window.location.origin).toString() : '';
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        save.save();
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
      <Group label="Redirect URL" hint="Register this URL at the provider.">
        <span className="copy-line">
          <span>{redirect}</span>
          <button
            type="button"
            className="f-ib"
            aria-label="Copy the redirect URL"
            onClick={() => void navigator.clipboard?.writeText(redirect)}
          >
            <Copy />
          </button>
        </span>
      </Group>
      <Changed edit={save} fields={fields} load={load} />
      <div className="acts">
        <button className="f-btn pri" disabled={save.blocked || !name.trim() || !issuer.trim() || !clientId.trim()}>
          Save
        </button>
        <button type="button" className="f-btn" onClick={onDone}>
          Cancel
        </button>
      </div>
    </form>
  );
}
