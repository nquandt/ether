/**
 * A saved file next to the conversation. Its left edge is a handle that
 * changes the width, by pointer and by keyboard; the width is the person's.
 */
import { useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react';
import { Link, useRouter } from '@tanstack/react-router';
import { fileText } from '../lib/files';
import { agoWords } from '../lib/format';
import { paneKey, paneRange, paneWidth } from '../lib/pane';
import { DownloadLink } from '../ui/files';
import { Back, Close, FullPageIc } from '../ui/icons';
import { useOneFile, VersionPicker } from './File';

export function FilePane({
  space,
  id,
  file,
  steps,
  width: kept,
  onWidth,
  close,
}: {
  space: string;
  id: string;
  file: string;
  /** How many files the person opened one after the other; 0 for a link from elsewhere. */
  steps: number;
  width: number | null;
  onWidth: (w: number) => void;
  close: () => void;
}) {
  const pane = useRef<HTMLElement>(null);
  const router = useRouter();
  const [area, setArea] = useState(0);
  // The width while the handle moves; the page keeps it at the end.
  const [moving, setMoving] = useState<number | null>(null);
  const from = useRef({ x: 0, width: 0 });
  const width = paneWidth(moving ?? kept, area);
  const { min, max } = paneRange(area);
  const { f, versions, body } = useOneFile(space, id, file);

  useLayoutEffect(() => {
    const all = pane.current?.parentElement;
    if (!all) return;
    const measure = () => setArea(all.clientWidth);
    measure();
    const sizes = new ResizeObserver(measure);
    sizes.observe(all);
    return () => sizes.disconnect();
  }, []);

  // A frame takes the pointer from the page: while the handle moves, no frame gets it.
  const dragging = moving !== null;
  useLayoutEffect(() => {
    if (!dragging) return;
    document.body.classList.add('resizing');
    return () => document.body.classList.remove('resizing');
  }, [dragging]);

  const down = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    from.current = { x: e.clientX, width };
    setMoving(width);
  };
  const move = (e: PointerEvent) => {
    if (dragging) setMoving(paneWidth(from.current.width + from.current.x - e.clientX, area));
  };
  const up = () => {
    if (!dragging) return;
    setMoving(null);
    if (width !== from.current.width) onWidth(width);
  };
  const keys = (e: KeyboardEvent) => {
    const next = paneKey(e.key, e.shiftKey, width, area);
    if (next === null) return;
    e.preventDefault();
    onWidth(next);
  };

  return (
    <aside ref={pane} className="side-pane file-pane" style={{ width }} aria-label={f ? `File ${f.name}` : 'File'}>
      <div
        className={'pane-grip' + (dragging ? ' on' : '')}
        role="separator"
        aria-orientation="vertical"
        aria-label="Width of the file"
        aria-valuenow={width}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuetext={`${width} pixels`}
        tabIndex={0}
        title="Drag to change the width"
        onPointerDown={down}
        onPointerMove={move}
        onPointerUp={up}
        onLostPointerCapture={up}
        onKeyDown={keys}
      />
      <div className="pane-head">
        {steps > 1 && (
          <button className="f-ib" onClick={() => router.history.back()} aria-label="Back to the file before" title="Back to the file before">
            <Back size={18} />
          </button>
        )}
        <b title={f && `${f.name} · ${fileText(f, versions.length)} · ${f.worker} saved it ${agoWords(f.created)}`}>{f?.name ?? 'File'}</b>
        {f && <span className="muted fp-d">{fileText(f)}</span>}
        <span className="grow" />
        {f && versions.length > 1 && <VersionPicker space={space} f={f} versions={versions} beside />}
        {f && <DownloadLink space={space} f={f} />}
        {f && (
          <Link
            className="f-ib"
            to="/threads/$space/$id/files/$file"
            params={{ space, id, file }}
            state={{ files: 1 }}
            aria-label="Open as a full page"
            title="Open as a full page"
          >
            <FullPageIc />
          </Link>
        )}
        <button className="f-ib" onClick={close} aria-label="Close the file" title="Close (Esc)">
          <Close />
        </button>
      </div>
      {body}
    </aside>
  );
}
