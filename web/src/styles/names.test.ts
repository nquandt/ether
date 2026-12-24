import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';

// One class name, one meaning: `.fl` was the label of a field and also the
// card of a file, so each field label got the border of the card.
test('the label of a field has no rule from another part', () => {
  const css = readFileSync('src/styles/app.css', 'utf8');
  expect(css).toContain('.o .fld .fl {');
  expect(css).not.toMatch(/^\.o \.fl\b(?!-)/m);
});
