/**
 * The files that the runs of a thread saved for people. The API gives one
 * entry for each version, the oldest first. The content is untrusted: only
 * pages/File.tsx and the canvas in ui/Canvas.tsx show it.
 */
import type { ThreadFile } from '../api/client';
import { plural } from './format';

/** The largest text that the viewer shows. Larger ones are for download. */
export const MAX_SHOWN = 1 << 20;

/**
 * The address of the content. `download`: the browser saves it and does not
 * show it. `scripts`: the person chose to run the scripts of this page.
 */
export function contentUrl(space: string, f: Pick<ThreadFile, 'thread' | 'id'>, how?: 'download' | 'scripts'): string {
  const [s, t, id] = [space, f.thread, f.id].map(encodeURIComponent);
  return `/api/v1/s/${s}/threads/${t}/files/${id}/content${how ? `?${how}=1` : ''}`;
}

/** The files, each with its newest version and the count of its versions; the last saved is first. */
export function newestFiles(files: readonly ThreadFile[]): { file: ThreadFile; versions: number }[] {
  const names = new Map<string, { file: ThreadFile; versions: number }>();
  for (const f of files) {
    const n = names.get(f.name);
    names.set(f.name, { file: n && n.file.version > f.version ? n.file : f, versions: (n?.versions ?? 0) + 1 });
  }
  return [...names.values()].sort((a, b) => b.file.created - a.file.created);
}

/** The versions of the file that one version is of, the newest first. Empty for one that is gone. */
export function versionsOf(files: readonly ThreadFile[], id: string): ThreadFile[] {
  const name = files.find((f) => f.id === id)?.name;
  return files.filter((f) => f.name === name).sort((a, b) => b.version - a.version);
}

const KIND: Record<ThreadFile['kind'], string> = {
  image: 'Image',
  svg: 'Drawing',
  html: 'Page',
  markdown: 'Markdown',
  json: 'JSON',
  text: 'Text',
  pdf: 'PDF',
  other: 'File',
};

export function kindText(f: Pick<ThreadFile, 'kind'>): string {
  return KIND[f.kind] ?? 'File';
}

export function sizeText(bytes: number): string {
  if (bytes < 1024) return plural(bytes, 'byte');
  if (bytes < 1 << 20) return `${Math.ceil(bytes / 1024)} KB`;
  return `${(bytes / (1 << 20)).toFixed(1)} MB`;
}

/** What a file is, in a few words: "Page · 3 KB · Version 2". A file with one version does not count them. */
export function fileText(f: ThreadFile, versions = f.version): string {
  return [kindText(f), sizeText(f.size), (versions > 1 || f.version > 1) && `Version ${f.version}`].filter(Boolean).join(' · ');
}

export type Shown = 'image' | 'page' | 'markdown' | 'text' | 'large' | 'none';

/** How the viewer shows a file. A drawing is only an image: there it cannot run a program. */
export function shownAs(f: Pick<ThreadFile, 'kind' | 'size'>): Shown {
  switch (f.kind) {
    case 'image':
    case 'svg':
      return 'image';
    case 'html':
      return 'page';
    case 'markdown':
    case 'json':
    case 'text':
      if (f.size > MAX_SHOWN) return 'large';
      return f.kind === 'markdown' ? 'markdown' : 'text';
    default:
      return 'none';
  }
}

/** Whether a page may have scripts. It only decides if the page of Ether offers to run them. */
export function hasScripts(html: string): boolean {
  return /<script|\son[a-z]+\s*=/i.test(html);
}

/** JSON with one value on a line; as it is when it is not JSON. */
export function prettyJson(text: string): string {
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}
