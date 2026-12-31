/**
 * The pages of Settings and of a project's Settings tab. A page is for one
 * person, for everyone in this Ether, or for everyone in one project; the
 * menu groups them so, and each page says it. Pure functions; the layout is
 * ui/SettingsFrame.tsx.
 */

export type Page<Id extends string = string> = { id: Id; title: string };

export const YOU_PAGES = [
  { id: 'profile', title: 'Profile' },
  { id: 'my-models', title: 'My models' },
  { id: 'my-accounts', title: 'My accounts' },
  { id: 'my-devices', title: 'My devices' },
] as const satisfies readonly Page[];

export const ETHER_PAGES = [
  { id: 'general', title: 'General' },
  { id: 'people', title: 'People and sign-in' },
  { id: 'shared-models', title: 'Shared models' },
  { id: 'shared-git', title: 'Shared Git' },
  { id: 'private-packages', title: 'Private packages' },
  { id: 'network-access', title: 'Network access' },
  { id: 'sandboxes', title: 'Sandboxes' },
  { id: 'voice', title: 'Voice to text' },
  { id: 'nodes', title: 'Nodes and storage' },
  { id: 'system', title: 'System' },
  { id: 'updates', title: 'Updates' },
  { id: 'audit', title: 'Audit' },
] as const satisfies readonly Page[];

export const PROJECT_PAGES = [
  { id: 'general', title: 'General' },
  { id: 'work', title: 'How work is done' },
  { id: 'items', title: 'Work items' },
  { id: 'sandbox', title: 'Sandbox' },
  { id: 'members', title: 'Members' },
  { id: 'automation', title: 'Schedules and triggers' },
  { id: 'outside', title: 'People from outside' },
  { id: 'audit', title: 'Audit' },
] as const satisfies readonly Page[];

export type YouPage = (typeof YOU_PAGES)[number]['id'];
export type EtherPage = (typeof ETHER_PAGES)[number]['id'];
export type SettingsPageId = YouPage | EtherPage;
export type ProjectPageId = (typeof PROJECT_PAGES)[number]['id'];

/**
 * The shared pages that this person has. General, Private packages, Network access, Sandboxes, Voice to text and Audit are only for an owner. A
 * personal Ether has nodes; a company's has the system page and the updates
 * of its services, both for its owners. While the kind of deployment is not
 * known (`company` undefined), the pages that depend on it are left out.
 */
export function etherPages(owner: boolean, company: boolean | undefined): Page<EtherPage>[] {
  return ETHER_PAGES.filter(({ id }) => {
    switch (id) {
      case 'general':
      case 'audit':
      case 'private-packages':
      case 'network-access':
      case 'sandboxes':
        return owner;
      case 'voice':
        return owner && company === false;
      case 'nodes':
        return company === false;
      case 'system':
        return owner && company === true;
      case 'updates':
        return owner || company === false;
      default:
        return true;
    }
  });
}

/** The pages of a project that this person has: the audit is for its admin. */
export const projectPages = (admin: boolean): Page<ProjectPageId>[] => PROJECT_PAGES.filter((p) => admin || p.id !== 'audit');

/** The page where an owner finds the storage. */
export const storagePage = (company: boolean | undefined): EtherPage => (company ? 'system' : 'nodes');

/** The title of a page of Settings, from its address. */
export function settingsTitle(id: string | undefined): string | undefined {
  return [...YOU_PAGES, ...ETHER_PAGES].find((p) => p.id === id)?.title;
}

/** The title of a page of a project's Settings tab, from its address. */
export function projectSettingsTitle(id: string | undefined): string | undefined {
  return PROJECT_PAGES.find((p) => p.id === id)?.title;
}

/**
 * The page to show for an address. A page that is not in the list (an old
 * link, or a page of an owner) counts as none. With none, a wide screen
 * shows the first page and a phone (null) the list of pages.
 */
export function shownPage<Id extends string>(pages: readonly Page<Id>[], asked: string | undefined, phone: boolean): Page<Id> | null {
  return pages.find((p) => p.id === asked) ?? (phone ? null : (pages[0] ?? null));
}
