// Whether the kernel ended a process of this sandbox because its memory was
// full. The harness itself says only that it stopped.

import { readFileSync } from "node:fs";

/** Where the count is: this sandbox's own limit (cgroup v2, v1), else the machine, which in a microVM is the sandbox. */
const COUNTERS = ["/sys/fs/cgroup/memory.events", "/sys/fs/cgroup/memory/memory.oom_control", "/proc/vmstat"];

/** The processes that the kernel ended for memory until now; null where it does not say. */
export function oomKills(files: readonly string[] = COUNTERS): number | null {
  for (const f of files) {
    let text: string;
    try {
      text = readFileSync(f, "utf8");
    } catch {
      continue;
    }
    const m = /^oom_kill (\d+)$/m.exec(text);
    if (m) return Number(m[1]);
  }
  return null;
}

/** Why the harness stopped, if the memory was full since `before`; else `reason`. */
export function stopReason(reason: string, before: number | null, now: number | null): string {
  return before !== null && now !== null && now > before ? "the sandbox ran out of memory, and the harness stopped" : reason;
}
