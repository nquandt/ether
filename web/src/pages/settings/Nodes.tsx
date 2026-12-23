import { useState } from 'react';
import { useAgents, useNodes, usePeople, useProjects, useVersion } from '../../api/hooks';
import { certText, leadsText, slotsText } from '../../lib/nodes';
import { spaceName, useCtx } from '../../shell/me';
import { Dot, QueryState } from '../../ui/bits';
import { Copy } from '../../ui/icons';
import { Card } from '../../ui/SettingsFrame';
import { EtherHead } from './parts';
import { StorageCard } from './Storage';

/** The name of a space that a person knows: a project, an agent, a person. */
function useSpaceNames(): (id: string) => string | undefined {
  const { me } = useCtx();
  const projects = useProjects();
  const agents = useAgents();
  const people = usePeople();
  return (id) => {
    const p = projects.data?.find((x) => x.space === id);
    if (p) return p.name;
    const a = agents.data?.find((x) => x.space === id);
    if (a) return a.name;
    const person = people.data?.find((x) => x.space === id) ?? (me.person.space === id ? me.person : undefined);
    return person && spaceName(person.name);
  };
}

/** The nodes of a personal Ether, this browser and, for an owner, the storage. */
export function NodesPage() {
  const { me } = useCtx();
  const nodes = useNodes();
  const name = useSpaceNames();
  const [pair, setPair] = useState(false);
  const [copied, setCopied] = useState(false);
  const now = Date.now();
  const v = nodes.data;
  const list = v?.nodes ?? [];
  const cmd = v ? `ether join ${v.ticket}` : '';

  return (
    <>
      <EtherHead title="Nodes and storage">The computers that run this Ether, and where its data is.</EtherHead>
      <Card
        title={v ? `${me.deployment.name} · ${list.filter((n) => n.online).length} online` : 'Nodes'}
        action={
          <button className="f-btn pri" aria-expanded={pair} onClick={() => setPair(!pair)}>
            Pair a node
          </button>
        }
      >
        <QueryState q={nodes} what="the nodes" />
        {pair && v && (
          <div className="form">
            <p className="muted" style={{ fontSize: 14 }}>
              Install Ether on the other computer and run this there. The ticket lets it join this Ether. It takes work as soon as it is
              online.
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
          </div>
        )}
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
            {list.map((n) => {
              const cert = certText(n.cert_expires, now);
              return (
                <tr key={n.id}>
                  <td>
                    <b style={{ fontWeight: 600 }}>{n.name}</b>
                    <span className="d">
                      {n.this_node ? 'this node' : ''}
                      {n.this_node && cert ? ' · ' : ''}
                      {cert && <span style={cert.soon ? { color: 'var(--warn)' } : undefined}>{cert.text}</span>}
                    </span>
                  </td>
                  <td className="hide-ph">{leadsText(n.leads, name)}</td>
                  <td>{slotsText(n)}</td>
                  <td>
                    <span style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
                      <Dot tone={n.problem ? 'danger' : n.online ? 'ok' : 'faint'} />
                      {n.problem ?? (n.online ? 'Online' : 'Offline')}
                    </span>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </Card>
      <ThisBrowser node={list.find((n) => n.this_node)?.name} />
      {me.person.owner && <StorageCard />}
    </>
  );
}

/** The node that this browser talks to, at which address, and who is signed in. */
function ThisBrowser({ node }: { node: string | undefined }) {
  const { me } = useCtx();
  const name = useVersion().data?.node_name ?? node;
  return (
    <Card title="This browser">
      <div className="f-kv">
        <span>Node</span>
        <span>{name ?? '…'}</span>
        <span>Address</span>
        <span>{window.location.origin}</span>
        <span>Signed in as</span>
        <span>{me.person.name}</span>
      </div>
    </Card>
  );
}
