import { Fragment } from 'react';
import { Link } from '@tanstack/react-router';
import type { Project, Thread } from '../api/client';
import { isActive } from '../api/hooks';
import { ago, useIsPhone } from '../lib/format';
import { prsText } from '../lib/repos';
import { spaceName, useCtx } from '../shell/me';
import { Dot } from './bits';

export function useWhere() {
  const { me } = useCtx();
  return (t: Thread, projects: Project[] | undefined) => {
    if (!t.project) return spaceName(me.person.name);
    return projects?.find((p) => p.id === t.project)?.name ?? 'Project';
  };
}

export function threadLine(t: Thread, where: string, meId: string): { tone?: 'info' | 'warn' | 'danger'; text: string } {
  const worker = t.worker || 'Assistant';
  const at = where && ` · ${where}`;
  switch (t.state) {
    case 'running':
      return { tone: 'info', text: `${worker}${at}` };
    case 'needs_you':
      return { tone: 'warn', text: `${worker} asks you${at}` };
    case 'failed':
      return { tone: 'danger', text: `Failed · ${worker}${at}` };
    default:
      if (t.prs?.length) return { text: `${worker} opened ${prsText(t.prs)}${at}` };
      // Its project started it: a schedule or a trigger.
      if (!t.created_by) return { text: `${worker}${at}` };
      return { text: `${t.created_by === meId ? 'You' : 'Someone'} and ${worker}${at}` };
  }
}

/** `here`: the page is the place of the thread, so the row does not name it. */
export function ThreadRow({ t, projects, phone, here }: { t: Thread; projects?: Project[]; phone?: boolean; here?: boolean }) {
  const { me } = useCtx();
  const where = useWhere()(t, projects);
  const line = threadLine(t, here ? '' : where, me.person.id);
  return (
    <Link
      to="/threads/$space/$id"
      params={{ space: t.space, id: t.id }}
      className={phone ? 'c-row' : 'f-row'}
      style={phone ? undefined : { margin: 0 }}
    >
      <span className="tx">
        <span className="t">{t.title}</span>
        <span className="d" style={{ display: 'flex', alignItems: 'center', gap: 7 }}>
          {line.tone && <Dot tone={line.tone} />}
          {line.text}
        </span>
      </span>
      <span className="w">{ago(t.updated)}</span>
    </Link>
  );
}

/** The threads of a page, the same on each page that lists them: Running, then Recent. */
export function ThreadList({ threads, projects, here }: { threads: Thread[]; projects?: Project[]; here?: boolean }) {
  const phone = useIsPhone();
  const groups = [
    { label: 'Running', rows: threads.filter(isActive) },
    { label: 'Recent', rows: threads.filter((t) => !isActive(t)) },
  ].filter((g) => g.rows.length > 0);
  return (
    <div className={phone ? 'c-flush' : undefined}>
      {groups.map((g) => (
        <Fragment key={g.label}>
          <p className={phone ? 'c-h' : 'f-h'} style={{ padding: phone ? '14px 0 4px' : '14px 16px 6px' }}>
            {g.label}
          </p>
          {g.rows.map((t) => (
            <ThreadRow key={t.id} t={t} projects={projects} phone={phone} here={here} />
          ))}
        </Fragment>
      ))}
    </div>
  );
}
