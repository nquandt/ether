import { useEffect, useState } from 'react';
import { Outlet, useLocation, useNavigate } from '@tanstack/react-router';
import { useQueryClient } from '@tanstack/react-query';
import { ApiError } from '../api/client';
import { keys, useCompany, useMe } from '../api/hooks';
import { useIsPhone, useTheme } from '../lib/format';
import { outbox } from '../lib/outbox';
import { reach as reachStore, useReach } from '../lib/reach';
import { asChoice, setThemeChoice } from '../lib/theme';
import { Prompts } from '../pwa/Prompts';
import { Claim, SignIn } from '../pages/SignIn';
import { Who } from '../pages/Who';
import { Paused } from '../pages/Paused';
import { pairIdOf } from '../lib/pairing';
import { MeContext } from './me';
import { PaletteHost } from './Palette';
import { runCommand } from './commands';
import { hiddenCommands, isMac, isTyping, match, type Pending } from '../lib/shortcuts';
import { DesktopShell, PhoneShell } from './Shell';
import { TabIcon } from './TabIcon';
import { TabTitle } from './TabTitle';

export function Root() {
  const loc = useLocation();
  return (
    <>
      {loc.pathname === '/claim' || loc.pathname === '/sign-in' ? <Claim /> : <Gate />}
      <Prompts />
      <TabTitle />
      <TabIcon />
    </>
  );
}

function Gate() {
  const me = useMe();
  // No answer from any call means no node: the app shows its read-only copy.
  // A sign-in that ran out (reauth) is read-only too, with its own banner.
  const reach = useReach();
  const offline = reach !== 'live';
  const phone = useIsPhone();
  const theme = useTheme();
  const [menu, setMenu] = useState(false);
  const signedIn = !!me.data && !(me.error instanceof ApiError && me.error.status === 401);
  // The stream opens again when a node answers again (a browser gives up on
  // a stream whose reconnect got an error).
  useEvents(signedIn && reach === 'live');
  useShortcuts(signedIn, useCompany(), !!me.data?.person.owner);
  // The messages that wait in this browser belong to a person in a deployment.
  const dep = me.data?.deployment.id;
  const person = me.data?.person.id;
  useEffect(() => {
    if (signedIn && dep && person) outbox.open(dep, person);
  }, [signedIn, dep, person]);
  // The person's theme, as the node keeps it: it wins over this browser's copy.
  const chosen = me.data?.person.theme;
  useEffect(() => {
    if (chosen) setThemeChoice(asChoice(chosen));
  }, [chosen]);

  if (me.error instanceof ApiError && (me.error.status === 401 || me.error.status === 404)) {
    // The QR link of a new device opened on a device that is not signed in.
    const approving = pairIdOf(window.location.pathname) !== null;
    return <SignIn unclaimed={me.error.status === 404} approving={approving} />;
  }
  if (!me.data) {
    if (reach === 'reauth') return <div className="o f-desk t-dark" />;
    if (offline) return <Paused bare />;
    return <div className={`o f-desk ${theme}`} />;
  }
  if (me.data.deployment.mode == null) return <Who me={me.data} />;

  const ctx = { me: me.data, offline, openMenu: () => setMenu(true) };
  return (
    <MeContext.Provider value={ctx}>
      {phone ? (
        <PhoneShell menu={menu} closeMenu={() => setMenu(false)}>
          <Outlet />
          <PaletteHost />
        </PhoneShell>
      ) : (
        <DesktopShell>
          <Outlet />
          <PaletteHost />
        </DesktopShell>
      )}
    </MeContext.Provider>
  );
}

/** The event stream: on each change, fetch again what is on the screen. */
function useEvents(on: boolean) {
  const qc = useQueryClient();
  useEffect(() => {
    if (!on) return;
    const es = new EventSource('/api/v1/events', { withCredentials: true });
    let timer: number | undefined;
    es.addEventListener('change', () => {
      // A burst of changes makes one refresh.
      window.clearTimeout(timer);
      timer = window.setTimeout(() => qc.invalidateQueries(), 150);
    });
    // A new device waits for approval, or a request ended.
    es.addEventListener('pairing', () => void qc.invalidateQueries({ queryKey: keys.pairings }));
    // The node restarts for an update: the app shows that, not a failure.
    es.addEventListener('restart', (e) => {
      try {
        const v = (JSON.parse((e as MessageEvent<string>).data) as { version?: unknown }).version;
        if (typeof v === 'string') reachStore.restarting(v);
      } catch {
        // Not a notice of this version of the app.
      }
    });
    // A browser gives up on a stream whose reconnect got an error answer (a
    // proxy in front of a node that is away). During an update, that counts
    // as no node: the app then asks every 2 s until the node is back.
    es.addEventListener('error', () => {
      if (es.readyState !== EventSource.CLOSED) return;
      if (reachStore.updatingTo()) reachStore.send({ type: 'failed' });
      // The sign-in ended elsewhere (an owner removed the person, or the
      // device was signed out): the answer of `me` shows the sign-in page.
      else void qc.invalidateQueries({ queryKey: keys.me });
    });
    es.addEventListener('open', () => {
      // Open again after a restart: the node is back.
      reachStore.back();
      void qc.invalidateQueries();
    });
    return () => {
      window.clearTimeout(timer);
      es.close();
    };
  }, [on, qc]);
}

/**
 * The keyboard shortcuts of lib/shortcuts.ts. Ctrl and Cmd chords (the
 * palette, Quick chat) are taken in the capture phase, from any field too, so
 * a field that wants the key does not hide them. One-key shortcuts and "G
 * then …" come after the page had the key (bubble phase), and never while the
 * person types or a dialog is open.
 */
function useShortcuts(on: boolean, company: boolean | undefined, owner: boolean) {
  const navigate = useNavigate();
  useEffect(() => {
    if (!on) return;
    const mac = isMac(navigator.platform);
    const hidden = hiddenCommands(company, owner);
    let pending: Pending = null;
    const handle = (e: KeyboardEvent, chords: boolean) => {
      const mod = mac ? e.metaKey : e.ctrlKey;
      if (chords !== mod) return;
      const typing = isTyping(e.target as HTMLElement | null) || document.querySelector('dialog[open]') != null;
      const m = match(pending, e, { mac, now: Date.now(), typing, hidden });
      pending = m.pending;
      if (m.prevent) e.preventDefault();
      if (m.run) runCommand(m.run, navigate);
    };
    const capture = (e: KeyboardEvent) => handle(e, true);
    const bubble = (e: KeyboardEvent) => handle(e, false);
    window.addEventListener('keydown', capture, true);
    window.addEventListener('keydown', bubble);
    return () => {
      window.removeEventListener('keydown', capture, true);
      window.removeEventListener('keydown', bubble);
    };
  }, [on, navigate, company, owner]);
}
