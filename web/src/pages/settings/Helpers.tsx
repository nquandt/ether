import type { Project } from '../../api/client';
import { api, call } from '../../api/client';
import { useAct } from '../../api/hooks';
import { atOnce, lowerMax } from '../../lib/helpers';
import { useCtx } from '../../shell/me';
import { ErrorLine, Field } from '../../ui/bits';
import { Picker } from '../../ui/Picker';
import { Card } from '../../ui/SettingsFrame';

// Subagents are second agents that an agent starts for a part of its work
// (docs/design/helpers.md). On by default; a project or person can turn them off.

/** The most that the node takes (`MOST` in helpers.rs). */
const MOST = 3;

const WHAT = 'A subagent is a second agent with one task, in its own sandbox. It reads and reports, or changes code that its agent then takes. It never pushes.';
const COST = 'Each subagent costs a sandbox and its own model calls, so a message can cost more.';

/** The subagents of a project, on its page "How work is done". */
export function ProjectHelpersCard({ p, admin }: { p: Project; admin: boolean }) {
  const { me } = useCtx();
  const set = useAct((helpers: { on: boolean; at_once: number }) =>
    call(api.PATCH('/projects/{id}', { params: { path: { id: p.id } }, body: { helpers } })),
  );
  const now = { on: p.helpers?.on ?? true, at_once: p.helpers?.at_once ?? MOST };
  const less = lowerMax(now.at_once, me.deployment.helpers_max ?? MOST);
  return (
    <Card title="Subagents">
      <div className="form">
        <label className="switch">
          <input
            type="checkbox"
            checked={now.on}
            disabled={!admin || set.blocked}
            onChange={(e) => set.mutate({ ...now, on: e.target.checked })}
          />
          Agents of this project may start subagents
        </label>
        <p className="s-note">
          {WHAT} {COST}
        </p>
        {now.on && (
          <Field label="At the same time" hint="For one thread. Each one takes a place on a computer.">
            <Picker
              label="At the same time"
              value={String(now.at_once)}
              disabled={!admin || set.blocked}
              onChange={(v) => set.mutate({ ...now, at_once: Number(v) })}
              options={atOnce(MOST)}
            />
          </Field>
        )}
        {now.on && less && <p className="s-note">{less}</p>}
        {!admin && <p className="s-note">Only an owner and the person who made the project change this.</p>}
        <ErrorLine error={set.error} />
      </div>
    </Card>
  );
}

/** The subagents of a person's own chats. */
export function MyHelpersCard() {
  const { me } = useCtx();
  const set = useAct((helpers: boolean) => call(api.PATCH('/me', { body: { helpers } })));
  const setList = useAct((list_subagents: boolean) => call(api.PATCH('/me', { body: { list_subagents } })));
  const on = me.person.helpers ?? true;
  return (
    <Card title="Subagents">
      <div className="form">
        <label className="switch">
          <input type="checkbox" checked={on} disabled={set.blocked} onChange={(e) => set.mutate(e.target.checked)} />
          The Assistant may start subagents in my own chats and in <span className="mono">ether chat</span>
        </label>
        <p className="s-note">
          {WHAT} {COST} They use the model of your chat.
        </p>
        {on && me.deployment.helpers_max === 0 && <p className="s-note">{lowerMax(MOST, 0)}</p>}
        <label className="switch">
          <input
            type="checkbox"
            checked={me.person.list_subagents ?? false}
            disabled={setList.blocked}
            onChange={(e) => setList.mutate(e.target.checked)}
          />
          Show subagent sessions in my lists
        </label>
        <ErrorLine error={set.error} />
        <ErrorLine error={setList.error} />
      </div>
    </Card>
  );
}

/** The most subagents in this Ether, for its owners. */
export function HelperMaximumCard() {
  const { me } = useCtx();
  const set = useAct((n: number) => call(api.PATCH('/deployment', { body: { helpers_max: n } })));
  return (
    <Card title="Subagents">
      <div className="form">
        <Field
          label="The most at the same time"
          hint="For one thread. Projects and people can turn subagents off in their own settings; this is the most that they get."
        >
          <Picker
            label="The most subagents at the same time"
            value={String(me.deployment.helpers_max ?? MOST)}
            disabled={set.blocked}
            onChange={(v) => set.mutate(Number(v))}
            options={[{ value: '0', label: 'None: off everywhere' }, ...atOnce(MOST)]}
          />
        </Field>
        <p className="s-note">
          {WHAT} {COST}
        </p>
        <ErrorLine error={set.error} />
      </div>
    </Card>
  );
}
