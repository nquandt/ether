import { describe, expect, it } from 'vitest';
import { hasThreadTags, isAgentTag, threadTags, withThreadTag, withoutThreadTag } from './threadTags';

describe('thread tag filters', () => {
  it('reads one or repeated tags and matches all without case', () => {
    expect(threadTags(['review', 'Home'])).toEqual(['review', 'Home']);
    expect(hasThreadTags(['Review', 'home'], ['review', 'HOME'])).toBe(true);
    expect(hasThreadTags(['Review'], ['review', 'home'])).toBe(false);
  });

  it('adds a tag only once without regard to case', () => {
    expect(withThreadTag(['Review'], 'review')).toEqual(['Review']);
    expect(withThreadTag(['Review'], 'home')).toEqual(['Review', 'home']);
  });

  it('recognizes agent tags and removes one tag without disturbing the rest', () => {
    expect(isAgentTag(['Needs Review'], 'needs review')).toBe(true);
    expect(isAgentTag([], 'needs review')).toBe(false);
    expect(withoutThreadTag(['Needs Review', 'home'], 'needs review')).toEqual(['home']);
  });
});
