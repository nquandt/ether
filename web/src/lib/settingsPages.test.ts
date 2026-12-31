import { describe, expect, it } from 'vitest';
import { etherPages, projectPages, projectSettingsTitle, PROJECT_PAGES, settingsTitle, shownPage, storagePage, YOU_PAGES } from './settingsPages';

const ids = (owner: boolean, company: boolean | undefined) => etherPages(owner, company).map((p) => p.id);

describe('the shared pages of a person', () => {
  it('shows an owner of a personal Ether the nodes, and no system page', () => {
    expect(ids(true, false)).toEqual(['general', 'people', 'shared-models', 'shared-git', 'private-packages', 'network-access', 'sandboxes', 'voice', 'nodes', 'updates', 'audit']);
  });

  it('shows an owner of a company the system page, and no nodes', () => {
    expect(ids(true, true)).toEqual(['general', 'people', 'shared-models', 'shared-git', 'private-packages', 'network-access', 'sandboxes', 'system', 'updates', 'audit']);
  });

  it('shows a member no page that only an owner has', () => {
    expect(ids(false, false)).toEqual(['people', 'shared-models', 'shared-git', 'nodes', 'updates']);
    expect(ids(false, true)).toEqual(['people', 'shared-models', 'shared-git']);
  });

  it('leaves out what depends on the kind of deployment until it is known', () => {
    expect(ids(false, undefined)).toEqual(['people', 'shared-models', 'shared-git']);
    expect(ids(true, undefined)).not.toContain('nodes');
    expect(ids(true, undefined)).not.toContain('system');
  });

  it('shows the audit of a project to its admin only', () => {
    expect(projectPages(true).map((p) => p.id)).toContain('audit');
    expect(projectPages(false).map((p) => p.id)).not.toContain('audit');
  });

  it('puts the storage on a page that an owner has', () => {
    for (const company of [true, false]) expect(ids(true, company)).toContain(storagePage(company));
  });
});

describe('the page of an address', () => {
  it('finds the page', () => {
    expect(shownPage(PROJECT_PAGES, 'members', false)?.id).toBe('members');
    expect(shownPage(PROJECT_PAGES, 'members', true)?.id).toBe('members');
  });

  it('shows the first page on a wide screen, and the list on a phone', () => {
    expect(shownPage(YOU_PAGES, undefined, false)?.id).toBe('profile');
    expect(shownPage(YOU_PAGES, undefined, true)).toBeNull();
  });

  it('counts a page that the person does not have as none', () => {
    expect(shownPage(etherPages(false, true), 'general', true)).toBeNull();
    expect(shownPage(YOU_PAGES, 'gone', false)?.id).toBe('profile');
  });

  it('has a title for each page', () => {
    expect(settingsTitle('shared-models')).toBe('Shared models');
    expect(settingsTitle('network-access')).toBe('Network access');
    expect(settingsTitle('gone')).toBeUndefined();
    expect(projectSettingsTitle('automation')).toBe('Schedules and triggers');
  });
});
