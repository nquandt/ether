import { Fragment, useMemo, type ReactNode } from 'react';
import { parseMarkdown, type Block, type Inline } from '../lib/markdown';

/** A message body read as Markdown, as React elements (never raw HTML). */
export function Markdown({ text }: { text: string }) {
  const tree = useMemo(() => parseMarkdown(text), [text]);
  return <div className="md">{tree.map(block)}</div>;
}

function block(b: Block, k: number): ReactNode {
  switch (b.t) {
    case 'p':
      return <p key={k}>{b.c.map(span)}</p>;
    case 'h': {
      const H = (`h${Math.min(b.level + 2, 6)}` as 'h3');
      return <H key={k}>{b.c.map(span)}</H>;
    }
    case 'code':
      return (
        <pre key={k} className="md-code" data-lang={b.lang || undefined}>
          <code>{b.v}</code>
        </pre>
      );
    case 'hr':
      return <hr key={k} />;
    case 'quote':
      return <blockquote key={k}>{b.blocks.map(block)}</blockquote>;
    case 'list': {
      const tasks = b.items.some((it) => it.task != null);
      const items = b.items.map((it, j) => (
        <li key={j} className={it.task != null ? 'task' : undefined}>
          {it.task != null && <input type="checkbox" checked={it.task} readOnly tabIndex={-1} aria-label={it.task ? 'Done' : 'Not done'} />}
          {/* A tight item is a single paragraph: show it inline. */}
          {it.blocks.length === 1 && it.blocks[0]?.t === 'p' ? (
            <span>{it.blocks[0].c.map(span)}</span>
          ) : (
            <div>{it.blocks.map(block)}</div>
          )}
        </li>
      ));
      const cls = tasks ? 'tasks' : undefined;
      return b.ordered ? (
        <ol key={k} start={b.start === 1 ? undefined : b.start} className={cls}>
          {items}
        </ol>
      ) : (
        <ul key={k} className={cls}>
          {items}
        </ul>
      );
    }
    case 'table':
      return (
        <div key={k} className="md-table">
          <table>
            <thead>
              <tr>
                {b.head.map((c, j) => (
                  <th key={j} style={b.align[j] ? { textAlign: b.align[j] ?? undefined } : undefined}>
                    {c.map(span)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {b.rows.map((r, j) => (
                <tr key={j}>
                  {r.map((c, n) => (
                    <td key={n} style={b.align[n] ? { textAlign: b.align[n] ?? undefined } : undefined}>
                      {c.map(span)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
  }
}

function span(s: Inline, k: number): ReactNode {
  switch (s.t) {
    case 'text':
      return <Fragment key={k}>{s.v}</Fragment>;
    case 'code':
      return <code key={k}>{s.v}</code>;
    case 'br':
      return <br key={k} />;
    case 'strong':
      return <strong key={k}>{s.c.map(span)}</strong>;
    case 'em':
      return <em key={k}>{s.c.map(span)}</em>;
    case 'del':
      return <del key={k}>{s.c.map(span)}</del>;
    case 'link':
      return (
        <a key={k} href={s.href} target="_blank" rel="noreferrer noopener">
          {s.c.map(span)}
        </a>
      );
  }
}
