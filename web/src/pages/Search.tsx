import { useState } from 'react';
import { Link, useNavigate, useSearch } from '@tanstack/react-router';
import { useQuery } from '@tanstack/react-query';
import { api, call } from '../api/client';
import { keys, useProjects } from '../api/hooks';
import { ago, letter, useIsPhone } from '../lib/format';
import { KINDS, hitLine, searchQuery, splitArchived, type SearchForm } from '../lib/search';
import { spaceName, useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Empty, ErrorLine, Seg } from '../ui/bits';

type Kind = (typeof KINDS)[number]['value'];

/**
 * Search: every thread, message, decision, plan, work item and PR title
 * that the person can read now, in their own space and their projects,
 * archived ones too.
 */
export function SearchPage() {
  const { me } = useCtx();
  const phone = useIsPhone();
  const s = useSearch({ from: '/search' });
  const navigate = useNavigate();
  const [text, setText] = useState(s.q ?? '');
  const [tags, setTags] = useState<string[]>(s.tag ?? []);
  const query = searchQuery(s);
  const res = useQuery({
    queryKey: keys.search(query ?? {}),
    queryFn: () => call(api.GET('/search', { params: { query: query! } })),
    enabled: query != null,
    staleTime: 0,
  });
  const go = (f: SearchForm) => void navigate({ to: '/search', search: { ...s, ...f }, replace: true });
  const own = spaceName(me.person.name);
  const hits = res.data?.hits ?? [];

  const form = (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        go({ q: text, tag: tags.map((tag) => tag.trim()).filter(Boolean) });
      }}
      style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
    >
      <input
        className="inp"
        type="search"
        aria-label="Search"
        placeholder="Search threads, decisions, plans and work"
        value={text}
        onChange={(e) => setText(e.target.value)}
        autoFocus
      />
      <div className="s-tag-filters" aria-label="Filter by tags">
        {tags.map((tag, index) => <div className="s-tag-filter" key={index}>
          <input className="inp" aria-label={`Tag filter ${index + 1}`} maxLength={40} value={tag} onChange={(e) => setTags((old) => old.map((value, i) => i === index ? e.target.value : value))} />
          <button type="button" className="f-btn" aria-label={`Remove tag filter ${index + 1}`} onClick={() => setTags((old) => old.filter((_, i) => i !== index))}>Remove</button>
        </div>)}
        {tags.length < 20 && <button type="button" className="f-btn" onClick={() => setTags((old) => [...old, ''])}>Add tag</button>}
        <small>All tags must match. Leave the word search empty to find only by tag.</small>
      </div>
      <div className="s-kinds">
        <Seg<Kind>
          label="Kind"
          value={(s.kind ?? '') as Kind}
          options={KINDS.map((k) => ({ value: k.value, label: k.label }))}
          onChange={(v) => go({ q: text, kind: v || undefined })}
        />
      </div>
      <div className="s-dates">
        <span className="faint">From</span>
        <input
          className="inp"
          type="date"
          aria-label="From"
          value={s.from ?? ''}
          onChange={(e) => go({ q: text, from: e.target.value || undefined })}
        />
        <span className="faint">to</span>
        <input
          className="inp"
          type="date"
          aria-label="To"
          value={s.to ?? ''}
          onChange={(e) => go({ q: text, to: e.target.value || undefined })}
        />
      </div>
    </form>
  );

  const list = (
    <div>
      {hits.map((h) => {
        const line = hitLine(h, own);
        const title = h.thread_title ?? (h.kind === 'work_item' ? 'Work item' : 'Thread');
        const inner = (
          <>
            <span className="tx">
              <span className="t">{title}</span>
              <span className="d" style={{ display: 'block', whiteSpace: 'normal' }}>
                {h.parts.map((p, i) => (p.hit ? <b key={i}>{p.text}</b> : <span key={i}>{p.text}</span>))}
              </span>
              <span className="d faint">
                {line}
                {h.parent && ` · a subagent of ${h.parent.title}`}
              </span>
            </span>
            <span className="w">{ago(h.at)}</span>
          </>
        );
        const cls = phone ? 'c-row' : 'f-row';
        const style = phone ? undefined : { margin: 0 };
        return h.thread ? (
          <Link key={`${h.space}:${h.id}`} to="/threads/$space/$id" params={{ space: h.space, id: h.thread }} className={cls} style={style}>
            {inner}
          </Link>
        ) : h.project ? (
          <Link
            key={`${h.space}:${h.id}`}
            to="/projects/$id/$tab"
            params={{ id: h.project, tab: 'work' }}
            search={{}}
            className={cls}
            style={style}
          >
            {inner}
          </Link>
        ) : (
          <div key={`${h.space}:${h.id}`} className={cls} style={style}>
            {inner}
          </div>
        );
      })}
      {res.data && hits.length === 0 && <Empty title="Nothing found">Try other words, or another kind or date.</Empty>}
      {res.data && res.data.missing.length > 0 && (
        <p className="faint" style={{ padding: '8px 12px', fontSize: 13 }}>
          Some spaces do not answer now, so their results are missing.
        </p>
      )}
      <ErrorLine error={res.error} />
    </div>
  );

  if (phone) {
    return (
      <>
        <PhoneTop title="Search" />
        <div className="scroll" style={{ padding: '0 16px 16px', display: 'flex', flexDirection: 'column', gap: 12 }}>
          {form}
          {list}
        </div>
      </>
    );
  }
  return (
    <div className="f-col">
      <div className="f-head">
        <b>Search</b>
        <span className="st">Your space and your projects, archived too</span>
      </div>
      <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
        <div className="page" style={{ padding: '24px', gap: 16 }}>
          {form}
          {list}
        </div>
      </div>
    </div>
  );
}

/** The archived projects: read-only, never deleted. */
export function ArchivedPage() {
  const phone = useIsPhone();
  const projects = useProjects();
  const { archived } = splitArchived(projects.data);
  const body = (
    <>
      {archived.map((p) => (
        <Link
          key={p.id}
          to="/projects/$id/$tab"
          params={{ id: p.id, tab: 'threads' }}
          search={{}}
          className={phone ? 'c-row' : 'f-row'}
          style={phone ? undefined : { margin: 0 }}
        >
          <span className="f-av" style={{ width: 26, height: 26, borderRadius: 6, fontSize: 12 }}>
            {letter(p.name)}
          </span>
          <span className="tx">
            <span className="t">{p.name}</span>
            <span className="d">Archived · read-only</span>
          </span>
          <span className="w">{ago(p.archived)}</span>
        </Link>
      ))}
      {projects.data && archived.length === 0 && <Empty title="No archived projects" />}
    </>
  );
  if (phone) {
    return (
      <>
        <PhoneTop title="Archived" />
        <div className="scroll" style={{ padding: '0 16px 16px' }}>
          {body}
        </div>
      </>
    );
  }
  return (
    <div className="f-col">
      <div className="f-head">
        <b>Archived</b>
        <span className="st">Read-only. Search still finds them.</span>
      </div>
      <div className="scroll" style={{ padding: '8px 0' }}>
        {body}
      </div>
    </div>
  );
}
