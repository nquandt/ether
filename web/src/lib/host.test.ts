import { describe, expect, it } from 'vitest';
import { hostName } from './host';

describe('hostName', () => {
  it('names the known hosts', () => {
    expect(hostName('https://github.com/sam/payments/pull/1')).toBe('GitHub');
    expect(hostName('https://acme.ghe.com/sam/payments/pull/1')).toBe('GitHub');
    expect(hostName('https://dev.azure.com/acme/_git/payments/pullrequest/3')).toBe('Azure DevOps');
  });
  it('shows the host name of others, and a word for no link', () => {
    expect(hostName('https://git.example.org/x/pull/1')).toBe('git.example.org');
    expect(hostName('')).toBe('the host');
  });
});
