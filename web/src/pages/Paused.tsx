import { useQueryClient } from '@tanstack/react-query';
import { useCompany, useNodes, useThreads } from '../api/hooks';
import { agoWords } from '../lib/format';
import { NodeIc, Retry } from '../ui/icons';
import { Bare } from './SignIn';

/** "Ether is paused": no node answers (row 10, Paused). */
export function PausedView() {
  const qc = useQueryClient();
  const nodes = useNodes();
  const threads = useThreads();
  const company = useCompany();
  const last = company ? undefined : nodes.data?.nodes.find((n) => n.this_node);
  const lastSeen = qc.getQueryState(['me'])?.dataUpdatedAt;
  const active = (threads.data ?? []).filter((t) => t.state === 'running' || t.state === 'needs_you').length;
  return (
    <div style={{ width: '100%', maxWidth: 640, padding: '80px 24px 40px', display: 'flex', flexDirection: 'column' }}>
      <span
        style={{
          width: 44,
          height: 44,
          borderRadius: 10,
          background: 'var(--segment-on)',
          display: 'inline-flex',
          alignItems: 'center',
          justifyContent: 'center',
          color: 'var(--muted-foreground)',
        }}
      >
        <NodeIc />
      </span>
      <h1 style={{ fontSize: 28, lineHeight: '34px', fontWeight: 700, letterSpacing: '-0.02em', padding: '16px 0 8px' }}>
        Ether is paused
      </h1>
      <p className="muted" style={{ fontSize: 15, lineHeight: '23px', paddingBottom: 24 }}>
        {company
          ? 'Ether does not answer, so nothing new is saved. Work continues where it stopped when Ether is back. If this takes long, tell the people who run it.'
          : 'No node is on, so nothing runs and nothing new is saved. Turn on any node of the mesh and Ether continues where it stopped.'}
      </p>
      <div className="f-kv" style={{ gridTemplateColumns: '116px minmax(0,1fr)' }}>
        {last && (
          <>
            <span>Last node seen</span>
            <span>
              {last.name}
              {lastSeen ? ` · ${agoWords(lastSeen)}` : ''}
            </span>
          </>
        )}
        {threads.data && (
          <>
            <span>Runs</span>
            <span>{active === 0 ? 'None were running' : `${active} wait at their last saved step`}</span>
          </>
        )}
        <span>While paused</span>
        <span>GitHub events and schedules wait. Ether reads them when {company ? 'it' : 'a node'} is back.</span>
        <span>This browser</span>
        <span>Shows what it saw last, read-only. New messages wait here.</span>
      </div>
      <div className="acts" style={{ paddingTop: 28, gap: 12 }}>
        <button className="f-btn lg" onClick={() => void qc.invalidateQueries()}>
          <Retry />
          Try again
        </button>
        <span className="faint" style={{ fontSize: 13 }}>
          Ether checks again every 30 s
        </span>
      </div>
    </div>
  );
}

/** Paused before the app ever loaded: nothing to show but the notice. */
export function Paused({ bare }: { bare?: boolean }) {
  if (!bare) return <PausedView />;
  return (
    <Bare>
      <PausedView />
    </Bare>
  );
}
