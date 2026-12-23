import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { api, call } from '../../api/client';
import { useAct } from '../../api/hooks';
import { newestAvailable, nodeLine, policyText, type UpdatePolicy, type UpdateSettings } from '../../lib/updates';
import { isCompany } from '../../lib/company';
import { text } from '../../lib/changed';
import { useCtx } from '../../shell/me';
import { Changed, useEdit } from '../../ui/changed';
import { Card } from '../../ui/SettingsFrame';
import { EtherHead } from './parts';
import { ErrorLine, Field, Group, QueryState, Seg } from '../../ui/bits';

const useUpdates = () => useQuery({ queryKey: ['updates'], queryFn: () => call(api.GET('/updates')), refetchInterval: 30_000 });
const useUpdateSettings = () => useQuery({ queryKey: ['update-settings'], queryFn: () => call(api.GET('/deployment/updates')) });

/**
 * Updates of this Ether: the version of each node, "Check now", and for an
 * owner "Update now" and where updates come from and when they apply.
 */
export function UpdatesPage() {
  const { me } = useCtx();
  const owner = me.person.owner;
  const nodes = useUpdates();
  const settings = useUpdateSettings();
  const [edit, setEdit] = useState(false);
  const check = useAct(() => call(api.POST('/updates/check')));
  const apply = useAct((version: string) => call(api.POST('/updates/apply', { body: { version } })));
  const newest = newestAvailable(nodes.data ?? []);
  return (
    <>
      <EtherHead title="Updates" />
      <Card
        title="Versions"
        action={
          <button className="f-btn" disabled={check.blocked} onClick={() => check.mutate(undefined)}>
            {check.isPending ? 'Checking…' : 'Check now'}
          </button>
        }
      >
        <QueryState q={nodes} what="the update state" />
        {(nodes.data ?? []).map((n) => (
          <div key={n.id} className="list-row">
            <span className="t">
              {n.name} · {n.version}
            </span>
            <span className="d">
              {nodeLine(n)}
              {n.notes_url && n.available && (
                <>
                  {' · '}
                  <a href={n.notes_url} target="_blank" rel="noreferrer">
                    What is new
                  </a>
                </>
              )}
            </span>
            {n.restart_settings && <span className="d">{n.restart_settings}</span>}
          </div>
        ))}
        {owner && newest && (
          <div className="acts">
            <button className="f-btn" disabled={apply.blocked} onClick={() => apply.mutate(newest)}>
              Update now to {newest}
            </button>
          </div>
        )}
      </Card>
      <Card title="Where updates come from">
        {settings.data && !edit && (
          <div className="f-kv">
            <span>From</span>
            <span>{settings.data.source.kind === 'mirror' ? settings.data.source.url : 'Ether releases on GitHub'}</span>
            <span>When</span>
            <span>{policyText(settings.data.policy)}</span>
            <span>Channel</span>
            <span>{settings.data.channel === 'preview' ? 'Preview' : 'Stable'}</span>
          </div>
        )}
        {owner && settings.data && !edit && (
          <div className="acts">
            <button className="f-btn" onClick={() => setEdit(true)}>
              Change
            </button>
          </div>
        )}
        {owner && settings.data && edit && <UpdateForm current={settings.data} onDone={() => setEdit(false)} />}
        <ErrorLine error={check.error ?? apply.error} />
      </Card>
    </>
  );
}

function UpdateForm({ current, onDone }: { current: UpdateSettings; onDone: () => void }) {
  const [source, setSource] = useState<'upstream' | 'mirror'>(current.source.kind);
  const [url, setUrl] = useState(current.source.kind === 'mirror' ? current.source.url : '');
  const [policy, setPolicy] = useState<UpdatePolicy['kind']>(current.policy.kind);
  const p = current.policy;
  const [start, setStart] = useState(p.kind === 'auto' && p.window ? p.window.start : '');
  const [end, setEnd] = useState(p.kind === 'auto' && p.window ? p.window.end : '');
  const [pin, setPin] = useState(p.kind === 'pinned' ? p.version : '');
  const [channel, setChannel] = useState(current.channel);
  const [keys, setKeys] = useState((current.keys ?? []).join('\n'));
  const pol: UpdatePolicy =
    policy === 'pinned'
      ? { kind: 'pinned', version: pin.trim() }
      : policy === 'auto'
        ? { kind: 'auto', window: start.trim() && end.trim() ? { start: start.trim(), end: end.trim() } : null }
        : { kind: 'notify' };
  const keyList = keys
    .split('\n')
    .map((k) => k.trim())
    .filter(Boolean);
  const save = useEdit(
    current.version,
    (version) =>
      call(
        api.PATCH('/deployment/updates', {
          body: {
            source: source === 'mirror' ? { kind: 'mirror', url: url.trim() } : { kind: 'upstream' },
            policy: pol,
            channel,
            keys: keyList,
            version,
          },
        }),
      ),
    onDone,
  );
  const sourceText = (c: Record<string, unknown>) => {
    const s = c.source as { kind?: string; url?: string } | undefined;
    return s?.kind === 'mirror' ? (s.url ?? '') : 'Ether releases';
  };
  const fields = [
    { label: 'From', mine: source === 'mirror' ? url : 'Ether releases', of: sourceText },
    { label: 'When', mine: policyText(pol), of: (c: Record<string, unknown>) => policyText(c.policy as UpdatePolicy) },
    { label: 'Channel', mine: channel, of: text('channel') },
    {
      label: 'Extra trusted keys',
      mine: keyList.join(', '),
      of: (c: Record<string, unknown>) => ((c.keys as string[] | undefined) ?? []).join(', '),
    },
  ];
  const load = (c: Record<string, unknown>) => {
    const u = c as unknown as UpdateSettings;
    setSource(u.source.kind);
    setUrl(u.source.kind === 'mirror' ? u.source.url : '');
    setPolicy(u.policy.kind);
    setStart(u.policy.kind === 'auto' && u.policy.window ? u.policy.window.start : '');
    setEnd(u.policy.kind === 'auto' && u.policy.window ? u.policy.window.end : '');
    setPin(u.policy.kind === 'pinned' ? u.policy.version : '');
    setChannel(u.channel);
    setKeys((u.keys ?? []).join('\n'));
  };
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        save.save();
      }}
    >
      <Group label="From">
        <span>
          <Seg
            value={source}
            options={[
              { value: 'upstream', label: 'Ether releases' },
              { value: 'mirror', label: 'A mirror' },
            ]}
            onChange={setSource}
          />
        </span>
      </Group>
      {source === 'mirror' && (
        <Field label="Mirror" hint="The URL or folder that ether release mirror fills.">
          <input className="inp" value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://" />
        </Field>
      )}
      <Group label="When">
        <span>
          <Seg
            value={policy}
            options={[
              { value: 'notify', label: 'Tell me' },
              { value: 'auto', label: 'By itself' },
              { value: 'pinned', label: 'One version' },
            ]}
            onChange={setPolicy}
          />
        </span>
      </Group>
      {policy === 'auto' && (
        <Field label="Window (UTC, optional)" hint="HH:MM to HH:MM. Empty: any time.">
          <span style={{ display: 'flex', gap: 8 }}>
            <input className="inp" value={start} onChange={(e) => setStart(e.target.value)} placeholder="02:00" aria-label="From" />
            <input className="inp" value={end} onChange={(e) => setEnd(e.target.value)} placeholder="04:00" aria-label="To" />
          </span>
        </Field>
      )}
      {policy === 'pinned' && (
        <Field label="Version" hint={`Every ${isCompany() ? 'service' : 'node'} goes to this version, up or down.`}>
          <input className="inp" value={pin} onChange={(e) => setPin(e.target.value)} placeholder="0.2.0" />
        </Field>
      )}
      <Group label="Channel">
        <span>
          <Seg
            value={channel}
            options={[
              { value: 'stable', label: 'Stable' },
              { value: 'preview', label: 'Preview' },
            ]}
            onChange={setChannel}
          />
        </span>
      </Group>
      <Field label="Extra trusted keys" hint="Public keys (base64), one per line, for releases that you sign.">
        <textarea className="inp" rows={2} value={keys} onChange={(e) => setKeys(e.target.value)} />
      </Field>
      <div className="acts">
        <button type="button" className="f-btn" onClick={onDone}>
          Cancel
        </button>
        <button className="f-btn" disabled={save.blocked}>
          Save
        </button>
      </div>
      <Changed edit={save} fields={fields} load={load} />
    </form>
  );
}
