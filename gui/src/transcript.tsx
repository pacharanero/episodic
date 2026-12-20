import { useEffect, useMemo, useState, type ReactNode } from 'react';
import { Alert, Button, CopyButton, Group, TextInput } from '@mantine/core';
import { Check, Copy, FileText, Search } from 'lucide-react';
import { loadTranscript, type Transcript } from './api';

/**
 * The captions as timestamped passages, read only when asked for because a
 * long episode's transcript is far bigger than the rest of the page.
 * `version` changes when the captions file does, so an open transcript
 * follows a re-run of transcription.
 */
export function TranscriptSection({ base, version }: { base: string; version: string | null }) {
  const [open, setOpen] = useState(false);
  const [state, setState] = useState<{ data?: Transcript; error?: string }>({});
  useEffect(() => {
    if (!open || version === null) return;
    const controller = new AbortController();
    setState({});
    loadTranscript(base, controller.signal)
      .then(data => setState({ data }))
      .catch(failure => { if (!controller.signal.aborted) setState({ error: failure instanceof Error ? failure.message : 'The transcript could not be read.' }); });
    return () => controller.abort();
  }, [base, open, version]);

  return <section aria-labelledby="transcript">
    <h3 id="transcript">Transcript</h3>
    {version === null
      ? <p className="muted">No transcript yet. Transcribe the upload master with <code>eps transcript transcribe</code>.</p>
      : !open && <Button variant="default" leftSection={<FileText size={16} />} onClick={() => setOpen(true)}>Show transcript</Button>}
    {open && version !== null && <>
      {!state.data && !state.error && <p role="status">Reading captions…</p>}
      {state.error && <Alert color="red" role="alert">{state.error}</Alert>}
      {state.data && <TranscriptView data={state.data} hide={() => setOpen(false)} />}
    </>}
  </section>;
}

function TranscriptView({ data, hide }: { data: Transcript; hide: () => void }) {
  const [query, setQuery] = useState('');
  const needle = query.trim().toLowerCase();
  const shown = needle ? data.blocks.filter(block => block.text.toLowerCase().includes(needle)) : data.blocks;
  const plain = useMemo(() => data.blocks.map(block => `[${block.timestamp}] ${block.text}`).join('\n\n'), [data]);
  return <>
    <div className="transcript-toolbar">
      <TextInput label="Find in transcript" leftSection={<Search size={16} />} value={query} onChange={event => setQuery(event.currentTarget.value)} />
      <Group gap="xs">
        <CopyButton value={plain}>{({ copied, copy }) =>
          <Button variant="default" size="compact-sm" onClick={copy} leftSection={copied ? <Check size={14} /> : <Copy size={14} />}>{copied ? 'Copied' : 'Copy transcript'}</Button>}
        </CopyButton>
        <Button variant="subtle" size="compact-sm" onClick={hide}>Hide transcript</Button>
      </Group>
    </div>
    <p className="muted" role="status">
      {needle ? `${shown.length} of ${data.blocks.length} passages match` : `${data.blocks.length} passages, ending at ${data.end_timestamp}`} · from {data.source}
    </p>
    {/* Focusable so the passage list can be scrolled from the keyboard. */}
    <ol className="transcript" tabIndex={0} aria-label="Transcript passages">
      {shown.map(block => <li key={block.start}>
        {block.watch
          ? <a className="timestamp" href={block.watch} target="_blank" rel="noopener noreferrer" aria-label={`Watch from ${block.timestamp} on YouTube`}>{block.timestamp}</a>
          : <span className="timestamp">{block.timestamp}</span>}
        <p>{highlight(block.text, needle)}</p>
      </li>)}
    </ol>
  </>;
}

/** Marks each case-insensitive occurrence of `needle` in `text`. */
function highlight(text: string, needle: string): ReactNode {
  const lower = text.toLowerCase();
  // Lower-casing can change the length of some characters; offsets would drift.
  if (!needle || lower.length !== text.length) return text;
  const parts: ReactNode[] = [];
  let index = 0;
  for (let found = lower.indexOf(needle); found !== -1; found = lower.indexOf(needle, index)) {
    parts.push(text.slice(index, found), <mark key={found}>{text.slice(found, found + needle.length)}</mark>);
    index = found + needle.length;
  }
  parts.push(text.slice(index));
  return parts;
}
