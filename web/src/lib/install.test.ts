import { expect, test } from 'vitest';
import { installCommand, installOs } from './install';

test('the command is for the OS and from this Ether', () => {
  expect(installOs('Win32')).toBe('windows');
  expect(installOs('MacIntel')).toBe('unix');
  expect(installOs('iPhone')).toBe('unix');
  expect(installCommand('unix', 'https://e.test')).toBe('curl -fsSL https://e.test/get/install.sh | sh');
  expect(installCommand('windows', 'https://e.test')).toBe('irm https://e.test/get/install.ps1 | iex');
});
