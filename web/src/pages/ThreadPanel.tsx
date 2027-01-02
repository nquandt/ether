/**
 * The side panel of a thread: the plan, what the thread made, what it
 * belongs to, and the facts of the run. On a phone it is a sheet.
 */
import { useState, type FormEvent, type ReactNode } from 'react';
import { useQuery } from '@tanstack/react-query';
import { Link, useNavigate } from '@tanstack/react-router';
import type { HelperInfo, MoveDetails, ThreadFile, ThreadView } from '../api/client';
import { api, ApiError, call, errorText } from '../api/client';
import { copyThreadToProject, readThreadCopyPreview, type ThreadCopyPreview } from '../api/threadCopy';
import { keys, useAgents, useCompany, useNodes, usePeople, useProjects, useThreadTags } from '../api/hooks';
import { useQueryClient } from '@tanstack/react-query';
import { pushedText } from '../lib/branch';
import { shownName, type Shelf } from '../lib/canvas';
import { savedText, sizeText } from '../lib/files';
import { LEVELS, nextLevel, type Level } from '../lib/feed';
import { agoWords, capital, money, plural } from '../lib/format';
import { newCid } from '../lib/outbox';
import { helperLine, helperState, helpersSpend } from '../lib/helpers';
import { hostName } from '../lib/host';
import { outputsOf, type Output } from '../lib/outputs';
import { planMarks, planProgress } from '../lib/plan';
import { allRepos, runBranch, runChanges } from '../lib/repos';
import { isAgentTag, withoutThreadTag } from '../lib/threadTags';
import { spaceName, useCtx } from '../shell/me';
import { AgentTagMark } from '../ui/AgentTagMark';
import { Delta, Dot, PlanList } from '../ui/bits';
import { FileKindIc, FileLink } from '../ui/files';
import { BranchIc, ChevRight, Close, CubeIc, External, FileIc, FolderIc, PrIc, WorkIc } from '../ui/icons';

/** Whether the panel has more to say than the facts of the run: it then opens by itself. */
export function panelContent(v: ThreadView, files: readonly ThreadFile[], shelf: Shelf): boolean {
  return (
    (v.run?.plan.length ?? 0) > 0 ||
    outputsOf(v, files, shelf).length > 0 ||
    v.work_item != null ||
    v.thread.source != null ||
    v.helpers.length > 0 ||
    v.started_from != null ||
    // A view that the browser kept from an older version has no list.
    (v.started?.length ?? 0) > 0
  );
}

export function ThreadPanel({
  v,
  saved,
  shelf,
  close,
  phone,
  openDiff,
  level,
  setLevel,
  state,
  stop,
}: {
  v: ThreadView;
  /** The files that the runs saved for people. */
  saved: readonly ThreadFile[];
  shelf: Shelf;
  close: () => void;
  phone: boolean;
  openDiff: () => void;
  level: Level;
  setLevel: (l: Level) => void;
  /** The dot and the state of the run, on a phone. */
  state: ReactNode;
  /** The Stop button of a live run, on a phone. */
  stop?: ReactNode;
}) {
  const plan = v.run?.plan ?? [];
  const outputs = outputsOf(v, saved, shelf);
  const about = (f: ThreadFile) => ({ name: shownName(f, shelf), text: savedText(saved, f, shelf), canvas: shelf.canvases.has(f.id) });
  const shownPlan = (
    <>
      {plan.length > 0 && v.run && (
        <Section title="Plan" note={`${planProgress(plan)} done`}>
          <PlanBar plan={plan} runState={v.run.state} />
          <PlanList plan={plan} runState={v.run.state} />
        </Section>
      )}
    </>
  );
  if (phone) {
    const files = runChanges(v.run).files.length;
    // The changes have their own button at the end of the sheet.
    const made = outputs.filter((o) => o.kind !== 'changes');
    return (
      <>
        <div className="m-scrim" onClick={close} />
        <div className="m-sheet tp" role="dialog" aria-label="About this thread">
          <span className="m-grab" />
          <div className="rs-h">
            <b>{v.run ? (v.run.number != null ? `Run ${v.run.number}` : 'Run') : 'Thread'}</b>
            <span className="rs-st">{state}</span>
          </div>
          {shownPlan}
          {made.length > 0 && (
            <Section title="Outputs">
              {made.map((o) => (
                <OutputRow space={v.thread.space} key={o.key} o={o} about={about} openDiff={openDiff} />
              ))}
            </Section>
          )}
          <Subagents space={v.thread.space} helpers={v.helpers} />
          <Related v={v} phone />
          <ThreadDetails v={v} />
          <SheetRows v={v} level={level} setLevel={setLevel} />
          {(files > 0 || stop) && (
            <div className="rs-f">
              {files > 0 && (
                <button type="button" className="c-cta quiet" onClick={openDiff}>
                  {plural(files, 'change')}
                </button>
              )}
              {stop}
            </div>
          )}
        </div>
      </>
    );
  }
  const body = (
    <>
      {shownPlan}
      {outputs.length > 0 && (
        <Section title="Outputs">
          {outputs.map((o) => (
            <OutputRow space={v.thread.space} key={o.key} o={o} about={about} openDiff={openDiff} />
          ))}
        </Section>
      )}
      <Subagents space={v.thread.space} helpers={v.helpers} />
      <Related v={v} />
      <ThreadDetails v={v} />
      <Facts v={v} />
    </>
  );
  return (
    <aside className="side-pane narrow" aria-label="About this thread">
      <div className="pane-head">
        <b style={{ fontSize: 14, flex: 1 }}>About this thread</b>
        <button className="f-ib" onClick={close} aria-label="Close" title="Close">
          <Close />
        </button>
      </div>
      <div className="scroll tp">{body}</div>
    </aside>
  );
}

type DetailField = 'title' | 'note' | 'tags' | 'links';

type ThreadLink = NonNullable<ThreadView['thread']['links']>[number];

export function ThreadDetails({ v }: { v: ThreadView }) {
  const query = useQueryClient();
  const navigate = useNavigate();
  const { me } = useCtx();
  const people = usePeople().data ?? [];
  const projectQuery = useProjects();
  const projects = projectQuery.data ?? [];
  const [moveOpen, setMoveOpen] = useState(false);
  const [moveTo, setMoveTo] = useState('');
  const [moveBusy, setMoveBusy] = useState(false);
  const [moveError, setMoveError] = useState<string | null>(null);
  const moveChoices = projects.filter((project) => project.id !== v.thread.project && project.archived == null);
  const [copyOpen, setCopyOpen] = useState(false);
  const [copyTo, setCopyTo] = useState('');
  const [copyKey, setCopyKey] = useState('');
  const [copyVersion, setCopyVersion] = useState(0);
  const [copyBusy, setCopyBusy] = useState(false);
  const [copyError, setCopyError] = useState<string | null>(null);
  const [copyChanged, setCopyChanged] = useState(false);
  const copyChoices = projects.filter((project) => project.archived == null);
  const copyPreview = useQuery({
    enabled: copyOpen && copyTo.length > 0,
    staleTime: 0,
    gcTime: 0,
    queryKey: [...keys.threadCopy(v.thread.space, v.thread.id), copyTo, copyVersion],
    queryFn: () => readThreadCopyPreview(v.thread.space, v.thread.id, copyTo),
  });
  const movePreview = useQuery({
    enabled: moveOpen && moveTo.length > 0,
    // What holds a session changes with its runs: always ask again.
    staleTime: 0,
    gcTime: 0,
    queryKey: keys.threadMove(v.thread.space, v.thread.id, moveTo),
    queryFn: () => call(api.GET('/s/{space}/threads/{id}/move', {
      params: { path: { space: v.thread.space, id: v.thread.id }, query: { to: moveTo } },
    })),
  });
  const tagListId = `thread-tags-${v.thread.id}`;
  const [editing, setEditing] = useState<DetailField | null>(null);
  const tagSuggestions = useThreadTags(v.thread.space, v.project?.id, editing === 'tags').data ?? [];
  const [title, setTitle] = useState(v.thread.title);
  const [note, setNote] = useState(v.thread.note ?? '');
  const [tags, setTags] = useState<string[]>(v.thread.tags ?? []);
  const [tagsBefore, setTagsBefore] = useState<string[]>([]);
  const [links, setLinks] = useState<ThreadLink[]>(v.thread.links ?? []);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const start = (field: DetailField) => {
    setError(null);
    if (field === 'title') setTitle(v.thread.title);
    if (field === 'note') setNote(v.thread.note ?? '');
    if (field === 'tags') {
      setTags(v.thread.tags ?? []);
      setTagsBefore(v.thread.tags ?? []);
    }
    if (field === 'links') setLinks(v.thread.links ?? []);
    setEditing(field);
  };
  const save = async (body: { title?: string; note?: string; tags?: string[]; tags_before?: string[]; links?: ThreadLink[] }) => {
    setBusy(true);
    setError(null);
    try {
      const next = await call(api.PATCH('/s/{space}/threads/{id}', {
        params: { path: { space: v.thread.space, id: v.thread.id } },
        body,
      }));
      query.setQueryData(keys.thread(v.thread.space, v.thread.id), next);
      await Promise.all([
        query.invalidateQueries({ queryKey: keys.threads }),
        query.invalidateQueries({ queryKey: keys.threadTags(v.project?.id ?? v.thread.space) }),
      ]);
      setEditing(null);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const submit = (event: FormEvent, body: { title?: string; note?: string; tags?: string[]; tags_before?: string[]; links?: ThreadLink[] }) => {
    event.preventDefault();
    void save(body);
  };
  const editButton = (field: DetailField, label: string) => (
    <button className="f-btn" type="button" onClick={() => start(field)} aria-label={`Edit ${label.toLowerCase()}`}>Edit</button>
  );
  const names = new Map(people.map((person) => [person.id, person.name]));
  const projectNames = new Map(projects.map((project) => [project.id, project.name]));
  const canMove = !!v.thread.project && !v.thread.helper && moveChoices.length > 0;
  const canCopy = v.thread.space === me.person.space && !v.thread.project && !v.thread.helper && copyChoices.length > 0;
  const openCopy = () => {
    setCopyError(null);
    setCopyChanged(false);
    setCopyTo(copyChoices[0]?.id ?? '');
    setCopyKey(newCid());
    setCopyVersion((version) => version + 1);
    setCopyOpen(true);
  };
  const closeCopy = () => {
    query.removeQueries({ queryKey: keys.threadCopy(v.thread.space, v.thread.id) });
    setCopyOpen(false);
    setCopyTo('');
    setCopyKey('');
    setCopyError(null);
    setCopyChanged(false);
    setCopyVersion((version) => version + 1);
  };
  const copy = async () => {
    const preview = copyPreview.data;
    if (!preview || preview.to !== copyTo || preview.reasons.length > 0 || !copyKey || copyPreview.isFetching) return;
    setCopyBusy(true);
    setCopyError(null);
    setCopyChanged(false);
    try {
      const next = await copyThreadToProject(v.thread.space, v.thread.id, { to: copyTo, print: preview.print, key: copyKey });
      query.setQueryData(keys.thread(next.thread.space, next.thread.id), next);
      query.removeQueries({ queryKey: keys.threadCopy(v.thread.space, v.thread.id) });
      await Promise.all([
        query.invalidateQueries({ queryKey: keys.thread(v.thread.space, v.thread.id), exact: true }),
        query.invalidateQueries({ queryKey: keys.threads }),
        query.invalidateQueries({ queryKey: keys.projects }),
        query.invalidateQueries({ queryKey: ['search'] }),
      ]);
      setCopyOpen(false);
      setCopyTo('');
      setCopyKey('');
      await navigate({ to: '/threads/$space/$id', params: { space: next.thread.space, id: next.thread.id } });
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        setCopyChanged(true);
        setCopyVersion((version) => version + 1);
      } else {
        setCopyError(errorText(e));
      }
    } finally {
      setCopyBusy(false);
    }
  };
  const openMove = () => {
    setMoveError(null);
    setMoveTo(moveChoices[0]?.id ?? '');
    setMoveOpen(true);
  };
  const move = async () => {
    if (!moveTo) return;
    setMoveBusy(true);
    setMoveError(null);
    try {
      const next = await call(api.POST('/s/{space}/threads/{id}/move', {
        params: { path: { space: v.thread.space, id: v.thread.id } },
        body: { to: moveTo },
      }));
      query.setQueryData(keys.thread(v.thread.space, v.thread.id), next);
      await Promise.all([
        // Its subagents moved too.
        query.invalidateQueries({ queryKey: ['thread', v.thread.space] }),
        query.invalidateQueries({ queryKey: keys.threads }),
        query.invalidateQueries({ queryKey: keys.projects }),
        query.invalidateQueries({ queryKey: ['search'] }),
        query.invalidateQueries({ queryKey: keys.inbox }),
      ]);
      setMoveOpen(false);
      setMoveTo('');
    } catch (e) {
      const held = e instanceof ApiError && e.status === 409;
      setMoveError(held ? 'it changed. Read the reasons above.' : errorText(e));
      if (held) {
        await query.invalidateQueries({ queryKey: keys.threadMove(v.thread.space, v.thread.id, moveTo) });
      }
    } finally {
      setMoveBusy(false);
    }
  };
  return (
    <Section title="Title, note and tags">
      <div className="tp-detail">
        <div className="tp-detail-head"><b>Title</b>{editing !== 'title' && editButton('title', 'title')}</div>
        {editing === 'title' ? (
          <form onSubmit={(event) => submit(event, { title })}>
            <input className="inp" aria-label="Thread title" maxLength={200} value={title} onChange={(event) => setTitle(event.target.value)} />
            <DetailActions busy={busy} cancel={() => setEditing(null)} />
          </form>
        ) : <div>{v.thread.title}</div>}
      </div>
      <div className="tp-detail">
        <div className="tp-detail-head"><b>Note</b>{editing !== 'note' && editButton('note', 'note')}</div>
        {editing === 'note' ? (
          <form onSubmit={(event) => submit(event, { note })}>
            <textarea className="inp" aria-label="Thread note" maxLength={4000} rows={4} value={note} onChange={(event) => setNote(event.target.value)} />
            <DetailActions busy={busy} cancel={() => setEditing(null)} />
          </form>
        ) : <div className="tp-detail-note">{v.thread.note || <span className="faint">No note</span>}</div>}
      </div>
      <div className="tp-detail">
        <div className="tp-detail-head"><b>Tags</b>{editing !== 'tags' && editButton('tags', 'tags')}</div>
        {editing === 'tags' ? (
          <form onSubmit={(event) => submit(event, { tags: tags.map((tag) => tag.trim()).filter(Boolean), tags_before: tagsBefore })}>
            {tags.map((tag, index) => (
              <div className="tp-tag-edit" key={index}>
                <input className="inp" aria-label={`Thread tag ${index + 1}`} list={tagListId} maxLength={40} value={tag} onChange={(event) => setTags((old) => old.map((item, i) => i === index ? event.target.value : item))} />
                <button className="f-btn" type="button" aria-label={`Remove tag ${index + 1}`} onClick={() => setTags((old) => old.filter((_, i) => i !== index))}>Remove</button>
              </div>
            ))}
            <datalist id={tagListId}>{tagSuggestions.map((suggestion) => <option key={suggestion.tag} value={suggestion.tag}>{suggestion.count} threads</option>)}</datalist>
            {tags.length < 20 && <button className="f-btn" type="button" onClick={() => setTags((old) => [...old, ''])}>Add tag</button>}
            <small>Up to 20 tags, 40 characters each.</small>
            <DetailActions busy={busy} cancel={() => setEditing(null)} />
          </form>
        ) : <div className="tp-detail-tags">{(v.thread.tags ?? []).length ? (v.thread.tags ?? []).map((tag) => {
          const agentAdded = isAgentTag(v.thread.agent_tags ?? [], tag);
          return <span className="tp-detail-tag" key={tag}>
            <span className="th-tag">{tag}</span>
            {agentAdded && <>
              <AgentTagMark />
              <button className="f-btn tp-agent-remove" type="button" disabled={busy} aria-label={`Remove agent-added tag ${tag}`} onClick={() => void save({ tags: withoutThreadTag(v.thread.tags ?? [], tag), tags_before: v.thread.tags ?? [] })}>×</button>
            </>}
          </span>;
        }) : <span className="faint">No tags</span>}</div>}
      </div>
      <div className="tp-detail">
        <div className="tp-detail-head"><b>Links</b>{editing !== 'links' && editButton('links', 'links')}</div>
        {editing === 'links' ? (
          <form onSubmit={(event) => submit(event, { links: links.filter((link) => link.url.trim() || link.text) })}>
            {links.map((link, index) => (
              <div className="tp-link-edit" key={index}>
                <input className="inp" aria-label={`Link ${index + 1} address`} placeholder="https://…" value={link.url} onChange={(event) => setLinks((old) => old.map((item, i) => i === index ? { ...item, url: event.target.value } : item))} />
                <input className="inp" aria-label={`Link ${index + 1} text`} placeholder="Text (optional)" value={link.text ?? ''} onChange={(event) => setLinks((old) => old.map((item, i) => i === index ? { ...item, text: event.target.value || null } : item))} />
                <button className="f-btn" type="button" aria-label={`Remove link ${index + 1}`} onClick={() => setLinks((old) => old.filter((_, i) => i !== index))}>Remove</button>
              </div>
            ))}
            {links.length < 20 && <button className="f-btn" type="button" onClick={() => setLinks((old) => [...old, { url: '', text: null }])}>Add link</button>}
            <DetailActions busy={busy} cancel={() => setEditing(null)} />
          </form>
        ) : (v.thread.links ?? []).length ? (v.thread.links ?? []).map((link) => (
          <a className="tp-link" key={`${link.url} ${link.text ?? ''}`} href={link.url} target="_blank" rel="noopener noreferrer">
            {link.text || link.url}<External />
          </a>
        )) : <span className="faint">No links</span>}
      </div>
      {canMove && (
        <div className="tp-detail">
          <div className="tp-detail-head"><b>Move to another project</b></div>
          {!moveOpen ? (
            <button type="button" className="f-btn" onClick={openMove}>Move to another project</button>
          ) : (
            <div className="tp-move">
              <label htmlFor={`move-project-${v.thread.id}`}>Project</label>
              <select
                className="inp"
                id={`move-project-${v.thread.id}`}
                value={moveTo}
                disabled={moveBusy}
                onChange={(event) => { setMoveTo(event.target.value); setMoveError(null); }}
              >
                {moveChoices.map((project) => <option key={project.id} value={project.id}>{project.name}</option>)}
              </select>
              {movePreview.isLoading && <p>Checking this move…</p>}
              {movePreview.data && <MovePreview details={movePreview.data} />}
              {movePreview.isError && <p role="alert">Could not check the move: {errorText(movePreview.error)}</p>}
              {moveError && <p role="alert">Could not move this session: {moveError}</p>}
              <div className="tp-detail-actions">
                <button type="button" className="f-btn pri" disabled={moveBusy || !movePreview.data || movePreview.data.reasons.length > 0} onClick={() => void move()}>{moveBusy ? 'Moving…' : 'Move'}</button>
                <button type="button" className="f-btn" disabled={moveBusy} onClick={() => { setMoveOpen(false); setMoveError(null); }}>Cancel</button>
              </div>
            </div>
          )}
        </div>
      )}
      {canCopy && (
        <div className="tp-detail">
          <div className="tp-detail-head"><b>Copy to a project</b></div>
          {!copyOpen ? (
            <button type="button" className="f-btn" onClick={openCopy}>Copy to a project</button>
          ) : (
            <div className="tp-move tp-copy">
              <label htmlFor={`copy-project-${v.thread.id}`}>Project</label>
              <select
                className="inp"
                id={`copy-project-${v.thread.id}`}
                value={copyTo}
                disabled={copyBusy}
                onChange={(event) => {
                  setCopyTo(event.target.value);
                  setCopyKey(newCid());
                  setCopyError(null);
                  setCopyChanged(false);
                  setCopyVersion((version) => version + 1);
                }}
              >
                {copyChoices.map((project) => <option key={project.id} value={project.id}>{project.name}</option>)}
              </select>
              {copyChanged && <p className="tp-copy-changed" role="status" aria-live="polite">{copyPreview.isError ? 'The session changed, but the updated preview could not be loaded.' : copyPreview.isFetching ? 'The session changed. Loading a new preview…' : 'The session changed. Review the refreshed preview before copying.'}</p>}
              {copyPreview.isLoading && <p>Preparing the private preview…</p>}
              {copyPreview.data && copyPreview.data.to === copyTo && <CopyPreview space={v.thread.space} id={v.thread.id} preview={copyPreview.data} />}
              {copyPreview.isError && <p role="alert">Could not prepare the preview: {errorText(copyPreview.error)}</p>}
              {copyError && <p role="alert">Could not copy this session: {copyError}</p>}
              <div className="tp-detail-actions">
                <button
                  type="button"
                  className="f-btn pri"
                  disabled={copyBusy || copyPreview.isFetching || !copyPreview.data || copyPreview.data.to !== copyTo || copyPreview.data.reasons.length > 0}
                  onClick={() => void copy()}
                >
                  {copyBusy ? 'Copying…' : `Copy to ${copyPreview.data?.to === copyTo ? copyPreview.data.to_name : (copyChoices.find((project) => project.id === copyTo)?.name ?? 'project')}`}
                </button>
                <button type="button" className="f-btn" disabled={copyBusy} onClick={closeCopy}>Cancel</button>
              </div>
            </div>
          )}
        </div>
      )}
      {(v.events ?? []).length > 0 && (
        <details className="tp-detail tp-events">
          <summary>Changes</summary>
          {(v.events ?? []).map((event) => (
            <div className="tp-event" key={event.id}>
              <span>{threadEventText(event, names, projectNames)}</span>
              <time>{new Date(event.at).toLocaleString()}</time>
              {event.field !== 'project' && !event.worker && ((event.added ?? []).length > 0 || (event.removed ?? []).length > 0) && <small>{[...(event.added ?? []).map((value) => `+ ${changeText(value)}`), ...(event.removed ?? []).map((value) => `− ${changeText(value)}`)].join(' · ')}</small>}
            </div>
          ))}
        </details>
      )}
      {error && <p role="alert">Could not save the details: {error}</p>}
    </Section>
  );
}

export function CopyPreview({ space, id, preview }: { space: string; id: string; preview: ThreadCopyPreview }) {
  const content = preview.content;
  return (
    <div className="tp-copy-preview">
      <p><b>People who can read this copy:</b> {preview.readers.join(', ') || 'No one listed'}</p>
      <div className="tp-copy-content" role="region" aria-label="Content that will be copied" tabIndex={0}>
        <section className="tp-copy-section">
          <h4>Details</h4>
          <b>{content.title}</b>
          <p>{content.note || <span className="faint">No note</span>}</p>
          <p><b>Tags:</b> {content.tags.join(', ') || 'None'}</p>
          <div className="tp-copy-links">
            {content.links.map((link, index) => <a key={`${link.url}-${index}`} href={link.url} target="_blank" rel="noopener noreferrer">{link.text || link.url}<External /></a>)}
          </div>
        </section>
        <section className="tp-copy-section">
          <h4>Messages</h4>
          {content.messages.map((message, index) => (
            <article className="tp-copy-message" key={`${message.created}-${index}`}>
              <b>{message.author_name}</b><time>{new Date(message.created).toLocaleString()}</time>
              <p>{message.text}</p>
            </article>
          ))}
        </section>
        <section className="tp-copy-section">
          <h4>Saved files</h4>
          {content.files.map((file) => (
            <div className="tp-copy-file" key={file.source_id}>
              <Link to="/threads/$space/$id/files/$file" params={{ space, id, file: file.source_id }}>{file.name}</Link>
              <span>{sizeText(file.size)}</span>
            </div>
          ))}
          {content.files.length === 0 && <p>No saved files</p>}
        </section>
      </div>
      <p>Commands and their output do not go along. Your original stays private.</p>
      {preview.kept_changes && <p>Changes that are not pushed do not go along.</p>}
      {preview.not_going.length > 0 && <p><b>Also not copied:</b> {preview.not_going.join(', ')}</p>}
      {preview.reasons.length > 0 && <ul role="alert">{preview.reasons.map((reason) => <li key={reason}>{reason}</li>)}</ul>}
    </div>
  );
}

export function MovePreview({ details }: { details: MoveDetails }) {
  return (
    <div className="tp-move-preview">
      <p><b>People who can read this session after the move:</b> {details.readers.join(', ') || 'No one listed'}</p>
      {details.missing_repositories.length > 0 && (
        <p><b>Repositories the new project does not have:</b> {details.missing_repositories.map((repo) => `${repo.host}: ${repo.name}`).join(', ')}</p>
      )}
      {details.subagents > 0 && <p>{details.subagents} subagent {details.subagents === 1 ? 'session moves' : 'sessions move'} too.</p>}
      <p>The kept sandbox is deleted.</p>
      {details.reasons.length > 0 && <ul role="alert">{details.reasons.map((reason) => <li key={reason}>{reason}</li>)}</ul>}
    </div>
  );
}

export function threadEventText(
  event: NonNullable<ThreadView['events']>[number],
  names: ReadonlyMap<string, string>,
  projects: ReadonlyMap<string, string> = new Map(),
): string {
  if (event.field === 'project') {
    const from = String((event.removed ?? [])[0] ?? '');
    const to = String((event.added ?? [])[0] ?? '');
    return `${names.get(event.who ?? '') ?? 'Someone'} moved this session from ${projects.get(from) ?? 'another project'} to ${projects.get(to) ?? 'another project'}`;
  }
  if (event.field === 'copied') return `${names.get(event.who ?? '') ?? 'Someone'} copied this session from their own space`;
  return event.worker
    ? `${event.worker} added ${(event.added ?? []).map(changeText).join(', ')}`
    : `${names.get(event.who ?? '') ?? 'Someone'} changed ${event.field}`;
}

/** A tag, or the text and the address of a link, in the list of changes. */
export function changeText(value: unknown): string {
  if (typeof value === 'string') return value;
  const { url, text } = (value ?? {}) as { url?: string; text?: string | null };
  return [text, url].filter(Boolean).join(' ');
}

function DetailActions({ busy, cancel }: { busy: boolean; cancel: () => void }) {
  return <div className="tp-detail-actions"><button className="f-btn pri" type="submit" disabled={busy}>{busy ? 'Saving…' : 'Save'}</button><button className="f-btn" type="button" disabled={busy} onClick={cancel}>Cancel</button></div>;
}

function Subagents({ space, helpers }: { space: string; helpers: HelperInfo[] }) {
  if (helpers.length === 0) return null;
  return (
    <Section title="Subagents">
      {helpers.map((h) => (
        <Link key={h.id} className="tp-r" to="/threads/$space/$id" params={{ space, id: h.id }}>
          <span className="i"><Dot tone={helperState(h).tone} /></span>
          <span className="tx">
            <span className="t">{h.title}</span>
            <span className="d">{helperLine(h)}</span>
          </span>
          <span className="go"><ChevRight /></span>
        </Link>
      ))}
    </Section>
  );
}

function Section({ title, note, children }: { title: string; note?: string; children: ReactNode }) {
  return (
    <section className="tp-s">
      <h2>
        {title}
        {note && <span>{note}</span>}
      </h2>
      {children}
    </section>
  );
}

/** One short bar for each step of a plan, as on the ThreadPhone board. */
export function PlanBar({ plan, runState }: { plan: { state: string }[]; runState: string }) {
  return (
    <span className="plan-bar" aria-hidden="true">
      {planMarks(plan, runState).map((mark, i) => (
        <span key={i} className={mark} />
      ))}
    </span>
  );
}

function OutputRow({ space, o, about, openDiff }: { space: string; o: Output; about: (f: ThreadFile) => { name: string; text: string; canvas: boolean }; openDiff: () => void }) {
  switch (o.kind) {
    case 'pr':
      return (
        <a className="tp-r" href={o.url} target="_blank" rel="noreferrer" title={`Open on ${o.host}`}>
          <span className="i">
            <PrIc />
          </span>
          <span className="tx">
            <span className="t">{o.title}</span>
            <span className="d">
              #{o.number}
              {o.repo && ` · ${o.repo}`} · {o.host}
            </span>
            <span className="d s">
              <Dot tone={o.tone} />
              {[o.state, ...o.notes].join(' · ')}
            </span>
          </span>
          <span className="go">
            <External />
          </span>
        </a>
      );
    case 'file':
      return (
        <FileLink space={space} f={o.file} className="tp-r">
          <span className="i">
            <FileKindIc f={o.file} canvas={about(o.file).canvas} />
          </span>
          <span className="tx">
            <span className="t">{about(o.file).name}</span>
            <span className="d">{about(o.file).text}</span>
          </span>
          <span className="go">
            <ChevRight />
          </span>
        </FileLink>
      );
    case 'changes':
      return (
        <button type="button" className="tp-r" onClick={openDiff}>
          <span className="i">
            <FileIc />
          </span>
          <span className="tx">
            <span className="t">{plural(o.files, 'file')} changed</span>
            <span className="d s">
              <Delta {...o} />
            </span>
          </span>
          <span className="go">
            <ChevRight />
          </span>
        </button>
      );
  }
}

const ITEM_STATE: Record<string, string> = { todo: 'Todo', doing: 'In progress', review: 'In review', done: 'Done' };

type StartedThread = ThreadView['started'][number];

const THREAD_STATE: Record<StartedThread['state'], string> = {
  idle: 'Idle',
  running: 'Running',
  needs_you: 'Needs you',
  failed: 'Failed',
  done: 'Done',
};

/** What the thread belongs to, came from, or started. On a phone, the rows of the run show the branch. */
export function Related({ v, phone = false }: { v: ThreadView; phone?: boolean }) {
  const { me } = useCtx();
  const branch = runBranch(v.run);
  const src = v.thread.source;
  return (
    <Section title="Related">
      {v.project ? (
        <Link className="tp-r one" to="/projects/$id/$tab" params={{ id: v.project.id, tab: 'work' }} search={{}}>
          <RelatedText icon={<CubeIc size={16} />} text={v.project.name} note="Project" />
        </Link>
      ) : (
        <Link className="tp-r one" to="/space">
          <RelatedText icon={<FolderIc size={16} />} text={spaceName(me.person.name)} note="Private" />
        </Link>
      )}
      {v.work_item && (
        <Link
          className="tp-r one"
          to="/projects/$id/$tab"
          params={{ id: v.work_item.project, tab: 'work' }}
          search={{ view: 'list', item: v.work_item.id }}
          title={v.work_item.title}
        >
          <RelatedText icon={<WorkIc size={16} />} text={`${v.work_item.key} · ${v.work_item.title}`} note={ITEM_STATE[v.work_item.state] ?? ''} />
        </Link>
      )}
      {src && (
        <a className="tp-r one" href={src.url} target="_blank" rel="noreferrer">
          <RelatedText
            icon={<External size={16} />}
            text={`${src.kind === 'issue' ? 'Issue' : 'PR'} #${src.number} · ${src.repo}`}
            note={src.host === 'azure_devops' ? 'Azure DevOps' : hostName(src.url)}
          />
        </a>
      )}
      {v.started_from &&
        (v.started_from.private ? (
          <span className="tp-r one">
            <RelatedText
              icon={<FolderIc size={16} />}
              text={v.started_from.copy ? 'Copied from a private session' : 'Started from a private chat'}
              note=""
            />
          </span>
        ) : v.started_from.space && v.started_from.id ? (
          <Link className="tp-r one" to="/threads/$space/$id" params={{ space: v.started_from.space, id: v.started_from.id }}>
            <RelatedText
              icon={<ChevRight />}
              text={`${v.started_from.copy ? 'Copied from' : 'Started from'} ${v.started_from.title ?? 'chat'}`}
              note=""
            />
          </Link>
        ) : (
          <span className="tp-r one">
            <RelatedText
              icon={<FolderIc size={16} />}
              text={`${v.started_from.copy ? 'Copied from' : 'Started from'} ${v.started_from.title ?? 'chat'}`}
              note=""
            />
          </span>
        ))}
      {v.started?.map((started) => (
        <Link key={`${started.space}/${started.id}`} className="tp-r one" to="/threads/$space/$id" params={{ space: started.space, id: started.id }}>
          <RelatedText
            icon={<ChevRight />}
            text={started.copy ? `Copied to ${started.project_name ?? started.title}` : `Started ${started.title}`}
            note={THREAD_STATE[started.state]}
          />
        </Link>
      ))}
      {branch && !phone && (
        <span className="tp-r one" title={branch}>
          <RelatedText icon={<BranchIc size={16} />} text={branch} note="Branch" code />
        </span>
      )}
    </Section>
  );
}

function RelatedText({ icon, text, note, code }: { icon: ReactNode; text: string; note: string; code?: boolean }) {
  return (
    <>
      <span className="i">{icon}</span>
      <span className={'t' + (code ? ' mono' : '')}>{text}</span>
      <span className="n">{note}</span>
    </>
  );
}

/** Who the run acts as, in the words of the page. */
function useActsAs(v: ThreadView): { agent: string | null; as: string | null; month: string | null } {
  const { me } = useCtx();
  const agents = useAgents();
  const acts = v.run?.acts_as;
  if (acts?.kind !== 'agent') return { agent: null, as: acts?.person === me.person.id ? 'you' : null, month: null };
  const a = agents.data?.find((x) => x.id === acts.agent);
  const month = a && a.budget_cents > 0 ? `${a.name} this month: ${money(a.spent_cents)} of ${money(a.budget_cents)}` : null;
  return { agent: acts.agent, as: a?.agent_id?.user ?? null, month };
}

/** The run on the sheet of a phone: a row for each fact that a person needs there. */
function SheetRows({ v, level, setLevel }: { v: ThreadView; level: Level; setLevel: (l: Level) => void }) {
  const company = useCompany();
  const nodes = useNodes();
  const acts = useActsAs(v);
  const { run } = v;
  const branch = runBranch(run);
  const pushed = pushedText(run);
  const node = nodes.data?.nodes.find((n) => n.name === run?.holder_name);
  return (
    <div className="rs-rows">
      {run &&
        (acts.agent ? (
          <Link className="rs-r" to="/agents/$id" params={{ id: acts.agent }}>
            <Fact k="Agent" go>
              {run.worker}
              {acts.as && ` · acts as ${acts.as}`}
            </Fact>
          </Link>
        ) : (
          <div className="rs-r">
            <Fact k="Agent">
              {run.worker}
              {acts.as && ` · acts as ${acts.as}`}
            </Fact>
          </div>
        ))}
      {run && (
        <div className="rs-r">
          <Fact k="Spend" more={helpersSpend(v.helpers ?? []) ?? acts.month}>
            {money(run.spent_cents)} · {run.model}
          </Fact>
        </div>
      )}
      {run?.holder_name && company === false && (
        <div className="rs-r">
          <Fact k="Node">
            {run.holder_name}
            {node && !node.online && ' · offline'}
          </Fact>
        </div>
      )}
      {branch && (
        <div className="rs-r">
          <Fact k="Branch" more={pushed}>
            <span className="mono">{branch}</span>
          </Fact>
        </div>
      )}
      <button type="button" className="rs-r" onClick={() => setLevel(nextLevel(level))} aria-label="Detail of the steps">
        <Fact k="Steps">{LEVELS.find((l) => l.value === level)?.label}</Fact>
      </button>
    </div>
  );
}

function Fact({ k, more, go, children }: { k: string; more?: string | null; go?: boolean; children: ReactNode }) {
  return (
    <>
      <span className="k">{k}</span>
      <span className="v">
        <span>{children}</span>
        {more && <span className="m">{more}</span>}
      </span>
      {go && (
        <span className="go">
          <ChevRight />
        </span>
      )}
    </>
  );
}

/** The facts of the run, as pairs. */
function Facts({ v }: { v: ThreadView }) {
  const company = useCompany();
  const run = v.run;
  const rows: [string, string][] = [];
  const repos = run?.repos ?? v.thread.repos ?? [];
  if (repos.length > 0) rows.push([repos.length > 1 ? 'Repos' : 'Repo', allRepos(repos)]);
  if (run) {
    rows.push(['Worker', run.worker]);
    const pushed = pushedText(run);
    if (pushed) rows.push(['Pushed', capital(pushed)]);
    rows.push(['Model', run.model]);
    if (run.holder_name && !company) rows.push(['Node', run.holder_name]);
    rows.push(['Spent', [money(run.spent_cents), helpersSpend(v.helpers ?? [])].filter(Boolean).join(' ')]);
    rows.push(['Tokens', run.tokens.toLocaleString()]);
    rows.push(['Step', String(run.step)]);
    rows.push(['Started', capital(agoWords(run.started))]);
  }
  if (rows.length === 0) return null;
  return (
    <Section title="Details">
      <div className="f-kv">
        {rows.map(([k, val]) => [
          <span key={k}>{k}</span>,
          <span key={k + 'v'} title={val}>
            {val}
          </span>,
        ])}
      </div>
    </Section>
  );
}
