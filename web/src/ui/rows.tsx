import { Link } from '@tanstack/react-router';
import type { Project, Thread } from '../api/client';
import { ago } from '../lib/format';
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
  switch (t.state) {
    case 'running':
      return { tone: 'info', text: `${worker} · ${where}` };
    case 'needs_you':
      return { tone: 'warn', text: `${worker} asks you · ${where}` };
    case 'failed':
      return { tone: 'danger', text: `Failed · ${worker} · ${where}` };
    default:
      if (t.prs?.length) return { text: `${worker} opened ${prsText(t.prs)} · ${where}` };
      // Its project started it: a schedule or a trigger.
      if (!t.created_by) return { text: `${worker} · ${where}` };
      return { text: `${t.created_by === meId ? 'You' : 'Someone'} and ${worker} · ${where}` };
  }
}

export function ThreadRow({ t, projects, phone }: { t: Thread; projects: Project[] | undefined; phone?: boolean }) {
  const { me } = useCtx();
  const where = useWhere()(t, projects);
  const line = threadLine(t, where, me.person.id);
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
