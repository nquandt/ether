import { useState } from 'react';
import type { Project, WorkSourceView } from '../../api/client';
import { api, call } from '../../api/client';
import { useAct, useWorkSource } from '../../api/hooks';
import { agoWords, capital } from '../../lib/format';
import { foundLine } from '../../lib/workSource';
import { Confirm, ErrorLine, Field, QueryState } from '../../ui/bits';
import { Card } from '../../ui/SettingsFrame';

/** Where the project takes work items from, besides the ones that people add in Ether. */
export function WorkItemsPage({ p, admin }: { p: Project; admin: boolean }) {
  const view = useWorkSource(p.id);
  const can = admin && p.archived == null;
  return (
    <Card title="From Azure DevOps">
      <p className="muted">
        Ether shows the open work items of an Azure DevOps project on the board, so that people and agents can work on them here. Azure
        DevOps stays correct: the title, the text and the state are changed there. Ether only reads the items and adds comments, for example
        with the pull request.
      </p>
      <QueryState q={view} what="where the work items come from" />
      {view.data && <Source key={JSON.stringify(view.data.source ?? null)} p={p} v={view.data} can={can} />}
    </Card>
  );
}

function Source({ p, v, can }: { p: Project; v: WorkSourceView; can: boolean }) {
  const path = { params: { path: { id: p.id } } };
  const [edit, setEdit] = useState(false);
  const [stop, setStop] = useState(false);
  const read = useAct(() => call(api.POST('/projects/{id}/work-source/sync', path)));
  const off = useAct(() => call(api.DELETE('/projects/{id}/work-source', path)));
  const s = v.source;
  if (!s) return can ? <SourceForm p={p} v={v} /> : <p>This project takes no work items from Azure DevOps.</p>;
  if (edit) return <SourceForm p={p} v={v} close={() => setEdit(false)} />;
  return (
    <>
      <div className="f-kv">
        <span>Project</span>
        <span>{s.project}</span>
        {s.area && (
          <>
            <span>Area path</span>
            <span>{s.area}</span>
          </>
        )}
        {s.tag && (
          <>
            <span>Tag</span>
            <span>{s.tag}</span>
          </>
        )}
        {v.sync?.ok != null && (
          <>
            <span>Last read</span>
            <span>
              {capital(agoWords(v.sync.ok))}. {foundLine(v.sync)}
            </span>
          </>
        )}
      </div>
      {v.sync?.error && (
        <p className="err" role="status">
          The last read did not work, and the items stay as they were: {v.sync.error}
        </p>
      )}
      <ErrorLine error={read.error ?? off.error} />
      {p.archived == null && (
        <div className="acts">
          <button className="f-btn" disabled={read.blocked} onClick={() => read.mutate(undefined)}>
            {read.isPending ? 'Reading…' : 'Read now'}
          </button>
          {can && (
            <>
              <button className="f-btn" onClick={() => setEdit(true)}>
                Change
              </button>
              <button className="f-btn" disabled={off.blocked} onClick={() => setStop(true)}>
                Stop
              </button>
            </>
          )}
        </div>
      )}
      <Confirm
        open={stop}
        title="Take no more items from Azure DevOps?"
        effect="The items that nobody worked with in Ether go from the board. The others stay, as items of Ether. Nothing changes in Azure DevOps."
        action="Stop"
        busy={off.isPending}
        onConfirm={() => off.mutate(undefined, { onSettled: () => setStop(false) })}
        onCancel={() => setStop(false)}
      />
    </>
  );
}

function SourceForm({ p, v, close }: { p: Project; v: WorkSourceView; close?: () => void }) {
  const [project, setProject] = useState(v.source?.project ?? v.choices[0] ?? '');
  const [area, setArea] = useState(v.source?.area ?? '');
  const [tag, setTag] = useState(v.source?.tag ?? '');
  const save = useAct(() =>
    call(
      api.PUT('/projects/{id}/work-source', {
        params: { path: { id: p.id } },
        body: { host: 'azure_devops', project: project.trim(), area: area.trim() || null, tag: tag.trim() || null },
      }),
    ),
  );
  const list = `ado-${p.id}`;
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate(undefined, { onSuccess: () => close?.() });
      }}
    >
      <Field label="Azure DevOps project" hint="As project, or organization/project.">
        <input className="inp" list={list} value={project} onChange={(e) => setProject(e.target.value)} />
      </Field>
      <datalist id={list}>
        {v.choices.map((c) => (
          <option key={c} value={c} />
        ))}
      </datalist>
      <Field label="Area path" hint="Only the items in this area and the areas below it. Empty: all.">
        <input className="inp" value={area} onChange={(e) => setArea(e.target.value)} />
      </Field>
      <Field label="Tag" hint="Only the items with this tag. Empty: all.">
        <input className="inp" value={tag} onChange={(e) => setTag(e.target.value)} />
      </Field>
      <p className="s-note">
        {p.acts_as.kind === 'agent'
          ? 'The agent of this project reads the items. Each member of the project sees all that the agent can read there.'
          : 'Ether reads the items as the owner of this project.'}
      </p>
      <ErrorLine error={save.error} />
      <div className="acts">
        <button className="f-btn pri" disabled={!project.trim() || save.blocked}>
          {save.isPending ? 'Reading…' : v.source ? 'Save' : 'Show these items'}
        </button>
        {close && (
          <button type="button" className="f-btn" onClick={close}>
            Cancel
          </button>
        )}
      </div>
    </form>
  );
}
