import { isOffline, type Computer, type StartNow } from '../api/client';
import type { PickOption } from './picker';

/** The place of an agent that Ether gives a sandbox. */
export const SANDBOX = '';

/**
 * Where the agent works: a sandbox, or a computer of the person. `picked` stays in the list when the computer went
 * out of it: the message must not go to a sandbox without a word.
 */
export function placeOptions(computers: Computer[], picked: string): PickOption[] {
  const gone = picked !== SANDBOX && !computers.some((c) => c.id === picked);
  return [
    { value: SANDBOX, label: 'Sandbox' },
    ...computers.map((c) => ({
      value: c.id,
      label: c.name,
      group: 'Your computers',
      disabled: !c.connected,
      hint: c.connected ? undefined : 'not connected',
    })),
    ...(gone ? [{ value: picked, label: 'Your computer', group: 'Your computers', disabled: true, hint: 'turned off' }] : []),
  ];
}

/** A longer hint takes the room of the name on a phone. */
const HINT = 32;

const nameOf = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;
const short = (path: string) => (path.length > HINT ? `…${path.slice(1 - HINT)}` : path);

type Folders = Pick<Computer, 'folders' | 'below'>;

/**
 * The folders of a computer: the ones that the person named by their last part, and the ones below a permitted folder
 * by their path from there. `picked` is in the list also when the person typed it.
 */
export function folderOptions({ folders, below = [] }: Folders, picked = ''): PickOption[] {
  const out: PickOption[] = folders.map((f) => ({ value: f, label: nameOf(f), hint: short(f) }));
  for (const { folder, found } of below) {
    for (const f of found) {
      if (!folders.includes(f)) out.push({ value: f, label: f.slice(folder.length).replace(/^[\\/]/, ''), group: `In ${short(folder)}` });
    }
  }
  if (picked && below.length > 0 && !out.some((o) => o.value === picked)) out.push({ value: picked, label: nameOf(picked), group: 'Typed', hint: short(picked) });
  return out;
}

/**
 * The folders that a typed text can mean: a full path as it is, else a path below each permitted folder. The computer
 * says no when it is not there, or not permitted.
 */
export function typedFolders({ folders, below = [] }: Folders, text: string): PickOption[] {
  if (below.length === 0) return [];
  const full = /^(~?[\\/]|[a-z]:[\\/])/i.test(text);
  const paths = full ? [text] : below.map(({ folder }) => `${folder}${folder.includes('\\') ? '\\' : '/'}${text}`);
  const known = [...folders, ...below.flatMap((b) => b.found)];
  return paths.filter((p) => !known.includes(p)).map((p) => ({ value: p, label: `Use ${short(p)}`, group: 'Typed' }));
}

/** Why no session can start there now. */
export function placeProblem(computers: Computer[], picked: string, folder: string): string | null {
  if (picked === SANDBOX) return null;
  const c = computers.find((x) => x.id === picked);
  if (!c) return 'That computer takes no starts from here now. Choose where the agent works.';
  if (!c.connected) return `${c.name} is not connected now.`;
  return folder ? null : `Choose a folder on ${c.name}.`;
}

/** Each second a look, for longer than the node waits for the computer. */
const LOOK_MS = 1000;
const MOST = 400;

/**
 * Asks for a session and waits for its thread. A look that gets no answer goes again: the start goes on without this
 * page.
 */
export async function startThere(
  ask: () => Promise<StartNow>,
  look: () => Promise<StartNow>,
  wait: () => Promise<unknown> = () => new Promise((r) => setTimeout(r, LOOK_MS)),
): Promise<string> {
  let now = await ask();
  for (let n = 0; n < MOST; n++) {
    if (now.stage === 'started' && now.thread) return now.thread;
    if (now.stage === 'failed') break;
    await wait();
    try {
      now = await look();
    } catch (e) {
      if (!isOffline(e)) throw e;
    }
  }
  throw new Error(now.problem ?? 'The computer gave no answer. If the session starts later, you find it in your threads.');
}

/**
 * The ID of a start. The same start gets the same ID again until Ether answered, so a lost answer and a second click
 * are one session.
 */
export function startIds(make: () => string) {
  let last: { what: string; id: string } | null = null;
  return {
    of(what: string): string {
      if (last?.what !== what) last = { what, id: make() };
      return last.id;
    },
    /** Ether answered: the next start is a new one. */
    done() {
      last = null;
    },
  };
}
