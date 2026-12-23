import { useThreads } from '../api/hooks';
import { letter, useIsPhone } from '../lib/format';
import { spaceName, useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Empty } from '../ui/bits';
import { PERSONAL, StartComposer } from '../ui/Composer';
import { ThreadList } from '../ui/rows';

/** The person's own space: a project of their own, so it reads as the Threads tab of one. */
export function SpacePage() {
  const { me } = useCtx();
  const phone = useIsPhone();
  const threads = useThreads();
  const name = spaceName(me.person.name);
  const mine = (threads.data ?? []).filter((t) => !t.project);
  const body = (
    <div className="scroll" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center' }}>
      <div className="page" style={{ padding: phone ? '12px 16px' : '24px 24px', gap: 12 }}>
        <StartComposer project={PERSONAL} placeholder={`Start a thread in ${name}`} />
        <ThreadList threads={mine} here />
        {threads.data && mine.length === 0 && (
          <Empty title="No threads here yet">Threads you start outside a project stay here, private to you.</Empty>
        )}
      </div>
    </div>
  );
  if (phone) {
    return (
      <>
        <PhoneTop />
        <h1 className="c-title" style={{ padding: '4px 16px 2px' }}>
          {name}
        </h1>
        {body}
      </>
    );
  }
  return (
    <div className="f-col">
      <div className="f-head">
        <span className="f-proj p-chip">
          <span className="l">{letter(me.person.name)}</span>
          <b role="heading" aria-level={1}>
            {name}
          </b>
        </span>
        <span className="st">Private to you</span>
      </div>
      {body}
    </div>
  );
}
