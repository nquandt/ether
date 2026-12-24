import { cloneElement, isValidElement, useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { errorText } from '../api/client';
import type { PlanItem } from './types';
import { Check } from './icons';
import { capital } from '../lib/format';
import { planMarks } from '../lib/plan';
import { loadState } from '../lib/query';

export type Tone = 'warn' | 'danger' | 'info' | 'ok' | 'violet' | 'faint';

export function Dot({ tone, size = 8 }: { tone: Tone; size?: number }) {
  if (tone === 'info') return <span className="f-live" />;
  return (
    <span
      className="dot-i"
      style={{ width: size, height: size, borderRadius: size / 2, background: `var(--${tone})` }}
    />
  );
}

export function Seg<T extends string>({
  value,
  options,
  onChange,
  disabled,
  label,
}: {
  value: T;
  options: { value: T; label: ReactNode }[];
  onChange: (v: T) => void;
  disabled?: boolean;
  /** A name for the group, when no Group around it names it. */
  label?: string;
}) {
  return (
    <span className="f-seg" role="group" aria-label={label}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          className={o.value === value ? 'on' : ''}
          aria-pressed={o.value === value}
          disabled={disabled}
          onClick={() => o.value !== value && onChange(o.value)}
        >
          {o.label}
        </button>
      ))}
    </span>
  );
}

export function ErrorLine({ error }: { error: unknown }) {
  if (!error) return null;
  return (
    <p className="err" role="alert">
      {capital(errorText(error))}
    </p>
  );
}

/** Text with code in backticks. */
export function Ticks({ text }: { text: string }) {
  return (
    <>
      {text.split('`').map((t, i) =>
        i % 2 ? (
          <span key={i} className="mono">
            {t}
          </span>
        ) : (
          t
        ),
      )}
    </>
  );
}

/** Added and deleted lines; a zero says nothing. */
export function Delta({ additions, deletions }: { additions: number; deletions: number }) {
  return (
    <>
      {additions > 0 && <span className="d-add">+{additions}</span>}
      {deletions > 0 && <span className="d-del">−{deletions}</span>}
    </>
  );
}

/** A query's loading state and error, shown above its data. */
export function QueryState({ q, what }: { q: { data?: unknown; isPending: boolean; error: unknown }; what: string }) {
  const state = loadState(q);
  if (state === 'loading') {
    return (
      <p className="faint" role="status" style={{ fontSize: 13 }}>
        Loading {what}…
      </p>
    );
  }
  if (state !== 'error') return null;
  return (
    <p className="err" role="alert">
      Could not load {what}: {errorText(q.error)}
    </p>
  );
}

/**
 * Asks before a destructive action, in the page: the button opens a short
 * box that names the effect, with the action and Cancel.
 */
export function Confirm({
  open,
  title,
  effect,
  action,
  busy,
  onConfirm,
  onCancel,
}: {
  open: boolean;
  title: string;
  effect?: ReactNode;
  action: string;
  busy?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const id = useId();
  const ref = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (open) ref.current?.focus();
  }, [open]);
  if (!open) return null;
  return (
    <div
      className="confirm"
      role="alertdialog"
      aria-labelledby={`${id}-t`}
      aria-describedby={effect ? `${id}-d` : undefined}
      onKeyDown={(e) => {
        if (e.key === 'Escape') onCancel();
      }}
    >
      <b id={`${id}-t`}>{title}</b>
      {effect && (
        <span id={`${id}-d`} className="muted">
          {effect}
        </span>
      )}
      <span className="acts">
        <button ref={ref} type="button" className="f-btn danger" disabled={busy} onClick={onConfirm}>
          {action}
        </button>
        <button type="button" className="f-btn" onClick={onCancel}>
          Cancel
        </button>
      </span>
    </div>
  );
}

/** Open state for one Confirm at a time: `ask(key)`, `is(key)`, `close()`. */
export function useConfirm<K extends string = string>() {
  const [key, setKey] = useState<K | null>(null);
  return { ask: (k: K) => setKey(k), is: (k: K) => key === k, close: () => setKey(null), key };
}

/** The plan checklist of a run. */
export function PlanList({ plan, runState }: { plan: PlanItem[]; runState: string }) {
  const marks = planMarks(plan, runState);
  return (
    <div className="plan">
      {plan.map((p, i) => {
        const m = marks[i];
        return (
          <div key={i} className={`pl ${m === 'stuck' ? 'doing' : m}`}>
            {m === 'done' ? (
              <span className="pm ok">
                <Check />
              </span>
            ) : m === 'stuck' ? (
              <span className="pm bad">!</span>
            ) : m === 'doing' ? (
              <span className="pm">
                <span className="f-live" />
              </span>
            ) : (
              <span className="pm todo" />
            )}
            <span>{p.text}</span>
          </div>
        );
      })}
    </div>
  );
}

/**
 * A labelled input: a <label> around one input, select or textarea, with the
 * hint tied to it (aria-describedby). For controls that are not one input
 * (buttons, a segmented control), use Group.
 */
export function Field({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  const hid = useId();
  const tie =
    hint && isValidElement<{ 'aria-describedby'?: string }>(children) && ['input', 'select', 'textarea'].includes(children.type as string);
  return (
    <label className="fld">
      <span className="fl">{label}</span>
      {tie ? cloneElement(children, { 'aria-describedby': hid }) : children}
      {hint && (
        <span className="fh" id={hid}>
          {hint}
        </span>
      )}
    </label>
  );
}

/** A labelled group of controls that are not one input: a click on the
 * label does nothing. */
export function Group({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  const id = useId();
  return (
    <div className="fld" role="group" aria-labelledby={`${id}-l`} aria-describedby={hint ? `${id}-h` : undefined}>
      <span className="fl" id={`${id}-l`}>
        {label}
      </span>
      {children}
      {hint && (
        <span className="fh" id={`${id}-h`}>
          {hint}
        </span>
      )}
    </div>
  );
}

export function Empty({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className="empty">
      <p className="et">{title}</p>
      {children && <div className="ed">{children}</div>}
    </div>
  );
}

/** Calls `fn` on Escape while `on`: closes a side pane or a peek. */
export function useEscape(on: boolean, fn: () => void) {
  useEffect(() => {
    if (!on) return;
    const key = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented) fn();
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [on, fn]);
}
