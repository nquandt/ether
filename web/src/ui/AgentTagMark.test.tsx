import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { AgentTagMark } from './AgentTagMark';

describe('agent-added tag marker', () => {
  it('marks the origin in visible text and for screen readers', () => {
    const html = renderToStaticMarkup(createElement(AgentTagMark));
    expect(html).toContain('aria-label="Added by an agent"');
    expect(html).toContain('>Agent</span>');
  });
});
