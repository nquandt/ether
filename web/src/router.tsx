import { createRootRoute, createRoute, createRouter, Navigate } from '@tanstack/react-router';
import { Root } from './shell/Root';
import { Home, ThreadsPage } from './pages/Home';
import { Claim } from './pages/SignIn';
import { ThreadPage } from './pages/Thread';
import { InboxPage } from './pages/Inbox';
import { ProjectPage } from './pages/Project';
import { WorkPage } from './pages/Work';
import { SpacePage } from './pages/Space';
import { AgentsPage } from './pages/Agents';
import { NodesPage } from './pages/Nodes';
import { useSetup } from './api/hooks';
import { GoOnce, useProjectLink } from './shell/places';
import { SettingsPage } from './pages/Settings';
import { PairApprovePage } from './ui/pairing';
import { ArchivedPage, SearchPage } from './pages/Search';

const rootRoute = createRootRoute({ component: Root });

const str = (v: unknown) => (typeof v === 'string' && v ? v : undefined);

const home = createRoute({ getParentRoute: () => rootRoute, path: '/', component: Home });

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
  validateSearch: (s: Record<string, unknown>): { in?: string } => ({ in: str(s.in) }),
  component: ThreadsPage,
});

export const threadRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/threads/$space/$id',
  component: ThreadPage,
});

const inbox = createRoute({ getParentRoute: () => rootRoute, path: '/inbox', component: InboxPage });
const work = createRoute({
  getParentRoute: () => rootRoute,
  path: '/work',
  validateSearch: (s: Record<string, unknown>): { in?: string; item?: string } => ({ in: str(s.in), item: str(s.item) }),
  component: WorkPage,
});
const space = createRoute({ getParentRoute: () => rootRoute, path: '/space', component: SpacePage });

export const projectRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/projects/$id/$tab',
  validateSearch: (s: Record<string, unknown>): { item?: string; view?: string; new?: string; ask?: string } => ({
    item: str(s.item),
    view: str(s.view),
    new: str(s.new),
    ask: str(s.ask),
  }),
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
  validateSearch: (s: Record<string, unknown>): { q?: string; kind?: string; from?: string; to?: string } => ({
    q: str(s.q),
    kind: str(s.kind),
    from: str(s.from),
    to: str(s.to),
  }),
  component: SearchPage,
});
const archived = createRoute({ getParentRoute: () => rootRoute, path: '/archived', component: ArchivedPage });

const agents = createRoute({ getParentRoute: () => rootRoute, path: '/agents', component: AgentsPage });
export const agentRoute = createRoute({ getParentRoute: () => rootRoute, path: '/agents/$id', component: AgentsPage });
/** The Nodes page, or Settings in a company's deployment, which has none. */
function NodesRoute() {
  const setup = useSetup();
  if (setup.data?.entra) return <Navigate to="/settings" replace />;
  return setup.isPending ? null : <NodesPage />;
}
const nodes = createRoute({ getParentRoute: () => rootRoute, path: '/nodes', component: NodesRoute });
const settings = createRoute({ getParentRoute: () => rootRoute, path: '/settings', component: SettingsPage });

const routeTree = rootRoute.addChildren([
  home,
  claimRoute,
  signInRoute,
  pair,
  threads,
  threadRoute,
  inbox,
  work,
  space,
  projectRoute,
  projectIndex,
  agents,
  agentRoute,
  nodes,
  settings,
  searchRoute,
  archived,
]);

export const router = createRouter({ routeTree, defaultPreload: false });

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router;
  }
}
