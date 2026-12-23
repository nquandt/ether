import { agoWords, plural } from './format';

/** The parts of a backend that its row shows. */
export type BackendLike = {
  name: string;
  kind: string;
  account?: string | null;
  provider?: string | null;
  base_url?: string | null;
  person?: string | null;
  default_model: string;
  models: string[];
};

/** The host of an endpoint URL, or the URL itself if it does not parse. */
function host(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

/**
 * The title and detail line of a model row: the name (the kind if the name
 * is only the kind), then kind · account or scope · default model · N models.
 * The kind is not said twice, and "N models" only when there is more than
 * one.
 */
export function backendRow(b: BackendLike, kindName: string, me?: string): { title: string; detail: string } {
  const name = b.name.trim();
  const sameAsKind = !name || name.toLowerCase() === kindName.toLowerCase();
  const parts: string[] = [];
  if (!sameAsKind) parts.push(kindName);
  const who = b.account ?? b.provider ?? (b.base_url ? host(b.base_url) : null);
  if (who && who.toLowerCase() !== name.toLowerCase()) parts.push(who);
  if (b.person) parts.push(b.person === me ? 'Personal · you' : 'Personal');
  if (b.default_model) parts.push(b.default_model);
  if (b.models.length > 1) parts.push(plural(b.models.length, 'model'));
  return { title: sameAsKind ? kindName : name, detail: parts.join(' · ') };
}

/** The texts of the two connections to Azure OpenAI in the model form. */
export const azureForms = {
  foundry: {
    label: 'Direct to Foundry',
    endpoint: 'https://<resource>.openai.azure.com',
    endpointHint: 'The endpoint of the Foundry or Azure OpenAI resource.',
    model: 'Deployment name',
    modelHint: 'The name of the deployment in Azure.',
    role: 'Cognitive Services OpenAI User on the Foundry resource',
  },
  ai_gateway: {
    label: 'Azure AI Gateway',
    endpoint: 'https://<gateway>.ai.gateway.azure.com/default/models/openai/v1/responses',
    endpointHint: "The Responses URL of the alias in the gateway's catalog.",
    model: 'Alias',
    modelHint: 'The alias that the gateway publishes. It must list the Responses API.',
    role: 'AI Gateway Models User on the alias',
  },
} as const;

/** The known Azure model with the name of a deployment or alias, or ''. */
export function azureModel(name: string, known: readonly string[]): string {
  const n = name.trim().toLowerCase();
  return known.find((m) => m === n) ?? '';
}

/** "Joined 2h ago", "Joined yesterday", "Joined just now". */
export function joined(created: number, now = Date.now()): string {
  const a = agoWords(created, now);
  return a ? `Joined ${a}` : '';
}

/** Names in a sentence: "Rook", "Rook and Kit", "Rook, Kit and Moss". */
export function names(list: string[]): string {
  if (list.length <= 1) return list[0] ?? '';
  return `${list.slice(0, -1).join(', ')} and ${list[list.length - 1]}`;
}

/** What removing a shared model does to the agents that use it. */
export function removeModelEffect(backendId: string, agents: { name: string; backend: string }[]): string {
  const using = agents.filter((a) => a.backend === backendId).map((a) => a.name);
  if (using.length === 0) return 'No agent uses it. Threads that picked it use another model.';
  const verb = using.length === 1 ? 'uses' : 'use';
  return `${names(using)} ${verb} it and stop${using.length === 1 ? 's' : ''} working until you pick another model.`;
}

/**
 * A claim code as the node makes it: upper case, `XXXX-XXXX`. A code typed
 * without the dash, or with spaces, gets it back. Anything else is returned
 * trimmed and upper case, for the node to refuse.
 */
export function normalizeCode(raw: string): string {
  const s = raw.trim().toUpperCase().replace(/\s+/g, '');
  if (/^[A-Z0-9]{8}$/.test(s)) return `${s.slice(0, 4)}-${s.slice(4)}`;
  return s;
}

/** A code with the shape of a claim code, worth asking the node about. */
export function looksLikeCode(code: string): boolean {
  return /^[A-Z0-9]{4}-[A-Z0-9]{4}$/.test(code);
}

export type GitAuth = 'app' | 'pat' | 'user' | 'entra';
export type GitHostName = 'github' | 'azure_devops';

/**
 * The way the Git form opens on. On GitHub the GitHub App is the main path
 * (row 9, FirstRunSetup); on Azure DevOps a token, which works on every
 * install (Microsoft Entra only with Entra sign-in). Only an owner can
 * connect an app or Microsoft Entra, so anyone else gets a token.
 */
export function defaultGitAuth(owner: boolean, host: GitHostName = 'github'): GitAuth {
  return owner && host === 'github' ? 'app' : 'pat';
}

/** The ways an owner may pick from for a shared connection on a host. */
export function gitAuthOptions(host: GitHostName): { value: GitAuth; label: string }[] {
  return host === 'github'
    ? [
        { value: 'app', label: gitAuthLabel('app') },
        { value: 'pat', label: gitAuthLabel('pat') },
      ]
    : [
        { value: 'pat', label: gitAuthLabel('pat') },
        { value: 'entra', label: gitAuthLabel('entra') },
      ];
}

/**
 * The accounts and organizations that a Git connection covers. Nothing when
 * the node does not say it: to a member, and before the first use of a
 * connection from an older version.
 */
export function ownersText(g: { owners?: { name: string }[] | null }): string {
  if (!g.owners) return '';
  if (g.owners.length === 0) return 'Covers no organization yet';
  const all = g.owners.map((o) => o.name);
  return `Covers ${all.slice(0, 4).join(', ')}${all.length > 4 ? ` and ${all.length - 4} more` : ''}`;
}

/** How a Git connection signs in, in words. */
export function gitAuthLabel(auth: GitAuth): string {
  return auth === 'app' ? 'GitHub App' : auth === 'entra' ? 'Microsoft Entra' : auth === 'user' ? 'Signed in' : 'Token';
}

/** The GitHub Apps of this Ether that a person can sign in to GitHub with. */
export function signInApps<C extends { host: GitHostName; auth: GitAuth; person?: string | null }>(conns: C[]): C[] {
  return conns.filter((c) => c.host === 'github' && c.auth === 'app' && !c.person);
}

/**
 * Who acts on a Microsoft Entra connection: a project run as its agent's
 * Agent ID agent user, a personal run as the person.
 */
export function entraActsAs(): string {
  return 'Projects: Agent ID · Personal: your Microsoft account';
}

/** The Microsoft account line of "You": connected, or how to connect. */
export function microsoftLine(m: { keeps_accounts: boolean; connected: boolean; account?: string | null }): string {
  if (!m.keeps_accounts) return 'This Ether keeps no Microsoft sign-in, so your own threads cannot act as you on Azure DevOps.';
  if (m.connected) return `Connected${m.account ? ` as ${m.account}` : ''}: your own threads act as you on Azure DevOps.`;
  return 'Not connected: sign in again with Microsoft so that your own threads can act as you on Azure DevOps.';
}

/** A node row of "Nodes that hold my personal space". */
export type SpaceNodeRow = { id: string; name: string; on: boolean; detail: string; last: boolean };

/**
 * The rows of "Nodes that hold my personal space": every node, and whether
 * the person opted it in. A person from before the opt-in (no list yet)
 * counts the node that leads their space now. The last opted-in node cannot
 * be taken back.
 */
export function spaceNodeRows(
  nodes: { id: string; name: string; this_node: boolean; online: boolean; leads: string[] }[],
  space: string,
  list: string[] | null | undefined,
): SpaceNodeRow[] {
  const leader = nodes.find((n) => n.leads.includes(space))?.id;
  const chosen = list ?? (leader ? [leader] : []);
  return nodes.map((n) => {
    const on = chosen.includes(n.id);
    const parts = [n.this_node ? 'this node' : n.online ? 'online' : 'offline'];
    if (n.id === leader) parts.push('leads it now');
    return { id: n.id, name: n.name, on, detail: parts.join(' · '), last: on && chosen.length === 1 };
  });
}
