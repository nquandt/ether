import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Link, useLocation, useNavigate } from '@tanstack/react-router';
import { useQueryClient } from '@tanstack/react-query';
import { api } from '../api/client';
import { isActive, keys, needsYou, useAgents, useCards, useCompany, useInbox, usePeople, useProjects, useThreads } from '../api/hooks';
import { agoWords, initials, letter, useTheme } from '../lib/format';
import { banner, copyTime, phoneStrip, retryIn, storeBanner, useReach, useUpdating } from '../lib/reach';
import { storagePage } from '../lib/settingsPages';
import { PairBanners } from '../ui/pairing';
import { LogoTile } from '../ui/Logo';
import { AgentIc, AskIc, ChevDown, ChevRight, Gear, InboxIc, NewChatIc, Plus, Search, ThreadsIc, WorkIc } from '../ui/icons';
import { splitArchived } from '../lib/search';
import { inSpace, phoneTab, projectOf, switchTo } from '../lib/places';
import { recentThreads } from '../lib/work';
import { Dot } from '../ui/bits';
import { ArchiveButton, threadLine, useWhere } from '../ui/rows';
import { isMac, withKeys, type CommandId } from '../lib/shortcuts';
import { fabPlace } from '../lib/quick';
import { newChat, openNewProject, openPalette, openPlaces, openQuick, PLACES_EVENT } from './commands';
import { spaceName, useCtx } from './me';
import { useProjectLink, useVisits } from './places';
import { useSettingUp } from './setup';
import { QuickChat } from './Quick';
import { PickerMenu } from '../ui/Picker';
import { clearShown } from '../pwa/push';
import { OWN_SPACE } from '../ui/PlacePicker';

/** A tooltip with the shortcut of its command: "Inbox (G then I)". */
const tip = (title: string, id: CommandId) => withKeys(title, id, isMac(navigator.platform));

/** Whether other people use this Ether: only then are there projects to ask for. */
const useHasOthers = () => (usePeople().data?.length ?? 0) > 1;

function useCounts() {
  const inbox = useInbox();
  const cards = useCards();
  const threads = useThreads();
  const agents = useAgents();
  const names = new Set((agents.data ?? []).map((a) => a.name));
  const running = new Set(
    (threads.data ?? []).filter((t) => !t.helper && t.state === 'running' && names.has(t.worker)).map((t) => t.worker),
  );
  return {
    inbox: needsYou(inbox.data).length + (cards.data?.length ?? 0),
    agentsRunning: running.size,
  };
}

export function useSignOut() {
  const qc = useQueryClient();
  return async () => {
    await api.POST('/sign-out').catch(() => undefined);
    await clearShown().catch(() => undefined);
    qc.clear();
    window.localStorage.removeItem('ether-cache');
    window.location.assign('/');
  };
}

export function DesktopShell({ children }: { children: ReactNode }) {
  const { me, offline } = useCtx();
  const loc = useLocation();
  const path = loc.pathname;
  const navigate = useNavigate();
  const projects = useProjects();
  const split = splitArchived(projects.data);
  const hasOthers = useHasOthers();
  const counts = useCounts();

  const on = (test: boolean) => (test ? ' on' : '');
  useVisits();
  const threads = useThreads();
  const project = projectOf(path, threads.data);
  const projectLink = useProjectLink();
  const where = useWhere();
  const recent = recentThreads(threads.data ?? []);
  const settingUp = useSettingUp(path);
  const theme = useTheme();

  return (
    <div className={`o f-desk ${theme}`}>
      <aside className="f-side" aria-label="Ether">
        <div className="f-brand">
          <LogoTile colors={me.deployment.logo} />
          <span style={{ flex: 1 }}>{me.deployment.name}</span>
          <button
            type="button"
            onClick={openPalette}
            aria-label="Search"
            title={tip('Search', 'palette')}
            style={{
              color: path === '/search' ? 'var(--foreground)' : 'var(--faint)',
              display: 'inline-flex',
              border: 0,
              background: 'none',
              padding: 0,
            }}
          >
            <Search />
          </button>
        </div>
        <a
          className={'f-nav' + on(path === '/')}
          href="/"
          title={tip('New chat', 'new-chat')}
          onClick={(e) => {
            e.preventDefault();
            newChat(navigate);
          }}
        >
          <NewChatIc />
          <span>New chat</span>
          <span className="n">N</span>
        </a>
        <Link to="/threads" title={tip('Threads', 'go-threads')} className={'f-nav' + on(path === '/threads')} activeOptions={{ exact: true }}>
          <ThreadsIc />
          <span>Threads</span>
        </Link>
        <Link to="/inbox" title={tip('Inbox', 'go-inbox')} className={'f-nav' + on(path === '/inbox')}>
          <InboxIc />
          <span>Inbox</span>
          {counts.inbox > 0 && <span className="n">{counts.inbox}</span>}
        </Link>
        <Link to="/work" title={tip('Work', 'go-work')} className={'f-nav' + on(path === '/work' || path.startsWith('/work/'))}>
          <WorkIc />
          <span>Work</span>
        </Link>
        <div className="f-mid">
          <p className="f-label">
            Projects
            {!offline && (
              <button type="button" className="f-add" aria-label="New project" title="New project" onClick={openNewProject}>
                <Plus size={14} />
              </button>
            )}
          </p>
          <Link to="/space" className={'f-proj' + on(inSpace(path, threads.data))}>
            <span className="l">{letter(me.person.name)}</span>
            <span className="n">{spaceName(me.person.name)}</span>
          </Link>
          {split.active.map((p) => (
            <Link
              key={p.id}
              {...projectLink(p.id)}
              className={'f-proj' + on(project === p.id)}
              title={p.name}
            >
              <span className="l">{letter(p.name)}</span>
              <span className="n">{p.name}</span>
            </Link>
          ))}
          {hasOthers && (
            <Link to="/projects" activeOptions={{ exact: true }} className={'f-proj' + on(path === '/projects')} title="Find a project">
              <span className="n faint">Find a project</span>
            </Link>
          )}
          {split.archived.length > 0 && (
            <Link to="/archived" className={'f-proj' + on(path === '/archived')} title="Archived projects">
              <span className="n faint">Archived · {split.archived.length}</span>
            </Link>
          )}
          {recent.length > 0 && (
            <>
              <p className="f-label">Recent</p>
              {recent.map((t) => {
                const { tone } = threadLine(t, '', me.person.id);
                return (
                  <div key={t.id} className={'side-th' + (isActive(t) ? '' : ' can')}>
                    <Link
                      to="/threads/$space/$id"
                      params={{ space: t.space, id: t.id }}
                      className={'f-proj' + on(path === `/threads/${t.space}/${t.id}`)}
                      title={`${t.title} · ${where(t, projects.data)}`}
                    >
                      <span className="n">{t.title}</span>
                      {tone && <Dot tone={tone} />}
                    </Link>
                    <ArchiveButton t={t} size={15} />
                  </div>
                );
              })}
            </>
          )}
        </div>
        <Link to="/agents" title={tip('Agents', 'go-agents')} className={'f-nav' + on(path.startsWith('/agents'))}>
          <AgentIc />
          <span>Agents</span>
          {counts.agentsRunning > 0 && <span className="n">{counts.agentsRunning} running</span>}
        </Link>
        <div className="side-foot">
          <Link to="/settings" title={tip('Settings', 'go-settings')} className={'f-nav' + on(path.startsWith('/settings'))}>
            <Gear size={18} />
            <span>Settings</span>
          </Link>
          <AccountMenu />
        </div>
      </aside>
      <main className="f-panel" style={{ flexDirection: 'column' }}>
        {offline ? <OfflineBanner /> : <StoreBanner />}
        <PairBanners />
        <div style={{ flex: 1, minHeight: 0, display: 'flex', position: 'relative' }}>{children}</div>
      </main>
      {!settingUp && <QuickChat phone={false} />}
    </div>
  );
}

/**
 * The avatar and name at the bottom of the sidebar: one button that opens
 * the menu (Sign out). Escape or a click outside closes it.
 */
function AccountMenu() {
  const { me } = useCtx();
  const signOut = useSignOut();
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const first = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    first.current?.focus();
    const away = (e: PointerEvent) => {
      if (box.current && !box.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener('pointerdown', away);
    return () => document.removeEventListener('pointerdown', away);
  }, [open]);

  const close = () => {
    setOpen(false);
    button.current?.focus();
  };
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      close();
      return;
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    const items = Array.from(box.current?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? []);
    const i = items.indexOf(document.activeElement as HTMLElement);
    const next = e.key === 'ArrowDown' ? (i + 1) % items.length : (i - 1 + items.length) % items.length;
    e.preventDefault();
    items[next]?.focus();
  };

  return (
    <div ref={box} onKeyDown={onKey} style={{ position: 'relative', minWidth: 0 }}>
      <button
        ref={button}
        className="s-me"
        title="Account"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <span className="f-av" style={{ width: 26, height: 26, borderRadius: 13, fontSize: 11 }}>
          {initials(me.person.name)}
        </span>
        <span style={{ flex: 1, minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
          {me.person.name}
        </span>
        <span className="faint" style={{ display: 'inline-flex' }}>
          <ChevDown />
        </span>
      </button>
      {open && (
        <div className="menu" role="menu" aria-label="Account" style={{ left: 0, bottom: 44 }}>
          <button ref={first} role="menuitem" onClick={() => void signOut()}>
            Sign out
          </button>
        </div>
      )}
    </div>
  );
}

/** The read-only copy: what the browser kept, from when, and that changes are off. */
function OfflineBanner() {
  const reach = useReach();
  const updating = useUpdating();
  const qc = useQueryClient();
  const copyAt = copyTime(qc.getQueryCache().getAll().map((q) => q.state.dataUpdatedAt));
  const b = banner(reach, copyAt, Date.now(), updating, useCompany());
  if (!b) return null;
  return (
    <div className="banner warn" role="status">
      <span className="dot-i" style={{ width: 8, height: 8, borderRadius: 4, background: 'var(--warn)' }} />
      <b style={{ fontWeight: 600 }}>{b.lead}</b>
      <span className="muted" style={{ flex: 1 }}>
        {b.text}
      </span>
    </div>
  );
}

/**
 * The store does not save: everyone sees since when; an owner gets the way to
 * the page that says why.
 */
function StoreBanner() {
  const { me } = useCtx();
  const company = useCompany();
  const b = storeBanner(me.store_unsaved_ms);
  if (!b) return null;
  return (
    <div className="banner warn store-line" role="status">
      <Dot tone="warn" />
      <span className="grow">
        <b>{b.lead}</b> <span className="muted">{b.text}</span>
      </span>
      {me.person.owner && (
        <Link to="/settings/$page" params={{ page: storagePage(company) }} className="f-btn">
          Check the store
        </Link>
      )}
    </div>
  );
}

/** The time now, again each second. */
function useSecond(): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, []);
  return now;
}

/**
 * No connection on the phone, as on the OfflinePhone board: one line with
 * the next try and "Now", and a note with the last update.
 */
function PhoneOffline() {
  const reach = useReach();
  const updating = useUpdating();
  const qc = useQueryClient();
  const now = useSecond();
  const threads = useThreads().data;
  const path = useLocation().pathname;
  if (updating || (reach !== 'no-node' && reach !== 'no-connection')) return <OfflineBanner />;
  const all = qc.getQueryCache().getAll();
  const me = qc.getQueryState(keys.me);
  const trying = me?.fetchStatus === 'fetching';
  const left = trying ? 0 : retryIn(Math.max(me?.dataUpdatedAt ?? 0, me?.errorUpdatedAt ?? 0), now);
  const open = threads?.find((t) => path === `/threads/${t.space}/${t.id}`);
  const s = phoneStrip(reach, left, agoWords(copyTime(all.map((q) => q.state.dataUpdatedAt)), now), open?.state === 'running' ? open.worker : undefined);
  return (
    <div className="ph-off">
      <div className="ln">
        <Dot tone="warn" />
        <span className="grow" role="timer">
          {s.text}
        </span>
        <button type="button" className="c-tb" disabled={trying} onClick={() => void qc.refetchQueries({ queryKey: keys.me })}>
          Now
        </button>
      </div>
      <p>{s.note}</p>
    </div>
  );
}

export function PhoneShell({
  children,
  menu,
  closeMenu,
}: {
  children: ReactNode;
  menu: boolean;
  closeMenu: () => void;
}) {
  const { me, offline } = useCtx();
  const path = useLocation().pathname;
  const counts = useCounts();
  const signOut = useSignOut();
  useVisits();
  // The setup is one page: no other place to go to until it is done or hidden.
  const settingUp = useSettingUp(path);
  // The page of one thread, item or agent has its own way back.
  const tabs = !/^\/(threads|work|agents)\/./.test(path) && !settingUp;
  const theme = useTheme();
  const tab = phoneTab(path);
  const shell = useRef<HTMLDivElement>(null);
  return (
    <div ref={shell} className={`o ph-app ${theme}` + (tabs ? '' : ' no-tabs')}>
      {offline ? <PhoneOffline /> : <StoreBanner />}
      <PairBanners />
      <main className="ph-main">{children}</main>
      {!settingUp && <QuickChat phone />}
      {tabs && (
        <nav className="c-tabbar" aria-label="Places">
          <Link to="/" className={'c-tab' + (tab === 'threads' ? ' on' : '')}>
            <ThreadsIc size={22} />
            Threads
          </Link>
          <Link to="/inbox" className={'c-tab' + (tab === 'inbox' ? ' on' : '')}>
            <InboxIc size={22} />
            {counts.inbox > 0 && <span className="pip" />}
            Inbox
          </Link>
          <Link to="/work" className={'c-tab' + (tab === 'work' ? ' on' : '')}>
            <WorkIc size={22} />
            Work
          </Link>
        </nav>
      )}
      <PlaceSheet anchor={shell} />
      {menu && (
        <>
          <div className="m-scrim" onClick={closeMenu} />
          <div className="m-sheet" onClick={closeMenu}>
            <span className="m-grab" />
            <div style={{ display: 'flex', alignItems: 'center', gap: 12, padding: '6px 4px' }}>
              <span className="c-me" style={{ width: 44, height: 44, borderRadius: 22 }}>
                {initials(me.person.name)}
              </span>
              <span style={{ display: 'flex', flexDirection: 'column', flex: 1 }}>
                <b style={{ fontSize: 17 }}>{me.person.name}</b>
                <span className="muted" style={{ fontSize: 14 }}>
                  {spaceName(me.person.name)} · {me.deployment.name}
                </span>
              </span>
            </div>
            <div>
              <button className="c-row" style={{ minHeight: 54, padding: '0 4px' }} onClick={openPlaces}>
                <WorkIc size={20} />
                <span className="tx">
                  <span className="t">Projects</span>
                </span>
                <span className="w">
                  <ChevRight />
                </span>
              </button>
              <Link to="/agents" className="c-row" style={{ minHeight: 54, padding: '0 4px' }}>
                <AgentIc size={20} />
                <span className="tx">
                  <span className="t">Agents</span>
                </span>
                <span className="w">
                  {counts.agentsRunning > 0 && `${counts.agentsRunning} running`}
                  <ChevRight />
                </span>
              </Link>
              <Link to="/settings" className="c-row" style={{ minHeight: 54, padding: '0 4px' }}>
                <Gear size={20} />
                <span className="tx">
                  <span className="t">Settings</span>
                </span>
                <span className="w">
                  <ChevRight />
                </span>
              </Link>
              <button className="c-row" style={{ minHeight: 54, padding: '0 4px' }} onClick={() => void signOut()}>
                <span className="tx">
                  <span className="t" style={{ color: 'var(--danger)' }}>
                    Sign out
                  </span>
                </span>
              </button>
            </div>
          </div>
        </>
      )}
    </div>
  );
}

/**
 * The top bar of a phone page, one row: the avatar menu, the title with the
 * place under it, page actions, search, then `end` (New item in a project).
 * `place` makes it a button that opens the list of places: with a title it is
 * the line under it ("Threads" in "All projects"), else it is the title.
 */
export function PhoneTop({ title, place, sub, children, end }: { title?: string; place?: string; sub?: ReactNode; children?: ReactNode; end?: ReactNode }) {
  const { me, openMenu } = useCtx();
  // Quick chat is the floating (+) button; where that is hidden (a composer
  // at the bottom), it is here.
  const path = useLocation().pathname;
  const settingUp = useSettingUp(path);
  const quickHere = !settingUp && fabPlace(path, true) === 'hidden';
  const button = place !== undefined && (
    <button type="button" className="ph-place" onClick={openPlaces} aria-haspopup="listbox" aria-label={`${place}. Go to another project`}>
      <span>{place}</span>
      <ChevDown size={title ? 14 : 18} />
    </button>
  );
  return (
    <div className="ph-top">
      <button className="c-me" style={{ border: 0, color: 'var(--foreground)' }} onClick={openMenu} aria-label="Menu">
        {initials(me.person.name)}
      </button>
      <div className="ph-title">
        <h1>{title ?? button}</h1>
        {title && button}
        {sub && <p>{sub}</p>}
      </div>
      {children}
      {quickHere && (
        <button type="button" className="c-ic" onClick={openQuick} aria-label="Quick chat">
          <AskIc size={22} />
        </button>
      )}
      <button type="button" className="c-ic" aria-label="Search" onClick={openPalette}>
        <Search size={22} />
      </button>
      {end}
    </div>
  );
}

const ALL = 'all';
const FIND = 'find';

/** The list of places of a phone, which has no sidebar: a pick keeps the tab. */
function PlaceSheet({ anchor }: { anchor: React.RefObject<HTMLDivElement | null> }) {
  const { me } = useCtx();
  const [open, setOpen] = useState(false);
  const projects = useProjects();
  const hasOthers = useHasOthers();
  const threads = useThreads().data;
  const navigate = useNavigate();
  const link = useProjectLink();
  const path = useLocation().pathname;
  useEffect(() => {
    const show = () => setOpen(true);
    window.addEventListener(PLACES_EVENT, show);
    return () => window.removeEventListener(PLACES_EVENT, show);
  }, []);
  if (!open || !anchor.current) return null;
  const value = projectOf(path, threads) ?? (inSpace(path, threads) ? OWN_SPACE : ['/', '/threads', '/work'].includes(path) ? ALL : '');
  const go = (v: string) => {
    setOpen(false);
    if (v === value) return;
    if (v === FIND) return void navigate({ to: '/projects' });
    const to = switchTo(path, v === ALL ? { kind: 'all' } : v === OWN_SPACE ? { kind: 'space' } : { kind: 'project', id: v });
    if (typeof to === 'string') void navigate({ to });
    else if ('last' in to) void navigate(link(to.last));
    else void navigate({ to: '/projects/$id/$tab', params: { id: to.project, tab: to.tab }, search: {} });
  };
  return (
    <PickerMenu
      anchor={anchor.current}
      label="Go to"
      value={value}
      options={[
        { value: ALL, label: 'All projects' },
        { value: OWN_SPACE, label: spaceName(me.person.name), hint: 'Private to you' },
        ...splitArchived(projects.data).active.map((p) => ({ value: p.id, label: p.name, group: 'Projects' })),
        ...(hasOthers ? [{ value: FIND, label: 'Find a project', hint: 'See them all, and ask to join' }] : []),
      ]}
      onPick={go}
      onClose={() => setOpen(false)}
    />
  );
}
