import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Link, useLocation, useNavigate } from '@tanstack/react-router';
import { useQueryClient } from '@tanstack/react-query';
import { api } from '../api/client';
import { isActive, needsYou, useAgents, useCompany, useInbox, useNodes, useProjects, useThreads } from '../api/hooks';
import { initials, letter, useTheme } from '../lib/format';
import { banner, copyTime, useReach, useUpdating } from '../lib/reach';
import { PairBanners } from '../ui/pairing';
import { LogoMark } from '../ui/Logo';
import { AgentIc, AskIc, Gear, InboxIc, NewChatIc, NodeIc, Plus, Search, ThreadsIc, WorkIc } from '../ui/icons';
import { splitArchived } from '../lib/search';
import { inSpace, projectOf } from '../lib/places';
import { recentThreads } from '../lib/work';
import { Dot } from '../ui/bits';
import { ArchiveButton, threadLine, useWhere } from '../ui/rows';
import { isMac, withKeys, type CommandId } from '../lib/shortcuts';
import { fabPlace } from '../lib/quick';
import { newChat, openNewProject, openPalette, openQuick } from './commands';
import { spaceName, useCtx } from './me';
import { useProjectLink, useVisits } from './places';
import { QuickChat } from './Quick';

/** A tooltip with the shortcut of its command: "Inbox (G then I)". */
const tip = (title: string, id: CommandId) => withKeys(title, id, isMac(navigator.platform));

function useCounts() {
  const inbox = useInbox();
  const threads = useThreads();
  const agents = useAgents();
  const nodes = useNodes();
  const names = new Set((agents.data ?? []).map((a) => a.name));
  const running = new Set(
    (threads.data ?? []).filter((t) => t.state === 'running' && names.has(t.worker)).map((t) => t.worker),
  );
  return {
    inbox: needsYou(inbox.data).length,
    agentsRunning: running.size,
    /** A company's deployment has no Nodes page. */
    showNodes: useCompany() === false,
    online: nodes.data ? nodes.data.nodes.filter((n) => n.online).length : undefined,
  };
}

export function useSignOut() {
  const qc = useQueryClient();
  return async () => {
    await api.POST('/sign-out').catch(() => undefined);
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
  const counts = useCounts();

  const on = (test: boolean) => (test ? ' on' : '');
  useVisits();
  const threads = useThreads();
  const project = projectOf(path, threads.data);
  const projectLink = useProjectLink();
  const where = useWhere();
  const recent = recentThreads(threads.data ?? []);
  const theme = useTheme();

  return (
    <div className={`o f-desk ${theme}`}>
      <aside className="f-side" aria-label="Ether">
        <div className="f-brand">
          <span className="f-mark">
            <LogoMark size={20} />
          </span>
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
        <Link to="/work" title={tip('Work', 'go-work')} className={'f-nav' + on(path === '/work')}>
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
        {counts.showNodes && (
          <Link to="/nodes" title={tip('Nodes', 'go-nodes')} className={'f-nav' + on(path === '/nodes')}>
            <NodeIc />
            <span>Nodes</span>
            <span className="n">{offline ? '0 online' : counts.online != null ? `${counts.online} online` : ''}</span>
          </Link>
        )}
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: 10,
            padding: '8px 0 0',
            marginTop: 8,
            borderTop: '1px solid var(--border)',
            fontSize: 14,
            position: 'relative',
          }}
        >
          <AccountMenu />
        </div>
      </aside>
      <main className="f-panel" style={{ flexDirection: 'column' }}>
        {offline && <OfflineBanner />}
        <PairBanners />
        <div style={{ flex: 1, minHeight: 0, display: 'flex', position: 'relative' }}>{children}</div>
      </main>
      <QuickChat phone={false} />
    </div>
  );
}

/**
 * The avatar and name at the bottom of the sidebar: one button that opens
 * the menu (Settings, Sign out). Escape or a click outside closes it.
 */
function AccountMenu() {
  const { me } = useCtx();
  const signOut = useSignOut();
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const first = useRef<HTMLAnchorElement>(null);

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
    <div ref={box} onKeyDown={onKey} style={{ position: 'relative', flex: 1, minWidth: 0 }}>
      <button
        ref={button}
        className="s-me"
        title={tip('Settings', 'go-settings')}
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
          <Gear />
        </span>
      </button>
      {open && (
        <div className="menu" role="menu" aria-label="Account" style={{ left: 0, bottom: 44 }}>
          <Link ref={first} role="menuitem" to="/settings" onClick={() => setOpen(false)}>
            Settings
          </Link>
          <button role="menuitem" onClick={() => void signOut()}>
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
  const tabs = !path.startsWith('/threads/');
  const theme = useTheme();
  const tab = path === '/inbox' ? 'inbox' : path.startsWith('/projects') || path === '/work' ? 'work' : path === '/' || path === '/threads' || path === '/space' ? 'threads' : '';
  return (
    <div className={`o ph-app ${theme}` + (tabs ? '' : ' no-tabs')}>
      {offline && <OfflineBanner />}
      <PairBanners />
      <main className="ph-main">{children}</main>
      <QuickChat phone />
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
              {!offline && (
                <button className="c-row" style={{ minHeight: 54, padding: '0 4px' }} onClick={openNewProject}>
                  <Plus />
                  <span className="tx">
                    <span className="t">New project</span>
                  </span>
                </button>
              )}
              <Link to="/agents" className="c-row" style={{ minHeight: 54, padding: '0 4px' }}>
                <AgentIc />
                <span className="tx">
                  <span className="t">Agents</span>
                </span>
                <span className="w">{counts.agentsRunning > 0 ? `${counts.agentsRunning} running` : ''}</span>
              </Link>
              {counts.showNodes && (
                <Link to="/nodes" className="c-row" style={{ minHeight: 54, padding: '0 4px' }}>
                  <NodeIc />
                  <span className="tx">
                    <span className="t">Nodes</span>
                  </span>
                  <span className="w">{counts.online != null ? `${counts.online} online` : ''}</span>
                </Link>
              )}
              <Link to="/settings" className="c-row" style={{ minHeight: 54, padding: '0 4px' }}>
                <Gear size={18} />
                <span className="tx">
                  <span className="t">Settings</span>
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
 * The top bar of a phone page: the avatar menu and page actions, then
 * search, then `end` (the New item button of the ProjectPhone board).
 */
export function PhoneTop({ children, end }: { children?: ReactNode; end?: ReactNode }) {
  const { me, openMenu } = useCtx();
  // Quick chat is the floating (+) button; where that is hidden (a composer
  // at the bottom), it is here.
  const quickHere = fabPlace(useLocation().pathname, true) === 'hidden';
  return (
    <div className="ph-top">
      <button className="c-me" style={{ border: 0, color: 'var(--foreground)' }} onClick={openMenu} aria-label="Menu">
        {initials(me.person.name)}
      </button>
      <span className="grow" />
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
