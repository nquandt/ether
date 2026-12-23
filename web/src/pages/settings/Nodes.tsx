import { useState } from 'react';
import { useAgents, useNodes, usePeople, useProjects } from '../../api/hooks';
import { plural } from '../../lib/format';
import { spaceName, useCtx } from '../../shell/me';
import { Dot, QueryState } from '../../ui/bits';
import { Copy } from '../../ui/icons';
import { Card } from '../../ui/SettingsFrame';
import { EtherHead } from './parts';
import { StorageCard } from './Storage';

/** Names for space IDs, from what the app already knows. */
function useSpaceNames(): (id: string) => string {
  const { me } = useCtx();
  const projects = useProjects();
  const agents = useAgents();
  const people = usePeople();
  return (id) => {
    if (id === me.deployment.team_space) return 'Team';
    if (id === me.deployment.id) return 'Deployment';
    const p = projects.data?.find((x) => x.space === id);
    if (p) return p.name;
    const a = agents.data?.find((x) => x.space === id);
    if (a) return a.name;
    const person = people.data?.find((x) => x.space === id) ?? (me.person.space === id ? me.person : undefined);
    if (person) return spaceName(person.name);
    return id;
  };
}

function days(ms: number): string {
  const d = Math.floor((ms - Date.now()) / 86_400_000);
  return d < 0 ? 'expired' : plural(d, 'day');
}

/** The nodes of a personal Ether and, for an owner, the storage. */
export function NodesPage() {
  const { me } = useCtx();
  const nodes = useNodes();
  const name = useSpaceNames();
  const [pair, setPair] = useState(false);
  const [copied, setCopied] = useState(false);
  const v = nodes.data;
  const list = v?.nodes ?? [];
  const cmd = v ? `ether join ${v.ticket}` : '';

  return (
    <>
      <EtherHead title="Nodes and storage">The computers that run this Ether, and where its data is.</EtherHead>
      <Card title="Nodes">
        <QueryState q={nodes} what="the nodes" />
        <table className="table">
          <thead>
            <tr>
              <th>Node</th>
              <th className="hide-ph">Leads</th>
              <th>Sandboxes</th>
              <th>State</th>
            </tr>
          </thead>
          <tbody>
            {list.map((n) => (
              <tr key={n.id}>
                <td>
                  <b style={{ fontWeight: 600 }}>{n.name}</b>
                  <span className="d">
                    {n.this_node ? 'this node' : ''}
                    {n.cert_expires ? `${n.this_node ? ' · ' : ''}certificate ${days(n.cert_expires)}` : ''}
                  </span>
                </td>
                <td className="hide-ph">{n.leads.length ? n.leads.map(name).join(', ') : <span className="faint">nothing</span>}</td>
                <td>{n.slots != null ? `${n.running ?? 0} of ${n.slots}` : <span className="faint">none</span>}</td>
                <td>
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
                    <Dot tone={n.problem ? 'danger' : n.online ? 'ok' : 'faint'} />
                    {n.problem ?? (n.online ? 'Online' : 'Offline')}
                  </span>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        <div className="form">
          <div className="acts">
            <button className="f-btn" onClick={() => setPair(!pair)}>
              Pair a node
            </button>
          </div>
          {pair && v && (
            <>
              <p className="muted" style={{ fontSize: 14 }}>
                Install Ether on the other machine and run this there. The ticket lets it join this Ether.
              </p>
              <div className="copy-line">
                <span>{cmd}</span>
                <button
                  className="f-ib"
                  aria-label="Copy"
                  onClick={() => {
                    void navigator.clipboard?.writeText(cmd).then(() => setCopied(true));
                  }}
                >
                  <Copy />
                </button>
              </div>
              {copied && <span className="faint">Copied.</span>}
            </>
          )}
        </div>
      </Card>
      {me.person.owner && <StorageCard />}
    </>
  );
}
