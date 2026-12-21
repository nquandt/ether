import { useEffect, useState } from 'react';
import { Outlet, useLocation, useNavigate } from '@tanstack/react-router';
import { useQueryClient } from '@tanstack/react-query';
import { ApiError } from '../api/client';
import { keys, useMe } from '../api/hooks';
import { useIsPhone, useTheme } from '../lib/format';
import { outbox } from '../lib/outbox';
import { useReach } from '../lib/reach';
import { asChoice, setThemeChoice } from '../lib/theme';
import { Prompts } from '../pwa/Prompts';
import { Claim, SignIn } from '../pages/SignIn';
import { Who } from '../pages/Who';
import { Paused } from '../pages/Paused';
import { pairIdOf } from '../lib/pairing';
import { MeContext } from './me';
import { PaletteHost } from './Palette';
import { openQuick } from './Quick';
import { isMac } from '../lib/palette';
import { isQuickKey } from '../lib/quick';
import { DesktopShell, PhoneShell } from './Shell';

export function Root() {
  const loc = useLocation();
  return (
    <>
      {loc.pathname === '/claim' || loc.pathname === '/sign-in' ? <Claim /> : <Gate />}
      <Prompts />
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
  useEvents(signedIn);
  useShortcuts(signedIn);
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
    es.addEventListener('open', () => qc.invalidateQueries());
    return () => {
      window.clearTimeout(timer);
      es.close();
    };
  }, [on, qc]);
}

/** N starts a new thread, from anywhere but a text field. Ctrl+K is in Palette.tsx; Ctrl+J opens Quick chat. */
function useShortcuts(on: boolean) {
  const navigate = useNavigate();
  useEffect(() => {
    if (!on) return;
    const onKey = (e: KeyboardEvent) => {
      // Ctrl+J (Cmd+J on a Mac) opens and closes Quick chat, from any field too.
      if (isQuickKey(e, isMac(navigator.platform))) {
        e.preventDefault();
        if (!e.repeat) openQuick();
        return;
      }
      const t = e.target as HTMLElement | null;
      if (t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable)) return;
      if (e.key === 'n' && !e.metaKey && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        void navigate({ to: '/' }).then(() => window.dispatchEvent(new Event('ether:compose')));
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [on, navigate]);
}
