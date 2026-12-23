import type { Person, RemovalPlan } from '../api/client';
import { plural } from './format';

/** What the removal of a person does, in the words of the dialog. Pure functions. */

const list = (parts: string[]) => (parts.length < 2 ? parts.join('') : `${parts.slice(0, -1).join(', ')} and ${parts[parts.length - 1]}`);

export function removalLines(p: RemovalPlan): string[] {
  const out: string[] = [];
  out.push(
    p.sessions + p.waiting_sign_ins > 0
      ? `Ends ${list([
          ...(p.sessions ? [plural(p.sessions, 'signed-in device')] : []),
          ...(p.waiting_sign_ins ? [plural(p.waiting_sign_ins, 'sign-in that waits', 'sign-ins that wait')] : []),
        ])} at once.`
      : 'No device is signed in now. A new sign-in is refused.',
  );
  if (p.runs) out.push(`Stops ${plural(p.runs, 'run')} that ${p.runs === 1 ? 'works or waits' : 'work or wait'} for them.`);
  if (p.projects) out.push(`Takes them out of ${plural(p.projects, 'project')}.`);
  if (p.only_member.length) out.push(`You take their place in ${list(p.only_member)}: nobody else is a member there.`);
  const accounts = [
    ...(p.models ? [plural(p.models, 'own model')] : []),
    ...(p.git_accounts ? [plural(p.git_accounts, 'Git account')] : []),
    ...(p.microsoft ? ['the Microsoft account'] : []),
  ];
  if (accounts.length) {
    out.push(`Deletes ${list(accounts)} from Ether, with the keys. A key still works at its provider: cancel it there too.`);
  }
  if (p.schedules_stop) {
    out.push(`Stops ${plural(p.schedules_stop, 'schedule or trigger', 'schedules and triggers')}: they act as this person.`);
  }
  if (p.schedules_stay) {
    out.push(
      `Keeps ${plural(p.schedules_stay, 'schedule or trigger', 'schedules and triggers')} that they made in projects with an agent.`,
    );
  }
  out.push('Keeps their threads and work in projects, with their name.');
  out.push('Keeps their personal space and its chats. Nobody else can open it, also not an owner.');
  if (p.entra) {
    out.push(
      'Also take them out of the group in Microsoft Entra ID. Until then Ether refuses their sign-in, but other apps of the group do not.',
    );
  }
  return out;
}

/** How far the removal of `x` is. Null: they are not removed. An older version removed them without the other steps: `old`. */
export function removalState(x: Person): 'done' | 'running' | 'old' | null {
  if (!x.removed) return null;
  if (x.cleared) return 'done';
  return x.removed_at ? 'running' : 'old';
}
