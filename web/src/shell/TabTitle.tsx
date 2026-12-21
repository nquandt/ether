import { useEffect } from 'react';
import { useQuery } from '@tanstack/react-query';
import { useLocation, useParams } from '@tanstack/react-router';
import type { MeInfo, Project, ThreadView } from '../api/client';
import { keys } from '../api/hooks';
import { pageOf, tabTitle } from '../lib/title';

/**
 * Sets the title of the browser tab: the thread, project or page, and which
 * Ether it is. It only follows what the pages load (`enabled: false`): it
 * makes no request of its own.
 */
export function TabTitle() {
  const { pathname } = useLocation();
  const { space = '', id = '' } = useParams({ strict: false });
  const page = pathname.split('/')[1];
  const me = useQuery<MeInfo>({ queryKey: keys.me, enabled: false });
  const thread = useQuery<ThreadView>({ queryKey: keys.thread(space, id), enabled: false });
  const projects = useQuery<Project[]>({ queryKey: keys.projects, enabled: false });
  const what =
    page === 'threads'
      ? thread.data?.thread.title
      : page === 'projects'
        ? projects.data?.find((p) => p.id === id)?.name
        : undefined;
  const title = tabTitle(what || pageOf(pathname), me.data?.deployment.name, window.location.host);
  useEffect(() => {
    document.title = title;
  }, [title]);
  return null;
}
