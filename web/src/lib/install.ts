export type InstallOs = 'unix' | 'windows';

/** The OS that the card shows first. A phone gets the Mac command. */
export const installOs = (platform: string): InstallOs => (/^win/i.test(platform) ? 'windows' : 'unix');

/** The command that installs `ether` from the Ether at `origin`. */
export const installCommand = (os: InstallOs, origin: string): string =>
  os === 'windows' ? `irm ${origin}/get/install.ps1 | iex` : `curl -fsSL ${origin}/get/install.sh | sh`;
