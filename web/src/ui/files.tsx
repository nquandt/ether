import { Link } from '@tanstack/react-router';
import type { ThreadFile } from '../api/client';
import { contentUrl, fileText, shownAs } from '../lib/files';
import { DownloadIc, FileIc, ImageIc } from './icons';

export function FileKindIc({ f, size }: { f: ThreadFile; size?: number }) {
  return shownAs(f) === 'image' ? <ImageIc size={size} /> : <FileIc size={size} />;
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
  const params = { space, id: f.thread, file: f.id };
  const shown = shownAs(f);
  return (
    <div className="fl-card" role="group" aria-label={`File ${f.name}`}>
      {newest && shown === 'image' && (
        <Link className="fl-im" to="/threads/$space/$id/files/$file" params={params} aria-label={`Open ${f.name}`}>
          <img src={contentUrl(space, f)} alt={f.name} loading="lazy" decoding="async" />
        </Link>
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
          <Link className="f-btn" to="/threads/$space/$id/files/$file" params={params} aria-label={`Open ${f.name}, version ${f.version}`}>
            Open
          </Link>
        )}
        <DownloadLink space={space} f={f} />
      </div>
    </div>
  );
}
