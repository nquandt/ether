/** The start of a run's sandbox in the feed of a thread: its steps live, then one line. */
import { useEffect, useState } from 'react';
import type { Start, StartStep } from '../api/client';
import type { Level } from '../lib/feed';
import { isStarting, startLine, startProblem, stepTime } from '../lib/start';
import { Check, ChevRight } from './icons';
import { Output } from './steps';

/** The time now; it goes on each second while `on`. */
function useNow(on: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!on) return;
    setNow(Date.now());
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, [on]);
  return now;
}

/** `where`: what the thread calls the place of the sandbox ("Set up on mini-1"). `runs`: its run works now. */
export function StartBlock({ start, where, level, runs }: { start: Start; where: string | null; level: Level; runs: boolean }) {
  const live = isStarting(start, runs);
  const now = useNow(live);
  const problem = startProblem(start);
  // Open while it starts, and when it did not get ready; a click wins.
  const [asked, setAsked] = useState<boolean | null>(null);
  const open = asked ?? (start.ready == null || level === 'verbose');
  const failed = start.steps.filter((s) => s.state === 'failed').length;
  return (
    <div className={'stg' + (failed > 0 ? ' bad' : '')}>
      <button type="button" className="stg-h" aria-expanded={open} onClick={() => setAsked(!open)}>
        {live ? (
          <span className="st-m live">
            <span className="f-live" />
          </span>
        ) : failed > 0 ? (
          <span className="mk">!</span>
        ) : (
          start.ready != null && (
            <span className="mk">
              <Check />
            </span>
          )
        )}
        <span className="l">{startLine(start, where, now, runs)}</span>
        {failed > 0 && start.ready != null && <span className="f">{failed} failed</span>}
        <span className="ch">
          <ChevRight />
        </span>
      </button>
      {!open && problem && <p className="stg-p">{problem.title}</p>}
      {open && (
        <ol className="stg-rows st-start">
          {start.steps.map((s, i) => (
            <StartRow key={`${start.at}-${i}`} s={s} now={now} openAtFirst={level === 'verbose'} />
          ))}
        </ol>
      )}
    </div>
  );
}

const WORD: Record<StartStep['state'], string> = { running: 'Running', done: 'Done', failed: 'Failed', stopped: 'Stopped' };

function StartRow({ s, now, openAtFirst }: { s: StartStep; now: number; openAtFirst: boolean }) {
  const [asked, setAsked] = useState<boolean | null>(null);
  const has = !!s.detail?.trim();
  // The output of a step that failed is what the reader wants to see.
  const open = has && (asked ?? (openAtFirst || s.state === 'failed'));
  return (
    <li className={'st-r' + (s.state === 'failed' ? ' bad' : '')}>
      <button type="button" className="st-h" aria-expanded={has ? open : undefined} disabled={!has} onClick={() => setAsked(!open)}>
        <span className={`st-m ${s.state}`} role="img" aria-label={WORD[s.state]} title={WORD[s.state]}>
          {s.state === 'running' ? <span className="f-live" /> : s.state === 'done' ? <Check /> : s.state === 'failed' ? '!' : '–'}
        </span>
        <span className="x" title={s.title}>
          {s.title}
        </span>
        <span className="tm">{stepTime(s, now)}</span>
        <span className="ch">{has && <ChevRight />}</span>
      </button>
      {open && <Output command={null} text={s.detail ?? ''} />}
    </li>
  );
}
