import { describe, expect, it } from 'vitest';
import { githubAppNote, notInstalled, onNoAccount } from './githubApp';

describe('the way back from GitHub', () => {
  it('has words for each code of the node', () => {
    for (const code of ['installed', 'asked', 'refresh', 'other_session', 'old', 'used', 'not_owner', 'github', 'store']) {
      expect(githubAppNote(code)?.title, code).toBeTruthy();
    }
    expect(githubAppNote('installed')?.ok).toBe(true);
    expect(githubAppNote('github')?.ok).toBeUndefined();
  });

  it('shows nothing for a text that somebody wrote into the link', () => {
    expect(githubAppNote(undefined)).toBeUndefined();
    expect(githubAppNote('Your key is lost. Call us.')).toBeUndefined();
    expect(githubAppNote('constructor')).toBeUndefined();
  });
});

describe('an app that is on no account', () => {
  it('waits for its installation', () => {
    const app = { id: 'a', auth: 'app', owners: [] };
    expect(onNoAccount(app)).toBe(true);
    // An older connection does not say what it covers: it is in use.
    expect(onNoAccount({ auth: 'app', owners: null })).toBe(false);
    expect(onNoAccount({ auth: 'app', owners: [{ name: 'acme' }] })).toBe(false);
    expect(onNoAccount({ auth: 'user', person: 'p1', owners: [] })).toBe(false);
    expect(notInstalled([{ id: 'b', auth: 'pat' }, app])).toBe(app);
  });
});
