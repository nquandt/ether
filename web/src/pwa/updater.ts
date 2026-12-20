// The in-app updater of the installed app.
//
// An iPhone home-screen app is resumed from memory, not loaded again, so a
// running app kept the build it started with: the browser looks for a new
// service worker only on a page load, and nothing reloaded the page when one
// took over. This module:
//
// 1. Looks for a new build at start, when the app comes back to the front
//    (visibilitychange, pageshow from the back-forward cache), when a new
//    worker takes over, and every 30 minutes while in front. Each look calls
//    registration.update() and fetches /version.json with no-store and
//    redirect: 'manual'. A redirect (a sign-in proxy), an opaque answer, an
//    error or a body that is not JSON is no information and changes nothing.
// 2. Reloads only once the new worker controls the page, so the reload gets
//    the new page; and only when nothing would be lost: in the background, or
//    just after a start or a return before the person touched the app. Else
//    it shows "A new version of Ether is ready · Reload" (Prompts.tsx).
// 3. Reloads at most once per (old build, new build) in a session
//    (sessionStorage), so a stale cache cannot cause a reload loop.

import {
  decideReload,
  isOtherBuild,
  mayAutoReload,
  parseAttempt,
  parseVersion,
  type ReloadAttempt,
  type ReloadDecision,
} from './updatePolicy';

declare const __ETHER_BUILD__: string;

/** The build of the running app. */
export const BUILD_ID: string = typeof __ETHER_BUILD__ === 'string' ? __ETHER_BUILD__ : 'dev';

const CHECK_EVERY = 30 * 60 * 1000;
const ATTEMPT_KEY = 'ether-update-attempt';

export type UpdaterOptions = {
  /** True when a reload would lose something, even in the background. */
  isBusy: () => boolean;
};

let options: UpdaterOptions = { isBusy: () => false };
let registration: ServiceWorkerRegistration | null = null;
let remoteBuild: string | null = null;
let untouched = true;
let promptVisible = false;
let started = false;
let inFlight: Promise<void> | null = null;
const listeners = new Set<() => void>();

function readAttempt(): ReloadAttempt | null {
  try {
    return parseAttempt(sessionStorage.getItem(ATTEMPT_KEY));
  } catch {
    return null;
  }
}

function writeAttempt(a: ReloadAttempt | null): void {
  try {
    if (a) sessionStorage.setItem(ATTEMPT_KEY, JSON.stringify(a));
    else sessionStorage.removeItem(ATTEMPT_KEY);
  } catch {
    // Private mode or a full store: the guard does what it can.
  }
}

function workerSettled(): boolean {
  // A worker that still installs or waits has not taken over: a reload now
  // could get the old kept page. The worker skips waiting and claims the
  // pages, so this clears in seconds; a failed install clears it too.
  return !registration || (!registration.installing && !registration.waiting);
}

function setPrompt(visible: boolean): void {
  if (promptVisible === visible) return;
  promptVisible = visible;
  for (const l of listeners) l();
}

function reload(target: string): void {
  writeAttempt({ target, from: BUILD_ID });
  location.reload();
}

/** Decides again with the state of the page now. */
export function evaluate(): ReloadDecision {
  const target = remoteBuild;
  const decision = decideReload({
    updateKnown: target !== null && isOtherBuild(BUILD_ID, target),
    workerSettled: workerSettled(),
    hidden: document.visibilityState === 'hidden',
    busy: options.isBusy(),
    untouched,
    autoReloadAllowed: target !== null && mayAutoReload(readAttempt(), BUILD_ID, target),
  });
  if (decision === 'reload' && target) reload(target);
  else setPrompt(decision === 'prompt');
  return decision;
}

async function fetchBuildId(): Promise<string | null> {
  try {
    const res = await fetch(`/version.json?t=${Date.now()}`, {
      cache: 'no-store',
      redirect: 'manual',
      credentials: 'same-origin',
      headers: { Accept: 'application/json' },
    });
    // An opaque redirect has ok false: only a plain answer is read.
    const body: unknown = res.ok ? await res.json().catch(() => null) : null;
    return parseVersion(
      {
        ok: res.ok,
        status: res.status,
        type: res.type,
        redirected: res.redirected,
        contentType: res.headers.get('content-type'),
      },
      body,
    );
  } catch {
    return null;
  }
}

/** Looks for a new build now; calls at the same time share one look. */
export function checkForUpdate(): Promise<void> {
  inFlight ??= runCheck().finally(() => {
    inFlight = null;
  });
  return inFlight;
}

async function runCheck(): Promise<void> {
  // A redirected sw.js (a sign-in proxy) just fails the update.
  const update = registration?.update().catch(() => undefined);
  const id = await fetchBuildId();
  await update;
  if (id !== null) {
    remoteBuild = id;
    if (!isOtherBuild(BUILD_ID, id)) writeAttempt(null);
  }
  evaluate();
}

/** The Reload button: now, not subject to the loop guard. */
export function applyUpdate(): void {
  reload(remoteBuild ?? BUILD_ID);
}

export function subscribe(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

export function isPromptVisible(): boolean {
  return promptVisible;
}

function onFront(): void {
  untouched = true;
  evaluate();
  void checkForUpdate();
}

function watchWorker(reg: ServiceWorkerRegistration): void {
  const track = (w: ServiceWorker | null) => w?.addEventListener('statechange', () => evaluate());
  track(reg.installing);
  track(reg.waiting);
  reg.addEventListener('updatefound', () => track(reg.installing));
}

/**
 * Starts the updater with the app's own worker registration (or null where
 * there is none).
 */
export function startUpdater(registered: Promise<ServiceWorkerRegistration | null>, opts: UpdaterOptions): void {
  if (started) return;
  started = true;
  options = opts;

  const attempt = readAttempt();
  if (attempt?.target === BUILD_ID) writeAttempt(null);

  // A touch or a key means the person is doing something: no reload under their hands.
  const touched = () => {
    untouched = false;
  };
  window.addEventListener('pointerdown', touched, { capture: true, passive: true });
  window.addEventListener('keydown', touched, { capture: true });

  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') onFront();
    else evaluate(); // in the background: the best time to reload
  });
  window.addEventListener('pageshow', (e) => {
    if (e.persisted) onFront();
  });
  setInterval(() => {
    if (document.visibilityState === 'visible') void checkForUpdate();
  }, CHECK_EVERY);

  if ('serviceWorker' in navigator) {
    navigator.serviceWorker.addEventListener('controllerchange', () => void checkForUpdate());
  }

  void registered
    .then((reg) => {
      registration = reg;
      if (reg) watchWorker(reg);
    })
    .catch(() => undefined)
    .finally(() => void checkForUpdate());
}
