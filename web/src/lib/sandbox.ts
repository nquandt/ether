/** The sandbox settings of a project, and the limits of the deployment. */
import type { ProjectSandbox, SandboxLimits } from '../api/client';

/** The values of a sandbox with no settings (Size::default and SETUP_MINUTES in the server). */
export const DEFAULTS = { cpus: 2, memory_gb: 4, disk_gb: 20, setup_minutes: 10 } as const;

/** The limits of a deployment that an older version saved (SandboxLimits::default in the server). */
export const LIMITS: SandboxLimits = { cpus: 4, memory_gb: 8, disk_gb: 50, setup_minutes: 30 };

/** The most that an owner may set as a limit (SandboxLimits::check in the server). */
export const LIMITS_MAX: SandboxLimits = { cpus: 64, memory_gb: 512, disk_gb: 2048, setup_minutes: 120 };

export const NUMBERS = [
  { key: 'cpus', label: 'CPUs' },
  { key: 'memory_gb', label: 'Memory in GB' },
  { key: 'disk_gb', label: 'Disk in GB' },
  { key: 'setup_minutes', label: 'Time limit of the setup command, in minutes' },
] as const satisfies readonly { key: keyof SandboxLimits; label: string }[];

/** A form's text of the settings. */
export type Form = Record<keyof SandboxLimits, string>;

const textOf = (v: unknown) => (typeof v === 'number' ? String(v) : '');

/** The numbers of an object as a form shows them; '' for one that is not set. */
export function formOf(o: unknown): Form {
  const r = (o && typeof o === 'object' ? o : {}) as Record<string, unknown>;
  return { cpus: textOf(r.cpus), memory_gb: textOf(r.memory_gb), disk_gb: textOf(r.disk_gb), setup_minutes: textOf(r.setup_minutes) };
}

/** What is wrong with a number, or null. An empty one is right when it `may` be empty. */
export function numberProblem(value: string, max: number, mayBeEmpty: boolean): string | null {
  const t = value.trim();
  if (t === '') return mayBeEmpty ? null : 'Enter a number.';
  const n = Number(t);
  return /^\d+$/.test(t) && n >= 1 && n <= max ? null : `Enter a whole number from 1 to ${max}.`;
}

/** The first problem in a form, or null. */
export function formProblem(f: Form, max: SandboxLimits, mayBeEmpty: boolean): string | null {
  for (const { key } of NUMBERS) {
    const p = numberProblem(f[key], max[key], mayBeEmpty);
    if (p) return p;
  }
  return null;
}

const numberOf = (t: string) => (t.trim() === '' ? null : Number(t.trim()));

/** Docker for a project's agents, as the form has it: with no setting it is on. */
export interface Docker {
  on: boolean;
  cpus: string;
  memory_gb: string;
}

export function dockerOf(o: unknown): Docker {
  const r = (o && typeof o === 'object' ? o : {}) as Record<string, unknown>;
  return { on: r.docker !== false, cpus: textOf(r.docker_cpus), memory_gb: textOf(r.docker_memory_gb) };
}

/** The first problem of the numbers of Docker, or null. */
export function dockerProblem(d: Docker, max: SandboxLimits): string | null {
  return numberProblem(d.cpus, max.cpus, true) ?? numberProblem(d.memory_gb, max.memory_gb, true);
}

/** The settings that a project's form sends. */
export function settingsOf(setup: string, f: Form, d: Docker): ProjectSandbox {
  return {
    docker: d.on ? null : false,
    docker_cpus: numberOf(d.cpus),
    docker_memory_gb: numberOf(d.memory_gb),
    setup: setup.trim() || null,
    cpus: numberOf(f.cpus),
    memory_gb: numberOf(f.memory_gb),
    disk_gb: numberOf(f.disk_gb),
    setup_minutes: numberOf(f.setup_minutes),
  };
}

/** The limits that the deployment's form sends; the form has no problem. */
export function limitsOf(f: Form): SandboxLimits {
  return { cpus: Number(f.cpus), memory_gb: Number(f.memory_gb), disk_gb: Number(f.disk_gb), setup_minutes: Number(f.setup_minutes) };
}
