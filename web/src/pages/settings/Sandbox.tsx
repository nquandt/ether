/** The sandbox of a project's runs, and the limits that the deployment puts on it. */
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import type { Project } from '../../api/client';
import { api, call } from '../../api/client';
import { DEFAULTS, formOf, formProblem, LIMITS, limitsOf, LIMITS_MAX, NUMBERS, numberProblem, settingsOf, type Form } from '../../lib/sandbox';
import { useCtx } from '../../shell/me';
import { Field } from '../../ui/bits';
import { Changed, useEdit } from '../../ui/changed';
import { Card } from '../../ui/SettingsFrame';
import { HelperMaximumCard } from './Helpers';
import { EtherHead } from './parts';

/** Which sandboxes keep to the numbers: the same text on both pages. */
const WHERE =
  'Docker and microsandbox keep to the CPUs and the memory; the disk is the free disk of the machine. Azure sandbox groups keep to all three. A run with no sandbox (on the host) has no limits.';

/** The text of `of(object)` of a form's four numbers, for "Review changes". */
const numberFields = (form: Form, of: (o: Record<string, unknown>) => unknown) =>
  NUMBERS.map(({ key, label }) => ({ label, mine: form[key], of: (o: Record<string, unknown>) => formOf(of(o))[key] }));

export function ProjectSandboxPage({ p, admin }: { p: Project; admin: boolean }) {
  const { me } = useCtx();
  const limits = me.deployment.sandbox_limits ?? LIMITS;
  const [setup, setSetup] = useState(p.sandbox?.setup ?? '');
  const [form, setForm] = useState(() => formOf(p.sandbox));
  const [saved, setSaved] = useState(() => JSON.stringify(settingsOf(p.sandbox?.setup ?? '', formOf(p.sandbox))));
  const body = settingsOf(setup, form);
  const problem = formProblem(form, limits, true);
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
    setSaved(JSON.stringify(settingsOf(setupOf(o), formOf(boxOf(o)))));
  };
  const number = (key: keyof Form, label: string, hint: string) => {
    const wrong = numberProblem(form[key], limits[key], true);
    return (
      <Field label={label} hint={wrong ?? hint}>
        <input
          className="inp"
          inputMode="numeric"
          value={form[key]}
          disabled={!admin}
          aria-invalid={wrong != null}
          placeholder={key === 'disk_gb' ? 'As the sandbox group has it' : String(DEFAULTS[key])}
          onChange={(e) => setForm({ ...form, [key]: e.target.value })}
        />
      </Field>
    );
  };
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
      <Changed edit={save} fields={[{ label: 'Setup command', mine: setup, of: setupOf }, ...numberFields(form, boxOf)]} load={load} />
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
      <HelperMaximumCard />
    </>
  );
}
