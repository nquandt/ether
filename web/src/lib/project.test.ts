import createClient from 'openapi-fetch';
import { describe, expect, it } from 'vitest';
import type { paths } from '../api/schema';
import type { Agent } from '../api/client';
import { addProject, afterNewProject, authorNames, projectWork } from './project';

type Sent = { method: string; path: string; body: unknown };

/** A client whose node is a list: it keeps each call and answers from `answer`. */
function fakeClient(answer: (s: Sent) => { status: number; body: unknown }) {
  const sent: Sent[] = [];
  const client = createClient<paths>({
    baseUrl: 'http://node.test/api/v1',
    fetch: async (r: Request) => {
      const s = { method: r.method, path: new URL(r.url).pathname, body: r.body ? await r.json() : null };
      sent.push(s);
      const a = answer(s);
      return new Response(JSON.stringify(a.body), { status: a.status, headers: { 'content-type': 'application/json' } });
    },
  });
  return { client, sent };
}

const made = { id: 'prj-9', name: 'Docs', key: 'DOC' };
const body = { name: 'Docs', key: null, repos: [{ host: 'github' as const, name: 'acme/docs', default_branch: 'main' }], agent: null };

describe('addProject', () => {
  it('posts the project to /projects', async () => {
    const { client, sent } = fakeClient(() => ({ status: 200, body: made }));
    const p = await addProject(client, body);
    expect(p.id).toBe('prj-9');
    expect(sent).toEqual([{ method: 'POST', path: '/api/v1/projects', body }]);
  });

  it('lets the agent it acts as work on it, and keeps the project when that fails', async () => {
    const agent = { id: 'ag-1', projects: ['prj-1'] } as Agent;
    const { client, sent } = fakeClient((s) => (s.method === 'PATCH' ? { status: 500, body: { code: 'x', message: 'no' } } : { status: 200, body: made }));
    const p = await addProject(client, { ...body, agent: 'ag-1' }, agent);
    expect(p.id).toBe('prj-9');
    expect(sent[1]).toEqual({ method: 'PATCH', path: '/api/v1/agents/ag-1', body: { projects: ['prj-1', 'prj-9'] } });
  });

  it('fails with the error of the node', async () => {
    const { client } = fakeClient(() => ({ status: 409, body: { code: 'exists', message: 'The key DOC is taken.' } }));
    await expect(addProject(client, body)).rejects.toMatchObject({ status: 409, message: 'The key DOC is taken.' });
  });
});

describe('afterNewProject', () => {
  it('closes the dialog, then opens the Work tab of the new project', () => {
    const order: string[] = [];
    let to: unknown;
    afterNewProject(
      made,
      () => order.push('close'),
      (t) => {
        order.push('navigate');
        to = t;
      },
    );
    expect(order).toEqual(['close', 'navigate']);
    expect(to).toEqual({ to: '/projects/$id/$tab', params: { id: 'prj-9', tab: 'work' }, search: {} });
    expect(projectWork({ id: 'x' }).params.tab).toBe('work');
  });
});

describe('authorNames', () => {
  it('reads logins, without @ and doubles', () => {
    expect(authorNames(' @octocat, renovate[bot]\nOctoCat  ana@example.test,')).toEqual([
      'octocat',
      'renovate[bot]',
      'ana@example.test',
    ]);
    expect(authorNames(' , ')).toEqual([]);
  });
});
