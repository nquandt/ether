import createClient from 'openapi-fetch';
import type { components, paths } from './schema';
import { isCompany } from '../lib/company';
import { AccessError, accessFetch, probeOnce } from '../pwa/access';

export type S = components['schemas'];
export type Person = S['Person'];
export type Deployment = S['Deployment'];
export type MeInfo = S['MeInfo'];
export type SetupState = S['SetupState'];
export type Backend = S['Backend'];
export type BackendKind = S['BackendKind'];
export type AzureMode = S['AzureMode'];
export type GitConn = S['GitConn'];
export type PrivateFeed = S['PrivateFeed'];
export type PublicHost = S['PublicHost'];
export type PublicHostChange = S['PublicHostChange'];
export type PublicHostSettings = S['PublicHostSettings'];
export type DirectoryEntry = S['DirectoryEntry'];
export type Repo = S['Repo'];
export type Project = S['Project'];
export type Agent = S['Agent'];
/** An agent in the lists: with the work that this person may see. */
export type ListedAgent = S['ListedAgent'];
export type Thread = S['Thread'];
/** A thread in this person's lists: `archived` is theirs alone. */
export type ListedThread = S['ListedThread'];
export type ThreadView = S['ThreadView'];
export type MoveDetails = S['MoveDetails'];
export type ThreadCopyPreview = S['CopyDetails'];
export type ThreadCopyRequest = S['CopyRequest'];
export type HelperInfo = S['HelperInfo'];
export type ParentThread = S['ParentThread'];
/** One version of a file that a run saved for people. */
export type ThreadFile = S['ThreadFile'];
export type Message = S['Message'];
export type Run = S['Run'];
export type Step = S['Step'];
export type Start = S['Start'];
/** A computer of the person where a local session can start. */
export type Computer = S['Computer'];
export type StartNow = S['WebStartNow'];
export type ProjectSandbox = S['ProjectSandbox'];
export type SandboxLimits = S['SandboxLimits'];
export type StartStep = S['StartStep'];
export type PrRef = S['PrRef'];
export type WorkItem = S['WorkItem'];
/** Where a project takes its work items from, and how the last read went. */
export type WorkSourceView = S['WorkSourceView'];
/** A work item in the lists: with its assignee, its cost and how far its newest run is. */
export type ListedItem = S['ListedItem'];
export type Assignee = S['Assignee'];
export type ItemState = S['ItemState'];
export type InboxItem = S['InboxItem'];
/** A write of the Assistant that waits for the person. */
export type ToolCard = S['ToolCard'];
export type WorkComment = S['WorkComment'];
export type NodesView = S['NodesView'];
export type NodeInfo = S['NodeInfo'];
export type PiLogin = S['PiLogin'];
export type Mode = S['Mode'];
export type Schedule = S['Schedule'];
export type Trigger = S['Trigger'];
export type OutsideItem = S['OutsideItem'];
export type MissedRun = S['MissedRun'];
export type LateEvent = S['LateEvent'];
export type EventKind = S['EventKind'];
export type OidcInfo = S['OidcInfo'];
export type Device = S['Device'];
export type AuditEntry = S['AuditEntry'];
export type AuditFilter = Omit<NonNullable<paths['/audit']['get']['parameters']['query']>, 'cursor' | 'limit'>;
export type RemovalPlan = S['RemovalPlan'];
export type PairRequest = S['PairRequest'];
export type PairStart = S['PairStart'];
export type PairStatus = S['PairStatus'];

/** One probe at a time: many calls fail together when a sign-in runs out. */
let probing: ReturnType<typeof probeOnce> | null = null;

// The API calls follow no redirect: a sign-in proxy whose session ran out
// gives an AccessError, not a lost connection (see pwa/access.ts).
const fetchApi =
  typeof window === 'undefined'
    ? undefined
    : accessFetch({
        fetch: (r) => globalThis.fetch(r),
        origin: window.location.origin,
        host: window.location.host,
        online: () => navigator.onLine !== false,
        probe: () =>
          (probing ??= probeOnce(window.location.origin).finally(() => {
            probing = null;
          })),
      });

export const api = createClient<paths>({ baseUrl: '/api/v1', credentials: 'same-origin', fetch: fetchApi });

/** An error answer of the API (`{code, message}`), with its HTTP status. */
export class ApiError extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
    /** With 409 `changed`: the object as it is now. */
    public current?: unknown,
  ) {
    super(message);
  }
}

/** The node did not answer at all, or a proxy in front of it failed. */
export function isOffline(e: unknown): boolean {
  if (e instanceof ApiError) return e.status === 502 || e.status === 504 || e.code === 'unavailable';
  return e instanceof TypeError;
}

export function errorText(e: unknown): string {
  if (e instanceof AccessError) return `${e.message} Sign in again.`;
  // The API says which node or space does not answer; a person in a company
  // can do nothing with that. "Ether starts just now" names none.
  if (e instanceof ApiError && e.code === 'unavailable' && isCompany() && !e.message.startsWith('Ether ')) return 'Ether cannot do this just now. Try again in a moment.';
  if (e instanceof ApiError) return e.message;
  if (e instanceof TypeError) return isCompany() ? 'Ether did not answer. Try again in a moment.' : 'Ether did not answer. Is a node on?';
  return e instanceof Error ? e.message : String(e);
}

type Result<T> = { data?: T; error?: unknown; response: Response };

/** Unwraps an openapi-fetch result: the data, or an ApiError. */
export async function call<T>(p: Promise<Result<T>>): Promise<T> {
  const { data, error, response } = await p;
  if (!response.ok) {
    const body = (error ?? {}) as { code?: string; message?: string; current?: unknown };
    throw new ApiError(
      response.status,
      body.code ?? 'error',
      body.message ?? `${response.status} ${response.statusText}`,
      body.current,
    );
  }
  return data as T;
}
