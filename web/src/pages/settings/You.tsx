import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import type { Backend, Device, MeInfo } from '../../api/client';
import { api, call } from '../../api/client';
import { useAct, useBackends, useCompany, useDevices, useGit, useNodes, useOidc, usePairings, usePush, useVersion } from '../../api/hooks';
import { text } from '../../lib/changed';
import { installCommand, installOs, type InstallOs } from '../../lib/install';
import { deviceRow } from '../../lib/pairing';
import { pushText } from '../../lib/push';
import { backendRow, microsoftLine, signInApps, spaceNodeRows } from '../../lib/settings';
import { setThemeChoice, useThemeChoice, type ThemeChoice } from '../../lib/theme';
import { askPermission, turnOff, turnOn } from '../../pwa/push';
import { useCtx } from '../../shell/me';
import { useSignOut } from '../../shell/Shell';
import { Confirm, ErrorLine, Field, Group, QueryState, Seg, useConfirm } from '../../ui/bits';
import { Changed, useEdit } from '../../ui/changed';
import { GitForm, GithubSignInButtons, kindName, ModelForm, useCopilotSignIn, useGithubSignIn } from '../../ui/forms';
import { Copy } from '../../ui/icons';
import { PairRequestRow } from '../../ui/pairing';
import { Card, useSaved } from '../../ui/SettingsFrame';
import { oidcStart } from '../SignIn';
import { MyHelpersCard } from './Helpers';
import { AddButton, DefaultModel, EmptyLine, ExpandRow, GitRow, ModelList, YouHead } from './parts';

// The pages of Settings that are only for the person.

export function ProfilePage() {
  const { me } = useCtx();
  const info = useOidc().data;
  return (
    <>
      <YouHead title="Profile" />
      <Card>
        <AccountForm />
      </Card>
      <Card>
        <ThemeRow />
      </Card>
      {info?.configured && (
        <Card title="Sign-in">
          {me.oidc_linked ? (
            <p className="s-note">Your {info.name} account is linked: it signs you in.</p>
          ) : (
            <div className="acts">
              <a className="f-btn" href={oidcStart({ link: true })}>
                Link my {info.name} account
              </a>
              <span className="s-note">Then it signs you in, with no code.</span>
            </div>
          )}
        </Card>
      )}
    </>
  );
}

export function MyModelsPage() {
  const { me } = useCtx();
  const backends = useBackends();
  const copilot = useCopilotSignIn();
  const company = useCompany();
  const [addPi, setAddPi] = useState(false);
  const mine = (backends.data ?? []).filter((b) => b.person === me.person.id);
  const hasCopilot = mine.some((b) => b.kind === 'github_copilot');
  return (
    <>
      <YouHead title="My models">
        Your own chats use these. Agents never do: they use the{' '}
        <Link to="/settings/$page" params={{ page: 'shared-models' }}>
          shared models
        </Link>
        .
      </YouHead>
      <Card>
        <QueryState q={backends} what="your logins" />
        {copilot.panel}
        {mine.map((b) => (
          <LoginRow key={b.id} b={b} onSignInAgain={copilot.begin} signInBlocked={copilot.blocked} />
        ))}
        {backends.data && mine.length === 0 && !copilot.panel && (
          <EmptyLine>
            Your own chats run on a model of your own:{' '}
            {company ? 'your Copilot plan or your API key' : 'your Copilot plan, your API key, or a Pi login on a node'}. Agents never use
            it.
          </EmptyLine>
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
      </Card>
      <MyHelpersCard />
    </>
  );
}

export function MyAccountsPage() {
  const { me } = useCtx();
  const git = useGit();
  const github = useGithubSignIn();
  const [addGit, setAddGit] = useState(false);
  const myGit = (git.data ?? []).filter((g) => g.person === me.person.id);
  const apps = signInApps(git.data ?? []);
  const signedIn = myGit.some((g) => g.auth === 'user');
  return (
    <>
      <YouHead title="My accounts">
        Your own threads act with these. Agents never do: they use the{' '}
        <Link to="/settings/$page" params={{ page: 'shared-git' }}>
          shared Git connections
        </Link>
        .
      </YouHead>
      <Card title="My Git">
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
      </Card>
      {me.microsoft && <MicrosoftPart m={me.microsoft} />}
    </>
  );
}

export function MyDevicesPage() {
  return (
    <>
      <YouHead title="My devices">Where you are signed in, and where your personal space is.</YouHead>
      <DevicesPart />
      <TerminalPart />
      <NotificationsPart />
      <BrowserPart />
      <SpaceNodesPart />
    </>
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
    <Card title="My Microsoft account">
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
    </Card>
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
    <Card title="Nodes that hold my personal space">
      <QueryState q={nodes} what="the nodes" />
      {nodes.data && !rows.some((r) => r.on) && (
        <EmptyLine>No node holds your personal space yet. Let one hold it to start your own threads.</EmptyLine>
      )}
      <div>
        {rows.map((r) => (
          <label key={r.id} className="check" style={{ minHeight: 40 }}>
            <input
              type="checkbox"
              checked={r.on}
              disabled={add.blocked || remove.blocked || r.last}
              onChange={(e) => (e.target.checked ? add.mutate(r.id) : remove.mutate(r.id))}
            />
            <span>Let {r.name} hold my personal space</span>
            {r.detail && <span className="s-note">{r.detail}</span>}
          </label>
        ))}
      </div>
      <ErrorLine error={add.error ?? remove.error} />
    </Card>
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
    <Card
      title="Signed-in devices"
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
      <EmptyLine>
        To sign in on a new device, open Ether there{entra ? ' and sign in with Microsoft' : ': this device gets a prompt to approve it'}. A
        device that is not used for 30 days is signed out.
      </EmptyLine>
    </Card>
  );
}

/** How to get `ether` for a computer that is not a node, from this Ether. */
function TerminalPart() {
  const [os, setOs] = useState<InstallOs>(() => installOs(navigator.platform));
  const [copied, setCopied] = useState(false);
  const cmd = installCommand(os, window.location.origin);
  return (
    <Card title="Ether in a terminal">
      <p className="s-note">
        For an agent that works on your own computer, with <code>ether chat</code>. Run this in a terminal there. The computer does not
        become a node.
      </p>
      <Seg
        label="The computer"
        value={os}
        options={[
          { value: 'unix', label: 'Mac or Linux' },
          { value: 'windows', label: 'Windows' },
        ]}
        onChange={(v) => {
          setOs(v);
          setCopied(false);
        }}
      />
      <div className="copy-line">
        <span>{cmd}</span>
        <button
          type="button"
          className="f-ib"
          aria-label="Copy the command"
          onClick={() => void navigator.clipboard?.writeText(cmd).then(() => setCopied(true))}
        >
          <Copy />
        </button>
      </div>
      {copied && <span className="faint">Copied.</span>}
      <p className="s-note">
        Later, <code>ether update</code> gets the version of this Ether.
      </p>
    </Card>
  );
}

function DeviceRow({ d, open, onToggle }: { d: Device; open: boolean; onToggle: () => void }) {
  const { title, detail } = deviceRow(d);
  const [name, setName] = useSaved(d.name ?? '');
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
  const [name, setName] = useSaved(me.person.name);
  const [email, setEmail] = useSaved(me.person.email ?? '');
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
        {changed && (
          <button className="f-btn pri" disabled={save.blocked || !name.trim()}>
            Save
          </button>
        )}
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
            : b.kind === 'pi_login'
              ? 'Your own chats stop using it. The login stays in Pi on the node.'
              : 'Your own chats stop using it, and Ether deletes the key.'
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

/** The notifications of this device: turn them on or off, and try one. */
function NotificationsPart() {
  const push = usePush();
  const on = useAct(turnOn);
  const off = useAct(() => turnOff());
  const test = useAct(() => call(api.POST('/me/push/test')));
  const set = useAct((finished: boolean) => call(api.PATCH('/me/push', { body: { finished } })));
  const p = push.data;
  if (!p) {
    return (
      <Card title="Notifications">
        <QueryState q={push} what="the notifications of this device" />
      </Card>
    );
  }
  const busy = on.blocked || off.blocked;
  return (
    <Card title="Notifications">
      <p className="s-note">{pushText[p.state]}</p>
      {p.state === 'off' && (
        <div className="acts">
          <button className="f-btn" disabled={busy} onClick={() => on.mutate({ key: p.key, answer: askPermission() })}>
            {on.isPending ? 'Turning on…' : 'Turn on for this device'}
          </button>
        </div>
      )}
      {p.state === 'on' && (
        <div className="form">
          <label className="switch">
            <input type="checkbox" checked={p.finished} disabled={busy || set.blocked} onChange={(e) => set.mutate(e.target.checked)} />
            Tell me when an agent finishes
          </label>
          <p className="s-note">Only for work that you started with your own message. You get no second notification when something needs you.</p>
        </div>
      )}
      {p.state === 'on' && (
        <div className="acts">
          <button className="f-btn" disabled={busy || test.blocked} onClick={() => test.mutate(undefined)}>
            Send a test
          </button>
          <button className="f-btn" disabled={busy} onClick={() => off.mutate(undefined)}>
            Turn off
          </button>
          {test.isSuccess && <span className="s-note">Sent. It can take some seconds.</span>}
        </div>
      )}
      <ErrorLine error={on.error ?? off.error ?? set.error ?? test.error} />
    </Card>
  );
}

function BrowserPart() {
  const { me } = useCtx();
  const version = useVersion();
  const signOut = useSignOut();
  const company = useCompany();
  return (
    <Card title="This browser">
      <div className="f-kv">
        <span>Signed in as</span>
        <span>{me.person.name}</span>
        {version.data && (
          <>
            <span>{company ? 'Ether' : 'Node'}</span>
            <span>{company ? version.data.version : `${version.data.node_name} · Ether ${version.data.version}`}</span>
          </>
        )}
      </div>
      <div className="acts">
        <button className="f-btn danger" onClick={() => void signOut()}>
          Sign out of this browser
        </button>
      </div>
    </Card>
  );
}
