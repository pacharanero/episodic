// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Jobs: workbench actions run as child `eps` processes, the way `eps mcp`
//! runs a tool, with JSON on stdout and progress on stderr.
//!
//! One job at a time runs per queue (an episode); a second waits and says
//! what for. Cancelling stops the job's whole process group, so a tool it
//! started (FFmpeg, Whisper) stops with it. Generators stage their output and
//! rename it only on success, so a cancelled job never leaves a finished
//! artefact. The job log lasts as long as the server; where it should be kept
//! beyond that is open question G2.

use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex as QueueLock, Notify, OwnedMutexGuard};

/// Finished jobs kept for the page, newest first.
const HISTORY: usize = 50;
/// Jobs queued or running at once; more are refused rather than piled up.
const UNFINISHED_LIMIT: usize = 16;
/// Progress lines kept per job, and the longest line kept, in bytes.
const STDERR_LINES: usize = 2000;
const LINE_BYTES: usize = 4096;
const STDOUT_LIMIT: u64 = 8 * 1024 * 1024;
/// A dry run reads files and plans; it never needs long.
const PLAN_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a cancelled job has to stop before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl State {
    fn finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

/// What the page shows of a job.
#[derive(Clone, Debug, Serialize)]
pub struct JobView {
    pub id: u64,
    pub action: &'static str,
    pub label: String,
    pub episode: Option<String>,
    /// The section of the episode record the job writes, when it writes
    /// one, such as a platform's post.
    pub section: Option<String>,
    /// The command line, as it would be typed.
    pub command: String,
    pub state: State,
    pub waiting_for: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub queued_at: u64,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub exit_code: Option<i32>,
    /// The command's JSON output, once it succeeded.
    pub result: Option<Value>,
    pub error: Option<String>,
    /// The latest progress line.
    pub progress: Option<String>,
    pub stderr_lines: usize,
}

/// A job to run: `eps` with these arguments.
pub struct JobSpec {
    pub action: &'static str,
    pub label: String,
    pub episode: Option<String>,
    pub section: Option<String>,
    pub queue: String,
    pub arguments: Vec<OsString>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Refusal {
    NotFound,
    Finished,
    Busy,
}

struct Record {
    view: JobView,
    queue: String,
    stderr: VecDeque<String>,
    cancel: Arc<Notify>,
}

#[derive(Default)]
struct Table {
    next: u64,
    /// Oldest first.
    records: VecDeque<Record>,
    queues: HashMap<String, Arc<QueueLock<()>>>,
}

#[derive(Clone)]
pub struct Jobs {
    executable: PathBuf,
    table: Arc<Mutex<Table>>,
}

impl Jobs {
    pub fn new(executable: PathBuf) -> Self {
        Self {
            executable,
            table: Arc::default(),
        }
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        // A panic while holding the lock leaves the table consistent: every
        // update is a single assignment.
        self.table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn command(&self, arguments: &[OsString]) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Its own process group, so cancelling reaches the tools it starts.
        #[cfg(unix)]
        command.process_group(0);
        command
    }

    /// Run a dry run to completion and return its JSON plan, or what went
    /// wrong in the command's own words.
    pub async fn plan(&self, arguments: &[OsString]) -> Result<Value, String> {
        let child = self
            .command(arguments)
            .spawn()
            .map_err(|error| format!("could not start eps: {error}"))?;
        let output = match tokio::time::timeout(PLAN_TIMEOUT, child.wait_with_output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(error)) => return Err(format!("could not run eps: {error}")),
            Err(_) => return Err("the dry run took longer than a minute".to_owned()),
        };
        if !output.status.success() {
            return Err(failure(
                &String::from_utf8_lossy(&output.stderr),
                output.status,
            ));
        }
        serde_json::from_slice(&output.stdout)
            .map_err(|_| "eps did not return a JSON plan".to_owned())
    }

    /// Queue a job and return its ID.
    pub fn submit(&self, spec: JobSpec) -> Result<u64, Refusal> {
        let mut table = self.table();
        let unfinished = table
            .records
            .iter()
            .filter(|record| !record.view.state.finished())
            .count();
        if unfinished >= UNFINISHED_LIMIT {
            return Err(Refusal::Busy);
        }
        table.next += 1;
        let id = table.next;
        let lock = table.queues.entry(spec.queue.clone()).or_default().clone();
        let cancel = Arc::new(Notify::new());
        table.records.push_back(Record {
            view: JobView {
                id,
                action: spec.action,
                label: spec.label.clone(),
                episode: spec.episode.clone(),
                section: spec.section.clone(),
                command: display(&spec.arguments),
                state: State::Queued,
                waiting_for: None,
                queued_at: now(),
                started_at: None,
                finished_at: None,
                exit_code: None,
                result: None,
                error: None,
                progress: None,
                stderr_lines: 0,
            },
            queue: spec.queue.clone(),
            stderr: VecDeque::new(),
            cancel: cancel.clone(),
        });
        prune(&mut table);
        drop(table);

        let jobs = self.clone();
        tokio::spawn(async move { jobs.run(id, spec.arguments, lock, cancel).await });
        Ok(id)
    }

    /// Every job, newest first.
    pub fn list(&self) -> Vec<JobView> {
        self.table()
            .records
            .iter()
            .rev()
            .map(|record| record.view.clone())
            .collect()
    }

    /// One job with all of its kept progress lines.
    pub fn detail(&self, id: u64) -> Option<(JobView, Vec<String>)> {
        self.table()
            .records
            .iter()
            .find(|record| record.view.id == id)
            .map(|record| (record.view.clone(), record.stderr.iter().cloned().collect()))
    }

    pub fn cancel(&self, id: u64) -> Result<(), Refusal> {
        let table = self.table();
        let record = table
            .records
            .iter()
            .find(|record| record.view.id == id)
            .ok_or(Refusal::NotFound)?;
        if record.view.state.finished() {
            return Err(Refusal::Finished);
        }
        record.cancel.notify_one();
        Ok(())
    }

    /// Cancel every unfinished job and wait, briefly, for them to stop.
    pub async fn shutdown(&self) {
        let waiting = {
            let table = self.table();
            let unfinished = table
                .records
                .iter()
                .filter(|record| !record.view.state.finished())
                .collect::<Vec<_>>();
            for record in &unfinished {
                record.cancel.notify_one();
            }
            unfinished.len()
        };
        if waiting == 0 {
            return;
        }
        eprintln!("Stopping {waiting} unfinished job(s).");
        let deadline = tokio::time::Instant::now() + STOP_GRACE * 2;
        while tokio::time::Instant::now() < deadline
            && self
                .table()
                .records
                .iter()
                .any(|record| !record.view.state.finished())
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn update(&self, id: u64, change: impl FnOnce(&mut Record)) {
        if let Some(record) = self
            .table()
            .records
            .iter_mut()
            .find(|record| record.view.id == id)
        {
            change(record);
        }
    }

    async fn run(
        self,
        id: u64,
        arguments: Vec<OsString>,
        lock: Arc<QueueLock<()>>,
        cancel: Arc<Notify>,
    ) {
        let Some(_turn) = self.wait_for_turn(id, lock, &cancel).await else {
            self.finish(
                id,
                State::Cancelled,
                None,
                None,
                Some("Cancelled before it started.".to_owned()),
            );
            return;
        };
        let mut child = match self.command(&arguments).spawn() {
            Ok(child) => child,
            Err(error) => {
                self.finish(
                    id,
                    State::Failed,
                    None,
                    None,
                    Some(format!("could not start eps: {error}")),
                );
                return;
            }
        };
        self.update(id, |record| {
            record.view.state = State::Running;
            record.view.started_at = Some(now());
            record.view.waiting_for = None;
        });

        let stderr = child.stderr.take().expect("stderr is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let progress = tokio::spawn(read_progress(self.clone(), id, stderr));
        let output = tokio::spawn(async move {
            let mut buffer = Vec::new();
            let _ = stdout.take(STDOUT_LIMIT).read_to_end(&mut buffer).await;
            buffer
        });

        let (status, cancelled) = tokio::select! {
            status = child.wait() => (status, false),
            () = cancel.notified() => (stop(&mut child).await, true),
        };
        // The pipes close when the process group has gone; a straggler that
        // still holds one must not keep the job open.
        let output = tokio::time::timeout(STOP_GRACE, output)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let _ = tokio::time::timeout(STOP_GRACE, progress).await;

        let code = status.as_ref().ok().and_then(ExitStatus::code);
        match status {
            _ if cancelled => self.finish(
                id,
                State::Cancelled,
                code,
                None,
                Some("Cancelled while running.".to_owned()),
            ),
            Ok(status) if status.success() => match serde_json::from_slice(&output) {
                Ok(result) => self.finish(id, State::Succeeded, code, Some(result), None),
                Err(_) => self.finish(
                    id,
                    State::Failed,
                    code,
                    None,
                    Some("eps did not return JSON output".to_owned()),
                ),
            },
            Ok(status) => {
                let stderr = self
                    .detail(id)
                    .map(|(_, lines)| lines.join("\n"))
                    .unwrap_or_default();
                self.finish(
                    id,
                    State::Failed,
                    code,
                    None,
                    Some(failure(&stderr, status)),
                );
            }
            Err(error) => self.finish(
                id,
                State::Failed,
                None,
                None,
                Some(format!("could not wait for eps: {error}")),
            ),
        }
    }

    /// Take this job's turn in its queue, saying what it waits for; `None`
    /// when it is cancelled first.
    async fn wait_for_turn(
        &self,
        id: u64,
        lock: Arc<QueueLock<()>>,
        cancel: &Notify,
    ) -> Option<OwnedMutexGuard<()>> {
        if let Ok(turn) = lock.clone().try_lock_owned() {
            return Some(turn);
        }
        let ahead = {
            let table = self.table();
            let queue = table
                .records
                .iter()
                .find(|record| record.view.id == id)
                .map(|record| record.queue.clone());
            table
                .records
                .iter()
                .find(|record| {
                    Some(&record.queue) == queue.as_ref() && record.view.state == State::Running
                })
                .map(|record| format!("job {} ({})", record.view.id, record.view.label))
        };
        self.update(id, |record| {
            record.view.waiting_for =
                Some(ahead.unwrap_or_else(|| "an earlier job on this episode".to_owned()));
        });
        tokio::select! {
            turn = lock.lock_owned() => Some(turn),
            () = cancel.notified() => None,
        }
    }

    fn finish(
        &self,
        id: u64,
        state: State,
        exit_code: Option<i32>,
        result: Option<Value>,
        error: Option<String>,
    ) {
        self.update(id, |record| {
            record.view.state = state;
            record.view.finished_at = Some(now());
            record.view.waiting_for = None;
            record.view.exit_code = exit_code;
            record.view.result = result;
            record.view.error = error;
        });
        prune(&mut self.table());
    }

    fn line(&self, id: u64, text: &[u8], complete: bool) {
        let text = String::from_utf8_lossy(text).trim_end().to_owned();
        if text.is_empty() {
            return;
        }
        self.update(id, |record| {
            record.view.progress = Some(text.clone());
            if complete {
                if record.stderr.len() == STDERR_LINES {
                    record.stderr.pop_front();
                }
                record.stderr.push_back(text);
                record.view.stderr_lines += 1;
            }
        });
    }
}

/// Read a job's stderr into its log. A line redrawn with carriage returns,
/// as progress bars do, updates the progress shown without filling the log.
async fn read_progress(jobs: Jobs, id: u64, stream: impl AsyncRead + Unpin) {
    let mut stream = stream;
    let mut chunk = [0u8; 8192];
    let mut current = Vec::new();
    let mut redrawn = Vec::new();
    while let Ok(read) = stream.read(&mut chunk).await {
        if read == 0 {
            break;
        }
        for &byte in &chunk[..read] {
            match byte {
                b'\r' => {
                    if !current.is_empty() {
                        jobs.line(id, &current, false);
                        redrawn = std::mem::take(&mut current);
                    }
                }
                b'\n' => {
                    // `\r\n` ends a line too; keep the text before the `\r`.
                    let finished = if current.is_empty() {
                        std::mem::take(&mut redrawn)
                    } else {
                        std::mem::take(&mut current)
                    };
                    redrawn.clear();
                    jobs.line(id, &finished, true);
                }
                _ if current.len() < LINE_BYTES => current.push(byte),
                _ => {}
            }
        }
    }
    let last = if current.is_empty() { redrawn } else { current };
    jobs.line(id, &last, true);
}

/// Stop a job's process group: politely, then by force.
async fn stop(child: &mut Child) -> std::io::Result<ExitStatus> {
    signal_group(child, Stop::Terminate);
    match tokio::time::timeout(STOP_GRACE, child.wait()).await {
        Ok(status) => status,
        Err(_) => {
            signal_group(child, Stop::Kill);
            child.wait().await
        }
    }
}

enum Stop {
    Terminate,
    Kill,
}

#[cfg(unix)]
fn signal_group(child: &Child, stop: Stop) {
    let Some(pid) = child.id() else {
        return;
    };
    let signal = match stop {
        Stop::Terminate => libc::SIGTERM,
        Stop::Kill => libc::SIGKILL,
    };
    // SAFETY: kill(2) with a negative pid signals one process group. The
    // child leads its own group (process_group(0)) and has not been reaped,
    // so the group is the job's and nothing else's.
    unsafe {
        libc::kill(-(pid as libc::pid_t), signal);
    }
}

/// Windows has no process groups to signal; stopping `eps` leaves a tool it
/// started to finish on its own, without its output being renamed into place.
#[cfg(not(unix))]
fn signal_group(child: &mut Child, _stop: Stop) {
    let _ = child.start_kill();
}

/// What a failed command said: its `Error:` message when it printed one,
/// otherwise its last few lines.
fn failure(stderr: &str, status: ExitStatus) -> String {
    let lines = stderr.lines().collect::<Vec<_>>();
    let from = lines
        .iter()
        .rposition(|line| line.starts_with("Error: "))
        .unwrap_or(lines.len().saturating_sub(10));
    let message = lines[from..].join("\n");
    let message = message.strip_prefix("Error: ").unwrap_or(&message).trim();
    if message.is_empty() {
        format!("eps exited with {status}")
    } else {
        message.to_owned()
    }
}

/// Keep every unfinished job and the most recent finished ones.
fn prune(table: &mut Table) {
    let mut finished = table
        .records
        .iter()
        .filter(|record| record.view.state.finished())
        .count();
    table.records.retain(|record| {
        if finished > HISTORY && record.view.state.finished() {
            finished -= 1;
            false
        } else {
            true
        }
    });
    let live = table
        .records
        .iter()
        .filter(|record| !record.view.state.finished())
        .map(|record| record.queue.clone())
        .collect::<std::collections::HashSet<_>>();
    table.queues.retain(|queue, _| live.contains(queue));
}

/// The command line as a person would type it.
pub fn display(arguments: &[OsString]) -> String {
    std::iter::once(OsStr::new("eps"))
        .chain(arguments.iter().map(OsString::as_os_str))
        .map(quote)
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote(argument: &OsStr) -> String {
    let text = argument.to_string_lossy();
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_./:=@%+,".contains(character));
    if plain {
        text.into_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(jobs: &Jobs, queue: &str, script: &str) -> u64 {
        jobs.submit(JobSpec {
            action: "test",
            label: script.to_owned(),
            episode: None,
            section: None,
            queue: queue.to_owned(),
            arguments: ["-c", script].map(OsString::from).to_vec(),
        })
        .unwrap()
    }

    async fn settle(jobs: &Jobs, id: u64) -> (JobView, Vec<String>) {
        for _ in 0..400 {
            let (view, lines) = jobs.detail(id).unwrap();
            if view.state.finished() {
                return (view, lines);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("job {id} did not finish");
    }

    fn sh() -> Jobs {
        Jobs::new(PathBuf::from("/bin/sh"))
    }

    #[tokio::test]
    async fn a_job_reports_json_output_or_the_error_it_printed() {
        let jobs = sh();
        let ok = shell(&jobs, "a", r#"echo 'working' >&2; echo '{"applied":true}'"#);
        let (view, lines) = settle(&jobs, ok).await;
        assert_eq!(view.state, State::Succeeded);
        assert_eq!(view.result, Some(serde_json::json!({ "applied": true })));
        assert_eq!(lines, ["working"]);

        let failed = shell(
            &jobs,
            "b",
            "echo 'Error: date must be YYYY-MM-DD' >&2; exit 1",
        );
        let (view, _) = settle(&jobs, failed).await;
        assert_eq!(view.state, State::Failed);
        assert_eq!(view.exit_code, Some(1));
        assert_eq!(view.error.as_deref(), Some("date must be YYYY-MM-DD"));
    }

    #[tokio::test]
    async fn progress_redrawn_in_place_does_not_fill_the_log() {
        let jobs = sh();
        let id = shell(
            &jobs,
            "a",
            r"printf ' 10%%\r 50%%\r100%%\nDone\r\n' >&2; echo '{}'",
        );
        let (view, lines) = settle(&jobs, id).await;
        assert_eq!(lines, ["100%", "Done"]);
        assert_eq!(view.progress.as_deref(), Some("Done"));
    }

    #[tokio::test]
    async fn jobs_in_one_queue_run_one_at_a_time() {
        let jobs = sh();
        let first = shell(&jobs, "episode:x", "sleep 0.4; echo '{}'");
        let second = shell(&jobs, "episode:x", "echo '{}'");
        let other = shell(&jobs, "episode:y", "echo '{}'");
        tokio::time::sleep(Duration::from_millis(150)).await;
        let waiting = jobs.detail(second).unwrap().0;
        assert_eq!(waiting.state, State::Queued);
        assert!(
            waiting
                .waiting_for
                .as_deref()
                .unwrap()
                .starts_with(&format!("job {first} ")),
            "{waiting:?}"
        );
        assert_eq!(settle(&jobs, other).await.0.state, State::Succeeded);
        let (first, _) = settle(&jobs, first).await;
        let (second, _) = settle(&jobs, second).await;
        assert!(second.started_at.unwrap() >= first.finished_at.unwrap());
    }

    #[tokio::test]
    async fn cancelling_stops_the_tools_a_job_started() {
        let jobs = sh();
        let temp = tempfile::tempdir().unwrap();
        let started = temp.path().join("started");
        let survived = temp.path().join("survived");
        // A stand-in for FFmpeg: a grandchild that would outlive its parent
        // and finish its work if only the parent were stopped.
        let id = shell(
            &jobs,
            "a",
            &format!(
                "(sleep 1; touch '{}') & touch '{}'; wait",
                survived.display(),
                started.display()
            ),
        );
        let queued_behind = shell(&jobs, "a", "echo '{}'");
        for _ in 0..200 {
            if started.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(started.exists(), "the job did not start");

        assert_eq!(jobs.cancel(queued_behind), Ok(()));
        assert_eq!(settle(&jobs, queued_behind).await.0.state, State::Cancelled);
        assert_eq!(jobs.cancel(id), Ok(()));
        let (view, _) = settle(&jobs, id).await;
        assert_eq!(view.state, State::Cancelled);
        assert_eq!(jobs.cancel(id), Err(Refusal::Finished));
        assert_eq!(jobs.cancel(9999), Err(Refusal::NotFound));

        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(
            !survived.exists(),
            "the job's tool outlived its cancellation"
        );
    }

    #[test]
    fn command_lines_are_shown_as_they_would_be_typed() {
        let arguments = [
            "--config",
            "/a b/eps.toml",
            "episode",
            "new",
            "--",
            "2026-12-21",
            "The host's show",
        ]
        .map(OsString::from);
        assert_eq!(
            display(&arguments),
            r"eps --config '/a b/eps.toml' episode new -- 2026-12-21 'The host'\''s show'"
        );
    }
}
