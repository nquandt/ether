/**
 * The start of a run's sandbox: create, connect, clone, the project's tools
 * and its setup command. Live while it starts; one line when it is ready.
 * Pure; ui/start.tsx draws it.
 */
import type { Start, StartStep } from '../api/client';
import { plural } from './format';

/** A short length of time: "4s", "2m 5s", "1h 3m". */
export function lasted(ms: number): string {
  const s = Math.max(1, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return s % 60 ? `${m}m ${s % 60}s` : `${m}m`;
  return m % 60 ? `${Math.floor(m / 60)}h ${m % 60}m` : `${Math.floor(m / 60)}h`;
}

/**
 * Whether the agent still waits for the sandbox: the times then go on.
 * `runs`: its run works now. Between two steps, and before it is ready, no
 * step runs, and the start still goes on.
 */
export function isStarting(s: Start, runs: boolean): boolean {
  if (s.ready != null) return false;
  return s.steps.some((x) => x.state === 'running') || (runs && !s.steps.some((x) => x.state === 'stopped'));
}

/** How long a step took, or takes until now. A step of less than a second says so. */
export function stepTime(s: StartStep, now: number): string {
  const ms = Math.max(0, (s.ended ?? now) - s.started);
  return ms < 1000 ? '< 1s' : lasted(ms);
}

/** The last step that failed: it stays in view under a closed start. */
export function startProblem(s: Start): StartStep | null {
  return s.steps.filter((x) => x.state === 'failed').at(-1) ?? null;
}

/**
 * The line of the start. `where`: what the thread calls it once it is ready
 * ("Set up on mini-1"), if a step of the run says it.
 */
export function startLine(s: Start, where: string | null, now: number, runs: boolean): string {
  const first = s.steps[0]?.started ?? now;
  if (isStarting(s, runs)) return `Starting the sandbox · ${stepTime({ started: first } as StartStep, now)}`;
  if (s.ready == null) {
    return s.steps.some((x) => x.state === 'stopped') ? 'Stopped while the sandbox started' : 'The sandbox did not start';
  }
  const took = s.ready - first;
  return [where ?? 'Set up the sandbox', plural(s.steps.length, 'step'), took >= 1000 ? lasted(took) : null].filter(Boolean).join(' · ');
}
