import { describe, expect, it } from 'vitest';
import { azureModel, backendRow, defaultGitAuth, entraActsAs, gitAuthLabel, gitAuthOptions, joined, looksLikeCode, microsoftLine, names, normalizeCode, ownersText, removeModelEffect, signInApps, spaceNodeRows } from './settings';

const base = { base_url: null, provider: null, account: null, person: null };

describe('azureModel', () => {
  it('knows a deployment with the name of its model, and no other name', () => {
    const known = ['gpt-6-luna', 'gpt-6-sol'];
    expect(azureModel(' GPT-6-Luna ', known)).toBe('gpt-6-luna');
    expect(azureModel('support/assistant', known)).toBe('');
    expect(azureModel('', known)).toBe('');
  });
});

describe('backendRow', () => {
  it('does not say the kind twice when the name is the kind', () => {
    const r = backendRow(
      { ...base, name: 'GitHub Copilot', kind: 'github_copilot', account: 'octo-ana', person: 'p-ana', default_model: 'gpt-5', models: ['gpt-5', 'claude', 'gemini'] },
      'GitHub Copilot',
      'p-ana',
    );
    expect(r).toEqual({ title: 'GitHub Copilot', detail: 'octo-ana · Personal · you · gpt-5 · 3 models' });
  });

  it('puts the kind first when the name differs, then the scope, default model and count', () => {
    const r = backendRow(
      { ...base, name: 'Team key', kind: 'anthropic', default_model: 'sonnet', models: ['sonnet', 'opus'] },
      'Anthropic',
    );
    expect(r).toEqual({ title: 'Team key', detail: 'Anthropic · sonnet · 2 models' });
  });

  it('shows an endpoint by its host and leaves out "1 model"', () => {
    const r = backendRow(
      { ...base, name: 'Endpoint', kind: 'openai_compatible', base_url: 'https://models.example.test/v1', default_model: 'llama', models: ['llama'] },
      'Endpoint',
    );
    expect(r).toEqual({ title: 'Endpoint', detail: 'models.example.test · llama' });
  });

  it('names a Pi login by its provider, and another person as Personal', () => {
    const r = backendRow(
      { ...base, name: 'anthropic login', kind: 'pi_login', provider: 'anthropic', person: 'p-ben', default_model: 'm', models: ['m'] },
      'Pi login',
      'p-ana',
    );
    expect(r).toEqual({ title: 'anthropic login', detail: 'Pi login · anthropic · Personal · m' });
  });
});

describe('joined', () => {
  const now = new Date(2026, 11, 20, 15, 0).getTime();
  it('says when a person joined', () => {
    expect(joined(now - 30_000, now)).toBe('Joined just now');
    expect(joined(now - 5 * 60_000, now)).toBe('Joined 5m ago');
    expect(joined(now - 60 * 60_000, now)).toBe('Joined 1h ago');
    expect(joined(new Date(2026, 11, 19, 12, 0).getTime(), now)).toBe('Joined yesterday');
    expect(joined(0, now)).toBe('');
  });
});

describe('removeModelEffect', () => {
  const agents = [
    { name: 'Rook', backend: 'be-1' },
    { name: 'Kit', backend: 'be-1' },
    { name: 'Moss', backend: 'be-2' },
  ];
  it('names the agents that use the model', () => {
    expect(removeModelEffect('be-1', agents)).toBe('Rook and Kit use it and stop working until you pick another model.');
    expect(removeModelEffect('be-2', agents)).toBe('Moss uses it and stops working until you pick another model.');
    expect(removeModelEffect('be-3', agents)).toBe('No agent uses it. Threads that picked it use another model.');
  });

  it('joins names in a sentence', () => {
    expect(names([])).toBe('');
    expect(names(['Rook'])).toBe('Rook');
    expect(names(['Rook', 'Kit', 'Moss'])).toBe('Rook, Kit and Moss');
  });
});

describe('claim codes', () => {
  it('puts a typed code in the node shape', () => {
    expect(normalizeCode(' abcd-2345 ')).toBe('ABCD-2345');
    expect(normalizeCode('abcd2345')).toBe('ABCD-2345');
    expect(normalizeCode('ab cd 23 45')).toBe('ABCD-2345');
    expect(normalizeCode('abc')).toBe('ABC');
  });

  it('asks the node only about a code of the right shape', () => {
    expect(looksLikeCode('ABCD-2345')).toBe(true);
    expect(looksLikeCode('ABCD-234')).toBe(false);
    expect(looksLikeCode('ABCD2345')).toBe(false);
  });
});

describe('defaultGitAuth', () => {
  it('opens on the GitHub App for an owner, the main path on the board', () => {
    expect(defaultGitAuth(true)).toBe('app');
  });
  it('opens on a token for anyone else, who cannot connect an app', () => {
    expect(defaultGitAuth(false)).toBe('pat');
  });
  it('opens on a token on Azure DevOps, which works on every install', () => {
    expect(defaultGitAuth(true, 'azure_devops')).toBe('pat');
    expect(defaultGitAuth(false, 'azure_devops')).toBe('pat');
  });
});

describe('signInApps', () => {
  it('gives the GitHub Apps of this Ether only', () => {
    const app = { host: 'github' as const, auth: 'app' as const, person: null };
    const pat = { host: 'github' as const, auth: 'pat' as const, person: null };
    const mine = { host: 'github' as const, auth: 'user' as const, person: 'ana' };
    const ado = { host: 'azure_devops' as const, auth: 'entra' as const, person: null };
    expect(signInApps([pat, app, mine, ado])).toEqual([app]);
  });
});

describe('gitAuthOptions', () => {
  it('offers the GitHub App on GitHub and Microsoft Entra on Azure DevOps', () => {
    expect(gitAuthOptions('github').map((o) => o.value)).toEqual(['app', 'pat']);
    expect(gitAuthOptions('azure_devops').map((o) => o.value)).toEqual(['pat', 'entra']);
  });
  it('names each way', () => {
    expect(gitAuthLabel('app')).toBe('GitHub App');
    expect(gitAuthLabel('pat')).toBe('Token');
    expect(gitAuthLabel('entra')).toBe('Microsoft Entra');
  });
  it('says who acts on Microsoft Entra: the Agent ID for projects, your account for yours', () => {
    expect(entraActsAs()).toBe('Projects: Agent ID · Personal: your Microsoft account');
  });
});

describe('ownersText', () => {
  const of = (...names: string[]) => ({ owners: names.map((name) => ({ name })) });
  it('names what a connection covers, and says nothing when it is not known', () => {
    expect(ownersText(of('acme', 'globex'))).toBe('Covers acme, globex');
    expect(ownersText(of('a', 'b', 'c', 'd', 'e', 'f'))).toBe('Covers a, b, c, d and 2 more');
    expect(ownersText(of())).toBe('Covers no organization yet');
    expect(ownersText({ owners: null })).toBe('');
  });
});

describe('microsoftLine', () => {
  it('says connected, not connected, or not kept', () => {
    expect(microsoftLine({ keeps_accounts: true, connected: true, account: 'ana@example.test' })).toBe(
      'Connected as ana@example.test: your own threads act as you on Azure DevOps.',
    );
    expect(microsoftLine({ keeps_accounts: true, connected: false })).toMatch(/^Not connected: sign in again with Microsoft/);
    expect(microsoftLine({ keeps_accounts: false, connected: false })).toMatch(/keeps no Microsoft sign-in/);
  });
});

describe('spaceNodeRows', () => {
  const nodes = [
    { id: 'n1', name: 'Laptop', this_node: true, online: true, leads: ['me-a'] },
    { id: 'n2', name: 'Server', this_node: false, online: true, leads: [] },
  ];

  it('marks the opted-in nodes, and the last one cannot be taken back', () => {
    const r = spaceNodeRows(nodes, 'me-a', ['n2']);
    expect(r.map((x) => [x.id, x.on, x.last])).toEqual([
      ['n1', false, false],
      ['n2', true, true],
    ]);
    expect(r[0]?.detail).toBe('this node · leads it now');
  });

  it('counts the leader for a person from before the opt-in', () => {
    const r = spaceNodeRows(nodes, 'me-a', null);
    expect(r.map((x) => x.on)).toEqual([true, false]);
  });

  it('has nothing on for a new person with no node yet', () => {
    const r = spaceNodeRows(nodes, 'me-b', []);
    expect(r.some((x) => x.on)).toBe(false);
  });
});
