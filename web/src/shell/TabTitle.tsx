import { useEffect, useMemo } from 'react';
import { useLocation, useParams } from '@tanstack/react-router';
import type { Agent, ListedItem, MeInfo, Project, ThreadFile, ThreadView } from '../api/client';
import { keys, useKnown } from '../api/hooks';
import { namedCanvas, parseCanvas } from '../lib/canvas';
import { pageOf, tabTitle } from '../lib/title';

/**
 * Sets the title of the browser tab: the thread, project, agent or page, and which
 * Ether it is. It only follows what the pages load (`useKnown`): it
 * makes no request of its own.
 */
export function TabTitle() {
  const { pathname } = useLocation();
  const { space = '', id = '', item, file } = useParams({ strict: false });
  const page = pathname.split('/')[1];
  const me = useKnown<MeInfo>(keys.me);
  const thread = useKnown<ThreadView>(keys.thread(space, id));
  const files = useKnown<ThreadFile[]>(keys.files(space, id));
  const open = file ? files?.find((f) => f.id === file) : undefined;
  const text = useKnown<string>(keys.fileText(open && namedCanvas(open) ? open.id : ''));
  const canvas = useMemo(() => (text ? parseCanvas(text)?.title : undefined), [text]);
  const projects = useKnown<Project[]>(keys.projects);
  const work = useKnown<ListedItem[]>(keys.work);
  const agents = useKnown<Agent[]>(keys.agents);
  const what =
    page === 'threads'
      ? file
        ? canvas || open?.name
        : thread?.thread.title
      : page === 'projects'
        ? projects?.find((p) => p.id === id)?.name
        : page === 'work'
          ? work?.find((i) => i.id === item)?.title
          : page === 'agents'
            ? agents?.find((a) => a.id === id)?.name
            : undefined;
  const title = tabTitle(what || pageOf(pathname), me?.deployment.name, window.location.host);
  useEffect(() => {
    document.title = title;
  }, [title]);
  return null;
}
