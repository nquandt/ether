import type { components } from '../api/schema';

type S = components['schemas'];
export type NodeUpdate = S['NodeUpdate'];
export type UpdatePolicy = S['UpdatePolicy'];
export type UpdateSettings = S['UpdateSettings'];

/** The policy in words. */
export function policyText(p: UpdatePolicy): string {
  switch (p.kind) {
    case 'notify':
      return 'Tell me, and update on "Update now"';
    case 'auto':
      return p.window ? `Update by itself between ${p.window.start} and ${p.window.end} UTC` : 'Update by itself';
    case 'pinned':
      return `Run exactly ${p.version}`;
  }
}

/** One node's update state in words. */
export function nodeLine(n: NodeUpdate): string {
  if (n.error) return n.error;
  // A node in a container: the image tag is its version.
  if (n.image) {
    if (n.available) return `${n.available} is available: redeploy with its image tag`;
    return n.checked ? 'up to date · updated by redeploy' : 'updated by redeploy';
  }
  if (n.detail) return n.detail;
  const next = n.available ? `${n.available} is available` : 'up to date';
  switch (n.state) {
    case 'downloading':
      return `downloading ${n.available ?? ''}`.trim();
    case 'staged':
      return `${n.available} is ready to install`;
    case 'applying':
      return `installing ${n.available ?? ''}`.trim();
    default:
      return n.checked ? next : 'not checked yet';
  }
}

/**
 * The newest version that any node shows as available and can install by
 * itself ("Update now"); a node in a container is updated by redeploy.
 */
export function newestAvailable(nodes: NodeUpdate[]): string | null {
  const vs = nodes
    .filter((n) => !n.image)
    .map((n) => n.available)
    .filter((v): v is string => !!v);
  if (!vs.length) return null;
  return vs.reduce((a, b) => (compareVersions(a, b) >= 0 ? a : b));
}

/** Compares two semantic versions (a pre-release sorts before its release). */
export function compareVersions(a: string, b: string): number {
  const split = (v: string) => {
    const at = v.indexOf('-');
    const core = at < 0 ? v : v.slice(0, at);
    const pre = at < 0 ? null : v.slice(at + 1);
    return { nums: core.split('.').map((x) => Number(x) || 0), pre };
  };
  const x = split(a);
  const y = split(b);
  for (let i = 0; i < 3; i++) {
    const d = (x.nums[i] ?? 0) - (y.nums[i] ?? 0);
    if (d) return d;
  }
  if (x.pre === y.pre) return 0;
  if (x.pre === null) return 1;
  if (y.pre === null) return -1;
  return x.pre < y.pre ? -1 : 1;
}
