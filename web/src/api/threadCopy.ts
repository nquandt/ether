import { api, call } from './client';
import type { ThreadCopyPreview as CopyPreview, ThreadCopyRequest } from './client';

export type ThreadCopyPreview = CopyPreview;
export type ThreadCopyMessage = CopyPreview['content']['messages'][number];
export type ThreadCopyFile = CopyPreview['content']['files'][number];

export const readThreadCopyPreview = (space: string, id: string, to: string) =>
  call(api.GET('/s/{space}/threads/{id}/copy', { params: { path: { space, id }, query: { to } }, cache: 'no-store' }));

export const copyThreadToProject = (space: string, id: string, body: ThreadCopyRequest) =>
  call(api.POST('/s/{space}/threads/{id}/copy', { params: { path: { space, id } }, body, cache: 'no-store' }));
