import type { Mic } from './dictation';
import { Resampler } from './resample';

/** Why there is no microphone, in words for the person. */
export function micProblem(e: unknown): string {
  const name = e instanceof Error ? e.name : '';
  if (name === 'NotAllowedError' || name === 'SecurityError') {
    return 'This page may not use the microphone. Allow it in the settings of the browser, then try again.';
  }
  if (name === 'NotFoundError') return 'This device has no microphone.';
  if (name === 'NotReadableError') return 'Another app uses the microphone.';
  if (name === 'NoMicError') return 'The browser gives the microphone only to a page with https.';
  return 'The microphone did not start.';
}

/** A phone stops the microphone of an app that is not in front. */
const phone = () => window.matchMedia('(pointer: coarse)').matches;

/**
 * The microphone of this device. Call `start` in the handler of a tap: iOS
 * needs that. While it runs, the screen stays on if the browser can do it.
 */
export function deviceMic(): Mic {
  let stop = () => {};
  return {
    async start(heard, lost) {
      if (!navigator.mediaDevices?.getUserMedia || !window.AudioWorkletNode) {
        throw Object.assign(new Error('no microphone'), { name: 'NoMicError' });
      }
      stop();
      let stopped = false;
      const undo: (() => void)[] = [];
      stop = () => {
        stopped = true;
        for (const f of undo.splice(0)) f();
      };
      // Before the first wait: it belongs to the tap.
      const ctx = new AudioContext();
      undo.push(() => void ctx.close().catch(() => undefined));
      const running = ctx.resume();
      try {
        const stream = await navigator.mediaDevices.getUserMedia({
          audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
        });
        const release = () => stream.getTracks().forEach((t) => t.stop());
        // Stopped while the browser asked for permission.
        if (stopped) return release();
        undo.push(release);
        await Promise.all([running, ctx.audioWorklet.addModule('/mic.js')]);
        if (stopped) return;

        const on = (t: EventTarget, name: string, f: () => void) => {
          t.addEventListener(name, f);
          undo.push(() => t.removeEventListener(name, f));
        };
        // A call, another app, or a locked phone took it.
        for (const t of stream.getAudioTracks()) {
          on(t, 'ended', lost);
          on(t, 'mute', lost);
        }
        on(ctx, 'statechange', () => ctx.state !== 'running' && lost());
        on(document, 'visibilitychange', () => document.hidden && phone() && lost());

        const resample = new Resampler(ctx.sampleRate);
        const node = new AudioWorkletNode(ctx, 'ether-mic', { numberOfInputs: 1, channelCount: 1, channelCountMode: 'explicit' });
        node.port.onmessage = (e: MessageEvent<Float32Array>) => heard(resample.push(e.data));
        undo.push(() => (node.port.onmessage = null));
        // Without a way to the speaker it does not run. It plays nothing.
        ctx.createMediaStreamSource(stream).connect(node).connect(ctx.destination);

        navigator.wakeLock
          ?.request('screen')
          .then((lock) => (stopped ? void lock.release() : void undo.push(() => void lock.release().catch(() => undefined))))
          .catch(() => undefined);
      } catch (e) {
        stop();
        throw e;
      }
    },
    stop: () => stop(),
  };
}
