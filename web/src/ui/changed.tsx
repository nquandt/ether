import { useState } from 'react';
import { useAct } from '../api/hooks';
import { changedOf, diffFields, versionOf, type Diff, type FormField } from '../lib/changed';
import { ErrorLine } from './bits';

/**
 * The save of an edit form with a version check. `opened` is the version
 * of the object when the form opened; `send` saves with a version. The
 * form keeps its version until a save works, so a change by someone else
 * in between is found by the node (409 `changed`), not hidden by a refresh.
 */
export function useEdit<R>(
  opened: number | undefined,
  send: (version: number | undefined) => Promise<R>,
  onSaved?: (r: R) => void,
) {
  const [base, setBase] = useState(opened);
  const [review, setReview] = useState<Diff[] | null>(null);
  const act = useAct((v: number | undefined) => send(v));
  const current = changedOf(act.error);
  const run = (v: number | undefined) => {
    setReview(null);
    act.mutate(v, {
      onSuccess: (r) => {
        setBase(versionOf(r) ?? v);
        onSaved?.(r);
      },
    });
  };
  return {
    act,
    current,
    review,
    blocked: act.blocked,
    error: current ? null : act.error,
    /** Saves with the version the form opened at. */
    save: () => run(base),
    /** Saves over the change of the other person. */
    saveAnyway: () => run(versionOf(current)),
    /** Loads the values saved now into the form, and shows what differed. */
    reviewChanges: (fields: FormField[], load: (current: Record<string, unknown>) => void) => {
      if (!current) return;
      setReview(diffFields(fields, current));
      setBase(versionOf(current));
      load(current);
      act.reset();
    },
    dismissReview: () => setReview(null),
  };
}

type Edit = ReturnType<typeof useEdit>;

/**
 * The note of a form whose object changed since it opened: the person's
 * input stays; "Review changes" loads the new values and lists what
 * differed, "Save mine anyway" saves over it. With no conflict it shows the
 * form's error, if any.
 */
export function Changed({
  edit,
  fields,
  load,
}: {
  edit: Edit;
  fields: FormField[];
  load: (current: Record<string, unknown>) => void;
}) {
  if (edit.review) {
    return (
      <div className="confirm" role="status">
        <b>Loaded the saved values.</b>
        {edit.review.length === 0 ? (
          <span className="muted">The other change matches yours.</span>
        ) : (
          <span className="muted">
            What differs from what you had:
            <ul style={{ margin: '4px 0 0', paddingLeft: 18 }}>
              {edit.review.map((d) => (
                <li key={d.label}>
                  {d.label}: now <b>{d.theirs || '(empty)'}</b>, you had <b>{d.mine || '(empty)'}</b>
                </li>
              ))}
            </ul>
          </span>
        )}
        <span className="acts">
          <button type="button" className="f-btn" onClick={edit.dismissReview}>
            Done
          </button>
        </span>
      </div>
    );
  }
  if (!edit.current) return <ErrorLine error={edit.error} />;
  return (
    <div className="confirm" role="alert">
      <b>This changed since you opened it</b>
      <span className="muted">Someone saved it after you opened this form. What you typed is still here.</span>
      <span className="acts">
        <button type="button" className="f-btn" onClick={() => edit.reviewChanges(fields, load)}>
          Review changes
        </button>
        <button type="button" className="f-btn danger" disabled={edit.blocked} onClick={edit.saveAnyway}>
          Save mine anyway
        </button>
      </span>
    </div>
  );
}
