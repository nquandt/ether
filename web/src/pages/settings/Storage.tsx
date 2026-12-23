import { useState } from 'react';
import { api, call } from '../../api/client';
import { useAct, useStorage } from '../../api/hooks';
import { agoWords, capital } from '../../lib/format';
import {
  credentialLine,
  emptyForm,
  entraModeName,
  formKey,
  moveEffect,
  moveLine,
  providerName,
  showNudge,
  toCandidate,
  type CheckReport,
  type EntraMode,
  type Provider,
  type StorageForm,
} from '../../lib/storage';
import { useCtx } from '../../shell/me';
import { Confirm, ErrorLine, Field, Group, QueryState, Seg } from '../../ui/bits';
import { Picker } from '../../ui/Picker';
import { Card } from '../../ui/SettingsFrame';
import { AddButton } from './parts';

const kindText: Record<string, string> = { folder: 'A folder on this computer', azure: 'Azure Blob', s3: 'S3-compatible' };

/**
 * Where the data lives, and a move to cloud storage: pick a provider, fill
 * the short form, Test, then Move after a confirm. The secret goes to the
 * node once and never comes back.
 */
export function StorageCard() {
  const { me } = useCtx();
  const info = useStorage();
  const [open, setOpen] = useState(false);
  const d = info.data;
  const dismiss = useAct(() => call(api.PATCH('/me', { body: { storage_nudge_dismissed: true } })));
  const running = d?.move.state === 'running';
  const nudge = showNudge(d, me.person.storage_nudge_dismissed) && !running;
  const line = d ? moveLine(d.move) : null;
  return (
    <Card title="Storage">
      <p className="s-note">Where the threads, projects and settings of this Ether are kept. More than one computer needs cloud storage.</p>
      <div>
        <QueryState q={info} what="the storage" />
        {d && (
          <div className="f-kv">
            <span>Where</span>
            <span>{kindText[d.kind] ?? d.kind}</span>
            <span>Location</span>
            <span className="mono" title={d.location} style={{ fontSize: 13 }}>
              {d.location}
            </span>
            {credentialLine(d) && (
              <>
                <span>Sign-in</span>
                <span>{credentialLine(d)}</span>
              </>
            )}
            {d.entra?.issuer && (
              <>
                <span>Federation</span>
                <span className="mono" style={{ fontSize: 13 }}>
                  issuer {d.entra.issuer} · subject {d.entra.subject} · audience {d.entra.audience}
                </span>
              </>
            )}
            <span>Last saved</span>
            <span>{d.in_sync ? 'Up to date' : d.last_ship ? capital(agoWords(d.last_ship)) : 'Not yet'}</span>
          </div>
        )}
      </div>
      {d?.ship_error && <p className="err">Could not save to the storage: {d.ship_error}</p>}
      {nudge && <p className="s-note">Your data is only on this computer. Add cloud storage.</p>}
      {line && (
        <p className={d?.move.state === 'failed' ? 'err' : 's-note'} role="status">
          {line}
        </p>
      )}
      {d?.move.state === 'done' &&
        d.move.warnings.map((w) => (
          <p key={w} className="s-note">
            {w}
          </p>
        ))}
      <ErrorLine error={dismiss.error} />
      {d && (
        <div className="acts">
          <AddButton open={open} onClick={() => setOpen(!open)}>
            {d.only_here ? 'Add cloud storage' : 'Move to other storage'}
          </AddButton>
          {nudge && !open && (
            <button type="button" className="f-btn" disabled={dismiss.blocked} onClick={() => dismiss.mutate(undefined)}>
              Not now
            </button>
          )}
        </div>
      )}
      {d && open && <StorageMoveForm onDone={() => setOpen(false)} busy={running} onlyHere={d.only_here} current={d.location} />}
    </Card>
  );
}

function StorageMoveForm({ onDone, busy, onlyHere, current }: { onDone: () => void; busy: boolean; onlyHere: boolean; current: string }) {
  const [f, setF] = useState<StorageForm>(emptyForm);
  const [tested, setTested] = useState<{ key: string; report: CheckReport } | null>(null);
  const [asking, setAsking] = useState(false);
  const set = (p: Partial<StorageForm>) => setF({ ...f, ...p });
  const c = toCandidate(f);
  const candidate = 'candidate' in c ? c.candidate : null;
  const key = formKey(f);
  const report = tested && tested.key === key ? tested.report : null;
  const test = useAct(() => call(api.POST('/deployment/storage/test', { body: candidate! })));
  const move = useAct(() => call(api.POST('/deployment/storage/move', { body: candidate! })));
  const s3 = f.provider !== 'azure';
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        if (candidate) test.mutate(undefined, { onSuccess: (r) => setTested({ key, report: r }) });
      }}
    >
      <Group label="Provider">
        <span>
          <Seg<Provider>
            value={f.provider}
            options={(['azure', 'r2', 's3'] as const).map((p) => ({ value: p, label: providerName[p] }))}
            onChange={(p) => set({ provider: p })}
          />
        </span>
      </Group>
      {f.provider === 'azure' && (
        <>
          <Field label="Storage account" hint="The account name, or its URL: https://<account>.blob.core.windows.net">
            <input className="inp mono" value={f.account} onChange={(e) => set({ account: e.target.value })} autoComplete="off" />
          </Field>
          <Field label="Container">
            <input className="inp mono" value={f.container} onChange={(e) => set({ container: e.target.value })} autoComplete="off" />
          </Field>
          <Group label="Sign in with">
            <span>
              <Seg
                value={f.azureAuth}
                options={[
                  { value: 'entra', label: 'Microsoft Entra' },
                  { value: 'sas', label: 'SAS token' },
                  { value: 'key', label: 'Account key' },
                ]}
                onChange={(a) => set({ azureAuth: a })}
              />
            </span>
          </Group>
          {f.azureAuth === 'entra' ? (
            <>
              <Field
                label="Identity"
                hint="No secret is stored. Give the identity the Storage Blob Data Contributor role on the container."
              >
                <Picker<EntraMode>
                  label="Identity"
                  value={f.entraMode}
                  onChange={(m) => set({ entraMode: m })}
                  options={(['federated', 'managed'] as const).map((m) => ({ value: m, label: entraModeName[m] }))}
                />
              </Field>
              <Field
                label="Tenant ID"
                hint={f.entraMode === 'managed' ? 'Not needed for a managed identity.' : 'The directory (tenant) ID.'}
              >
                <input className="inp mono" value={f.tenantId} onChange={(e) => set({ tenantId: e.target.value })} autoComplete="off" />
              </Field>
              <Field
                label="Client ID"
                hint={
                  f.entraMode === 'managed'
                    ? 'Only for a user-assigned identity; empty for the system-assigned one.'
                    : 'The application (client) ID of the app registration with the federated credential.'
                }
              >
                <input className="inp mono" value={f.clientId} onChange={(e) => set({ clientId: e.target.value })} autoComplete="off" />
              </Field>
            </>
          ) : f.azureAuth === 'sas' ? (
            <Field label="SAS token" hint="A container SAS with read, add, create, write, delete and list. Stored as a secret.">
              <input className="inp mono" type="password" value={f.sas} onChange={(e) => set({ sas: e.target.value })} autoComplete="off" />
            </Field>
          ) : (
            <Field label="Account key" hint="Stored as a secret.">
              <input
                className="inp mono"
                type="password"
                value={f.accountKey}
                onChange={(e) => set({ accountKey: e.target.value })}
                autoComplete="off"
              />
            </Field>
          )}
        </>
      )}
      {f.provider === 'r2' && (
        <Field label="Account ID" hint="In the Cloudflare dashboard, on the R2 page.">
          <input className="inp mono" value={f.r2Account} onChange={(e) => set({ r2Account: e.target.value })} autoComplete="off" />
        </Field>
      )}
      {f.provider === 's3' && (
        <>
          <Field label="Endpoint" hint="For example https://s3.eu-west-1.amazonaws.com">
            <input
              className="inp mono"
              value={f.endpoint}
              onChange={(e) => set({ endpoint: e.target.value })}
              placeholder="https://"
              autoComplete="off"
            />
          </Field>
          <Field label="Region">
            <input className="inp mono" value={f.region} onChange={(e) => set({ region: e.target.value })} autoComplete="off" />
          </Field>
        </>
      )}
      {s3 && (
        <>
          <Field label="Bucket">
            <input className="inp mono" value={f.container} onChange={(e) => set({ container: e.target.value })} autoComplete="off" />
          </Field>
          <Field label="Access key ID">
            <input className="inp mono" value={f.accessKeyId} onChange={(e) => set({ accessKeyId: e.target.value })} autoComplete="off" />
          </Field>
          <Field label="Secret access key" hint="Stored as a secret.">
            <input
              className="inp mono"
              type="password"
              value={f.secretAccessKey}
              onChange={(e) => set({ secretAccessKey: e.target.value })}
              autoComplete="off"
            />
          </Field>
        </>
      )}
      {report && (
        <div role="status" className="s-note" style={{ display: 'flex', flexDirection: 'column', gap: 2 }}>
          {report.ok ? <b className="ok">The test passed.</b> : <b className="danger">The test failed: {report.error}</b>}
          {report.passed.length > 0 && <span>Passed: {report.passed.join(', ')}.</span>}
          {report.notes.map((n) => (
            <span key={n}>{n}</span>
          ))}
        </div>
      )}
      <ErrorLine error={test.error ?? move.error} />
      <div className="acts">
        <button className="f-btn" disabled={!candidate || test.blocked || busy}>
          {test.isPending ? 'Testing…' : 'Test'}
        </button>
        <button type="button" className="f-btn pri" disabled={!report?.ok || move.blocked || busy} onClick={() => setAsking(true)}>
          Move
        </button>
        <button type="button" className="f-btn" onClick={onDone}>
          Cancel
        </button>
      </div>
      {'missing' in c && <p className="s-note">Fill in {c.missing}.</p>}
      {candidate && !report?.ok && <p className="s-note">Test first: Move needs a passed test of these values.</p>}
      <Confirm
        open={asking && !!report?.ok}
        title={`Move the data to ${providerName[f.provider]}?`}
        effect={moveEffect({ location: current, only_here: onlyHere }, candidate?.location ?? '')}
        action="Move"
        busy={move.blocked}
        onConfirm={() => move.mutate(undefined, { onSettled: () => setAsking(false), onSuccess: onDone })}
        onCancel={() => setAsking(false)}
      />
    </form>
  );
}
