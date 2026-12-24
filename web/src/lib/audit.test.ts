import { describe, expect, it } from 'vitest';
import type { AuditEntry } from '../api/client';
import { auditFacts, auditFilter, auditTitle, auditWho, dollars, exportHref, keepText, NO_PICK } from './audit';

const e: AuditEntry = {
  id: 'x',
  kind: 'git',
  created: 1000,
  run: 'run-1',
  thread: 'th-1',
  project: 'pr-1',
  project_name: 'Billing',
  person: 'p-1',
  person_name: 'Ana',
  agent: 'ag-1',
  agent_name: 'Rook',
  action: 'push',
  target: 'github.com/acme/app',
  ok: true,
  result: 'ok refs/heads/x',
};

describe('the audit filter', () => {
  it('sends only what the person picked', () => {
    expect(auditFilter({ ...NO_PICK, time: 'all' }, 5)).toEqual({});
    expect(auditFilter({ ...NO_PICK, person: 'p-1', kind: 'git', time: 'day' }, 90_000_000)).toEqual({
      person: 'p-1',
      kind: 'git',
      from: 3_600_000,
    });
  });

  it('gives the file the same filter', () => {
    const f = auditFilter({ ...NO_PICK, project: 'pr 1', result: 'failed', time: 'all' }, 5);
    expect(exportHref(f, 'csv')).toBe('/api/v1/audit/export?format=csv&project=pr+1&result=failed');
  });
});

describe('an audit line', () => {
  it('says what was done, by whom', () => {
    expect(auditTitle(e)).toBe('Pushed to github.com/acme/app');
    expect(auditTitle({ ...e, ok: false })).toBe('Tried to push to github.com/acme/app');
    expect(auditWho(e)).toBe('Rook for Ana · Billing');
    expect(auditWho({ ...e, person: null, person_name: null })).toBe('Rook · Billing');
    expect(auditWho({ ...e, agent: null, project_name: null })).toBe('Ana');
    expect(auditWho({ ...e, agent: null, person: null, project_name: null })).toBe('Unknown');
  });

  it('shows only the facts that it has', () => {
    const names = (x: AuditEntry) => auditFacts(x).map(([k]) => k);
    expect(names(e)).toEqual(['Time', 'Result', 'Run']);
    expect(names({ ...e, tokens: 0, cost_micros: 0, ms: 5 })).toEqual(['Time', 'Result', 'Tokens', 'Cost at list prices', 'Took', 'Run']);
  });

  it('shows small costs', () => {
    expect(dollars(0)).toBe('$0.0000');
    expect(dollars(50)).toBe('less than $0.0001');
    expect(dollars(36_000)).toBe('$0.0360');
    expect(dollars(2_500_000)).toBe('$2.50');
  });

  it('says how long the entries stay', () => {
    expect(keepText(90)).toBe('Ether deletes an entry after 90 days.');
    expect(keepText(0)).toBe('Ether does not delete entries.');
  });
});
