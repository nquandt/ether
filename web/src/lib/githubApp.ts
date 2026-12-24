/** The words for how "Create the GitHub App" ended. The node sends a code only. */
const notes: Record<string, { ok?: boolean; title: string; text: string }> = {
  installed: {
    ok: true,
    title: 'The GitHub App is connected.',
    text: 'To let people sign in with GitHub, select "Enable Device Flow" in the settings of the app on GitHub.',
  },
  asked: {
    ok: true,
    title: 'GitHub asked an owner of the organization.',
    text: 'After the owner approves the app, select Refresh next to it in Shared Git.',
  },
  refresh: { ok: true, title: 'You changed the app on GitHub.', text: 'Select Refresh next to the app to read what it covers now.' },
  other_session: {
    title: 'Ether did not connect the GitHub App.',
    text: 'You started in another browser, or you signed out. Sign in and start again here.',
  },
  old: { title: 'Ether did not connect the GitHub App.', text: 'The link from GitHub is too old or not complete. Start again.' },
  used: { title: 'This link from GitHub was used already.', text: 'Look at the connections below. If the app is not there, start again.' },
  not_owner: { title: 'Ether did not connect the GitHub App.', text: 'Only an owner of this Ether can do this.' },
  github: {
    title: 'GitHub did not complete the step.',
    text: 'If the app is in the list, select Install on GitHub. If it is not, start again. The log of the node has the answer of GitHub.',
  },
  store: { title: 'Ether could not save the step.', text: 'Look at the connections, then try again. The log of the node has the cause.' },
};

/** The note for a code in the address, or nothing: for a code that Ether does not know too. */
export function githubAppNote(code: string | undefined) {
  return code && Object.hasOwn(notes, code) ? notes[code] : undefined;
}

interface Conn {
  auth: string;
  person?: string | null;
  owners?: unknown[] | null;
}

/** A GitHub App of this Ether that is on no account yet: it connects nothing. */
export function onNoAccount(c: Conn): boolean {
  return c.auth === 'app' && !c.person && c.owners?.length === 0;
}

export function notInstalled<C extends Conn>(conns: C[]): C | undefined {
  return conns.find(onNoAccount);
}
