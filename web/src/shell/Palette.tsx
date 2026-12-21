import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { api, call } from '../api/client';
import { keys, useAct, useProjects, useThreads, useWork } from '../api/hooks';
import { letter, useIsPhone, useTheme } from '../lib/format';
import {
  actionEntries,
  flat,
  groups,
  hitEntry,
  isMac,
  itemEntry,
  mergeEntries,
  paletteKey,
  paletteShortcut,
  projectEntry,
  TABS,
  threadEntry,
  type Entry,
  type PaletteState,
} from '../lib/palette';
import { afterNewProject } from '../lib/project';
import { hasWords, splitArchived } from '../lib/search';
import { setThemeChoice, useThemeChoice, type ThemeChoice } from '../lib/theme';
import { ProjectForm } from '../ui/forms';
import { AskIc, Close, Gear, InboxIc, NodeIc, Plus, Search, ThreadsIc, WorkIc } from '../ui/icons';
import { spaceName, useCtx } from './me';
import { askQuick } from './Quick';
import '../styles/palette.css';

const PALETTE = 'ether:palette';
const NEW_PROJECT = 'ether:new-project';

/** Opens the command palette (the search icon of the sidebar and the phone top bar). */
export const openPalette = () => window.dispatchEvent(new Event(PALETTE));
/** Opens the New project dialog (the sidebar +, the phone menu, the palette). */
export const openNewProject = () => window.dispatchEvent(new Event(NEW_PROJECT));
/** The palette key as this device names it. */
export const paletteKeyName = () => (isMac(navigator.platform) ? '⌘K' : 'Ctrl+K');

/**
 * The palette and the New project dialog, once in the shell: Ctrl+K (Cmd+K
 * on a Mac) from anywhere, text fields too, and the two events above.
 */
export function PaletteHost() {
  const [palette, setPalette] = useState(false);
  const [project, setProject] = useState(false);
  const projectOpen = useRef(false);
  projectOpen.current = project;

  useEffect(() => {
    const onKey = paletteShortcut(
      () => {
        // The dialog keeps what was typed in it: the key waits until it closes.
        if (!projectOpen.current) setPalette((v) => !v);
      },
      isMac(navigator.platform),
    );
    const onPalette = () => setPalette(true);
    const onProject = () => {
      setPalette(false);
      setProject(true);
    };
    // Capture: a field that takes Ctrl+K for itself does not hide it.
    window.addEventListener('keydown', onKey, true);
    window.addEventListener(PALETTE, onPalette);
    window.addEventListener(NEW_PROJECT, onProject);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener(PALETTE, onPalette);
      window.removeEventListener(NEW_PROJECT, onProject);
    };
  }, []);

  return (
    <>
      {palette && <Palette close={() => setPalette(false)} />}
      {project && <NewProjectDialog close={() => setProject(false)} />}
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
        <p className="muted">A project is a repo the team works on. Its threads and work items live in it.</p>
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

  const own = spaceName(me.person.name);
  const split = splitArchived(projects.data);
  const names = new Map((projects.data ?? []).map((p) => [p.id, p.name]));
  const local: Entry[] = [
    ...(threads.data ?? []).map((t) => threadEntry(t, t.project ? names.get(t.project) : own)),
    { key: 'space', tab: 'projects', title: own, target: { kind: 'space' } },
    ...[...split.active, ...split.archived].map(projectEntry),
    ...(work.data ?? []).map((i) => itemEntry(i, names.get(i.project))),
    ...actionEntries({ offline, theme }),
  ];
  const hits = query && found.data ? found.data.hits.map(hitEntry).filter((e): e is Entry => e != null) : [];
  const gs = groups(mergeEntries(local, hits), text, st.tab, { ask: !offline });
  const list = flat(gs);
  const index = Math.min(st.index, Math.max(0, list.length - 1));

  // The selection stays in sight as the keys move it.
  useEffect(() => {
    document.getElementById(`${listId}-o${index}`)?.scrollIntoView({ block: 'nearest' });
  }, [listId, index, st.tab, text]);

  const run = (e: Entry) => {
    const t = e.target;
    if (t.kind === 'action' && t.action === 'new-project') {
      // The host closes the palette and opens the dialog.
      openNewProject();
      return;
    }
    close();
    switch (t.kind) {
      case 'thread':
        void navigate({ to: '/threads/$space/$id', params: { space: t.space, id: t.id } });
        return;
      case 'project':
        void navigate({ to: '/projects/$id/$tab', params: { id: t.id, tab: 'work' }, search: {} });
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
        switch (t.action) {
          case 'new-thread':
            void navigate({ to: '/' }).then(() => window.dispatchEvent(new Event('ether:compose')));
            return;
          case 'inbox':
            void navigate({ to: '/inbox' });
            return;
          case 'nodes':
            void navigate({ to: '/nodes' });
            return;
          case 'settings':
            void navigate({ to: '/settings' });
            return;
          case 'check-updates':
            checkUpdates.mutate(undefined);
            return;
          case 'theme-light':
          case 'theme-dark': {
            const to = t.action === 'theme-light' ? 'light' : 'dark';
            setThemeChoice(to);
            saveTheme.mutate({ to, before: choice });
            return;
          }
        }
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
                    {e.key === 'action:new-thread' && !phone && <span className="f-kbd">N</span>}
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
        if (t.action === 'inbox') return <InboxIc size={16} />;
        if (t.action === 'nodes') return <NodeIc size={16} />;
        if (t.action === 'settings' || t.action === 'check-updates') return <Gear size={16} />;
        if (t.action === 'theme-light' || t.action === 'theme-dark') return <span className="l">◐</span>;
        return <Plus size={16} />;
    }
  })();
  return <span className="ic">{icon}</span>;
}
