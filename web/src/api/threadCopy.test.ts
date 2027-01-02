import { beforeEach, describe, expect, it, vi } from 'vitest';

const { get, post } = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn() }));
vi.mock('./client', () => ({
  api: { GET: get, POST: post },
  call: (request: unknown) => request,
}));

import { copyThreadToProject, readThreadCopyPreview } from './threadCopy';

describe('thread copy API calls', () => {
  beforeEach(() => {
    get.mockReset();
    post.mockReset();
  });

  it('asks for a fresh preview without using the browser HTTP cache', () => {
    readThreadCopyPreview('me-sam', 'source', 'project');
    expect(get).toHaveBeenCalledWith('/s/{space}/threads/{id}/copy', {
      params: { path: { space: 'me-sam', id: 'source' }, query: { to: 'project' } },
      cache: 'no-store',
    });
  });

  it('posts the preview hash and one form key without caching the response', () => {
    copyThreadToProject('me-sam', 'source', { to: 'project', print: 'preview-hash', key: 'form-key' });
    expect(post).toHaveBeenCalledWith('/s/{space}/threads/{id}/copy', {
      params: { path: { space: 'me-sam', id: 'source' } },
      body: { to: 'project', print: 'preview-hash', key: 'form-key' },
      cache: 'no-store',
    });
  });
});
