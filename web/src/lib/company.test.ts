import { afterEach, expect, it } from 'vitest';
import { ApiError, errorText } from '../api/client';
import { setCompany } from './company';
import { WritesOffError } from './reach';

afterEach(() => setCompany(false));

it('names no node to the people of a company', () => {
  const away = new ApiError(503, 'unavailable', 'node-2 leads this space and does not answer');
  const lost = new TypeError('Failed to fetch');
  // A personal Ether says which node.
  expect(errorText(away)).toBe('node-2 leads this space and does not answer');
  expect(errorText(lost)).toBe('Ether did not answer. Is a node on?');
  setCompany(true);
  for (const e of [away, lost, new WritesOffError('no-node')]) expect(errorText(e)).not.toMatch(/node/i);
  // This one names no node, and says what goes on.
  const starts = 'Ether starts just now. Try again in a moment.';
  expect(errorText(new ApiError(503, 'unavailable', starts))).toBe(starts);
  // Every other refusal keeps its words.
  expect(errorText(new ApiError(403, 'forbidden', 'only an owner can do this'))).toBe('only an owner can do this');
});
