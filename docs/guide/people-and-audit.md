# Remove a person and read the audit

For an owner of a team's Ether.

## Remove a person

Open **Settings**, **People and sign-in**, and choose **Remove** next to the person. The dialog lists what happens to this person before you confirm.

**What ends:**

- They are signed out on all devices at once, and they cannot sign in again.
- The tasks that work for them stop.
- They leave all projects. Where they were the only member, you take their place.
- Their own models, Git accounts and Microsoft account go from Ether, with the keys. A key still works at its provider: cancel it there too.
- Schedules and triggers that act as this person stop.

**What stays:**

- Their threads and work in projects, with their name.
- Schedules and triggers of a project with an agent, also when this person made them.
- Their personal space. Nobody else can open it, also not an owner.

If Ether stops in the middle, it goes on by itself. Until all is done, the list says "Ether stops their work".

You cannot remove yourself, and you cannot remove the last owner.

**With Microsoft Entra ID,** take the person out of the group too. Ether refuses their sign-in until an owner lets them back in, but other apps of the group do not.

**Let back in** gives the person their sign-in again. They start with no project and no account.

## Read the audit

Open **Settings**, **Audit**. It lists what the tasks in projects did outside their sandbox:

- **Model calls:** the model, the tokens and the cost.
- **Git calls:** the repository, what was read or pushed, and the result.
- **Network connections:** the host, and if Ether refused it.
- **Ether tools:** what an agent read or changed in Ether with its tools, and why Ether refused a call.

Filter by time, kind, result, person, agent and project. Select an entry for more facts and a link to its thread. **Download CSV** and **Download JSON** give all entries that the filters show.

An entry has no message text, no answer of a model and no key. Personal chats are not in the audit.

The person who made a project finds the audit of that project in the project's **Settings**.

Ether keeps the entries for ever, unless the person who runs the servers set a limit in days (`audit_days`). The Audit page shows the limit. If there is one, download what you need for longer.
