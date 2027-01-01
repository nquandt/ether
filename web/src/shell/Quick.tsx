import { useEffect, useReducer, useRef, useState, type ReactNode } from 'react';
import { useLocation, useNavigate } from '@tanstack/react-router';
import { useQueryClient } from '@tanstack/react-query';
import { api, call, type Run, type Thread, type ThreadView, type WorkItem } from '../api/client';
import {
  keys,
  needsYou,
  useAct,
  useAgents,
  useBackends,
  useInbox,
  useNodes,
  useProjects,
  useQuickChats,
  useThread,
  useThreadCards,
  useThreads,
  useWork,
} from '../api/hooks';
import { actionCards, chatProject } from '../lib/cards';
import { isCompany } from '../lib/company';
import { clock, letter } from '../lib/format';
import { quietOf } from '../lib/runline';
import { outbox } from '../lib/outbox';
import { ownModels } from '../lib/picker';
import { closedPanel, fabPlace, pageContext, panel, refsOf, type Panel } from '../lib/quick';
import { isMac, withKeys } from '../lib/shortcuts';
import { useTyping, type Typing } from '../lib/typing';
import { answerRun, isLive } from '../pages/Thread';
import { ErrorLine } from '../ui/bits';
import { NoOwnModel, TextBox } from '../ui/Composer';
import { finishFirst } from '../ui/dictate';
import { ArrowUp, AskIc, Check, Close, DockIc, External, FloatIc, MinIc, Plus, SelectionIc } from '../ui/icons';
import { Markdown } from '../ui/Markdown';
import { OwnLine, ToolCardBox } from '../ui/ToolCards';
import { ASK_EVENT, QUICK_EVENT } from './commands';
import { spaceName, useCtx } from './me';

/** "Quick chat (Ctrl+J)", or ⌘J on a Mac: the tooltip of the button and the minimized panel. */
const quickTitle = () => withKeys('Quick chat', 'quick-chat', isMac(navigator.platform));

const MODE_KEY = 'ether-quick-mode';

function savedMode(): Panel['mode'] {
  try {
    return window.localStorage.getItem(MODE_KEY) === 'dock' ? 'dock' : 'float';
  } catch {
    return 'float';
  }
}

type Head = { key: string; space: string; id: string; label: string; ask: boolean };

const keyOf = (t: Thread) => `${t.space}/${t.id}`;

/** The page in words, from the route and the data the shell has. */
function usePageContext(): string {
  const { me } = useCtx();
  const loc = useLocation();
  const projects = useProjects();
  const work = useWork();
  const threads = useThreads();
  const agents = useAgents();
  const inbox = useInbox();
  const nodes = useNodes();
  return pageContext(loc.pathname, (loc.search ?? {}) as Record<string, unknown>, {
    space: spaceName(me.person.name),
    projects: projects.data,
    work: work.data,
    threads: threads.data,
    agents: agents.data,
    waiting: inbox.data ? needsYou(inbox.data).length : undefined,
    online: nodes.data ? nodes.data.nodes.filter((n) => n.online).length : undefined,
  });
}

/**
 * Quick chat (QuickChat, QuickChatDock and QuickChatAsk boards): a short chat
 * with the Assistant about the page, over any page. It floats at the bottom
 * right or docks at the right of the shell, and on a phone it fills the
 * screen. Its heads are the open quick chats and the threads whose agent asks
 * the person something.
 */
export function QuickChat({ phone }: { phone: boolean }) {
  const path = useLocation().pathname;
  const [p, act] = useReducer(panel, undefined, () => closedPanel(savedMode()));
  useEffect(() => {
    try {
      window.localStorage.setItem(MODE_KEY, p.mode);
    } catch {
      // A browser without storage keeps the mode for this page only.
    }
  }, [p.mode]);
  // The text of "Ask the Assistant", until the new chat sends it (once).
  const pending = useRef<string | null>(null);
  const [asked, setAsked] = useState(0);
  useEffect(() => {
    const f = () => act({ type: 'toggle' });
    const ask = (e: Event) => {
      pending.current = (e as CustomEvent<string>).detail;
      act({ type: 'open', active: null });
      setAsked((n) => n + 1);
    };
    window.addEventListener(QUICK_EVENT, f);
    window.addEventListener(ASK_EVENT, ask);
    return () => {
      window.removeEventListener(QUICK_EVENT, f);
      window.removeEventListener(ASK_EVENT, ask);
    };
  }, []);
  const takePending = () => {
    const t = pending.current;
    pending.current = null;
    return t;
  };

  const quick = useQuickChats();
  const threads = useThreads();
  const asks = (threads.data ?? []).filter((t) => !t.helper && t.state === 'needs_you');
  const heads: Head[] = [
    ...(quick.data ?? []).map((t) => ({ key: keyOf(t), space: t.space, id: t.id, label: t.title, ask: false })),
    ...asks.map((t) => ({ key: keyOf(t), space: t.space, id: t.id, label: `${t.worker} asks`, ask: true })),
  ];

  if (!p.open) {
    // The floating (+) button: opens the panel, never over a composer.
    const place = fabPlace(path, phone);
    if (place === 'hidden') return null;
    return (
      <button
        type="button"
        className={'q-launch q-fab' + (place === 'above-tabs' ? ' ph' : '')}
        aria-label="Quick chat"
        title={quickTitle()}
        onClick={() => act({ type: 'open' })}
      >
        <Plus size={22} />
        {asks.length > 0 && <span className="b">{asks.length}</span>}
      </button>
    );
  }
  if (p.minimized) {
    if (phone) return null;
    return (
      <button type="button" className="q-launch" aria-label="Quick chat" title={quickTitle()} onClick={() => act({ type: 'open' })}>
        <AskIc size={20} />
        {asks.length > 0 && <span className="b">{asks.length}</span>}
      </button>
    );
  }

  // A chat that closed or was answered is gone from the heads: show a new one.
  const head = heads.find((h) => h.key === p.active);
  const docked = p.mode === 'dock' && !phone;
  const close = () => act({ type: 'close' });
  const minimize = () => act({ type: 'minimize' });
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key !== 'Escape' || e.defaultPrevented) return;
    e.preventDefault();
    if (docked || phone) close();
    else minimize();
  };
  const props = { docked, phone, close, minimize, dock: () => act({ type: p.mode === 'dock' ? 'float' : 'dock' }) };

  return (
    <section
      className={docked ? 'q-dock' : phone ? 'q-pop q-full' : 'q-pop'}
      aria-label="Quick chat"
      onKeyDown={onKey}
    >
      {!docked && (heads.length > 0 || head) && (
        <div className="q-heads" role="tablist" aria-label="Quick chats">
          {heads.map((h) => (
            <button
              key={h.key}
              role="tab"
              aria-selected={h.key === head?.key}
              className={'q-head' + (h.key === head?.key ? ' on' : '')}
              title={h.label}
              onClick={() => act({ type: 'select', active: h.key })}
            >
              {h.ask && <span className="q-warn" />}
              <span style={{ overflow: 'hidden', textOverflow: 'ellipsis' }}>{h.label}</span>
            </button>
          ))}
          <button
            className={'q-head' + (head ? '' : ' on')}
            aria-label="New quick chat"
            title="New quick chat"
            onClick={() => act({ type: 'select', active: null })}
          >
            <Plus size={14} />
          </button>
        </div>
      )}
      {head?.ask ? (
        <AskChat key={head.key} head={head} {...props} />
      ) : head ? (
        <OpenChat key={head.key} head={head} {...props} onKept={close} />
      ) : (
        <NewChat
          key={`new-${asked}`}
          {...props}
          takePending={takePending}
          onStarted={(t) => act({ type: 'select', active: keyOf(t) })}
        />
      )}
    </section>
  );
}

type Bar = { docked: boolean; phone: boolean; close: () => void; minimize: () => void; dock: () => void };

/** The top bar: who answers, then Dock or Float, Minimize and Close. */
function Top({ who, title, agent, bar, extra }: { who: string; title: string; agent?: boolean; bar: Bar; extra?: ReactNode }) {
  return (
    <div className="q-top">
      {!bar.docked && (
        <span className={'f-av' + (agent ? ' ag' : '')} style={{ width: 24, height: 24, fontSize: 11 }}>
          {letter(who)}
        </span>
      )}
      <b title={title}>{title}</b>
      {extra}
      {!bar.phone && (
        <button className="q-ib" onClick={bar.dock} aria-label={bar.docked ? 'Float' : 'Dock at the right'} title={bar.docked ? 'Float' : 'Dock at the right'}>
          {bar.docked ? <FloatIc /> : <DockIc />}
        </button>
      )}
      {!bar.phone && !bar.docked && (
        <button className="q-ib" onClick={bar.minimize} aria-label="Minimize" title="Minimize">
          <MinIc />
        </button>
      )}
      <button className="q-ib" onClick={bar.close} aria-label="Close" title="Close">
        <Close size={16} />
      </button>
    </div>
  );
}

/** The field at the bottom: Add the selection, the text, the model, Send. */
function Field({
  placeholder,
  hint,
  busy,
  queues,
  typing = null,
  onSend,
}: {
  placeholder: string;
  hint?: string;
  busy?: boolean;
  queues?: boolean;
  /** Where the message goes, if a sandbox can start for it now. */
  typing?: Typing | null;
  onSend: (text: string) => void;
}) {
  const [text, setText] = useState('');
  useTyping(text, typing);
  const go = finishFirst(() => {
    const t = text.trim();
    if (!t || busy) return;
    onSend(t);
    setText('');
  });
  const addSelection = () => {
    const sel = window.getSelection()?.toString().trim();
    if (!sel) return;
    const quote = sel
      .split('\n')
      .map((l) => `> ${l}`)
      .join('\n');
    setText((t) => (t ? `${t}\n${quote}\n` : `${quote}\n`));
  };
  return (
    <div className="q-field">
      <button
        className="q-ib"
        aria-label="Add the selection"
        title="Add the selection"
        // Keeps the selection on the page while the button is pressed.
        onMouseDown={(e) => e.preventDefault()}
        onClick={addSelection}
      >
        <SelectionIc />
      </button>
      <TextBox value={text} onChange={setText} onSend={go} placeholder={placeholder} autoFocus queues={queues} />
      {hint && <span className="q-hint">{hint}</span>}
      <button className="q-send" disabled={!text.trim() || busy} onClick={go} aria-label="Send" style={{ border: 0 }}>
        <ArrowUp size={14} />
      </button>
    </div>
  );
}

/** What a new quick chat runs on; `none`: the person has no model for it. */
function useDefaultModel(): { model?: string; none: boolean } {
  const { me } = useCtx();
  const backends = useBackends();
  const mine = ownModels(backends.data ?? [], me.person.id, me.deployment.mode === 'team');
  return { model: (mine.find((b) => b.person) ?? mine[0])?.default_model, none: !!backends.data && mine.length === 0 };
}

function Chip({ text, here }: { text: string; here?: boolean }) {
  return (
    <span className="q-ctx" title={text}>
      {here ? 'On this page: ' : ''}
      {text}
    </span>
  );
}

const NEW_CHAT: Typing = {};

/** A new quick chat: the page as context, and the first question. */
function NewChat({
  onStarted,
  takePending,
  ...bar
}: Bar & { onStarted: (t: Thread) => void; takePending: () => string | null }) {
  const context = usePageContext();
  const { model, none } = useDefaultModel();
  const qc = useQueryClient();
  const { phone } = bar;
  const start = useAct((text: string) =>
    call(api.POST('/quick', { body: { text, context, from: phone ? 'phone' : undefined } })),
  );
  const send = (text: string) =>
    start.mutate(text, {
      onSuccess: (v) => {
        qc.setQueryData<Thread[]>(keys.quick, (old) => [v.thread, ...(old ?? [])]);
        qc.setQueryData(keys.thread(v.thread.space, v.thread.id), v);
        onStarted(v.thread);
      },
    });
  // A question from the palette goes out once, when the chat opens.
  useEffect(() => {
    const t = takePending();
    if (t) send(t);
  }, []);
  return (
    <>
      <Top who="Assistant" title="Assistant" bar={bar} />
      <div className="q-body">
        <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <Chip text={context} here />
          <p className="muted" style={{ margin: 0 }}>
            Ask about this page. The Assistant reads the work, the threads and the runs; it does not change code.
          </p>
        </div>
        {none && <NoOwnModel />}
        <ErrorLine error={start.error} />
      </div>
      <div className="q-foot">
        <Field placeholder="Ask about this page" hint={model} busy={start.blocked || none} typing={start.blocked || none ? null : NEW_CHAT} onSend={send} />
        <div className="q-note">
          {bar.docked ? 'Docked chats stay open when you change pages.' : 'Quick chats close after 24 h.'}
        </div>
      </div>
    </>
  );
}

/** An open quick chat: its messages, tool lines and answers. */
function OpenChat({ head, onKept, ...bar }: Bar & { head: Head; onKept: () => void }) {
  const q = useThread(head.space, head.id);
  const v = q.data;
  const { model } = useDefaultModel();
  const navigate = useNavigate();
  const keep = useAct(() =>
    call(api.POST('/quick/{id}/keep', { params: { path: { id: head.id } } })),
  );
  const onKeep = () =>
    keep.mutate(undefined, {
      onSuccess: (kept) => {
        onKept();
        void navigate({ to: '/threads/$space/$id', params: { space: kept.thread.space, id: kept.thread.id } });
      },
    });
  const title = bar.docked ? (v?.thread.title ?? head.label) : 'Assistant';
  return (
    <>
      <Top who="Assistant" title={title} bar={bar} />
      {v ? <ChatBody v={v} onKeep={onKeep} keeping={keep.blocked} /> : <div className="q-body"><ErrorLine error={q.error} /></div>}
      <div className="q-foot">
        <Field
          placeholder={bar.docked ? 'Ask a follow-up' : 'Ask about this page'}
          hint={v?.run?.model ?? model}
          queues
          typing={v && !(v.run && isLive(v.run)) ? { space: head.space, thread: head.id } : null}
          onSend={(text) => outbox.add(head.space, head.id, text)}
        />
        <div className="q-note">
          <span>{bar.docked ? 'Docked chats stay open when you change pages.' : 'Quick chats close after 24 h.'}</span>
          <span className="grow" style={{ flex: 1 }} />
          <button className="q-link" disabled={keep.blocked} onClick={onKeep}>
            Keep as thread
          </button>
        </div>
        <ErrorLine error={keep.error} />
      </div>
    </>
  );
}

type Entry = { at: number; key: string; node: ReactNode };

/** The conversation of a quick chat, in the order things happened. */
function ChatBody({ v, onKeep, keeping }: { v: ThreadView; onKeep: () => void; keeping: boolean }) {
  const { me } = useCtx();
  const work = useWork();
  const navigate = useNavigate();
  const run = v.run ?? undefined;
  const body = useRef<HTMLDivElement>(null);
  const entries: Entry[] = [];
  for (const m of v.messages) {
    let node: ReactNode;
    if (m.author === 'system') node = <p className="sys-msg" style={{ margin: 0 }}><OwnLine text={m.body.split('\n\n')[0] ?? ''} /></p>;
    else if (m.author === 'agent') {
      const refs = refsOf(m.body, work.data);
      node = (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <div className="md-msg">
            <Markdown text={m.body} />
          </div>
          {refs.map((i) => (
            <RefCard key={i.id} i={i} onOpen={() => openItem(navigate, i)} />
          ))}
        </div>
      );
    } else
      node = (
        <div className="q-me" style={m.author_id === me.person.id ? undefined : { alignSelf: 'flex-start' }}>
          {m.body}
        </div>
      );
    entries.push({ at: m.created, key: m.id, node });
  }
  for (const s of v.steps) {
    if (s.kind !== 'tool') continue;
    entries.push({
      at: s.created,
      key: s.id,
      node: (
        <div className="q-tool">
          <Check />
          <span>{s.title}</span>
        </div>
      ),
    });
  }
  entries.sort((a, b) => a.at - b.at);
  const last = entries.length;
  useEffect(() => {
    const el = body.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [last, run?.state]);

  return (
    <div className="q-body" ref={body}>
      <div style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
        {v.thread.context && <Chip text={v.thread.context} here />}
        {entries.map((e) => (
          <div key={e.key} style={{ display: 'flex', flexDirection: 'column' }}>
            {e.node}
          </div>
        ))}
        {run && <RunLine v={v} run={run} />}
        <Actions v={v} onKeep={onKeep} keeping={keeping} />
      </div>
    </div>
  );
}

/**
 * What the person can do with the answer (QuickChatDock board): at most 3
 * actions that it proposes, and the hand-over of the chat to the agent of
 * the project. A click opens the card with the exact text; only Approve
 * does it.
 */
function Actions({ v, onKeep, keeping }: { v: ThreadView; onKeep: () => void; keeping: boolean }) {
  const path = useLocation().pathname;
  const cards = useThreadCards(v.thread.id);
  const projects = useProjects();
  const agents = useAgents();
  const [open, setOpen] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const hand = useAct((project: string) =>
    call(api.POST('/quick/{id}/handover', { params: { path: { id: v.thread.id } }, body: { project } })),
  );
  const card = cards.data?.find((c) => c.id === open);
  useEffect(() => {
    if (card) box.current?.scrollIntoView({ block: 'nearest' });
  }, [card?.id, card?.state]);
  // The answer first: nothing to act on while it is written.
  const answered = v.messages.some((m) => m.author === 'agent');
  if (!answered || v.run?.state === 'running' || v.run?.state === 'queued' || v.run?.state === 'needs_input') return null;
  if (card)
    return (
      <div ref={box}>
        <ToolCardBox key={card.id} c={card} small onClose={() => setOpen(null)} />
      </div>
    );
  const actions = actionCards(cards.data);
  const project = chatProject(v.thread.context, path, projects.data);
  const agent = project && agents.data?.find((a) => a.projects.includes(project.id) && !a.stopped);
  return (
    <>
      {actions.length > 0 && (
        <div className="q-acts" role="group" aria-label="What the answer proposes">
          {actions.map((c) => (
            <button key={c.id} type="button" className="q-act" title={c.title} onClick={() => setOpen(c.id)}>
              {c.label}
            </button>
          ))}
        </div>
      )}
      {project && agent && (
        <div className="f-box q-hand">
          <span className="muted">
            A fix changes code. Quick chats only read. {agent.name} can take this chat and the findings into a new thread.
          </span>
          <div className="q-acts">
            <button
              type="button"
              className="q-act pri"
              disabled={hand.blocked}
              onClick={() => hand.mutate(project.id, { onSuccess: (c) => setOpen(c.id) })}
            >
              Start a thread with {agent.name}
            </button>
            <button type="button" className="q-act" disabled={keeping} onClick={onKeep}>
              Keep as thread
            </button>
          </div>
          <ErrorLine error={hand.error} />
        </div>
      )}
    </>
  );
}

/** What the run does now, or what it asks. */
function RunLine({ v, run }: { v: ThreadView; run: Run }) {
  const quiet = quietOf(run);
  if (run.state === 'running' || run.state === 'queued')
    return (
      <div className="q-tool">
        <span className="f-live" />
        <span>{quiet ? `No output since ${clock(quiet.since)}: ${quiet.command}` : (run.state === 'queued' && run.waiting) || run.activity || (run.state === 'queued' ? `Waiting for a free ${isCompany() ? 'sandbox' : 'node'}` : 'Reading')}</span>
      </div>
    );
  if (run.state === 'needs_input' && run.question) return <Question v={v} run={run} />;
  if (run.state === 'failed')
    return <p className="sys-msg" style={{ margin: 0 }}>{run.error || 'The answer failed.'} Ask again to retry.</p>;
  return null;
}

/** The question of a run, with its options as buttons. */
function Question({ v, run }: { v: ThreadView; run: Run }) {
  const inbox = useInbox();
  const item = inbox.data?.find((i) => i.run === run.id && i.kind === 'question' && i.resolved == null);
  const answer = useAct((text: string) => answerRun(v, item, text));
  const q = run.question;
  if (!q) return null;
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      <b style={{ fontSize: 15, lineHeight: '22px', fontWeight: 600 }}>{q.text}</b>
      {q.options.length > 0 && (
        <div className="q-acts">
          {q.options.map((o, i) => (
            <button key={o} className={'q-act' + (i === 0 ? ' pri' : '')} disabled={answer.blocked} onClick={() => answer.mutate(o)}>
              {o}
            </button>
          ))}
        </div>
      )}
      <ErrorLine error={answer.error} />
    </div>
  );
}

function openItem(navigate: ReturnType<typeof useNavigate>, i: WorkItem) {
  void navigate({ to: '/projects/$id/$tab', params: { id: i.project, tab: 'work' }, search: { view: 'list', item: i.id } });
}

/** A work item that an answer names. */
function RefCard({ i, onOpen }: { i: WorkItem; onOpen: () => void }) {
  return (
    <button className="q-ref" onClick={onOpen} style={{ textAlign: 'left', color: 'inherit', cursor: 'pointer' }}>
      <span className="id">{i.key}</span>
      <span className="tx">
        <b style={{ fontWeight: 600 }}>{i.title}</b>
        <span>{itemState[i.state] ?? i.state}</span>
      </span>
    </button>
  );
}

const itemState: Record<string, string> = {
  todo: 'To do',
  doing: 'In progress',
  review: 'In review',
  done: 'Done',
};

/** A thread whose agent asks the person something: the thread itself, here. */
function AskChat({ head, ...bar }: Bar & { head: Head }) {
  const q = useThread(head.space, head.id);
  const v = q.data;
  const navigate = useNavigate();
  const run = v?.run ?? undefined;
  const inbox = useInbox();
  const item = run && inbox.data?.find((i) => i.run === run.id && i.kind === 'question' && i.resolved == null);
  const answer = useAct((text: string) => (v ? answerRun(v, item, text) : Promise.resolve()));
  const worker = run?.worker ?? v?.thread.worker ?? head.label;
  const open = () => {
    bar.minimize();
    void navigate({ to: '/threads/$space/$id', params: { space: head.space, id: head.id } });
  };
  const openBtn = (
    <button className="q-ib" onClick={open} aria-label="Open the thread" title="Open the thread">
      <External />
    </button>
  );
  const question = run?.state === 'needs_input' ? run.question : null;
  const projects = useProjects();
  const work = useWork();
  const t = v?.thread;
  // "Run 41 waits for you · Billing · BIL-212", as on the QuickChatAsk board.
  const line = [
    `${run?.number != null ? `Run ${run.number}` : worker} waits for you`,
    t?.project && projects.data?.find((p) => p.id === t.project)?.name,
    t?.work_item && work.data?.find((w) => w.id === t.work_item)?.key,
  ].filter(Boolean);
  return (
    <>
      <Top who={worker} agent title={v ? `${worker} · ${v.thread.title}` : worker} bar={bar} extra={openBtn} />
      <div className="q-body">
        <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          {run && (
            <div className="q-tool">
              <span className="f-live" style={{ background: 'var(--warn)', boxShadow: '0 0 0 3px var(--warn-bg)' }} />
              <span>{question ? line.join(' · ') : 'Answered'}</span>
            </div>
          )}
          {question ? (
            <>
              <b style={{ fontSize: 15, lineHeight: '22px', fontWeight: 600 }}>{question.text}</b>
              {question.options.length > 0 && (
                <div className="q-acts">
                  {question.options.map((o, i) => (
                    <button
                      key={o}
                      className={'q-act' + (i === 0 ? ' pri' : '')}
                      disabled={answer.blocked}
                      onClick={() => answer.mutate(o)}
                    >
                      {o}
                    </button>
                  ))}
                </div>
              )}
            </>
          ) : (
            v && <p className="muted" style={{ margin: 0 }}>{worker} asks nothing now.</p>
          )}
          <ErrorLine error={answer.error ?? q.error} />
        </div>
      </div>
      <div className="q-foot">
        <Field placeholder="Or write an answer" busy={answer.blocked || !question} onSend={(t) => answer.mutate(t)} />
        <div className="q-note">This is the thread itself. Your answer goes to {worker}.</div>
      </div>
    </>
  );
}
