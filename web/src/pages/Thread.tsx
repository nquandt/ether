import { useCallback, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { Link, useCanGoBack, useLocation, useNavigate, useParams, useRouter, useSearch } from '@tanstack/react-router';
import type { InboxItem, Message, PrRef, Run, ThreadFile, ThreadView } from '../api/client';
import { api, call, errorText } from '../api/client';
import { isActive, useAct, useArchive, useCompany, useDiff, useInbox, useThread, useThreadCards, useSaved } from '../api/hooks';
import { follows } from '../lib/follow';
import { stepsOf, useHasSplit } from '../lib/pane';
import { anchorAt, goToAnchor, places, type Anchor, type Place } from '../lib/place';
import { liveText, quietOf } from '../lib/runline';
import { waitsText } from '../lib/helpers';
import { keptText } from '../lib/kept';
import { clock, longDay, plural, since, useIsPhone } from '../lib/format';
import { openCards, ownLinks } from '../lib/cards';
import { localControl, localState, localText } from '../lib/local';
import { feedOf, importedFeed, LEVELS, nextLevel, olderStepsNoticeIndex, type FeedItem, type Level } from '../lib/feed';
import { shownName, type Shelf } from '../lib/canvas';
import { savedText } from '../lib/files';
import { checksText, checksTone, outputsOf, outputsText, reviewText } from '../lib/outputs';
import { planProgress, splitPlan } from '../lib/plan';
import { panelShown, readPrefs, useIsWide, writePrefs, type ThreadPrefs } from '../lib/threadPrefs';
import { outbox, useQueued, type QueuedView } from '../lib/outbox';
import { useReach } from '../lib/reach';
import { spaceName, useCtx } from '../shell/me';
import { GoOnce, useProjectLink } from '../shell/places';
import { COMPOSE_EVENT } from '../shell/commands';
import { OwnLine, ToolCardBox } from '../ui/ToolCards';
import { Delta, Dot, ErrorLine, PlanList, QueryState, Seg, Ticks, useEscape } from '../ui/bits';
import { TextBox } from '../ui/Composer';
import { finishFirst } from '../ui/dictate';
import { Markdown } from '../ui/Markdown';
import { StepGroup } from '../ui/steps';
import { FileCard, OpensFiles, type Opens } from '../ui/files';
import { FilePane } from './FilePane';
import { HelperFailed, HelperFoot, HelperList, HelperQuestion, ParentLink } from '../ui/helpers';
import { panelContent, PlanBar, ThreadPanel } from './ThreadPanel';
import { pushedText } from '../lib/branch';
import { failureText } from '../lib/failure';
import { defaultRefusedHostScope, projectForRefusedHost, refusalPresentation, refusedHostRows, type RefusedHostScope } from '../lib/refusedHosts';
import { hostName } from '../lib/host';
import { isStarting } from '../lib/start';
import { useTyping } from '../lib/typing';
import { parseDiff, prsText, runBranch, runChanges, runPrs } from '../lib/repos';
import { StartBlock } from '../ui/start';
import { ArchiveIc, ArrowUp, Back, ChevRight, Close, DetailsIc, External, FileIc, Retry, StopIc, UnarchiveIc } from '../ui/icons';

export function ThreadPage() {
  const { space, id } = useParams({ from: '/threads/$space/$id' });
  const open = useOpenFile(space, id);
  // Another thread starts anew: its panel, its open groups, its place.
  return (
    <OpensFiles.Provider value={open.opens}>
      <OneThread key={`${space}/${id}`} space={space} id={id} open={open} />
    </OpensFiles.Provider>
  );
}

function RefusedPublicHosts({ v }: { v: ThreadView }) {
  const rows = v.refused_public_hosts ?? [];
  const { shown, remaining } = refusedHostRows(rows);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [scope, setScope] = useState<Record<string, RefusedHostScope>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const query = useQueryClient();
  if (!rows.length) return null;
  const allow = async (row: (typeof rows)[number]) => {
    setBusy(true);
    setError(null);
    try {
      const project = projectForRefusedHost(row.project_id, scope[row.host] ?? defaultRefusedHostScope(row.project_id));
      if (row.preset && project) {
        await call(api.POST('/public-presets/{preset}/projects/{project}', { params: { path: { preset: row.preset, project } }, body: { enabled: true } }));
      } else if (row.preset) {
        await call(api.POST('/public-presets/{preset}', { params: { path: { preset: row.preset } }, body: { enabled: true } }));
      } else if (project) {
        await call(api.POST('/public-hosts/project', { body: { host: row.host, project } }));
      } else {
        await call(api.POST('/public-hosts', { body: { host: row.host } }));
      }
      setConfirm(null);
      await query.invalidateQueries({ queryKey: ['thread', v.thread.space, v.thread.id] });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="refused-host-block" aria-label="Public hosts refused by the node">
      <p>{rows.length === 1 ? 'The node refused this public host:' : 'The node refused these public hosts:'}</p>
      {shown.map((row) => {
        const state = refusalPresentation(row);
        return <div className="refused-host-row" key={row.host}>
          <code className="refused-host-name">{row.host}</code>
          {state === 'open' ? <span>Open. The next message in this thread can reach it.</span> : state === 'locked' ? null : state === 'allow' ? (
            confirm === row.host ? (
              <div className="refused-host-confirm">
                {row.project_id && row.project_name && (
                  <label className="refused-host-scope">
                    Open for
                    <select className="inp" value={scope[row.host] ?? defaultRefusedHostScope(row.project_id)} onChange={(e) => setScope((old) => ({ ...old, [row.host]: e.target.value as RefusedHostScope }))}>
                      <option value="project">This project: {row.project_name}</option>
                      <option value="all">All projects</option>
                    </select>
                  </label>
                )}
                <span>{row.project_id && row.project_name && projectForRefusedHost(row.project_id, scope[row.host] ?? defaultRefusedHostScope(row.project_id))
                  ? row.preset
                    ? `Sandboxes of ${row.project_name} can read from ${row.host} and the other hosts of ${row.preset}. Allow?`
                    : `Sandboxes of ${row.project_name} can read from ${row.host}. Allow?`
                  : row.preset
                    ? `Sandboxes of all projects can read from ${row.host} and the other hosts of ${row.preset}. Allow?`
                    : `Sandboxes of all projects can read from ${row.host}. Allow?`}</span>
                <button className="f-btn pri" disabled={busy} onClick={() => void allow(row)}>{busy ? 'Allowing…' : 'Allow'}</button>
                <button className="f-btn" disabled={busy} onClick={() => setConfirm(null)}>Cancel</button>
              </div>
            ) : <button className="f-btn" onClick={() => setConfirm(row.host)}>Allow</button>
          ) : <span>An owner can allow this in Settings, Network access.</span>}
        </div>;
      })}
      {remaining > 0 && <p>and {remaining} more. <Link to="/settings/$page" params={{ page: 'network-access' }}>Open Network access</Link>.</p>}
      {rows.some((row) => row.locked && !row.open) && <p>The settings of this deployment set the public hosts.</p>}
      {error && <p role="alert">Could not allow the host: {error}</p>}
    </section>
  );
}

/** Archives the open thread for this person, or puts it back. The page stays, so a second press undoes it. */
function ArchiveThread({ v }: { v: ThreadView }) {
  const act = useArchive();
  // A subagent is in no list.
  if (isActive(v.thread) || v.parent) return null;
  const label = v.archived ? 'Unarchive this thread' : 'Archive this thread';
  return (
    <button
      className={'f-ib' + (v.archived ? ' on' : '')}
      onClick={() => act.mutate({ space: v.thread.space, id: v.thread.id, on: !v.archived })}
      disabled={act.blocked}
      aria-label={label}
      title={act.error ? `Could not do it: ${errorText(act.error)}` : label}
    >
      {v.archived ? <UnarchiveIc /> : <ArchiveIc />}
    </button>
  );
}

/** The way out of a thread on a phone: the page before it, else (a link from elsewhere) the threads of its project. */
function BackLink({ project }: { project: string | undefined }) {
  const router = useRouter();
  const canGoBack = useCanGoBack();
  const to = project
    ? ({ to: '/projects/$id/$tab', params: { id: project, tab: 'threads' }, search: {} } as const)
    : ({ to: '/threads' } as const);
  return (
    <Link
      {...to}
      className="c-back"
      aria-label="Back"
      onClick={(e) => {
        if (!canGoBack) return;
        e.preventDefault();
        router.history.back();
      }}
    >
      <Back />
    </Link>
  );
}

/** How this person reads threads; a change is kept for the next visit. */
function useThreadPrefs(person: string): [ThreadPrefs, (p: Partial<ThreadPrefs>) => void] {
  const [prefs, setPrefs] = useState(() => readPrefs(window.localStorage, person));
  const change = (p: Partial<ThreadPrefs>) => {
    const next = { ...prefs, ...p };
    writePrefs(window.localStorage, person, next);
    setPrefs(next);
  };
  return [prefs, change];
}

function OneThread({ space, id, open }: { space: string; id: string; open: OpenFile }) {
  const phone = useIsPhone();
  const wide = useIsWide();
  const { me } = useCtx();
  const projectLink = useProjectLink();
  const q = useThread(space, id);
  const { files: saved, shelf } = useSaved(space, id);
  const [prefs, setPrefs] = useThreadPrefs(me.person.id);
  const { level } = prefs;
  const setLevel = (l: Level) => setPrefs({ level: l });
  const [asked, setAsked] = useState<boolean | null>(null);
  const [diff, setDiff] = useState(false);
  const { file, steps, beside, closeFile } = open;
  // The file lies over the changes, and they over the panel: Escape takes the top one.
  const closeTop = useCallback(() => {
    if (file) return closeFile();
    setDiff(false);
    setAsked((a) => (phone ? false : a));
  }, [phone, file, closeFile]);
  useEscape(!!file || diff || (phone && asked === true), closeTop);

  if (!q.data) {
    // The phone hides the tab bar on a thread: the back link is the way out,
    // also when the thread does not load.
    const state = q.error ? <QueryState q={q} what="the thread" /> : <span className="muted">Loading…</span>;
    return (
      <div className="f-col">
        {phone ? (
          <div className="c-nav">
            <BackLink project={undefined} />
            <div className="mid">{state}</div>
          </div>
        ) : (
          <div className="f-head th-head">{state}</div>
        )}
      </div>
    );
  }
  const v = q.data;
  const run = v.run ?? undefined;
  const files = runChanges(run).files.length;
  const plan = run?.plan ?? [];
  const panel = panelShown({ asked, closed: prefs.panelClosed, content: panelContent(v, saved, shelf), wide: wide && !phone });
  const showPanel = (on: boolean) => {
    setAsked(on);
    // The sheet of a phone closes after each look: that says nothing about the panel.
    if (!phone) setPrefs({ panelClosed: !on });
  };
  // The changes and a file lie over the panel; closed, the panel is back.
  const togglePanel = () => {
    showPanel(diff || !!file || !panel);
    setDiff(false);
    if (file) closeFile();
  };
  const openDiff = () => {
    if (phone) setAsked(false);
    setDiff(true);
    if (file) closeFile();
  };
  const diffShows = diff && !file;
  const panelShows = panel && !diff && !file;

  return (
    <div style={{ display: 'flex', flex: 1, minWidth: 0, minHeight: 0, position: 'relative' }}>
      {file && !beside && (
        <GoOnce to={{ to: '/threads/$space/$id/files/$file', params: { space, id, file }, state: true }} />
      )}
      <div className="f-col">
        {phone ? (
          <div className="c-nav th-nav">
            <BackLink project={v.project?.id} />
            <div className="mid">
              <b role="heading" aria-level={1}>{v.thread.title}</b>
              {/* The state opens the sheet with the run. */}
              <button type="button" className="th-st" onClick={togglePanel} aria-label={`${stateText(v)}. About this run`}>
                <StateDot v={v} />
                <span>
                  {v.project?.name ?? spaceName(me.person.name)} · {stateText(v)}
                </span>
              </button>
            </div>
            <ArchiveThread v={v} />
            <button className="f-ib" onClick={togglePanel} aria-label="About this thread">
              <DetailsIc />
            </button>
          </div>
        ) : (
          <div className="f-head th-head">
            {/* The breadcrumb of the board: where, its threads, then the title.
                One span, so a narrow header cuts it as a whole, not to bare slashes. */}
            <span className="crumb">
              {v.project ? (
                <Link {...projectLink(v.project.id)}>
                  {v.project.name}
                </Link>
              ) : (
                <Link to="/space">{spaceName(me.person.name)}</Link>
              )}
              {/* A person's space is its list of threads: one link. */}
              {v.project && (
                <>
                  <span className="sep">/</span>
                  <Link to="/projects/$id/$tab" params={{ id: v.project.id, tab: 'threads' }} search={{}}>
                    Threads
                  </Link>
                </>
              )}
              <span className="sep">/</span>
              {v.parent && (
                <>
                  <ParentLink space={space} parent={v.parent} />
                  <span className="sep">/</span>
                </>
              )}
            </span>
            <b title={v.thread.title} role="heading" aria-level={1}>{v.thread.title}</b>
            <span className="st" title={stateText(v)}>
              <StateDot v={v} />
              <span className="tx wide">{stateText(v)}</span>
              <span className="tx narrow">{shortState(v)}</span>
            </span>
            <span className="grow" />
            {/* A narrow column shows one button that switches the view. */}
            <span className="hd-wide">
              <Seg
                label="Detail of the steps"
                value={level}
                options={LEVELS}
                onChange={setLevel}
              />
            </span>
            <button
              className="f-btn hd-narrow"
              onClick={() => setLevel(nextLevel(level))}
              title="Detail of the steps: compact, detailed or verbose"
            >
              {LEVELS.find((l) => l.value === level)?.label}
            </button>
            {files > 0 && (
              <button
                className={'f-btn' + (diffShows ? ' on' : '')}
                onClick={() => (diffShows ? setDiff(false) : openDiff())}
                aria-label={`Changes, ${plural(files, 'file')}`}
                title="Changes"
              >
                <FileIc />
                <span className="hd-label">Changes</span>
                <span className="muted">{files}</span>
              </button>
            )}
            {canStop(v) && <StopButton v={v} />}
            <ArchiveThread v={v} />
            <button
              className={'f-ib' + (panelShows ? ' on' : '')}
              onClick={togglePanel}
              aria-label="About this thread"
              aria-pressed={panelShows}
              title={plan.length > 0 ? `Plan (${planProgress(plan)}), outputs and details` : 'Outputs and details'}
            >
              <DetailsIc />
            </button>
          </div>
        )}
        {phone && <PhoneStrip v={v} saved={saved} shelf={shelf} open={() => showPanel(true)} />}
        <ThreadScroll v={v} level={level}>
          <Conversation v={v} saved={saved} shelf={shelf} level={level} setLevel={setLevel} openDiff={openDiff} />
        </ThreadScroll>
        {v.thread.imported ? (
          <ImportedFoot v={v} />
        ) : v.thread.local && !localControl(v.thread.local) ? (
          <LocalFoot v={v} />
        ) : v.parent ? (
          <HelperFoot space={space} parent={v.parent} />
        ) : v.project?.archived != null ? (
          <p className="muted" style={{ textAlign: 'center', padding: '10px 24px 18px', fontSize: 14 }}>
            {v.project.name} is archived: this thread is read-only.
          </p>
        ) : (
          <ThreadComposer v={v} />
        )}
      </div>
      {file ? (
        beside && (
          <FilePane
            space={space}
            id={id}
            file={file}
            steps={steps}
            width={prefs.fileWidth}
            onWidth={(fileWidth) => setPrefs({ fileWidth })}
            close={closeFile}
          />
        )
      ) : diff && run ? (
        <DiffPane space={space} run={run} close={() => setDiff(false)} />
      ) : (
        panel && (
          <ThreadPanel
            v={v}
            saved={saved}
            shelf={shelf}
            close={() => showPanel(false)}
            phone={phone}
            openDiff={openDiff}
            level={level}
            setLevel={setLevel}
            state={
              <>
                <StateDot v={v} />
                {shortState(v)}
              </>
            }
            stop={canStop(v) ? <StopButton v={v} phone /> : undefined}
          />
        )
      )}
    </div>
  );
}

interface OpenFile {
  file: string | undefined;
  /** How many files the person opened one after the other in this thread; 0 for a link from elsewhere. */
  steps: number;
  /** The window has room for the file next to the conversation. */
  beside: boolean;
  opens: Opens;
  closeFile: () => void;
}

/**
 * The file that is open next to the conversation: it is in the address, so a
 * reload, a link and Back work. Each file is a step in the history, and Close
 * goes back over them, so that the next Back leaves the thread. A window with
 * no room for both shows the page of the file.
 */
function useOpenFile(space: string, id: string): OpenFile {
  const { file } = useSearch({ from: '/threads/$space/$id' });
  const steps = stepsOf(useLocation({ select: (l) => l.state }));
  const navigate = useNavigate();
  const router = useRouter();
  const phone = useIsPhone();
  const beside = useHasSplit() && !phone;
  const opens = useMemo(
    () => ({ beside, open: file, next: !file ? { files: 1 } : steps ? { files: steps + 1 } : {} }),
    [beside, file, steps],
  );
  const closeFile = useCallback(() => {
    if (steps) router.history.go(-steps);
    // A link from elsewhere: there is no thread before it to go back to.
    else void navigate({ to: '/threads/$space/$id', params: { space, id }, search: {}, replace: true });
  }, [steps, router, navigate, space, id]);
  return { file, steps, beside, opens, closeFile };
}

/** The plan and the outputs under the header of a phone, as on the ThreadPhone board: a tap opens the sheet. */
function PhoneStrip({ v, saved, shelf, open }: { v: ThreadView; saved: readonly ThreadFile[]; shelf: Shelf; open: () => void }) {
  const plan = v.run?.plan ?? [];
  const out = outputsText(outputsOf(v, saved, shelf));
  if (plan.length === 0 && !out) return null;
  return (
    <button type="button" className="ph-strip" onClick={open}>
      {plan.length > 0 && v.run && (
        <>
          <PlanBar plan={plan} runState={v.run.state} />
          <span>Plan {planProgress(plan)}</span>
        </>
      )}
      <span className="grow" />
      {out && <span className="muted">{out}</span>}
      <ChevRight />
    </button>
  );
}

/**
 * The scrolling part of a thread. It opens at the end, and keeps the end in
 * view while content arrives, until the reader scrolls up. A message that the
 * reader sends brings the end back.
 *
 * Back opens it where the reader left it (lib/place.ts). When the text wraps
 * in another way because a panel opens or changes its width, what the reader
 * sees first stays first.
 */
function ThreadScroll({ v, level, children }: { v: ThreadView; level: Level; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  const last = useRef(0);
  const queued = useWaiting(v);
  // The place that Back brings back. It holds until the reader moves: files and pictures over it load late.
  const hold = useRef<Extract<Place, { end: false }> | null>(null);
  const here = useRef<Anchor | null>(null);
  const width = useRef(0);
  const entry = useLocation({ select: (l) => l.state.__TSR_key ?? '' });
  const key = `${v.thread.space}/${v.thread.id}:${entry}`;
  const at = useRef(key);

  const parts = () => {
    const el = box.current;
    const feed = el?.firstElementChild;
    return el && feed ? { el, feed } : null;
  };

  /** Notes where the reader is. */
  const note = useCallback(() => {
    const p = parts();
    if (!p) return;
    here.current = follow.current ? null : (hold.current?.anchor ?? anchorAt(p.el, p.feed));
    places.set(at.current, follow.current ? { end: true } : (hold.current ?? { end: false, top: p.el.scrollTop, anchor: here.current }));
  }, []);

  /** After each change of a size: the end, or the place of the reader. */
  const settle = useCallback(() => {
    const p = parts();
    if (!p) return;
    const { el, feed } = p;
    const wraps = width.current !== el.clientWidth;
    width.current = el.clientWidth;
    if (hold.current) {
      const { anchor, top } = hold.current;
      if (!anchor || !goToAnchor(el, feed, anchor)) el.scrollTop = top;
    } else {
      // With no way to scroll, the reader is at the end.
      if (el.scrollHeight <= el.clientHeight) follow.current = true;
      if (follow.current) el.scrollTop = el.scrollHeight;
      else if (wraps && here.current) {
        goToAnchor(el, feed, here.current);
        // The place stays the one that the reader chose: each move of the edge starts from it.
        last.current = el.scrollTop;
        return;
      }
    }
    last.current = el.scrollTop;
    note();
  }, [note]);

  useLayoutEffect(() => {
    const p = parts();
    if (!p) return;
    const kept = places.get(at.current);
    if (kept && !kept.end) {
      hold.current = kept;
      follow.current = false;
    }
    settle();
    const sizes = new ResizeObserver(settle);
    sizes.observe(p.el);
    sizes.observe(p.feed);
    const save = () => places.save();
    window.addEventListener('pagehide', save);
    return () => {
      sizes.disconnect();
      window.removeEventListener('pagehide', save);
      save();
    };
  }, [settle]);

  // A panel that opens is a new entry in the history, with the same place.
  useLayoutEffect(() => {
    if (at.current === key) return;
    at.current = key;
    note();
  }, [key, note]);

  // The steps open where the reader is: the page does not jump to the end.
  const shown = useRef(level);
  useLayoutEffect(() => {
    if (shown.current === level) return;
    shown.current = level;
    follow.current = false;
    hold.current = null;
  }, [level]);

  const newest = queued.at(-1)?.cid;
  useLayoutEffect(() => {
    if (!newest) return;
    follow.current = true;
    hold.current = null;
    settle();
  }, [newest, settle]);

  return (
    <div
      ref={box}
      className="scroll"
      style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}
      // What the reader opens stays where it is: the page does not jump to the end.
      onClickCapture={(e) => {
        if (!(e.target as Element).closest('[aria-expanded="false"], .st-o button')) return;
        follow.current = false;
        hold.current = null;
      }}
      onScroll={(e) => {
        const el = e.currentTarget;
        // Only a move of the reader counts, not the one that `settle` made.
        if (Math.abs(el.scrollTop - last.current) < 1) return;
        hold.current = null;
        follow.current = follows(follow.current, last.current, { top: el.scrollTop, height: el.clientHeight, full: el.scrollHeight });
        last.current = el.scrollTop;
        note();
      }}
    >
      {children}
    </div>
  );
}

export function isLive(r: Run): boolean {
  return r.state === 'queued' || r.state === 'running' || r.state === 'needs_input' || r.state === 'paused';
}

function stateText(v: ThreadView): string {
  return v.archived ? `${runText(v)} · Archived` : runText(v);
}

function runText(v: ThreadView): string {
  const r = v.run;
  if (v.thread.imported) return `Imported from ${v.thread.imported.kind}`;
  if (v.thread.local) return localText(v.thread.local);
  if (!r) return v.thread.state === 'idle' ? 'No run yet' : v.thread.state;
  switch (r.state) {
    case 'queued':
      return r.waiting || 'Waiting for a sandbox';
    case 'running':
      return `${r.worker} is working · ${since(r.started)}`;
    case 'needs_input':
      return waitsText(r) ?? (v.parent ? 'Asks its agent' : `${r.worker} asks you`);
    case 'paused':
      return 'Paused';
    case 'failed':
      return `Failed at step ${Math.max(r.step, 1)} · ${since(r.updated)}`;
    case 'stopped':
      return 'Stopped';
    case 'done':
      return v.parent ? 'Finished' : runPrs(r).length > 0 ? `${prsText(runPrs(r))} open` : 'Done';
  }
}

/** The state with no name: the header of a narrow column, and the sheet of a phone. */
function shortState(v: ThreadView): string {
  const r = v.run;
  if (r?.state === 'running') return `Working · ${since(r.started)}`;
  if (r?.state === 'needs_input') return waitsText(r) ?? (v.parent ? 'Asks its agent' : 'Asks you');
  if (r?.state === 'queued') return 'Waiting';
  if (r?.state === 'failed') return `Failed at step ${Math.max(r.step, 1)}`;
  return runText(v);
}

function StateDot({ v }: { v: ThreadView }) {
  if (v.thread.local) {
    const now = localState(v.thread.local);
    if (now === 'lost' || now === 'asks') return <Dot tone="warn" />;
    return now === 'closed' || now === 'sleeping' ? null : <Dot tone={now === 'working' ? 'info' : 'ok'} />;
  }
  const s = v.run?.state;
  if (s === 'running' || s === 'queued' || waitsText(v.run)) return <Dot tone="info" />;
  if (s === 'needs_input') return <Dot tone="warn" />;
  if (s === 'failed') return <Dot tone="danger" />;
  if (s === 'done') return <Dot tone="ok" />;
  return null;
}

/** In place of the composer: where the history came from, and how to go on with it. */
function ImportedFoot({ v }: { v: ThreadView }) {
  const from = v.thread.imported;
  if (!from) return null;
  return (
    <div className="th-old">
      <span>
        Imported from {from.kind} on {longDay(from.at)}. This thread is read-only.
      </span>
      {from.parent ? (
        <Link className="f-btn" to="/threads/$space/$id" params={{ space: v.thread.space, id: from.parent }}>
          Open the main thread
        </Link>
      ) : (
        v.project &&
        v.project.archived == null && (
          <Link className="f-btn" to="/projects/$id/$tab" params={{ id: v.project.id, tab: 'threads' }} search={{ after: v.thread.id }}>
            Go on in a new thread
          </Link>
        )
      )}
    </div>
  );
}

/** In place of the composer: where the agent works, and how to go on with it. */
function LocalFoot({ v }: { v: ThreadView }) {
  const l = v.thread.local;
  if (!l) return null;
  const now = localState(l);
  const here = !['lost', 'closed'].includes(now);
  return (
    <div className="th-old">
      <span>
        {here && now !== 'sleeping' ? 'Open in a terminal' : 'Worked in a terminal'} on {l.computer || 'a computer'}, in{' '}
        <code>{l.folder}</code>
        {l.branch ? ` (${l.branch})` : ''}.{' '}
        {here ? (
          now === 'sleeping' ? (
            <>
              To go on, run <code>ether chat attach</code> there.
            </>
          ) : (
            'It takes messages only there.'
          )
        ) : (
          <>
            To go on, run <code>ether chat --resume {v.thread.id}</code> there.
          </>
        )}
      </span>
    </div>
  );
}

/** Something works that a person can stop from here. */
function canStop(v: ThreadView): boolean {
  const l = v.thread.local;
  if (l) return localControl(l) && !!l.working;
  return !!v.run && isLive(v.run);
}

/** What the agent in a terminal asks. The first answer counts, here or there. */
function LocalQuestionBox({ v }: { v: ThreadView }) {
  const l = v.thread.local;
  const q = l?.question;
  const answer = useAct((a: string) =>
    call(
      api.POST('/s/{space}/local/{id}/answer', {
        params: { path: { space: v.thread.space, id: v.thread.id } },
        body: { question: q?.id ?? '', answer: a },
      }),
    ),
  );
  if (!l || !q || localState(l) !== 'asks') return null;
  const [head, ...rest] = q.text.split('\n');
  return (
    <div className="box warn">
      <div className="bt">
        <Dot tone="warn" />
        {head}
      </div>
      {rest.length > 0 && <pre className="bb mono local-q">{rest.join('\n')}</pre>}
      {l.control ? (
        <div className="acts">
          {q.options.map((o, i) => (
            <button key={o} className={'f-btn' + (i === 0 ? ' pri' : '')} disabled={answer.blocked} onClick={() => answer.mutate(o)}>
              {o}
            </button>
          ))}
        </div>
      ) : (
        <span className="bs">Answer in the terminal on {l.computer}.</span>
      )}
      <ErrorLine error={answer.error} />
    </div>
  );
}

function StopButton({ v, phone = false }: { v: ThreadView; phone?: boolean }) {
  const stop = useAct(() =>
    call(api.POST('/s/{space}/threads/{id}/stop', { params: { path: { space: v.thread.space, id: v.thread.id } } })),
  );
  return (
    <button
      className={phone ? 'c-cta stop' : 'f-btn danger'}
      disabled={stop.blocked || !!v.run?.stop_requested}
      onClick={() => stop.mutate(undefined)}
      title={stop.error ? `Could not stop it: ${errorText(stop.error)}` : undefined}
    >
      <StopIc />
      {v.run?.stop_requested ? 'Stopping…' : phone ? 'Stop run' : 'Stop'}
    </button>
  );
}

/** A command that gives no output for a long time: the person decides whether it goes on. */
function QuietBox({ v, run }: { v: ThreadView; run: Run }) {
  const q = quietOf(run);
  if (!q) return null;
  return (
    <div className="box warn">
      <div className="bt">
        <Dot tone="warn" />
        No output since {clock(q.since)}
      </div>
      <pre className="bb mono local-q">{q.command}</pre>
      <span className="bs">The agent waits for this command. If the command does not end by itself, stop the run, then tell the agent how to go on.</span>
      <div className="acts">
        <StopButton v={v} />
      </div>
    </div>
  );
}

/** The open inbox item of a run, of a kind: answering it answers the run. */
function useRunItem(run: Run | undefined, kind: InboxItem['kind']): InboxItem | undefined {
  const inbox = useInbox();
  if (!run) return undefined;
  return inbox.data?.find((i) => i.run === run.id && i.kind === kind && i.resolved == null);
}

function Conversation({
  v,
  saved,
  shelf,
  level,
  setLevel,
  openDiff,
}: {
  v: ThreadView;
  saved: readonly ThreadFile[];
  shelf: Shelf;
  level: Level;
  setLevel: (l: Level) => void;
  openDiff: () => void;
}) {
  const { me } = useCtx();
  const run = v.run ?? undefined;
  const prs = runPrs(run);
  const changes = runChanges(run);
  // Their tool calls are lines of the messages, not steps of a run.
  const old = v.thread.imported != null || v.thread.local != null;
  const feed = useMemo(
    () =>
      old
        ? importedFeed(v.messages, saved, longDay, shelf)
        : feedOf(v.messages, v.steps, v.run, saved, shelf, {
            previousStepCreated: v.previous_step_created ?? undefined,
            setupLocation: v.setup_location ?? undefined,
          }),
    [old, v.messages, v.steps, v.run, saved, shelf],
  );

  const item = (i: FeedItem) => {
    if (i.type === 'line') return <p className="sys-msg">{i.text}</p>;
    if (i.type === 'start') return <StartBlock key={level} start={i.start} where={i.where} level={level} runs={v.run?.state === 'running' && v.run.start?.at === i.start.at} />;
    if (i.type === 'file') return <FileCard space={v.thread.space} f={i.f} name={shownName(i.f, shelf)} text={savedText(saved, i.f, shelf, i.newest)} canvas={shelf.canvases.has(i.f.id)} newest={i.newest} />;
    if (i.type !== 'message') return <StepGroup key={level} g={i} level={level} space={v.thread.space} />;
    const { m } = i;
    const mine = m.author_id === me.person.id;
    if (i.asked == null) return <MessageView m={m} mine={mine} named={i.named} />;
    return (
      <p className="sys-msg">
        {run?.worker} asked: {i.asked} {mine ? 'You' : m.author_name} answered
        {m.from === 'phone' ? ' from the phone' : ''}: <span style={{ color: 'var(--foreground)' }}>{m.body}</span>
      </p>
    );
  };

  const olderStepsAt = olderStepsNoticeIndex(feed);
  return (
    <div className="convo" style={{ padding: '32px 24px 20px' }}>
      {feed.map((i, index) => {
        const beforeFirstStep = v.older_steps > 0 && index === olderStepsAt;
        return (
          // No box of its own: only the name of the item, for the place of the reader.
          <div key={i.key} data-item={i.key} style={{ display: 'contents' }}>
            {beforeFirstStep && <p className="sys-msg">{v.older_steps} older steps are not shown.</p>}
            {item(i)}
          </div>
        );
      })}
      {v.older_steps > 0 && olderStepsAt === feed.length && (
        <p className="sys-msg">{v.older_steps} older steps are not shown.</p>
      )}
      <RefusedPublicHosts v={v} />
      <LocalQuestionBox key={v.thread.local?.question?.id} v={v} />
      <HelperList space={v.thread.space} helpers={v.helpers ?? []} />
      {run && (
        <>
          {changes.files.length > 0 && (
            <button className="f-fold" style={{ background: 'none', cursor: 'pointer' }} onClick={openDiff}>
              <FileIc />
              {plural(changes.files.length, 'file')} changed
              <Delta {...changes} />
            </button>
          )}
          {prs.map((pr) => (
            <PrCard key={pr.url} v={v} pr={pr} run={run} inRepo={(run.repos ?? []).length > 1} />
          ))}
          {!v.parent && <KeptBox v={v} run={run} openDiff={openDiff} />}
          {run.state === 'needs_input' && run.question && (v.parent ? <HelperQuestion text={run.question.text} /> : <QuestionBox v={v} run={run} />)}
          {run.state === 'failed' &&
            (v.parent ? (
              <HelperFailed {...failureText(run, false)} />
            ) : (
              <FailedBox v={v} run={run} showDetails={() => setLevel('detailed')} />
            ))}
          <QuietBox v={v} run={run} />
          {run.state === 'stopped' && <p className="sys-msg">{v.parent ? 'Stopped.' : 'Stopped. The work so far is saved on the branch.'}</p>}
          {/* While the sandbox starts, its block says what the run does. */}
          {(run.state === 'running' || run.state === 'queued' || waitsText(run)) && !(run.start && isStarting(run.start, run.state === 'running')) && (
            <div className="live-line">
              <span className="f-live" />
              <span>
                <Ticks text={waitsText(run) ?? liveText(run)} />
              </span>
            </div>
          )}
        </>
      )}
      <CardList v={v} />
      <QueuedList v={v} />
    </div>
  );
}

/** The writes of the Assistant in this thread that wait for the person. */
function CardList({ v }: { v: ThreadView }) {
  const { me } = useCtx();
  const cards = useThreadCards(v.thread.id, v.thread.space === me.person.space);
  return openCards(cards.data).map((c) => <ToolCardBox key={c.id} c={c} />);
}

/** `named`: say who writes and when; the next message of the same writer leaves it out. */
function MessageView({ m, mine, named }: { m: Message; mine: boolean; named: boolean }) {
  if (m.author === 'system') return <SystemMessage body={m.body} />;
  if (mine) return <div className="me-msg">{m.body}</div>;
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
      {named && (
        <span className="faint" style={{ fontSize: 13 }}>
          {m.author_name} · {clock(m.created)}
        </span>
      )}
      {m.author === 'agent' ? (
        <AgentText body={m.body} />
      ) : (
        <div className="me-msg" style={{ alignSelf: 'flex-start' }}>
          {m.body}
        </div>
      )}
    </div>
  );
}

/** The words of an agent. Its plan is in the side panel; here it is one line that opens. */
function AgentText({ body }: { body: string }) {
  const { text, plan } = useMemo(() => splitPlan(body), [body]);
  const [open, setOpen] = useState(false);
  return (
    <>
      {text && (
        <div className="ag-msg md-msg">
          <Markdown text={text} />
        </div>
      )}
      {plan.length > 0 && (
        <div className="stg">
          <button type="button" className="stg-h" aria-expanded={open} onClick={() => setOpen(!open)}>
            <span className="l">Plan · {planProgress(plan)} done</span>
            <span className="ch">
              <ChevRight />
            </span>
          </button>
          {open && <PlanList plan={plan} runState="done" />}
        </div>
      )}
    </>
  );
}

/** A note from Ether in the thread (CI failed, new review comments): the first
 * paragraph as a line, the log after it folded, read as Markdown. */
function SystemMessage({ body }: { body: string }) {
  const at = body.indexOf('\n\n');
  const head = at < 0 ? body : body.slice(0, at);
  const rest = at < 0 ? '' : body.slice(at + 2).trim();
  return (
    <div className="sys-msg">
      <p>
        <OwnLine text={head} />
      </p>
      {rest && (
        <details className="sys-more">
          <summary>{ownLinks(head).some((p) => p.href) ? 'Show the text' : 'Show what Ether sent'}</summary>
          <div className="md-msg">
            <Markdown text={rest} />
          </div>
        </details>
      )}
    </div>
  );
}

/** Changes that stay in the thread, with no push: the diff, and the way to a PR. */
function KeptBox({ v, run, openDiff }: { v: ThreadView; run: Run; openDiff: () => void }) {
  const open = useAct(() =>
    call(api.POST('/s/{space}/threads/{id}/pr', { params: { path: { space: v.thread.space, id: v.thread.id } } })),
  );
  const text = keptText(run);
  if (!text) return null;
  return (
    <div className="box">
      <div className="bt">
        <span className="grow">{text.title}</span>
        <button className="f-btn" onClick={openDiff}>
          View changes
        </button>
        <button className="f-btn pri" disabled={open.blocked} onClick={() => open.mutate(undefined)}>
          {open.isPending ? 'Starting…' : text.action}
        </button>
      </div>
      <span className="bs">{text.why}</span>
      <ErrorLine error={open.error} />
    </div>
  );
}

/** The fix runs Ether starts by itself on one PR (MAX_FIX_RUNS in runner.rs). */
const MAX_FIX_RUNS = 3;

/** `inRepo`: the run has several repositories, so the card says which one. */
function PrCard({ v, pr, run, inRepo }: { v: ThreadView; pr: PrRef; run: Run; inRepo: boolean }) {
  const fix = useAct((on: boolean) =>
    call(
      api.POST('/s/{space}/runs/{id}/auto-fix', {
        params: { path: { space: v.thread.space, id: run.id } },
        body: { auto_fix: on, repo: pr.repo },
      }),
    ),
  );
  const tone = checksTone(pr.checks);
  const review = reviewText(pr);
  return (
    <div className="box">
      <div className="bt">
        <span className="grow" style={{ minWidth: 0, overflowWrap: 'anywhere' }}>
          PR #{pr.number}
          {inRepo && (
            <>
              {' '}
              in <span className="mono">{pr.repo}</span>
            </>
          )}{' '}
          · {pr.title}
        </span>
        <a className="f-btn" href={pr.url} target="_blank" rel="noreferrer">
          Open on {hostName(pr.url)}
          <External />
        </a>
      </div>
      <div className="bs" style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
        <Dot tone={tone} />
        <span>
          {[
            checksText(pr),
            pr.state.charAt(0).toUpperCase() + pr.state.slice(1),
            pr.review_comments > 0 ? plural(pr.review_comments, 'review comment') : null,
            (pr.outside_comments ?? 0) > 0 ? `${plural(pr.outside_comments ?? 0, 'comment')} from outside left out` : null,
            review,
          ]
            .filter(Boolean)
            .join(' · ')}
        </span>
        <span className="mono" style={{ fontSize: 12 }}>
          {pr.branch}
        </span>
      </div>
      {pr.auto_fix && pr.checks === 'failed' && (run.fix_runs ?? 0) >= MAX_FIX_RUNS && run.state === 'done' && (
        <span className="bs">
          {run.worker} tried {MAX_FIX_RUNS} fixes, and the checks still fail. Ether stopped fixing by itself: tell{' '}
          {run.worker} what to change.
        </span>
      )}
      <label className="switch">
        <input type="checkbox" checked={pr.auto_fix} disabled={fix.blocked} onChange={(e) => fix.mutate(e.target.checked)} />
        Fix failed checks and review comments by itself
      </label>
      <ErrorLine error={fix.error} />
    </div>
  );
}

/** The messages of this thread that wait in the browser, after the rest. */
/** The messages of this browser that the thread does not have yet. */
function useWaiting(v: ThreadView): QueuedView[] {
  const sent = useMemo(() => v.messages.map((m) => m.client_id), [v.messages]);
  return useQueued(v.thread.space, v.thread.id, sent);
}

function QueuedList({ v }: { v: ThreadView }) {
  const queued = useWaiting(v);
  return (
    <>
      {queued.map((q) => (
        <QueuedMessage key={q.cid} q={q} />
      ))}
    </>
  );
}

/**
 * A message that is not sent yet (row 10, OfflinePhone): faded, with what
 * happens to it. While it waits, it can be edited or removed. If the node
 * refuses it (the thread is gone), it can be copied or discarded.
 */
function QueuedMessage({ q }: { q: QueuedView }) {
  const live = useReach() === 'live';
  const [draft, setDraft] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const meta: CSSProperties = { fontSize: 13, color: 'var(--faint)', display: 'flex', gap: 10, alignItems: 'center' };
  const link: CSSProperties = { background: 'none', border: 0, padding: 0, color: 'var(--muted-foreground)', font: 'inherit', cursor: 'pointer' };

  if (draft != null) {
    const done = (save: boolean) => {
      if (save) outbox.edit(q.cid, draft);
      outbox.release(q.cid);
      setDraft(null);
    };
    const save = finishFirst(() => done(true));
    return (
      <div className="queued" style={{ alignSelf: 'flex-end', width: '100%', maxWidth: 520, display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: 6 }}>
        <div className="f-composer" style={{ width: '100%' }}>
          <TextBox value={draft} onChange={setDraft} onSend={save} placeholder="Write a message" queues autoFocus />
        </div>
        <span style={meta}>
          <button style={link} onClick={() => done(false)}>
            Cancel
          </button>
          <button className="f-btn pri" disabled={!draft.trim()} onClick={save}>
            Save
          </button>
        </span>
      </div>
    );
  }

  return (
    <div className="queued" style={{ alignSelf: 'flex-end', maxWidth: 520, display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: 4 }}>
      <div className="me-msg" style={{ opacity: 0.7 }}>
        {q.text}
      </div>
      {q.state === 'failed' ? (
        <span style={{ ...meta, color: 'var(--danger)' }} role="status">
          <span>Not sent · {q.error}</span>
          <button
            style={link}
            onClick={() =>
              void navigator.clipboard?.writeText(q.text).then(
                () => setCopied(true),
                () => setCopied(false),
              )
            }
          >
            {copied ? 'Copied' : 'Copy'}
          </button>
          <button style={link} onClick={() => outbox.remove(q.cid)}>
            Discard
          </button>
        </span>
      ) : q.state === 'sending' ? (
        <span style={meta}>Sending…</span>
      ) : (
        <span style={meta}>
          <span>{live ? 'Not sent yet' : 'Not sent yet · sends when online'}</span>
          <button style={link} onClick={() => outbox.hold(q.cid) && setDraft(q.text)}>
            Edit
          </button>
          <button style={link} onClick={() => outbox.remove(q.cid)}>
            Remove
          </button>
        </span>
      )}
    </div>
  );
}

/** Answers a run through its inbox item when there is one, so the item
 * resolves too; otherwise as a message in the thread. */
export async function answerRun(v: ThreadView, item: InboxItem | undefined, text: string): Promise<void> {
  if (item) {
    await call(
      api.POST('/s/{space}/inbox/{id}', { params: { path: { space: item.space, id: item.id } }, body: { answer: text } }),
    );
  } else {
    await call(
      api.POST('/s/{space}/threads/{id}/messages', {
        params: { path: { space: v.thread.space, id: v.thread.id } },
        body: { text },
      }),
    );
  }
}

function QuestionBox({ v, run }: { v: ThreadView; run: Run }) {
  const item = useRunItem(run, 'question');
  const answer = useAct((text: string) => answerRun(v, item, text));
  const q = run.question;
  if (!q) return null;
  return (
    <div className="box warn">
      <div className="bt">
        <Dot tone="warn" />
        {run.worker} asks you
      </div>
      <div className="bb">{q.text}</div>
      {q.options.length > 0 && (
        <div className="acts">
          {q.options.map((o, i) => (
            <button key={o} className={'f-btn' + (i === 0 ? ' pri' : '')} disabled={answer.blocked} onClick={() => answer.mutate(o)}>
              {o}
            </button>
          ))}
        </div>
      )}
      <span className="bs">Or write your answer below.</span>
      <ErrorLine error={answer.error} />
    </div>
  );
}

/** The failure box of the ThreadFailed board: where the run stopped, why in
 * words, what is safe, and the ways on. */
function FailedBox({ v, run, showDetails }: { v: ThreadView; run: Run; showDetails: () => void }) {
  const phone = useIsPhone();
  const company = useCompany();
  const item = useRunItem(run, 'failed');
  const retry = useAct((answer: string) => answerRun(v, item, answer));
  // More room goes only through the Inbox item: as a message it is a text for the agent.
  const more = run.failure?.more_gb;
  const may = more != null && !!item?.options.includes(`Retry with ${more} GB`);
  const t = failureText(may || !run.failure ? run : { ...run, failure: { ...run.failure, more_gb: null } }, company !== false);
  const again = (r: { label: string; answer: string }, look: string) => (
    <button className={look} disabled={retry.blocked} onClick={() => retry.mutate(r.answer)}>
      {look !== 'c-tb' && <Retry />}
      {r.label}
    </button>
  );
  return (
    <div className="box danger">
      <div className="bt">
        <Dot tone="danger" />
        {t.title}
      </div>
      <div className="bb">
        <Ticks text={t.why} />
      </div>
      {t.safe && (
        <span className="bs">
          <Ticks text={t.safe} />
        </span>
      )}
      {phone ? (
        <>
          {again(t.retry, 'c-cta')}
          <div className="ph-links">
            {t.asIs && again(t.asIs, 'c-tb')}
            <span className="grow" />
            <button className="c-tb" onClick={showDetails}>
              Details
            </button>
          </div>
        </>
      ) : (
        <div className="acts">
          {again(t.retry, 'f-btn pri')}
          {t.asIs && again(t.asIs, 'f-btn')}
          <button className="f-btn" onClick={showDetails}>
            Details
          </button>
          <span className="grow" />
          <span className="faint" style={{ fontSize: 13 }}>
            Or tell {run.worker} what to change
          </span>
        </div>
      )}
      <ErrorLine error={retry.error} />
    </div>
  );
}

function ThreadComposer({ v }: { v: ThreadView }) {
  const phone = useIsPhone();
  const [text, setText] = useState('');
  const run = v.run;
  const local = v.thread.local;
  useTyping(text, local || (run && isLive(run)) ? null : { space: v.thread.space, thread: v.thread.id });
  // To a terminal a message goes now or not at all: one that waits in the
  // browser would act on that computer at a time that nobody expects.
  const tell = useAct(async (t: string) => {
    await call(
      api.POST('/s/{space}/threads/{id}/messages', {
        params: { path: { space: v.thread.space, id: v.thread.id } },
        body: { text: t },
      }),
    );
    setText((now) => (now.trim() === t ? '' : now));
  });
  const ph = local
    ? local.working
      ? `Steer the agent on ${local.computer}`
      : local.asleep
        ? `Write a message to start the agent on ${local.computer}`
        : `Write to the agent on ${local.computer}`
    : run?.state === 'needs_input' && !waitsText(run)
      ? 'Reply'
      : run && isLive(run)
        ? `Steer ${run.worker}`
        : run?.state === 'failed'
          ? `Tell ${run.worker} what to change, then it retries`
        : run && runPrs(run).length > 0
          ? `Tell ${run.worker} what to change`
          : 'Write a message';
  // Every message goes through the outbox: it sends at once when a node
  // answers, and waits in the browser when none does, in order.
  const go = finishFirst(() => {
    const t = text.trim();
    if (!t) return;
    if (local) {
      if (!tell.blocked) tell.mutate(t);
      return;
    }
    outbox.add(v.thread.space, v.thread.id, t);
    setText('');
  });
  if (phone) {
    return (
      <div className="c-comp" style={{ paddingBottom: 12 }}>
        <ErrorLine error={tell.error} />
        <div className="c-field">
          <TextBox value={text} onChange={setText} onSend={go} placeholder={ph} queues={!local} focusOn={COMPOSE_EVENT} />
          <button className="c-round send" disabled={!text.trim() || (!!local && tell.blocked)} onClick={go} aria-label="Send">
            <ArrowUp />
          </button>
        </div>
      </div>
    );
  }
  return (
    <div style={{ display: 'flex', justifyContent: 'center', padding: '0 24px 18px', flex: 'none' }}>
      <div style={{ width: '100%', maxWidth: 720 }}>
        <ErrorLine error={tell.error} />
        <div className="f-composer">
          <TextBox
            value={text}
            onChange={setText}
            onSend={go}
            placeholder={ph}
            queues={!local}
            focusOn={COMPOSE_EVENT}
            bar={(mic) => (
              <div className="bar th-bar">
                {run && (
                  <span className="mod" title="The model of this run">
                    {run.model}
                  </span>
                )}
                <span className="bar-end">
                  {run?.state === 'running' && (
                    <span className="hint">
                      <span className="f-kbd">Enter</span> steers now
                    </span>
                  )}
                  {mic}
                  <button className="send" disabled={!text.trim() || (!!local && tell.blocked)} onClick={go} aria-label="Send">
                    <ArrowUp />
                  </button>
                </span>
              </div>
            )}
          />
        </div>
      </div>
    </div>
  );
}

function DiffPane({ space, run, close }: { space: string; run: Run; close: () => void }) {
  const diff = useDiff(space, run.id, true);
  const parsed = useMemo(() => (diff.data?.repos ?? []).flatMap((r) => parseDiff(r.folder, r.text)), [diff.data]);
  const { files, additions, deletions } = runChanges(run);
  const [sel, setSel] = useState(files[0]?.key ?? '');
  const shown = parsed.find((f) => f.key === sel) ?? parsed[0];
  const file = files.find((f) => f.key === shown?.key);
  const branch = runBranch(run);
  const state = pushedText(run);
  const several = (run.repos ?? []).length > 1;

  return (
    <div className="side-pane">
      <div className="pane-head">
        <b style={{ fontSize: 14 }}>{plural(files.length, 'file')}</b>
        <span className="d-sum">
          <Delta additions={additions} deletions={deletions} />
        </span>
        <span style={{ flex: 1 }} />
        <button className="f-ib" onClick={close} aria-label="Close">
          <Close />
        </button>
      </div>
      <div style={{ padding: 8, borderBottom: '1px solid var(--border)', maxHeight: 200, overflowY: 'auto', flex: 'none' }}>
        {files.map((f) => (
          <button key={f.key} className={'file-row' + (shown?.key === f.key ? ' on' : '')} onClick={() => setSel(f.key)}>
            <span className="mono grow" style={{ fontSize: 12, color: 'var(--foreground)', overflow: 'hidden', textOverflow: 'ellipsis' }}>
              {several && <span className="faint">{f.folder}/</span>}
              {f.path}
            </span>
            <span className="d-sum">
              <Delta {...f} />
            </span>
          </button>
        ))}
      </div>
      {file && (
        <div className="d-path mono" title={file.path}>
          {several && `${file.folder}/`}
          {file.path}
        </div>
      )}
      <div className="scroll" style={{ padding: 12, paddingTop: file ? 0 : 12 }}>
        <ErrorLine error={diff.error} />
        {diff.isPending && <p className="muted">Loading the diff…</p>}
        {diff.data && !shown && <p className="muted">The diff is empty.</p>}
        {shown && <DiffLines lines={shown.lines} />}
      </div>
      {branch && (
        <div className="d-foot" title={branch}>
          Branch <span className="mono">{branch}</span>
          {state && ` · ${state}`}
        </div>
      )}
    </div>
  );
}

function DiffLines({ lines }: { lines: string[] }) {
  let a = 0;
  let b = 0;
  return (
    <div className="code diff">
      {lines.map((l, i) => {
        const h = /^@@ -(\d+)(?:,\d+)? \+(\d+)/.exec(l);
        if (h) {
          a = Number(h[1]);
          b = Number(h[2]);
          return (
            <div key={i} className="dl h">
              <span className="ln" />
              <span className="mk" />
              {l}
            </div>
          );
        }
        const k = l[0];
        const cls = k === '+' ? 'dl a' : k === '-' ? 'dl d' : 'dl';
        const n = k === '-' ? a++ : k === '+' ? b++ : (a++, b++);
        return (
          <div key={i} className={cls}>
            <span className="ln">{l === '' && i === lines.length - 1 ? '' : n}</span>
            <span className="mk">{k === '+' || k === '-' ? k : ''}</span>
            {l.slice(1)}
          </div>
        );
      })}
    </div>
  );
}
