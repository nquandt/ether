export function threadTags(value: unknown): string[] {
  const values = Array.isArray(value) ? value : [value];
  return values.filter((tag): tag is string => typeof tag === 'string' && tag.trim().length > 0);
}

/** The tags in the address of a page; none leaves it out of the address. */
export function tagSearch(value: unknown): string[] | undefined {
  const tags = threadTags(value);
  return tags.length > 0 ? tags : undefined;
}

export function hasThreadTags(have: readonly string[], wanted: readonly string[]): boolean {
  return wanted.every((tag) => have.some((old) => old.toLocaleLowerCase() === tag.toLocaleLowerCase()));
}

export function withThreadTag(have: readonly string[], tag: string): string[] {
  return have.some((old) => old.toLocaleLowerCase() === tag.toLocaleLowerCase()) ? [...have] : [...have, tag];
}

export function isAgentTag(agentTags: readonly string[], tag: string): boolean {
  return agentTags.some((added) => added.toLocaleLowerCase() === tag.toLocaleLowerCase());
}

export function withoutThreadTag(tags: readonly string[], tag: string): string[] {
  return tags.filter((old) => old.toLocaleLowerCase() !== tag.toLocaleLowerCase());
}
