import type { components } from '../api/schema';
import { agoWords } from './format';

type S = components['schemas'];
export type Candidate = S['Candidate'];
export type Credential = S['Credential'];
export type MoveState = S['MoveState'];
export type StorageInfo = S['StorageInfo'];
export type CheckReport = S['CheckReport'];

export type Provider = 'azure' | 'r2' | 's3';
export type AzureAuth = 'entra' | 'sas' | 'key';
export type EntraMode = 'managed' | 'federated';

/** The storage form: one set of fields, the provider picks which count. */
export type StorageForm = {
  provider: Provider;
  /** Azure: the account name or its blob URL. */
  account: string;
  /** Azure: the container. R2 and S3: the bucket. */
  container: string;
  azureAuth: AzureAuth;
  /** Entra: a managed identity of the Azure resource, or federation with this Ether's issuer. */
  entraMode: EntraMode;
  /** Entra: the directory (tenant) ID. */
  tenantId: string;
  /** Entra: the app registration's client ID, or a user-assigned identity's. */
  clientId: string;
  sas: string;
  accountKey: string;
  /** R2: the Cloudflare account ID. */
  r2Account: string;
  /** S3: the endpoint, e.g. https://s3.eu-west-1.amazonaws.com. */
  endpoint: string;
  region: string;
  accessKeyId: string;
  secretAccessKey: string;
};

export const emptyForm: StorageForm = {
  provider: 'azure',
  account: '',
  container: '',
  azureAuth: 'entra',
  entraMode: 'federated',
  tenantId: '',
  clientId: '',
  sas: '',
  accountKey: '',
  r2Account: '',
  endpoint: '',
  region: '',
  accessKeyId: '',
  secretAccessKey: '',
};

export const providerName: Record<Provider, string> = {
  azure: 'Azure Blob',
  r2: 'Cloudflare R2',
  s3: 'S3-compatible',
};

/** An Azure account name from a name or a URL like https://acct.blob.core.windows.net/. */
export function azureAccount(v: string): string {
  const t = v.trim();
  const m = /^(?:https?:\/\/)?([^./]+)\.blob\.core\.windows\.net\/?$/i.exec(t);
  return (m?.[1] ?? t).toLowerCase();
}

export const entraModeName: Record<EntraMode, string> = {
  federated: 'Federated (this Ether is the issuer)',
  managed: 'Managed identity (the node runs on Azure)',
};

const idOk = (v: string) => /^[A-Za-z0-9._-]+$/.test(v);

/**
 * How the store signs in, for the Storage group: "Entra · federated ·
 * tenant …", "SAS token", or null for a folder.
 */
export function credentialLine(info: Pick<StorageInfo, 'credential' | 'entra'>): string | null {
  const e = info.entra;
  if (e) {
    const parts = ['Entra', e.mode];
    if (e.tenant_id) parts.push(`tenant ${e.tenant_id}`);
    if (e.client_id) parts.push(`client ${e.client_id}`);
    return parts.join(' · ');
  }
  const words: Record<string, string> = {
    sas: 'SAS token',
    account_key: 'Account key',
    access_key: 'Access key',
    environment: "From the node's environment",
  };
  return info.credential ? (words[info.credential] ?? info.credential) : null;
}

const bucketPart = (v: string) => v.trim().replace(/^\/+|\/+$/g, '');

/**
 * The location and credential that the form describes, or what is missing.
 * Secrets go only in the credential, never in the location.
 */
export function toCandidate(f: StorageForm): { candidate: Candidate } | { missing: string } {
  const bucket = bucketPart(f.container);
  if (f.provider === 'azure') {
    const account = azureAccount(f.account);
    if (!account) return { missing: 'the storage account' };
    if (!/^[a-z0-9]{3,24}$/.test(account))
      return {
        missing: 'a storage account name of 3 to 24 letters and digits',
      };
    if (!bucket) return { missing: 'the container' };
    const location = `azure+https://${account}.blob.core.windows.net/${bucket}`;
    if (f.azureAuth === 'entra') {
      const tenant = f.tenantId.trim();
      const client = f.clientId.trim();
      const federated = f.entraMode === 'federated';
      if (federated && !tenant) return { missing: 'the tenant ID' };
      if (federated && !client) return { missing: 'the client ID' };
      if ((tenant && !idOk(tenant)) || (client && !idOk(client)))
        return { missing: 'IDs of letters, digits and dashes' };
      return {
        candidate: {
          location,
          credential: {
            kind: 'entra',
            mode: f.entraMode,
            tenant_id: tenant || null,
            client_id: client || null,
          },
        },
      };
    }
    if (f.azureAuth === 'sas') {
      const sas = f.sas.trim().replace(/^.*\?/, '');
      if (!sas) return { missing: 'the SAS token' };
      if (!/(^|&)sig=/.test(sas)) return { missing: 'a SAS token with a signature (sig=…)' };
      return {
        candidate: { location, credential: { kind: 'azure_sas', sas } },
      };
    }
    const key = f.accountKey.trim();
    if (!key) return { missing: 'the account key' };
    return {
      candidate: {
        location,
        credential: { kind: 'azure_key', account_key: key },
      },
    };
  }
  let location: string;
  if (f.provider === 'r2') {
    const id = f.r2Account.trim().toLowerCase();
    if (!id) return { missing: 'the Cloudflare account ID' };
    if (!/^[a-z0-9]+$/.test(id)) return { missing: 'an account ID of letters and digits' };
    if (!bucket) return { missing: 'the bucket' };
    location = `s3+https://${id}.r2.cloudflarestorage.com/${bucket}?region=auto`;
  } else {
    let endpoint = f.endpoint.trim().replace(/\/+$/, '');
    if (!endpoint) return { missing: 'the endpoint' };
    if (!/^https?:\/\//i.test(endpoint)) endpoint = `https://${endpoint}`;
    if (!bucket) return { missing: 'the bucket' };
    const region = f.region.trim();
    location = `s3+${endpoint}/${bucket}${region ? `?region=${encodeURIComponent(region)}` : ''}`;
  }
  const id = f.accessKeyId.trim();
  const secret = f.secretAccessKey.trim();
  if (!id) return { missing: 'the access key ID' };
  if (!secret) return { missing: 'the secret access key' };
  return {
    candidate: {
      location,
      credential: { kind: 's3', access_key_id: id, secret_access_key: secret },
    },
  };
}

/** A key that changes when the form describes another target: a passed test then no longer counts. */
export function formKey(f: StorageForm): string {
  const c = toCandidate(f);
  return 'candidate' in c ? JSON.stringify(c.candidate) : '';
}

/** What the Move confirm says. */
export function moveEffect(info: Pick<StorageInfo, 'location' | 'only_here'>, to: string): string {
  return (
    `Ether copies the data to ${to} and uses it from then on. Threads that run keep going; writes wait a moment. ` +
    `${info.only_here ? 'The folder' : 'The old store'} stays as it is, and you can delete it later. ` +
    'Other computers that join later need this storage.'
  );
}

/** The line under the Storage group while a move runs or after it. */
export function moveLine(m: MoveState): string | null {
  if (m.state === 'running') {
    const count = m.total > 0 ? ` (${m.copied} of ${m.total})` : '';
    return `Moving: ${m.step}${count}`;
  }
  if (m.state === 'done') return `Moved to ${m.to ?? 'the new storage'}.`;
  if (m.state === 'failed') return `The move failed; the data stays where it was. ${m.error ?? ''}`.trim();
  return null;
}

/** Show the nudge: the data is only here, and this person did not dismiss it. */
export function showNudge(info: Pick<StorageInfo, 'only_here'> | undefined, dismissed: boolean | undefined): boolean {
  return !!info?.only_here && !dismissed;
}

/**
 * The Store row of the first-run page (row 9, FirstRunWho): where the data
 * is and how fresh the copy is. "azure+https://…/ether · last copy 2m ago";
 * a folder says the data is on this computer only.
 */
export function storeLine(
  info: Pick<StorageInfo, 'location' | 'only_here' | 'in_sync' | 'last_ship'>,
  now = Date.now(),
): string {
  if (info.only_here) return `${info.location} · on this computer only`;
  const fresh = info.last_ship
    ? `last copy ${agoWords(info.last_ship, now)}`
    : info.in_sync
      ? 'up to date'
      : 'no copy yet';
  return `${info.location} · ${fresh}`;
}
