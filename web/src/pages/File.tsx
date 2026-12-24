/**
 * One file that a run saved for people. What is in it is untrusted: a page
 * is in a frame with no origin (`sandbox` without `allow-same-origin`; the
 * answer of the node has the same rule and allows no network), a drawing is
 * only an image, and text is text. The scripts of a page wait for the person:
 * no browser rule stops WebRTC, so a script can send away what is in its page.
 */
import { useState } from 'react';
import { Link, useCanGoBack, useNavigate, useParams, useRouter } from '@tanstack/react-router';
import type { ThreadFile } from '../api/client';
import { useFileText, useThread, useThreadFiles } from '../api/hooks';
import { contentUrl, fileText, hasScripts, prettyJson, shownAs, sizeText, MAX_SHOWN, versionsOf } from '../lib/files';
import { agoWords, useIsPhone } from '../lib/format';
import { Empty, QueryState } from '../ui/bits';
import { DownloadLink } from '../ui/files';
import { Back } from '../ui/icons';
import { Markdown } from '../ui/Markdown';
import { Picker } from '../ui/Picker';

export function FilePage() {
  const { space, id, file } = useParams({ from: '/threads/$space/$id/files/$file' });
  const phone = useIsPhone();
  const q = useThreadFiles(space, id);
  const thread = useThread(space, id).data?.thread;
  const versions = versionsOf(q.data ?? [], file);
  const f = versions.find((v) => v.id === file);

  const picker = f && versions.length > 1 && <VersionPicker space={space} f={f} versions={versions} />;
  const body = f ? (
    <Content key={f.id} space={space} f={f} />
  ) : q.data ? (
    <Empty title="This file is not here">
      Ether keeps the newest versions of a file.{' '}
      <Link className="own-link" to="/threads/$space/$id" params={{ space, id }}>
        Open the thread
      </Link>
    </Empty>
  ) : (
    <QueryState q={q} what="the file" />
  );
  return (
    <div className="f-col">
      {phone ? (
        <>
          <div className="c-nav">
            <BackToThread space={space} id={id} />
            <div className="mid">
              <b role="heading" aria-level={1}>
                {f?.name ?? 'File'}
              </b>
              {f && <span>{fileText(f, versions.length)}</span>}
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
            <Link to="/threads/$space/$id" params={{ space, id }} title="Back to the thread">
              {thread?.title ?? 'Thread'}
            </Link>
            <span className="sep">/</span>
          </span>
          <b role="heading" aria-level={1} title={f?.name}>
            {f?.name ?? 'File'}
          </b>
          {f && (
            <span className="st">
              <span className="tx">
                {fileText(f, versions.length)} · {f.worker} saved it {agoWords(f.created)}
              </span>
            </span>
          )}
          <span className="grow" />
          {picker}
          {f && <DownloadLink space={space} f={f} label="Download" />}
        </div>
      )}
      {body}
    </div>
  );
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

/** Another version takes the place of this one: Back goes to the thread. */
function VersionPicker({ space, f, versions }: { space: string; f: ThreadFile; versions: ThreadFile[] }) {
  const navigate = useNavigate();
  return (
    <Picker
      label="Version"
      variant="pill"
      value={f.id}
      options={versions.map((v, i) => ({ value: v.id, label: `Version ${v.version}`, hint: i === 0 ? 'Newest' : agoWords(v.created) }))}
      onChange={(file) => void navigate({ to: '/threads/$space/$id/files/$file', params: { space, id: f.thread, file }, replace: true })}
    />
  );
}

function Content({ space, f }: { space: string; f: ThreadFile }) {
  const shown = shownAs(f);
  switch (shown) {
    case 'image':
      return (
        <div className="scroll fv-im">
          <img src={contentUrl(space, f)} alt={f.name} />
        </div>
      );
    case 'page':
      return <PageContent space={space} f={f} />;
    case 'markdown':
    case 'text':
      return <TextContent space={space} f={f} />;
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

function PageContent({ space, f }: { space: string; f: ThreadFile }) {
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
      <iframe
        key={String(run)}
        className="fv-page"
        src={contentUrl(space, f, run ? 'scripts' : undefined)}
        title={f.name}
        sandbox={run ? 'allow-scripts' : ''}
        referrerPolicy="no-referrer"
        allow=""
      />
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
