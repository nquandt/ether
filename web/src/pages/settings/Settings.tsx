import { useParams } from '@tanstack/react-router';
import { useCompany } from '../../api/hooks';
import { initials, useIsPhone } from '../../lib/format';
import { etherPages, shownPage, YOU_PAGES, type SettingsPageId } from '../../lib/settingsPages';
import { useCtx } from '../../shell/me';
import { PhoneTop } from '../../shell/Shell';
import { LogoTile } from '../../ui/Logo';
import { SettingsFrame } from '../../ui/SettingsFrame';
import { AuditPage } from './Audit';
import { GeneralPage, PeoplePage, SharedGitPage, SharedModelsPage, SystemPage } from './Ether';
import { PrivateFeedsPage } from './Feeds';
import { NetworkAccessPage } from './Network';
import { NodesPage } from './Nodes';
import { SandboxesPage } from './Sandbox';
import { UpdatesPage } from './Updates';
import { VoicePage } from './Voice';
import { MyAccountsPage, MyDevicesPage, MyModelsPage, ProfilePage } from './You';

const VIEWS: Record<SettingsPageId, () => React.ReactNode> = {
  profile: ProfilePage,
  'my-models': MyModelsPage,
  'my-accounts': MyAccountsPage,
  'my-devices': MyDevicesPage,
  general: GeneralPage,
  people: PeoplePage,
  'shared-models': SharedModelsPage,
  'shared-git': SharedGitPage,
  'private-packages': PrivateFeedsPage,
  'network-access': NetworkAccessPage,
  sandboxes: SandboxesPage,
  voice: VoicePage,
  nodes: NodesPage,
  system: SystemPage,
  updates: UpdatesPage,
  audit: AuditPage,
};

/**
 * Settings: the pages that are only for this person, and the pages that are
 * for everyone in this Ether, one topic on each (lib/settingsPages.ts).
 */
export function SettingsPage() {
  const { me } = useCtx();
  const { page: asked } = useParams({ strict: false });
  const phone = useIsPhone();
  const shared = etherPages(me.person.owner, useCompany());
  const page = shownPage<SettingsPageId>([...YOU_PAGES, ...shared], asked, phone);
  const View = page && VIEWS[page.id];
  const frame = (
    <SettingsFrame
      label="Settings"
      groups={[
        {
          key: 'you',
          name: 'You',
          who: 'Only for you',
          icon: (
            <span className="f-av" aria-hidden="true">
              {initials(me.person.name)}
            </span>
          ),
          pages: YOU_PAGES,
        },
        { key: 'ether', name: me.deployment.name, who: 'For everyone here', icon: <LogoTile colors={me.deployment.logo} />, pages: shared },
      ]}
      page={page?.id ?? null}
      link={(p) => (p ? { to: '/settings/$page', params: { page: p } } : { to: '/settings' })}
      note="A project and an agent have their settings on their own page."
    >
      {View && <View />}
    </SettingsFrame>
  );
  if (phone) {
    return (
      <>
        <PhoneTop title="Settings" />
        {frame}
      </>
    );
  }
  return (
    <div className="f-col">
      <div className="f-head">
        <b role="heading" aria-level={1}>
          Settings
        </b>
      </div>
      {frame}
    </div>
  );
}
