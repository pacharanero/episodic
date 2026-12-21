import { useEffect, useState, type ReactNode } from 'react';
import { Alert, Button, Group, Modal, Radio, TextInput } from '@mantine/core';
import { Eye, Play, RotateCcw } from 'lucide-react';
import { FINISHED, planAction, startJob, type Action, type Entry, type Job, type NewEpisodePlan, type Plan, type RenamePlan, type Safety } from './api';
import { formatBytes, formatDateTime, messageOf } from './format';
import { CommandLine, JobStatus, SafetyLabel, useJobs } from './jobs';
import { isSkipped, PlanSummary, RenameWarnings } from './summaries';

/** Longest title or guest name the server accepts. */
const TEXT_LIMIT = 300;

type Step =
  | { kind: 'idle' }
  | { kind: 'planning'; key: string }
  | { kind: 'planned'; key: string; plan: Plan }
  | { kind: 'refused'; key: string; message: string }
  | { kind: 'starting'; plan: Plan }
  | { kind: 'started'; plan: Plan; id: number; at: number };

/**
 * One action's dry run, then its run as a job. A preview belongs to the
 * inputs it was made from: changing them discards it, so what runs is what
 * was previewed. `action` is null until the inputs are complete.
 */
export function useActionFlow(action: Action | null) {
  const { jobs, loadedAt, track } = useJobs();
  const key = action ? JSON.stringify(action) : null;
  const [step, setStep] = useState<Step>({ kind: 'idle' });
  const current: Step = step.kind === 'starting' || step.kind === 'started' || ('key' in step && step.key === key) ? step : { kind: 'idle' };
  const job = current.kind === 'started' ? jobs.find(item => item.id === current.id) : undefined;
  // Listed before it was started, yet missing after: the server restarted.
  const lost = current.kind === 'started' && !job && loadedAt > current.at;
  // Inputs unlock only to try again; a finished run is not repeated by accident.
  const retry = lost || job?.state === 'failed' || job?.state === 'cancelled';
  const locked = current.kind === 'starting' || (current.kind === 'started' && !retry);

  const preview = async () => {
    if (!action || !key || locked) return;
    setStep({ kind: 'planning', key });
    let next: Step;
    try {
      next = { kind: 'planned', key, plan: await planAction(action) };
    } catch (failure) {
      next = { kind: 'refused', key, message: messageOf(failure, 'The dry run could not be completed.') };
    }
    setStep(now => (now.kind === 'planning' && now.key === key ? next : now));
  };
  const run = async () => {
    if (current.kind !== 'planned' || !action || !key) return;
    const plan = current.plan;
    setStep({ kind: 'starting', plan });
    try {
      const id = await startJob(action);
      setStep({ kind: 'started', plan, id, at: Date.now() });
      track(id);
    } catch (failure) {
      setStep({ kind: 'refused', key, message: messageOf(failure, 'The job could not be started.') });
    }
  };
  const reset = () => setStep({ kind: 'idle' });
  return { step: current, job, lost, retry, locked, ready: action !== null, preview, run, reset };
}

type Flow = ReturnType<typeof useActionFlow>;

/**
 * The buttons and messages of an action flow: preview, the dry run's plan,
 * the named run button with its safety class, then the job as it runs.
 */
export function ActionControls({ flow, previewLabel, runLabel, cancelLabel, safety, incomplete = '', submit = false, note, done }: {
  flow: Flow;
  previewLabel: string;
  runLabel: string;
  cancelLabel: string;
  safety: Safety;
  /** Why the preview button is disabled while the inputs are incomplete. */
  incomplete?: string;
  /** The preview button submits its form, so Enter previews. Enter never runs. */
  submit?: boolean;
  /** Said under the dry run, just before the run button. */
  note?: ReactNode;
  /** Controls to offer once the job has succeeded. */
  done?: (job: Job) => ReactNode;
}) {
  const { step, job } = flow;
  const plan = step.kind === 'planned' || step.kind === 'starting' || step.kind === 'started' ? step.plan : null;
  const skipped = plan !== null && isSkipped(plan);
  return <div className="action-flow">
    {(step.kind === 'idle' || step.kind === 'planning' || step.kind === 'refused') && <Group gap="sm">
      <Button type={submit ? 'submit' : 'button'} variant="default" leftSection={<Eye size={16} />} loading={step.kind === 'planning'} disabled={!flow.ready}
        onClick={submit ? undefined : () => void flow.preview()}>{previewLabel}</Button>
      {!flow.ready && <span className="muted">{incomplete}</span>}
    </Group>}
    {step.kind === 'refused' && <Alert color="red" role="alert" title="Not started">{step.message}</Alert>}
    {plan && <div className="plan">
      <h4>Dry run</h4>
      <PlanSummary plan={plan} />
      <CommandLine command={plan.command} />
    </div>}
    {(step.kind === 'planned' || step.kind === 'starting') && !skipped && <>
      {note}
      <Group gap="sm">
        <Button variant="filled" leftSection={<Play size={16} />} loading={step.kind === 'starting'} onClick={() => void flow.run()}>{runLabel}</Button>
        <SafetyLabel safety={safety} />
      </Group>
    </>}
    {step.kind === 'started' && (job
      ? <JobStatus job={job} cancelLabel={cancelLabel} />
      : flow.lost
        ? <Alert color="yellow" role="alert">This job is no longer listed. The eps gui server may have restarted; check the episode folder before running it again.</Alert>
        : <p className="muted" role="status">Starting…</p>)}
    {job?.state === 'succeeded' && done?.(job)}
    {flow.retry && <Group gap="sm"><Button variant="default" leftSection={<RotateCcw size={16} />} onClick={flow.reset}>Preview again</Button></Group>}
  </div>;
}

/** The safety class the server reported for an action. */
export function safetyOf(actions: { action: Action['action']; safety: Safety }[], name: Action['action']): Safety {
  return actions.find(item => item.action === name)?.safety ?? 'local_write';
}

export function NewEpisodeDialog({ opened, close, open, safety }: { opened: boolean; close: () => void; open: (path: string) => void; safety: Safety }) {
  return <Modal opened={opened} onClose={close} title="New episode" size="lg">
    {opened && <NewEpisodeForm close={close} open={open} safety={safety} />}
  </Modal>;
}

function NewEpisodeForm({ close, open, safety }: { close: () => void; open: (path: string) => void; safety: Safety }) {
  const [date, setDate] = useState('');
  const [title, setTitle] = useState('');
  const [guest, setGuest] = useState('');
  const action: Action | null = date && title.trim()
    ? { action: 'episode_new', date, title: title.trim(), ...(guest.trim() ? { guest: guest.trim() } : {}) }
    : null;
  const flow = useActionFlow(action);
  return <form className="action-form" onSubmit={event => { event.preventDefault(); void flow.preview(); }}>
    <TextInput type="date" label="Episode date" required value={date} disabled={flow.locked} onChange={event => setDate(event.currentTarget.value)} />
    <TextInput label="Title" required maxLength={TEXT_LIMIT} value={title} disabled={flow.locked} onChange={event => setTitle(event.currentTarget.value)} />
    <TextInput label="Guest" description="Optional" maxLength={TEXT_LIMIT} value={guest} disabled={flow.locked} onChange={event => setGuest(event.currentTarget.value)} />
    <ActionControls flow={flow} submit previewLabel="Preview" runLabel="Create episode" cancelLabel="Cancel" safety={safety}
      incomplete="Enter a date and a title to preview the folder."
      done={job => <Group gap="sm">
        <Button variant="default" onClick={() => { open((job.result as NewEpisodePlan).episode_path); close(); }}>Open episode</Button>
        <Button variant="subtle" onClick={close}>Close</Button>
      </Group>} />
  </form>;
}

export function RenameDialog({ item, close, safety }: { item: Entry | null; close: () => void; safety: Safety }) {
  return <Modal opened={item !== null} onClose={close} title="Rename episode" size="lg">
    {item && <RenameForm item={item} close={close} safety={safety} />}
  </Modal>;
}

/**
 * A new title, a new date, or both. Only what changed is sent, so changing
 * the date alone keeps the folder's slug even where it no longer matches
 * the title.
 */
function RenameForm({ item, close, safety }: { item: Entry; close: () => void; safety: Safety }) {
  const base = item.report?.base ?? item.entry.base;
  const currentTitle = item.report?.fields.title ?? '';
  const currentDate = item.entry.date ?? '';
  const [title, setTitle] = useState(currentTitle);
  const [date, setDate] = useState(currentDate);
  const newTitle = title.trim() && title.trim() !== currentTitle ? title.trim() : undefined;
  const newDate = date && date !== currentDate ? date : undefined;
  const action: Action | null = newTitle || newDate
    ? { action: 'episode_rename', episode: base, ...(newTitle ? { title: newTitle } : {}), ...(newDate ? { date: newDate } : {}) }
    : null;
  const flow = useActionFlow(action);
  const planned = flow.step.kind === 'planned' || flow.step.kind === 'starting' ? flow.step.plan.plan as RenamePlan : null;
  return <form className="action-form" onSubmit={event => { event.preventDefault(); void flow.preview(); }}>
    <p>The folder and the files named for the episode take the new name, and the record and show notes follow. Nothing changes on YouTube.</p>
    <TextInput label="Title" required maxLength={TEXT_LIMIT} value={title} disabled={flow.locked} onChange={event => setTitle(event.currentTarget.value)} />
    <TextInput type="date" label="Episode date" required value={date} disabled={flow.locked} onChange={event => setDate(event.currentTarget.value)} />
    <ActionControls flow={flow} submit previewLabel="Preview" runLabel="Rename episode" cancelLabel="Cancel" safety={safety}
      incomplete="Change the title or the date to preview the rename."
      note={planned && <RenameWarnings rename={planned} />}
      done={() => <Group gap="sm"><Button variant="subtle" onClick={close}>Close</Button></Group>} />
  </form>;
}

/**
 * The upload master: whether it exists, and if not, processing it from a
 * media file in the folder, the edited master preselected.
 */
export function UploadMasterSection({ item, safety }: { item: Entry; safety: Safety }) {
  const base = item.report?.base ?? item.entry.base;
  const output = `${base}.processed.mp4`;
  const master = item.report?.artefacts.find(artefact => artefact.kind === 'upload_video' && artefact.exists);
  const edited = `${base}.mp4`;
  const preferred = item.sources.some(file => file.name === edited) ? edited : null;
  const [source, setSource] = useState<string | null>(preferred);
  // Keep the choice while the file is still there; otherwise start again from the edited master.
  useEffect(() => {
    setSource(chosen => (chosen && item.sources.some(file => file.name === chosen) ? chosen : preferred));
  }, [item.sources, preferred]);
  const action: Action | null = source ? { action: 'audio_process', episode: base, source } : null;
  const flow = useActionFlow(action);
  const { jobs } = useJobs();
  // Processing started earlier, from this page before it was reopened or from another tab.
  const earlier = jobs.find(job => job.action === 'audio_process' && job.episode === base && !FINISHED.has(job.state) && job.id !== flow.job?.id);
  const working = flow.step.kind !== 'idle';
  const running = flow.step.kind === 'starting' || flow.step.kind === 'started';
  const stage = item.entry.stage;
  if (!master && !working && !earlier && item.sources.length === 0 && stage !== 'in-planning' && stage !== 'in-progress') return null;

  return <section aria-labelledby="upload-master">
    <h3 id="upload-master">Upload master</h3>
    {earlier
      ? <JobStatus job={earlier} cancelLabel="Cancel processing" />
      : master && !working
        ? <p><span className="status status-label" data-status="ready">Present</span> <span className="path">{output}</span>{master.bytes !== null && <span className="muted"> {formatBytes(master.bytes)}</span>}. To process it again, move the current one out of the folder first.</p>
        : item.sources.length === 0 && !working
          ? <p className="muted">No media in the episode folder yet. Export the edited master into it as <span className="path">{edited}</span>.</p>
          : <>
            {!running && <Radio.Group label="Process audio from" description={`Normalised to the channel's loudness target and written to ${output}.`} value={source} onChange={setSource}>
              <div className="sources">
                {item.sources.map(file => <Radio key={file.name} value={file.name}
                  label={<span className="path">{file.name}</span>}
                  description={`${formatBytes(file.bytes)}${file.modified !== null ? `, modified ${formatDateTime(file.modified)}` : ''}${file.name === edited ? ', the edited master' : ''}`} />)}
              </div>
            </Radio.Group>}
            <ActionControls flow={flow} previewLabel="Preview processing" runLabel="Process audio" cancelLabel="Cancel processing" safety={safety}
              incomplete="Choose the media to process." />
          </>}
  </section>;
}
