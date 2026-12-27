import { describe, expect, it } from 'vitest';
import { dockerOf, dockerProblem, formOf, formProblem, limitsOf, numberProblem, settingsOf } from './sandbox';

const limits = { cpus: 4, memory_gb: 8, disk_gb: 50, setup_minutes: 30 };

describe('the sandbox settings of a project', () => {
  it('may be empty, and stay inside the limits', () => {
    expect(formProblem(formOf(null), limits, true)).toBeNull();
    expect(formProblem({ ...formOf(null), memory_gb: '8' }, limits, true)).toBeNull();
    expect(formProblem({ ...formOf(null), memory_gb: '9' }, limits, true)).toBe('Enter a whole number from 1 to 8.');
  });

  it('are whole numbers', () => {
    for (const bad of ['0', '-1', '1.5', '1e1', 'two']) expect(numberProblem(bad, 50, true)).not.toBeNull();
    expect(numberProblem(' 2 ', 4, true)).toBeNull();
  });

  it('go to the server with null for "not set"', () => {
    expect(settingsOf('  npm ci \n', { ...formOf(null), cpus: ' 3' }, dockerOf(null))).toEqual({
      docker: null,
      docker_cpus: null,
      docker_memory_gb: null,
      setup: 'npm ci',
      cpus: 3,
      memory_gb: null,
      disk_gb: null,
      setup_minutes: null,
    });
    expect(settingsOf(' ', formOf(null), dockerOf(null)).setup).toBeNull();
  });

  it('have Docker if it is not off', () => {
    expect(dockerOf(null).on).toBe(true);
    const off = dockerOf({ docker: false, docker_memory_gb: 6 });
    expect(off).toEqual({ on: false, cpus: '', memory_gb: '6' });
    expect(settingsOf('', formOf(null), off)).toMatchObject({ docker: false, docker_cpus: null, docker_memory_gb: 6 });
    expect(dockerProblem({ ...off, memory_gb: '9' }, limits)).toBe('Enter a whole number from 1 to 8.');
    expect(dockerProblem(off, limits)).toBeNull();
  });
});

describe('the limits of the deployment', () => {
  it('have all four numbers', () => {
    expect(formProblem(formOf(limits), limits, false)).toBeNull();
    expect(formProblem({ ...formOf(limits), cpus: '' }, limits, false)).toBe('Enter a number.');
    expect(limitsOf(formOf(limits))).toEqual(limits);
  });
});
