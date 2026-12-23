import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { api, call } from '../api/client';
import { keys, useAct, useCompany, useProjects, useThreads, useWork } from '../api/hooks';
import { letter, useIsPhone, useTheme } from '../lib/format';
import {
  actionEntries,
  flat,
  groups,
  hitEntry,
  itemEntry,
  mergeEntries,
  paletteKey,
  projectEntry,
  ranAction,
  TABS,
  threadEntry,
  type ActionId,
  type Entry,
  type PaletteState,
} from '../lib/palette';
import { hiddenCommands, isMac, sheet } from '../lib/shortcuts';
import { afterNewProject } from '../lib/project';
import { hasWords, splitArchived } from '../lib/search';
import { setThemeChoice, useThemeChoice, type ThemeChoice } from '../lib/theme';
import { ProjectForm } from '../ui/forms';
import { AgentIc, AskIc, Close, Gear, InboxIc, NewChatIc, NodeIc, Plus, Search, ThreadsIc, WorkIc } from '../ui/icons';
import { spaceName, useCtx } from './me';
import { useProjectLink } from './places';
import {
  askQuick,
  NEW_PROJECT_EVENT,
  PALETTE_EVENT,
  PALETTE_TOGGLE_EVENT,
  runCommand,
  SHORTCUTS_EVENT,
} from './commands';
import '../styles/palette.css';

const RECENT_KEY = 'ether-recent-actions';

function recentActions(): Partial<Record<ActionId, number>> {
  try {
    const v = JSON.parse(window.localStorage.getItem(RECENT_KEY) ?? '{}') as unknown;
    return v && typeof v === 'object' ? (v as Partial<Record<ActionId, number>>) : {};
  } catch {
    return {};
  }
}

function saveRecent(id: ActionId) {
  try {
    window.localStorage.setItem(RECENT_KEY, JSON.stringify(ranAction(recentActions(), id, Date.now())));
  } catch {
    // A browser without storage keeps no recent actions.
  }
}

/**
 * The palette, the New project dialog and the Keyboard shortcuts sheet,
 * once in the shell. The keys (Ctrl+K, Cmd+K on a Mac, and ?) come from the
 * shortcuts listener in Root.tsx as window events.
 */
export function PaletteHost() {
  const [palette, setPalette] = useState(false);
  const [project, setProject] = useState(false);
  const [keys, setKeys] = useState(false);
  const projectOpen = useRef(false);
  projectOpen.current = project;

  useEffect(() => {
    const onToggle = () => {
      // The dialog keeps what was typed in it: the key waits until it closes.
      if (projectOpen.current) return;
      setKeys(false);
      setPalette((v) => !v);
    };
    const onPalette = () => setPalette(true);
    const onProject = () => {
      setPalette(false);
      setProject(true);
    };
    const onKeys = () => {
      setPalette(false);
      setKeys((v) => !v);
    };
    window.addEventListener(PALETTE_TOGGLE_EVENT, onToggle);
    window.addEventListener(PALETTE_EVENT, onPalette);
    window.addEventListener(NEW_PROJECT_EVENT, onProject);
    window.addEventListener(SHORTCUTS_EVENT, onKeys);
    return () => {
      window.removeEventListener(PALETTE_TOGGLE_EVENT, onToggle);
      window.removeEventListener(PALETTE_EVENT, onPalette);
      window.removeEventListener(NEW_PROJECT_EVENT, onProject);
      window.removeEventListener(SHORTCUTS_EVENT, onKeys);
    };
  }, []);

  return (
    <>
      {palette && <Palette close={() => setPalette(false)} />}
      {project && <NewProjectDialog close={() => setProject(false)} />}
      {keys && <ShortcutsSheet close={() => setKeys(false)} />}
    </>
  );
}

/**
 * A modal over the whole window (a `<dialog>`: focus stays in it), with a
 * scrim that closes it. Focus goes back where it was when it closes. It has
 * the class `o`, so a Picker in it puts its menu in it (Picker portals into
 * the nearest `.o`): outside, the open dialog would make the menu inert.
 */
function Modal({ label, onClose, scrim = true, children }: { label: string; onClose: () => void; scrim?: boolean; children: ReactNode }) {
  const ref = useRef<HTMLDialogElement>(null);
  // Read in the first render: by the effect, the field in the dialog has the focus.
  const [before] = useState(() => document.activeElement as HTMLElement | null);
  useEffect(() => {
    const d = ref.current;
    if (d && !d.open) d.showModal();
    return () => before?.focus?.();
  }, [before]);
  return (
    <dialog
      ref={ref}
      className="o o-modal"
      aria-label={label}
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
    >
      {scrim && <div className="m-scrim" onClick={onClose} />}
      {children}
    </dialog>
  );
}

/** The New project dialog: the ProjectForm; when it is made, its Work tab. */
export function NewProjectDialog({ close }: { close: () => void }) {
  const navigate = useNavigate();
  const phone = useIsPhone();
  const id = useId();
  return (
    <Modal label="New project" onClose={close}>
      <div className={phone ? 'm-sheet' : 'dlg'} role="document" aria-labelledby={id}>
        {phone && <span className="m-grab" />}
        <div className="dlg-head">
          <b id={id}>New project</b>
          <button type="button" className="f-ib" aria-label="Close" onClick={close}>
            <Close />
          </button>
        </div>
        <p className="muted">A project has one or more repositories that the team works on. Its threads and work items live in it.</p>
        <ProjectForm onDone={(p) => void afterNewProject(p, close, navigate)} />
      </div>
    </Modal>
  );
}

/** The typed text, once it rests for a moment: one search call per pause. */
function useResting(text: string, ms: number): string {
  const [v, setV] = useState(text);
  useEffect(() => {
    const t = window.setTimeout(() => setV(text), ms);
    return () => window.clearTimeout(t);
  }, [text, ms]);
  return v;
}

function Palette({ close }: { close: () => void }) {
  const { me, offline } = useCtx();
  const phone = useIsPhone();
  const theme = useTheme();
  const navigate = useNavigate();
  const threads = useThreads();
  const projects = useProjects();
  const work = useWork();
  const [text, setText] = useState('');
  const [recent] = useState(recentActions);
  const [st, setSt] = useState<PaletteState>({ tab: 'all', index: 0 });
  const listId = useId();
  const optId = (i: number) => `${listId}-o${i}`;

  const resting = useResting(text, 150);
  const query = hasWords(resting) && !offline ? { q: resting.trim() } : null;
  const found = useQuery({
    queryKey: keys.search(query ?? {}),
    queryFn: () => call(api.GET('/search', { params: { query: query as { q: string } } })),
    enabled: query != null,
    placeholderData: keepPreviousData,
  });

  const checkUpdates = useAct(() => call(api.POST('/updates/check')));
  const choice = useThemeChoice();
  const saveTheme = useAct(async ({ to, before }: { to: ThemeChoice; before: ThemeChoice }) => {
    try {
      return await call(api.PATCH('/me', { body: { theme: to } }));
    } catch (e) {
      setThemeChoice(before);
      throw e;
    }
  });

  const company = useCompany();
  const own = spaceName(me.person.name);
  const split = splitArchived(projects.data);
  const names = new Map((projects.data ?? []).map((p) => [p.id, p.name]));
  const local: Entry[] = [
    ...(threads.data ?? []).map((t) => threadEntry(t, t.project ? names.get(t.project) : own)),
    { key: 'space', tab: 'projects', title: own, target: { kind: 'space' } },
    ...[...split.active, ...split.archived].map(projectEntry),
    ...(work.data ?? []).map((i) => itemEntry(i, names.get(i.project))),
    ...actionEntries({ offline, theme, mac: isMac(navigator.platform), recent, hidden: hiddenCommands(company, me.person.owner) }),
  ];
  const hits = query && found.data ? found.data.hits.map(hitEntry).filter((e): e is Entry => e != null) : [];
  const gs = groups(mergeEntries(local, hits), text, st.tab, { ask: !offline });
  const list = flat(gs);
  const index = Math.min(st.index, Math.max(0, list.length - 1));

  // The selection stays in sight as the keys move it.
  useEffect(() => {
    document.getElementById(`${listId}-o${index}`)?.scrollIntoView({ block: 'nearest' });
  }, [listId, index, st.tab, text]);

  const projectLink = useProjectLink();
  const run = (e: Entry) => {
    const t = e.target;
    if (t.kind === 'action') saveRecent(t.action);
    if (t.kind === 'action' && (t.action === 'new-project' || t.action === 'shortcuts')) {
      // The host closes the palette and opens the dialog or the sheet.
      runCommand(t.action, navigate);
      return;
    }
    close();
    switch (t.kind) {
      case 'thread':
        void navigate({ to: '/threads/$space/$id', params: { space: t.space, id: t.id } });
        return;
      case 'project':
        void navigate(projectLink(t.id));
        return;
      case 'space':
        void navigate({ to: '/space' });
        return;
      case 'item':
        void navigate({ to: '/projects/$id/$tab', params: { id: t.project, tab: 'work' }, search: { view: 'list', item: t.id } });
        return;
      case 'search':
        void navigate({ to: '/search', search: { q: t.q } });
        return;
      case 'ask':
        askQuick(t.text);
        return;
      case 'action':
        if (t.action === 'check-updates') {
          checkUpdates.mutate(undefined);
          return;
        }
        if (t.action === 'theme') {
          const to = theme === 't-dark' ? 'light' : 'dark';
          setThemeChoice(to);
          saveTheme.mutate({ to, before: choice });
          return;
        }
        runCommand(t.action, navigate);
    }
  };

  const onKey = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing) return;
    const r = paletteKey({ ...st, index }, e, list.length);
    if (!r.handled) return;
    e.preventDefault();
    setSt(r.state);
    if (r.run === 'close') close();
    else if (r.run === 'open' && list[r.state.index]) run(list[r.state.index]!);
  };

  let i = -1;
  return (
    <Modal label="Command palette" onClose={close} scrim={!phone}>
      <div className={'pal' + (phone ? ' full' : '')}>
        <div className="pal-top">
          <span className="faint" style={{ display: 'inline-flex' }}>
            <Search />
          </span>
          <input
            role="combobox"
            aria-label="Search or run a command"
            aria-expanded="true"
            aria-controls={listId}
            aria-autocomplete="list"
            aria-activedescendant={list.length ? optId(index) : undefined}
            placeholder="Search or run a command"
            value={text}
            autoFocus
            onChange={(e) => {
              setText(e.target.value);
              setSt((s) => ({ ...s, index: 0 }));
            }}
            onKeyDown={onKey}
          />
          {phone ? (
            <button type="button" className="pal-cancel" onClick={close}>
              Cancel
            </button>
          ) : (
            <span className="f-kbd">Esc</span>
          )}
        </div>
        <div className="pal-tabs" role="tablist" aria-label="Show">
          {TABS.map((t) => (
            <button
              key={t.value}
              type="button"
              role="tab"
              tabIndex={-1}
              aria-selected={st.tab === t.value}
              className={st.tab === t.value ? 'on' : ''}
              // The field keeps the focus, so the keys keep working.
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => setSt({ tab: t.value, index: 0 })}
            >
              {t.label}
            </button>
          ))}
        </div>
        <div className="pal-list" id={listId} role="listbox" aria-label="Results">
          {gs.map((g) => (
            <div key={g.label || 'more'} role="group" aria-label={g.label || 'More'}>
              {g.label && <p className="pal-g">{g.label}</p>}
              {g.entries.map((e) => {
                i += 1;
                const n = i;
                return (
                  <div
                    key={e.key}
                    id={optId(n)}
                    role="option"
                    aria-selected={n === index}
                    className={'pal-o' + (n === index ? ' on' : '')}
                    onMouseMove={() => n !== index && setSt((s) => ({ ...s, index: n }))}
                    onMouseDown={(ev) => ev.preventDefault()}
                    onClick={() => run(e)}
                  >
                    <EntryIcon e={e} />
                    <span className="t">{e.title}</span>
                    {e.hint && <span className="d">{e.hint}</span>}
                    {!phone && e.keys && e.keys.length > 0 && (
                      <span className="pal-keys" aria-label={`Shortcut ${e.keys.join(' then ')}`}>
                        {e.keys.map((k) => (
                          <span key={k} className="f-kbd">
                            {k}
                          </span>
                        ))}
                      </span>
                    )}
                  </div>
                );
              })}
            </div>
          ))}
          {list.length === 0 && <p className="pal-none">Nothing matches. Try other words or another tab.</p>}
        </div>
        {!phone && (
          <p className="pal-foot">
            <span>
              <span className="f-kbd">↑</span> <span className="f-kbd">↓</span> to move
            </span>
            <span>
              <span className="f-kbd">Enter</span> to open
            </span>
            <span>
              <span className="f-kbd">Tab</span> for the next tab
            </span>
          </p>
        )}
      </div>
    </Modal>
  );
}

function EntryIcon({ e }: { e: Entry }) {
  const t = e.target;
  const icon = (() => {
    switch (t.kind) {
      case 'thread':
        return <ThreadsIc size={16} />;
      case 'project':
      case 'space':
        return <span className="l">{letter(e.title)}</span>;
      case 'item':
        return <WorkIc size={16} />;
      case 'search':
        return <Search size={16} />;
      case 'ask':
        return <AskIc size={16} />;
      case 'action':
        switch (t.action) {
          case 'new-chat':
            return <NewChatIc size={16} />;
          case 'go-threads':
            return <ThreadsIc size={16} />;
          case 'go-inbox':
            return <InboxIc size={16} />;
          case 'go-work':
            return <WorkIc size={16} />;
          case 'go-agents':
            return <AgentIc size={16} />;
          case 'go-nodes':
            return <NodeIc size={16} />;
          case 'go-settings':
          case 'check-updates':
            return <Gear size={16} />;
          case 'search':
            return <Search size={16} />;
          case 'quick-chat':
            return <AskIc size={16} />;
          case 'shortcuts':
            return <span className="l">?</span>;
          case 'theme':
            return <span className="l">◐</span>;
          default:
            return <Plus size={16} />;
        }
    }
  })();
  return <span className="ic">{icon}</span>;
}

/** The Keyboard shortcuts sheet (? or the palette): every shortcut of the list, by group. */
function ShortcutsSheet({ close }: { close: () => void }) {
  const phone = useIsPhone();
  const id = useId();
  const { me } = useCtx();
  const groups = sheet(isMac(navigator.platform), hiddenCommands(useCompany(), me.person.owner));
  return (
    <Modal label="Keyboard shortcuts" onClose={close}>
      <div className={phone ? 'm-sheet' : 'dlg keys-dlg'} role="document" aria-labelledby={id}>
        {phone && <span className="m-grab" />}
        <div className="dlg-head">
          <b id={id}>Keyboard shortcuts</b>
          <button type="button" className="f-ib" aria-label="Close" onClick={close} autoFocus>
            <Close />
          </button>
        </div>
        <p className="muted">One-key shortcuts work when you are not typing. Ctrl and Cmd shortcuts work everywhere.</p>
        <div className="keys-list">
          {groups.map((g) => (
            <section key={g.group} aria-label={g.group}>
              <p className="pal-g">{g.group}</p>
              <dl>
                {g.rows.map((r) => (
                  <div key={r.id} className="keys-row">
                    <dt>{r.title}</dt>
                    <dd>
                      {r.caps.map((c, i) => (
                        <span key={c}>
                          {i > 0 && <span className="faint"> then </span>}
                          <span className="f-kbd">{c}</span>
                        </span>
                      ))}
                    </dd>
                  </div>
                ))}
              </dl>
            </section>
          ))}
        </div>
      </div>
    </Modal>
  );
}
