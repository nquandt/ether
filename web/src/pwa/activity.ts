// What a reload would lose in Ether, for the updater's `isBusy`.

import { outbox } from '../lib/outbox';
import { reach } from '../lib/reach';

/** Fields the person typed in; a field off the page no longer counts. */
const typed = new Set<HTMLInputElement | HTMLTextAreaElement>();

function isField(t: EventTarget | null): t is HTMLInputElement | HTMLTextAreaElement {
  return t instanceof HTMLTextAreaElement || (t instanceof HTMLInputElement && !['checkbox', 'radio', 'button', 'submit', 'hidden'].includes(t.type));
}

/** Watches typing; call once. */
export function watchTyping(): void {
  document.addEventListener(
    'input',
    (e) => {
      if (isField(e.target)) typed.add(e.target);
    },
    { capture: true },
  );
}

/** A field on the page that the person typed in and that still has text: a draft or an open form. */
export function hasDraft(): boolean {
  for (const f of [...typed]) {
    if (!f.isConnected) typed.delete(f);
    else if (f.value.trim() !== '') return true;
  }
  // The composer, even when its text came back from a kept draft.
  return Array.from(document.querySelectorAll('textarea')).some((t) => t.value.trim() !== '');
}

/** A message written offline that waits or is on its way. */
export function hasWaitingMessage(): boolean {
  return outbox.snapshot().some((q) => q.state !== 'failed');
}

/**
 * True when a reload now would lose something or go wrong: a draft, an open
 * form, a message not sent yet, or a sign-in that ran out (a reload would go
 * to the proxy's login page by itself).
 */
export function isBusy(): boolean {
  return hasDraft() || hasWaitingMessage() || reach.get() === 'reauth';
}
