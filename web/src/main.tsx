import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { QueryClient } from '@tanstack/react-query';
import { PersistQueryClientProvider } from '@tanstack/react-query-persist-client';
import { createSyncStoragePersister } from '@tanstack/query-sync-storage-persister';
import { RouterProvider } from '@tanstack/react-router';
import { ApiError, api, call, type SetupState } from './api/client';
import { AccessError, withoutReauthMark } from './pwa/access';
import { isBusy, watchTyping } from './pwa/activity';
import { checkForUpdate, startUpdater } from './pwa/updater';
import { keys } from './api/hooks';
import { setCompany } from './lib/company';
import { outbox } from './lib/outbox';
import { eventOfError, reach, reachCaches } from './lib/reach';
import { router } from './router';
import './styles/ether.css';
import './styles/app.css';

const WEEK = 7 * 86_400_000;

const queryClient = new QueryClient({
  // Every call tells whether a node answered; see lib/reach.ts. A call refused
  // as signed out (another device signed this one out) asks `me` again, which
  // shows the sign-in page instead of the copy in the cache.
  ...reachCaches(reach, () => void queryClient.invalidateQueries({ queryKey: keys.me })),
  defaultOptions: {
    queries: {
      gcTime: WEEK,
      staleTime: 5_000,
      // A refusal does not change on a second try; a lost connection may.
      retry: (n, e) => !(e instanceof ApiError && e.status < 500) && !(e instanceof AccessError) && n < 1,
    },
  },
});

// The kind of deployment, for the texts made outside a component.
queryClient.getQueryCache().subscribe(({ query }) => {
  if (query.queryKey[0] !== keys.setup[0]) return;
  const setup = query.state.data as SetupState | undefined;
  if (setup) setCompany(setup.entra);
});

// A message written while no node answered waits in the outbox; this posts
// one. Its answer, or no answer, tells whether a node answers.
outbox.send = async (q) => {
  try {
    const v = await call(
      api.POST('/s/{space}/threads/{id}/messages', {
        params: { path: { space: q.space, id: q.thread } },
        body: { text: q.text, client_id: q.cid },
      }),
    );
    reach.send({ type: 'answer' });
    queryClient.setQueryData(keys.thread(q.space, q.thread), v);
    void queryClient.invalidateQueries();
  } catch (e) {
    const ev = eventOfError(e);
    if (ev) reach.send(ev);
    throw e;
  }
};

// A node answers again: the banner goes, what is on the screen is fetched
// again, and the waiting messages are sent.
reach.onLive = () => {
  void queryClient.invalidateQueries();
  void outbox.flush();
};
// The node is back after a restart for an update: load the new web app (the
// updater's rules decide when; version.json is fetched with no-store).
reach.onUpdated = () => void checkForUpdate();
// Another tab changed the queue.
window.addEventListener('storage', (e) => {
  if (e.key?.startsWith('ether-outbox:')) outbox.reload();
});
window.addEventListener('online', () => reach.send({ type: 'device', online: true }));
window.addEventListener('offline', () => reach.send({ type: 'device', online: false }));

// Back from "Sign in again" (pwa/access.ts): take the mark out of the URL.
// The page is new, so the calls run again and the outbox sends what waits
// once the shell opens it.
const clean = withoutReauthMark(window.location.href);
if (clean !== null) window.history.replaceState(window.history.state, '', clean);

// The service worker keeps the app shell, so the app opens with no node on.
// It never answers an API call (see web/sw.js). The updater looks for a new
// build and reloads into it when nothing would be lost (pwa/updater.ts).
if (import.meta.env.PROD && 'serviceWorker' in navigator) {
  const registered = new Promise<ServiceWorkerRegistration | null>((resolve) => {
    const register = () =>
      navigator.serviceWorker.register('/sw.js').then(resolve, () => resolve(null));
    if (document.readyState === 'complete') register();
    else window.addEventListener('load', register, { once: true });
  });
  watchTyping();
  startUpdater(registered, { isBusy });
}

// The cache stays in the browser, so a page switch or a reload never starts
// blank, and the app still shows the last data when no node is on.
const persister = createSyncStoragePersister({ storage: window.localStorage, key: 'ether-cache' });

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <PersistQueryClientProvider
      client={queryClient}
      persistOptions={{
        persister,
        maxAge: WEEK,
        buster: 'v2',
        dehydrateOptions: {
          shouldDehydrateQuery: (q) =>
            q.state.status === 'success' &&
            q.queryKey[0] !== 'diff' &&
            q.queryKey[0] !== 'repos' &&
            q.queryKey[0] !== 'file-text' &&
            // The audit stays on the node.
            q.queryKey[0] !== 'audit' &&
            q.queryKey[0] !== 'removal' &&
            // What this browser says now.
            q.queryKey[0] !== 'push' &&
            q.queryKey[0] !== 'copilot-sign-in' &&
            q.queryKey[0] !== 'github-sign-in' &&
            // A claim code is a one-time secret: never kept.
            q.queryKey[0] !== 'claim-check' &&
            // Pairing requests live 10 minutes: never kept.
            q.queryKey[0] !== 'pair-start' &&
            q.queryKey[0] !== 'pairings' &&
            q.queryKey[0] !== 'pairing',
        },
      }}
    >
      <RouterProvider router={router} />
    </PersistQueryClientProvider>
  </StrictMode>,
);
