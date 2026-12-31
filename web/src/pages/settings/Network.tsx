import { useState } from 'react';
import { api, call } from '../../api/client';
import { useAct, usePublicHosts } from '../../api/hooks';
import { ErrorLine, Field, QueryState } from '../../ui/bits';
import { Card } from '../../ui/SettingsFrame';
import { EmptyLine, EtherHead } from './parts';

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
  return (
    <>
      <EtherHead title="Network access">
        Choose the public package hosts that sandbox runs can read. A host receives no credentials, and the gateway allows only GET and HEAD. It
        checks DNS answers so an owner-added host cannot reach the node's private or local network. Changes are shared across nodes and apply
        without a restart.
      </EtherHead>
      <Card title="Package presets">
        <div className="form">
          <QueryState q={settings} what="network access settings" />
          {settings.data?.locked && (
            <p className="s-note">
              These choices are locked by the deployment. The package setting <code>{settings.data.package_setting}</code> is authoritative;
              the page cannot add hosts or change presets.
            </p>
          )}
          {settings.data?.presets.map((preset) => (
            <div className="acts" key={preset.preset}>
              <div>
                <b>{preset.preset}</b>
                <p className="s-note">{preset.hosts.map((name) => <code key={name}>{name} </code>)}</p>
                <p className="s-note">
                  Default: {preset.default_enabled ? 'On' : 'Off'}. Current choice: {preset.source}.
                  {preset.changed_by_name && ` Changed by ${preset.changed_by_name}`}
                </p>
              </div>
              <label className="switch">
                <input
                  type="checkbox"
                  aria-label={`${preset.preset} package preset`}
                  checked={preset.enabled}
                  disabled={settings.data.locked || setPreset.blocked}
                  onChange={(e) => setPreset.mutate({ preset: preset.preset, enabled: e.target.checked })}
                />
                On
              </label>
            </div>
          ))}
          <ErrorLine error={setPreset.error} />
        </div>
      </Card>
      <Card title="Deployment-set feeds">
        <div className="form">
          <p className="s-note">
            These feed rules come from the node's <code>egress.feeds</code> setting or the container's <code>ETHER_EGRESS_FEEDS</code> value.
            Their host, path and upstream are controlled by deployment settings, not this page.
          </p>
          {settings.data?.configured_feeds.length ? (
            <ul className="s-note">
              {settings.data.configured_feeds.map((feed, i) => (
                <li key={`${feed.host}-${i}`}>
                  <code>{feed.host}{feed.path ? ` under ${feed.path}` : ''}</code>
                  {feed.upstream && <> — upstream <code>{feed.upstream}</code></>}
                </li>
              ))}
            </ul>
          ) : (
            <EmptyLine>No explicit deployment-set feed rules.</EmptyLine>
          )}
        </div>
      </Card>
      <Card title="Public hosts">
        <div className="form">
          <p className="s-note">The current effective hosts below include enabled presets, deployment-set feeds and open hosts added on this page.</p>
          <ul className="s-note">
            {settings.data?.hosts.map((name) => <li key={name}><code>{name}</code></li>)}
          </ul>
          {!settings.data?.locked && (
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
          )}
          {!!settings.data?.entries.length && (
            <div>
              <p className="s-note">Hosts added on this page:</p>
              {settings.data.entries.map((entry) => (
                <div className="acts" key={entry.id}>
                  <span><code>{entry.host}</code>{entry.active ? ' — open' : ' — closed'}</span>
                  {entry.active && !settings.data?.locked && !configured.has(entry.host.toLowerCase()) && (
                    <button className="f-btn danger" disabled={close.blocked} onClick={() => close.mutate(entry.id)}>
                      Close
                    </button>
                  )}
                </div>
              ))}
            </div>
          )}
          <ErrorLine error={add.error ?? close.error} />
        </div>
      </Card>
      {(!!settings.data?.changes.length || !!settings.data?.preset_changes.length) && (
        <Card title="Change history">
          <div className="form">
            <details open>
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
