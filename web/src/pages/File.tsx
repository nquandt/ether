/**
 * One file that a run saved for people, on its own page or in the panel next
 * to its thread (pages/FilePane.tsx). What is in it is untrusted: a page
 * is in a frame with no origin (`sandbox` without `allow-same-origin`; the
 * answer of the node has the same rule and allows no network), a drawing is
 * only an image, and text is text. The scripts of a page wait for the person:
 * no browser rule stops WebRTC, so a script can send away what is in its page.
 */
import { useMemo, useState, type MouseEvent } from 'react';
import { Link, useCanGoBack, useLocation, useNavigate, useParams, useRouter } from '@tanstack/react-router';
import type { ThreadFile } from '../api/client';
import { useFileText, useSaved, useThread, useThreadFiles } from '../api/hooks';
import { boardOf, namedCanvas, shownName, type Shelf } from '../lib/canvas';
import { contentUrl, hasScripts, prettyJson, savedText, shownAs, sizeText, MAX_SHOWN, versionNumber, versionsOf } from '../lib/files';
import { agoWords, useIsPhone } from '../lib/format';
import { stepsOf } from '../lib/pane';
import { Empty, QueryState, Seg } from '../ui/bits';
import { CanvasView } from '../ui/Canvas';
import { DownloadLink, OpensFiles } from '../ui/files';
import { Back } from '../ui/icons';
import { Markdown } from '../ui/Markdown';
import { Picker } from '../ui/Picker';

export function FilePage() {
  const { space, id, file } = useParams({ from: '/threads/$space/$id/files/$file' });
  const phone = useIsPhone();
  const thread = useThread(space, id).data?.thread;
  const router = useRouter();
  const steps = stepsOf(useLocation({ select: (l) => l.state }));
  const { f, name = 'File', about, versions, body } = useOneFile(space, id, file);
  // A board of a canvas opens here too, one step further from the thread.
  const opens = useMemo(() => ({ beside: false, next: steps ? { files: steps + 1 } : {} }), [steps]);

  const picker = f && versions.length > 1 && <VersionPicker space={space} f={f} versions={versions} />;
  // Back over the files, so the thread is as the person left it. A click that
  // opens a new tab, and a page that no thread opened, use the link.
  const toThread = (e: MouseEvent) => {
    if (!steps || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    e.preventDefault();
    router.history.go(-steps);
  };
  return (
    <div className="f-col">
      {phone ? (
        <>
          <div className="c-nav">
            <BackToThread space={space} id={id} />
            <div className="mid">
              <b role="heading" aria-level={1}>
                {name}
              </b>
              {f && <span>{about}</span>}
            </div>
          </div>
          {f && (
            <div className="fv-acts">
              {picker}
              <span className="grow" />
              <DownloadLink space={space} f={f} label="Download" />
            </div>
          )}
        </>
      ) : (
        <div className="f-head">
          <span className="crumb">
            <Link to="/threads/$space/$id" params={{ space, id }} title="Back to the thread" onClick={toThread}>
              {thread?.title ?? 'Thread'}
            </Link>
            <span className="sep">/</span>
          </span>
          <b role="heading" aria-level={1} title={f && name}>
            {name}
          </b>
          {f && (
            <span className="st">
              <span className="tx">
                {about} · {f.worker} saved it {agoWords(f.created)}
              </span>
            </span>
          )}
          <span className="grow" />
          {picker}
          {f && <DownloadLink space={space} f={f} label="Download" />}
        </div>
      )}
      <OpensFiles.Provider value={opens}>{body}</OpensFiles.Provider>
    </div>
  );
}

/** One version of a file with its other versions, and what to show for it. */
export function useOneFile(space: string, id: string, file: string) {
  const q = useThreadFiles(space, id);
  const { files, shelf } = useSaved(space, id);
  const own = versionsOf(files, file, shelf);
  const f = own.find((v) => v.id === file);
  const versions = own.map((v) => ({ f: v, n: versionNumber(files, v, shelf) }));
  const body = f ? (
    <Content key={f.id} space={space} f={f} files={files} shelf={shelf} />
  ) : q.data && (files.length > 0 || q.data.length === 0) ? (
    <Empty title="This file is not here">
      Ether keeps the newest versions of a file.{' '}
      <Link className="own-link" to="/threads/$space/$id" params={{ space, id }}>
        Open the thread
      </Link>
    </Empty>
  ) : (
    <QueryState q={q} what="the file" />
  );
  return { f, name: f && shownName(f, shelf), about: f && savedText(files, f, shelf, own[0] === f), versions, body };
}

function BackToThread({ space, id }: { space: string; id: string }) {
  const router = useRouter();
  const canGoBack = useCanGoBack();
  return (
    <Link
      to="/threads/$space/$id"
      params={{ space, id }}
      className="c-back"
      aria-label="Back"
      onClick={(e) => {
        if (!canGoBack) return;
        e.preventDefault();
        router.history.back();
      }}
    >
      <Back />
    </Link>
  );
}

/** Another version takes the place of this one: Back goes to the thread. `beside`: in the panel. */
export function VersionPicker({ space, f, versions, beside = false }: { space: string; f: ThreadFile; versions: { f: ThreadFile; n: number }[]; beside?: boolean }) {
  const navigate = useNavigate();
  return (
    <Picker
      label="Version"
      variant="pill"
      value={f.id}
      options={versions.map((v, i) => ({ value: v.f.id, label: `Version ${v.n}`, hint: i === 0 ? 'Newest' : agoWords(v.f.created) }))}
      onChange={(file) => {
        const same = { replace: true, state: true } as const;
        void (beside
          ? navigate({ to: '/threads/$space/$id', params: { space, id: f.thread }, search: { file }, ...same })
          : navigate({ to: '/threads/$space/$id/files/$file', params: { space, id: f.thread, file }, ...same }));
      }}
    />
  );
}

function Content({ space, f, files, shelf }: { space: string; f: ThreadFile; files: readonly ThreadFile[]; shelf: Shelf }) {
  const shown = shownAs(f);
  switch (shown) {
    case 'image':
      return (
        <div className="scroll fv-im">
          <img src={contentUrl(space, f)} alt={f.name} />
        </div>
      );
    case 'page':
      return <PageContent space={space} f={f} board={boardOf(f, shelf)} />;
    case 'markdown':
    case 'text':
      return namedCanvas(f) ? <CanvasContent space={space} f={f} files={files} shelf={shelf} /> : <TextContent space={space} f={f} />;
    case 'large':
      return (
        <Empty title="This file is too large to show">
          Ether shows text up to {sizeText(MAX_SHOWN)}. Download the file to read it.
        </Empty>
      );
    case 'none':
      return <Empty title="Ether cannot show this kind of file">Download it to open it on your device.</Empty>;
  }
}

/** `board`: the page has the size of a board. In a larger window it keeps that size: around it the page has no color. */
function PageContent({ space, f, board }: { space: string; f: ThreadFile; board?: { w: number; h: number } }) {
  const [run, setRun] = useState(false);
  const small = f.size <= MAX_SHOWN;
  const text = useFileText(space, f, small);
  const ask = !run && (!small || (text.data !== undefined && hasScripts(text.data)));
  return (
    <>
      {ask && (
        <div className="fv-ask">
          <p id="fv-why">
            The scripts of this page are off. A script cannot use your account, but it can send what is in this page to another computer.
          </p>
          <button type="button" className="f-btn" aria-describedby="fv-why" onClick={() => setRun(true)}>
            Run the scripts
          </button>
        </div>
      )}
      <div className="fv-room">
        <iframe
          key={String(run)}
          className="fv-page"
          style={board && { maxWidth: board.w, maxHeight: board.h }}
          src={contentUrl(space, f, run ? 'scripts' : undefined)}
          title={f.name}
          sandbox={run ? 'allow-scripts' : ''}
          referrerPolicy="no-referrer"
          allow=""
        />
      </div>
    </>
  );
}

const VIEWS = [
  { value: 'canvas', label: 'Canvas' },
  { value: 'json', label: 'JSON' },
] as const;

/** A `canvas.json`: its boards. One that has another shape is only JSON. */
function CanvasContent({ space, f, files, shelf }: { space: string; f: ThreadFile; files: readonly ThreadFile[]; shelf: Shelf }) {
  const canvas = shelf.read.get(f.id);
  const [view, setView] = useState<'canvas' | 'json'>('canvas');
  if (!canvas) return <TextContent space={space} f={f} />;
  const bar = <Seg label="View" value={view} options={[...VIEWS]} onChange={setView} />;
  if (view === 'canvas') return <CanvasView space={space} f={f} canvas={canvas} files={files} read={shelf.read} bar={bar} />;
  return (
    <>
      <div className="cv-bar">
        <span className="grow" />
        {bar}
      </div>
      <TextContent space={space} f={f} />
    </>
  );
}

function TextContent({ space, f }: { space: string; f: ThreadFile }) {
  const q = useFileText(space, f);
  if (q.data === undefined) return <QueryState q={q} what="the file" />;
  return (
    // A keyboard reaches the text to scroll it.
    <div className="scroll fv-tx" tabIndex={0} role="region" aria-label={f.name}>
      {f.kind === 'markdown' ? (
        <div className="md-msg">
          <Markdown text={q.data} />
        </div>
      ) : (
        <pre>{f.kind === 'json' ? prettyJson(q.data) : q.data}</pre>
      )}
    </div>
  );
}
