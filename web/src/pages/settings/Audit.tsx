import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import type { AuditEntry, Project } from '../../api/client';
import { useAgents, useAudit, usePeople, useProjects } from '../../api/hooks';
import {
  auditFacts,
  auditFilter,
  auditTitle,
  auditWho,
  exportHref,
  keepText,
  KINDS,
  NO_PICK,
  RESULTS,
  TIMES,
  type AuditPick,
} from '../../lib/audit';
import { agoWords, capital } from '../../lib/format';
import { useCtx } from '../../shell/me';
import { ErrorLine, QueryState } from '../../ui/bits';
import { ChevDown, ChevRight } from '../../ui/icons';
import { Picker } from '../../ui/Picker';
import { Card } from '../../ui/SettingsFrame';
import { EmptyLine, EtherHead } from './parts';

/** The audit of all projects: for the owners. */
export function AuditPage() {
  return (
    <>
      <EtherHead title="Audit">
        What the runs in projects did outside their sandbox: the model calls, the Git calls, the network connections and the Ether tools. Only owners see
        this page. Personal chats are not here. An entry has no prompt, no answer and no key.
      </EtherHead>
      <AuditList />
    </>
  );
}

/** The audit of one project: for the owners and the person who made it. */
export function ProjectAudit({ p }: { p: Project }) {
  return (
    <>
      <p className="muted">
        What the runs of this project did outside their sandbox. Only an owner and the person who made the project see this page. An entry
        has no prompt, no answer and no key.
      </p>
      <AuditList project={p.id} />
    </>
  );
}

function AuditList({ project }: { project?: string }) {
  const [at, setAt] = useState(() => ({ pick: { ...NO_PICK, project: project ?? '' }, now: Date.now() }));
  const { pick } = at;
  // The time counts from the pick: the pages of a list then fit together.
  const set = (p: Partial<AuditPick>) => setAt({ pick: { ...pick, ...p }, now: Date.now() });
  const filter = auditFilter(pick, at.now);
  const q = useAudit(filter);
  const names = (none: string, list: { id: string; name: string }[] | undefined) => [
    { value: '', label: none },
    ...(list ?? []).map((x) => ({ value: x.id, label: x.name })),
  ];
  const people = names('All people', usePeople().data);
  const agents = names('All agents', useAgents().data);
  const projects = names('All projects', useProjects().data);
  const entries = q.data?.pages.flatMap((p) => p.entries) ?? [];
  const keep = q.data?.pages[0]?.keep_days;
  return (
    <Card>
      <div className="audit-filters" role="group" aria-label="Filters">
        <Picker label="Time" variant="pill" value={pick.time} options={[...TIMES]} onChange={(time) => set({ time })} />
        <Picker label="Kind" variant="pill" value={pick.kind} options={[...KINDS]} onChange={(kind) => set({ kind })} />
        <Picker label="Result" variant="pill" value={pick.result} options={[...RESULTS]} onChange={(result) => set({ result })} />
        <Picker label="Person" variant="pill" value={pick.person} options={people} onChange={(person) => set({ person })} />
        <Picker label="Agent" variant="pill" value={pick.agent} options={agents} onChange={(agent) => set({ agent })} />
        {!project && <Picker label="Project" variant="pill" value={pick.project} options={projects} onChange={(x) => set({ project: x })} />}
      </div>
      <QueryState q={q} what="the audit" />
      {q.data && entries.length === 0 && <EmptyLine>No entries for these filters.</EmptyLine>}
      {entries.length > 0 && (
        <div>
          {entries.map((e) => (
            <Entry key={`${e.kind}:${e.id}`} e={e} />
          ))}
        </div>
      )}
      {q.data && q.error && <ErrorLine error={q.error} />}
      <div className="acts">
        {q.hasNextPage && (
          <button type="button" className="f-btn" disabled={q.isFetching} onClick={() => void q.fetchNextPage()}>
            {q.isFetchingNextPage ? 'Loading…' : 'Show more'}
          </button>
        )}
        {q.data && (
          <button type="button" className="f-btn" disabled={q.isFetching} onClick={() => set({})}>
            Refresh
          </button>
        )}
        {entries.length > 0 &&
          (['csv', 'json'] as const).map((f) => (
            <a key={f} className="f-btn" href={exportHref(filter, f)} download>
              Download {f.toUpperCase()}
            </a>
          ))}
      </div>
      {keep !== undefined && <EmptyLine>{keepText(keep)} A download has all entries that the filters show, not only this page.</EmptyLine>}
    </Card>
  );
}

function Entry({ e }: { e: AuditEntry }) {
  const team = useCtx().me.deployment.team_space;
  const [open, setOpen] = useState(false);
  return (
    <div className="s-row">
      <button type="button" className="list-row audit-row" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="tx">
          <span className="t">{auditTitle(e)}</span>
          <span className="d">
            {auditWho(e)}
            {!e.ok && <span className="err"> · {e.kind === 'model' ? `Error ${e.result}` : capital(e.result)}</span>}
          </span>
        </span>
        <span className="w">{capital(agoWords(e.created))}</span>
        <span className="faint" style={{ display: 'inline-flex', flex: 'none' }}>
          {open ? <ChevDown /> : <ChevRight />}
        </span>
      </button>
      {open && (
        <div className="s-more">
          <dl className="audit-facts">
            {auditFacts(e).map(([k, v]) => (
              <div key={k}>
                <dt>{k}</dt>
                <dd>{v}</dd>
              </div>
            ))}
          </dl>
          {e.thread && (
            <Link to="/threads/$space/$id" params={{ space: team, id: e.thread }}>
              Open the thread
            </Link>
          )}
        </div>
      )}
    </div>
  );
}
