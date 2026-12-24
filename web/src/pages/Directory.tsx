import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import type { DirectoryEntry } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useDirectory } from '../api/hooks';
import { madeBy, matching, parts } from '../lib/directory';
import { letter, useIsPhone } from '../lib/format';
import { PhoneTop } from '../shell/Shell';
import { Empty, ErrorLine, Field, QueryState } from '../ui/bits';

/** The projects of this Ether: the person opens one, or asks its members to join it. */
export function DirectoryPage() {
  const phone = useIsPhone();
  const all = useDirectory();
  const [text, setText] = useState('');
  const shown = parts(matching(all.data ?? [], text));
  const body = (
    <div className="dir">
      <input
        className="inp"
        type="search"
        aria-label="Find a project"
        placeholder="Name or description"
        value={text}
        onChange={(e) => setText(e.target.value)}
      />
      <QueryState q={all} what="the projects" />
      {shown.map((p) => (
        <section key={p.title} aria-label={p.title}>
          <p className="f-label">{p.title}</p>
          {p.list.map((e) => (
            <Row key={e.id} e={e} />
          ))}
        </section>
      ))}
      {all.data && shown.length === 0 && <Empty title={text.trim() ? 'No project has these words' : 'No projects yet'} />}
    </div>
  );
  if (phone) {
    return (
      <>
        <PhoneTop title="Find a project" />
        <div className="scroll" style={{ padding: '0 16px 16px' }}>
          {body}
        </div>
      </>
    );
  }
  return (
    <div className="f-col">
      <div className="f-head">
        <b>Find a project</b>
        <span className="st">You see the names. The content is for the members.</span>
      </div>
      <div className="scroll">{body}</div>
    </div>
  );
}

function Row({ e }: { e: DirectoryEntry }) {
  const [asking, setAsking] = useState(false);
  const [note, setNote] = useState('');
  const params = { path: { id: e.id } };
  const ask = useAct(() => call(api.POST('/projects/{id}/join', { params, body: { note } })));
  const undo = useAct(() => call(api.DELETE('/projects/{id}/join', { params })));
  return (
    <div className="dir-row">
      <span className="f-av" aria-hidden="true">
        {letter(e.name)}
      </span>
      <div className="tx">
        <b>{e.name}</b>
        {e.description && <span>{e.description}</span>}
        <span className="muted">{madeBy(e)}</span>
      </div>
      <div className="acts">
        {e.standing === 'open' && (
          <Link className="f-btn" to="/projects/$id" params={{ id: e.id }} aria-label={`Open ${e.name}`}>
            Open
          </Link>
        )}
        {e.standing === 'closed' && !asking && (
          <button className="f-btn" aria-label={`Ask to join ${e.name}`} onClick={() => setAsking(true)}>
            Ask to join
          </button>
        )}
        {e.standing === 'asked' && (
          <>
            <span className="muted">You asked</span>
            <button
              className="f-btn"
              aria-label={`Take back the request for ${e.name}`}
              disabled={undo.blocked}
              onClick={() => undo.mutate(undefined)}
            >
              Take back
            </button>
          </>
        )}
        {e.standing === 'declined' && <span className="muted">Declined. You can ask again after a day.</span>}
      </div>
      {asking && e.standing === 'closed' && (
        <form
          className="form"
          onSubmit={(ev) => {
            ev.preventDefault();
            ask.mutate(undefined, { onSuccess: () => setAsking(false) });
          }}
        >
          <Field label="Why (optional)" hint="Each member of the project sees this in their Inbox.">
            <input className="inp" autoFocus maxLength={500} value={note} onChange={(ev) => setNote(ev.target.value)} />
          </Field>
          <div className="acts">
            <button className="f-btn pri" disabled={ask.blocked}>
              Send the request
            </button>
            <button type="button" className="f-btn" onClick={() => setAsking(false)}>
              Cancel
            </button>
          </div>
        </form>
      )}
      <ErrorLine error={ask.error ?? undo.error} />
    </div>
  );
}
