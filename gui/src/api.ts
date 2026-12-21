export type MilestoneState = 'not_started' | 'present' | 'possibly_stale' | 'failing' | 'not_applicable';

export interface Milestone {
  id: string;
  label: string;
  state: MilestoneState;
  detail: string | null;
}

export interface Report {
  base: string;
  stage: string;
  episode_path: string;
  fields: { title: string | null; guest: string | null; episode_date: string | null; privacy_status: string | null; video_id: string | null };
  artefacts: { kind: string; path: string; exists: boolean; bytes: number | null }[];
  ready_for_upload: boolean;
  next_action: string;
  findings: { severity: string; code: string; message: string }[];
  milestones: Milestone[];
}

export type LinkKind = 'youtube_watch' | 'youtube_studio' | 'youtube_channel' | 'youtube_channel_studio' | 'recording' | 'destination' | 'post' | 'compose';

export interface Link {
  kind: LinkKind;
  label: string;
  url: string;
}

export interface Publicity {
  platform: string;
  text: string | null;
  text_source: 'draft' | 'title_and_link' | null;
  characters: number;
  max_characters: number | null;
  post_url: Link | null;
  post_date: string | null;
  /** A composer prefilled with the text. */
  compose: Link | null;
  /** Where to paste the text when no composer can be prefilled. */
  paste_into: Link | null;
}

/** A media file in an episode folder that can be processed into the upload master. */
export interface MediaFile {
  name: string;
  bytes: number;
  /** Milliseconds since the Unix epoch. */
  modified: number | null;
}

export interface Entry {
  entry: { base: string; path: string; stage: string; date: string | null };
  report: Report | null;
  error: string | null;
  links: { youtube: Link[]; recording: Link[]; destinations: Link[]; publicity: Publicity[] };
  frames: string[];
  thumbnail: string | null;
  sources: MediaFile[];
}

/** Must match `API_VERSION` in src/gui.rs. */
export const API_VERSION = 4;

export type Safety = 'read_only' | 'local_write' | 'remote_write' | 'destructive_local';

export interface Workspace {
  api_version: number;
  channel: { name: string; id: string };
  channel_links: Link[];
  stages: string[];
  models: { task: string; profile: string; provider: string; model: string }[];
  actions: { action: Action['action']; command: string; safety: Safety }[];
  episodes: Entry[];
  fingerprint: string;
}

export interface Preview {
  kind: string;
  bytes: number;
  truncated: boolean;
  text: string;
}

const fragment = location.hash.slice(1);
if (fragment) {
  sessionStorage.setItem('eps-token', fragment);
  history.replaceState(null, '', location.pathname);
}

async function authorised(path: string, init: RequestInit = {}): Promise<Response> {
  const token = sessionStorage.getItem('eps-token');
  if (!token) throw new Error('Open the private URL printed by eps gui in this browser tab.');
  const headers = new Headers(init.headers);
  headers.set('Authorization', `Bearer ${token}`);
  let response: Response;
  try {
    response = await fetch(path, { ...init, headers, cache: 'no-store' });
  } catch (failure) {
    if (init.signal?.aborted) throw failure;
    throw new Error('The eps gui server is not responding. Check that it is still running.');
  }
  if (response.status === 403) throw new Error('Access refused. Reopen the URL printed by the running eps gui server.');
  return response;
}

/** The server's one-sentence reason for refusing a request, if it gave one. */
async function refusal(response: Response, fallback: string): Promise<Error> {
  try {
    const body = (await response.json()) as { error?: unknown };
    if (typeof body.error === 'string') return new Error(body.error);
  } catch {
    // Not JSON: fall back to the generic message.
  }
  return new Error(fallback);
}

export async function loadWorkspace(signal: AbortSignal): Promise<Workspace> {
  const response = await authorised('/api/workspace', { signal });
  if (!response.ok) throw new Error('Could not read workspace. Check the server and configuration, then refresh.');
  const data = (await response.json()) as Partial<Workspace>;
  if (data.api_version !== API_VERSION) {
    throw new Error('This page and the running eps gui server come from different builds. Reload the page; if that does not help, stop the server and start it again with s/gui-dev.');
  }
  return data as Workspace;
}

/** A cheap marker that changes when episode files change; null when unavailable. */
export async function loadFingerprint(): Promise<string | null> {
  try {
    const response = await authorised('/api/fingerprint');
    if (!response.ok) return null;
    return ((await response.json()) as { fingerprint: string }).fingerprint;
  } catch {
    return null;
  }
}

export async function loadPreview(base: string, kind: string, signal: AbortSignal): Promise<Preview> {
  const response = await authorised(`/api/episodes/${encodeURIComponent(base)}/artefacts/${encodeURIComponent(kind)}`, { signal });
  if (!response.ok) throw new Error('This file could not be read. It may have moved since the last refresh.');
  return response.json() as Promise<Preview>;
}

export interface Transcript {
  source: string;
  end: number;
  end_timestamp: string;
  blocks: { start: number; timestamp: string; text: string; watch: string | null }[];
}

export async function loadTranscript(base: string, signal: AbortSignal): Promise<Transcript> {
  const response = await authorised(`/api/episodes/${encodeURIComponent(base)}/transcript`, { signal });
  if (!response.ok) throw new Error('The captions could not be read. They may have moved since the last refresh.');
  return response.json() as Promise<Transcript>;
}

export const thumbnailPath = (base: string) => `/api/episodes/${encodeURIComponent(base)}/thumbnail`;
export const framePath = (base: string, name: string) => `/api/episodes/${encodeURIComponent(base)}/frames/${encodeURIComponent(name)}`;

// Images need the bearer token, so they are fetched and shown from blob URLs.
// One object URL per path is kept; a new version replaces and revokes it.
const images = new Map<string, { version: string; url: Promise<string | null> }>();

export function loadImage(path: string, version: string): Promise<string | null> {
  const cached = images.get(path);
  if (cached?.version === version) return cached.url;
  if (cached) void cached.url.then(url => url && URL.revokeObjectURL(url));
  const url = authorised(path)
    .then(async response => (response.ok ? URL.createObjectURL(await response.blob()) : null))
    .catch(() => null);
  images.set(path, { version, url });
  return url;
}

/** The typed actions the server accepts. It builds the command line itself. */
export type Action =
  | { action: 'episode_new'; date: string; title: string; guest?: string }
  | { action: 'audio_process'; episode: string; source: string };

/** What `episode new` creates, from its JSON output. */
export interface NewEpisodePlan {
  base: string;
  episode_path: string;
  files: { path: string; bytes: number }[];
  applied: boolean;
}

/** What a media step writes, from its JSON output. */
export interface MediaPlan {
  input: string;
  outputs: string[];
  commands: string[];
  applied: boolean;
  skipped: boolean;
  detail: string | null;
}

/** An action's dry run: its command line and what it would do. */
export interface Plan {
  action: Action['action'];
  label: string;
  safety: Safety;
  command: string;
  plan: unknown;
}

export type JobState = 'queued' | 'running' | 'succeeded' | 'failed' | 'cancelled';

export const FINISHED: ReadonlySet<JobState> = new Set(['succeeded', 'failed', 'cancelled']);

export interface Job {
  id: number;
  action: Action['action'];
  label: string;
  episode: string | null;
  command: string;
  state: JobState;
  waiting_for: string | null;
  /** Milliseconds since the Unix epoch. */
  queued_at: number;
  started_at: number | null;
  finished_at: number | null;
  exit_code: number | null;
  result: unknown;
  error: string | null;
  progress: string | null;
  stderr_lines: number;
}

function post(path: string, action: Action, signal?: AbortSignal): Promise<Response> {
  return authorised(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(action), signal });
}

export async function planAction(action: Action, signal?: AbortSignal): Promise<Plan> {
  const response = await post('/api/plan', action, signal);
  if (!response.ok) throw await refusal(response, 'The dry run could not be completed.');
  return response.json() as Promise<Plan>;
}

/** Start an action as a job and return its ID. */
export async function startJob(action: Action): Promise<number> {
  const response = await post('/api/jobs', action);
  if (!response.ok) throw await refusal(response, 'The job could not be started.');
  return ((await response.json()) as { id: number }).id;
}

export async function loadJobs(): Promise<Job[]> {
  const response = await authorised('/api/jobs');
  if (!response.ok) throw new Error('The job list could not be read.');
  return ((await response.json()) as { jobs: Job[] }).jobs;
}

export async function loadJobLog(id: number, signal?: AbortSignal): Promise<string[]> {
  const response = await authorised(`/api/jobs/${id}`, { signal });
  if (!response.ok) throw new Error('This job is no longer listed. The server may have restarted.');
  return ((await response.json()) as { stderr: string[] }).stderr;
}

export async function cancelJob(id: number): Promise<void> {
  const response = await authorised(`/api/jobs/${id}/cancel`, { method: 'POST' });
  // 409: it finished first, which the next poll shows.
  if (!response.ok && response.status !== 409) throw await refusal(response, 'The job could not be cancelled.');
}
