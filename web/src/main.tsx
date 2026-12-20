import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { QueryClient } from '@tanstack/react-query';
import { PersistQueryClientProvider } from '@tanstack/react-query-persist-client';
import { createSyncStoragePersister } from '@tanstack/query-sync-storage-persister';
import { RouterProvider } from '@tanstack/react-router';
import { ApiError } from './api/client';
import { reach, reachCaches } from './lib/reach';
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

// A node answers again: the banner goes, and what is on the screen is fetched
// again.
reach.onLive = () => void queryClient.invalidateQueries();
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
            q.queryKey[0] !== 'copilot-sign-in',
        },
      }}
    >
      <RouterProvider router={router} />
    </PersistQueryClientProvider>
  </StrictMode>,
);
