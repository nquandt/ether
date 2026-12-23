import { useState } from 'react';
import { Link, useNavigate, useSearch } from '@tanstack/react-router';
import type { WorkItem } from '../api/client';
import { useProjects, useThreads, useWork } from '../api/hooks';
import { letter, plural, useIsPhone } from '../lib/format';
import { splitArchived } from '../lib/search';
import { workGroups } from '../lib/work';
import { spaceName, useCtx } from '../shell/me';
import { useProjectLink } from '../shell/places';
import { PhoneTop } from '../shell/Shell';
import { Empty, QueryState } from '../ui/bits';
import { ProjectForm } from '../ui/forms';
import { PlacePicker } from '../ui/PlacePicker';
import { PausedView } from './Paused';
import { Peek, PhoneWorkList, threadOf, WorkRow } from './Project';

/** Work in the sidebar: the work items of every project, what needs the person first. */
export function WorkPage() {
  const phone = useIsPhone();
  const navigate = useNavigate();
  const search = useSearch({ from: '/work' });
  const { me, offline } = useCtx();
  const projects = useProjects();
  const threads = useThreads();
  const work = useWork();
  const link = useProjectLink();
  const [showDone, setShowDone] = useState(false);
  const active = splitArchived(projects.data).active;
  const name = (id: string) => active.find((p) => p.id === id)?.name;

  if (offline && !work.data) return <PausedView />;
  if (projects.data && active.length === 0) {
    return (
      <div className="f-col scroll" style={{ alignItems: 'center' }}>
        {phone && <PhoneTop />}
        <div className="page" style={{ padding: phone ? '0 16px 24px' : '56px 24px 40px', gap: 14 }}>
          <h1 style={{ fontSize: 24, fontWeight: 700 }}>No projects yet</h1>
          <p className="muted">Work items live in a project. A project has one or more repositories that the team works on.</p>
          <ProjectForm />
        </div>
      </div>
    );
  }

  const items = (work.data ?? []).filter((i) => name(i.project) && (!search.in || i.project === search.in));
  const tOf = (i: WorkItem) => threadOf(i, threads.data);
  const sel = items.find((i) => i.id === search.item);
  const show = (s: { in?: string; item?: string }) => void navigate({ to: '/work', search: { ...search, ...s }, replace: true });
  const open = (item: string) => show({ item });
  const peek = sel && <Peek i={sel} t={tOf(sel)} close={() => show({ item: undefined })} />;
  const none = work.data && items.length === 0 && (
    <Empty title="No work items yet">Open a project to add one.</Empty>
  );

  if (phone) {
    return (
      <>
        <PhoneTop />
        <h1 className="c-title" style={{ padding: '4px 16px 2px' }}>
          Work
        </h1>
        {/* A phone has no sidebar: these are the links to the projects. */}
        <nav className="ph-projs" aria-label="Projects">
          <Link to="/space" className="f-pill soft">
            <span className="l">{letter(me.person.name)}</span>
            {spaceName(me.person.name)}
          </Link>
          {active.map((p) => (
            <Link key={p.id} {...link(p.id)} className="f-pill soft">
              <span className="l">{letter(p.name)}</span>
              {p.name}
            </Link>
          ))}
        </nav>
        <div style={{ flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column', position: 'relative' }}>
          <QueryState q={work} what="the work items" />
          <PhoneWorkList items={items} threadOf={tOf} onOpen={open} />
          {none}
          {peek}
        </div>
      </>
    );
  }

  const left = items.filter((i) => i.state !== 'done').length;
  return (
    <div className="f-col">
      <div className="f-head">
        <b role="heading" aria-level={1}>
          Work
        </b>
        {work.data && <span className="st">{plural(left, 'open item')}</span>}
        <span className="grow" />
        <PlacePicker value={search.in} projects={active} onChange={(p) => show({ in: p, item: undefined })} />
      </div>
      <div style={{ flex: 1, minHeight: 0, display: 'flex', position: 'relative' }}>
        <div className="scroll" style={{ flex: 1, minWidth: 0, padding: '0 0 12px' }}>
          <QueryState q={work} what="the work items" />
          {workGroups(items, tOf).map(
            (g) =>
              g.items.length > 0 && (
                <div key={g.key}>
                  <p className="f-h w-grp">
                    {g.label}
                    <span style={{ fontWeight: 500 }}>{g.items.length}</span>
                  </p>
                  {g.key === 'done' && !showDone ? (
                    <button className="f-more w-more" onClick={() => setShowDone(true)}>
                      Show done items
                    </button>
                  ) : (
                    g.items.map((i) => (
                      <WorkRow
                        key={i.id}
                        i={i}
                        t={tOf(i)}
                        project={name(i.project)}
                        needs={g.key === 'needs'}
                        on={sel?.id === i.id}
                        onOpen={() => open(i.id)}
                      />
                    ))
                  )}
                </div>
              ),
          )}
          {none}
        </div>
        {peek}
      </div>
    </div>
  );
}
