import { useState } from 'react';
import type { MeInfo, Mode } from '../api/client';
import { api, call } from '../api/client';
import { useAct, useNodes, useStorage, useVersion } from '../api/hooks';
import { ErrorLine } from '../ui/bits';
import { BranchIc, CubeIc, FolderIc, UserIc, UsersIc } from '../ui/icons';
import { Bare, } from './SignIn';
import { initials, plural } from '../lib/format';
import { storeLine } from '../lib/storage';

/** First run, step 1: "Just me" or "My team" (row 9, FirstRunWho). */
export function Who({ me }: { me: MeInfo }) {
  const [mode, setMode] = useState<Mode>('just_me');
  const version = useVersion();
  const nodes = useNodes();
  const save = useAct((m: Mode) => call(api.PATCH('/deployment', { body: { mode: m } })));
  const here = nodes.data?.nodes.find((n) => n.this_node);

  const side = (
    <>
      <p className="f-label" style={{ paddingTop: 0 }}>
        Set up
      </p>
      <span className="f-nav on">
        <UserIc />
        Who it is for
      </span>
      <span className="f-nav">
        <CubeIc />
        Model
      </span>
      <span className="f-nav">
        <BranchIc />
        Git host
      </span>
      <span className="f-nav">
        <FolderIc />
        First project
      </span>
      <span style={{ flex: 1 }} />
      <div style={{ display: 'flex', alignItems: 'center', gap: 10, padding: '10px 6px 0', borderTop: '1px solid var(--border)' }}>
        <span className="f-av" style={{ width: 26, height: 26, borderRadius: 13, fontSize: 11 }}>
          {initials(me.person.name)}
        </span>
        <span>{me.person.name}</span>
      </div>
    </>
  );

  if (!me.person.owner) {
    return (
      <Bare side={side}>
        <h1 style={{ fontSize: 28, lineHeight: '34px', fontWeight: 700 }}>Ether is not set up yet</h1>
        <p className="muted" style={{ fontSize: 15 }}>
          The owner chooses who this Ether is for. Come back when they are done.
        </p>
      </Bare>
    );
  }

  const card = (m: Mode, icon: React.ReactNode, title: string, a: string, b: string) => (
    <label
      style={{
        flex: 1,
        borderRadius: 14,
        border: mode === m ? '2px solid var(--primary)' : '1px solid var(--input)',
        padding: mode === m ? 19 : 20,
        display: 'flex',
        flexDirection: 'column',
        gap: 6,
        cursor: 'pointer',
      }}
    >
      <span style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
        <span
          style={{
            width: 36,
            height: 36,
            borderRadius: 10,
            background: 'var(--segment-on)',
            display: 'inline-flex',
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          {icon}
        </span>
        <span style={{ flex: 1, fontSize: 16, fontWeight: 600 }}>{title}</span>
        <input
          type="radio"
          name="who"
          checked={mode === m}
          onChange={() => setMode(m)}
          style={{ width: 18, height: 18, accentColor: 'var(--primary)', flex: 'none' }}
        />
      </span>
      <span className="muted" style={{ fontSize: 14, lineHeight: '20px' }}>
        {a}
      </span>
      <span className="muted" style={{ fontSize: 14, lineHeight: '20px' }}>
        {b}
      </span>
    </label>
  );

  return (
    <Bare side={side}>
      <p className="faint" style={{ fontSize: 13 }}>
        Step 1 of 2 · signed in as {me.person.name} · owner
      </p>
      <h1 style={{ fontSize: 28, lineHeight: '34px', fontWeight: 700, letterSpacing: '-0.02em' }}>Who is this Ether for?</h1>
      <p className="muted" style={{ fontSize: 15, lineHeight: '22px', paddingBottom: 14 }}>
        This sets who acts in new projects. You can change it later in Settings, and per project.
      </p>
      <div style={{ display: 'flex', gap: 14, flexWrap: 'wrap' }}>
        {card(
          'just_me',
          <UserIc />,
          'Just me',
          'Projects act as you: your model login, your GitHub, your PRs.',
          'No agents needed. Add them when you want.',
        )}
        {card(
          'team',
          <UsersIc />,
          'My team',
          'Projects act as an agent with its own identity and budget.',
          'A project with more than one member needs an agent.',
        )}
      </div>
      <div className="acts" style={{ paddingTop: 22, gap: 12 }}>
        <button className="f-btn pri lg" disabled={save.blocked} onClick={() => save.mutate(mode)}>
          Continue
        </button>
        <span className="faint" style={{ fontSize: 13 }}>
          Next: connect a model and a Git host
        </span>
      </div>
      <ErrorLine error={save.error} />
      <div
        style={{
          marginTop: 40,
          borderTop: '1px solid var(--border)',
          paddingTop: 16,
          display: 'grid',
          gridTemplateColumns: '120px 1fr',
          rowGap: 8,
          fontSize: 13,
        }}
      >
        <span className="faint">This node</span>
        <span className="muted">
          {version.data?.node_name ?? '…'}
          {here?.slots != null && ` · ${plural(here.slots, 'sandbox', 'sandboxes')}`}
          {here && here.leads.length > 0 && nodes.data?.nodes.length === 1 && ' · leads everything for now'}
        </span>
        <StoreRow />
        <span className="faint">Address</span>
        <span className="muted">{window.location.origin}</span>
      </div>
    </Bare>
  );
}

/** The Store row: where the data is kept (only the owner may read it). */
function StoreRow() {
  const info = useStorage();
  return (
    <>
      <span className="faint">Store</span>
      <span className="muted" style={{ minWidth: 0, overflowWrap: 'anywhere' }}>
        {info.data ? storeLine(info.data) : info.isError ? 'Unknown' : '…'}
      </span>
    </>
  );
}
