import { useId, type ReactNode } from 'react';
import type { Backend, GitConn } from '../../api/client';
import { api, call } from '../../api/client';
import { useAct } from '../../api/hooks';
import { onNoAccount } from '../../lib/githubApp';
import { entraActsAs, gitAuthLabel, ownersText } from '../../lib/settings';
import { useCtx } from '../../shell/me';
import { Confirm, ErrorLine, Field, useConfirm } from '../../ui/bits';
import { useInstallApp } from '../../ui/githubApp';
import { ChevDown, ChevRight, Plus } from '../../ui/icons';
import { Picker } from '../../ui/Picker';
import { PageHead } from '../../ui/SettingsFrame';

/** The top of a page that is only for this person. */
export function YouHead({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <PageHead title={title} scope="you" who="Only for you">
      {children}
    </PageHead>
  );
}

/** The top of a page that is for everyone in this Ether. */
export function EtherHead({ title, children }: { title: string; children?: ReactNode }) {
  const { me } = useCtx();
  return (
    <PageHead
      title={title}
      scope="ether"
      who={`For everyone in ${me.deployment.name}${me.person.owner ? '' : ' · only an owner can change it'}`}
    >
      {children}
    </PageHead>
  );
}

export function EmptyLine({ children }: { children: ReactNode }) {
  return <p className="s-note">{children}</p>;
}

export function AddButton({ open, onClick, children }: { open: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button className="f-btn" aria-expanded={open} onClick={onClick}>
      {!open && <Plus />}
      {open ? 'Cancel' : children}
    </button>
  );
}

/** The default-model picker of a backend (PATCH /backends/{id}). */
export function DefaultModel({ b, canChange }: { b: Backend; canChange: boolean }) {
  const set = useAct((m: string) => call(api.PATCH('/backends/{id}', { params: { path: { id: b.id } }, body: { default_model: m } })));
  if (!canChange || b.models.length < 2) {
    return (
      <p className="s-note">
        Default model: <b>{b.default_model}</b>
      </p>
    );
  }
  return (
    <>
      <Field label="Default model">
        <Picker
          label="Default model"
          value={b.default_model}
          disabled={set.blocked}
          onChange={(m) => set.mutate(m)}
          options={b.models.map((m) => ({ value: m, label: m }))}
        />
      </Field>
      <ErrorLine error={set.error} />
    </>
  );
}

export function ModelList({ models }: { models: string[] }) {
  if (models.length < 2) return null;
  return (
    <div>
      <p className="s-note">All {models.length} models</p>
      <p className="s-models">{models.join(', ')}</p>
    </div>
  );
}

/** A row that opens in place. */
export function ExpandRow({
  title,
  detail,
  open,
  onToggle,
  children,
}: {
  title: string;
  detail: string;
  open: boolean;
  onToggle: () => void;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <div className="s-row">
      <button type="button" className="list-row" aria-expanded={open} aria-controls={id} onClick={onToggle}>
        <span className="t">{title}</span>
        <span className="d">{detail}</span>
        <span className="faint" style={{ display: 'inline-flex', flex: 'none' }}>
          {open ? <ChevDown /> : <ChevRight />}
        </span>
      </button>
      {open && (
        <div className="s-more" id={id}>
          {children}
        </div>
      )}
    </div>
  );
}

function gitDetail(g: GitConn, me: string): { title: string; detail: string } {
  const parts = [g.host === 'github' ? 'GitHub' : 'Azure DevOps'];
  if (g.org) parts.push(g.org);
  if (g.ended) parts.push('Sign-in ended: sign in again');
  else parts.push(g.auth === 'entra' ? entraActsAs() : gitAuthLabel(g.auth));
  const owners = ownersText(g);
  if (owners && !g.ended) parts.push(owners);
  if (g.person) parts.push(g.person === me ? 'Personal · you' : 'Personal');
  return { title: g.login, detail: parts.join(' · ') };
}

/**
 * A Git connection with Remove, after a confirm. `onSignInAgain`: for the
 * person's own GitHub sign-in.
 */
export function GitRow({ g, onSignInAgain, signInBlocked }: { g: GitConn; onSignInAgain?: () => void; signInBlocked?: boolean }) {
  const { me } = useCtx();
  const confirm = useConfirm();
  const del = useAct(() => call(api.DELETE('/git/{id}', { params: { path: { id: g.id } } })));
  const refresh = useAct(() => call(api.POST('/git/{id}/refresh', { params: { path: { id: g.id } } })));
  const install = useInstallApp();
  const row = gitDetail(g, me.person.id);
  const signIn = g.auth === 'user';
  const canRemove = g.person ? g.person === me.person.id : me.person.owner;
  return (
    <div className="s-row">
      <div className="list-row" style={{ cursor: 'default' }}>
        <span className="t">{row.title}</span>
        <span className="d">{row.detail}</span>
        {onSignInAgain && (
          <button type="button" className="f-btn" disabled={signInBlocked} onClick={onSignInAgain}>
            Sign in again
          </button>
        )}
        {canRemove && g.host === 'github' && !g.ended && (
          <button
            type="button"
            className="f-btn"
            title="Read again which accounts and organizations it covers"
            aria-label={`Refresh ${row.title} (${row.detail})`}
            disabled={refresh.blocked}
            onClick={() => refresh.mutate(undefined)}
          >
            Refresh
          </button>
        )}
        {canRemove && (
          <button
            type="button"
            className="f-btn danger"
            aria-label={`${signIn ? 'Sign out of' : 'Remove'} ${row.title} (${row.detail})`}
            disabled={del.blocked}
            onClick={() => confirm.ask('del')}
          >
            {signIn ? 'Sign out' : 'Remove'}
          </button>
        )}
      </div>
      {canRemove && onNoAccount(g) && (
        <div className="app-wait">
          <span className="muted">Not installed yet. Install it on the repos that Ether may use.</span>
          <button
            type="button"
            className="f-btn pri"
            aria-label={`Install ${row.title} on GitHub`}
            disabled={install.blocked}
            onClick={() => install.mutate(g.id)}
          >
            Install on GitHub
          </button>
        </div>
      )}
      <div style={{ padding: confirm.is('del') || del.error || refresh.error || install.error ? '0 16px 12px' : 0 }}>
        <Confirm
          open={confirm.is('del')}
          title={signIn ? `Sign out of GitHub (${row.title})?` : `Remove ${row.title}?`}
          effect={
            signIn
              ? 'Your own threads can no longer read repos or open pull requests with it. Ether forgets its tokens. To revoke them too: GitHub, Settings, Applications.'
              : g.person
                ? 'Your own threads can no longer read repos or open pull requests with it. Ether forgets the token.'
                : 'Projects that use it can no longer push or open pull requests until you connect Git again. Ether forgets the secret.'
          }
          action={signIn ? 'Sign out' : 'Remove'}
          busy={del.blocked}
          onConfirm={() => del.mutate(undefined, { onSettled: confirm.close })}
          onCancel={confirm.close}
        />
        <ErrorLine error={del.error ?? refresh.error ?? install.error} />
      </div>
    </div>
  );
}
