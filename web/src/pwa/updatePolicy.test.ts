import { describe, expect, it } from 'vitest';
import {
  decideReload,
  isOtherBuild,
  mayAutoReload,
  parseAttempt,
  parseVersion,
  type ReloadState,
  type VersionResponse,
} from './updatePolicy';

const okJson: VersionResponse = { ok: true, status: 200, type: 'basic', redirected: false, contentType: 'application/json' };

describe('parseVersion', () => {
  it('reads the build id of a plain JSON answer', () => {
    expect(parseVersion(okJson, { build: 'b2' })).toBe('b2');
  });

  it('takes a sign-in redirect, an opaque answer, an error or not-JSON as no information', () => {
    // redirect: 'manual' turns the proxy's 302 into an opaque redirect (status 0).
    expect(parseVersion({ ...okJson, ok: false, status: 0, type: 'opaqueredirect' }, null)).toBeNull();
    // A followed redirect that ends at a 200 login page.
    expect(parseVersion({ ...okJson, redirected: true }, { build: 'b2' })).toBeNull();
    expect(parseVersion({ ...okJson, type: 'opaque' }, { build: 'b2' })).toBeNull();
    expect(parseVersion({ ...okJson, type: 'cors' }, { build: 'b2' })).toBeNull();
    expect(parseVersion({ ...okJson, ok: false, status: 404 }, null)).toBeNull();
    expect(parseVersion({ ...okJson, status: 203 }, { build: 'b2' })).toBeNull();
    // An older node has no version.json: the page comes back instead.
    expect(parseVersion({ ...okJson, contentType: 'text/html; charset=utf-8' }, { build: 'b2' })).toBeNull();
    expect(parseVersion({ ...okJson, contentType: null }, { build: 'b2' })).toBeNull();
    expect(parseVersion(okJson, null)).toBeNull();
    expect(parseVersion(okJson, { build: '' })).toBeNull();
    expect(parseVersion(okJson, { build: 42 })).toBeNull();
    expect(parseVersion(okJson, 'b2')).toBeNull();
  });
});

describe('isOtherBuild', () => {
  it('counts any other id, and not no information', () => {
    expect(isOtherBuild('b1', 'b2')).toBe(true);
    expect(isOtherBuild('b1', 'b1')).toBe(false);
    expect(isOtherBuild('b1', null)).toBe(false);
  });
});

describe('the loop guard', () => {
  it('allows one automatic reload per old and new build', () => {
    expect(mayAutoReload(null, 'b1', 'b2')).toBe(true);
    expect(mayAutoReload({ from: 'b1', target: 'b2' }, 'b1', 'b2')).toBe(false);
    // A later build is a new try.
    expect(mayAutoReload({ from: 'b1', target: 'b2' }, 'b1', 'b3')).toBe(true);
  });

  it('reads only a whole record', () => {
    expect(parseAttempt('{"from":"b1","target":"b2"}')).toEqual({ from: 'b1', target: 'b2' });
    expect(parseAttempt('not json')).toBeNull();
    expect(parseAttempt('{"from":1}')).toBeNull();
    expect(parseAttempt(null)).toBeNull();
  });
});

describe('decideReload', () => {
  const known: ReloadState = {
    updateKnown: true,
    workerSettled: true,
    hidden: false,
    busy: false,
    untouched: false,
    autoReloadAllowed: true,
  };

  it('does nothing with no new build', () => {
    expect(decideReload({ ...known, updateKnown: false, hidden: true })).toBe('none');
  });

  it('waits until the new worker controls the page', () => {
    expect(decideReload({ ...known, workerSettled: false, hidden: true })).toBe('wait');
  });

  it('reloads in the background, or before the person touches the app', () => {
    expect(decideReload({ ...known, hidden: true })).toBe('reload');
    expect(decideReload({ ...known, untouched: true })).toBe('reload');
  });

  it('asks while the person uses the app', () => {
    expect(decideReload(known)).toBe('prompt');
  });

  it('never reloads by itself over a draft, even in the background', () => {
    expect(decideReload({ ...known, busy: true, hidden: true })).toBe('prompt');
    expect(decideReload({ ...known, busy: true, untouched: true })).toBe('prompt');
  });

  it('asks instead of a second automatic reload for the same build', () => {
    expect(decideReload({ ...known, autoReloadAllowed: false, hidden: true })).toBe('prompt');
  });
});
