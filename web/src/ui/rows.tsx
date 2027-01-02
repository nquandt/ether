import { Fragment, useState } from 'react';
import { Link, useNavigate } from '@tanstack/react-router';
import { errorText, type ListedThread, type Project, type Thread } from '../api/client';
import { isActive, useArchive, usePeople } from '../api/hooks';
import { groupSubagents, threadKey } from '../lib/subagents';
import { threadGroups } from '../lib/work';
import { ago, useIsPhone } from '../lib/format';
import { localState, localText } from '../lib/local';
import { ciText, stepText, type Progress } from '../lib/progress';
import { prsText } from '../lib/repos';
import { isAgentTag } from '../lib/threadTags';
import { spaceName, useCtx } from '../shell/me';
import { AgentTagMark } from './AgentTagMark';
import { Dot } from './bits';
import { ArchiveIc, UnarchiveIc } from './icons';

export function useWhere() {
  const { me } = useCtx();
  return (t: Thread, projects: Project[] | undefined) => {
    if (!t.project) return spaceName(me.person.name);
    return projects?.find((p) => p.id === t.project)?.name ?? 'Project';
  };
}

/** What a thread does now, for its row. `by`: the name of the person who started it. */
export function threadLine(t: Thread & Progress, where: string, meId: string, by?: string): { tone?: 'info' | 'warn' | 'danger'; text: string } {
  const worker = t.worker || 'Assistant';
  const at = where && ` · ${where}`;
  if (t.imported) return { text: `Imported from ${t.imported.kind}${at}` };
  if (t.local) {
    const now = localState(t.local);
    return { tone: now === 'working' ? 'info' : now === 'asks' ? 'warn' : undefined, text: `${localText(t.local)}${at}` };
  }
  switch (t.state) {
    case 'running':
      return { tone: 'info', text: [`${worker}${at}`, stepText(t)].filter(Boolean).join(' · ') };
    case 'needs_you':
      return { tone: 'warn', text: t.question ? `${worker}${at} · ${t.question}` : `${worker} asks you${at}` };
    case 'failed':
      return { tone: 'danger', text: `Failed · ${worker}${at}` };
    default:
      if (ciText(t.prs)) return { tone: 'info', text: `${worker}${at} · ${ciText(t.prs)}` };
      if (t.prs?.length) return { text: `${worker} opened ${prsText(t.prs)}${at}` };
      // Its project started it: a schedule or a trigger.
      if (!t.created_by) return { text: `${worker}${at}` };
      return { text: `${t.created_by === meId ? 'You' : (by ?? 'Someone')} and ${worker}${at}` };
  }
}

/**
 * Archives a thread, or puts it back, from its row: a button next to the
 * link of the row, not in it. A thread that works has none.
 */
export function ArchiveButton({ t, size }: { t: Thread & { archived?: boolean }; size?: number }) {
  const act = useArchive();
  if (t.helper || isActive(t)) return null;
  const label = t.archived ? 'Unarchive' : 'Archive';
  return (
    <button
      type="button"
      className="arch"
      aria-label={`${label} ${t.title}`}
      title={act.error ? `Could not ${label.toLowerCase()} it: ${errorText(act.error)}` : label}
      disabled={act.blocked}
      onClick={() => act.mutate({ space: t.space, id: t.id, on: !t.archived })}
    >
      {t.archived ? <UnarchiveIc size={size} /> : <ArchiveIc size={size} />}
    </button>
  );
}

/** `here`: the page is the place of the thread, so the row does not name it. */
export function ThreadRow({ t, projects, phone, here, subagent = false, onTag }: { t: Thread & { archived?: boolean }; projects?: Project[]; phone?: boolean; here?: boolean; subagent?: boolean; onTag?: (tag: string) => void }) {
  const { me } = useCtx();
  const navigate = useNavigate();
  const where = useWhere()(t, projects);
  const people = usePeople();
  const by = people.data?.find((p) => p.id === t.created_by)?.name.split(' ')[0];
  const line = threadLine(t, here ? '' : where, me.person.id, by);
  return (
    <div className={'th-row' + (!subagent && !isActive(t) ? ' can' : '') + (subagent ? ' th-subagent' : '')}>
      <Link
        to="/threads/$space/$id"
        params={{ space: t.space, id: t.id }}
        className={phone ? 'c-row' : 'f-row'}
        style={phone ? undefined : { margin: 0 }}
      >
        <span className="tx">
          <span className="t">
            {t.title}
            {subagent && <span className="th-tag">Subagent</span>}
          </span>
          <span className="d" style={{ display: 'flex', alignItems: 'center', gap: 7 }}>
            {line.tone && <Dot tone={line.tone} />}
            <span className="cut">{line.text}</span>
          </span>
        </span>
        <span className="w">{ago(t.updated)}</span>
      </Link>
      {(t.tags ?? []).length > 0 && <div className="th-row-tags">{(t.tags ?? []).map((tag) => <span className="th-row-tag-item" key={tag}><button type="button" className="th-tag" onClick={() => onTag ? onTag(tag) : void navigate({ to: '/threads', search: { tag: [tag] } })}>{tag}</button>{isAgentTag(t.agent_tags ?? [], tag) && <AgentTagMark />}</span>)}</div>}
      <ArchiveButton t={t} />
    </div>
  );
}

/**
 * The threads of a page, the same on each page that lists them: Running, then
 * Recent, then a line that opens the archived ones. `max`: how many recent
 * ones show before "All threads".
 */
export function ThreadTagFilter({ tags, onChange }: { tags: string[]; onChange: (tags: string[]) => void }) {
  if (tags.length === 0) return null;
  return <div className="th-filter" aria-label="Thread tag filters">
    <span>Tags:</span>
    {tags.map((tag) => <button key={tag} type="button" className="th-tag" onClick={() => onChange(tags.filter((old) => old.toLocaleLowerCase() !== tag.toLocaleLowerCase()))} aria-label={`Remove tag filter ${tag}`}>{tag} ×</button>)}
    <button type="button" className="f-btn" onClick={() => onChange([])}>Clear</button>
  </div>;
}

export function ThreadList({ threads, projects, here, max, onTag }: { threads: ListedThread[]; projects?: Project[]; here?: boolean; max?: number; onTag?: (tag: string) => void }) {
  const phone = useIsPhone();
  const [all, setAll] = useState(false);
  const [old, setOld] = useState(false);
  const grouped = groupSubagents(threads);
  const { running, recent, archived } = threadGroups(grouped.roots);
  const cut = max != null && recent.length > max;
  const group = (label: string, rows: ListedThread[]) =>
    rows.length > 0 && (
      <>
        <p className={phone ? 'c-h' : 'f-h'} style={{ padding: phone ? '14px 0 4px' : '14px 16px 6px' }}>
          {label}
        </p>
        {rows.map((t) => (
          <Fragment key={threadKey(t)}>
            <ThreadRow t={t} projects={projects} phone={phone} here={here} onTag={onTag} />
            {(grouped.children.get(threadKey(t)) ?? []).map((child) => (
              <ThreadRow key={threadKey(child)} t={child} projects={projects} phone={phone} here={here} subagent onTag={onTag} />
            ))}
          </Fragment>
        ))}
      </>
    );
  return (
    <div className={phone ? 'c-flush' : undefined}>
      {group('Running', running)}
      {group('Recent', cut && !all ? recent.slice(0, max) : recent)}
      {cut && (
        <button type="button" className="f-more" onClick={() => setAll(!all)}>
          {all ? 'Fewer threads' : 'All threads'}
        </button>
      )}
      {archived.length > 0 && (
        <button type="button" className="f-more" aria-expanded={old} onClick={() => setOld(!old)}>
          {old ? 'Hide archived' : `Archived · ${archived.length}`}
        </button>
      )}
      {old && group('Archived', archived)}
    </div>
  );
}
