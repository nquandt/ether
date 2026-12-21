import { describe, expect, it } from 'vitest';
import { azureAccount, credentialLine, emptyForm, formKey, moveEffect, moveLine, showNudge, storeLine, toCandidate, type StorageForm } from './storage';

const form = (p: Partial<StorageForm>): StorageForm => ({ ...emptyForm, azureAuth: 'sas', ...p });
const idle = { state: 'idle', step: '', copied: 0, total: 0, warnings: [] };

describe('toCandidate', () => {
  it('builds an Azure location with the SAS only in the credential', () => {
    const r = toCandidate(
      form({
        account: 'https://Acct1.blob.core.windows.net/',
        container: '/ether/',
        sas: '?sv=2024&sp=racwdl&sig=abc',
      }),
    );
    expect(r).toEqual({
      candidate: {
        location: 'azure+https://acct1.blob.core.windows.net/ether',
        credential: { kind: 'azure_sas', sas: 'sv=2024&sp=racwdl&sig=abc' },
      },
    });
  });

  it('takes a whole SAS URL and keeps only the token', () => {
    const r = toCandidate(
      form({
        account: 'acct1',
        container: 'ether',
        sas: 'https://acct1.blob.core.windows.net/ether?sp=r&sig=x',
      }),
    );
    expect('candidate' in r && r.candidate.credential).toEqual({
      kind: 'azure_sas',
      sas: 'sp=r&sig=x',
    });
  });

  it('uses the account key when asked', () => {
    const r = toCandidate(
      form({
        account: 'acct1',
        container: 'ether',
        azureAuth: 'key',
        accountKey: ' a2V5 ',
      }),
    );
    expect('candidate' in r && r.candidate.credential).toEqual({
      kind: 'azure_key',
      account_key: 'a2V5',
    });
  });

  it('says what is missing, in form order', () => {
    expect(toCandidate(form({}))).toEqual({ missing: 'the storage account' });
    expect(toCandidate(form({ account: 'acct1' }))).toEqual({
      missing: 'the container',
    });
    expect(toCandidate(form({ account: 'acct1', container: 'c' }))).toEqual({
      missing: 'the SAS token',
    });
    expect(toCandidate(form({ account: 'acct1', container: 'c', sas: 'sv=1' }))).toEqual({ missing: 'a SAS token with a signature (sig=…)' });
    expect(toCandidate(form({ account: 'bad name', container: 'c' }))).toEqual({
      missing: 'a storage account name of 3 to 24 letters and digits',
    });
  });

  it('builds an R2 location with region auto', () => {
    const r = toCandidate(
      form({
        provider: 'r2',
        r2Account: 'ABC123',
        container: 'ether',
        accessKeyId: 'id',
        secretAccessKey: 'secret',
      }),
    );
    expect(r).toEqual({
      candidate: {
        location: 's3+https://abc123.r2.cloudflarestorage.com/ether?region=auto',
        credential: {
          kind: 's3',
          access_key_id: 'id',
          secret_access_key: 'secret',
        },
      },
    });
  });

  it('builds an S3 location from an endpoint, bucket and region', () => {
    const r = toCandidate(
      form({
        provider: 's3',
        endpoint: 's3.eu-west-1.amazonaws.com/',
        container: 'ether',
        region: 'eu-west-1',
        accessKeyId: 'id',
        secretAccessKey: 's',
      }),
    );
    expect('candidate' in r && r.candidate.location).toBe('s3+https://s3.eu-west-1.amazonaws.com/ether?region=eu-west-1');
    expect(
      toCandidate(
        form({
          provider: 's3',
          endpoint: 'http://127.0.0.1:9000',
          container: 'b',
          accessKeyId: 'id',
        }),
      ),
    ).toEqual({
      missing: 'the secret access key',
    });
  });

  it('builds an Entra location with no secret: the IDs go in the URL on the node', () => {
    const f = { ...emptyForm, account: 'acct1', container: 'ether' };
    expect(emptyForm.azureAuth).toBe('entra');
    expect(toCandidate(f)).toEqual({ missing: 'the tenant ID' });
    expect(toCandidate({ ...f, tenantId: 't-1' })).toEqual({ missing: 'the client ID' });
    expect(toCandidate({ ...f, tenantId: ' t-1 ', clientId: 'c-1' })).toEqual({
      candidate: {
        location: 'azure+https://acct1.blob.core.windows.net/ether',
        credential: { kind: 'entra', mode: 'federated', tenant_id: 't-1', client_id: 'c-1' },
      },
    });
    expect(toCandidate({ ...f, entraMode: 'managed' })).toEqual({
      candidate: {
        location: 'azure+https://acct1.blob.core.windows.net/ether',
        credential: { kind: 'entra', mode: 'managed', tenant_id: null, client_id: null },
      },
    });
    expect(toCandidate({ ...f, tenantId: 't&x=1', clientId: 'c' })).toEqual({ missing: 'IDs of letters, digits and dashes' });
  });

  it('names how the store signs in', () => {
    expect(
      credentialLine({
        credential: 'entra',
        entra: { mode: 'federated', tenant_id: 't-1', client_id: 'c-1' },
      }),
    ).toBe('Entra · federated · tenant t-1 · client c-1');
    expect(credentialLine({ credential: 'sas', entra: null })).toBe('SAS token');
    expect(credentialLine({ credential: null, entra: null })).toBeNull();
  });

  it('never puts a secret in the location', () => {
    for (const f of [
      form({ account: 'acct1', container: 'c', sas: 'sp=r&sig=SECRET1' }),
      form({
        account: 'acct1',
        container: 'c',
        azureAuth: 'key',
        accountKey: 'SECRET1',
      }),
      form({
        provider: 'r2',
        r2Account: 'a1',
        container: 'c',
        accessKeyId: 'SECRET1',
        secretAccessKey: 'SECRET1',
      }),
    ]) {
      const r = toCandidate(f);
      expect('candidate' in r && r.candidate.location).not.toContain('SECRET1');
    }
  });
});

describe('form state', () => {
  it('reads an account name from a name or a URL', () => {
    expect(azureAccount('Acct1')).toBe('acct1');
    expect(azureAccount('acct1.blob.core.windows.net')).toBe('acct1');
  });

  it('changes the key when the target or credential changes, so a passed test no longer counts', () => {
    const a = form({ account: 'acct1', container: 'c', sas: 'sig=1' });
    expect(formKey(a)).toBe(formKey({ ...a }));
    expect(formKey(a)).not.toBe(formKey({ ...a, container: 'd' }));
    expect(formKey(a)).not.toBe(formKey({ ...a, sas: 'sig=2' }));
    expect(formKey(form({}))).toBe('');
  });

  it('shows the nudge only for a folder store that the person did not dismiss', () => {
    expect(showNudge({ only_here: true }, false)).toBe(true);
    expect(showNudge({ only_here: true }, true)).toBe(false);
    expect(showNudge({ only_here: false }, false)).toBe(false);
    expect(showNudge(undefined, false)).toBe(false);
  });

  it('names the effect of a move', () => {
    const t = moveEffect({ location: '/data', only_here: true }, 'azure+https://a.blob.core.windows.net/c');
    expect(t).toContain('copies the data to azure+https://a.blob.core.windows.net/c');
    expect(t).toContain('The folder stays as it is');
  });

  it('says how a move goes', () => {
    expect(moveLine(idle)).toBeNull();
    expect(
      moveLine({
        ...idle,
        state: 'running',
        step: 'copying',
        copied: 3,
        total: 10,
      }),
    ).toBe('Moving: copying (3 of 10)');
    expect(moveLine({ ...idle, state: 'done', to: 'x' })).toBe('Moved to x.');
    expect(
      moveLine({
        ...idle,
        state: 'failed',
        error: 'the credential was refused',
      }),
    ).toBe('The move failed; the data stays where it was. the credential was refused');
  });
});

describe('storeLine', () => {
  const now = new Date(2026, 11, 20, 15, 0).getTime();
  const cloud = {
    location: 'azure+https://acct.blob.core.windows.net/ether',
    only_here: false,
    in_sync: true,
  };
  it('names the location and the last copy', () => {
    expect(storeLine({ ...cloud, last_ship: now - 2 * 60_000 }, now)).toBe(
      'azure+https://acct.blob.core.windows.net/ether · last copy 2m ago',
    );
    expect(storeLine({ ...cloud, last_ship: now - 1_000 }, now)).toBe(
      'azure+https://acct.blob.core.windows.net/ether · last copy just now',
    );
  });
  it('says when no copy was made yet', () => {
    expect(storeLine({ ...cloud, in_sync: false, last_ship: null }, now)).toBe(
      'azure+https://acct.blob.core.windows.net/ether · no copy yet',
    );
    expect(storeLine({ ...cloud, last_ship: null }, now)).toBe(
      'azure+https://acct.blob.core.windows.net/ether · up to date',
    );
  });
  it('says a folder is on this computer only', () => {
    expect(
      storeLine(
        {
          location: 'data/bucket',
          only_here: true,
          in_sync: true,
          last_ship: null,
        },
        now,
      ),
    ).toBe('data/bucket · on this computer only');
  });
});
