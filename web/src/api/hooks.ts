import { useCallback, useMemo, useSyncExternalStore } from 'react';
import { notifyManager, type QueryClient, type QueryKey, useInfiniteQuery, useMutation, useQueries, useQuery, useQueryClient, type UseQueryResult } from '@tanstack/react-query';
import { api, call } from './client';
import { namedCanvas, parseCanvas, shelfOf, type Shelf } from '../lib/canvas';
import { MAX_SHOWN } from '../lib/files';
import { guarded, RETRY_MS, useReach, useUpdating } from '../lib/reach';
import { pushState } from '../lib/push';
import { noSubagents } from '../lib/subagents';
import { mergeRepos } from '../lib/repos';
import { pushFacts } from '../pwa/push';
import type { AuditFilter, InboxItem, ListedThread, Thread, ThreadFile, ThreadView } from './client';
import type { components } from './schema';

export const keys = {
  me: ['me'] as const,
  speech: ['speech'] as const,
  speechNodes: ['speech-nodes'] as const,
  setup: ['setup'] as const,
  version: ['version'] as const,
  threads: ['threads'] as const,
  quick: ['quick'] as const,
  computers: ['computers'] as const,
  thread: (space: string, id: string) => ['thread', space, id] as const,
  threadMove: (space: string, id: string, to: string) => ['thread-move', space, id, to] as const,
  threadCopy: (space: string, id: string) => ['thread-copy', space, id] as const,
  threadTags: (place: string) => ['thread-tags', place] as const,
  diff: (space: string, run: string) => ['diff', space, run] as const,
  files: (space: string, thread: string) => ['files', space, thread] as const,
  fileText: (id: string) => ['file-text', id] as const,
  inbox: ['inbox'] as const,
  cards: (thread: string | null) => ['cards', thread] as const,
  projects: ['projects'] as const,
  agents: ['agents'] as const,
  agentRuns: (id: string) => ['agent-runs', id] as const,
  backends: ['backends'] as const,
  azureModels: ['azure-models'] as const,
  git: ['git'] as const,
  privateFeeds: ['private-feeds'] as const,
  publicHosts: ['public-hosts'] as const,
  repos: (id: string) => ['repos', id] as const,
  piLogins: ['pi-logins'] as const,
  copilotSignIn: ['copilot-sign-in'] as const,
  githubSignIn: ['github-sign-in'] as const,
  work: ['work'] as const,
  comments: (item: string) => ['comments', item] as const,
  sourceComments: (item: string) => ['source-comments', item] as const,
  workSource: (project: string) => ['work-source', project] as const,
  nodes: ['nodes'] as const,
  system: ['system'] as const,
  people: ['people'] as const,
  directory: ['directory'] as const,
  removal: (id: string) => ['removal', id] as const,
  audit: (f: object) => ['audit', f] as const,
  oidc: ['oidc'] as const,
  push: ['push'] as const,
  devices: ['devices'] as const,
  pairings: ['pairings'] as const,
  schedules: (id: string) => ['schedules', id] as const,
  triggers: (id: string) => ['triggers', id] as const,
  outside: (id: string) => ['outside', id] as const,
  storage: ['storage'] as const,
  search: (q: { q?: string; tag?: string[]; kind?: string; from?: string; to?: string; space?: string }) => ['search', q] as const,
};

export function useMe() {
  const live = useReach() === 'live';
  const updating = useUpdating() !== null;
  return useQuery({
    queryKey: keys.me,
    queryFn: () => call(api.GET('/me')),
    // While no node answers, check again every 30 s; every 2 s while the
    // node restarts for an update, so the app is back with it. While one
    // answers, each minute: nothing tells the app that the store stopped to save.
    refetchInterval: live ? 60_000 : updating ? 2_000 : RETRY_MS,
    // Also when the browser says that it is offline: it is sometimes wrong,
    // and the phone says when it tries again.
    networkMode: 'always',
  });
}

/**
 * What the app has of `queryKey` now; it makes no request. It is no observer
 * of the query: one without a queryFn takes the queryFn of the others away,
 * and then a call that failed is not tried again.
 */
export function useKnown<T>(queryKey: QueryKey): T | undefined {
  const cache = useQueryClient().getQueryCache();
  const follow = useCallback((changed: () => void) => cache.subscribe(notifyManager.batchCalls(changed)), [cache]);
  return useSyncExternalStore(follow, () => cache.find({ queryKey })?.state.data as T | undefined);
}

export const useSetup = () => useQuery({ queryKey: keys.setup, queryFn: () => call(api.GET('/setup')) });
export const useVersion = () => useQuery({ queryKey: keys.version, queryFn: () => call(api.GET('/version')) });
function useThreadQuery(select?: (threads: ListedThread[]) => ListedThread[]) {
  const subagents = useMe().data?.person.list_subagents === true;
  return useQuery({
    queryKey: subagents ? [...keys.threads, 'subagents'] : keys.threads,
    queryFn: () => call(api.GET('/threads', subagents ? { params: { query: { subagents } } } : {})),
    select,
  });
}
/** The threads of the person, without subagents: for counts, the sidebar, the Inbox and so on. */
export const useThreads = () => useThreadQuery(noSubagents);
/** For a `ThreadList`: with the subagents, if the person wants them in their lists. */
export const useListedThreads = () => useThreadQuery();
/** The person's open quick chats, newest first. */
export const useQuickChats = () => useQuery({ queryKey: keys.quick, queryFn: () => call(api.GET('/quick')) });
export const useInbox = () => useQuery({ queryKey: keys.inbox, queryFn: () => call(api.GET('/inbox')) });
/** The writes of the Assistant that wait for the person. */
export const useCards = () => useQuery({ queryKey: keys.cards(null), queryFn: () => call(api.GET('/cards')) });
/** The cards of one thread of the person's own space, in every state. */
export const useThreadCards = (thread: string, enabled = true) =>
  useQuery({
    queryKey: keys.cards(thread),
    queryFn: () => call(api.GET('/cards', { params: { query: { thread } } })),
    enabled,
  });
/** The tags in use in a place, for the suggestions. */
export const useThreadTags = (space: string, project: string | undefined, enabled: boolean) =>
  useQuery({
    enabled,
    queryKey: keys.threadTags(project ?? space),
    queryFn: () => project
      ? call(api.GET('/projects/{id}/tags', { params: { path: { id: project } } }))
      : call(api.GET('/s/{space}/tags', { params: { path: { space } } })),
  });

/** The files that the runs of a thread saved: one entry for each version, the oldest first. */
export const useThreadFiles = (space: string, id: string) =>
  useQuery({
    queryKey: keys.files(space, id),
    queryFn: () => call(api.GET('/s/{space}/threads/{id}/files', { params: { path: { space, id } } })),
  });
/** The text of one version. A version never changes, so a change elsewhere does not load it again. */
const fileTextQuery = (space: string, f: ThreadFile) => ({
  queryKey: keys.fileText(f.id),
  queryFn: () =>
    call(
      api.GET('/s/{space}/threads/{id}/files/{file}/content', {
        params: { path: { space, id: f.thread, file: f.id } },
        parseAs: 'text',
      }),
    ),
  staleTime: 'static' as const,
});
export const useFileText = (space: string, f: ThreadFile, enabled = true) => useQuery({ ...fileTextQuery(space, f), enabled });

const NO_FILES: ThreadFile[] = [];
const textsOf = (all: UseQueryResult<string>[]) => ({ texts: all.map((q) => q.data ?? null), wait: all.some((q) => q.isLoading) });

/**
 * The saved files of a thread, and its canvases with their boards. The files
 * wait for the first read of the canvases: else each board shows for a moment.
 */
export function useSaved(space: string, id: string): { files: ThreadFile[]; shelf: Shelf } {
  const files = useThreadFiles(space, id).data ?? NO_FILES;
  const named = useMemo(() => files.filter((f) => namedCanvas(f) && f.size <= MAX_SHOWN), [files]);
  const { texts, wait } = useQueries({ queries: named.map((f) => fileTextQuery(space, f)), combine: textsOf });
  const shelf = useMemo(() => {
    const read = named.flatMap((f, i) => {
      const c = texts[i] == null ? null : parseCanvas(texts[i]);
      return c ? [[f.id, c] as const] : [];
    });
    return shelfOf(files, new Map(read));
  }, [files, named, texts]);
  return { files: wait && shelf.canvases.size === 0 ? NO_FILES : files, shelf };
}
export const useComments = (item: string) =>
  useQuery({
    queryKey: keys.comments(item),
    queryFn: () => call(api.GET('/work/{id}/comments', { params: { path: { id: item } } })),
  });
/** The comments of the item in the outside tool. Ether has no copy, so it asks again after a time. */
export const useSourceComments = (item: string, enabled: boolean) =>
  useQuery({
    queryKey: keys.sourceComments(item),
    queryFn: () => call(api.GET('/work/{id}/source-comments', { params: { path: { id: item } } })),
    enabled,
    refetchInterval: 120_000,
  });
/** Where a project takes its work items from, and how the last read went. */
export const useWorkSource = (project: string, enabled = true) =>
  useQuery({
    queryKey: keys.workSource(project),
    queryFn: () => call(api.GET('/projects/{id}/work-source', { params: { path: { id: project } } })),
    enabled,
    refetchInterval: 60_000,
  });
/** The person's computers where a local session can start. Nothing tells the app that one comes or goes. */
export const useComputers = (space: string) =>
  useQuery({
    queryKey: keys.computers,
    queryFn: () => call(api.GET('/s/{space}/computers', { params: { path: { space } } })),
    refetchInterval: 15_000,
  });
export const useProjects = () => useQuery({ queryKey: keys.projects, queryFn: () => call(api.GET('/projects')) });
/** Each project of this Ether that the person can open or ask to join. */
export const useDirectory = () => useQuery({ queryKey: keys.directory, queryFn: () => call(api.GET('/projects/directory')) });
export const useAgents = () => useQuery({ queryKey: keys.agents, queryFn: () => call(api.GET('/agents')) });
export const useBackends = () => useQuery({ queryKey: keys.backends, queryFn: () => call(api.GET('/backends')) });
export const useGit = () => useQuery({ queryKey: keys.git, queryFn: () => call(api.GET('/git')) });
/** The private package feeds (owners only). */
export const usePrivateFeeds = () => useQuery({ queryKey: keys.privateFeeds, queryFn: () => call(api.GET('/private-feeds')) });
/** The configured and owner-managed public package hosts (owners only). */
export const usePublicHosts = () => useQuery({ queryKey: keys.publicHosts, queryFn: () => call(api.GET('/public-hosts')) });
/** The Azure OpenAI models that Ether knows the settings of. */
export const useAzureModels = (enabled: boolean) =>
  useQuery({ queryKey: keys.azureModels, queryFn: () => call(api.GET('/azure-models')), enabled });
export const usePiLogins = () => useQuery({ queryKey: keys.piLogins, queryFn: () => call(api.GET('/pi-logins')) });
export const useWork = () => useQuery({ queryKey: keys.work, queryFn: () => call(api.GET('/work')) });
/**
 * Whether this Ether is a company's deployment (Microsoft Entra sign-in):
 * people then see no nodes, and owners get "System" in Settings. Undefined
 * until it is known.
 */
export const useCompany = (): boolean | undefined => useSetup().data?.entra;
/** The nodes of a personal deployment; a company's Ether refuses the list. */
export function useNodes() {
  const company = useCompany();
  return useQuery({ queryKey: keys.nodes, queryFn: () => call(api.GET('/nodes')), enabled: company === false });
}
/** The state of a company's deployment (owners only). */
export const useSystem = () =>
  useQuery({ queryKey: keys.system, queryFn: () => call(api.GET('/system')), refetchInterval: 30_000 });
export const usePeople = () => useQuery({ queryKey: keys.people, queryFn: () => call(api.GET('/people')) });
/**
 * The audit, page by page. A change elsewhere does not read it again: the
 * list would move while a person reads it.
 */
export const useAudit = (filter: AuditFilter) =>
  useInfiniteQuery({
    queryKey: keys.audit(filter),
    queryFn: ({ pageParam }) => call(api.GET('/audit', { params: { query: { ...filter, cursor: pageParam } } })),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (p) => p.next ?? undefined,
    staleTime: 'static',
    gcTime: 0,
  });
/** What the removal of a person would do now. */
export const useRemoval = (id: string, enabled: boolean) =>
  useQuery({
    queryKey: keys.removal(id),
    queryFn: () => call(api.GET('/people/{id}/removal', { params: { path: { id } } })),
    enabled,
    gcTime: 0,
  });
/** The signed-in person's own devices (sessions). */
export const useDevices = () => useQuery({ queryKey: keys.devices, queryFn: () => call(api.GET('/me/devices')) });
/** The notifications of this device: what the node and the browser say. */
export const usePush = () =>
  useQuery({
    queryKey: keys.push,
    queryFn: async () => {
      const node = await call(api.GET('/me/push'));
      return { key: node.key, finished: node.finished, state: pushState(await pushFacts(node.endpoint ?? null)) };
    },
  });
/** New devices that wait for a signed-in person to approve them. */
export const usePairings = () => useQuery({ queryKey: keys.pairings, queryFn: () => call(api.GET('/pairings')) });
/**
 * Where the deployment's data lives (owner only). While a move runs, it is
 * read again every second for the progress.
 */
export function useStorage() {
  return useQuery({
    queryKey: keys.storage,
    queryFn: () => call(api.GET('/deployment/storage')),
    refetchInterval: (q) => (q.state.data?.move.state === 'running' ? 1000 : false),
  });
}
/** The OIDC sign-in provider; anyone may read it. */
export const useOidc = () => useQuery({ queryKey: keys.oidc, queryFn: () => call(api.GET('/oidc')) });

/** The repositories of all `conns` in one list, and the connections that gave an error. */
export function useRepos(conns: components['schemas']['GitConn'][]) {
  const all = useQueries({
    queries: conns.map((c) => ({
      queryKey: keys.repos(c.id),
      queryFn: () => call(api.GET('/git/{id}/repos', { params: { path: { id: c.id } } })),
      staleTime: 5 * 60_000,
    })),
  });
  return {
    list: mergeRepos(conns.map((conn, i) => ({ conn, repos: all[i]?.data }))),
    pending: all.some((q) => q.isPending),
    errors: conns.flatMap((conn, i) => (all[i]?.error ? [{ conn, error: all[i].error }] : [])),
  };
}

/** The schedules of a project. */
export function useSchedules(id: string) {
  return useQuery({
    queryKey: keys.schedules(id),
    queryFn: () => call(api.GET('/projects/{id}/schedules', { params: { path: { id } } })),
  });
}

/** The event triggers of a project. */
export function useTriggers(id: string) {
  return useQuery({
    queryKey: keys.triggers(id),
    queryFn: () => call(api.GET('/projects/{id}/triggers', { params: { path: { id } } })),
  });
}

/** The issues and PRs from outside that wait for a person of the project. */
export function useOutside(id: string) {
  return useQuery({
    queryKey: keys.outside(id),
    queryFn: () => call(api.GET('/projects/{id}/outside', { params: { path: { id } } })),
  });
}

/** The recent runs of an agent, newest first. */
export function useAgentRuns(id: string) {
  return useQuery({
    queryKey: keys.agentRuns(id),
    queryFn: () => call(api.GET('/agents/{id}/runs', { params: { path: { id } } })),
  });
}

export function useThread(space: string, id: string) {
  return useQuery({
    queryKey: keys.thread(space, id),
    queryFn: () => call(api.GET('/s/{space}/threads/{id}', { params: { path: { space, id } } })),
  });
}

export function useDiff(space: string, run: string | undefined, enabled: boolean) {
  return useQuery({
    queryKey: keys.diff(space, run ?? ''),
    queryFn: () => call(api.GET('/s/{space}/runs/{id}/diff', { params: { path: { space, id: run ?? '' } } })),
    enabled: enabled && !!run,
  });
}

/**
 * A mutation that refreshes every query when it is done. While no node
 * answers, writes are off: `blocked` is true, and a write is refused here
 * without a call.
 */
export function useAct<A, R>(fn: (a: A) => Promise<R>) {
  const qc = useQueryClient();
  const off = useReach() !== 'live';
  const m = useMutation({
    mutationFn: guarded(fn),
    onSuccess: () => qc.invalidateQueries(),
  });
  return { ...m, blocked: m.isPending || off };
}

/**
 * Like [`useAct`], for a button that opens a thread. The page goes there when
 * the node answers: `useAct` first waits until each query of the old page
 * has its data again, also the slow ones such as the list of repositories.
 */
export function useStart<A, R>(fn: (a: A) => Promise<R>, view?: (r: R) => ThreadView | undefined) {
  const qc = useQueryClient();
  const off = useReach() !== 'live';
  const m = useMutation({ mutationFn: guarded(fn), onSuccess: started(qc, view) });
  return { ...m, blocked: m.isPending || off };
}

/** What [`useStart`] does with the answer: the thread page has its data at once. */
export function started<R>(qc: QueryClient, view?: (r: R) => ThreadView | undefined) {
  return (r: R): void => {
    const v = view?.(r);
    if (v) qc.setQueryData(keys.thread(v.thread.space, v.thread.id), v);
    void qc.invalidateQueries();
  };
}

/** Inbox items that wait for the person: not resolved, not snoozed. */
export function needsYou(items: InboxItem[] | undefined, now = Date.now()): InboxItem[] {
  return (items ?? []).filter((i) => i.resolved == null && (i.snoozed_until ?? 0) <= now);
}

/** Archives a thread for this person, or puts it back: other people keep it in their lists. */
export function useArchive() {
  return useAct(({ space, id, on }: { space: string; id: string; on: boolean }) => {
    const params = { path: { space, id } };
    return call(on ? api.POST('/s/{space}/threads/{id}/archive', { params }) : api.POST('/s/{space}/threads/{id}/unarchive', { params }));
  });
}

export function isActive(t: Thread): boolean {
  return t.state === 'running' || t.state === 'needs_you';
}
