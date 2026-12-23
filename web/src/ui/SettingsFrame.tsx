import { Fragment, useId, useState, type ReactNode } from 'react';
import { Link, type LinkProps } from '@tanstack/react-router';
import type { Page } from '../lib/settingsPages';
import { useIsPhone } from '../lib/format';
import { ChevRight } from './icons';

/** Pages of one scope: for one person, for this Ether or for a project. */
export type PageGroup = { key: string; name?: string; who?: string; icon?: ReactNode; pages: readonly Page[] };

/**
 * The layout of Settings and of a project's Settings tab: the menu of the
 * pages and one page. On a phone the menu is a list, and a page has a way
 * back to it. `page` is the shown page, or null for the list; `link` gives
 * the address of a page, or of the list (null).
 */
export function SettingsFrame({
  label,
  groups,
  page,
  link,
  note,
  children,
}: {
  label: string;
  groups: readonly PageGroup[];
  page: string | null;
  link: (page: string | null) => LinkProps;
  note?: ReactNode;
  children: ReactNode;
}) {
  const phone = useIsPhone();
  const menu = (
    <nav className="set-nav" aria-label={label}>
      {groups.map((g) => (
        <Fragment key={g.key}>
          {g.name && (
            <div className="set-group">
              {g.icon}
              <span>
                <b>{g.name}</b>
                <span>{g.who}</span>
              </span>
            </div>
          )}
          <div className="set-list">
            {g.pages.map((p) => (
              <Link
                key={p.id}
                {...link(p.id)}
                className={'set-link' + (p.id === page ? ' on' : '')}
                aria-current={p.id === page ? 'page' : undefined}
              >
                {p.title}
                {phone && (
                  <span className="faint">
                    <ChevRight />
                  </span>
                )}
              </Link>
            ))}
          </div>
        </Fragment>
      ))}
      {note && <p className="s-note set-note">{note}</p>}
    </nav>
  );
  if (phone && page === null) return <div className="scroll">{menu}</div>;
  // The key: a page opens at its top, with none of the state of the one before.
  const body = (
    <div key={page} className="scroll set-scroll">
      <div className="page set-page">
        {phone && (
          <Link {...link(null)} className="set-back">
            ‹ Back to Settings
          </Link>
        )}
        {children}
      </div>
    </div>
  );
  if (phone) return body;
  return (
    <div className="set-frame">
      {menu}
      {body}
    </div>
  );
}

/** The top of a page: its title, who it is for, and one line about it. */
export function PageHead({
  title,
  scope,
  who,
  icon,
  children,
}: {
  title: string;
  scope: 'you' | 'ether' | 'project';
  who: string;
  icon?: ReactNode;
  children?: ReactNode;
}) {
  return (
    <header className="set-head">
      <h2>{title}</h2>
      <span className={`set-scope ${scope}`}>
        {icon}
        {who}
      </span>
      {children && <p className="muted">{children}</p>}
    </header>
  );
}

/** A box of settings that belong together. */
export function Card({ title, action, children }: { title?: string; action?: ReactNode; children: ReactNode }) {
  const id = useId();
  return (
    <section className="set-card" aria-labelledby={title ? id : undefined}>
      {(title || action) && (
        <div className="set-card-head">
          {title && <h3 id={id}>{title}</h3>}
          {action}
        </div>
      )}
      {children}
    </section>
  );
}

/**
 * The text of a form field that shows a saved value. When the saved value
 * changes (from another device or person), a field that the person did not
 * edit shows the new one: a form never offers to save an old value.
 */
export function useSaved(saved: string): [string, (v: string) => void] {
  const [value, setValue] = useState(saved);
  const [was, setWas] = useState(saved);
  if (was !== saved) {
    setWas(saved);
    if (value === was) setValue(saved);
  }
  return [value, setValue];
}
