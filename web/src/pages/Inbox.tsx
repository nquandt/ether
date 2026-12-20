import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import type { InboxItem } from '../api/client';
import { api, call } from '../api/client';
import { needsYou, useAct, useInbox, useProjects } from '../api/hooks';
import { ago, useIsPhone } from '../lib/format';
import { spaceName, useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Dot, Empty, ErrorLine, Seg, type Tone } from '../ui/bits';
import { TextBox } from '../ui/Composer';
import { Alarm, Back, Close } from '../ui/icons';

type View = 'needs' | 'problems' | 'all';

const problemKinds: InboxItem['kind'][] = ['failed', 'budget', 'paused', 'certificate'];

const tone: Record<InboxItem['kind'], Tone> = {
  question: 'warn',
  review: 'violet',
  failed: 'danger',
  budget: 'warn',
  paused: 'warn',
  certificate: 'danger',
};

const kindName: Record<InboxItem['kind'], string> = {
  question: 'Question',
  review: 'Review',
  failed: 'Failed',
  budget: 'Budget',
  paused: 'Paused',
  certificate: 'Certificate',
};

export function InboxPage() {
  const phone = useIsPhone();
  const inbox = useInbox();
  const projects = useProjects();
  const { me } = useCtx();
  const [view, setView] = useState<View>('needs');
  const [sel, setSel] = useState<string | null>(null);
  const open = needsYou(inbox.data);
  const items =
    view === 'needs'
      ? open
      : view === 'problems'
        ? open.filter((i) => problemKinds.includes(i.kind))
        : [...(inbox.data ?? [])].sort((a, b) => b.created - a.created);
  const current = (inbox.data ?? []).find((i) => i.id === sel) ?? (phone ? undefined : items[0]);
  const where = (i: InboxItem) =>
    i.project ? (projects.data?.find((p) => p.id === i.project)?.name ?? 'Project') : spaceName(me.person.name);

  const seg = (
    <Seg
      value={view}
      options={[
        { value: 'needs', label: `Needs you${open.length ? ` · ${open.length}` : ''}` },
        { value: 'problems', label: 'Problems' },
        { value: 'all', label: 'All' },
      ]}
      onChange={(v) => {
        setView(v);
        setSel(null);
      }}
    />
  );

  const empty = inbox.data && items.length === 0 && (
    <Empty title={view === 'all' ? 'The inbox is empty' : 'Nothing needs you'}>
      Questions, reviews and problems from runs show up here.
    </Empty>
  );

  if (view === 'problems' && !phone) {
    return (
      <div className="f-col">
        <div className="f-head">
          <b>Inbox</b>
          <span className="grow" />
          {seg}
        </div>
        <div className="cards scroll">
          {items.map((i) => (
            <ProblemCard key={i.id} i={i} where={where(i)} />
          ))}
        </div>
        {empty}
      </div>
    );
  }

  const list = (
    <div className={phone ? 'scroll' : 'f-list scroll'} style={{ padding: '6px 0' }}>
      {items.map((i) => (
        <button
          key={i.id}
          className={phone ? 'c-row' : 'f-row' + (current?.id === i.id ? ' on' : '')}
          style={phone ? undefined : { margin: '0 8px', width: 'calc(100% - 16px)' }}
          onClick={() => setSel(i.id)}
        >
          <span className="tx">
            <span className="t">{i.title}</span>
            <span className="d" style={{ display: 'flex', alignItems: 'center', gap: 7 }}>
              <Dot tone={i.resolved != null ? 'faint' : tone[i.kind]} />
              {kindName[i.kind]} · {where(i)}
            </span>
          </span>
          <span className="w">{ago(i.created)}</span>
        </button>
      ))}
      {empty}
    </div>
  );

  if (phone) {
    return (
      <>
        <PhoneTop />
        <h1 className="c-title" style={{ padding: '4px 16px 10px' }}>
          Inbox
        </h1>
        <div style={{ padding: '0 16px 8px' }}>{seg}</div>
        {list}
        {current && (
          <div className="side-pane">
            <div className="c-nav">
              <button className="c-back" style={{ border: 0, background: 'none' }} onClick={() => setSel(null)}>
                <Back />
                Inbox
              </button>
            </div>
            <ItemView i={current} where={where(current)} onDone={() => setSel(null)} />
          </div>
        )}
      </>
    );
  }

  return (
    <>
      <div className="f-list" style={{ display: 'flex', flexDirection: 'column' }}>
        <div className="f-head" style={{ paddingLeft: 20 }}>
          <b>Inbox</b>
          <span className="grow" />
          {seg}
        </div>
        {list}
      </div>
      <div className="f-col">
        {current ? (
          <ItemView i={current} where={where(current)} onDone={() => setSel(null)} />
        ) : (
          <div className="f-head" />
        )}
      </div>
    </>
  );
}

function useAnswer(i: InboxItem) {
  return useAct((body: { answer?: string; snooze_until?: number }) =>
    call(api.POST('/s/{space}/inbox/{id}', { params: { path: { space: i.space, id: i.id } }, body })),
  );
}

function tomorrow(): number {
  const d = new Date();
  d.setDate(d.getDate() + 1);
  d.setHours(9, 0, 0, 0);
  return d.getTime();
}

function ItemView({ i, where, onDone }: { i: InboxItem; where: string; onDone: () => void }) {
  const phone = useIsPhone();
  const act = useAnswer(i);
  const [text, setText] = useState('');
  const done = i.resolved != null;
  const send = (body: { answer?: string; snooze_until?: number }) => act.mutate(body, { onSuccess: onDone });

  return (
    <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
      <div className="page" style={{ padding: phone ? '8px 16px 24px' : '32px 32px 24px', gap: 14 }}>
        <span className="faint" style={{ fontSize: 13, display: 'flex', alignItems: 'center', gap: 8 }}>
          <Dot tone={done ? 'faint' : tone[i.kind]} />
          {kindName[i.kind]} · {where} · {ago(i.created)}
        </span>
        <h2 style={{ fontSize: 20, lineHeight: '28px', fontWeight: 600, whiteSpace: 'pre-wrap' }}>{i.title}</h2>
        {i.body && (
          <p className="muted" style={{ fontSize: 15, lineHeight: '23px', whiteSpace: 'pre-wrap' }}>
            {i.body}
          </p>
        )}
        {done ? (
          <p className="muted">{i.answer ? `Answered: ${i.answer}` : 'Dismissed.'}</p>
        ) : (
          <>
            {i.options.length > 0 && (
              <div className="acts">
                {i.options.map((o, n) => (
                  <button key={o} className={'f-btn' + (n === 0 ? ' pri' : '')} disabled={act.isPending} onClick={() => send({ answer: o })}>
                    {o}
                  </button>
                ))}
              </div>
            )}
            {i.kind === 'question' && (
              <div className="f-composer" style={{ minHeight: 0 }}>
                <TextBox
                  value={text}
                  onChange={setText}
                  onSend={() => send({ answer: text.trim() })}
                  placeholder="Or write an answer"
                />
              </div>
            )}
            <div className="acts">
              <button className="f-btn" disabled={act.isPending} onClick={() => send({ snooze_until: Date.now() + 3_600_000 })}>
                <Alarm />
                In an hour
              </button>
              <button className="f-btn" disabled={act.isPending} onClick={() => send({ snooze_until: tomorrow() })}>
                <Alarm />
                Tomorrow
              </button>
              <button className="f-btn" disabled={act.isPending} onClick={() => send({})}>
                <Close />
                Dismiss
              </button>
            </div>
          </>
        )}
        {i.thread && (
          <Link to="/threads/$space/$id" params={{ space: i.space, id: i.thread }} style={{ fontSize: 14 }}>
            Open the thread
          </Link>
        )}
        {i.agent && (
          <Link to="/agents/$id" params={{ id: i.agent }} style={{ fontSize: 14 }}>
            Open the agent
          </Link>
        )}
        <ErrorLine error={act.error} />
      </div>
    </div>
  );
}

function ProblemCard({ i, where }: { i: InboxItem; where: string }) {
  const act = useAnswer(i);
  const cls = tone[i.kind] === 'danger' ? 'pcard danger' : 'pcard warn';
  return (
    <div className={cls}>
      <div className="pt">
        <Dot tone={tone[i.kind]} />
        <span className="grow">{i.title}</span>
        <span className="where">{where}</span>
      </div>
      {i.body && <div className="pb">{i.body}</div>}
      <div className="acts" style={{ paddingTop: 4 }}>
        {i.options.map((o, n) => (
          <button key={o} className={'f-btn' + (n === 0 ? ' pri' : '')} disabled={act.isPending} onClick={() => act.mutate({ answer: o })}>
            {o}
          </button>
        ))}
        {i.thread && (
          <Link className="f-btn" to="/threads/$space/$id" params={{ space: i.space, id: i.thread }}>
            Open
          </Link>
        )}
        {i.kind === 'budget' && i.agent && (
          <Link className="f-btn" to="/agents/$id" params={{ id: i.agent }}>
            Agent page
          </Link>
        )}
        <button className="f-btn" disabled={act.isPending} onClick={() => act.mutate({})}>
          Dismiss
        </button>
      </div>
      <ErrorLine error={act.error} />
    </div>
  );
}
