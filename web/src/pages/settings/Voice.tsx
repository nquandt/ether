/** Voice to text: which computer turns speech into text. */
import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { api, call, type S } from '../../api/client';
import { keys, useAct } from '../../api/hooks';
import { ErrorLine, Field, QueryState } from '../../ui/bits';
import { useSpeech } from '../../ui/dictate';
import { Picker } from '../../ui/Picker';
import { Card } from '../../ui/SettingsFrame';
import { EtherHead } from './parts';

const mb = (n: number) => `${Math.round(n / 1e6)} MB`;

/** The state in one line. */
export function speechLine(s: S['SpeechInfo']): string {
  const where = s.node_name ?? 'the chosen computer';
  switch (s.state) {
    case 'off':
      return 'Off. No message box has a microphone.';
    case 'downloading':
      return `${where} downloads the speech model: ${mb(s.done)} of ${mb(s.size)}.`;
    case 'ready':
      return `On. ${where} turns speech into text.`;
    case 'failed':
      return `It does not work on ${where}: ${s.problem ?? 'unknown error'}`;
    case 'away':
      return `${where} does not answer. The microphone comes back when it does.`;
    case 'unsupported':
      return `${where} cannot run the speech model.`;
  }
}

export function VoicePage() {
  const speech = useSpeech(true);
  const nodes = useQuery({ queryKey: keys.speechNodes, queryFn: () => call(api.GET('/speech/nodes')) });
  const [picked, setPicked] = useState<string | null>(null);
  const put = useAct((node: string | null) => call(api.PUT('/speech', { body: { node } })));
  const now = speech.data?.node ?? '';
  const can = (nodes.data ?? []).filter((n) => n.can);
  const here = can.find((n) => n.this_node) ?? can[0];
  const value = picked ?? (now || (here?.id ?? ''));
  const s = speech.data;
  return (
    <>
      <EtherHead title="Voice to text">
        Speak into a message box, on a phone too. One of your computers turns the speech into text. No sound goes to another company. It understands English only for now.
      </EtherHead>
      <Card title="Speech model">
        <QueryState q={speech} what="the state" />
        {s && <p className={s.state === 'failed' ? 'err' : 's-note'} role="status">{speechLine(s)}</p>}
        <div className="form">
          {can.length > 0 ? (
            <Field label="Computer" hint="It must be on when somebody speaks. A fast processor is better; it needs no graphics card.">
              <Picker label="Computer" value={value} onChange={setPicked} options={can.map((n) => ({ value: n.id, label: n.this_node ? `${n.name} (this one)` : n.name }))} />
            </Field>
          ) : (
            nodes.data && <p className="s-note">None of your computers that are on now can run the speech model.</p>
          )}
          <p className="s-note">
            The computer downloads about 500 MB one time, and uses about 1.2 GB of memory while somebody speaks and for five minutes after.
          </p>
          <p className="s-note">Ether keeps no sound. The text is only in the message box until you send it.</p>
        </div>
        <ErrorLine error={put.error ?? nodes.error} />
        <div className="acts">
          {can.length > 0 && (s?.state === 'failed' || value !== now) && (
            <button className="f-btn pri" disabled={put.blocked || !value} onClick={() => put.mutate(value, { onSuccess: () => setPicked(null) })}>
              {value !== now ? (now ? 'Move it to this computer' : 'Turn on') : 'Try again'}
            </button>
          )}
          {now && (
            <button className="f-btn" disabled={put.blocked} onClick={() => put.mutate(null, { onSuccess: () => setPicked(null) })}>
              Turn off and delete the model
            </button>
          )}
        </div>
      </Card>
    </>
  );
}
