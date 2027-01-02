import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { HelperInfo, MoveDetails, ThreadView } from '../api/client';
import { NO_CANVAS } from '../lib/canvas';
import { MeContext } from '../shell/me';
import { changeText, MovePreview, panelContent, Related, ThreadDetails, threadEventText } from './ThreadPanel';

vi.mock('@tanstack/react-query', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@tanstack/react-query')>();
  return {
    ...actual,
    useQuery: () => ({ data: { readers: ['Ana'], missing_repositories: [], subagents: 0, reasons: [] }, isLoading: false, isError: false }),
    useQueryClient: () => ({ setQueryData: () => {}, invalidateQueries: async () => {} }),
  };
});

vi.mock('../api/hooks', () => ({
  keys: {
    thread: (space: string, id: string) => ['thread', space, id],
    threadMove: (space: string, id: string, to: string) => ['thread-move', space, id, to],
    threadTags: (place: string) => ['thread-tags', place],
    threads: ['threads'], projects: ['projects'], inbox: ['inbox'],
  },
  useAgents: () => ({ data: [] }),
  useCompany: () => ({ data: null }),
  useNodes: () => ({ data: [] }),
  usePeople: () => ({ data: [] }),
  useProjects: () => ({ data: [
    { id: 'current', name: 'Current', archived: null },
    { id: 'next', name: 'Next', archived: null },
    { id: 'archived', name: 'Archived', archived: 10 },
  ] }),
  useThreadTags: () => ({ data: [] }),
}));

vi.mock('@tanstack/react-router', async () => {
  const React = await import('react');
  return {
    Link: ({ to, params, className, children }: { to: string; params?: Record<string, string>; className?: string; children: React.ReactNode }) =>
      React.createElement('a', { href: to.replace('/$space', `/${params?.space ?? ''}`).replace('/$id', `/${params?.id ?? ''}`), className }, children),
  };
});

const view = (helpers: HelperInfo[] = [], extra: Record<string, unknown> = {}): ThreadView =>
  ({
    thread: { space: 'personal', id: 'current', source: null, prs: [], imported: { kind: 'imported' } },
    run: null,
    work_item: null,
    helpers,
    started: [],
    ...extra,
  }) as unknown as ThreadView;

const helper: HelperInfo = {
  id: 'subagent-1',
  title: 'Read the logs',
  state: 'done',
  started: 10,
  ended: 20,
  spent_cents: 8,
};

function relatedMarkup(v: ThreadView): string {
  return renderToStaticMarkup(
    createElement(
      MeContext.Provider,
      { value: { me: { person: { name: 'Sam' } } as never, offline: false, openMenu: () => {} } },
      createElement(Related, { v }),
    ),
  );
}

describe('ThreadPanel', () => {
  it('counts subagents as panel content even for an imported, finished parent', () => {
    expect(panelContent(view(), [], NO_CANVAS)).toBe(false);
    expect(panelContent(view([helper]), [], NO_CANVAS)).toBe(true);
  });

  it('links to the thread this conversation was started from', () => {
    const html = relatedMarkup(view([], { started_from: { private: false, space: 'me-sam', id: 'quick-1', title: 'Quick chat' } }));
    expect(html).toContain('href="/threads/me-sam/quick-1"');
    expect(html).toContain('Started from Quick chat');
  });

  it('shows private origins without revealing or linking to them', () => {
    const html = relatedMarkup(view([], { started_from: { private: true, space: 'me-sam', id: 'private-1', title: 'Secret chat' } }));
    expect(html).toContain('Started from a private chat');
    expect(html).not.toContain('Secret chat');
    expect(html).not.toContain('/threads/me-sam/private-1');
    expect(html).not.toContain('Started from a private chat</a>');
  });

  it('shows started threads as clickable rows in the supplied newest-first order with destination states', () => {
    const html = relatedMarkup(
      view([], {
        started: [
          { id: 'newer', space: 'project', title: 'Latest work', state: 'needs_you' },
          { id: 'older', space: 'project', title: 'Earlier work', state: 'done' },
        ],
      }),
    );
    expect(html.indexOf('Started Latest work')).toBeLessThan(html.indexOf('Started Earlier work'));
    expect(html).toContain('href="/threads/project/newer"');
    expect(html).toContain('Needs you');
    expect(html).toContain('href="/threads/project/older"');
    expect(html).toContain('>Done</span>');
  });

  it('reads a view that the browser kept from an older version', () => {
    const old = view([], { started: undefined });
    expect(panelContent(old, [], NO_CANVAS)).toBe(false);
    expect(relatedMarkup(old)).not.toContain('Started');
  });

  it('shows the move preview, refusal reasons and people who will read the thread', () => {
    const details: MoveDetails = {
      to: 'next', to_name: 'Next', readers: ['Ana', 'Cy'],
      missing_repositories: [{ host: 'github', name: 'acme/old' }],
      subagents: 2, reasons: ['Wait for every run to finish.'],
    };
    const html = renderToStaticMarkup(createElement(MovePreview, { details }));
    expect(html).toContain('People who can read this session after the move:</b> Ana, Cy');
    expect(html).toContain('Repositories the new project does not have:</b> github: acme/old');
    expect(html).toContain('2 subagent sessions move too.');
    expect(html).toContain('The kept sandbox is deleted.');
    expect(html).toContain('Wait for every run to finish.');
    expect(html).toContain('role="alert"');
  });

  it('offers a move only for project roots and names the project change without exposing hidden IDs', () => {
    const root = view([], { thread: { space: 'team', id: 'root', project: 'current', helper: null, tags: [], links: [] } });
    const html = renderToStaticMarkup(createElement(ThreadDetails, { v: root }));
    expect(html).toContain('Move to another project');
    expect(html).not.toContain('Archived');

    const child = view([], { thread: { space: 'team', id: 'child', project: 'current', helper: { parent: 'root' }, tags: [], links: [] } });
    expect(renderToStaticMarkup(createElement(ThreadDetails, { v: child }))).not.toContain('Move to another project');
    const moved = threadEventText(
      { who: 'person-1', field: 'project', removed: ['private-old'], added: ['current'] } as never,
      new Map([['person-1', 'Sam']]),
      new Map([['current', 'Current']]),
    );
    expect(moved).toBe('Sam moved this session from another project to Current');
    expect(moved).not.toContain('private-old');
  });

  it('says what changed in words, including who proposed a tag', () => {
    expect(changeText('Review')).toBe('Review');
    expect(changeText({ url: 'https://example.com', text: 'Plan' })).toBe('Plan https://example.com');
    expect(changeText({ url: 'https://example.com' })).toBe('https://example.com');
    const names = new Map([['person-1', 'Sam']]);
    expect(threadEventText({ worker: 'Rook', added: ['Review'] } as never, names)).toBe('Rook added Review');
    expect(threadEventText({ who: 'person-1', field: 'tags' } as never, names)).toBe('Sam changed tags');
  });

  it('opens the panel automatically for a thread relationship', () => {
    expect(panelContent(view([], { started_from: { private: true } }), [], NO_CANVAS)).toBe(true);
    expect(panelContent(view([], { started: [{ id: 'child', space: 'project', title: 'Child', state: 'running' }] }), [], NO_CANVAS)).toBe(true);
  });
});
