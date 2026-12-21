import { useEffect, useRef, useState } from 'react';
import { Alert, Button, CopyButton, Group, Modal, ScrollArea, Table, TextInput, Title } from '@mantine/core';
import { ArrowLeft, Check, ClipboardCopy, Copy, ExternalLink, Eye, FolderOpen, Link2, PencilLine } from 'lucide-react';
import { FINISHED, framePath, loadPreview, thumbnailPath, type Action, type Drafting, type Entry, type Job, type Link, type Preview, type Publicity, type Safety, type Workspace } from './api';
import { ActionControls, safetyOf, UploadMasterSection, useActionFlow } from './actions';
import { AuthImage, IconLink, LabelledLink, MilestoneList, milestoneSummary } from './components';
import { JobStatus, useJobs } from './jobs';
import { TranscriptSection } from './transcript';

type Actions = Workspace['actions'];

/** Artefact kinds the server can preview as text. */
const PREVIEWABLE = new Set(['metadata', 'show_notes', 'chapters', 'tags', 'description', 'captions']);

const ARTEFACT_LABELS: Record<string, string> = {
  metadata: 'Episode record',
  show_notes: 'Show notes',
  edited_video: 'Edited master',
  upload_video: 'Upload master',
  captions: 'Captions (SRT)',
  chapters: 'Chapters',
  tags: 'Tags',
  description: 'Description',
  thumbnail: 'Thumbnail',
};

export function EpisodeView({ item, back, rename, actions }: { item: Entry; back: () => void; rename: () => void; actions: Actions }) {
  const report = item.report;
  const heading = useRef<HTMLHeadingElement>(null);
  const [preview, setPreview] = useState<{ kind: string; label: string } | null>(null);
  const [frame, setFrame] = useState<string | null>(null);
  useEffect(() => { heading.current?.focus(); }, [item.entry.path]);
  const base = report?.base ?? item.entry.base;
  const title = report?.fields.title ?? item.entry.base;
  const captions = report?.artefacts.find(artefact => artefact.kind === 'captions' && artefact.exists);
  const captionsVersion = captions ? `${captions.bytes ?? 0}` : null;

  return <article className="episode-view">
    <Button variant="subtle" leftSection={<ArrowLeft size={16} />} onClick={back}>Episodes</Button>
    <div className="episode-heading">
      <div>
        <Title order={2} tabIndex={-1} ref={heading}>{title}</Title>
        <p><span className="stage-label" data-stage={item.entry.stage}>{item.entry.stage}</span> · {item.entry.date}{report?.fields.guest && ` · ${report.fields.guest}`}</p>
      </div>
      <Group gap="xs">
        {report && <Button variant="default" leftSection={<PencilLine size={16} />} onClick={rename}>Rename</Button>}
        {item.links.youtube.map(link => <IconLink key={link.url} link={link} size="xl" />)}
      </Group>
    </div>
    <p className="path-row"><FolderOpen size={14} aria-hidden="true" /> <span className="path">{item.entry.path}</span>
      <CopyButton value={item.entry.path}>{({ copied, copy }) =>
        <Button variant="subtle" size="compact-sm" onClick={copy} leftSection={copied ? <Check size={14} /> : <Copy size={14} />}>{copied ? 'Copied' : 'Copy path'}</Button>}
      </CopyButton>
    </p>
    {item.error && <Alert color="yellow">{item.error}</Alert>}

    <div className="episode-layout">
      <div className="episode-main">
        {report && <>
          <section aria-labelledby="next-action">
            <h3 id="next-action">Next action</h3>
            <p>{report.next_action}</p>
            <p>Local upload readiness: <span className="status status-label" data-status={report.ready_for_upload ? 'ready' : 'warning'}>{report.ready_for_upload ? 'ready' : 'not ready'}</span>. This is not a remote verification.</p>
          </section>

          <section aria-labelledby="milestones">
            <h3 id="milestones">Milestones</h3>
            <p className="muted">{milestoneSummary(report.milestones)}. Derived from the files on every read; nothing is stored.</p>
            <MilestoneList milestones={report.milestones} />
          </section>

          <UploadMasterSection key={base} item={item} safety={safetyOf(actions, 'audio_process')} />

          <section aria-labelledby="thumbnail">
            <h3 id="thumbnail">Thumbnail</h3>
            {item.thumbnail
              ? <AuthImage className="thumbnail-large" path={thumbnailPath(base)} version={item.thumbnail} alt={`Thumbnail for ${title}`} />
              : <p className="muted">No thumbnail yet. Extract frame candidates with <code>eps thumbnail frames</code>, then compose one with <code>eps thumbnail compose</code>.</p>}
            {item.frames.length > 0 && <>
              <h4>Frame candidates <span className="count">{item.frames.length}</span></h4>
              <ul className="frames">
                {item.frames.map(name => <li key={name}>
                  <button type="button" className="frame" onClick={() => setFrame(name)} aria-label={`Enlarge ${name}`}>
                    <AuthImage path={framePath(base, name)} version={name} alt="" />
                  </button>
                  <span className="muted">{name}</span>
                </li>)}
              </ul>
            </>}
          </section>

          <section aria-labelledby="artefacts">
            <h3 id="artefacts">Artefacts</h3>
            <ScrollArea type="auto"><Table miw={640}><Table.Thead><Table.Tr><Table.Th>Artefact</Table.Th><Table.Th>Status</Table.Th><Table.Th>Bytes</Table.Th><Table.Th>File</Table.Th><Table.Th><span className="visually-hidden">Preview</span></Table.Th></Table.Tr></Table.Thead><Table.Tbody>
              {report.artefacts.map(artefact => {
                const label = ARTEFACT_LABELS[artefact.kind] ?? artefact.kind;
                return <Table.Tr key={artefact.kind}>
                  <Table.Td>{label}</Table.Td>
                  <Table.Td><span className="status status-label" data-status={artefact.exists ? 'present' : 'missing'}>{artefact.exists ? 'Present, not independently verified' : 'Missing'}</span></Table.Td>
                  <Table.Td>{artefact.bytes?.toLocaleString() ?? '-'}</Table.Td>
                  <Table.Td className="path">{artefact.path.split('/').pop()}</Table.Td>
                  <Table.Td>{artefact.exists && PREVIEWABLE.has(artefact.kind) &&
                    <Button variant="default" size="compact-sm" leftSection={<Eye size={14} />} onClick={() => setPreview({ kind: artefact.kind, label })} aria-label={`Preview ${label}`}>Preview</Button>}</Table.Td>
                </Table.Tr>;
              })}
            </Table.Tbody></Table></ScrollArea>
          </section>

          <TranscriptSection base={base} version={captionsVersion} />

          <section aria-labelledby="findings">
            <h3 id="findings">Findings</h3>
            {report.findings.length === 0 ? <p>No findings from local inspection.</p> : <ul>{report.findings.map(finding => <li key={`${finding.code}:${finding.message}`}><strong className="status" data-status={finding.severity}>{finding.severity}: </strong>{finding.message}</li>)}</ul>}
          </section>
        </>}
        <p className="muted">Transcription, chapters, tags and descriptions, lifecycle moves and YouTube publication still run from the command line.</p>
      </div>

      <aside className="tools" aria-labelledby="links-and-tools">
        <h3 id="links-and-tools">Links and tools</h3>
        <LinkGroup title="YouTube" empty="No video ID recorded yet." links={item.links.youtube} copyable="youtube_watch" />
        {item.links.recording.length > 0 && <LinkGroup title="Recording" links={item.links.recording} />}
        {item.links.destinations.length > 0 && <LinkGroup title="Channel destinations" links={item.links.destinations} />}
        <section aria-labelledby="publicity">
          <h4 id="publicity">Publicity</h4>
          {item.links.publicity.length === 0
            ? <p className="muted">No publicity sections in the episode record.</p>
            : item.links.publicity.map(entry => <PublicityItem key={`${base}:${entry.platform}`} base={base} item={entry} actions={actions} />)}
          <p className="muted">Compose opens the platform's own composer with the text filled in. Where a composer cannot be filled in, copy and open copies the text first, for you to paste. Nothing is posted from here: once you have posted, record the post's address.</p>
        </section>
      </aside>
    </div>

    <PreviewModal base={base} preview={preview} close={() => setPreview(null)} />
    <Modal opened={frame !== null} onClose={() => setFrame(null)} title={frame ?? ''} size="80rem">
      {frame && <AuthImage className="frame-large" path={framePath(base, frame)} version={frame} alt={`Frame candidate ${frame}`} />}
    </Modal>
  </article>;
}

/** Links of one kind, with a copy button for the kind that gets pasted elsewhere. */
function LinkGroup({ title, links, empty, copyable }: { title: string; links: Link[]; empty?: string; copyable?: Link['kind'] }) {
  return <section className="link-group">
    <h4>{title}</h4>
    {links.length === 0 ? <p className="muted">{empty}</p> : <ul>{links.map(link => <li key={link.url}>
      <LabelledLink link={link} />
      {link.kind === copyable && <CopyButton value={link.url}>{({ copied, copy }) =>
        <Button variant="subtle" size="compact-sm" onClick={copy} leftSection={copied ? <Check size={14} /> : <Copy size={14} />} aria-label={copied ? 'Copied' : `Copy link: ${link.label}`}>{copied ? 'Copied' : 'Copy link'}</Button>}
      </CopyButton>}
    </li>)}</ul>}
  </section>;
}

function PublicityItem({ item, base, actions }: { item: Publicity; base: string; actions: Actions }) {
  const over = item.max_characters !== null && item.characters > item.max_characters;
  const posted = item.post_url !== null || item.post_date !== null;
  return <div className="publicity" data-platform={item.platform.toLowerCase()}>
    <div className="publicity-heading">
      <strong>{item.platform}</strong>
      {posted
        ? <span className="status status-label" data-status="ready">Posted{item.post_date && ` ${item.post_date}`}</span>
        : <span className="status status-label" data-status="missing">Not posted</span>}
    </div>
    {item.text
      ? <>
        <p className="publicity-text">{item.text}</p>
        <p className="muted">
          <span className={over ? 'status' : undefined} data-status={over ? 'error' : undefined}>
            {item.characters}{item.max_characters !== null && ` / ${item.max_characters}`} characters{item.counting && ` ${item.counting}`}
          </span>
          {item.text_source === 'title_and_link' && ' · no draft in the record; title and watch link'}
        </p>
        <Group gap="xs">
          <CopyButton value={item.text}>{({ copied, copy }) =>
            <Button variant="default" size="compact-sm" onClick={copy} leftSection={copied ? <Check size={14} /> : <Copy size={14} />}>{copied ? 'Copied' : 'Copy text'}</Button>}
          </CopyButton>
          {item.compose && <Button component="a" href={item.compose.url} target="_blank" rel="noopener noreferrer" variant="default" size="compact-sm">{item.compose.label}</Button>}
          {item.paste_into && <CopyAndOpen text={item.text} target={item.paste_into} />}
          {item.post_url && <Button component="a" href={item.post_url.url} target="_blank" rel="noopener noreferrer" variant="subtle" size="compact-sm">View post</Button>}
        </Group>
      </>
      : <p className="muted">No draft yet, and no video ID to share.</p>}
    {item.first_comment && <FirstComment text={item.first_comment} />}
    {item.drafting && !posted && <DraftPost item={item} drafting={item.drafting} base={base}
      safety={safetyOf(actions, item.drafting.kind === 'social' ? 'metadata_social' : 'metadata_archive')} />}
    {item.post_url === null && item.text !== null && <RecordPost item={item} base={base} safety={safetyOf(actions, 'episode_mark_posted')} />}
  </div>;
}

/** The comment that carries the episode link, for a channel that posts the link there. */
function FirstComment({ text }: { text: string }) {
  return <div className="first-comment">
    <span className="publicity-label">First comment</span>
    <p className="publicity-text">{text}</p>
    <CopyButton value={text}>{({ copied, copy }) =>
      <Button variant="default" size="compact-sm" onClick={copy} leftSection={copied ? <Check size={14} /> : <Copy size={14} />}>{copied ? 'Copied' : 'Copy comment'}</Button>}
    </CopyButton>
  </div>;
}

/**
 * A job on this destination that this view did not start: from another tab,
 * or before the episode was reopened.
 */
function useEarlierJob(base: string, section: string, kinds: Action['action'][], own: number | undefined): Job | undefined {
  const { jobs } = useJobs();
  return jobs.find(job => kinds.includes(job.action) && job.episode === base && job.section?.toLowerCase() === section.toLowerCase()
    && !FINISHED.has(job.state) && job.id !== own);
}

const DRAFTING: Action['action'][] = ['metadata_social', 'metadata_archive'];

/**
 * Drafting a destination's post into the record: written by the channel's
 * model for a platform, built from the record for an archive. A draft
 * already there is replaced only from a button that says so.
 */
function DraftPost({ item, drafting, base, safety }: { item: Publicity; drafting: Drafting; base: string; safety: Safety }) {
  const replace = item.text_source === 'draft';
  const action: Action = drafting.kind === 'social'
    ? { action: 'metadata_social', episode: base, task: drafting.task, replace }
    : { action: 'metadata_archive', episode: base, archive: drafting.archive, replace };
  const flow = useActionFlow(action);
  const earlier = useEarlierJob(base, item.platform, DRAFTING, flow.job?.id);
  if (earlier) return <JobStatus job={earlier} cancelLabel="Cancel drafting" />;
  return <ActionControls flow={flow} safety={safety} cancelLabel="Cancel drafting"
    previewLabel={replace ? 'Preview a new draft' : 'Preview drafting'}
    runLabel={replace ? `Replace the ${item.platform} draft` : `Draft the ${item.platform} post`}
    note={replace && <p className="action-note status" data-status="warning">This replaces the draft in the record, with any edits made to it.</p>}
    done={() => <Group gap="sm"><Button variant="subtle" size="compact-sm" onClick={flow.reset}>Draft again</Button></Group>} />;
}

/** Recording the address of a post published by hand. */
function RecordPost({ item, base, safety }: { item: Publicity; base: string; safety: Safety }) {
  const [opened, setOpened] = useState(false);
  const [url, setUrl] = useState('');
  const address = url.trim();
  const action: Action | null = /^https:\/\/\S+$/.test(address)
    ? { action: 'episode_mark_posted', episode: base, destination: item.platform, url: address }
    : null;
  const flow = useActionFlow(action);
  const earlier = useEarlierJob(base, item.platform, ['episode_mark_posted'], flow.job?.id);
  if (earlier) return <JobStatus job={earlier} cancelLabel="Cancel recording" />;
  if (!opened) {
    return <Group gap="xs" className="record-post">
      <Button variant="subtle" size="compact-sm" leftSection={<Link2 size={14} />} onClick={() => setOpened(true)}>Record the post</Button>
    </Group>;
  }
  return <form className="action-form record-post" onSubmit={event => { event.preventDefault(); void flow.preview(); }}>
    {/* Opened by the button just pressed, so focus follows it here. */}
    <TextInput label={`Address of the ${item.platform} post`} placeholder="https://" type="url" inputMode="url" autoComplete="off" autoFocus
      value={url} disabled={flow.locked} onChange={event => setUrl(event.currentTarget.value)} />
    <ActionControls flow={flow} submit safety={safety} previewLabel="Preview" runLabel={`Record the ${item.platform} post`} cancelLabel="Cancel recording"
      incomplete="Paste the post's address, starting https://." />
  </form>;
}

/**
 * For composers that cannot be prefilled (LinkedIn, a Discourse reply):
 * copy the text, then open the page to paste it into. Opening waits for the
 * copy, so a failed copy never leaves an empty composer looking ready.
 */
function CopyAndOpen({ text, target }: { text: string; target: Link }) {
  const [state, setState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const run = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setState('copied');
      window.open(target.url, '_blank', 'noopener,noreferrer');
    } catch {
      setState('failed');
    }
  };
  return <>
    <Button variant="default" size="compact-sm" onClick={() => void run()} leftSection={<ClipboardCopy size={14} />} rightSection={<ExternalLink size={14} aria-hidden="true" />} data-kind={target.kind}>{target.label}</Button>
    {state === 'copied' && <span className="muted" role="status">Copied. Paste it into the page that opened.</span>}
    {state === 'failed' && <span className="status" data-status="error" role="alert">The browser refused to copy. Copy the text above by hand, then <a href={target.url} target="_blank" rel="noopener noreferrer">open the page</a>.</span>}
  </>;
}

function PreviewModal({ base, preview, close }: { base: string; preview: { kind: string; label: string } | null; close: () => void }) {
  const [state, setState] = useState<{ data?: Preview; error?: string }>({});
  useEffect(() => {
    if (!preview) return;
    const controller = new AbortController();
    setState({});
    loadPreview(base, preview.kind, controller.signal)
      .then(data => setState({ data }))
      .catch(failure => { if (!controller.signal.aborted) setState({ error: failure instanceof Error ? failure.message : 'Preview failed.' }); });
    return () => controller.abort();
  }, [base, preview]);
  return <Modal opened={preview !== null} onClose={close} title={preview?.label ?? ''} size="xl">
    {!state.data && !state.error && <p role="status">Reading file…</p>}
    {state.error && <Alert color="red" role="alert">{state.error}</Alert>}
    {state.data && <>
      <Group justify="space-between" mb="sm">
        <span className="muted">{state.data.bytes.toLocaleString()} bytes{state.data.truncated && ' · showing the first 256 KB'}</span>
        <CopyButton value={state.data.text}>{({ copied, copy }) =>
          <Button variant="default" size="compact-sm" onClick={copy} leftSection={copied ? <Check size={14} /> : <Copy size={14} />}>{copied ? 'Copied' : 'Copy'}</Button>}
        </CopyButton>
      </Group>
      <pre className="preview">{state.data.text}</pre>
    </>}
  </Modal>;
}
