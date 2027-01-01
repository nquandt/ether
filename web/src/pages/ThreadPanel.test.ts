import { describe, expect, it } from 'vitest';
import type { HelperInfo, ThreadView } from '../api/client';
import { NO_CANVAS } from '../lib/canvas';
import { panelContent } from './ThreadPanel';

const view = (helpers: HelperInfo[] = []): ThreadView =>
  ({
    thread: { source: null, prs: [], imported: { kind: 'imported' } },
    run: null,
    work_item: null,
    helpers,
  }) as unknown as ThreadView;

const helper: HelperInfo = {
  id: 'subagent-1',
  title: 'Read the logs',
  state: 'done',
  started: 10,
  ended: 20,
  spent_cents: 8,
};

describe('ThreadPanel', () => {
  it('counts subagents as panel content even for an imported, finished parent', () => {
    expect(panelContent(view(), [], NO_CANVAS)).toBe(false);
    expect(panelContent(view([helper]), [], NO_CANVAS)).toBe(true);
  });
});
