/** The sandbox of a project's runs, and the limits that the deployment puts on it. */
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import type { Project } from '../../api/client';
import { api, call } from '../../api/client';
import { useAct, usePublicHosts } from '../../api/hooks';
import { DEFAULTS, dockerOf, dockerProblem, formOf, formProblem, LIMITS, limitsOf, LIMITS_MAX, NUMBERS, numberProblem, settingsOf, type Form } from '../../lib/sandbox';
import { useCtx } from '../../shell/me';
import { ErrorLine, Field, QueryState } from '../../ui/bits';
import { Changed, useEdit } from '../../ui/changed';
import { Card } from '../../ui/SettingsFrame';
import { HelperMaximumCard } from './Helpers';
import { EtherHead } from './parts';

/** Which sandboxes keep to the numbers: the same text on both pages. */
const WHERE =
  'A sandbox takes only the disk that it uses. A run with no sandbox (on the host) has no limits.';

/** The text of `of(object)` of a form's four numbers, for "Review changes". */
const numberFields = (form: Form, of: (o: Record<string, unknown>) => unknown) =>
  NUMBERS.map(({ key, label }) => ({ label, mine: form[key], of: (o: Record<string, unknown>) => formOf(of(o))[key] }));

export function ProjectSandboxPage({ p, admin }: { p: Project; admin: boolean }) {
  const { me } = useCtx();
  const limits = me.deployment.sandbox_limits ?? LIMITS;
  const [setup, setSetup] = useState(p.sandbox?.setup ?? '');
  const [form, setForm] = useState(() => formOf(p.sandbox));
  const [docker, setDocker] = useState(() => dockerOf(p.sandbox));
  const [saved, setSaved] = useState(() => JSON.stringify(settingsOf(p.sandbox?.setup ?? '', formOf(p.sandbox), dockerOf(p.sandbox))));
  const body = settingsOf(setup, form, docker);
  const problem = formProblem(form, limits, true) ?? dockerProblem(docker, limits);
  const same = JSON.stringify(body) === saved;
  const save = useEdit(
    p.version,
    (version) => call(api.PATCH('/projects/{id}', { params: { path: { id: p.id } }, body: { sandbox: body, version } })),
    () => setSaved(JSON.stringify(body)),
  );
  const boxOf = (o: Record<string, unknown>) => (o.sandbox ?? {}) as Record<string, unknown>;
  const setupOf = (o: Record<string, unknown>) => String(boxOf(o).setup ?? '');
  const load = (o: Record<string, unknown>) => {
    setSetup(setupOf(o));
    setForm(formOf(boxOf(o)));
    setDocker(dockerOf(boxOf(o)));
    setSaved(JSON.stringify(settingsOf(setupOf(o), formOf(boxOf(o)), dockerOf(boxOf(o)))));
  };
  const box = (key: keyof Form, label: string, hint: string, value: string, set: (v: string) => void) => {
    const wrong = numberProblem(value, limits[key], true);
    return (
      <Field label={label} hint={wrong ?? hint}>
        <input
          className="inp"
          inputMode="numeric"
          value={value}
          disabled={!admin}
          aria-invalid={wrong != null}
          placeholder={String(DEFAULTS[key])}
          onChange={(e) => set(e.target.value)}
        />
      </Field>
    );
  };
  const number = (key: keyof Form, label: string, hint: string) =>
    box(key, label, hint, form[key], (v) => setForm({ ...form, [key]: v }));
  return (
    <form
      className="sb-form"
      onSubmit={(e) => {
        e.preventDefault();
        save.save();
      }}
    >
      {!admin && <p className="s-note">Only an owner and the person who made the project change this.</p>}
      <Card title="Setup command">
        <div className="form">
          <Field
            label="Command"
            hint="Ether runs it one time in each new sandbox, after the clone and the install of the tools. It has the same rights as the run. If it fails, the thread shows the output and the agent begins."
          >
            <textarea
              className="inp mono"
              rows={3}
              spellCheck={false}
              value={setup}
              disabled={!admin}
              placeholder="npm ci"
              onChange={(e) => setSetup(e.target.value)}
            />
          </Field>
          {number('setup_minutes', 'Time limit, in minutes', `Ether stops the command after this time. At most ${limits.setup_minutes}.`)}
          <p className="s-note">
            It runs in the folder of the repository; with several repositories, in the folder that has all of them. Do not put a secret in it:
            everyone in the project can read it.
          </p>
        </div>
      </Card>
      <Card title="Size">
        <div className="form">
          <div className="sb-nums">
            {number('cpus', 'CPUs', `At most ${limits.cpus}`)}
            {number('memory_gb', 'Memory in GB', `At most ${limits.memory_gb}`)}
            {number('disk_gb', 'Disk in GB', `At most ${limits.disk_gb}`)}
          </div>
          <p className="s-note">{WHERE}</p>
          <p className="s-note">
            A change is for the next run: Ether then makes a new sandbox and does not use a kept one with other settings.
            {me.person.owner && (
              <>
                {' '}
                The limits are on{' '}
                <Link to="/settings/$page" params={{ page: 'sandboxes' }}>
                  the page Sandboxes
                </Link>
                .
              </>
            )}
          </p>
        </div>
      </Card>
      <Card title="Docker">
        <div className="form">
          <label className="switch">
            <input type="checkbox" checked={docker.on} disabled={!admin} onChange={(e) => setDocker({ ...docker, on: e.target.checked })} />
            Agents of this project may use Docker
          </label>
          <p className="s-note">
            The containers of a thread run in a second virtual machine next to its sandbox. It starts at the first Docker command. A thread that
            does not use Docker does not have it.
          </p>
          {docker.on && (
            <div className="sb-nums two">
              {box('cpus', 'CPUs for Docker', `At most ${limits.cpus}`, docker.cpus, (v) => setDocker({ ...docker, cpus: v }))}
              {box('memory_gb', 'Memory for Docker in GB', `For all containers together. At most ${limits.memory_gb}`, docker.memory_gb, (v) =>
                setDocker({ ...docker, memory_gb: v }),
              )}
            </div>
          )}
        </div>
      </Card>
      <Changed
        edit={save}
        fields={[
          { label: 'Setup command', mine: setup, of: setupOf },
          ...numberFields(form, boxOf),
          { label: 'Docker', mine: docker.on ? 'On' : 'Off', of: (o) => (dockerOf(boxOf(o)).on ? 'On' : 'Off') },
          { label: 'CPUs for Docker', mine: docker.cpus, of: (o) => dockerOf(boxOf(o)).cpus },
          { label: 'Memory for Docker in GB', mine: docker.memory_gb, of: (o) => dockerOf(boxOf(o)).memory_gb },
        ]}
        load={load}
      />
      {admin && !same && (
        <div className="acts">
          <button className="f-btn pri" disabled={save.blocked || problem != null}>
            Save
          </button>
        </div>
      )}
    </form>
  );
}

/** The limits of the deployment, for its owners. */
export function SandboxesPage() {
  const { me } = useCtx();
  const [form, setForm] = useState(() => formOf(me.deployment.sandbox_limits ?? LIMITS));
  const [saved, setSaved] = useState(form);
  const same = NUMBERS.every(({ key }) => form[key].trim() === saved[key]);
  const problem = formProblem(form, LIMITS_MAX, false);
  const save = useEdit(
    me.deployment.version,
    (version) => call(api.PATCH('/deployment', { body: { sandbox_limits: limitsOf(form), version } })),
    () => setSaved(formOf(limitsOf(form))),
  );
  const load = (o: Record<string, unknown>) => {
    setForm(formOf(o.sandbox_limits));
    setSaved(formOf(o.sandbox_limits));
  };
  return (
    <>
      <EtherHead title="Sandboxes">
        The most that a project may set for its sandboxes. Each project has its own values in its settings; with none, a sandbox has{' '}
        {DEFAULTS.cpus} CPUs and {DEFAULTS.memory_gb} GB of memory.
      </EtherHead>
      <Card title="Limits">
        <form
          className="form"
          onSubmit={(e) => {
            e.preventDefault();
            save.save();
          }}
        >
          <div className="sb-nums two">
            {NUMBERS.map(({ key, label }) => (
              <Field key={key} label={label} hint={numberProblem(form[key], LIMITS_MAX[key], false) ?? undefined}>
                <input
                  className="inp"
                  inputMode="numeric"
                  value={form[key]}
                  aria-invalid={numberProblem(form[key], LIMITS_MAX[key], false) != null}
                  onChange={(e) => setForm({ ...form, [key]: e.target.value })}
                />
              </Field>
            ))}
          </div>
          <p className="s-note">{WHERE}</p>
          <p className="s-note">A lower limit is for the next run of each project, also when the project has a higher value.</p>
          <Changed edit={save} fields={numberFields(form, (o) => o.sandbox_limits)} load={load} />
          {!same && (
            <div className="acts">
              <button className="f-btn pri" disabled={save.blocked || problem != null}>
                Save
              </button>
            </div>
          )}
        </form>
      </Card>
      <PublicSandboxHostsCard />
      <HelperMaximumCard />
    </>
  );
}

/** The deployment's public package host allow-list, also its owner audit view. */
function PublicSandboxHostsCard() {
  const hosts = usePublicHosts();
  const [host, setHost] = useState('');
  const add = useAct(() => call(api.POST('/public-hosts', { body: { host: host.trim() } })));
  const close = useAct((id: string) => call(api.DELETE('/public-hosts/{id}', { params: { path: { id } } })));
  const configured = new Set((hosts.data?.configured_hosts ?? []).map((name) => name.toLowerCase()));
  return (
    <Card title="Public sandbox hosts">
      <div className="form">
        <p className="s-note">
          Public hosts let runs read packages without a sign-in. They receive no credentials; only GET and HEAD are allowed. A host name is
          resolved only to public addresses, never to the node's private network. Changes apply to the next run on every node, without a restart.
        </p>
        <QueryState q={hosts} what="the public hosts" />
        {hosts.data?.locked && (
          <p className="s-note">
            This list is set by the deployment. The package hosts in the node or container settings stay read-only here.
          </p>
        )}
        {!hosts.data?.locked && (
          <form
            className="acts"
            onSubmit={(e) => {
              e.preventDefault();
              add.mutate(undefined, { onSuccess: () => setHost('') });
            }}
          >
            <Field label="Host name" hint="One DNS name, such as packages.example.com. No scheme, port, path, wildcard or token.">
              <input
                className="inp"
                autoComplete="off"
                value={host}
                onChange={(e) => setHost(e.target.value)}
                placeholder="packages.example.com"
              />
            </Field>
            <button className="f-btn pri" disabled={add.blocked || !host.trim()}>
              Add host
            </button>
          </form>
        )}
        <ErrorLine error={add.error ?? close.error} />
        {!!hosts.data?.hosts.length && (
          <div>
            <p className="s-note">Hosts the deployment opens for package reads:</p>
            <ul className="s-note">
              {hosts.data.hosts.map((name) => <li key={name}><code>{name}</code></li>)}
            </ul>
          </div>
        )}
        {hosts.data?.hosts.length === 0 && <p className="s-note">No public package hosts are open.</p>}
        {!!hosts.data?.entries.length && (
          <div>
            <p className="s-note">Owner-managed hosts:</p>
            {hosts.data.entries.map((entry) => (
              <div className="acts" key={entry.id}>
                <span><code>{entry.host}</code>{entry.active ? ' — open' : ' — closed'}</span>
                {entry.active && !hosts.data!.locked && !configured.has(entry.host.toLowerCase()) && (
                  <button
                    className="f-btn danger"
                    disabled={close.blocked}
                    onClick={() => close.mutate(entry.id)}
                  >
                    Close
                  </button>
                )}
              </div>
            ))}
          </div>
        )}
        {!!hosts.data?.changes.length && (
          <details>
            <summary>Change history ({hosts.data.changes.length})</summary>
            <ul className="s-note">
              {hosts.data.changes.map((change) => (
                <li key={change.id}>
                  {change.action === 'allowed' ? 'Opened' : 'Closed'} <code>{change.host}</code> by {change.changed_by_name} on{' '}
                  {new Date(change.created).toLocaleString()}
                </li>
              ))}
            </ul>
          </details>
        )}
      </div>
    </Card>
  );
}
