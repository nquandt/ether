/** Making a project: the call, and where the app goes after it. */

import { call, type api, type Agent, type Project, type S } from '../api/client';

type Client = Pick<typeof api, 'POST' | 'PATCH'>;

/**
 * Makes a project (POST /projects). When it acts as an agent, that agent
 * may then work on it (PATCH /agents/{id}); a failure there keeps the
 * project.
 */
export async function addProject(client: Client, body: S['NewProject'], agent?: Agent): Promise<Project> {
  const p = await call(client.POST('/projects', { body }));
  if (agent && !agent.projects.includes(p.id)) {
    await call(
      client.PATCH('/agents/{id}', { params: { path: { id: agent.id } }, body: { projects: [...agent.projects, p.id] } }),
    ).catch(() => undefined);
  }
  return p;
}

/** The Work tab of a project, as a router target. */
export function projectWork(p: { id: string }) {
  return { to: '/projects/$id/$tab', params: { id: p.id, tab: 'work' }, search: {} } as const;
}

/** After the New project dialog makes one: close it, then open its Work tab. */
export function afterNewProject<T>(p: { id: string }, close: () => void, navigate: (to: ReturnType<typeof projectWork>) => T): T {
  close();
  return navigate(projectWork(p));
}

/** The logins in a field: separated by commas, spaces or new lines, with no `@` in front, each once. */
export function authorNames(text: string): string[] {
  const out: string[] = [];
  for (const part of text.split(/[\s,;]+/)) {
    const n = part.replace(/^@+/, '');
    if (n && !out.some((o) => o.toLowerCase() === n.toLowerCase())) out.push(n);
  }
  return out;
}
