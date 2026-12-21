import { describe, expect, it } from 'vitest';
import { answeredQuestions } from './answers';

const q = (created: number, text: string) => ({ kind: 'question', title: `Rook asks: ${text}`, created });
const m = (id: string, created: number, author = 'person') => ({ id, author, created });

describe('answeredQuestions', () => {
  it('pairs each question with the first person message after it', () => {
    const got = answeredQuestions([q(10, 'Keep the old route?'), q(30, 'Ship today?')], [
      m('a', 5),
      m('b', 12),
      m('c', 14),
      m('agent', 31, 'agent'),
      m('d', 35),
    ]);
    expect([...got]).toEqual([
      ['b', 'Keep the old route?'],
      ['d', 'Ship today?'],
    ]);
  });
  it('leaves an open question with no answer out', () => {
    expect(answeredQuestions([q(10, 'Keep?')], [m('a', 5)]).size).toBe(0);
  });
  it('ignores the other steps', () => {
    expect(answeredQuestions([{ kind: 'tool', title: 'read', created: 1 }], [m('a', 5)]).size).toBe(0);
  });
});
