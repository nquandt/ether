import { describe, expect, it } from 'vitest';
import { hasThreadTags, threadTags, withThreadTag } from './threadTags';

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
});
