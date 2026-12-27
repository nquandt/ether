// The HTTPS names of the containers: `<container>.ether.test` and, for
// Compose, `<service>.<project>.ether.test`. The router is in the
// sandbox (router.ts).

/** Not `.localhost`: curl and browsers take 127.0.0.1 for it and never read the hosts file. */
export const SUFFIX = "ether.test";
/** Usual web ports, in the order of choice. */
const WEB = [80, 8080, 8000, 3000, 5000, 5173, 4200, 8888, 9000];

/** One part of a name: letters, digits and "-". */
export function label(s: string): string {
  return s.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+/, "").slice(0, 63).replace(/-+$/, "");
}

export function hostNames(container: string, labels: Record<string, string>): string[] {
  const service = label(labels["com.docker.compose.service"] ?? "");
  const project = label(labels["com.docker.compose.project"] ?? "");
  const own = label(container);
  return [...(own ? [`${own}.${SUFFIX}`] : []), ...(service && project ? [`${service}.${project}.${SUFFIX}`] : [])];
}

/** The web port of a container: its label `ether.port`, else its only TCP port, else a usual one, else 80. */
export function httpPort(labels: Record<string, string>, ports: number[]): number {
  const own = Number(labels["ether.port"]);
  if (Number.isInteger(own) && own > 0 && own < 65536) return own;
  const all = [...new Set(ports)];
  return all.length === 1 ? all[0] : (WEB.find((p) => all.includes(p)) ?? 80);
}
