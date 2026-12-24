import { useState } from 'react';
import { useNavigate, useSearch } from '@tanstack/react-router';
import type { ListedItem } from '../api/client';
import { useProjects, useThreads, useWork } from '../api/hooks';
import { plural, useIsPhone } from '../lib/format';
import { splitArchived } from '../lib/search';
import { capTodo, workGroups } from '../lib/work';
import { useCtx } from '../shell/me';
import { GoOnce } from '../shell/places';
import { PhoneTop } from '../shell/Shell';
import { Empty, QueryState } from '../ui/bits';
import { ProjectForm } from '../ui/forms';
import { PlacePicker } from '../ui/PlacePicker';
import { PausedView } from './Paused';
import { PhoneWorkList, WorkRow } from './Project';
import { Peek, threadOf } from './WorkItem';

/** Work in the sidebar: the work items of every project, what needs the person first. */
export function WorkPage() {
  const phone = useIsPhone();
  const navigate = useNavigate();
  const search = useSearch({ from: '/work' });
  const { offline } = useCtx();
  const projects = useProjects();
  const threads = useThreads();
  const work = useWork();
  const [showDone, setShowDone] = useState(false);
  const [allTodo, setAllTodo] = useState(false);
  const active = splitArchived(projects.data).active;
  const name = (id: string) => active.find((p) => p.id === id)?.name;

  if (offline && !work.data) return <PausedView />;
  if (projects.data && active.length === 0) {
    return (
      <div className="f-col scroll" style={{ alignItems: 'center' }}>
        {phone && <PhoneTop title="Work" />}
        <div className="page" style={{ padding: phone ? '0 16px 24px' : '56px 24px 40px', gap: 14 }}>
          <h1 style={{ fontSize: 24, fontWeight: 700 }}>No projects yet</h1>
          <p className="muted">Work items live in a project. A project has one or more repositories that the team works on.</p>
          <ProjectForm />
        </div>
      </div>
    );
  }

  const items = (work.data ?? []).filter((i) => name(i.project) && (!search.in || i.project === search.in));
  const tOf = (i: ListedItem) => threadOf(i, threads.data);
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
        <PhoneTop title="Work" place="All projects" />
        <div style={{ flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column', position: 'relative' }}>
          <QueryState q={work} what="the work items" />
          <PhoneWorkList items={items} threadOf={tOf} />
          {none}
          {search.item && <GoOnce key={search.item} to={{ to: '/work/$item', params: { item: search.item } }} />}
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
                    capTodo(g, allTodo).shown.map((i) => (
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
                  {capTodo(g, allTodo).more > 0 && (
                    <button className="f-more w-more" onClick={() => setAllTodo(true)}>
                      {capTodo(g, allTodo).more} more
                    </button>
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
