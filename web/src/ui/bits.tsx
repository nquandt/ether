import type { ReactNode } from 'react';
import { errorText } from '../api/client';
import type { PlanItem } from './types';
import { Check } from './icons';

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
}: {
  value: T;
  options: { value: T; label: ReactNode }[];
  onChange: (v: T) => void;
}) {
  return (
    <span className="f-seg">
      {options.map((o) => (
        <button key={o.value} type="button" className={o.value === value ? 'on' : ''} onClick={() => onChange(o.value)}>
          {o.label}
        </button>
      ))}
    </span>
  );
}

export function ErrorLine({ error }: { error: unknown }) {
  if (!error) return null;
  return <p className="err">{errorText(error)}</p>;
}

/** The plan checklist of a run. */
export function PlanList({ plan, failed }: { plan: PlanItem[]; failed?: boolean }) {
  const doing = plan.findIndex((p) => p.state === 'doing');
  return (
    <div className="plan">
      {plan.map((p, i) => {
        const stuck = failed && i === doing;
        return (
          <div key={i} className={`pl ${p.state}`}>
            {p.state === 'done' ? (
              <span className="pm ok">
                <Check />
              </span>
            ) : stuck ? (
              <span className="pm bad">!</span>
            ) : p.state === 'doing' ? (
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

export function Field({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <label className="fld">
      <span className="fl">{label}</span>
      {children}
      {hint && <span className="fh">{hint}</span>}
    </label>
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
