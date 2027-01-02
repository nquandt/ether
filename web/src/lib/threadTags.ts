export function threadTags(value: unknown): string[] {
  const values = Array.isArray(value) ? value : [value];
  return values.filter((tag): tag is string => typeof tag === 'string' && tag.trim().length > 0);
}

export function hasThreadTags(have: readonly string[], wanted: readonly string[]): boolean {
  return wanted.every((tag) => have.some((old) => old.toLocaleLowerCase() === tag.toLocaleLowerCase()));
}

export function withThreadTag(have: readonly string[], tag: string): string[] {
  return have.some((old) => old.toLocaleLowerCase() === tag.toLocaleLowerCase()) ? [...have] : [...have, tag];
}
