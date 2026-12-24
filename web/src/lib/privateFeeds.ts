/**
 * The private package feeds: what a new one starts with, and each feed in
 * words. Pure functions; the page is pages/settings/Feeds.tsx.
 */
import type { PrivateFeed } from '../api/client';

export type FeedKind = 'github_npm' | 'github_nuget' | 'other';
type Auth = PrivateFeed['auth'];

/** The fields of the form, as text. */
export type FeedForm = {
  name: string;
  host: string;
  path: string;
  auth: Auth;
  user: string;
  credential: string;
  ca: string;
  everywhere: boolean;
  projects: string[];
};

export const FEED_KINDS: { value: FeedKind; label: string }[] = [
  { value: 'github_npm', label: 'GitHub, npm' },
  { value: 'github_nuget', label: 'GitHub, NuGet' },
  { value: 'other', label: 'Other' },
];

export const AUTHS: { value: Auth; label: string }[] = [
  { value: 'bearer', label: 'Token' },
  { value: 'basic', label: 'User name and password' },
  { value: 'none', label: 'No sign-in' },
];

/** What the owner needs from GitHub: it takes no other kind of token for packages. */
export const GITHUB_TOKEN =
  'A classic personal access token with only the scope read:packages. GitHub takes no other kind of token for this.';

/** The first values for a kind of feed. The projects and the credential stay when the kind changes. */
export function startOf(kind: FeedKind): Pick<FeedForm, 'name' | 'host' | 'path' | 'auth' | 'user'> {
  switch (kind) {
    case 'github_npm':
      return {
        name: 'GitHub Packages, npm',
        host: 'npm.pkg.github.com',
        path: '',
        auth: 'bearer',
        user: '',
      };
    case 'github_nuget':
      return {
        name: 'GitHub Packages, NuGet',
        host: 'nuget.pkg.github.com',
        path: '',
        auth: 'basic',
        user: '',
      };
    case 'other':
      return { name: '', host: '', path: '', auth: 'bearer', user: '' };
  }
}

/** The host and the path of an address that a person pasted: `https://npm.example.com/team/` is `npm.example.com` and `/team`. */
export function splitAddress(text: string): { host: string; path?: string } {
  const t = text.trim().replace(/^https:\/\//i, '');
  const at = t.indexOf('/');
  if (at < 0) return { host: t };
  const path = t
    .slice(at)
    .replace(/\/(v3\/)?index\.json$/i, '')
    .replace(/\/+$/, '');
  return { host: t.slice(0, at), path };
}

/** Whether the form has what a feed needs. `edit`: the credential is there already. */
export function feedReady(f: FeedForm, edit = false): boolean {
  if (!f.name.trim() || !f.host.trim() || (!f.everywhere && f.projects.length === 0)) return false;
  if (f.auth === 'basic' && !f.user.trim()) return false;
  return f.auth === 'none' || edit || !!f.credential.trim();
}

/** Where the feed is: `npm.pkg.github.com/team`. */
export const feedAddress = (f: Pick<PrivateFeed, 'host' | 'path'>): string => f.host + (f.path ?? '');

/** Whose runs may read the feed. */
export function feedReaders(f: Pick<PrivateFeed, 'everywhere' | 'projects'>, projects: { id: string; name: string }[] | undefined): string {
  if (f.everywhere) return 'Every run, also personal chats';
  if (!projects) return '';
  const names = projects.filter((p) => (f.projects ?? []).includes(p.id)).map((p) => p.name);
  if (names.length === 0) return 'No project';
  return names.length > 3 ? `${names.slice(0, 2).join(', ')} and ${names.length - 2} more` : names.join(', ');
}
