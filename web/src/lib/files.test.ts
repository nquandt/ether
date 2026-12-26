import { describe, expect, it } from 'vitest';
import type { ThreadFile } from '../api/client';
import { NO_CANVAS } from './canvas';
import { contentUrl, hasScripts, MAX_SHOWN, newestFiles, prettyJson, savedText, shownAs, sizeText, versionsOf } from './files';

const file = (o: Partial<ThreadFile>): ThreadFile =>
  ({ id: 'f1', thread: 't1', name: 'a.html', version: 1, kind: 'html', size: 2048, created: 1, ...o }) as ThreadFile;
const all = [file({}), file({ id: 'g1', name: 'b.png', kind: 'image', created: 2 }), file({ id: 'f2', version: 2, created: 3 })];

describe('the files of a thread', () => {
  it('has one entry for each name, the last saved first', () => {
    expect(newestFiles(all).map((n) => [n.file.id, n.versions])).toEqual([
      ['f2', 2],
      ['g1', 1],
    ]);
  });

  it('finds the versions of a file from any of them', () => {
    expect(versionsOf(all, 'f1').map((f) => f.id)).toEqual(['f2', 'f1']);
    expect(versionsOf(all, 'g1').map((f) => f.id)).toEqual(['g1']);
    expect(versionsOf(all, 'gone')).toEqual([]);
  });

  it('puts no part of an ID into another part of the address', () => {
    expect(contentUrl('sp', file({}))).toBe('/api/v1/s/sp/threads/t1/files/f1/content');
    expect(contentUrl('sp', file({ id: '../x?y#z' }), 'download')).toBe('/api/v1/s/sp/threads/t1/files/..%2Fx%3Fy%23z/content?download=1');
  });

  it('says what a file is', () => {
    const text = (f: ThreadFile, newest?: boolean) => savedText([f], f, NO_CANVAS, newest);
    expect(text(file({}))).toBe('Page · 2 KB');
    expect(text(file({}), false)).toBe('Page · 2 KB · Version 1');
    expect(text(file({ kind: 'pdf', size: 3 << 20, version: 4 }))).toBe('PDF · 3.0 MB · Version 4');
    expect(sizeText(1)).toBe('1 byte');
  });
});

describe('how a file is shown', () => {
  it('shows a drawing only as an image, and a page only in the frame', () => {
    expect(shownAs(file({ kind: 'svg' }))).toBe('image');
    expect(shownAs(file({ kind: 'html' }))).toBe('page');
  });

  it('shows no text that is too large, and no kind that it does not know', () => {
    expect(shownAs(file({ kind: 'markdown' }))).toBe('markdown');
    expect(shownAs(file({ kind: 'json' }))).toBe('text');
    expect(shownAs(file({ kind: 'text', size: MAX_SHOWN + 1 }))).toBe('large');
    expect(shownAs(file({ kind: 'pdf' }))).toBe('none');
    expect(shownAs(file({ kind: 'new' as ThreadFile['kind'] }))).toBe('none');
  });

  it('sees the scripts of a page', () => {
    expect(hasScripts('<h1>Hi</h1><SCRIPT>1</SCRIPT>')).toBe(true);
    expect(hasScripts('<button onclick="go()">Go</button>')).toBe(true);
    expect(hasScripts('<h1>One script</h1><p class="on">')).toBe(false);
  });

  it('reads JSON, and keeps what is not JSON', () => {
    expect(prettyJson('{"a":1}')).toBe('{\n  "a": 1\n}');
    expect(prettyJson('{a')).toBe('{a');
  });
});
