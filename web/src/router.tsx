import { createRootRoute, createRoute, createRouter } from '@tanstack/react-router';
import { Root } from './shell/Root';
import { Home, ThreadsPage } from './pages/Home';
import { Claim } from './pages/SignIn';
import { ThreadPage } from './pages/Thread';
import { FilePage } from './pages/File';
import { InboxPage } from './pages/Inbox';
import { ProjectPage } from './pages/Project';
import { WorkPage } from './pages/Work';
import { WorkItemPage } from './pages/WorkItem';
import { SpacePage } from './pages/Space';
import { SetupTokenPage } from './pages/SetupToken';
import { AgentsPage } from './pages/Agents';
import { GoOnce, useProjectLink } from './shell/places';
import { SettingsPage } from './pages/settings/Settings';
import { PairApprovePage } from './ui/pairing';
import { DirectoryPage } from './pages/Directory';
import { ArchivedPage, SearchPage } from './pages/Search';

const rootRoute = createRootRoute({ component: Root });

const str = (v: unknown) => (typeof v === 'string' && v ? v : undefined);

const home = createRoute({
  getParentRoute: () => rootRoute,
  path: '/',
  /** `agent`: "Ask <agent>", the composer starts with that agent. `github_app`: back from GitHub (`GithubAppNote`). */
  validateSearch: (s: Record<string, unknown>): { agent?: string; github_app?: string; tag?: string[] } => ({
    agent: str(s.agent),
    github_app: str(s.github_app),
    tag: Array.isArray(s.tag) ? s.tag.filter((x): x is string => typeof x === 'string') : str(s.tag) ? [str(s.tag)!] : undefined,
  }),
  component: Home,
});

export const claimRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/claim',
  validateSearch: (s: Record<string, unknown>): { code?: string } => ({ code: str(s.code) }),
  component: Claim,
});

/** The sign-in page with a code: the link of an owner sign-in code or an
 * invite, once the deployment has an owner. */
export const signInRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/sign-in',
  validateSearch: (s: Record<string, unknown>): { code?: string } => ({ code: str(s.code) }),
  component: Claim,
});

/** The approval page that the QR code of a new device opens. */
const pair = createRoute({ getParentRoute: () => rootRoute, path: '/pair/$id', component: PairApprovePage });

const threads = createRoute({
  getParentRoute: () => rootRoute,
  path: '/threads',
  /** `in`: one place only, a project's ID or "space". */
  validateSearch: (s: Record<string, unknown>): { in?: string; tag?: string[] } => ({
    in: str(s.in),
    tag: Array.isArray(s.tag) ? s.tag.filter((x): x is string => typeof x === 'string') : str(s.tag) ? [str(s.tag)!] : undefined,
  }),
  component: ThreadsPage,
});

export const threadRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/threads/$space/$id',
  /** `file`: a saved file that is open next to the conversation. */
  validateSearch: (s: Record<string, unknown>): { file?: string } => ({ file: str(s.file) }),
  component: ThreadPage,
});

/** One file that a run of the thread saved; `file` is one version of it. */
const file = createRoute({ getParentRoute: () => rootRoute, path: '/threads/$space/$id/files/$file', component: FilePage });

const inbox = createRoute({ getParentRoute: () => rootRoute, path: '/inbox', component: InboxPage });
const work = createRoute({
  getParentRoute: () => rootRoute,
  path: '/work',
  validateSearch: (s: Record<string, unknown>): { in?: string; item?: string } => ({ in: str(s.in), item: str(s.item) }),
  component: WorkPage,
});
/** The full page of one work item. The peek of a list has the same content. */
const workItem = createRoute({ getParentRoute: () => rootRoute, path: '/work/$item', component: WorkItemPage });
const space = createRoute({ getParentRoute: () => rootRoute, path: '/space', component: SpacePage });

export const projectRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/projects/$id/$tab',
  /** `after`: the imported thread that a new thread goes on from. */
  validateSearch: (s: Record<string, unknown>): { item?: string; view?: string; new?: string; ask?: string; after?: string; tag?: string[] } => ({
    item: str(s.item),
    tag: Array.isArray(s.tag) ? s.tag.filter((x): x is string => typeof x === 'string') : str(s.tag) ? [str(s.tag)!] : undefined,
    view: str(s.view),
    new: str(s.new),
    ask: str(s.ask),
    after: str(s.after),
  }),
  component: ProjectPage,
});

/** A page of a project's Settings tab. */
const projectSettings = createRoute({
  getParentRoute: () => rootRoute,
  path: '/projects/$id/settings/$page',
  component: ProjectPage,
});

const projectIndex = createRoute({
  getParentRoute: () => rootRoute,
  path: '/projects/$id',
  component: function ProjectIndex() {
    const { id } = projectIndex.useParams();
    const link = useProjectLink();
    return <GoOnce key={id} to={link(id)} />;
  },
});

export const searchRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/search',
  validateSearch: (s: Record<string, unknown>): { q?: string; kind?: string; from?: string; to?: string; tag?: string[] } => ({
    q: str(s.q),
    tag: Array.isArray(s.tag) ? s.tag.filter((x): x is string => typeof x === 'string') : str(s.tag) ? [str(s.tag)!] : undefined,
    kind: str(s.kind),
    from: str(s.from),
    to: str(s.to),
  }),
  component: SearchPage,
});
const directory = createRoute({ getParentRoute: () => rootRoute, path: '/projects', component: DirectoryPage });
const archived = createRoute({ getParentRoute: () => rootRoute, path: '/archived', component: ArchivedPage });

const agents = createRoute({ getParentRoute: () => rootRoute, path: '/agents', component: AgentsPage });
export const agentRoute = createRoute({ getParentRoute: () => rootRoute, path: '/agents/$id', component: AgentsPage });
const settings = createRoute({ getParentRoute: () => rootRoute, path: '/settings', component: SettingsPage });
const settingsPage = createRoute({ getParentRoute: () => rootRoute, path: '/settings/$page', component: SettingsPage });

const setupToken = createRoute({ getParentRoute: () => rootRoute, path: '/setup/token', component: SetupTokenPage });

const routeTree = rootRoute.addChildren([
  setupToken,
  home,
  claimRoute,
  signInRoute,
  pair,
  threads,
  threadRoute,
  file,
  inbox,
  work,
  workItem,
  space,
  projectRoute,
  projectSettings,
  projectIndex,
  agents,
  agentRoute,
  settings,
  settingsPage,
  searchRoute,
  directory,
  archived,
]);

export const router = createRouter({ routeTree, defaultPreload: false });

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router;
  }
}
