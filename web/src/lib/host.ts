/** The name of the git host of a link, for "Open on …". */
export function hostName(url: string): string {
  let h: string;
  try {
    h = new URL(url).hostname.toLowerCase();
  } catch {
    return 'the host';
  }
  if (h === 'github.com' || h.endsWith('.github.com') || h.endsWith('.ghe.com')) return 'GitHub';
  if (h === 'dev.azure.com' || h.endsWith('.visualstudio.com')) return 'Azure DevOps';
  if (h === 'gitlab.com') return 'GitLab';
  return h || 'the host';
}
