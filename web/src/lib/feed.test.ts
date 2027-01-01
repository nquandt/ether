import { describe, expect, it } from 'vitest';
import type { Message, Step, ThreadFile } from '../api/client';
import { cutOutput, feedOf, groupOpen, importedFeed, hintOf, lasted, nextLevel, olderStepsNoticeIndex, setupLabel, shownRows, stepsLabel, type FeedItem, type Group } from './feed';

let seq = 0;
const step = (kind: Step['kind'], title: string, at: number, detail: string | null = null): Step => ({
  id: `s-${at}`,
  run: 'r',
  seq: ++seq,
  kind,
  title,
  detail,
  node: 'n1',
  created: at,
});
const msg = (author: Message['author'], body: string, at: number, by = author === 'agent' ? 'rook' : 'sam'): Message =>
  ({ id: `m-${at}`, thread: 't', author, author_id: by, author_name: by, body, created: at }) as unknown as Message;
const run = (state: 'running' | 'done' | 'needs_input' = 'running') => ({ state, started: 1000 });

/** The feed in short: a message by its text, a group by its label. */
const short = (f: FeedItem[]) =>
  f.map((i) => (i.type === 'message' ? i.m.body : i.type === 'line' ? `(${i.text})` : i.type === 'start' ? `<${i.where}>` : i.type === 'file' ? `{${i.f.name} ${i.f.version}${i.newest ? ' newest' : ''}}` : `[${i.label}]`));
const groups = (f: FeedItem[]) => f.filter((i): i is Group => i.type === 'steps' || i.type === 'setup');

describe('feedOf', () => {
  it('puts the steps between the messages, the setup in its own group', () => {
    const f = feedOf(
      [msg('person', 'Fix it', 900), msg('agent', 'I look first.', 9001), msg('agent', 'Done.', 60_001)],
      [
        step('setup', 'Set up on n1', 2000),
        step('setup', 'Installed node', 5000),
        step('model', 'I look first.', 9000, 'I look first.'),
        step('tool', 'Read a.ts', 10_000, 'x'),
        step('model', 'Model call', 15_000),
        step('tool', 'Edited a.ts', 16_000),
        step('tool', 'Ran `npm test`', 30_000, '12 passed'),
        step('model', 'Done.', 60_000, 'Done.'),
      ],
      run('done'),
    );
    expect(short(f)).toEqual([
      'Fix it',
      '[Set up on n1 · 2 steps · 4s]',
      'I look first.',
      '[Changed 1 file · ran 1 command · read 1 file · thought 5s]',
      'Done.',
    ]);
    // The key of a group is its first step, so it stays while the group grows.
    expect(groups(f).map((g) => g.key)).toEqual(['s-2000', 's-10000']);
  });

  it('puts each version of a file where the run saved it', () => {
    const file = (name: string, version: number, created: number) => ({ id: `${name}-${version}`, name, version, created }) as unknown as ThreadFile;
    const f = feedOf(
      [msg('person', 'Make it', 900), msg('agent', 'Here it is.', 4000), msg('agent', 'Better now.', 9000)],
      [step('tool', 'Read a.ts', 2000), step('tool', 'Edited a.ts', 6000)],
      run('done'),
      [file('a.html', 1, 3000), file('b.png', 1, 7000), file('a.html', 2, 8000)],
    );
    expect(short(f)).toEqual([
      'Make it',
      '[Read 1 file]',
      '{a.html 1}',
      'Here it is.',
      '[Changed 1 file]',
      '{b.png 1 newest}',
      '{a.html 2 newest}',
      'Better now.',
    ]);
    // Files of a thread with no message and no step after them stay too.
    expect(short(feedOf([], [], null, [file('a.html', 1, 3000)]))).toEqual(['{a.html 1 newest}']);
  });

  it('says who writes once in a row', () => {
    const f = feedOf(
      [msg('person', 'Go', 900), msg('agent', 'One', 2000), msg('agent', 'Two', 4000), msg('person', 'Hm', 5000), msg('agent', 'Three', 6000)],
      [step('tool', 'Read a.ts', 3000)],
      run(),
    );
    expect(f.flatMap((i) => (i.type === 'message' ? [i.named] : []))).toEqual([true, true, false, true, true]);
  });

  it('uses the preceding step and setup location supplied by the server', () => {
    const f = feedOf(
      [],
      [step('model', 'Model call', 6000)],
      { ...run(), start: { at: 0, ready: 5000, steps: [] } },
      [],
      undefined,
      { previousStepCreated: 5000, setupLocation: 'Set up on the earlier node' },
    );
    expect(f[0]).toMatchObject({ type: 'start', where: 'Set up on the earlier node' });
    expect(groups(f)[0]?.rows[0]?.took).toBe(1000);
  });

  it('keeps a failed step in view and counts it', () => {
    const f = feedOf(
      [],
      [
        step('model', 'Read the file', 2000),
        step('error', 'Ran `npm test`', 3000, 'boom\n\nCommand exited with code 1'),
        step('tool', 'Edited a.ts', 4000),
      ],
      run(),
    );
    const [g] = groups(f);
    expect(g?.failed).toBe(1);
    expect(g?.problem).toMatchObject({ tool: 'Shell', text: 'npm test', code: true, hint: 'exit 1' });
  });

  it('keeps a failed install in the setup group', () => {
    const f = feedOf([], [step('setup', 'Set up', 2000), step('error', 'Could not install node', 3000, 'blocked'), step('tool', 'Read a', 4000)], run());
    expect(groups(f).map((g) => [g.type, g.rows.length, g.failed])).toEqual([
      ['setup', 2, 1],
      ['steps', 1, 0],
    ]);
  });

  it('leaves out what a message or a box says already', () => {
    const steps = [
      step('tool', 'Read a.ts', 2000),
      step('question', 'Rook asks: Keep it?', 3000),
      step('answer', 'You answered: Yes', 4001),
      step('steer', 'You steered the run', 6000, 'Also b.ts'),
      step('tool', 'Read b.ts', 7000),
    ];
    const f = feedOf([msg('person', 'Yes', 4000), msg('person', 'Also b.ts', 5000)], steps, run());
    expect(short(f)).toEqual(['[Read 1 file]', 'Yes', 'Also b.ts', '[Read 1 file]']);
    expect(f[1]).toMatchObject({ asked: 'Keep it?' });
    // The open question has its box at the end of the feed.
    expect(short(feedOf([], steps.slice(0, 2), run('needs_input')))).toEqual(['[Read 1 file]']);
  });

  it('leaves the end of a failed run to its box', () => {
    const steps = [step('tool', 'Read a.ts', 2000), step('error', 'Failed', 3000, 'No answer.')];
    expect(short(feedOf([], steps, { state: 'failed', started: 1000, error: 'No answer.' }))).toEqual(['[Read 1 file]']);
    expect(groups(feedOf([], steps, run()))[0]).toMatchObject({ label: 'Read 1 file', failed: 1, problem: { text: 'Failed', hint: null } });
  });

  it('shows the start of the sandbox in place of its steps', () => {
    const steps = [
      step('setup', 'Set up on n1', 2000),
      step('setup', 'Cloned o/r (4 s)', 3000),
      step('error', 'The setup command failed (exit 1) (2 s)', 4000, 'boom'),
      step('tool', 'Read a.ts', 5000),
    ];
    const start = {
      at: steps[0]!.seq,
      ready: 4000,
      steps: [{ what: 'command' as const, state: 'failed' as const, title: 'The setup command failed (exit 1)', started: 3000, ended: 4000 }],
    };
    const f = feedOf([msg('person', 'Fix it', 900)], steps, { ...run(), start });
    expect(short(f)).toEqual(['Fix it', '<Set up on n1>', '[Read 1 file]']);
    // Before the first step is there, the start is at the end.
    expect(short(feedOf([msg('person', 'Fix it', 900)], [], { ...run(), start }))).toEqual(['Fix it', '<null>']);
  });

  it('keeps the first try, and says each end of a failed run one time', () => {
    const steps = [
      step('setup', 'Set up on n1', 2000),
      step('tool', 'Read a.ts', 3000),
      step('error', 'Failed, retrying once', 4000, 'No memory.'),
      step('setup', 'Set up on n2', 5000),
      step('tool', 'Read b.ts', 6000),
      step('error', 'Failed', 7000, 'No memory.'),
    ];
    const start = { at: steps[3]!.seq, ready: 5500, steps: [] };
    const tries = [
      { node: 'n1', error: 'No memory.', step: 2, at: 4000 },
      { node: 'n2', error: 'No memory.', step: 2, at: 7000 },
    ];
    const f = feedOf([], steps, { state: 'failed', started: 1000, error: 'No memory.', start, tries });
    expect(short(f)).toEqual(['[Set up on n1 · 1 step · 1s]', '[Read 1 file]', '<Set up on n2>', '[Read 1 file]']);
    // While the second try works, the first error is in view.
    expect(groups(feedOf([], steps.slice(0, 5), { ...run(), start, tries: tries.slice(0, 1) }))[1]).toMatchObject({ failed: 1 });
  });

  it('says on a line of its own that another node continued', () => {
    const f = feedOf(
      [],
      [step('tool', 'Read a.ts', 2000), step('note', 'n1 went offline. n2 continues this run from step 5.', 3000), step('tool', 'Read b.ts', 4000)],
      run(),
    );
    expect(short(f)).toEqual(['[Read 1 file]', '(n1 went offline. n2 continues this run from step 5.)', '[Read 1 file]']);
  });

  it('hides no line while a run waits for its helpers: only a question to a person has a box', () => {
    const s = [step('question', 'Rook asks: Keep it?', 3000)];
    const lines = (r: Parameters<typeof feedOf>[2]) => feedOf([], s, r).length;
    expect(lines(run('needs_input'))).toBe(0);
    expect(lines({ ...run('needs_input'), waits_on: { helpers: ['a'] } })).toBe(1);
  });
  it('shows a question and an answer that no message holds', () => {
    const f = feedOf([], [step('question', 'Rook asks: Keep it?', 3000), step('answer', 'You answered: Yes', 4000)], run());
    expect(short(f)).toEqual(['(Rook asks: Keep it?)', '(You answered: Yes)']);
  });

  it('works with no run and with nothing', () => {
    expect(feedOf([], [], null)).toEqual([]);
    expect(short(feedOf([msg('person', 'Hi', 1)], [], undefined))).toEqual(['Hi']);
  });
});

describe('older-step notice placement', () => {
  it('places it after setup and before the first step', () => {
    const feed = feedOf([], [step('setup', 'Set up', 2000), step('tool', 'Read a', 3000)], run());
    expect(olderStepsNoticeIndex(feed)).toBe(1);
    expect(feed[0]?.type).toBe('setup');
    expect(feed[1]?.type).toBe('steps');
  });

  it('places it before the first step when there is no setup row', () => {
    const feed = feedOf([], [step('tool', 'Read a', 3000)], run());
    expect(olderStepsNoticeIndex(feed)).toBe(0);
    expect(feed[0]?.type).toBe('steps');
  });

  it('places it at the end when there is no visible step', () => {
    const feed = feedOf([], [step('setup', 'Set up', 2000)], run());
    expect(olderStepsNoticeIndex(feed)).toBe(feed.length);
  });
});

describe('rows', () => {
  const rows = (steps: Step[]) => groups(feedOf([], steps, run()))[0]?.rows ?? [];

  it('reads the tool from the title', () => {
    expect(
      rows([
        step('tool', 'Wrote a.ts', 1),
        step('tool', 'Searched TODO', 2),
        step('tool', 'Ran npm test', 3),
        step('tool', 'web_fetch', 4),
        step('push', 'Pushed rook/x', 5),
      ]).map((r) => [r.tool, r.text, r.code]),
    ).toEqual([
      ['Write', 'a.ts', true],
      ['Search', 'TODO', true],
      ['Shell', 'npm test', true],
      ['Tool', 'web_fetch', true],
      ['Git', 'Pushed rook/x', false],
    ]);
  });

  it('has the whole command for the open row', () => {
    const command = `cd app && ${'x'.repeat(200)}`;
    const s = { ...step('error', `Ran \`${command.slice(0, 80)}\``, 1, 'boom'), command };
    expect(rows([s])[0]).toMatchObject({ text: `${command.slice(0, 80)}…`, command, detail: 'boom' });
    expect(rows([step('tool', 'Ran `ls`', 1)])[0]?.command).toBeNull();
  });

  it('marks a command that the server cut', () => {
    expect(rows([step('tool', `Ran \`${'x'.repeat(80)}\``, 1)])[0]?.text).toBe(`${'x'.repeat(80)}…`);
    expect(rows([step('tool', `Ran \`${'x'.repeat(79)}\``, 1)])[0]?.text).toBe('x'.repeat(79));
  });

  it('counts a file once', () => {
    expect(stepsLabel(rows([step('tool', 'Edited a', 1), step('tool', 'Wrote a', 2), step('tool', 'Edited b', 3)]))).toBe('Changed 2 files');
  });

  it('says how many helpers started, apart from the other tools', () => {
    const s = [step('tool', 'Started a helper: Read the logs', 1), step('tool', 'Started a helper: Read the tests', 2), step('tool', 'Waited for 2 helpers', 3)];
    expect(stepsLabel(rows(s))).toBe('Started 2 subagents · used 1 other tool');
  });

  it('names a group of model calls only', () => {
    expect(stepsLabel(rows([step('model', 'Model call', 13_000)]))).toBe('Thought 12s');
  });
});

describe('levels', () => {
  const [setup, steps] = groups(
    feedOf([], [step('setup', 'Set up', 2000), step('tool', 'Read a', 3000), step('model', 'Model call', 4000)], run()),
  ) as [Group, Group];

  it('open the groups', () => {
    expect((['compact', 'detailed', 'verbose'] as const).map((l) => [groupOpen(setup, l), groupOpen(steps, l)])).toEqual([
      [false, false],
      [false, true],
      [true, true],
    ]);
  });

  it('list a wordless model call only in verbose', () => {
    expect(shownRows(steps, 'detailed').map((r) => r.tool)).toEqual(['Read']);
    expect(shownRows(steps, 'verbose').map((r) => r.tool)).toEqual(['Read', 'Thinking']);
  });

  it('go round', () => {
    expect([nextLevel('compact'), nextLevel('detailed'), nextLevel('verbose')]).toEqual(['detailed', 'verbose', 'compact']);
  });
});

describe('texts', () => {
  it('say how long', () => {
    expect([lasted(200), lasted(4000), lasted(125_000), lasted(120_000), lasted(3_780_000)]).toEqual(['1s', '4s', '2m 5s', '2m', '1h 3m']);
  });

  it('say what came out', () => {
    expect(hintOf('Tests  3 passed\nTests  1,204 passed (1204)', false)).toBe('1,204 passed');
    expect(hintOf('no such file', true)).toBe('Failed');
    expect(hintOf('ok', false)).toBeNull();
    expect(hintOf(null, false)).toBeNull();
  });

  it('name the setup when nothing worked', () => {
    expect(setupLabel([], 0)).toBe('Set up the sandbox · 0 steps');
  });

  it('cut a long output, but not for two lines', () => {
    const lines = (n: number) => Array.from({ length: n }, (_, i) => `${i}`).join('\n');
    expect(cutOutput(lines(5), 3)).toEqual({ text: lines(5), more: 0 });
    expect(cutOutput(`${lines(6)}\n`, 3)).toEqual({ text: lines(3), more: 3 });
  });
});

describe('importedFeed', () => {
  it('has the tool lines after their message, the files, and a line for each day', () => {
    const tools = [
      { title: 'Ran `ls src`', command: 'ls src\nls web', size: 2048 },
      { title: 'Started a helper: Read the docs', failed: true, thread: 'th_2' },
    ];
    const m = [msg('person', 'Look', 1), { ...msg('agent', '', 2, 'import'), tools }, msg('agent', 'Done', 20)] as Message[];
    const file = { id: 'f', name: 'a.html', version: 1, created: 5 } as unknown as ThreadFile;
    const f = importedFeed(m, [file], (ms) => (ms < 10 ? 'day 1' : 'day 2'));
    expect(short(f)).toEqual(['(day 1)', 'Look', '[Ran 1 command · started 1 subagent]', '{a.html 1 newest}', '(day 2)', 'Done']);
    const g = groups(f)[0];
    expect(g?.rows.map((r) => [r.tool, r.text, r.hint, r.thread ?? null])).toEqual([
      ['Shell', 'ls src', '2 KB', null],
      ['Subagent', 'Started a helper: Read the docs', 'Failed', 'th_2'],
    ]);
    expect(g?.failed).toBe(1);
  });

  it('has one group for calls with no word between them', () => {
    const run = (n: number) => ({ ...msg('agent', '', n, `a${n}`), tools: [{ title: `Ran \`c${n}\``, failed: n === 2 }] });
    const f = importedFeed([msg('person', 'Look', 1), run(2), run(3)] as Message[], [], () => 'day');
    expect(short(f)).toEqual(['(day)', 'Look', '[Ran 2 commands]']);
    expect(groups(f)[0]?.failed).toBe(1);
  });
});
