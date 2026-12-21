import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Alert, Button, CopyButton, Drawer, Group } from '@mantine/core';
import { Check, CircleStop, Copy, ListChecks } from 'lucide-react';
import { cancelJob, FINISHED, loadJobLog, loadJobs, type Job, type JobState, type NewEpisodePlan, type RenamePlan, type Safety } from './api';
import { formatDuration, formatTime, messageOf } from './format';
import { ResultSummary } from './summaries';

interface JobsValue {
  jobs: Job[];
  error: string;
  /** When the list was last read successfully, in milliseconds since the epoch. */
  loadedAt: number;
  /** Follow a job just started, so its end is noticed even if it is quick. */
  track: (id: number) => void;
  cancel: (id: number) => Promise<void>;
}

const JobsContext = createContext<JobsValue | null>(null);

export function useJobs(): JobsValue {
  const value = useContext(JobsContext);
  if (!value) throw new Error('useJobs must be used inside JobsProvider');
  return value;
}

/** How often the list is read while a job is unfinished. */
const POLL_MS = 1000;

/**
 * The server's job list, read once a second while any job is unfinished and
 * not at all otherwise. `onFinished` runs once for each job seen to finish.
 */
export function JobsProvider({ onFinished, children }: { onFinished: (job: Job) => void; children: ReactNode }) {
  const [jobs, setJobs] = useState<Job[]>([]);
  const [error, setError] = useState('');
  const [loadedAt, setLoadedAt] = useState(0);
  const states = useRef(new Map<number, JobState>());
  const finished = useRef(onFinished);
  useEffect(() => { finished.current = onFinished; }, [onFinished]);
  // Responses can arrive out of order; an older one must not undo a newer one.
  const sent = useRef(0);
  const applied = useRef(0);

  const load = useCallback(async () => {
    const request = ++sent.current;
    try {
      const list = await loadJobs();
      if (request < applied.current) return;
      applied.current = request;
      for (const job of list) {
        const before = states.current.get(job.id);
        if (before !== undefined && !FINISHED.has(before) && FINISHED.has(job.state)) finished.current(job);
        states.current.set(job.id, job.state);
      }
      setJobs(list);
      setLoadedAt(Date.now());
      setError('');
    } catch (failure) {
      if (request >= applied.current) setError(messageOf(failure, 'The job list could not be read.'));
    }
  }, []);

  useEffect(() => { void load(); }, [load]);
  const active = jobs.some(job => !FINISHED.has(job.state));
  useEffect(() => {
    if (!active) return;
    const timer = window.setInterval(() => void load(), POLL_MS);
    return () => window.clearInterval(timer);
  }, [active, load]);

  const track = useCallback((id: number) => {
    states.current.set(id, 'queued');
    void load();
  }, [load]);
  const cancel = useCallback(async (id: number) => {
    await cancelJob(id);
    void load();
  }, [load]);
  const value = useMemo(() => ({ jobs, error, loadedAt, track, cancel }), [jobs, error, loadedAt, track, cancel]);
  return <JobsContext.Provider value={value}>{children}</JobsContext.Provider>;
}

const STATES: Record<JobState, { text: string; status: string }> = {
  queued: { text: 'Queued', status: 'info' },
  running: { text: 'Running', status: 'info' },
  succeeded: { text: 'Done', status: 'ready' },
  failed: { text: 'Failed', status: 'error' },
  cancelled: { text: 'Cancelled', status: 'warning' },
};

const SAFETY: Record<Safety, string> = {
  read_only: 'Read only',
  local_write: 'Local write',
  remote_write: 'Remote write',
  destructive_local: 'Destructive',
};

/** The registry's safety class, shown beside the button that runs a command. */
export function SafetyLabel({ safety }: { safety: Safety }) {
  return <span className="status status-label" data-status="info">{SAFETY[safety]}</span>;
}

function timing(job: Job): string {
  if (job.started_at === null) return `Queued at ${formatTime(job.queued_at)}`;
  const started = `Started at ${formatTime(job.started_at)}`;
  if (job.finished_at !== null) return `${started}, took ${formatDuration(job.finished_at - job.started_at)}`;
  return `${started}, running for ${formatDuration(Date.now() - job.started_at)}`;
}

/** A job's state, what it is doing or what became of it, and its controls. */
export function JobStatus({ job, cancelLabel = 'Cancel job' }: { job: Job; cancelLabel?: string }) {
  const { cancel } = useJobs();
  const [cancelling, setCancelling] = useState(false);
  const [failure, setFailure] = useState('');
  const [log, setLog] = useState(false);
  const unfinished = !FINISHED.has(job.state);
  const stop = async () => {
    setCancelling(true);
    try {
      await cancel(job.id);
      setFailure('');
    } catch (error) {
      setFailure(messageOf(error, 'The job could not be cancelled.'));
    } finally {
      setCancelling(false);
    }
  };
  return <div className="job-status">
    <p className="job-state">
      <span role="status"><span className="status status-label" data-status={STATES[job.state].status}>{STATES[job.state].text}</span></span>
      <span className="muted">{timing(job)}</span>
    </p>
    {job.state === 'queued' && <p className="job-progress">{job.waiting_for ? `Waiting for ${job.waiting_for} to finish.` : 'Starting…'}</p>}
    {job.state === 'running' && <p className="job-progress">{job.progress ?? 'Starting…'}</p>}
    {(job.state === 'failed' || job.state === 'cancelled') && job.error &&
      <p className="job-progress status" data-status={job.state === 'failed' ? 'error' : 'warning'}>{job.error}</p>}
    {job.state === 'succeeded' && <ResultSummary job={job} />}
    <Group gap="xs">
      {unfinished && <Button variant="default" size="compact-sm" leftSection={<CircleStop size={14} />} loading={cancelling} onClick={() => void stop()}>{cancelLabel}</Button>}
      <Button variant="subtle" size="compact-sm" aria-expanded={log} onClick={() => setLog(!log)}>{log ? 'Hide log' : 'Show log'}</Button>
    </Group>
    {failure && <p className="status" data-status="error" role="alert">{failure}</p>}
    {log && <JobLog job={job} />}
  </div>;
}

/** The progress lines a job printed, reread as it prints more. */
function JobLog({ job }: { job: Job }) {
  const [state, setState] = useState<{ lines?: string[]; error?: string }>({});
  useEffect(() => {
    const controller = new AbortController();
    loadJobLog(job.id, controller.signal)
      .then(lines => setState({ lines }))
      .catch(failure => { if (!controller.signal.aborted) setState({ error: messageOf(failure, 'The log could not be read.') }); });
    return () => controller.abort();
  }, [job.id, job.stderr_lines, job.state]);
  if (state.error) return <p className="status" data-status="error" role="alert">{state.error}</p>;
  if (!state.lines) return <p className="muted" role="status">Reading log…</p>;
  if (state.lines.length === 0) return <p className="muted">Nothing printed.</p>;
  return <pre className="preview job-log" tabIndex={0} aria-label={`Log for ${job.label}`}>{state.lines.join('\n')}</pre>;
}

/** The command line a job runs, as it could be typed in a terminal. */
export function CommandLine({ command }: { command: string }) {
  return <details className="disclosure">
    <summary>Command line</summary>
    <code className="command">{command}</code>
    <CopyButton value={command}>{({ copied, copy }) =>
      <Button variant="subtle" size="compact-sm" onClick={copy} leftSection={copied ? <Check size={14} /> : <Copy size={14} />}>{copied ? 'Copied' : 'Copy command'}</Button>}
    </CopyButton>
  </details>;
}

/** The header button for the job list, with a count of unfinished jobs. */
export function JobsButton({ open }: { open: () => void }) {
  const { jobs } = useJobs();
  const active = jobs.filter(job => !FINISHED.has(job.state)).length;
  return <Button variant="default" leftSection={<ListChecks size={16} />} onClick={open}>
    Jobs{active > 0 && <span className="button-count">{active} active</span>}
  </Button>;
}

/** The episode a job worked on, including one it created or renamed. */
function episodeOf(job: Job): string | null {
  if (job.action === 'episode_rename' && job.state === 'succeeded' && job.result) return (job.result as RenamePlan).new_base;
  if (job.episode) return job.episode;
  if (job.action === 'episode_new' && job.state === 'succeeded' && job.result) return (job.result as NewEpisodePlan).base;
  return null;
}

export function JobsDrawer({ opened, close, openEpisode }: { opened: boolean; close: () => void; openEpisode: (base: string) => void }) {
  const { jobs, error } = useJobs();
  return <Drawer opened={opened} onClose={close} title="Jobs" position="right" size="lg">
    {error && <Alert color="red" role="alert" mb="sm">{error}</Alert>}
    {jobs.length === 0
      ? <p className="muted">No jobs yet.</p>
      : <ol className="jobs">{jobs.map(job => {
        const episode = episodeOf(job);
        return <li key={job.id} className="job">
          <div className="job-heading">
            <h3>{job.label}</h3>
            {episode && <Button variant="subtle" size="compact-sm" onClick={() => openEpisode(episode)}>Open episode</Button>}
          </div>
          {episode && <p className="muted path">{episode}</p>}
          <JobStatus job={job} />
          <CommandLine command={job.command} />
        </li>;
      })}</ol>}
    <p className="muted">Jobs started from this page are listed until the eps gui server stops.</p>
  </Drawer>;
}
