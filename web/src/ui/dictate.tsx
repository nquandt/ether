/** Voice to text in a message box: the microphone button and its line. */
import { useCallback, useEffect, useLayoutEffect, useRef, useSyncExternalStore, type RefObject } from 'react';
import { useQuery } from '@tanstack/react-query';
import { api, call } from '../api/client';
import { keys } from '../api/hooks';
import { Dictation, insertAt, movedTo, type Dictated, type SpeechNode } from '../lib/dictation';
import { deviceMic, micProblem } from '../lib/mic';
import { MicIc } from './icons';

/** Whether this Ether has a speech engine. An older node has no such path. */
export const useSpeech = (follow = false) =>
  useQuery({
    queryKey: keys.speech,
    queryFn: () => call(api.GET('/speech')),
    refetchInterval: (q) => (follow && q.state.data?.state === 'downloading' ? 1000 : false),
  });

const node: SpeechNode = {
  open: async () => (await call(api.POST('/speech/dictations'))).id,
  audio: (id, seq, have, audio) =>
    call<Dictated>(
      api.POST('/speech/dictations/{id}/audio', {
        params: { path: { id }, query: { seq, have } },
        body: audio as unknown as string,
        bodySerializer: (b) => b as unknown as Int16Array<ArrayBuffer>,
        headers: { 'content-type': 'application/octet-stream' },
      }),
    ),
  end: (id, have) => call(api.POST('/speech/dictations/{id}/end', { params: { path: { id }, query: { have } } })),
  drop: (id) => {
    api.DELETE('/speech/dictations/{id}', { params: { path: { id } }, keepalive: true }).catch(() => undefined);
  },
};

/** There is one microphone: the dictation that has it. */
let current: Dictation | null = null;

/**
 * A tap on Send while the person speaks ends the dictation, and sends
 * nothing: the last words are not in the box yet. The next tap sends.
 */
export const finishFirst = (send: () => void) => () => {
  if (current?.busy) current.stop();
  else send();
};

/** The dictation of one text field. */
export function useDictate(value: string, onChange: (v: string) => void, field: RefObject<HTMLTextAreaElement | null>) {
  const ready = useSpeech().data?.state === 'ready';
  /** The text as this field knows it, and where the next words go. */
  const text = useRef(value);
  const at = useRef(0);
  const used = useRef(false);
  const caret = useRef<[number, number] | null>(null);
  /** New words came at the end of the text. */
  const atEnd = useRef(false);
  const change = useRef(onChange);
  change.current = onChange;

  const listeners = useRef(new Set<() => void>());
  const made = useRef<Dictation>(null);
  made.current ??= new Dictation(
    node,
    deviceMic(),
    (said) => {
      const before = text.current;
      const el = field.current;
      const next = insertAt(before, at.current, said);
      if (el && document.activeElement === el) {
        const keep = (p: number) => (p < at.current ? p : p + next.value.length - before.length);
        caret.current = [keep(el.selectionStart), keep(el.selectionEnd)];
      }
      text.current = next.value;
      at.current = next.at;
      atEnd.current = next.at === next.value.length;
      change.current(next.value);
    },
    () => listeners.current.forEach((f) => f()),
    micProblem,
  );
  const d = made.current;
  const now = useSyncExternalStore(
    useCallback((f) => {
      listeners.current.add(f);
      return () => void listeners.current.delete(f);
    }, []),
    () => d.now,
  );

  // The person typed, or the message went and the field is empty again.
  useLayoutEffect(() => {
    if (value !== text.current) {
      at.current = movedTo(text.current, value, at.current);
      text.current = value;
      if (value === '' && !d.busy && d.now.state !== 'off') d.drop();
    }
    if (caret.current) field.current?.setSelectionRange(...caret.current);
    caret.current = null;
  }, [value, d, field]);

  // Another page, or the tab closes: the microphone goes off.
  useEffect(() => {
    const leave = () => {
      if (d.now.state !== 'off') d.drop();
    };
    window.addEventListener('pagehide', leave);
    return () => {
      window.removeEventListener('pagehide', leave);
      leave();
      if (current === d) current = null;
    };
  }, [d]);

  const show = useCallback((el: HTMLElement) => {
    if (atEnd.current) el.scrollTop = el.scrollHeight;
    atEnd.current = false;
  }, []);

  const toggle = () => {
    if (now.state === 'on' || now.state === 'starting') return d.stop();
    if (now.state === 'ending') return;
    if (current !== d) current?.drop();
    current = d;
    if (now.state === 'off') at.current = (used.current && field.current?.selectionStart) || (used.current ? 0 : text.current.length);
    void d.start();
  };

  return {
    ready: ready || now.state !== 'off',
    now,
    toggle,
    discard: () => d.drop(),
    /** Shows the new words when the text is higher than the field. */
    show,
    /** The person put the cursor somewhere in the field. */
    touched: () => {
      used.current = true;
    },
  };
}

type Dictate = ReturnType<typeof useDictate>;

const NAMES = { off: 'Speak', starting: 'Stop', on: 'Stop speaking', ending: 'Speak', paused: 'Go on speaking', failed: 'Try again' };

export function MicButton({ d, disabled }: { d: Dictate; disabled?: boolean }) {
  if (!d.ready) return null;
  const { state } = d.now;
  const on = state === 'on' || state === 'starting';
  return (
    <button
      type="button"
      className={`mic ${state}`}
      aria-label={NAMES[state]}
      title={NAMES[state]}
      aria-pressed={on}
      disabled={state === 'ending' || (disabled && state === 'off')}
      // Keeps the cursor, and the keyboard of a phone, in the field.
      onPointerDown={(e) => e.preventDefault()}
      onMouseDown={(e) => e.preventDefault()}
      onClick={d.toggle}
    >
      {on ? <span className="stop" /> : <MicIc />}
    </button>
  );
}

/** What the dictation does, in one or two lines under the field. */
export function MicLine({ d }: { d: Dictate }) {
  const { state, guess, loading, waiting, problem } = d.now;
  if (state === 'off') return null;
  const stopped = state === 'paused' || state === 'failed';
  const says =
    state === 'starting'
      ? 'Ether asks for the microphone…'
      : waiting
        ? 'No connection. Your words wait here.'
        : loading && state !== 'failed'
          ? 'You can speak. The speech model loads…'
          : state === 'ending'
            ? 'The last words come…'
            : 'Listening…';
  return (
    <div className={`mic-line ${state}`}>
      {guess && !stopped && <p className="guess">{guess}</p>}
      <p role={stopped ? 'alert' : 'status'}>
        {stopped ? (
          <>
            {state === 'paused' && <b>Dictation paused. </b>}
            {problem} {waiting && 'Your last words wait for the connection.'}
          </>
        ) : (
          says
        )}
      </p>
      {(stopped || (state === 'ending' && waiting)) && (
        <span className="acts">
          {stopped && (
            <button type="button" className="f-btn pri" onClick={d.toggle}>
              {state === 'paused' ? 'Continue' : 'Try again'}
            </button>
          )}
          <button type="button" className="f-btn" onClick={d.discard}>
            {stopped ? 'Done' : 'Discard'}
          </button>
        </span>
      )}
    </div>
  );
}
