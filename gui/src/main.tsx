import React, { useCallback, useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { Alert, Button, Group, MantineProvider, Modal, ScrollArea, Table, TextInput, Title } from '@mantine/core';
import { Plus, RefreshCw, Settings, Search } from 'lucide-react';
import '@mantine/core/styles.css';
import './style.css';
import { cssVariables, theme } from './theme';
import { loadFingerprint, loadWorkspace, thumbnailPath, type Entry, type Job, type RenamePlan, type Workspace } from './api';
import { NewEpisodeDialog, RenameDialog, safetyOf } from './actions';
import { AuthImage, IconLink, MilestoneStrip, milestoneSummary } from './components';
import { EpisodeView } from './episode';
import { JobsButton, JobsDrawer, JobsProvider } from './jobs';

/**
 * Any render failure shows what went wrong and how to recover, rather than
 * unmounting the whole page and leaving it blank.
 */
class ErrorBoundary extends React.Component<{ children: React.ReactNode }, { error: Error | null }> {
  state = { error: null as Error | null };
  static getDerivedStateFromError(error: Error) { return { error }; }
  render() {
    if (!this.state.error) return this.props.children;
    return <main id="main" className="crashed">
      <Alert color="red" title="The workbench could not display this view" role="alert">
        <p>{this.state.error.message}</p>
        <p>Reload the page. If it happens again, stop the eps gui server and start it again with <code>s/gui-dev</code>. Your episode files have not been changed.</p>
        <Button variant="default" onClick={() => location.reload()}>Reload</Button>
      </Alert>
    </main>;
  }
}

/** How often the page asks whether any episode file changed. */
const WATCH_INTERVAL_MS = 5000;

function App() {
  const [workspace, setWorkspace] = useState<Workspace | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [updated, setUpdated] = useState<Date | null>(null);
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<string | null>(null);
  const [showChannel, setShowChannel] = useState(false);
  const [showJobs, setShowJobs] = useState(false);
  const [creating, setCreating] = useState(false);
  const [renaming, setRenaming] = useState<Entry | null>(null);
  // The new name of the episode on view, once a rename of it succeeds.
  const [follow, setFollow] = useState<string | null>(null);
  const viewing = useRef<string | null>(null);
  const request = useRef<AbortController | null>(null);
  const fingerprint = useRef<string | null>(null);
  const refresh = useCallback(async () => {
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    setBusy(true);
    try {
      const data = await loadWorkspace(controller.signal);
      fingerprint.current = data.fingerprint;
      setWorkspace(data);
      setUpdated(new Date());
      setError('');
    } catch (failure) {
      if (!controller.signal.aborted) setError(failure instanceof Error ? failure.message : 'Workspace request failed.');
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  }, []);
  useEffect(() => { void refresh(); return () => request.current?.abort(); }, [refresh]);

  // Files change outside the browser (eps runs, editors, sync). Poll a cheap
  // marker while the tab is visible and reload only when it moves.
  useEffect(() => {
    const timer = window.setInterval(() => {
      if (document.visibilityState !== 'visible' || fingerprint.current === null) return;
      void loadFingerprint().then(current => {
        if (current && current !== fingerprint.current) void refresh();
      });
    }, WATCH_INTERVAL_MS);
    return () => window.clearInterval(timer);
  }, [refresh]);

  // A job changes files; show them now rather than at the next poll. A
  // renamed episode stays on view under its new name.
  const jobFinished = useCallback((job: Job) => {
    if (job.action === 'episode_rename' && job.state === 'succeeded' && job.result && job.episode === viewing.current) {
      setFollow((job.result as RenamePlan).new_base);
    }
    void refresh();
  }, [refresh]);
  const openEpisode = (base: string) => {
    const found = workspace?.episodes.find(item => item.entry.base === base);
    if (!found) return void refresh();
    setSelected(found.entry.path);
    setShowJobs(false);
  };

  const episode = workspace?.episodes.find(item => item.entry.path === selected);
  // Kept while the episode is missing, which is how a rename first looks.
  useEffect(() => {
    if (episode) viewing.current = episode.entry.base;
    else if (selected === null) viewing.current = null;
  }, [episode, selected]);
  useEffect(() => {
    const found = follow && workspace?.episodes.find(item => item.entry.base === follow);
    if (!found) return;
    setSelected(found.entry.path);
    setFollow(null);
  }, [follow, workspace]);
  return <JobsProvider onFinished={jobFinished}>
    <a className="skip" href="#main">Skip to episodes</a>
    <header>
      <div className="identity">
        <div><span className="brand">episodic</span><Title order={1} size="h3">{workspace?.channel.name ?? 'Channel workbench'}</Title></div>
        {workspace && workspace.channel_links.length > 0 && <Group gap="xs">{workspace.channel_links.map(link => <IconLink key={link.url} link={link} />)}</Group>}
      </div>
      <Group>
        <JobsButton open={() => setShowJobs(true)} />
        <Button variant="default" leftSection={<Settings size={16} />} disabled={!workspace} onClick={() => setShowChannel(true)}>Channel</Button>
        <Button variant="default" leftSection={<RefreshCw size={16} />} loading={busy} onClick={() => void refresh()}>Refresh</Button>
      </Group>
    </header>
    <main id="main">
      {error && <Alert color="red" title="Workspace unavailable" role="alert">{error}{workspace && ' Displayed data is from the last successful refresh.'}</Alert>}
      {!workspace && busy && <p role="status">Reading episode folders…</p>}
      {workspace && !episode && !selected && <>
        <div className="toolbar">
          <Title order={2}>Episodes</Title>
          <Group align="flex-end">
            <TextInput label="Find an episode" placeholder="Title, guest or date" leftSection={<Search size={16} />} value={query} onChange={event => setQuery(event.currentTarget.value)} />
            <Button variant="default" leftSection={<Plus size={16} />} onClick={() => setCreating(true)}>New episode</Button>
          </Group>
        </div>
        {workspace.episodes.length === 0 && <p>No episode folders yet. Plan the first one with New episode.</p>}
        {workspace.episodes.length > 0 && <div className="board">{workspace.stages.map(stage => {
          const entries = workspace.episodes.filter(item => item.entry.stage === stage && `${item.entry.base} ${item.report?.fields.title ?? ''} ${item.report?.fields.guest ?? ''}`.toLowerCase().includes(query.toLowerCase()));
          return <section className="stage" data-stage={stage} key={stage} aria-label={stage}>
            <h3>{stage} <span className="count">{entries.length}</span></h3>
            {entries.length === 0 && <p className="muted">{query ? 'No matching episodes' : 'No episodes'}</p>}
            {entries.map(item => <EpisodeCard key={item.entry.path} item={item} open={() => setSelected(item.entry.path)} />)}
          </section>;
        })}</div>}
      </>}
      {episode && workspace && <EpisodeView item={episode} back={() => setSelected(null)} rename={() => setRenaming(episode)} actions={workspace.actions} />}
      {selected && workspace && !episode && (busy || follow
        ? <p role="status">Reading episode folders…</p>
        : <p role="status">That episode has moved or disappeared. <Button variant="subtle" onClick={() => setSelected(null)}>Return to episodes</Button></p>)}
    </main>
    <footer>
      <span>Local files are the source of truth; changes made outside the browser appear within a few seconds. Local steps run only after a dry-run preview. Nothing is uploaded or posted from here.</span>
      <span className="footer-end">
        {updated && <span role="status" aria-live="polite">Updated {updated.toLocaleTimeString()}</span>}
        <a href="/licences.md" target="_blank" rel="noopener noreferrer">Third-party licences</a>
      </span>
    </footer>
    <JobsDrawer opened={showJobs} close={() => setShowJobs(false)} openEpisode={openEpisode} />
    {workspace && <NewEpisodeDialog opened={creating} close={() => setCreating(false)} open={path => setSelected(path)} safety={safetyOf(workspace.actions, 'episode_new')} />}
    {workspace && <RenameDialog item={renaming} close={() => setRenaming(null)} safety={safetyOf(workspace.actions, 'episode_rename')} />}
    <Modal opened={showChannel} onClose={() => setShowChannel(false)} title="Channel model routing" size="xl">
      <p>Configured models, not verified availability. Routing changes remain an eps.toml edit.</p>
      <ScrollArea><Table><Table.Thead><Table.Tr><Table.Th>Task</Table.Th><Table.Th>Profile</Table.Th><Table.Th>Provider</Table.Th><Table.Th>Model</Table.Th></Table.Tr></Table.Thead><Table.Tbody>
        {workspace?.models.map(route => <Table.Tr key={route.task}><Table.Td>{route.task}</Table.Td><Table.Td>{route.profile}</Table.Td><Table.Td>{route.provider}</Table.Td><Table.Td>{route.model}</Table.Td></Table.Tr>)}
      </Table.Tbody></Table></ScrollArea>
      {workspace?.models.length === 0 && <p>No model profiles configured.</p>}
    </Modal>
  </JobsProvider>;
}

/**
 * One episode on the board. The title is the button that opens the episode;
 * its hit area covers the card, while the YouTube links stay separate
 * controls rather than being nested inside another interactive element.
 */
function EpisodeCard({ item, open }: { item: Entry; open: () => void }) {
  const report = item.report;
  const title = report?.fields.title ?? item.entry.base;
  return <article className="episode" data-stage={item.entry.stage}>
    {item.thumbnail && <AuthImage className="card-thumbnail" path={thumbnailPath(item.entry.base)} version={item.thumbnail} alt="" />}
    <div className="card-body">
      <span className="muted">{item.entry.date}</span>
      <h4 className="card-title"><button type="button" className="card-open" onClick={open}>{title}</button></h4>
      {report?.fields.guest && <span>{report.fields.guest}</span>}
      {report && <MilestoneStrip milestones={report.milestones} />}
      <span className={`next${item.error ? ' status' : ''}`} data-status={item.error ? 'warning' : undefined}>{report?.next_action ?? item.error}</span>
      <div className="card-footer">
        {report && <span className="muted">{milestoneSummary(report.milestones)}</span>}
        {item.links.youtube.length > 0 && <Group gap={6} className="card-actions">{item.links.youtube.map(link => <IconLink key={link.url} link={link} size="lg" />)}</Group>}
      </div>
    </div>
  </article>;
}

createRoot(document.getElementById('root')!).render(<React.StrictMode><MantineProvider theme={theme} cssVariablesResolver={cssVariables}><ErrorBoundary><App /></ErrorBoundary></MantineProvider></React.StrictMode>);
