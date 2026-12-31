import { useState } from 'react';
import { api, call } from '../../api/client';
import { useAct, usePublicHosts } from '../../api/hooks';
import { ErrorLine, Field, QueryState } from '../../ui/bits';
import { Card } from '../../ui/SettingsFrame';
import { EtherHead } from './parts';

/** The public package hosts that every sandbox run may read. */
export function NetworkAccessPage() {
  const settings = usePublicHosts();
  const [host, setHost] = useState('');
  const add = useAct(() => call(api.POST('/public-hosts', { body: { host: host.trim() } })));
  const close = useAct((id: string) => call(api.DELETE('/public-hosts/{id}', { params: { path: { id } } })));
  const setPreset = useAct(({ preset, enabled }: { preset: string; enabled: boolean }) =>
    call(api.POST('/public-presets/{preset}', { params: { path: { preset } }, body: { enabled } })),
  );
  const configured = new Set((settings.data?.configured_feeds ?? []).map((feed) => feed.host.toLowerCase()));
  const openEntries = settings.data?.locked ? [] : (settings.data?.entries ?? []).filter((entry) => entry.active);
  return (
    <>
      <EtherHead title="Network access">
        Sandboxes can read packages from these public hosts. They get no credential and cannot write.
      </EtherHead>
      <Card title="Package presets">
        <div className="form">
          <QueryState q={settings} what="network access settings" />
          {settings.data?.locked && (
            <p className="s-note">The settings of this deployment set these hosts.</p>
          )}
          {settings.data?.presets.map((preset) => (
            <div className="network-row" key={preset.preset}>
              <div className="network-row-copy">
                <b>{preset.preset}</b>
                <small className="s-note">
                  {preset.hosts.map((name) => <code key={name}>{name} </code>)}
                </small>
                {preset.changed_by_name && (
                  <small className="s-note">Changed by {preset.changed_by_name}</small>
                )}
              </div>
              <label className="switch network-row-action">
                <input
                  type="checkbox"
                  aria-label={`${preset.preset} package preset`}
                  checked={preset.enabled}
                  disabled={settings.data.locked || setPreset.blocked}
                  onChange={(e) => setPreset.mutate({ preset: preset.preset, enabled: e.target.checked })}
                />
              </label>
            </div>
          ))}
          <ErrorLine error={setPreset.error} />
        </div>
      </Card>
      {!!settings.data?.configured_feeds.length && (
        <Card title="Deployment-set feeds">
          <div className="form">
            <p className="s-note">
              These rules come from the node's <code>egress.feeds</code> setting or the container's <code>ETHER_EGRESS_FEEDS</code> value.
              Their host, path, and upstream stay under deployment control.
            </p>
            <ul className="s-note">
              {settings.data.configured_feeds.map((feed, i) => (
                <li key={`${feed.host}-${i}`}>
                  <code>{feed.host}{feed.path ? ` under ${feed.path}` : ''}</code>
                  {feed.upstream && <> — upstream <code>{feed.upstream}</code></>}
                </li>
              ))}
            </ul>
          </div>
        </Card>
      )}
      {!settings.data?.locked && (
        <Card title="Hosts added here">
          <div className="form">
            <form
              className="acts"
              onSubmit={(e) => {
                e.preventDefault();
                add.mutate(undefined, { onSuccess: () => setHost('') });
              }}
            >
              <Field label="Host name" hint="One full DNS name, such as packages.example.com. No scheme, port, path, wildcard or token.">
                <input
                  id="network-access-host"
                  className="inp"
                  autoComplete="off"
                  value={host}
                  onChange={(e) => setHost(e.target.value)}
                  placeholder="packages.example.com"
                />
              </Field>
              <button className="f-btn pri" disabled={add.blocked || !host.trim()}>Add host</button>
            </form>
            {openEntries.map((entry) => (
              <div className="network-row" key={entry.id}>
                <code className="network-row-copy">{entry.host}</code>
                {!configured.has(entry.host.toLowerCase()) && (
                  <button
                    className="f-btn danger network-row-action"
                    disabled={close.blocked}
                    onClick={() => close.mutate(entry.id)}
                  >
                    Close
                  </button>
                )}
              </div>
            ))}
            <ErrorLine error={add.error ?? close.error} />
          </div>
        </Card>
      )}
      {(!!settings.data?.changes.length || !!settings.data?.preset_changes.length) && (
        <Card title="Change history">
          <div className="form">
            <details>
              <summary>Network access changes ({settings.data.changes.length + settings.data.preset_changes.length})</summary>
              <ul className="s-note">
                {settings.data.preset_changes.map((change) => (
                  <li key={change.id}>
                    Turned {change.enabled ? 'on' : 'off'} <code>{change.preset}</code> by {change.changed_by_name} on {new Date(change.created).toLocaleString()}
                  </li>
                ))}
                {settings.data.changes.map((change) => (
                  <li key={change.id}>
                    {change.action === 'allowed' ? 'Opened' : 'Closed'} <code>{change.host}</code> by {change.changed_by_name} on {new Date(change.created).toLocaleString()}
                  </li>
                ))}
              </ul>
            </details>
          </div>
        </Card>
      )}
    </>
  );
}
