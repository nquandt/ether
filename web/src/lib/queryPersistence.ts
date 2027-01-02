const NEVER_PERSIST = new Set([
  // Run-only data and file text do not belong in the saved query cache.
  'diff',
  'repos',
  'file-text',
  // Audit and removal previews stay on the node.
  'audit',
  'removal',
  // Device state and short-lived sign-in or pairing data.
  'push',
  'copilot-sign-in',
  'github-sign-in',
  'claim-check',
  'pair-start',
  'pairings',
  'pairing',
  // The preview contains private source messages and file names.
  'thread-copy',
]);

/** Whether a successful query may be kept in the browser's persisted cache. */
export function shouldPersistQuery(q: { state: { status: string }; queryKey: readonly unknown[] }): boolean {
  return q.state.status === 'success' && !NEVER_PERSIST.has(String(q.queryKey[0] ?? ''));
}
