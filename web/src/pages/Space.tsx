import { useThreads } from '../api/hooks';
import { useIsPhone } from '../lib/format';
import { spaceName, useCtx } from '../shell/me';
import { PhoneTop } from '../shell/Shell';
import { Empty } from '../ui/bits';
import { ThreadRow } from '../ui/rows';

/** The person's own space: their threads outside any project. */
export function SpacePage() {
  const { me } = useCtx();
  const phone = useIsPhone();
  const threads = useThreads();
  const mine = (threads.data ?? []).filter((t) => !t.project);
  const body = (
    <>
      {mine.map((t) => (
        <ThreadRow key={t.id} t={t} projects={undefined} phone={phone} />
      ))}
      {threads.data && mine.length === 0 && (
        <Empty title="No threads here yet">Threads you start outside a project stay here, private to you.</Empty>
      )}
    </>
  );
  if (phone) {
    return (
      <>
        <PhoneTop />
        <div className="scroll" style={{ padding: '0 16px 16px' }}>
          <h1 className="c-title" style={{ padding: '4px 0 12px' }}>
            {spaceName(me.person.name)}
          </h1>
          {body}
        </div>
      </>
    );
  }
  return (
    <div className="f-col">
      <div className="f-head">
        <b role="heading" aria-level={1}>{spaceName(me.person.name)}</b>
        <span className="st">Private to you</span>
      </div>
      <div className="scroll" style={{ padding: '8px 0' }}>
        {body}
      </div>
    </div>
  );
}
