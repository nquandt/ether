import { useSyncExternalStore, type CSSProperties } from 'react';
import { useReach } from '../lib/reach';
import { reauthTarget } from './access';
import { applyUpdate, isPromptVisible, subscribe } from './updater';

const layer: CSSProperties = {
  position: 'fixed',
  top: 'calc(env(safe-area-inset-top, 0px) + 8px)',
  left: 0,
  right: 0,
  zIndex: 1000,
  display: 'flex',
  flexDirection: 'column',
  alignItems: 'center',
  gap: 8,
  width: 'auto',
  background: 'transparent',
  overflow: 'visible',
  pointerEvents: 'none',
};

const card: CSSProperties = {
  margin: '0 12px',
  maxWidth: 560,
  pointerEvents: 'auto',
  boxShadow: 'var(--shadow-pop)',
};

/**
 * The banners above every page: a sign-in that ran out, and a new version
 * that waits because a reload now would lose a draft.
 */
export function Prompts() {
  const reach = useReach();
  const update = useSyncExternalStore(subscribe, isPromptVisible, () => false);
  if (reach !== 'reauth' && !update) return null;
  return (
    <div className="o t-dark" style={layer}>
      {reach === 'reauth' && <ReauthBanner />}
      {update && <UpdatePrompt />}
    </div>
  );
}

/**
 * A sign-in proxy in front of the node stops the calls. "Sign in again" is a
 * top-level load of this same page, which the proxy sends to its login and
 * back. It never starts by itself, so it cannot loop.
 */
function ReauthBanner() {
  return (
    <div className="banner warn" role="alert" style={card}>
      <span style={{ flex: 1 }}>Your sign-in to {window.location.host} expired.</span>
      <button className="btn pri" onClick={() => window.location.assign(reauthTarget(window.location.href))}>
        Sign in again
      </button>
    </div>
  );
}

function UpdatePrompt() {
  return (
    <div className="banner" role="status" aria-live="polite" style={{ ...card, background: 'var(--card)', border: '1px solid var(--border)' }}>
      <span style={{ flex: 1 }}>A new version of Ether is ready.</span>
      <button className="btn pri" onClick={applyUpdate}>
        Reload
      </button>
    </div>
  );
}
