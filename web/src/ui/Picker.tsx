import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties, KeyboardEvent, ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { useIsPhone } from '../lib/format';
import type { PickOption } from '../lib/picker';
import { FILTER_AT, filterOptions, groupOptions, moveActive, placeMenu, shownOrder, typeAhead } from '../lib/picker';
import { Check, ChevDown, Search } from './icons';

export type { PickOption } from '../lib/picker';

/**
 * A choice from a list, in place of a native <select>: a button that opens a
 * themed menu (a sheet on the phone). Long lists get a filter field; groups
 * get headings; the current option has a check. Keys: arrows, Home, End,
 * PageUp, PageDown, Enter or Space to pick, Escape to close, letters to jump.
 *
 * `variant`: 'pill' for the composer pills, 'field' for a form field.
 */
export function Picker<V extends string>({
  value,
  options,
  onChange,
  label,
  variant = 'field',
  icon,
  disabled,
  title,
  style,
  className,
  mono,
  typed,
  none = '—',
}: {
  value: V;
  options: PickOption<V>[];
  onChange: (v: V) => void;
  /** More options from the text in the filter field, which then always shows. */
  typed?: (text: string) => PickOption<V>[];
  /** What the button says while nothing is picked. */
  none?: string;
  /** What the choice is, for screen readers and the sheet heading. */
  label: string;
  variant?: 'pill' | 'field';
  icon?: ReactNode;
  disabled?: boolean;
  title?: string;
  style?: CSSProperties;
  className?: string;
  /** Show the labels in the mono font (repos, ids). */
  mono?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const current = options.find((o) => o.value === value);
  const close = (focus = true) => {
    setOpen(false);
    if (focus) trigger.current?.focus();
  };
  const onKey = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (disabled) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      setOpen(true);
    }
  };
  const cls =
    (variant === 'pill' ? 'f-pill soft pick' : 'inp pick') + (className ? ` ${className}` : '') + (open ? ' open' : '');
  return (
    <>
      <button
        ref={trigger}
        type="button"
        className={cls}
        style={style}
        disabled={disabled}
        title={title ?? (current ? `${label}: ${current.label}` : label)}
        aria-label={`${label}: ${current?.label ?? 'none'}`}
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        onKeyDown={onKey}
      >
        {icon}
        <span className={'pick-v' + (mono ? ' mono' : '')}>{current?.label ?? none}</span>
        <span className="pick-c" aria-hidden="true">
          <ChevDown size={14} />
        </span>
      </button>
      {open && trigger.current && (
        <PickerMenu
          anchor={trigger.current}
          value={value}
          options={options}
          label={label}
          mono={mono}
          typed={typed}
          onPick={(v) => {
            close();
            if (v !== value) onChange(v);
          }}
          onClose={close}
        />
      )}
    </>
  );
}

/** The menu alone, for a trigger of another shape. */
export function PickerMenu<V extends string>({
  anchor,
  value,
  options,
  label,
  mono,
  typed: fromText,
  onPick,
  onClose,
}: {
  anchor: HTMLElement;
  value: V;
  options: PickOption<V>[];
  label: string;
  mono?: boolean;
  typed?: (text: string) => PickOption<V>[];
  onPick: (v: V) => void;
  onClose: (focus?: boolean) => void;
}) {
  const phone = useIsPhone();
  const id = useId();
  const [query, setQuery] = useState('');
  const withFilter = options.length > FILTER_AT || !!fromText;
  const shown = useMemo(
    () => shownOrder([...filterOptions(options, query), ...((query.trim() && fromText?.(query.trim())) || [])]),
    [options, query, fromText],
  );
  const groups = useMemo(() => groupOptions(shown), [shown]);
  const [active, setActive] = useState(() => {
    const i = shown.findIndex((o) => o.value === value);
    return i >= 0 ? i : moveActive(shown, -1, 'ArrowDown');
  });
  const pop = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const filter = useRef<HTMLInputElement>(null);
  const typed = useRef({ text: '', at: 0 });
  const [place, setPlace] = useState<CSSProperties>({ visibility: 'hidden' });

  // The filter changes the list: the first match is active.
  useEffect(() => {
    if (query) setActive(moveActive(shown, -1, 'ArrowDown'));
  }, [query, shown]);

  // Focus: the filter field when there is one, else the list; once the menu
  // is placed (a hidden element takes no focus).
  const placed = phone || place.visibility !== 'hidden';
  useEffect(() => {
    if (placed) (withFilter ? filter.current : list.current)?.focus();
  }, [withFilter, placed]);

  // Place the menu at the trigger (desktop); the phone uses a sheet.
  useLayoutEffect(() => {
    if (phone) return;
    const at = () => {
      const r = anchor.getBoundingClientRect();
      const m = pop.current;
      const width = Math.max(r.width, 220);
      const p = placeMenu(
        r,
        { width: window.innerWidth, height: window.innerHeight },
        { width, height: m?.scrollHeight ?? 300 },
      );
      setPlace({
        top: p.top ?? 'auto',
        bottom: p.bottom ?? 'auto',
        left: p.left,
        minWidth: width,
        maxHeight: Math.min(p.maxHeight, 420),
      });
    };
    at();
    window.addEventListener('resize', at);
    window.addEventListener('scroll', at, true);
    return () => {
      window.removeEventListener('resize', at);
      window.removeEventListener('scroll', at, true);
    };
  }, [anchor, phone]);

  // A press outside closes it.
  useEffect(() => {
    const down = (e: PointerEvent) => {
      const t = e.target as Node;
      if (pop.current?.contains(t) || anchor.contains(t)) return;
      onClose(false);
    };
    document.addEventListener('pointerdown', down);
    return () => document.removeEventListener('pointerdown', down);
  }, [anchor, onClose]);

  // Keep the active option in view.
  useEffect(() => {
    const el = list.current?.querySelector<HTMLElement>(`[data-i="${active}"]`);
    el?.scrollIntoView?.({ block: 'nearest' });
  }, [active]);

  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      onClose();
      return;
    }
    if (e.key === 'Tab') {
      onClose(false);
      return;
    }
    if (e.key === 'Enter' || (e.key === ' ' && !withFilter)) {
      e.preventDefault();
      const o = shown[active];
      if (o && !o.disabled) onPick(o.value);
      return;
    }
    const next = moveActive(shown, active, e.key);
    if (next !== active || ['ArrowDown', 'ArrowUp', 'Home', 'End', 'PageDown', 'PageUp'].includes(e.key)) {
      // In the filter field Home and End stay with the text.
      if (withFilter && (e.key === 'Home' || e.key === 'End')) return;
      e.preventDefault();
      setActive(next);
      return;
    }
    // Type-ahead when there is no filter field.
    if (!withFilter && e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
      const now = e.timeStamp;
      const t = typed.current;
      t.text = now - t.at > 700 ? e.key : t.text + e.key;
      t.at = now;
      setActive(typeAhead(shown, active, t.text));
    }
  };

  const optionId = (i: number) => `${id}-o${i}`;
  let i = -1;
  const body = (
    <div
      ref={pop}
      className={'menu pick-menu' + (phone ? ' sheet' : '')}
      style={phone ? undefined : { ...place, position: 'fixed', width: 'max-content', maxWidth: 'min(440px, calc(100vw - 16px))' }}
      onKeyDown={onKey}
    >
      {phone && (
        <div className="pick-head">
          <span className="m-grab" />
          <b>{label}</b>
        </div>
      )}
      {withFilter && (
        <label className="pick-filter">
          <Search size={14} />
          <input
            ref={filter}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={fromText ? 'Filter, or type a path' : 'Filter'}
            autoCapitalize="none"
            aria-label={`Filter: ${label}`}
            aria-controls={`${id}-list`}
            aria-activedescendant={active >= 0 ? optionId(active) : undefined}
            role="combobox"
            aria-expanded="true"
            autoComplete="off"
            spellCheck={false}
          />
        </label>
      )}
      <div
        ref={list}
        id={`${id}-list`}
        className="pick-list"
        role="listbox"
        aria-label={label}
        tabIndex={withFilter ? -1 : 0}
        aria-activedescendant={!withFilter && active >= 0 ? optionId(active) : undefined}
      >
        {groups.map((g) => (
          <div key={g.group ?? ''} role="group" aria-label={g.group ?? undefined}>
            {g.group && groups.length > 1 && <p className="pick-g">{g.group}</p>}
            {g.items.map((o) => {
              i += 1;
              const n = i;
              const on = o.value === value;
              return (
                <div
                  key={o.value}
                  id={optionId(n)}
                  data-i={n}
                  role="option"
                  aria-selected={on}
                  aria-disabled={o.disabled || undefined}
                  className={'pick-o' + (n === active ? ' act' : '') + (on ? ' on' : '') + (o.disabled ? ' off' : '')}
                  onPointerMove={() => n !== active && setActive(n)}
                  onClick={() => !o.disabled && onPick(o.value)}
                >
                  <span className="pick-k">{on && <Check size={14} />}</span>
                  <span className={'pick-l' + (mono ? ' mono' : '')}>{o.label}</span>
                  {o.hint && <span className="pick-h">{o.hint}</span>}
                </div>
              );
            })}
          </div>
        ))}
        {shown.length === 0 && <p className="pick-none">Nothing matches</p>}
      </div>
    </div>
  );
  const root = anchor.closest('.o') ?? document.body;
  return createPortal(
    phone ? (
      <div className="pick-layer">
        <div className="m-scrim pick-scrim" onClick={() => onClose()} />
        {body}
      </div>
    ) : (
      body
    ),
    root,
  );
}
