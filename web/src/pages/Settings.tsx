import { useId, useState, type ReactNode } from 'react';
import type { Backend, Device, GitConn, MeInfo, Mode, Person } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useAgents, useBackends, useCompany, useDevices, useGit, useNodes, useOidc, usePairings, usePeople, useStorage, useSystem, useVersion } from '../api/hooks';
import { agoWords, capital, initials, useIsPhone } from '../lib/format';
import { deviceRow } from '../lib/pairing';
import { text } from '../lib/changed';
import { backendRow, entraActsAs, gitAuthLabel, joined, microsoftLine, ownersText, removeModelEffect, signInApps, spaceNodeRows } from '../lib/settings';
import {
  credentialLine,
  emptyForm,
  entraModeName,
  formKey,
  moveEffect,
  moveLine,
  providerName,
  showNudge,
  toCandidate,
  type CheckReport,
  type EntraMode,
  type Provider,
  type StorageForm,
} from '../lib/storage';
import { sandboxLine, serviceLine, storeStateLine } from '../lib/system';
import { setThemeChoice, useThemeChoice, type ThemeChoice } from '../lib/theme';
import { useCtx } from '../shell/me';
import { PhoneTop, useSignOut } from '../shell/Shell';
import { oidcStart } from './SignIn';
import { UpdatesSection } from './Updates';
import { Confirm, Dot, ErrorLine, Field, Group, QueryState, Seg, useConfirm } from '../ui/bits';
import { Picker } from '../ui/Picker';
import { Changed, useEdit } from '../ui/changed';
import { isFaint, markOn, SWATCHES, type LogoColors } from '../lib/logo';
import { LogoTile } from '../ui/Logo';
import { GitForm, GithubSignInButtons, kindName, ModelForm, useCopilotSignIn, useGithubSignIn } from '../ui/forms';
import { ChevDown, ChevRight, Copy, Plus } from '../ui/icons';
import { PairRequestRow } from '../ui/pairing';

function Section({ title, action, children }: { title: string; action?: ReactNode; children: ReactNode }) {
  const id = useId();
  return (
    <section aria-labelledby={id} style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
        <h2 id={id} style={{ fontSize: 16, fontWeight: 600, flex: 1 }}>
          {title}
        </h2>
        {action}
      </div>
      {children}
    </section>
  );
}

/** A part of a section: a small heading and its rows. */
function Part({ title, action, children }: { title: string; action?: ReactNode; children: ReactNode }) {
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
        <h3 className="s-sub" style={{ flex: 1 }}>
          {title}
        </h3>
        {action}
      </div>
      {children}
    </div>
  );
}

function EmptyLine({ children }: { children: ReactNode }) {
  return <p className="s-note">{children}</p>;
}

function AddButton({ open, onClick, children }: { open: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button className="f-btn" aria-expanded={open} onClick={onClick}>
      {!open && <Plus />}
      {open ? 'Cancel' : children}
    </button>
  );
}

/**
 * Settings, in three parts: You (your account and your own logins and
 * token), This Ether (the shared models and Git, people, sign-in, the name
 * and who it is for; in a company's deployment also System), and This
 * browser.
 */
export function SettingsPage() {
  const { me } = useCtx();
  const phone = useIsPhone();
  const owner = me.person.owner;
  const company = useCompany();

  const body = (
    <div className="page" style={{ padding: phone ? '8px 16px 32px' : '32px 24px 48px', gap: 36 }}>
      <YouSection />
      <SharedModelsSection />
      <SharedGitSection />
      <PeopleSection />
      <SignInSection />
      {owner && <DeploymentSection />}
      {owner && company && <SystemSection />}
      {/* A company's services are for its owners. */}
      {(owner || company === false) && <UpdatesSection />}
      <BrowserSection />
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
        <b role="heading" aria-level={1}>Settings</b>
      </div>
      <div className="scroll" style={{ display: 'flex', justifyContent: 'center' }}>
        {body}
      </div>
    </div>
  );
}

// ---- You ----

function YouSection() {
  const { me } = useCtx();
  const oidc = useOidc();
  const backends = useBackends();
  const git = useGit();
  const copilot = useCopilotSignIn();
  const [addPi, setAddPi] = useState(false);
  const [addGit, setAddGit] = useState(false);
  const mine = (backends.data ?? []).filter((b) => b.person === me.person.id);
  const hasCopilot = mine.some((b) => b.kind === 'github_copilot');
  const myGit = (git.data ?? []).filter((g) => g.person === me.person.id);
  const apps = signInApps(git.data ?? []);
  const signedIn = myGit.some((g) => g.auth === 'user');
  const github = useGithubSignIn();
  const info = oidc.data;
  const company = useCompany();

  return (
    <Section title="You">
      <AccountForm />
      <ThemeRow />
      {info?.configured &&
        (me.oidc_linked ? (
          <p className="s-note">Your {info.name} account is linked: it signs you in.</p>
        ) : (
          <div className="acts">
            <a className="f-btn" href={oidcStart({ link: true })}>
              Link my {info.name} account
            </a>
            <span className="s-note">Then it signs you in, with no code.</span>
          </div>
        ))}

      {me.microsoft && <MicrosoftPart m={me.microsoft} />}

      <Part title="My models">
        <QueryState q={backends} what="your logins" />
        {copilot.panel}
        {mine.map((b) => (
          <LoginRow key={b.id} b={b} onSignInAgain={copilot.begin} signInBlocked={copilot.blocked} />
        ))}
        {backends.data && mine.length === 0 && !copilot.panel && (
          <EmptyLine>Your own chats run on a model of your own: {company ? 'your Copilot plan or your API key' : 'your Copilot plan, your API key, or a Pi login on a node'}. Agents never use it.</EmptyLine>
        )}
        {!copilot.panel && (
          <div className="acts">
            {!hasCopilot && (
              <button type="button" className="f-btn" disabled={copilot.blocked} onClick={copilot.begin}>
                Sign in with GitHub Copilot
              </button>
            )}
            <AddButton open={addPi} onClick={() => setAddPi(!addPi)}>
              Add a model
            </AddButton>
          </div>
        )}
        <ErrorLine error={copilot.error} />
        {addPi && <ModelForm scope="personal" onDone={() => setAddPi(false)} />}
      </Part>

      <Part title="My Git">
        <QueryState q={git} what="your Git connections" />
        {github.panel}
        {myGit.map((g) => (
          <GitRow
            key={g.id}
            g={g}
            onSignInAgain={g.ended && apps.length === 1 && !github.panel ? () => github.begin(apps[0]?.id) : undefined}
            signInBlocked={github.blocked}
          />
        ))}
        {git.data && myGit.length === 0 && !addGit && !github.panel && (
          <EmptyLine>
            Your own threads read repos and open pull requests as you.{' '}
            {apps.length > 0 ? 'Sign in with GitHub, or connect a token.' : 'Connect a token.'} Agents never use it.
          </EmptyLine>
        )}
        {!github.panel && (
          <div className="acts">
            {(!signedIn || apps.length > 1) && <GithubSignInButtons s={github} apps={apps} />}
            <AddButton open={addGit} onClick={() => setAddGit(!addGit)}>
              Connect a token
            </AddButton>
          </div>
        )}
        <ErrorLine error={github.error} />
        {addGit && <GitForm personal onDone={() => setAddGit(false)} />}
      </Part>

      <DevicesPart />
      <SpaceNodesPart />
    </Section>
  );
}

/**
 * Your Microsoft account: connected (your own threads act as you on Azure
 * DevOps), or how to connect it (sign in again with Microsoft).
 */
function MicrosoftPart({ m }: { m: NonNullable<MeInfo['microsoft']> }) {
  const confirm = useConfirm<'forget'>();
  const forget = useAct(() => call(api.DELETE('/me/microsoft')));
  return (
    <Part title="My Microsoft account">
      <p className="s-note">{microsoftLine(m)}</p>
      {m.keeps_accounts && (
        <div className="acts">
          {m.connected ? (
            <button type="button" className="f-btn" disabled={forget.blocked} onClick={() => confirm.ask('forget')}>
              Disconnect
            </button>
          ) : (
            <a className="f-btn" href={oidcStart()}>
              Sign in again with Microsoft
            </a>
          )}
        </div>
      )}
      <Confirm
        open={confirm.is('forget')}
        title="Disconnect your Microsoft account?"
        effect="Ether forgets your Microsoft sign-in. Your own threads on Azure DevOps stop until you sign in again with Microsoft."
        action="Disconnect"
        busy={forget.blocked}
        onConfirm={() => forget.mutate(undefined, { onSettled: confirm.close })}
        onCancel={confirm.close}
      />
      <ErrorLine error={forget.error} />
    </Part>
  );
}

/**
 * The nodes that hold your personal space: only a node that you let hold it
 * leads or follows it (if its certificate allows it too). Others send your
 * requests to one that does.
 */
function SpaceNodesPart() {
  const { me } = useCtx();
  const nodes = useNodes();
  const add = useAct((node: string) => call(api.PUT('/me/space-nodes/{node}', { params: { path: { node } } })));
  const remove = useAct((node: string) => call(api.DELETE('/me/space-nodes/{node}', { params: { path: { node } } })));
  const rows = spaceNodeRows(nodes.data?.nodes ?? [], me.person.space, me.person.space_nodes);
  // With Entra sign-in the company's servers hold everyone's space: nothing to choose.
  if (useOidc().data?.fixed !== false) return null;
  return (
    <Part title="Nodes that hold my personal space">
      <QueryState q={nodes} what="the nodes" />
      {nodes.data && !rows.some((r) => r.on) && <EmptyLine>No node holds your personal space yet. Let one hold it to start your own threads.</EmptyLine>}
      <div>
        {rows.map((r) => (
          <label key={r.id} className="list-row" style={{ margin: 0, width: '100%' }}>
            <input
              type="checkbox"
              checked={r.on}
              disabled={add.blocked || remove.blocked || r.last}
              onChange={(e) => (e.target.checked ? add.mutate(r.id) : remove.mutate(r.id))}
            />
            <span className="t">Let {r.name} hold my personal space</span>
            <span className="d">{r.detail}</span>
          </label>
        ))}
      </div>
      <ErrorLine error={add.error ?? remove.error} />
    </Part>
  );
}

/**
 * The devices where you are signed in: one row per session, this device
 * first. A row opens to a name and "Sign out". New devices that wait for an
 * approval are on top. Only your own devices: an owner too never sees
 * another person's.
 */
function DevicesPart() {
  const devices = useDevices();
  const entra = useOidc().data?.fixed;
  const pairings = usePairings();
  const confirm = useConfirm<'others'>();
  const others = useAct(() => call(api.POST('/me/devices/sign-out-others')));
  const [open, setOpen] = useState<string | null>(null);
  const list = devices.data ?? [];
  const otherCount = list.filter((d) => !d.this_device).length;
  return (
    <Part
      title="Your devices"
      action={
        otherCount > 0 ? (
          <button className="f-btn danger" disabled={others.blocked} onClick={() => confirm.ask('others')}>
            Sign out of all other devices
          </button>
        ) : undefined
      }
    >
      {(pairings.data ?? []).map((r) => (
        <div key={r.id} className="banner warn" style={{ margin: 0, alignItems: 'flex-start' }}>
          <PairRequestRow r={r} />
        </div>
      ))}
      <Confirm
        open={confirm.is('others')}
        title="Sign out of all other devices?"
        effect={`${otherCount === 1 ? 'One device needs' : `${otherCount} devices need`} to sign in again. This device stays signed in.`}
        action="Sign out"
        busy={others.blocked}
        onConfirm={() => others.mutate(undefined, { onSettled: confirm.close })}
        onCancel={confirm.close}
      />
      <ErrorLine error={others.error} />
      <QueryState q={devices} what="your devices" />
      <div>
        {list.map((d) => (
          <DeviceRow key={d.id} d={d} open={open === d.id} onToggle={() => setOpen(open === d.id ? null : d.id)} />
        ))}
      </div>
      <EmptyLine>To sign in on a new device, open Ether there{entra ? ' and sign in with Microsoft' : ': this device gets a prompt to approve it'}. A device that is not used for 30 days is signed out.</EmptyLine>
    </Part>
  );
}

function DeviceRow({ d, open, onToggle }: { d: Device; open: boolean; onToggle: () => void }) {
  const { title, detail } = deviceRow(d);
  const [name, setName] = useState(d.name ?? '');
  const signOut = useSignOut();
  const confirm = useConfirm<'out'>();
  const rename = useAct(() => call(api.PATCH('/me/devices/{id}', { params: { path: { id: d.id } }, body: { name: name.trim() } })));
  const out = useAct(() => call(api.DELETE('/me/devices/{id}', { params: { path: { id: d.id } } })));
  return (
    <ExpandRow title={title} detail={detail} open={open} onToggle={onToggle}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          rename.mutate(undefined);
        }}
      >
        <Field label="Name" hint={`Optional. Without one the row shows ${d.label}.`}>
          <input className="inp" value={name} onChange={(e) => setName(e.target.value)} maxLength={60} />
        </Field>
        <div className="acts">
          <button className="f-btn" disabled={rename.blocked || name.trim() === (d.name ?? '')}>
            Save the name
          </button>
          <button type="button" className="f-btn danger" disabled={out.blocked} onClick={() => confirm.ask('out')}>
            {d.this_device ? 'Sign out of this device' : 'Sign out'}
          </button>
        </div>
      </form>
      <Confirm
        open={confirm.is('out')}
        title={`Sign out of ${title}?`}
        effect={d.this_device ? 'You need to sign in again here.' : 'It needs to sign in again: approve it from here, or use a code.'}
        action="Sign out"
        busy={out.blocked}
        onConfirm={() => (d.this_device ? void signOut() : out.mutate(undefined, { onSettled: confirm.close }))}
        onCancel={confirm.close}
      />
      <ErrorLine error={rename.error ?? out.error} />
    </ExpandRow>
  );
}

/** The person's own name and email (PATCH /me). */
function AccountForm() {
  const { me } = useCtx();
  const [name, setName] = useState(me.person.name);
  const [email, setEmail] = useState(me.person.email ?? '');
  const save = useEdit(me.person.version, (version) =>
    call(api.PATCH('/me', { body: { name: name.trim(), email: email.trim(), version } })),
  );
  const changed = name.trim() !== me.person.name || email.trim() !== (me.person.email ?? '');
  const fields = [
    { label: 'Your name', mine: name, of: text('name') },
    { label: 'Email', mine: email, of: text('email') },
  ];
  const load = (c: Record<string, unknown>) => {
    setName(text('name')(c));
    setEmail(text('email')(c));
  };
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        save.save();
      }}
    >
      <div className="two">
        <Field label="Your name">
          <input className="inp" value={name} onChange={(e) => setName(e.target.value)} autoComplete="name" required />
        </Field>
        <Field label="Email" hint="Optional.">
          <input className="inp" type="email" value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="email" />
        </Field>
      </div>
      <div className="acts">
        <button className="f-btn" disabled={save.blocked || !name.trim() || !changed}>
          Save
        </button>
        <span className="s-note">{me.person.owner ? 'Owner' : 'Member'} of this Ether.</span>
      </div>
      <Changed edit={save} fields={fields} load={load} />
    </form>
  );
}

/**
 * The person's theme: System (the device's light or dark setting), Light or
 * Dark. It shows at once; the node keeps it on the person, so it follows
 * them to their other devices.
 */
function ThemeRow() {
  const choice = useThemeChoice();
  const save = useAct((t: ThemeChoice) => call(api.PATCH('/me', { body: { theme: t } })));
  const pick = (t: ThemeChoice) => {
    const before = choice;
    setThemeChoice(t);
    save.mutate(t, { onError: () => setThemeChoice(before) });
  };
  return (
    <Group label="Theme" hint="Yours on every device. System follows the light or dark setting of the device.">
      <span>
        <Seg<ThemeChoice>
          value={choice}
          options={[
            { value: 'system', label: 'System' },
            { value: 'light', label: 'Light' },
            { value: 'dark', label: 'Dark' },
          ]}
          onChange={pick}
          disabled={save.blocked}
        />
      </span>
      <ErrorLine error={save.error} />
    </Group>
  );
}

/** The default-model picker of a backend (PATCH /backends/{id}). */
function DefaultModel({ b, canChange }: { b: Backend; canChange: boolean }) {
  const set = useAct((m: string) => call(api.PATCH('/backends/{id}', { params: { path: { id: b.id } }, body: { default_model: m } })));
  if (!canChange || b.models.length < 2) {
    return (
      <p className="s-note">
        Default model: <b>{b.default_model}</b>
      </p>
    );
  }
  return (
    <>
      <Field label="Default model">
        <Picker
          label="Default model"
          value={b.default_model}
          disabled={set.blocked}
          onChange={(m) => set.mutate(m)}
          options={b.models.map((m) => ({ value: m, label: m }))}
        />
      </Field>
      <ErrorLine error={set.error} />
    </>
  );
}

function ModelList({ models }: { models: string[] }) {
  if (models.length < 2) return null;
  return (
    <div>
      <p className="s-note">All {models.length} models</p>
      <p className="s-models">{models.join(', ')}</p>
    </div>
  );
}

/** A row that opens in place. */
function ExpandRow({ title, detail, open, onToggle, children }: { title: string; detail: string; open: boolean; onToggle: () => void; children: ReactNode }) {
  const id = useId();
  return (
    <div className="s-row">
      <button type="button" className="list-row" aria-expanded={open} aria-controls={id} onClick={onToggle}>
        <span className="t">{title}</span>
        <span className="d">{detail}</span>
        <span className="faint" style={{ display: 'inline-flex', flex: 'none' }}>
          {open ? <ChevDown /> : <ChevRight />}
        </span>
      </button>
      {open && (
        <div className="s-more" id={id}>
          {children}
        </div>
      )}
    </div>
  );
}

/**
 * One personal login: Copilot or Pi. It opens to the default model, the
 * models, and (Copilot) "Sign in again" and "Sign out".
 */
function LoginRow({ b, onSignInAgain, signInBlocked }: { b: Backend; onSignInAgain: () => void; signInBlocked: boolean }) {
  const { me } = useCtx();
  const [open, setOpen] = useState(false);
  const confirm = useConfirm();
  const copilot = b.kind === 'github_copilot';
  const signOut = useAct(() =>
    copilot ? call(api.DELETE('/copilot')) : call(api.DELETE('/backends/{id}', { params: { path: { id: b.id } } })),
  );
  const row = backendRow(b, kindName(b.kind), me.person.id);
  const what = copilot ? `GitHub Copilot${b.account ? ` (${b.account})` : ''}` : row.title;
  return (
    <ExpandRow title={row.title} detail={row.detail} open={open} onToggle={() => setOpen(!open)}>
      <p className="s-note">For your own threads only, never for agents.</p>
      <DefaultModel b={b} canChange />
      <ModelList models={b.models} />
      <div className="acts">
        {copilot && (
          <button type="button" className="f-btn" disabled={signInBlocked} onClick={onSignInAgain}>
            Sign in again
          </button>
        )}
        <button
          type="button"
          className="f-btn danger"
          aria-label={copilot ? `Sign out of ${what}` : `Remove ${what}`}
          disabled={signOut.blocked}
          onClick={() => confirm.ask('out')}
        >
          {copilot ? 'Sign out' : 'Remove'}
        </button>
      </div>
      <Confirm
        open={confirm.is('out')}
        title={copilot ? `Sign out of ${what}?` : `Remove ${what}?`}
        effect={
          copilot
            ? 'Ether forgets your GitHub token. Your threads use another model until you sign in again.'
            : b.kind === 'pi_login' ? 'Your own chats stop using it. The login stays in Pi on the node.' : 'Your own chats stop using it, and Ether deletes the key.'
        }
        action={copilot ? 'Sign out' : 'Remove'}
        busy={signOut.blocked}
        onConfirm={() => signOut.mutate(undefined, { onSettled: confirm.close })}
        onCancel={confirm.close}
      />
      <ErrorLine error={signOut.error} />
    </ExpandRow>
  );
}

function gitDetail(g: GitConn, me: string): { title: string; detail: string } {
  const parts = [g.host === 'github' ? 'GitHub' : 'Azure DevOps'];
  if (g.org) parts.push(g.org);
  if (g.ended) parts.push('Sign-in ended: sign in again');
  else parts.push(g.auth === 'entra' ? entraActsAs() : gitAuthLabel(g.auth));
  const owners = ownersText(g);
  if (owners && !g.ended) parts.push(owners);
  if (g.person) parts.push(g.person === me ? 'Personal · you' : 'Personal');
  return { title: g.login, detail: parts.join(' · ') };
}

/**
 * A Git connection with Remove, after a confirm. `onSignInAgain`: for the
 * person's own GitHub sign-in.
 */
function GitRow({ g, onSignInAgain, signInBlocked }: { g: GitConn; onSignInAgain?: () => void; signInBlocked?: boolean }) {
  const { me } = useCtx();
  const confirm = useConfirm();
  const del = useAct(() => call(api.DELETE('/git/{id}', { params: { path: { id: g.id } } })));
  const refresh = useAct(() => call(api.POST('/git/{id}/refresh', { params: { path: { id: g.id } } })));
  const row = gitDetail(g, me.person.id);
  const signIn = g.auth === 'user';
  const canRemove = g.person ? g.person === me.person.id : me.person.owner;
  return (
    <div className="s-row">
      <div className="list-row" style={{ cursor: 'default' }}>
        <span className="t">{row.title}</span>
        <span className="d">{row.detail}</span>
        {onSignInAgain && (
          <button type="button" className="f-btn" disabled={signInBlocked} onClick={onSignInAgain}>
            Sign in again
          </button>
        )}
        {canRemove && g.host === 'github' && !g.ended && (
          <button
            type="button"
            className="f-btn"
            title="Read again which accounts and organizations it covers"
            aria-label={`Refresh ${row.title} (${row.detail})`}
            disabled={refresh.blocked}
            onClick={() => refresh.mutate(undefined)}
          >
            Refresh
          </button>
        )}
        {canRemove && (
          <button
            type="button"
            className="f-btn danger"
            aria-label={`${signIn ? 'Sign out of' : 'Remove'} ${row.title} (${row.detail})`}
            disabled={del.blocked}
            onClick={() => confirm.ask('del')}
          >
            {signIn ? 'Sign out' : 'Remove'}
          </button>
        )}
      </div>
      <div style={{ padding: confirm.is('del') || del.error || refresh.error ? '0 16px 12px' : 0 }}>
        <Confirm
          open={confirm.is('del')}
          title={signIn ? `Sign out of GitHub (${row.title})?` : `Remove ${row.title}?`}
          effect={
            signIn
              ? 'Your own threads can no longer read repos or open pull requests with it. Ether forgets its tokens. To revoke them too: GitHub, Settings, Applications.'
              : g.person
              ? 'Your own threads can no longer read repos or open pull requests with it. Ether forgets the token.'
              : 'Projects that use it can no longer push or open pull requests until you connect Git again. Ether forgets the secret.'
          }
          action={signIn ? 'Sign out' : 'Remove'}
          busy={del.blocked}
          onConfirm={() => del.mutate(undefined, { onSettled: confirm.close })}
          onCancel={confirm.close}
        />
        <ErrorLine error={del.error ?? refresh.error} />
      </div>
    </div>
  );
}

// ---- This Ether ----

function SharedModelsSection() {
  const { me } = useCtx();
  const owner = me.person.owner;
  const backends = useBackends();
  const [add, setAdd] = useState(false);
  const shared = (backends.data ?? []).filter((b) => !b.person);
  return (
    <Section
      title="Models for this Ether"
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
    </Section>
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

function SharedGitSection() {
  const { me } = useCtx();
  const owner = me.person.owner;
  const git = useGit();
  const [add, setAdd] = useState(false);
  const shared = (git.data ?? []).filter((g) => !g.person);
  return (
    <Section
      title="Git for this Ether"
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
    </Section>
  );
}

function PeopleSection() {
  const { me } = useCtx();
  const owner = me.person.owner;
  const people = usePeople();
  const invite = useAct(() => call(api.POST('/invites')));
  // With Entra sign-in the groups say who gets in: no invites.
  const entra = useOidc().data?.fixed;
  const link = invite.data ? new URL(invite.data.link, window.location.origin).toString() : '';
  return (
    <Section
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
    </Section>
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
  const role = x.removed ? 'Removed' : x.inactive ? 'No access' : x.owner ? 'Owner' : 'Member';
  const error = remove.error ?? restore.error;
  return (
    <div>
      <div className="list-row" style={{ margin: 0, width: '100%', cursor: 'default' }}>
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
          <button
            type="button"
            className={x.removed ? 'f-btn' : 'f-btn danger'}
            aria-label={x.removed ? `Let ${x.name} back in` : `Remove ${x.name}`}
            disabled={remove.blocked || restore.blocked}
            onClick={() => (x.removed ? restore.mutate(undefined) : confirm.ask('del'))}
          >
            {x.removed ? 'Let back in' : 'Remove'}
          </button>
        )}
      </div>
      <div style={{ padding: confirm.is('del') || error ? '0 16px 12px' : 0 }}>
        <Confirm
          open={confirm.is('del')}
          title={`Remove ${x.name}?`}
          effect="They are signed out everywhere now and cannot sign in again until an owner lets them back in. What they made stays. Schedules and triggers of a project with an agent go on; those of their personal projects stop."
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
 * links their own account under You. */
function SignInSection() {
  const { me } = useCtx();
  const owner = me.person.owner;
  const oidc = useOidc();
  const [edit, setEdit] = useState(false);
  const confirm = useConfirm();
  const del = useAct(() => call(api.DELETE('/oidc')));
  const info = oidc.data;
  if (!owner && !info?.configured) return null;
  if (info?.fixed) return <EntraSection />;
  return (
    <Section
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
          <div className="list-row" style={{ margin: 0, width: '100%' }}>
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
          <EmptyLine>People sign in by approval from a signed-in device, or with a one-time code. Set up an OpenID Connect provider to let them sign in with an account.</EmptyLine>
        )
      )}
      <ErrorLine error={del.error} />
    </Section>
  );
}

/** Sign-in with Microsoft Entra ID, set by the deployment: read-only. */
function EntraSection() {
  const info = useOidc().data;
  if (!info) return null;
  const how = info.credential === 'key_vault_secret' ? 'a client secret in Key Vault' : 'a federated credential for the deployment\'s identity (no secret)';
  return (
    <Section title="How people sign in">
      <div className="list-row" style={{ margin: 0, width: '100%' }}>
        <span className="t">{info.name}</span>
        <span className="d">{info.issuer}</span>
      </div>
      <p className="muted" style={{ fontSize: 13 }}>
        Set by the deployment, so it cannot change here. Members of the deployment&apos;s Entra admin group are owners, members of its users group are
        members; they join at their first sign-in, and the groups are checked again at each sign-in. Claim codes and invites are off. The app
        registration {info.client_id} signs in with {how}.
      </p>
    </Section>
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

function DeploymentSection() {
  const { me } = useCtx();
  const [name, setName] = useState(me.deployment.name);
  const [pending, setPending] = useState<Mode | null>(null);
  const save = useAct((body: { mode?: Mode; checklist_done?: boolean }) => call(api.PATCH('/deployment', { body })));
  const rename = useEdit(me.deployment.version, (version) =>
    call(api.PATCH('/deployment', { body: { name: name.trim(), version } })),
  );
  const fields = [{ label: 'Name', mine: name, of: text('name') }];
  const mode = me.deployment.mode ?? 'just_me';
  return (
    <Section title="This Ether">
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
          <button className="f-btn" disabled={rename.blocked || !name.trim() || name.trim() === me.deployment.name}>
            Save the name
          </button>
        </div>
        <Changed edit={rename} fields={fields} load={(c) => setName(text('name')(c))} />
      </form>
      <LogoForm key={JSON.stringify(me.deployment.logo)} />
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
      <StorageGroup />
      {me.deployment.checklist_done && (
        <div className="acts">
          <button type="button" className="f-btn" disabled={save.blocked} onClick={() => save.mutate({ checklist_done: false })}>
            Show the setup list again
          </button>
        </div>
      )}
      <ErrorLine error={save.error} />
    </Section>
  );
}

/**
 * What an owner of a company's deployment needs to run it: the services, the
 * sandboxes, the store and the problems (GET /system; members are refused).
 */
function SystemSection() {
  const system = useSystem();
  const d = system.data;
  return (
    <Section title="System">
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
              <div key={i} className="list-row" style={{ margin: 0, width: '100%', cursor: 'default' }}>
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
    </Section>
  );
}

const kindText: Record<string, string> = { folder: 'A folder on this computer', azure: 'Azure Blob', s3: 'S3-compatible' };

/**
 * Where the data lives, and a move to cloud storage: pick a provider, fill
 * the short form, Test, then Move after a confirm. The secret goes to the
 * node once and never comes back.
 */
function StorageGroup() {
  const { me } = useCtx();
  const info = useStorage();
  const [open, setOpen] = useState(false);
  const d = info.data;
  const dismiss = useAct(() => call(api.PATCH('/me', { body: { storage_nudge_dismissed: true } })));
  const running = d?.move.state === 'running';
  const nudge = showNudge(d, me.person.storage_nudge_dismissed) && !running;
  const line = d ? moveLine(d.move) : null;
  return (
    <>
      <Group label="Storage" hint="Where the threads, projects and settings of this Ether are kept. More than one computer needs cloud storage.">
        <QueryState q={info} what="the storage" />
        {d && (
          <div className="f-kv">
            <span>Where</span>
            <span>{kindText[d.kind] ?? d.kind}</span>
            <span>Location</span>
            <span className="mono" title={d.location} style={{ fontSize: 13 }}>
              {d.location}
            </span>
            {credentialLine(d) && (
              <>
                <span>Sign-in</span>
                <span>{credentialLine(d)}</span>
              </>
            )}
            {d.entra?.issuer && (
              <>
                <span>Federation</span>
                <span className="mono" style={{ fontSize: 13 }}>
                  issuer {d.entra.issuer} · subject {d.entra.subject} · audience {d.entra.audience}
                </span>
              </>
            )}
            <span>Last saved</span>
            <span>{d.in_sync ? 'Up to date' : d.last_ship ? capital(agoWords(d.last_ship)) : 'Not yet'}</span>
          </div>
        )}
      </Group>
      {d?.ship_error && <p className="err">Could not save to the storage: {d.ship_error}</p>}
      {nudge && <p className="s-note">Your data is only on this computer. Add cloud storage.</p>}
      {line && (
        <p className={d?.move.state === 'failed' ? 'err' : 's-note'} role="status">
          {line}
        </p>
      )}
      {d?.move.state === 'done' &&
        d.move.warnings.map((w) => (
          <p key={w} className="s-note">
            {w}
          </p>
        ))}
      <ErrorLine error={dismiss.error} />
      {d && (
        <div className="acts">
          <AddButton open={open} onClick={() => setOpen(!open)}>
            {d.only_here ? 'Add cloud storage' : 'Move to other storage'}
          </AddButton>
          {nudge && !open && (
            <button type="button" className="f-btn" disabled={dismiss.blocked} onClick={() => dismiss.mutate(undefined)}>
              Not now
            </button>
          )}
        </div>
      )}
      {d && open && <StorageMoveForm onDone={() => setOpen(false)} busy={running} onlyHere={d.only_here} current={d.location} />}
    </>
  );
}

function StorageMoveForm({ onDone, busy, onlyHere, current }: { onDone: () => void; busy: boolean; onlyHere: boolean; current: string }) {
  const [f, setF] = useState<StorageForm>(emptyForm);
  const [tested, setTested] = useState<{ key: string; report: CheckReport } | null>(null);
  const [asking, setAsking] = useState(false);
  const set = (p: Partial<StorageForm>) => setF({ ...f, ...p });
  const c = toCandidate(f);
  const candidate = 'candidate' in c ? c.candidate : null;
  const key = formKey(f);
  const report = tested && tested.key === key ? tested.report : null;
  const test = useAct(() => call(api.POST('/deployment/storage/test', { body: candidate! })));
  const move = useAct(() => call(api.POST('/deployment/storage/move', { body: candidate! })));
  const s3 = f.provider !== 'azure';
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        if (candidate) test.mutate(undefined, { onSuccess: (r) => setTested({ key, report: r }) });
      }}
    >
      <Group label="Provider">
        <span>
          <Seg<Provider>
            value={f.provider}
            options={(['azure', 'r2', 's3'] as const).map((p) => ({ value: p, label: providerName[p] }))}
            onChange={(p) => set({ provider: p })}
          />
        </span>
      </Group>
      {f.provider === 'azure' && (
        <>
          <Field label="Storage account" hint="The account name, or its URL: https://<account>.blob.core.windows.net">
            <input className="inp mono" value={f.account} onChange={(e) => set({ account: e.target.value })} autoComplete="off" />
          </Field>
          <Field label="Container">
            <input className="inp mono" value={f.container} onChange={(e) => set({ container: e.target.value })} autoComplete="off" />
          </Field>
          <Group label="Sign in with">
            <span>
              <Seg
                value={f.azureAuth}
                options={[
                  { value: 'entra', label: 'Microsoft Entra' },
                  { value: 'sas', label: 'SAS token' },
                  { value: 'key', label: 'Account key' },
                ]}
                onChange={(a) => set({ azureAuth: a })}
              />
            </span>
          </Group>
          {f.azureAuth === 'entra' ? (
            <>
              <Field label="Identity" hint="No secret is stored. Give the identity the Storage Blob Data Contributor role on the container.">
                <Picker<EntraMode>
                  label="Identity"
                  value={f.entraMode}
                  onChange={(m) => set({ entraMode: m })}
                  options={(['federated', 'managed'] as const).map((m) => ({ value: m, label: entraModeName[m] }))}
                />
              </Field>
              <Field label="Tenant ID" hint={f.entraMode === 'managed' ? 'Not needed for a managed identity.' : 'The directory (tenant) ID.'}>
                <input className="inp mono" value={f.tenantId} onChange={(e) => set({ tenantId: e.target.value })} autoComplete="off" />
              </Field>
              <Field
                label="Client ID"
                hint={
                  f.entraMode === 'managed'
                    ? 'Only for a user-assigned identity; empty for the system-assigned one.'
                    : 'The application (client) ID of the app registration with the federated credential.'
                }
              >
                <input className="inp mono" value={f.clientId} onChange={(e) => set({ clientId: e.target.value })} autoComplete="off" />
              </Field>
            </>
          ) : f.azureAuth === 'sas' ? (
            <Field label="SAS token" hint="A container SAS with read, add, create, write, delete and list. Stored as a secret.">
              <input className="inp mono" type="password" value={f.sas} onChange={(e) => set({ sas: e.target.value })} autoComplete="off" />
            </Field>
          ) : (
            <Field label="Account key" hint="Stored as a secret.">
              <input className="inp mono" type="password" value={f.accountKey} onChange={(e) => set({ accountKey: e.target.value })} autoComplete="off" />
            </Field>
          )}
        </>
      )}
      {f.provider === 'r2' && (
        <Field label="Account ID" hint="In the Cloudflare dashboard, on the R2 page.">
          <input className="inp mono" value={f.r2Account} onChange={(e) => set({ r2Account: e.target.value })} autoComplete="off" />
        </Field>
      )}
      {f.provider === 's3' && (
        <>
          <Field label="Endpoint" hint="For example https://s3.eu-west-1.amazonaws.com">
            <input className="inp mono" value={f.endpoint} onChange={(e) => set({ endpoint: e.target.value })} placeholder="https://" autoComplete="off" />
          </Field>
          <Field label="Region">
            <input className="inp mono" value={f.region} onChange={(e) => set({ region: e.target.value })} autoComplete="off" />
          </Field>
        </>
      )}
      {s3 && (
        <>
          <Field label="Bucket">
            <input className="inp mono" value={f.container} onChange={(e) => set({ container: e.target.value })} autoComplete="off" />
          </Field>
          <Field label="Access key ID">
            <input className="inp mono" value={f.accessKeyId} onChange={(e) => set({ accessKeyId: e.target.value })} autoComplete="off" />
          </Field>
          <Field label="Secret access key" hint="Stored as a secret.">
            <input
              className="inp mono"
              type="password"
              value={f.secretAccessKey}
              onChange={(e) => set({ secretAccessKey: e.target.value })}
              autoComplete="off"
            />
          </Field>
        </>
      )}
      {report && (
        <div role="status" className="s-note" style={{ display: 'flex', flexDirection: 'column', gap: 2 }}>
          {report.ok ? <b className="ok">The test passed.</b> : <b className="danger">The test failed: {report.error}</b>}
          {report.passed.length > 0 && <span>Passed: {report.passed.join(', ')}.</span>}
          {report.notes.map((n) => (
            <span key={n}>{n}</span>
          ))}
        </div>
      )}
      <ErrorLine error={test.error ?? move.error} />
      <div className="acts">
        <button className="f-btn" disabled={!candidate || test.blocked || busy}>
          {test.isPending ? 'Testing…' : 'Test'}
        </button>
        <button type="button" className="f-btn pri" disabled={!report?.ok || move.blocked || busy} onClick={() => setAsking(true)}>
          Move
        </button>
        <button type="button" className="f-btn" onClick={onDone}>
          Cancel
        </button>
      </div>
      {'missing' in c && <p className="s-note">Fill in {c.missing}.</p>}
      {candidate && !report?.ok && <p className="s-note">Test first: Move needs a passed test of these values.</p>}
      <Confirm
        open={asking && !!report?.ok}
        title={`Move the data to ${providerName[f.provider]}?`}
        effect={moveEffect({ location: current, only_here: onlyHere }, candidate?.location ?? '')}
        action="Move"
        busy={move.blocked}
        onConfirm={() => move.mutate(undefined, { onSettled: () => setAsking(false), onSuccess: onDone })}
        onCancel={() => setAsking(false)}
      />
    </form>
  );
}

function BrowserSection() {
  const { me } = useCtx();
  const version = useVersion();
  const signOut = useSignOut();
  const company = useCompany();
  return (
    <Section title="This browser">
      <div className="f-kv">
        <span>Signed in as</span>
        <span>{me.person.name}</span>
        {version.data && (
          <>
            <span>{company ? 'Ether' : 'Node'}</span>
            <span>
              {company ? version.data.version : `${version.data.node_name} · Ether ${version.data.version}`}
            </span>
          </>
        )}
      </div>
      <div className="acts">
        <button className="f-btn danger" onClick={() => void signOut()}>
          Sign out of this browser
        </button>
      </div>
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
          <button type="button" className="f-ib" aria-label="Copy the redirect URL" onClick={() => void navigator.clipboard?.writeText(redirect)}>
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
