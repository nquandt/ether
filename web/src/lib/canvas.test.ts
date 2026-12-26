import { describe, expect, it } from 'vitest';
import type { Message, ThreadFile } from '../api/client';
import {
  boardFiles,
  boardOf,
  boundsOf,
  fit,
  keepIn,
  liveBoards,
  MAX_BOARDS,
  MAX_ZOOM,
  namedCanvas,
  parseCanvas,
  resized,
  roomAbove,
  shelfOf,
  shownName,
  wheelPixels,
  wheelZoom,
  zoomAt,
  type Board,
} from './canvas';
import { feedOf } from './feed';
import { newestFiles, savedText, versionsOf } from './files';

const SOURCE = {
  v: 3,
  title: 'Two boards',
  launch: { view: 'canvas' },
  pages: [],
  boards: {
    'Act.dc.html': { x: 0, y: 1180, w: 880, h: 640, title: '1 · Do an action' },
    'Main.dc.html': { x: 0, y: 0, w: 1280, h: 820, title: 'Pipeline' },
  },
  order: ['Main.dc.html', 'Act.dc.html'],
  notes: { scen: { x: 0, y: 900, text: 'The scenarios', kind: 'title1', maxW: 4720 } },
  designSystems: [],
};
const parse = (v: unknown) => parseCanvas(JSON.stringify(v));

const file = (o: Partial<ThreadFile>): ThreadFile =>
  ({ id: 'f1', thread: 't1', name: 'Main.dc.html', version: 1, kind: 'html', size: 9, created: 1, ...o }) as ThreadFile;

describe('parseCanvas', () => {
  it('reads boards in the order of the canvas, and notes', () => {
    const c = parse(SOURCE)!;
    expect(c.title).toBe('Two boards');
    expect(c.boards.map((b) => b.title)).toEqual(['Pipeline', '1 · Do an action']);
    expect(c.boards[1]).toMatchObject({ x: 0, y: 1180, w: 880, h: 640 });
    expect(c.notes).toEqual([{ id: 'scen', x: 0, y: 900, text: 'The scenarios', size: 96, maxW: 4720 }]);
    expect(c.more).toBe(false);
  });

  it('is null for what is not a canvas', () => {
    expect(parseCanvas('{')).toBeNull();
    for (const v of [null, [], 'x', {}, { boards: [] }, { boards: {} }, { boards: { a: { x: 0 } } }]) expect(parse(v)).toBeNull();
  });

  it('leaves out boards and notes with values that cannot be', () => {
    const ok = { x: 0, y: 0, w: 10, h: 10 };
    const c = parse({
      boards: { ok, wide: { ...ok, w: 1e9 }, flat: { ...ok, h: 0 }, far: { ...ok, x: 1e12 }, text: { ...ok, y: '0' }, none: null, list: [] },
      order: ['ok', 'ok', 'gone', 5],
      notes: { a: { x: 0, y: 0, text: '' }, b: { x: 0, y: null, text: 'x' }, c: 'x', d: { x: 1, y: 2, text: 'x', kind: 'constructor', maxW: -1 } },
    })!;
    expect(c.boards).toEqual([{ ...ok, name: 'ok', title: 'ok' }]);
    expect(c.notes).toEqual([{ id: 'd', x: 1, y: 2, text: 'x', size: 24, maxW: null }]);
  });

  it('takes the names of object parts as plain names', () => {
    const c = parseCanvas('{"boards":{"__proto__":{"x":0,"y":0,"w":10,"h":10},"constructor":{"x":0,"y":0,"w":10,"h":10}}}')!;
    expect(c.boards.map((b) => b.name)).toEqual(['__proto__', 'constructor']);
    expect(parseCanvas('{"__proto__":{"boards":{"a":{"x":0,"y":0,"w":1,"h":1}}}}')).toBeNull();
  });

  it('has a limit, and says when there is more', () => {
    const boards = Object.fromEntries(Array.from({ length: MAX_BOARDS + 5 }, (_, i) => [`b${i}`, { x: i, y: 0, w: 1, h: 1 }]));
    const c = parse({ boards })!;
    expect(c.boards).toHaveLength(MAX_BOARDS);
    expect(c.more).toBe(true);
  });

  it('knows the file by its name', () => {
    expect(namedCanvas(file({ name: 'canvas.json', kind: 'json' }))).toBe(true);
    expect(namedCanvas(file({ name: 'design/canvas.json', kind: 'json' }))).toBe(true);
    expect(namedCanvas(file({ name: 'my-canvas.json', kind: 'json' }))).toBe(false);
    expect(namedCanvas(file({ name: 'canvas.json', kind: 'text' }))).toBe(false);
  });
});

describe('the files of the boards', () => {
  const board = (name: string): Board => ({ name, title: name, x: 0, y: 0, w: 1, h: 1 });
  const canvas = (version: number, created: number) => file({ id: `c${version}`, name: 'canvas.json', kind: 'json', version, created });
  const ids = (boards: string[], files: ThreadFile[], of: ThreadFile) =>
    boards.map((b) => boardFiles(boards.map(board), [...files, of], of).get(b)?.id);

  it('are found by the whole name, then by the last part', () => {
    const files = [file({ id: 'm' }), file({ id: 'a', name: 'Act.dc.html' })];
    expect(ids(['Main.dc.html', 'boards/Act.dc.html', 'Gone.dc.html'], files, canvas(1, 1))).toEqual(['m', 'a', undefined]);
  });

  it('are none when two boards or two files share the last part', () => {
    expect(ids(['a/Main.dc.html', 'b/Main.dc.html'], [file({})], canvas(1, 1))).toEqual([undefined, undefined]);
    const two = [file({ id: 'x', name: 'a/Main.dc.html' }), file({ id: 'y', name: 'b/Main.dc.html' })];
    expect(ids(['c/Main.dc.html'], two, canvas(1, 1))).toEqual([undefined]);
    expect(ids(['b/Main.dc.html'], two, canvas(1, 1))).toEqual(['y']);
  });

  it('are found after the node changed characters in the name', () => {
    expect(ids(['ui/What: now?.html'], [file({ name: 'What now .html' })], canvas(1, 1))).toEqual(['f1']);
  });

  it('are the newest for the newest canvas, also when they came later', () => {
    const files = [file({ id: 'v1', created: 5 }), file({ id: 'v2', version: 2, created: 50 })];
    expect(ids(['Main.dc.html'], files, canvas(1, 10))).toEqual(['v2']);
  });

  it('are the ones of its time for an older canvas', () => {
    const files = [file({ id: 'v1', created: 11 }), file({ id: 'v2', version: 2, created: 50 }), canvas(2, 40)];
    expect(ids(['Main.dc.html'], files, canvas(1, 10))).toEqual(['v1']);
    // None was there yet: the oldest is the nearest.
    const later = [file({ id: 'v2', version: 2, created: 60 }), file({ id: 'v3', version: 3, created: 70 }), canvas(2, 40)];
    expect(ids(['Main.dc.html'], later, canvas(1, 10))).toEqual(['v2']);
  });
});

describe('the view', () => {
  const size = { w: 1000, h: 500 };

  it('shows all at the start, in the middle', () => {
    const c = parse(SOURCE)!;
    const r = boundsOf(c);
    expect(r).toEqual({ x: 0, y: 0, w: 1280, h: 1820 });
    const v = fit(r, size);
    expect(v.z).toBeCloseTo((500 - 64) / 1820, 6);
    expect(v.y).toBeCloseTo(32, 6);
    expect(v.x).toBeCloseTo((1000 - 1280 * v.z) / 2, 6);
    // A small canvas does not get larger than it is.
    expect(fit({ x: 10, y: 10, w: 100, h: 100 }, size)).toEqual({ z: 1, x: 440, y: 190 });
    // No size yet: still a number.
    expect(fit(r, { w: 0, h: 0 }).z).toBeGreaterThan(0);
  });

  it('counts a note that is outside of the boards', () => {
    const c = parse({ boards: { a: { x: 0, y: 0, w: 100, h: 100 } }, notes: { n: { x: 0, y: -200, text: 'Up' } } })!;
    expect(boundsOf(c)).toMatchObject({ y: -200, h: 300 });
  });

  it('zooms around the pointer, between its limits', () => {
    const at = { x: 300, y: 200 };
    const v = zoomAt({ x: 0, y: 0, z: 1 }, 2, at, 0.2);
    expect(v).toEqual({ x: -300, y: -200, z: 2 });
    expect(zoomAt(v, 100, at, 0.2).z).toBe(MAX_ZOOM);
    expect(zoomAt(v, 0.0001, at, 0.2).z).toBe(0.05);
    // A huge canvas can still be seen whole.
    expect(zoomAt(v, 0.0001, at, 0.01).z).toBe(0.01);
  });

  it('does not lose the canvas', () => {
    const r = { x: 0, y: 0, w: 1000, h: 1000 };
    expect(keepIn({ x: 10, y: 10, z: 1 }, r, size)).toEqual({ x: 10, y: 10, z: 1 });
    expect(keepIn({ x: 5000, y: 0, z: 1 }, r, size).x).toBe(920);
    expect(keepIn({ x: -5000, y: -5000, z: 1 }, r, size)).toEqual({ x: -920, y: -920, z: 1 });
  });

  it('keeps its middle when the panel gets another width', () => {
    expect(resized({ x: 10, y: 10, z: 1 }, size, { w: 800, h: 500 })).toEqual({ x: -90, y: 10, z: 1 });
  });

  it('reads the wheel of each browser', () => {
    expect(wheelPixels(3, 0, 500)).toBe(3);
    expect(wheelPixels(3, 1, 500)).toBe(48);
    expect(wheelPixels(1, 2, 500)).toBe(500);
    expect(wheelZoom(0)).toBe(1);
    expect(wheelZoom(-100)).toBeGreaterThan(1);
    expect(wheelZoom(1000)).toBe(wheelZoom(60));
  });
});

describe('roomAbove', () => {
  const board = (name: string, x: number, y: number): Board => ({ name, title: name, x, y, w: 100, h: 100 });

  it('is the space to the nearest board or note over a board', () => {
    const boards = [board('top', 0, 0), board('under', 0, 180), board('alone', 500, 180), board('over', 0, 250)];
    const notes = [{ id: 'n', x: 0, y: 130, text: 'one line', size: 16, maxW: null }];
    const room = roomAbove({ boards, notes });
    expect(room.get('top')).toBe(Infinity);
    expect(room.get('under')).toBe(30);
    expect(room.get('alone')).toBe(Infinity);
    expect(room.get('over')).toBe(0);
  });
});

describe('liveBoards', () => {
  const boards: Board[] = Array.from({ length: 10 }, (_, i) => ({ name: `b${i}`, title: '', x: i * 1000, y: 0, w: 900, h: 500 }));
  const size = { w: 1000, h: 500 };

  it('loads what is in the window and just around it', () => {
    expect([...liveBoards(boards, { x: 0, y: 0, z: 1 }, size, new Set())]).toEqual(['b0', 'b1']);
  });

  it('keeps the earlier ones while there is room, and never has more than the cap', () => {
    const first = liveBoards(boards, { x: 0, y: 0, z: 1 }, size, new Set());
    const next = liveBoards(boards, { x: -5000, y: 0, z: 1 }, size, first);
    expect([...next].sort()).toEqual(['b0', 'b1', 'b4', 'b5', 'b6']);
    const all = liveBoards(boards, { x: 0, y: 0, z: 0.1 }, size, new Set(), 3);
    expect(all.size).toBe(3);
    // The nearest to the middle come first.
    expect(all.has('b4')).toBe(true);
    expect(all.has('b9')).toBe(false);
    expect(liveBoards(boards, { x: 0, y: 0, z: 1 }, size, all, 3).has('b0')).toBe(true);
  });
});

describe('the canvases of a thread', () => {
  const canvas = (title: string, ...names: string[]) => parse({ title, boards: Object.fromEntries(names.map((n) => [n, { x: 0, y: 0, w: 720, h: 700, title: n.startsWith('Act') ? 'The act board' : '' }])) })!;
  const save = (id: string, name: string, version: number, created: number) => file({ id, name, version, created, kind: name.endsWith('.json') ? 'json' : 'html' });
  // Two canvases with one file name, and a board name that both have.
  const files = [
    save('a', 'canvas.json', 1, 10),
    save('a-main', 'Main.dc.html', 1, 11),
    save('a-act', 'Act.dc.html', 1, 12),
    save('b', 'canvas.json', 2, 20),
    save('b-main', 'Main.dc.html', 2, 21),
    save('note', 'notes.html', 1, 22),
    save('a-act2', 'Act.dc.html', 2, 30),
  ];
  const read = new Map([
    ['a', canvas('Scenarios', 'Main.dc.html', 'Act.dc.html')],
    ['b', canvas('Query options', 'Main.dc.html')],
  ]);
  const shelf = shelfOf(files, read);
  const by = (id: string) => files.find((f) => f.id === id)!;
  const ids = (list: ThreadFile[]) => list.map((f) => f.id);

  it('are different files when their titles are', () => {
    expect(shownName(by('b'), shelf)).toBe('Query options');
    expect(shownName(by('a-act2'), shelf)).toBe('The act board');
    expect(shownName(by('note'), shelf)).toBe('notes.html');
    expect(ids(versionsOf(files, 'b', shelf))).toEqual(['b']);
    expect(savedText(files, by('b'), shelf)).toBe('Canvas · 1 board');
    expect(savedText(files, by('a'), shelf)).toBe('Canvas · 2 boards');
  });

  it('are versions of one file when the title is the same', () => {
    const same = shelfOf(files, new Map([...read, ['b', canvas('Scenarios', 'Main.dc.html')]]));
    expect(ids(versionsOf(files, 'a', same))).toEqual(['b', 'a']);
    expect(savedText(files, by('b'), same)).toBe('Canvas · 1 board · Version 2');
  });

  it('keep their own boards', () => {
    expect(shelf.of(by('a-main'))?.f.id).toBe('a');
    expect(shelf.of(by('b-main'))?.f.id).toBe('b');
    expect(ids(versionsOf(files, 'b-main', shelf))).toEqual(['b-main']);
    expect(boardFiles(read.get('a')!.boards, files, by('a'), read).get('Main.dc.html')?.id).toBe('a-main');
    // The other canvas has no such board: its time does not end there.
    expect(boardFiles(read.get('a')!.boards, files, by('a'), read).get('Act.dc.html')?.id).toBe('a-act2');
    expect(boardOf(by('a-act2'), shelf)).toMatchObject({ w: 720, h: 700 });
    expect(shelf.of(by('note'))).toBeUndefined();
  });

  it('stand for their boards in the outputs', () => {
    expect(ids(newestFiles(files, shelf).map((n) => n.file))).toEqual(['note', 'b', 'a']);
  });

  it('are one card for each message of a person', () => {
    const ask = (id: string, created: number) => ({ id, author: 'person', author_id: 'p', body: id, created }) as unknown as Message;
    const feed = feedOf([ask('one', 1), ask('two', 25)], [], null, files, shelf);
    expect(feed.map((i) => (i.type === 'file' ? i.f.id : i.key))).toEqual(['one', 'a', 'b', 'note', 'two', 'a']);
    expect(new Set(feed.map((i) => i.key)).size).toBe(feed.length);
  });

  it('find a board that came before its canvas', () => {
    const early = [save('m', 'Main.dc.html', 1, 5), save('c', 'canvas.json', 1, 6)];
    expect(shelfOf(early, new Map([['c', read.get('b')!]])).of(early[0]!)?.f.id).toBe('c');
  });
});
