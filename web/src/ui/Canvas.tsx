/**
 * A design canvas, to look at: its boards where the canvas puts them, its
 * notes, and ways to move and zoom. Each board is a saved page in a frame
 * with no scripts, as on the page of the file, and the frame gets no input:
 * a drag that starts on a board moves the canvas, a click opens the board.
 * Boards far from the window are not loaded.
 */
import { memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties, FocusEvent, KeyboardEvent, MouseEvent, PointerEvent, ReactNode } from 'react';
import type { ThreadFile } from '../api/client';
import {
  boardFiles,
  boundsOf,
  fit,
  keepIn,
  liveBoards,
  MAX_BOARDS,
  resized,
  roomAbove,
  wheelPixels,
  wheelZoom,
  zoomAt,
  type Board,
  type Canvas,
  type Rect,
  type Size,
  type View,
} from '../lib/canvas';
import { contentUrl, shownAs } from '../lib/files';
import { plural } from '../lib/format';
import { FileLink } from './files';
import { ChevDown, MinusIc, Plus } from './icons';
import { PickerMenu } from './Picker';

/** Where the person left each canvas, so Back from a board does not lose the place. */
const left = new Map<string, { v: View; s: Size }>();

/** A press that moves less than this is a click. */
const SLOP = 4;
/** One press of an arrow key. */
const NUDGE = 80;
/** The height of the title of a board on the screen. */
const TITLE = 21;

export function CanvasView({ space, f, canvas, files, read, bar }: { space: string; f: ThreadFile; canvas: Canvas; files: readonly ThreadFile[]; read: ReadonlyMap<string, Canvas>; bar: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const hint = useId();
  const bounds = useMemo(() => boundsOf(canvas), [canvas]);
  const room = useMemo(() => roomAbove(canvas), [canvas]);
  const saved = useMemo(() => boardFiles(canvas.boards, files, f, read), [canvas, files, f, read]);
  const [at, setAt] = useState<{ v: View; s: Size } | null>(null);
  const all = at ? fit(bounds, at.s).z : 1;

  /** The person moved: the view stays when the window gets another size. */
  const move = useCallback(
    (to: (v: View, s: Size, all: number) => View) =>
      setAt((a) => {
        if (!a) return a;
        const next = { s: a.s, v: keepIn(to(a.v, a.s, fit(bounds, a.s).z), bounds, a.s) };
        left.set(f.id, next);
        return next;
      }),
    [bounds, f.id],
  );
  const showAll = () => {
    setAt((a) => a && { s: a.s, v: fit(bounds, a.s) });
    left.delete(f.id);
  };
  const show = useCallback((r: Rect) => move((_, s) => fit(r, s, 48)), [move]);
  const zoom = (by: number) => move((v, s, a) => zoomAt(v, by, { x: s.w / 2, y: s.h / 2 }, a));

  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const measure = () => {
      const s = { w: el.clientWidth, h: el.clientHeight };
      if (s.w === 0 || s.h === 0) return;
      setAt((a) => {
        if (a && a.s.w === s.w && a.s.h === s.h) return a;
        const kept = left.get(f.id);
        const next = { s, v: kept ? keepIn(resized(kept.v, kept.s, s), bounds, s) : fit(bounds, s) };
        if (kept) left.set(f.id, next);
        return next;
      });
    };
    measure();
    const sizes = new ResizeObserver(measure);
    sizes.observe(el);
    return () => sizes.disconnect();
  }, [bounds, f.id]);

  // React listens to the wheel in a way that cannot stop the zoom of the page.
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const wheel = (e: WheelEvent) => {
      e.preventDefault();
      const r = el.getBoundingClientRect();
      const dy = wheelPixels(e.deltaY, e.deltaMode, r.height);
      const dx = wheelPixels(e.deltaX, e.deltaMode, r.width);
      if (e.ctrlKey || e.metaKey) move((v, _, a) => zoomAt(v, wheelZoom(dy), { x: e.clientX - r.left, y: e.clientY - r.top }, a));
      // A wheel has one direction: Shift turns it.
      else if (e.shiftKey && dx === 0) move((v) => ({ ...v, x: v.x - dy }));
      else move((v) => ({ ...v, x: v.x - dx, y: v.y - dy }));
    };
    el.addEventListener('wheel', wheel, { passive: false });
    return () => el.removeEventListener('wheel', wheel);
  }, [move]);

  // ---- Drag with one pointer, pinch with two ----
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const start = useRef({ x: 0, y: 0 });
  const dragged = useRef(false);
  const down = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || (e.target as Element).closest('.cv-zoom')) return;
    if (pointers.current.size === 0) {
      start.current = { x: e.clientX, y: e.clientY };
      dragged.current = false;
    }
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
  };
  const drag = (e: PointerEvent<HTMLDivElement>) => {
    const was = pointers.current.get(e.pointerId);
    if (!was) return;
    const now = { x: e.clientX, y: e.clientY };
    const other = [...pointers.current].find(([id]) => id !== e.pointerId)?.[1];
    if (!dragged.current && !other && Math.hypot(now.x - start.current.x, now.y - start.current.y) < SLOP) return;
    if (!e.currentTarget.hasPointerCapture(e.pointerId)) {
      // Not before the first move: a click then still goes to the board.
      e.currentTarget.setPointerCapture(e.pointerId);
      dragged.current = true;
    }
    pointers.current.set(e.pointerId, now);
    if (!other) return move((v) => ({ ...v, x: v.x + now.x - was.x, y: v.y + now.y - was.y }));
    const r = e.currentTarget.getBoundingClientRect();
    const mid = (a: { x: number; y: number }) => ({ x: (a.x + other.x) / 2, y: (a.y + other.y) / 2 });
    const far = (a: { x: number; y: number }) => Math.max(1, Math.hypot(a.x - other.x, a.y - other.y));
    const [from, to] = [mid(was), mid(now)];
    move((v, _, a) => zoomAt({ ...v, x: v.x + to.x - from.x, y: v.y + to.y - from.y }, far(now) / far(was), { x: to.x - r.left, y: to.y - r.top }, a));
  };
  const up = (e: PointerEvent<HTMLDivElement>) => void pointers.current.delete(e.pointerId);
  const click = (e: MouseEvent) => {
    if (!dragged.current) return;
    // The end of a drag is not a click on the board under it. A key clicks with no count.
    if (e.detail === 0) return;
    e.preventDefault();
    e.stopPropagation();
  };

  const keys = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const by: Record<string, () => void> = {
      ArrowLeft: () => move((v) => ({ ...v, x: v.x + NUDGE })),
      ArrowRight: () => move((v) => ({ ...v, x: v.x - NUDGE })),
      ArrowUp: () => move((v) => ({ ...v, y: v.y + NUDGE })),
      ArrowDown: () => move((v) => ({ ...v, y: v.y - NUDGE })),
      '+': () => zoom(1.25),
      '=': () => zoom(1.25),
      '-': () => zoom(0.8),
      '0': showAll,
    };
    const act = Object.hasOwn(by, e.key) ? by[e.key] : undefined;
    if (!act) return;
    e.preventDefault();
    e.stopPropagation();
    act();
  };

  // Tab goes from board to board, also to one that is not in the window.
  const focus = (e: FocusEvent) => {
    if (!at || !e.target.matches(':focus-visible')) return;
    const b = canvas.boards.find((x) => x.name === e.target.closest('[data-board]')?.getAttribute('data-board'));
    if (!b) return;
    const [x, y] = [at.v.x + b.x * at.v.z, at.v.y + b.y * at.v.z];
    if (x < 0 || y < 0 || x + b.w * at.v.z > at.s.w || y + b.h * at.v.z > at.s.h) show(b);
  };

  const live = useLive(canvas.boards, at);

  return (
    <>
      <div className="cv-bar">
        <BoardList boards={canvas.boards} show={show} />
        {canvas.more && <span className="muted">The first {MAX_BOARDS} are here</span>}
        <span className="grow" />
        {bar}
      </div>
      <div
        ref={box}
        className="cv"
        tabIndex={0}
        role="group"
        aria-label={canvas.title || 'Canvas'}
        aria-describedby={hint}
        onPointerDown={down}
        onPointerMove={drag}
        onPointerUp={up}
        onPointerCancel={up}
        onLostPointerCapture={up}
        onClickCapture={click}
        onDragStart={(e) => e.preventDefault()}
        onKeyDown={keys}
        onFocus={focus}
      >
        <span id={hint} hidden>
          The arrow keys move the canvas. Plus and minus change the zoom. 0 shows all.
        </span>
        {at && (
          <div className="cv-w" style={{ transform: `translate(${at.v.x}px, ${at.v.y}px) scale(${at.v.z})`, '--z': at.v.z } as CSSProperties}>
            {canvas.notes.map((n) => (
              <p key={n.id} className="cv-n" style={{ left: n.x, top: n.y, fontSize: n.size, maxWidth: n.maxW ?? undefined }}>
                {n.text}
              </p>
            ))}
            {canvas.boards.map((b) => (
              <BoardView
                key={b.name}
                space={space}
                b={b}
                f={saved.get(b.name)}
                titled={(room.get(b.name) ?? 0) * at.v.z >= TITLE}
                live={live.on.has(b.name)}
                full={live.full}
              />
            ))}
          </div>
        )}
        <div className="cv-zoom" role="group" aria-label="Zoom">
          <button type="button" className="f-ib" onClick={() => zoom(0.8)} aria-label="Zoom out" title="Zoom out">
            <MinusIc />
          </button>
          <button type="button" className="pc" onClick={() => zoom(1 / (at?.v.z ?? 1))} aria-label={`Zoom ${percent(at?.v.z)}. Show at 100%`} title="Show at 100%">
            {percent(at?.v.z)}
          </button>
          <button type="button" className="f-ib" onClick={() => zoom(1.25)} aria-label="Zoom in" title="Zoom in">
            <Plus size={16} />
          </button>
          <button type="button" className="pc" onClick={showAll} title="Show all boards" aria-pressed={!!at && at.v.z === all && !left.has(f.id)}>
            Fit
          </button>
        </div>
      </div>
    </>
  );
}

const percent = (z = 1) => `${Math.round(z * 100)}%`;

/** The boards that are live pages. They change when the view rests: a fast move loads nothing on its way. */
function useLive(boards: readonly Board[], at: { v: View; s: Size } | null): { on: ReadonlySet<string>; full: boolean } {
  const [on, setOn] = useState<ReadonlySet<string>>(() => new Set());
  const first = on.size === 0;
  useEffect(() => {
    if (!at) return;
    const set = () =>
      setOn((now) => {
        const next = liveBoards(boards, at.v, at.s, now);
        return next.size === now.size && [...next].every((n) => now.has(n)) ? now : next;
      });
    if (first) return set();
    const t = window.setTimeout(set, 150);
    return () => window.clearTimeout(t);
  }, [boards, at, first]);
  return { on, full: on.size > 0 && on.size < boards.length };
}

/** The boards as a list: a pick shows the board. */
function BoardList({ boards, show }: { boards: readonly Board[]; show: (b: Board) => void }) {
  const button = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        ref={button}
        type="button"
        className={'f-pill soft pick' + (open ? ' open' : '')}
        aria-haspopup="listbox"
        aria-expanded={open}
        title="Go to a board"
        onClick={() => setOpen(!open)}
      >
        {plural(boards.length, 'board')}
        <span className="pick-c" aria-hidden="true">
          <ChevDown size={14} />
        </span>
      </button>
      {open && button.current && (
        <PickerMenu
          anchor={button.current}
          value=""
          options={boards.map((b) => ({ value: b.name, label: b.title }))}
          label="Go to a board"
          onPick={(name) => {
            setOpen(false);
            button.current?.focus();
            const b = boards.find((x) => x.name === name);
            if (b) show(b);
          }}
          onClose={(back = true) => {
            setOpen(false);
            if (back) button.current?.focus();
          }}
        />
      )}
    </>
  );
}

/** One board. A move of the canvas does not draw it again: a frame would load anew. */
const BoardView = memo(function BoardView({
  space,
  b,
  f,
  titled,
  live,
  full,
}: {
  space: string;
  b: Board;
  f?: ThreadFile;
  titled: boolean;
  live: boolean;
  full: boolean;
}) {
  const shown = f && shownAs(f);
  return (
    <div className="cv-b" data-board={b.name} style={{ left: b.x, top: b.y, width: b.w, height: b.h, '--w': `${Math.min(b.w, b.h * 1.6)}px` } as CSSProperties}>
      {titled && <span className="cv-t">{b.title}</span>}
      {!f ? (
        <p className="cv-none" title={b.title}>
          <span>
            <b>Not in this thread</b> {b.name}
          </span>
        </p>
      ) : shown !== 'page' && shown !== 'image' ? (
        <p className="cv-none">This board is not a page. Open it to read it.</p>
      ) : !live ? (
        full && <p className="cv-none">Zoom in to load this board.</p>
      ) : shown === 'image' ? (
        <img src={contentUrl(space, f)} alt="" draggable={false} />
      ) : (
        // No scripts, no origin, no input: the same rules as on the page of the file.
        <iframe src={contentUrl(space, f)} title={b.title} sandbox="" referrerPolicy="no-referrer" allow="" tabIndex={-1} inert />
      )}
      {f && <FileLink space={space} f={f} className="cv-o" label={`Open ${b.title}`} title={b.title} />}
    </div>
  );
});
