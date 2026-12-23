import { describe, expect, it } from 'vitest';
import { pushedText, workText } from './branch';

const r = (commits: number | null, unpushed = false, host: 'github' | 'azure_devops' = 'github') => ({
  host,
  branch: 'rook/x',
  commits,
  unpushed,
});

describe('pushedText', () => {
  it('says what is on the host, and what waits', () => {
    expect(pushedText({ repos: [r(null, true)] })).toBe('not pushed yet');
    expect(pushedText({ repos: [r(1)] })).toBe('1 commit on GitHub');
    expect(pushedText({ repos: [r(2, true, 'azure_devops')] })).toBe('2 commits on Azure DevOps, new changes not pushed yet');
    expect(pushedText({ repos: [r(2), r(1, false, 'azure_devops')] })).toBe('3 commits on the Git hosts');
  });
  it('says nothing that it does not know', () => {
    expect(pushedText({ repos: [r(null)] })).toBe('');
    expect(pushedText(null)).toBe('');
  });
});

describe('workText', () => {
  it('says where the work is', () => {
    expect(workText({ repos: [r(2)] }, [])).toBe('Branch `rook/x` has 2 commits on GitHub. No PR yet.');
    expect(workText({ repos: [r(2, true)] }, [{ number: 7 }])).toBe(
      'Branch `rook/x` has 2 commits on GitHub; newer changes are saved in this thread. PR #7 is open.',
    );
    expect(workText({ repos: [r(null, true)] }, [])).toBe('The changes are saved in this thread, and nothing is on GitHub yet. No PR yet.');
    expect(workText({ repos: [] }, [])).toBe('');
  });
});
