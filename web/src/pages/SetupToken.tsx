import { useState } from 'react';
import { Link, useNavigate } from '@tanstack/react-router';
import { api, call } from '../api/client';
import { useAct } from '../api/hooks';
import { useIsPhone } from '../lib/format';
import { ErrorLine, Field } from '../ui/bits';
import { tokenNeeds } from '../ui/forms';
import { Back } from '../ui/icons';

/**
 * First run, the other way to connect GitHub (FirstRunToken): a personal
 * access token, what it needs, and why the app is the safer choice.
 */
export function SetupTokenPage() {
  const phone = useIsPhone();
  const navigate = useNavigate();
  const [token, setToken] = useState('');
  const add = useAct(() => call(api.POST('/git', { body: { host: 'github', token: token.trim(), org: null, personal: false } })));
  const save = (
    <button className={'f-btn pri' + (phone ? ' lg' : '')} form="token-form" disabled={!token.trim() || add.blocked}>
      {add.isPending ? 'Checking…' : 'Check and save'}
    </button>
  );
  const page = (
    <form
      id="token-form"
      className="form token-page"
      onSubmit={(e) => {
        e.preventDefault();
        add.mutate(undefined, { onSuccess: () => void navigate({ to: '/' }) });
      }}
    >
      <h1 className="setup-h">Use a token</h1>
      <p className="muted">Paste a GitHub personal access token. Ether uses it as you.</p>
      <Field label="Token">
        <input className="inp" type="password" value={token} onChange={(e) => setToken(e.target.value)} autoComplete="off" autoFocus={!phone} />
      </Field>
      <div className="note-box">
        <b>What the token needs</b>
        {tokenNeeds('github')}
      </div>
      <p className="muted">
        The app is the safer choice: its tokens expire and refresh by themselves. A token stays valid until it expires or you revoke it.
        Ether keeps it as a secret and never puts it in a sandbox.
      </p>
      <p>
        <Link to="/" className="link">
          Connect with the GitHub App instead
        </Link>
      </p>
      <ErrorLine error={add.error} />
      {!phone && <div className="acts">{save}</div>}
    </form>
  );
  const back = (
    <Link to="/" className="c-back">
      <Back />
      Setup
    </Link>
  );
  if (phone) {
    return (
      <>
        <div className="c-nav">{back}</div>
        <div className="scroll" style={{ padding: '4px 20px 16px' }}>
          {page}
        </div>
        <div className="ph-dock">{save}</div>
      </>
    );
  }
  return (
    <div className="f-col scroll" style={{ alignItems: 'center' }}>
      <div className="page" style={{ padding: '40px 24px', gap: 16 }}>
        <div className="token-back">{back}</div>
        {page}
      </div>
    </div>
  );
}
