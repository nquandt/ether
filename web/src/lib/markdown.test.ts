import { describe, expect, it } from 'vitest';
import { inline, parseMarkdown, plainText, type Block } from './markdown';

const list = (b: Block | undefined) => {
  if (b?.t !== 'list') throw new Error(`not a list: ${b?.t}`);
  return b;
};

describe('markdown', () => {
  it('reads a task list as checkboxes, not raw "- [x]" text', () => {
    const [b] = parseMarkdown('- [x] Add the retry queue\n- [ ] Open a PR\n- plain item');
    const l = list(b);
    expect(l.items.map((i) => i.task)).toEqual([true, false, null]);
    const first = l.items[0]?.blocks[0];
    expect(first?.t === 'p' && plainText(first.c)).toBe('Add the retry queue');
  });

  it('reads an upper-case X and a task in an ordered list', () => {
    const l = list(parseMarkdown('1. [X] done\n2. [ ] todo')[0]);
    expect(l.ordered).toBe(true);
    expect(l.items.map((i) => i.task)).toEqual([true, false]);
  });

  it('nests lists by indent', () => {
    const l = list(parseMarkdown('- a\n  - b\n  - c\n- d')[0]);
    expect(l.items).toHaveLength(2);
    const inner = list(l.items[0]?.blocks[1]);
    expect(inner.items).toHaveLength(2);
  });

  it('keeps an ordered list start', () => {
    const l = list(parseMarkdown('3. three\n4. four')[0]);
    expect(l.start).toBe(3);
  });

  it('reads a fenced code block as is, with its language', () => {
    const [b] = parseMarkdown('```ts\nconst a = **1**;\n\n- not a list\n```\nafter');
    expect(b).toEqual({ t: 'code', lang: 'ts', v: 'const a = **1**;\n\n- not a list' });
  });

  it('reads an unclosed fence to the end', () => {
    const [b] = parseMarkdown('```\nline');
    expect(b).toEqual({ t: 'code', lang: '', v: 'line' });
  });

  it('reads a table with alignment and missing cells', () => {
    const [b] = parseMarkdown('| File | Lines |\n| :--- | ---: |\n| `a.ts` | 12 |\n| b.ts |');
    if (b?.t !== 'table') throw new Error('not a table');
    expect(b.align).toEqual(['left', 'right']);
    expect(b.rows).toHaveLength(2);
    expect(b.rows[1]?.[1]).toEqual([]);
    expect(b.rows[0]?.[0]).toEqual([{ t: 'code', v: 'a.ts' }]);
  });

  it('reads headings, a rule and a quote', () => {
    const tree = parseMarkdown('## Plan\n---\n> note\n> more');
    expect(tree.map((b) => b.t)).toEqual(['h', 'hr', 'quote']);
  });

  it('joins the lines of a paragraph', () => {
    const [b] = parseMarkdown('one\ntwo');
    expect(b?.t === 'p' && plainText(b.c)).toBe('one two');
  });

  it('starts a list right after a paragraph line', () => {
    const tree = parseMarkdown('Steps:\n- one\n- two');
    expect(tree.map((b) => b.t)).toEqual(['p', 'list']);
  });

  it('reads inline code, bold, italic and strike', () => {
    expect(inline('a `b*c*` **d** *e* ~~f~~')).toEqual([
      { t: 'text', v: 'a ' },
      { t: 'code', v: 'b*c*' },
      { t: 'text', v: ' ' },
      { t: 'strong', c: [{ t: 'text', v: 'd' }] },
      { t: 'text', v: ' ' },
      { t: 'em', c: [{ t: 'text', v: 'e' }] },
      { t: 'text', v: ' ' },
      { t: 'del', c: [{ t: 'text', v: 'f' }] },
    ]);
  });

  it('leaves snake_case and a lone star as text', () => {
    expect(plainText(inline('use my_var_name and 2 * 3'))).toBe('use my_var_name and 2 * 3');
    expect(inline('use my_var_name')).toEqual([{ t: 'text', v: 'use my_var_name' }]);
  });

  it('makes links only for http, https and mailto', () => {
    expect(inline('[PR](https://example.com/pr/1)')).toEqual([
      { t: 'link', href: 'https://example.com/pr/1', c: [{ t: 'text', v: 'PR' }] },
    ]);
    expect(inline('[x](javascript:alert(1))')).not.toContainEqual(expect.objectContaining({ t: 'link' }));
  });

  it('links a bare URL without the closing punctuation', () => {
    const out = inline('See https://example.com/a.');
    expect(out[1]).toEqual({ t: 'link', href: 'https://example.com/a', c: [{ t: 'text', v: 'https://example.com/a' }] });
    expect(out[2]).toEqual({ t: 'text', v: '.' });
  });

  it('keeps HTML as text', () => {
    expect(plainText(inline('<b>hi</b>'))).toBe('<b>hi</b>');
  });

  it('reads an escaped star as text', () => {
    expect(inline('\\*not em\\*')).toEqual([{ t: 'text', v: '*not em*' }]);
  });
});
