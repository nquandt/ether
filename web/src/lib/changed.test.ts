import { describe, expect, it } from 'vitest';
import { ApiError } from '../api/client';
import { changedOf, diffFields, text, versionOf } from './changed';

describe('changedOf', () => {
  it('reads the current object of a 409 changed', () => {
    const e = new ApiError(409, 'changed', 'This changed since you opened it.', { name: 'B', version: 3 });
    expect(changedOf(e)).toEqual({ name: 'B', version: 3 });
  });

  it('is null for other errors', () => {
    expect(changedOf(new ApiError(409, 'conflict', 'taken'))).toBeNull();
    expect(changedOf(new ApiError(400, 'changed', 'x'))).toBeNull();
    expect(changedOf(new Error('x'))).toBeNull();
    expect(changedOf(null)).toBeNull();
  });
});

describe('versionOf', () => {
  it('reads a number version only', () => {
    expect(versionOf({ version: 4 })).toBe(4);
    expect(versionOf({ version: '4' })).toBeUndefined();
    expect(versionOf({})).toBeUndefined();
    expect(versionOf(undefined)).toBeUndefined();
  });
});

describe('diffFields', () => {
  it('lists the fields that differ from what the person typed', () => {
    const d = diffFields(
      [
        { label: 'Name', mine: 'Mine ', of: text('name') },
        { label: 'Email', mine: '', of: text('email') },
        { label: 'Branch', mine: 'main', of: text('default_branch') },
      ],
      { name: 'Theirs', email: null, default_branch: 'main' },
    );
    expect(d).toEqual([{ label: 'Name', theirs: 'Theirs', mine: 'Mine' }]);
  });

  it('is empty when the other save made the same change', () => {
    expect(diffFields([{ label: 'Name', mine: 'Same', of: text('name') }], { name: 'Same' })).toEqual([]);
  });
});
