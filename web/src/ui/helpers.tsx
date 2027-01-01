import type { ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import type { HelperInfo, ParentThread } from '../api/client';
import { helperLine, helperState } from '../lib/helpers';
import { useIsPhone } from '../lib/format';
import { Dot, Ticks } from './bits';
import { ChevRight } from './icons';

/** The subagents of a thread, one line each: title, state, time and cost. A line opens the whole session. */
export function HelperList({ space, helpers }: { space: string; helpers: HelperInfo[] }) {
  const phone = useIsPhone();
  if (helpers.length === 0) return null;
  return (
    <section className="box helpers" aria-label="Subagents">
      <div className="bt">Subagents</div>
      {helpers.map((h) => (
        <Link key={h.id} className={phone ? 'c-row' : 'list-row'} to="/threads/$space/$id" params={{ space, id: h.id }}>
          <Dot tone={helperState(h).tone} />
          <span className="tx">
            <span className="t">{h.title}</span>
            <span className="d">{helperLine(h)}</span>
          </span>
          <ChevRight />
        </Link>
      ))}
    </section>
  );
}

/** The thread that a subagent works for. */
export function ParentLink({ space, parent, children }: { space: string; parent: ParentThread; children?: ReactNode }) {
  return (
    <Link to="/threads/$space/$id" params={{ space, id: parent.id }}>
      {children ?? parent.title}
    </Link>
  );
}

/** In place of the composer, on the page of a subagent. */
export function HelperFoot({ space, parent }: { space: string; parent: ParentThread }) {
  return (
    <p className="sys-msg" style={{ textAlign: 'center', padding: '0 24px 18px' }}>
      This subagent works for <ParentLink space={space} parent={parent} />. Write there: only the agent of that thread talks with it.
    </p>
  );
}

/** The question of a subagent, on its own page: its agent answers it. */
export function HelperQuestion({ text }: { text: string }) {
  return (
    <div className="box">
      <div className="bt">Asks the agent that started it</div>
      <div className="bb">{text}</div>
    </div>
  );
}

/** Why a subagent failed. There is no retry here: the agent that started it hears of it and decides. */
export function HelperFailed({ title, why }: { title: string; why: string }) {
  return (
    <div className="box danger">
      <div className="bt">
        <Dot tone="danger" />
        {title}
      </div>
      <div className="bb">
        <Ticks text={why} />
      </div>
    </div>
  );
}
