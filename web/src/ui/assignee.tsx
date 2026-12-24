import type { Assignee, ListedAgent, Person, Project, WorkItem } from '../api/client';
import { useAct, useAgents, usePeople } from '../api/hooks';
import { api, call } from '../api/client';
import { initials, letter } from '../lib/format';
import { ErrorLine } from './bits';
import { Picker } from './Picker';

type Named = { kind: 'agent' | 'person'; name: string };

/** The name of an assignee. An agent or a person that is gone has none. */
export function nameOf(a: Assignee | null | undefined, agents: readonly Pick<ListedAgent, 'id' | 'name'>[] | undefined, people: readonly { id: string; name: string }[] | undefined): Named | null {
  if (!a) return null;
  const name = a.kind === 'agent' ? agents?.find((x) => x.id === a.agent)?.name : people?.find((x) => x.id === a.person)?.name;
  return { kind: a.kind, name: name ?? (a.kind === 'agent' ? 'An agent' : 'Someone') };
}

/** Who has an item. An older server does not say it: then it is the worker of the thread. */
export function useAssigned() {
  const agents = useAgents();
  const people = usePeople();
  return (i: WorkItem, t?: { worker: string }): Named | null =>
    nameOf(i.assignee, agents.data, people.data) ?? (t?.worker ? { kind: 'agent', name: t.worker } : null);
}

/** The avatar of who has an item: a square for an agent, round for a person, a dashed ring for nobody. */
export function WhoAv({ who }: { who: Named | null }) {
  if (!who) return <span className="f-av none" title="Nobody has it yet" role="img" aria-label="Nobody has it yet" />;
  return (
    <span className={'f-av' + (who.kind === 'agent' ? ' ag' : '')} title={who.name} role="img" aria-label={who.name}>
      {who.kind === 'agent' ? letter(who.name) : initials(who.name)}
    </span>
  );
}

const NOBODY = '';
const valueOf = (a: Assignee | null | undefined) => (a ? (a.kind === 'agent' ? `agent:${a.agent}` : `person:${a.person}`) : NOBODY);

/** Gives an item to an agent that may work in the project, to a person who may read it, or to nobody. */
export function AssigneePicker({ i, project }: { i: WorkItem; project: Project }) {
  const agents = useAgents();
  const people = usePeople();
  const save = useAct((v: string) => {
    const [kind, id = ''] = v.split(':');
    const body = !kind ? { unassign: true } : { assignee: kind === 'agent' ? { kind: 'agent' as const, agent: id } : { kind: 'person' as const, person: id } };
    return call(api.PATCH('/work/{id}', { params: { path: { id: i.id } }, body }));
  });
  const value = valueOf(i.assignee);
  const reads = (p: Pick<Person, 'id' | 'owner'>) => p.owner || project.members.includes(p.id);
  const options = [
    { value: NOBODY, label: 'Nobody' },
    ...(agents.data ?? []).filter((a) => a.projects.includes(project.id)).map((a) => ({ value: `agent:${a.id}`, label: a.name, group: 'Agents' })),
    ...(people.data ?? []).filter(reads).map((p) => ({ value: `person:${p.id}`, label: p.name, group: 'People' })),
  ];
  const who = nameOf(i.assignee, agents.data, people.data);
  // Who has the item keeps its line, also when it may not work here any more.
  if (who && !options.some((o) => o.value === value)) options.push({ value, label: who.name });
  return (
    <>
      <Picker
        label="Assignee"
        className="w-pick"
        icon={<WhoAv who={who} />}
        disabled={save.blocked || project.archived != null}
        value={value}
        onChange={(v) => save.mutate(v)}
        options={options}
      />
      <ErrorLine error={save.error} />
    </>
  );
}
