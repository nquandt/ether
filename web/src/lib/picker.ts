// The logic of the picker menu (ui/Picker.tsx): filter, groups, keyboard
// moves and type-ahead. Pure, so the tests need no DOM.

export type PickOption<V extends string = string> = {
  value: V;
  label: string;
  /** The heading the option sits under, e.g. the backend of a model. */
  group?: string;
  /** A second, quieter line or tail: why, or what it is. */
  hint?: string;
  disabled?: boolean;
};

/** A list longer than this gets a filter field at the top. */
export const FILTER_AT = 8;

/** The options whose label, value, group or hint hold every word of `query`. */
export function filterOptions<O extends PickOption>(options: O[], query: string): O[] {
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return options;
  return options.filter((o) => {
    const hay = `${o.label} ${o.value} ${o.group ?? ''} ${o.hint ?? ''}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

/**
 * The options in groups, in the order each group first shows up. Options
 * with no group come first, under no heading.
 */
export function groupOptions<O extends PickOption>(options: O[]): { group: string | null; items: O[] }[] {
  const out: { group: string | null; items: O[] }[] = [];
  const loose = options.filter((o) => !o.group);
  if (loose.length) out.push({ group: null, items: loose });
  for (const o of options) {
    if (!o.group) continue;
    let g = out.find((x) => x.group === o.group);
    if (!g) {
      g = { group: o.group, items: [] };
      out.push(g);
    }
    g.items.push(o);
  }
  return out;
}

/** The options in the order they show: grouped. Indexes for keys use this order. */
export function shownOrder<O extends PickOption>(options: O[]): O[] {
  return groupOptions(options).flatMap((g) => g.items);
}

/**
 * The next active index for a key, skipping disabled options; -1 when there
 * is none. ArrowDown and ArrowUp wrap; Home and End go to the ends; PageDown
 * and PageUp move by `page`. Any other key keeps the index.
 */
export function moveActive(options: PickOption[], active: number, key: string, page = 8): number {
  const n = options.length;
  if (n === 0) return -1;
  const ok = (i: number) => !options[i]?.disabled;
  const scan = (from: number, step: 1 | -1, wrap: boolean): number => {
    for (let k = 0; k < n; k++) {
      let i = from + step * k;
      if (wrap) i = ((i % n) + n) % n;
      else if (i < 0 || i >= n) break;
      if (ok(i)) return i;
    }
    return -1;
  };
  switch (key) {
    case 'ArrowDown':
      return active < 0 ? scan(0, 1, true) : scan(active + 1, 1, true);
    case 'ArrowUp':
      return active < 0 ? scan(n - 1, -1, true) : scan(active - 1, -1, true);
    case 'Home':
      return scan(0, 1, false);
    case 'End':
      return scan(n - 1, -1, false);
    case 'PageDown': {
      const i = scan(Math.min(n - 1, Math.max(active, 0) + page), -1, false);
      return i < 0 ? active : i;
    }
    case 'PageUp': {
      const i = scan(Math.max(0, active - page), 1, false);
      return i < 0 ? active : i;
    }
    default:
      return active;
  }
}

/**
 * Type-ahead: the first enabled option after `active` (then from the top)
 * whose label starts with `prefix`; `active` when none does. A prefix of one
 * letter typed again moves on to the next match.
 */
export function typeAhead(options: PickOption[], active: number, prefix: string): number {
  const p = prefix.toLowerCase();
  if (!p) return active;
  const n = options.length;
  // A longer prefix may still match the current option; one letter moves on.
  const start = p.length > 1 ? Math.max(active, 0) : active + 1;
  for (let k = 0; k < n; k++) {
    const i = (start + k) % n;
    const o = options[i];
    if (o && !o.disabled && o.label.toLowerCase().startsWith(p)) return i;
  }
  return active;
}

/**
 * Where the menu opens: below the trigger when it fits, else above when
 * there is more room there. `maxHeight` is the room it has.
 */
export function placeMenu(
  trigger: { top: number; bottom: number; left: number; width: number },
  viewport: { width: number; height: number },
  menu: { width: number; height: number },
  gap = 6,
  edge = 8,
): { top?: number; bottom?: number; left: number; maxHeight: number } {
  const below = viewport.height - trigger.bottom - gap - edge;
  const above = trigger.top - gap - edge;
  const left = Math.max(edge, Math.min(trigger.left, viewport.width - menu.width - edge));
  if (menu.height <= below || below >= above) {
    return { top: trigger.bottom + gap, left, maxHeight: Math.max(below, 120) };
  }
  return { bottom: viewport.height - trigger.top + gap, left, maxHeight: Math.max(above, 120) };
}

/**
 * The models that the person's own chats may use: their own ones, and the
 * shared ones only when the Ether is one person's. In a team the shared
 * models are for the agents (the node refuses them); the try-out model is free.
 */
export function ownModels<B extends { kind: string; person?: string | null }>(backends: B[], me: string, team: boolean): B[] {
  return backends.filter((b) => (b.person ? b.person === me : !team || b.kind === 'echo'));
}

/**
 * The Git connections that the person can act with: their own ones, a shared
 * Microsoft Entra one (it acts as the person), and for an owner every shared
 * one. The node refuses the others.
 */
export function ownGit<C extends { auth: string; person?: string | null }>(conns: C[], me: { id: string; owner: boolean }): C[] {
  return conns.filter((c) => (c.person ? c.person === me.id : me.owner || c.auth === 'entra'));
}

/**
 * The models of the backends as picker options, `backend|model`, grouped by
 * backend when there is more than one; the default model of each is marked.
 */
export function modelOptions(
  backends: { id: string; name: string; models: string[]; default_model: string }[],
): PickOption[] {
  return backends.flatMap((b) =>
    b.models.map((m) => ({
      value: `${b.id}|${m}`,
      label: m,
      group: backends.length > 1 ? b.name : undefined,
      hint: m === b.default_model ? 'default' : undefined,
    })),
  );
}
