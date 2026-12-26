import { createContext, useContext, type ReactNode } from 'react';
import { Link, type HistoryState } from '@tanstack/react-router';
import type { ThreadFile } from '../api/client';
import { contentUrl, fileText, shownAs } from '../lib/files';
import { DownloadIc, FileIc, ImageIc } from './icons';

export function FileKindIc({ f, size }: { f: ThreadFile; size?: number }) {
  return shownAs(f) === 'image' ? <ImageIc size={size} /> : <FileIc size={size} />;
}

/**
 * How the page shows a file that a person opens: `beside` the conversation
 * (`?file=` in the address), or on its own page. `open`: the one that is in
 * the panel now. `next`: what the history keeps with the next file.
 */
export type Opens = { beside: boolean; open?: string; next: HistoryState };
export const OpensFiles = createContext<Opens>({ beside: false, next: {} });

/** The link that opens a file, where the page has room for it. */
export function FileLink({ space, f, className, label, title, children }: { space: string; f: ThreadFile; className: string; label?: string; title?: string; children?: ReactNode }) {
  const o = useContext(OpensFiles);
  const open = o.open === f.id;
  const look = { className, title, 'aria-label': label, 'aria-current': open || undefined, draggable: false, children };
  return o.beside ? (
    // The file that is open already makes no second entry in the history.
    <Link to="/threads/$space/$id" params={{ space, id: f.thread }} search={{ file: f.id }} state={open ? true : o.next} replace={open} {...look} />
  ) : (
    <Link to="/threads/$space/$id/files/$file" params={{ space, id: f.thread, file: f.id }} state={o.next} {...look} />
  );
}

/** Saves the file on the device of the person. */
export function DownloadLink({ space, f, label }: { space: string; f: ThreadFile; label?: string }) {
  return (
    <a className={label ? 'f-btn' : 'f-ib'} href={contentUrl(space, f, 'download')} download={f.name} aria-label={`Download ${f.name}`} title="Download">
      <DownloadIc />
      {label}
    </a>
  );
}

/**
 * A file in the thread, where the run saved it. An image shows itself, the
 * rest is a row. An older version is only a row, and always says its number.
 */
export function FileCard({ space, f, newest }: { space: string; f: ThreadFile; newest: boolean }) {
  const shown = shownAs(f);
  return (
    <div className="fl-card" role="group" aria-label={`File ${f.name}`}>
      {newest && shown === 'image' && (
        <FileLink space={space} f={f} className="fl-im" label={`Open ${f.name}`}>
          <img src={contentUrl(space, f)} alt={f.name} loading="lazy" decoding="async" />
        </FileLink>
      )}
      <div className="fl-r">
        <span className="i">
          <FileKindIc f={f} />
        </span>
        <span className="tx">
          <span className="t" title={f.name}>
            {f.name}
          </span>
          <span className="d">{fileText(f, newest ? f.version : 2)}</span>
        </span>
        {shown !== 'none' && (
          <FileLink space={space} f={f} className="f-btn" label={`Open ${f.name}, version ${f.version}`}>
            Open
          </FileLink>
        )}
        <DownloadLink space={space} f={f} />
      </div>
    </div>
  );
}
