/** The agent's steps in the feed of a thread: groups that fold, a row for each step, its output. */
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { cutOutput, groupOpen, lasted, shownRows, type Group, type Level, type Row } from '../lib/feed';
import { clock } from '../lib/format';
import { Check, ChevRight } from './icons';

/**
 * One group: its summary line, and under it the rows when it is open. Give
 * it a `key` with the level in it: a change of the level opens and closes
 * the groups anew, a click changes one group only.
 */
export function StepGroup({ g, level, space }: { g: Group; level: Level; space: string }) {
  const rows = shownRows(g, level);
  // Only model calls, which have no words here: the line says it all.
  const plain = rows.length === 0;
  const [open, setOpen] = useState(groupOpen(g, level));
  const shown = open && !plain;
  return (
    <div className={'stg' + (g.failed > 0 ? ' bad' : '')}>
      <button type="button" className="stg-h" aria-expanded={shown} disabled={plain} onClick={() => setOpen(!open)}>
        {g.type === 'setup' && g.failed === 0 && (
          <span className="mk">
            <Check />
          </span>
        )}
        {g.failed > 0 && <span className="mk">!</span>}
        <span className="l">{g.label}</span>
        {g.failed > 0 && <span className="f">{g.failed} failed</span>}
        {!plain && (
          <span className="ch">
            <ChevRight />
          </span>
        )}
      </button>
      {!shown && g.problem && (
        <p className="stg-p">
          <span className={g.problem.code ? 'mono' : undefined}>{g.problem.text}</span>
          {g.problem.hint && ` · ${g.problem.hint}`}
        </p>
      )}
      {shown && (
        <div className="stg-rows">
          {rows.map((r) => (
            <StepRow key={r.id} r={r} openAtFirst={level === 'verbose'} space={space} />
          ))}
        </div>
      )}
    </div>
  );
}

function StepRow({ r, openAtFirst, space }: { r: Row; openAtFirst: boolean; space: string }) {
  const [open, setOpen] = useState(openAtFirst);
  const has = r.detail != null || r.command != null;
  const took = r.took != null ? lasted(r.took) : null;
  if (r.thread) {
    return (
      <div className={'st-r' + (r.failed ? ' bad' : '')}>
        <Link className="st-h" to="/threads/$space/$id" params={{ space, id: r.thread }} title={r.text}>
          <span className="k">{r.tool}</span>
          <span className="x">{r.text}</span>
          {r.hint && <span className="h">{r.hint}</span>}
          <time>{clock(r.at)}</time>
          <span className="ch">
            <ChevRight />
          </span>
        </Link>
      </div>
    );
  }
  return (
    <div className={'st-r' + (r.failed ? ' bad' : '')}>
      <button type="button" className="st-h" aria-expanded={has ? open : undefined} disabled={!has} onClick={() => setOpen(!open)}>
        <span className="k">{r.tool}</span>
        <span className={'x' + (r.code ? ' mono' : '')} title={r.command ?? r.text}>
          {r.text || took}
        </span>
        {r.hint && <span className="h">{r.hint}</span>}
        <time>{clock(r.at)}</time>
        <span className="ch">{has && <ChevRight />}</span>
      </button>
      {has && open && <Output command={r.command} text={r.detail ?? ''} />}
    </div>
  );
}

/** The whole command of a step, and its output, cut to a screenful until the reader asks for the rest. */
export function Output({ command, text }: { command: string | null; text: string }) {
  const [all, setAll] = useState(false);
  const cut = cutOutput(text);
  return (
    <div className="st-o">
      {command && <pre className="cmd">{command.trim()}</pre>}
      {text && <pre>{all ? text.trimEnd() : cut.text}</pre>}
      {cut.more > 0 && (
        <button type="button" onClick={() => setAll(!all)}>
          {all ? 'Show less' : `Show ${cut.more} more lines`}
        </button>
      )}
    </div>
  );
}
