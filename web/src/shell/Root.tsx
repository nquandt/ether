import { useEffect, useState } from 'react';
import { Outlet, useLocation, useNavigate } from '@tanstack/react-router';
import { useQueryClient } from '@tanstack/react-query';
import { ApiError } from '../api/client';
import { useMe } from '../api/hooks';
import { useIsPhone } from '../lib/format';
import { outbox } from '../lib/outbox';
import { useReach } from '../lib/reach';
import { Claim, SignIn } from '../pages/SignIn';
import { Who } from '../pages/Who';
import { Paused } from '../pages/Paused';
import { MeContext } from './me';
import { DesktopShell, PhoneShell } from './Shell';

export function Root() {
  const loc = useLocation();
  if (loc.pathname === '/claim') return <Claim />;
  return <Gate />;
}

function Gate() {
  const me = useMe();
  // No answer from any call means no node: the app shows its read-only copy.
  const offline = useReach() !== 'live';
  const phone = useIsPhone();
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

  if (me.error instanceof ApiError && (me.error.status === 401 || me.error.status === 404)) {
    return <SignIn unclaimed={me.error.status === 404} />;
  }
  if (!me.data) {
    if (offline) return <Paused bare />;
    return <div className="o f-desk t-dark" />;
  }
  if (me.data.deployment.mode == null) return <Who me={me.data} />;

  const ctx = { me: me.data, offline, openMenu: () => setMenu(true) };
  return (
    <MeContext.Provider value={ctx}>
      {phone ? (
        <PhoneShell menu={menu} closeMenu={() => setMenu(false)}>
          <Outlet />
        </PhoneShell>
      ) : (
        <DesktopShell>
          <Outlet />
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
    es.addEventListener('open', () => qc.invalidateQueries());
    return () => {
      window.clearTimeout(timer);
      es.close();
    };
  }, [on, qc]);
}

/** N starts a new thread, from anywhere but a text field. */
function useShortcuts(on: boolean) {
  const navigate = useNavigate();
  useEffect(() => {
    if (!on) return;
    const onKey = (e: KeyboardEvent) => {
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
