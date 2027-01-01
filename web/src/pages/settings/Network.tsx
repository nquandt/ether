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
  const openAll = useAct((name: string) => call(api.POST('/public-hosts', { body: { host: name } })));
  const close = useAct((id: string) => call(api.DELETE('/public-hosts/{id}', { params: { path: { id } } })));
  const setPreset = useAct(({ preset, enabled }: { preset: string; enabled: boolean }) =>
    call(api.POST('/public-presets/{preset}', { params: { path: { preset } }, body: { enabled } })),
  );
  const setProjectPreset = useAct(({ preset, project, enabled }: { preset: string; project: string; enabled: boolean }) =>
    call(api.POST('/public-presets/{preset}/projects/{project}', { params: { path: { preset, project } }, body: { enabled } })),
  );
  const closeProject = useAct(({ id, project }: { id: string; project: string }) =>
    call(api.DELETE('/public-hosts/{id}/projects/{project}', { params: { path: { id, project } } })),
  );
  const configured = new Set((settings.data?.configured_feeds ?? []).map((feed) => feed.host.toLowerCase()));
  const openEntries = settings.data?.locked ? [] : (settings.data?.entries ?? []).filter((entry) => entry.active || (entry.projects?.length ?? 0) > 0);
  // An older node sends no projects, and an archived project is not in the list.
  const projectName = (id: string) => settings.data?.projects?.find((project) => project.id === id)?.name;
  const openFor = (id: string) => {
    const name = projectName(id);
    return name ? `Open for ${name}` : 'Not open now. The project is archived or deleted.';
  };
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
                {(preset.projects ?? []).map((project) => (
                  <small className="s-note network-project" key={project}>
                    {openFor(project)}
                    <button className="f-btn danger" aria-label={`Close ${preset.preset} for ${projectName(project) ?? project}`} disabled={setProjectPreset.blocked} onClick={() => setProjectPreset.mutate({ preset: preset.preset, project, enabled: false })}>Close</button>
                  </small>
                ))}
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
          <ErrorLine error={setPreset.error ?? setProjectPreset.error} />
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
              <div className={`network-row${entry.active ? '' : ' for-projects'}`} key={entry.id}>
                <div className="network-row-copy">
                  <code>{entry.host}</code>
                  {!entry.active && (entry.projects ?? []).map((project) => (
                    <small className="s-note network-project" key={project}>
                      {openFor(project)}
                      <button className="f-btn danger" aria-label={`Close ${entry.host} for ${projectName(project) ?? project}`} disabled={closeProject.blocked} onClick={() => closeProject.mutate({ id: entry.id, project })}>Close</button>
                    </small>
                  ))}
                </div>
                {!configured.has(entry.host.toLowerCase()) && (
                  <div className="network-row-actions">
                    {!entry.active && <button className="f-btn network-row-action" disabled={openAll.blocked} onClick={() => openAll.mutate(entry.host)}>
                      Open for all projects
                    </button>}
                    <button className="f-btn danger network-row-action" aria-label={entry.active ? `Close ${entry.host} for all projects` : `Close ${entry.host} for each project`} disabled={close.blocked} onClick={() => close.mutate(entry.id)}>{entry.active ? 'Close' : 'Close for each project'}</button>
                  </div>
                )}
              </div>
            ))}
            <ErrorLine error={add.error ?? openAll.error ?? close.error ?? closeProject.error} />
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
                    {change.project ? (change.enabled ? 'Opened' : 'Closed') : `Turned ${change.enabled ? 'on' : 'off'}`} <code>{change.preset}</code> for {change.project ? change.project_name ?? change.project : 'all projects'} by {change.changed_by_name} on {new Date(change.created).toLocaleString()}
                  </li>
                ))}
                {settings.data.changes.map((change) => (
                  <li key={change.id}>
                    {change.action === 'allowed' ? 'Opened' : 'Closed'} <code>{change.host}</code> {change.project ? `for ${change.project_name ?? change.project}` : 'for all projects'} by {change.changed_by_name} on {new Date(change.created).toLocaleString()}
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
