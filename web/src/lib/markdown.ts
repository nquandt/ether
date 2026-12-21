/**
 * A small Markdown reader for messages in a thread: the parts that models
 * write (paragraphs, headings, lists, task lists, code, tables, quotes,
 * rules, and inline code, bold, italic, strike and links). It returns a tree
 * that the view turns into React elements, never HTML, so a message cannot
 * inject markup.
 */

export type Inline =
  | { t: 'text'; v: string }
  | { t: 'code'; v: string }
  | { t: 'strong' | 'em' | 'del'; c: Inline[] }
  | { t: 'link'; href: string; c: Inline[] }
  | { t: 'br' };

export type Item = { task: boolean | null; blocks: Block[] };

export type Align = 'left' | 'center' | 'right' | null;

export type Block =
  | { t: 'p'; c: Inline[] }
  | { t: 'h'; level: number; c: Inline[] }
  | { t: 'code'; lang: string; v: string }
  | { t: 'list'; ordered: boolean; start: number; items: Item[] }
  | { t: 'quote'; blocks: Block[] }
  | { t: 'table'; align: Align[]; head: Inline[][]; rows: Inline[][][] }
  | { t: 'hr' };

const fence = /^ {0,3}(`{3,}|~{3,})\s*([^`\s]*)[^`]*$/;
const heading = /^ {0,3}(#{1,6})(?:\s+(.*?))?\s*#*\s*$/;
const rule = /^ {0,3}([-*_])(?:\s*\1){2,}\s*$/;
const bullet = /^( {0,3})([-*+]|\d{1,9}[.)])(\s+|$)(.*)$/;
const quote = /^ {0,3}> ?(.*)$/;
const tableSep = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

function blank(line: string): boolean {
  return line.trim() === '';
}

/** The width of the leading spaces, with a tab as four. */
function indent(line: string): number {
  let n = 0;
  for (const ch of line) {
    if (ch === ' ') n++;
    else if (ch === '\t') n += 4 - (n % 4);
    else break;
  }
  return n;
}

/** Removes up to `n` columns of leading spaces. */
function dedent(line: string, n: number): string {
  let i = 0;
  let col = 0;
  while (i < line.length && col < n) {
    const ch = line[i];
    if (ch === ' ') col++;
    else if (ch === '\t') col += 4 - (col % 4);
    else break;
    i++;
  }
  return line.slice(i);
}

function splitRow(line: string): string[] {
  let s = line.trim();
  if (s.startsWith('|')) s = s.slice(1);
  if (s.endsWith('|') && !s.endsWith('\\|')) s = s.slice(0, -1);
  const cells: string[] = [];
  let cur = '';
  let code = false;
  for (let i = 0; i < s.length; i++) {
    const ch = s[i];
    if (ch === '\\' && s[i + 1] === '|') {
      cur += '|';
      i++;
    } else if (ch === '`') {
      code = !code;
      cur += ch;
    } else if (ch === '|' && !code) {
      cells.push(cur.trim());
      cur = '';
    } else cur += ch;
  }
  cells.push(cur.trim());
  return cells;
}

/** Starts a new block, so a paragraph ends before it. */
function interrupts(line: string): boolean {
  return fence.test(line) || heading.test(line) || rule.test(line) || quote.test(line) || /^ {0,3}([-*+]|1[.)])\s+\S/.test(line);
}

export function parseMarkdown(src: string): Block[] {
  return blocks(src.replace(/\r\n?/g, '\n').split('\n'));
}

function blocks(lines: string[]): Block[] {
  const out: Block[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i] ?? '';
    if (blank(line)) {
      i++;
      continue;
    }
    const f = fence.exec(line);
    if (f) {
      const mark = f[1] ?? '```';
      const pad = indent(line);
      const body: string[] = [];
      i++;
      while (i < lines.length) {
        const l = lines[i] ?? '';
        const close = new RegExp(`^ {0,3}${mark[0] === '`' ? '`' : '~'}{${mark.length},}\\s*$`);
        if (close.test(l)) {
          i++;
          break;
        }
        body.push(dedent(l, pad));
        i++;
      }
      out.push({ t: 'code', lang: f[2] ?? '', v: body.join('\n') });
      continue;
    }
    if (indent(line) >= 4) {
      const body: string[] = [];
      while (i < lines.length && (indent(lines[i] ?? '') >= 4 || blank(lines[i] ?? ''))) {
        body.push(dedent(lines[i] ?? '', 4));
        i++;
      }
      while (body.length && blank(body[body.length - 1] ?? '')) body.pop();
      out.push({ t: 'code', lang: '', v: body.join('\n') });
      continue;
    }
    const h = heading.exec(line);
    if (h) {
      out.push({ t: 'h', level: (h[1] ?? '#').length, c: inline(h[2] ?? '') });
      i++;
      continue;
    }
    if (rule.test(line)) {
      out.push({ t: 'hr' });
      i++;
      continue;
    }
    if (quote.test(line)) {
      const body: string[] = [];
      while (i < lines.length) {
        const l = lines[i] ?? '';
        const m = quote.exec(l);
        if (m) body.push(m[1] ?? '');
        else if (!blank(l) && body.length && !interrupts(l)) body.push(l);
        else break;
        i++;
      }
      out.push({ t: 'quote', blocks: blocks(body) });
      continue;
    }
    if (bullet.test(line)) {
      i = list(lines, i, out);
      continue;
    }
    const next = lines[i + 1] ?? '';
    if (line.includes('|') && tableSep.test(next) && next.includes('-')) {
      const head = splitRow(line);
      const align: Align[] = splitRow(next).map((c) =>
        c.startsWith(':') && c.endsWith(':') ? 'center' : c.endsWith(':') ? 'right' : c.startsWith(':') ? 'left' : null,
      );
      i += 2;
      const rows: Inline[][][] = [];
      while (i < lines.length && !blank(lines[i] ?? '') && (lines[i] ?? '').includes('|')) {
        const cells = splitRow(lines[i] ?? '');
        rows.push(head.map((_, k) => inline(cells[k] ?? '')));
        i++;
      }
      out.push({ t: 'table', align: head.map((_, k) => align[k] ?? null), head: head.map((c) => inline(c)), rows });
      continue;
    }
    const para: string[] = [];
    while (i < lines.length) {
      const l = lines[i] ?? '';
      if (blank(l) || (para.length > 0 && interrupts(l))) break;
      para.push(l);
      i++;
    }
    out.push({ t: 'p', c: inline(para.map((l) => l.replace(/^\s+/, '')).join('\n')) });
  }
  return out;
}

/** Reads one list from line `i`; returns the line after it. */
function list(lines: string[], start: number, out: Block[]): number {
  const first = bullet.exec(lines[start] ?? '');
  if (!first) return start + 1;
  const ordered = /\d/.test(first[2] ?? '');
  const kind = ordered ? (first[2] ?? '.').slice(-1) : first[2];
  const items: Item[] = [];
  let i = start;
  while (i < lines.length) {
    const m = bullet.exec(lines[i] ?? '');
    if (!m) break;
    const mark = m[2] ?? '';
    if (ordered ? !/\d/.test(mark) || mark.slice(-1) !== kind : mark !== kind) break;
    // The content column: the marker's indent, the marker and its spaces.
    const spaces = (m[3] ?? ' ').length;
    const col = (m[1] ?? '').length + mark.length + (spaces > 4 || spaces === 0 ? 1 : spaces);
    const body: string[] = [m[4] ?? ''];
    i++;
    let gap = false;
    while (i < lines.length) {
      const l = lines[i] ?? '';
      if (blank(l)) {
        body.push('');
        gap = true;
        i++;
        continue;
      }
      if (indent(l) >= col) {
        body.push(dedent(l, col));
        gap = false;
        i++;
        continue;
      }
      // A lazy line continues the item's paragraph.
      if (!gap && !interrupts(l) && !bullet.test(l)) {
        body.push(l.trim());
        i++;
        continue;
      }
      break;
    }
    while (body.length && blank(body[body.length - 1] ?? '')) body.pop();
    let task: boolean | null = null;
    const tm = /^\[([ xX])\](?:\s+|$)/.exec(body[0] ?? '');
    if (tm) {
      task = tm[1] !== ' ';
      body[0] = (body[0] ?? '').slice(tm[0].length);
    }
    items.push({ task, blocks: blocks(body) });
    // A blank line, then something that is not the next item, ends the list.
    if (i < lines.length && blank(lines[i - 1] ?? '') && !bullet.test(lines[i] ?? '')) break;
  }
  out.push({ t: 'list', ordered, start: ordered ? Number.parseInt(first[2] ?? '1', 10) : 1, items });
  return i;
}

const safeHref = /^(https?:|mailto:)/i;

/** Reads the inline parts of a paragraph, a heading or a table cell. */
export function inline(src: string): Inline[] {
  const out: Inline[] = [];
  let text = '';
  const flush = () => {
    if (text) out.push({ t: 'text', v: text });
    text = '';
  };
  let i = 0;
  while (i < src.length) {
    const ch = src[i] ?? '';
    const rest = src.slice(i);
    if (ch === '\\' && i + 1 < src.length && /[\\`*_{}[\]()#+\-.!|~>]/.test(src[i + 1] ?? '')) {
      text += src[i + 1];
      i += 2;
      continue;
    }
    if (ch === '\n') {
      // Two spaces or a backslash before a line end is a hard break; else a space.
      if (/ {2,}$/.test(text)) {
        text = text.replace(/ +$/, '');
        flush();
        out.push({ t: 'br' });
      } else text = text.replace(/ +$/, '') + ' ';
      i++;
      continue;
    }
    if (ch === '`') {
      const ticks = /^`+/.exec(rest)?.[0] ?? '`';
      const end = src.indexOf(ticks, i + ticks.length);
      if (end > 0) {
        flush();
        let v = src.slice(i + ticks.length, end).replace(/\n/g, ' ');
        if (v.length > 2 && v.startsWith(' ') && v.endsWith(' ')) v = v.slice(1, -1);
        out.push({ t: 'code', v });
        i = end + ticks.length;
        continue;
      }
      text += ticks;
      i += ticks.length;
      continue;
    }
    if (ch === '[') {
      const m = /^\[([^\]]*)\]\(\s*<?([^\s)>]*)>?(?:\s+"[^"]*")?\s*\)/.exec(rest);
      if (m) {
        flush();
        const href = m[2] ?? '';
        const kids = inline(m[1] ?? '');
        if (safeHref.test(href)) out.push({ t: 'link', href, c: kids.length ? kids : [{ t: 'text', v: href }] });
        else out.push(...kids);
        i += m[0].length;
        continue;
      }
    }
    if (ch === '<') {
      const m = /^<(https?:\/\/[^\s>]+)>/.exec(rest);
      if (m) {
        flush();
        out.push({ t: 'link', href: m[1] ?? '', c: [{ t: 'text', v: m[1] ?? '' }] });
        i += m[0].length;
        continue;
      }
    }
    if (ch === 'h' && /^https?:\/\//.test(rest) && !/\w$/.test(text)) {
      const m = /^https?:\/\/[^\s<]+[^\s<.,:;!?"')\]]/.exec(rest);
      if (m) {
        flush();
        out.push({ t: 'link', href: m[0], c: [{ t: 'text', v: m[0] }] });
        i += m[0].length;
        continue;
      }
    }
    if (ch === '*' || ch === '_' || ch === '~') {
      const run = new RegExp(`^\\${ch}+`).exec(rest)?.[0] ?? ch;
      const n = Math.min(run.length, ch === '~' ? 2 : 3);
      // An underscore inside a word (snake_case) is text.
      const prev = src[i - 1] ?? ' ';
      const after = src[i + run.length] ?? ' ';
      if (!(ch === '_' && /\w/.test(prev)) && after.trim() !== '' && !(ch === '~' && n < 2)) {
        const mark = ch.repeat(n);
        const end = closing(src, i + n, mark);
        if (end > 0) {
          flush();
          const inner = inline(src.slice(i + n, end));
          if (ch === '~') out.push({ t: 'del', c: inner });
          else if (n === 3) out.push({ t: 'strong', c: [{ t: 'em', c: inner }] });
          else out.push({ t: n === 2 ? 'strong' : 'em', c: inner });
          i = end + n;
          continue;
        }
      }
      text += run;
      i += run.length;
      continue;
    }
    text += ch;
    i++;
  }
  flush();
  return out;
}

/** The index of the closing mark of an emphasis, or -1. */
function closing(src: string, from: number, mark: string): number {
  let i = from;
  while (i < src.length) {
    const ch = src[i];
    if (ch === '\\') {
      i += 2;
      continue;
    }
    if (ch === '`') {
      const ticks = /^`+/.exec(src.slice(i))?.[0] ?? '`';
      const end = src.indexOf(ticks, i + ticks.length);
      i = end > 0 ? end + ticks.length : i + ticks.length;
      continue;
    }
    if (src.startsWith(mark, i) && src[i - 1]?.trim() && src[i + mark.length] !== mark[0]) {
      if (mark[0] === '_' && /\w/.test(src[i + mark.length] ?? '')) {
        i++;
        continue;
      }
      return i;
    }
    if (src.startsWith(mark, i) && src[i + mark.length] === mark[0]) {
      // A longer run: skip it whole.
      while (src[i] === mark[0]) i++;
      continue;
    }
    i++;
  }
  return -1;
}

/** The plain text of inline parts (for titles and tests). */
export function plainText(c: Inline[]): string {
  return c.map((x) => (x.t === 'text' || x.t === 'code' ? x.v : x.t === 'br' ? '\n' : plainText(x.c))).join('');
}
