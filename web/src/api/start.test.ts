import { MutationObserver, QueryClient, QueryObserver } from '@tanstack/react-query';
import { expect, it } from 'vitest';
import type { ThreadView } from './client';
import { keys, started } from './hooks';

it('a started thread opens before the old page has its data again', async () => {
  const qc = new QueryClient();
  let loads = 0;
  // The first load answers. The one after the start never does.
  const slow = new QueryObserver(qc, { queryKey: ['repos'], queryFn: () => (loads++ ? new Promise<number>(() => {}) : 1) });
  const stop = slow.subscribe(() => {});
  await expect.poll(() => slow.getCurrentResult().data).toBe(1);

  const view = { thread: { space: 's', id: 't' } } as ThreadView;
  const start = new MutationObserver(qc, { mutationFn: async () => view, onSuccess: started<ThreadView>(qc, (v) => v) });
  await start.mutate();
  expect(loads).toBe(2);
  expect(qc.getQueryData(keys.thread('s', 't'))).toBe(view);
  stop();
});
