import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { QueryClient } from '@tanstack/react-query';
import { PersistQueryClientProvider } from '@tanstack/react-query-persist-client';
import { createSyncStoragePersister } from '@tanstack/query-sync-storage-persister';
import { RouterProvider } from '@tanstack/react-router';
import { ApiError, api, call } from './api/client';
import { keys } from './api/hooks';
import { outbox } from './lib/outbox';
import { eventOfError, reach, reachCaches } from './lib/reach';
import { router } from './router';
import './styles/ether.css';
import './styles/app.css';

const WEEK = 7 * 86_400_000;

const queryClient = new QueryClient({
  // Every call tells whether a node answered; see lib/reach.ts.
  ...reachCaches(reach),
  defaultOptions: {
    queries: {
      gcTime: WEEK,
      staleTime: 5_000,
      // A refusal does not change on a second try; a lost connection may.
      retry: (n, e) => !(e instanceof ApiError && e.status < 500) && n < 1,
    },
  },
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
// Another tab changed the queue.
window.addEventListener('storage', (e) => {
  if (e.key?.startsWith('ether-outbox:')) outbox.reload();
});
window.addEventListener('online', () => reach.send({ type: 'device', online: true }));
window.addEventListener('offline', () => reach.send({ type: 'device', online: false }));

// The service worker keeps the app shell, so the app opens with no node on.
// It never answers an API call (see public/sw.js).
if (import.meta.env.PROD && 'serviceWorker' in navigator) {
  window.addEventListener('load', () => void navigator.serviceWorker.register('/sw.js'));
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
        buster: 'v1',
        dehydrateOptions: {
          shouldDehydrateQuery: (q) =>
            q.state.status === 'success' &&
            q.queryKey[0] !== 'diff' &&
            q.queryKey[0] !== 'repos' &&
            q.queryKey[0] !== 'copilot-sign-in' &&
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
