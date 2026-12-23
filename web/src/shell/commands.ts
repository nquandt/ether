import type { useNavigate } from '@tanstack/react-router';
import type { CommandId } from '../lib/shortcuts';

// The shell's window events: the menu items, the palette and the shortcuts
// send them, and the host of each panel listens.
export const PALETTE_EVENT = 'ether:palette';
export const PALETTE_TOGGLE_EVENT = 'ether:palette-toggle';
export const NEW_PROJECT_EVENT = 'ether:new-project';
export const SHORTCUTS_EVENT = 'ether:shortcuts';
export const QUICK_EVENT = 'ether:quick';
export const ASK_EVENT = 'ether:quick-ask';
/** Focuses the composer of the page (the start composer, a thread's). */
export const COMPOSE_EVENT = 'ether:compose';

const send = (name: string) => window.dispatchEvent(new Event(name));

/** Opens the command palette (the search icon of the sidebar and the phone top bar). */
export const openPalette = () => send(PALETTE_EVENT);
/** Opens the New project dialog (the sidebar +, the phone menu, the palette). */
export const openNewProject = () => send(NEW_PROJECT_EVENT);
/** The list of places on a phone: every place, the person's own space, the projects. */
export const PLACES_EVENT = 'ether:places';
export const openPlaces = () => send(PLACES_EVENT);
/** Opens and closes the Keyboard shortcuts sheet. */
export const toggleShortcuts = () => send(SHORTCUTS_EVENT);
/** Opens and closes Quick chat (the floating button, Ctrl+J). */
export const openQuick = () => send(QUICK_EVENT);
/** Opens a new quick chat about this page with `text` sent (the palette's "Ask the Assistant"). */
export const askQuick = (text: string) => window.dispatchEvent(new CustomEvent<string>(ASK_EVENT, { detail: text }));

type Navigate = ReturnType<typeof useNavigate>;

/** A new chat: the start page with its composer focused (the menu item, N, the palette). */
export const newChat = (navigate: Navigate) => void navigate({ to: '/' }).then(() => send(COMPOSE_EVENT));

/**
 * Runs a command of the shortcuts list that needs only the router: the keys
 * and the palette both come here. Returns false for the ones that need more
 * (Check now and the theme, which the palette runs; Send and Close, which
 * the field or the panel handles).
 */
export function runCommand(id: CommandId, navigate: Navigate): boolean {
  const go = (to: '/threads' | '/inbox' | '/work' | '/agents' | '/settings' | '/search') => void navigate({ to });
  switch (id) {
    case 'new-chat':
      newChat(navigate);
      return true;
    case 'new-project':
      openNewProject();
      return true;
    case 'palette':
      send(PALETTE_TOGGLE_EVENT);
      return true;
    case 'quick-chat':
      openQuick();
      return true;
    case 'shortcuts':
      toggleShortcuts();
      return true;
    case 'focus-composer':
      send(COMPOSE_EVENT);
      return true;
    case 'search':
      go('/search');
      return true;
    case 'go-threads':
      go('/threads');
      return true;
    case 'go-inbox':
      go('/inbox');
      return true;
    case 'go-work':
      go('/work');
      return true;
    case 'go-agents':
      go('/agents');
      return true;
    case 'go-nodes':
      void navigate({ to: '/settings/$page', params: { page: 'nodes' } });
      return true;
    case 'go-settings':
      go('/settings');
      return true;
    default:
      return false;
  }
}
