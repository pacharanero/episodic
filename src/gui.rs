// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Browser adapter for one channel workspace. Episode inspection, milestones
//! and links use the same engine functions as `episode inspect` and
//! `episode links`.
//!
//! There is deliberately no generic command endpoint. The page can ask only
//! for the typed actions in [`actions`], each previewed with a dry run and
//! then run as a job: a registry command in a child `eps` process ([`jobs`]).
//!
//! The only workspace files served are an episode's thumbnail, its frame
//! candidates, a fixed set of text artefacts and its captions read as a
//! transcript, each resolved by name inside one episode folder and refused if
//! it resolves outside the episodes root. This is not a workspace file server.

mod actions;
mod jobs;

use crate::{channel, episode, lifecycle, links, milestone, publicity, transcript};
use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path as WebPath, State},
    http::{HeaderMap, Request, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Serialize;
use serde_json::json;
use std::{
    collections::hash_map::DefaultHasher,
    ffi::OsString,
    fs,
    hash::{Hash, Hasher},
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};
use tokio::sync::Semaphore;

/// Frame candidates listed per episode. Extraction makes a dozen or so.
const FRAME_LIMIT: usize = 48;
const IMAGE_LIMIT: u64 = 16 * 1024 * 1024;
const TEXT_LIMIT: u64 = 256 * 1024;
/// Largest captions file the transcript view parses: hours of word-level cues.
const TRANSCRIPT_LIMIT: u64 = 8 * 1024 * 1024;
/// Seconds of speech per transcript paragraph, as in the prompt digest.
const TRANSCRIPT_BLOCK_SECONDS: f64 = 30.0;
/// Upper bound on the frontend loaded into memory at startup.
const FRONTEND_LIMIT: u64 = 32 * 1024 * 1024;

/// The shape of `/api/workspace`. The page checks it, so a page from one
/// build talking to a server from another says so instead of failing to
/// render. Increase it whenever a field the page relies on changes.
pub const API_VERSION: u32 = 6;

/// Text artefacts that can be previewed, by kind and file suffix.
const PREVIEWS: &[(&str, &str)] = &[
    ("metadata", ".episode-data.md"),
    ("show_notes", ".md"),
    ("chapters", ".chapters.txt"),
    ("tags", ".tags.txt"),
    ("description", ".youtube-description.txt"),
    ("captions", ".srt"),
    ("transcript", ".txt"),
];

#[derive(Clone)]
struct Server {
    config: PathBuf,
    frontend: Arc<Frontend>,
    authority: String,
    token: String,
    /// Workspace scans: refused rather than queued when busy.
    reads: Arc<Semaphore>,
    /// Single-file reads: queued, so a board of thumbnails loads in turn.
    files: Arc<Semaphore>,
    jobs: jobs::Jobs,
}

pub fn run(
    config: Option<PathBuf>,
    assets: Option<PathBuf>,
    port: u16,
    dry_run: bool,
) -> Result<()> {
    let config = channel::resolve_path(config.as_deref())?;
    channel::load(&config)?;
    // Loaded once: a server always serves the page it was started with, even
    // if gui/dist is rebuilt while it runs.
    let (frontend, source) = match &assets {
        Some(directory) => (
            Frontend::load(directory)?,
            format!("from {}", directory.display()),
        ),
        None => (Frontend::built_in()?, "built into eps".to_owned()),
    };
    let frontend = Arc::new(frontend);
    // Jobs run this same binary, as `eps mcp` does.
    let executable = std::env::current_exe().context("could not locate the eps executable")?;
    if dry_run {
        eprintln!("Would serve the workbench {source} on 127.0.0.1:{port}");
        return Ok(());
    }
    tokio::runtime::Runtime::new()?.block_on(async move {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
        let authority = listener.local_addr()?.to_string();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let jobs = jobs::Jobs::new(executable);
        let state = Server {
            config,
            frontend,
            authority: authority.clone(),
            token: token.clone(),
            reads: Arc::new(Semaphore::new(3)),
            files: Arc::new(Semaphore::new(4)),
            jobs: jobs.clone(),
        };
        println!("http://{authority}/#{token}");
        eprintln!(
            "Workbench running. Local steps run only after a dry-run preview; nothing is uploaded or posted. Keep the URL private. Press Ctrl+C to stop."
        );
        axum::serve(listener, router(state))
            .with_graceful_shutdown(shutdown_signal())
            .await?;
        // Jobs run in their own process groups, out of reach of the
        // terminal's Ctrl+C, so stop them here rather than orphan them.
        jobs.shutdown().await;
        Ok(())
    })
}

async fn shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
}

fn router(state: Server) -> Router {
    Router::new()
        .route("/api/workspace", get(workspace))
        .route("/api/fingerprint", get(fingerprint))
        .route("/api/episodes/{base}/thumbnail", get(thumbnail))
        .route("/api/episodes/{base}/frames/{name}", get(frame))
        .route("/api/episodes/{base}/artefacts/{kind}", get(preview))
        .route("/api/episodes/{base}/transcript", get(transcript))
        .route("/api/plan", post(plan))
        .route("/api/jobs", get(list_jobs).post(start_job))
        .route("/api/jobs/{id}", get(job_detail))
        .route("/api/jobs/{id}/cancel", post(cancel_job))
        .route("/", get(index))
        .route("/assets/{*path}", get(asset))
        .route("/licences.md", get(licences))
        .route("/favicon.ico", get(|| async { StatusCode::NO_CONTENT }))
        .layer(middleware::from_fn_with_state(state.clone(), protect))
        .with_state(state)
}

fn authorised(headers: &HeaderMap, state: &Server, api: bool) -> bool {
    if headers.get(header::HOST).and_then(|h| h.to_str().ok()) != Some(&state.authority) {
        return false;
    }
    if let Some(origin) = headers.get(header::ORIGIN)
        && origin.to_str().ok() != Some(&format!("http://{}", state.authority))
    {
        return false;
    }
    !api || headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        == Some(&format!("Bearer {}", state.token))
}

async fn protect(State(state): State<Server>, request: Request<Body>, next: Next) -> Response {
    if !authorised(
        request.headers(),
        &state,
        request.uri().path().starts_with("/api/"),
    ) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    // Images are fetched with the bearer token and shown from blob: URLs.
    headers.insert(header::CONTENT_SECURITY_POLICY, "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data: blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'".parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    headers.insert("referrer-policy", "no-referrer".parse().unwrap());
    response
}

async fn index(State(state): State<Server>) -> Response {
    state.frontend.response("index.html")
}

async fn asset(State(state): State<Server>, WebPath(path): WebPath<String>) -> Response {
    state.frontend.response(&format!("assets/{path}"))
}

async fn licences(State(state): State<Server>) -> Response {
    state.frontend.response(LICENCES)
}

/// The frontend `build.rs` found in `gui/dist` when this binary was built:
/// `FILES` pairs each name with its bytes, and is empty if there was none.
mod built_in {
    include!(concat!(env!("OUT_DIR"), "/frontend.rs"));
}

/// The notices of the libraries bundled into the page, which the bundle
/// itself drops. Vite writes them beside `index.html`.
const LICENCES: &str = "licences.md";

/// The built frontend, held in memory: `index.html`, the JavaScript and CSS
/// directly under `assets/`, and the bundled libraries' licences. Nothing
/// else in the build is served.
struct Frontend {
    files: std::collections::HashMap<String, (&'static str, Bytes)>,
}

impl Frontend {
    /// The frontend built into this binary.
    fn built_in() -> Result<Self> {
        if built_in::FILES.is_empty() {
            bail!(
                "this eps was built without the workbench frontend; pass --assets with a frontend build (npm --prefix gui run build makes gui/dist), or build eps again once gui/dist exists"
            );
        }
        Self::from_files(
            built_in::FILES
                .iter()
                .map(|&(name, bytes)| (name.to_owned(), Bytes::from_static(bytes))),
        )
    }

    /// A frontend build in a directory, read once at startup.
    fn load(directory: &Path) -> Result<Self> {
        let directory = directory
            .canonicalize()
            .context("frontend directory not found; run npm ci && npm run build in gui/")?;
        let mut candidates = vec!["index.html".to_owned(), LICENCES.to_owned()];
        if let Ok(entries) = fs::read_dir(directory.join("assets")) {
            for entry in entries.filter_map(|entry| entry.ok()) {
                if let Ok(name) = entry.file_name().into_string() {
                    candidates.push(format!("assets/{name}"));
                }
            }
        }
        let mut files = Vec::new();
        let mut total = 0;
        for key in candidates {
            if content_type(&key).is_none() {
                continue;
            }
            // Symlinks out of the frontend directory are not followed.
            let Ok(path) = directory.join(&key).canonicalize() else {
                continue;
            };
            if !path.starts_with(&directory) || !path.is_file() {
                continue;
            }
            total += fs::metadata(&path)?.len();
            if total > FRONTEND_LIMIT {
                bail!(
                    "frontend in {} is larger than expected",
                    directory.display()
                );
            }
            files.push((key, Bytes::from(fs::read(&path)?)));
        }
        Self::from_files(files)
    }

    fn from_files(files: impl IntoIterator<Item = (String, Bytes)>) -> Result<Self> {
        let files: std::collections::HashMap<_, _> = files
            .into_iter()
            .filter_map(|(key, bytes)| Some((key.clone(), (content_type(&key)?, bytes))))
            .collect();
        if !files.contains_key("index.html") {
            bail!("frontend index.html not found; run npm run build in gui/");
        }
        Ok(Self { files })
    }

    fn response(&self, key: &str) -> Response {
        match self.files.get(key) {
            Some((content_type, bytes)) => {
                ([(header::CONTENT_TYPE, *content_type)], bytes.clone()).into_response()
            }
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }
}

/// The type a frontend file is served as, or `None` if it is not served.
fn content_type(key: &str) -> Option<&'static str> {
    if key == LICENCES {
        return Some("text/plain; charset=utf-8");
    }
    match key.rsplit_once('.')?.1 {
        "html" => Some("text/html; charset=utf-8"),
        "js" => Some("text/javascript; charset=utf-8"),
        "css" => Some("text/css; charset=utf-8"),
        _ => None,
    }
}

#[derive(Serialize)]
struct Workspace {
    api_version: u32,
    channel: channel::ChannelIdentity,
    channel_links: Vec<links::Link>,
    stages: &'static [&'static str],
    models: Vec<Routing>,
    /// What the page may run, with each command's safety class.
    actions: Vec<actions::Available>,
    episodes: Vec<Entry>,
    fingerprint: String,
}

#[derive(Serialize)]
struct Routing {
    task: String,
    profile: String,
    provider: String,
    model: String,
}

#[derive(Serialize)]
struct Entry {
    entry: lifecycle::EpisodeEntry,
    report: Option<episode::EpisodeReport>,
    error: Option<String>,
    links: links::EpisodeLinks,
    frames: Vec<String>,
    /// Changes whenever the thumbnail file does, so the page refetches it
    /// only then. Absent when there is no thumbnail.
    thumbnail: Option<String>,
    /// Media that can be processed into the upload master.
    sources: Vec<milestone::MediaFile>,
}

async fn workspace(State(state): State<Server>) -> Response {
    let Ok(permit) = state.reads.clone().try_acquire_owned() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "Workspace is busy; refresh shortly.",
        )
            .into_response();
    };
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read_workspace(&state.config)
    })
    .await
    {
        Ok(Ok(data)) => Json(data).into_response(),
        // Do not echo config parse errors or arbitrary file contents into HTTP.
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not read workspace. Check the configuration and episode directories.",
        )
            .into_response(),
    }
}

async fn fingerprint(State(state): State<Server>) -> Response {
    let Ok(permit) = state.reads.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        workspace_fingerprint(&state.config)
    })
    .await
    {
        Ok(Ok(value)) => Json(serde_json::json!({ "fingerprint": value })).into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn thumbnail(State(state): State<Server>, WebPath(base): WebPath<String>) -> Response {
    serve_file(state, move |config| {
        let folder = locate(config, &base)?;
        let file = contained(&folder, &format!("{base}.thumbnail.png"))?;
        read_image(&file)
    })
    .await
}

async fn frame(
    State(state): State<Server>,
    WebPath((base, name)): WebPath<(String, String)>,
) -> Response {
    serve_file(state, move |config| {
        if !milestone::is_frame_name(&name) {
            bail!("not a frame name");
        }
        let folder = locate(config, &base)?;
        let file = contained(&folder, &format!("{base}.frames/{name}"))?;
        read_image(&file)
    })
    .await
}

async fn preview(
    State(state): State<Server>,
    WebPath((base, kind)): WebPath<(String, String)>,
) -> Response {
    serve_file(state, move |config| {
        let suffix = PREVIEWS
            .iter()
            .find(|(known, _)| *known == kind)
            .map(|(_, suffix)| *suffix)
            .context("unknown preview")?;
        let folder = locate(config, &base)?;
        let file = contained(&folder, &format!("{base}{suffix}"))?;
        let bytes = fs::metadata(&file)?.len();
        let mut buffer = Vec::new();
        fs::File::open(&file)?
            .take(TEXT_LIMIT)
            .read_to_end(&mut buffer)?;
        let body = serde_json::to_vec(&serde_json::json!({
            "kind": kind,
            "bytes": bytes,
            "truncated": bytes > TEXT_LIMIT,
            "text": String::from_utf8_lossy(&buffer),
        }))?;
        Ok(("application/json", body))
    })
    .await
}

#[derive(Serialize)]
struct Transcript {
    source: String,
    /// When the last cue ends, in seconds and as shown.
    end: u64,
    end_timestamp: String,
    blocks: Vec<TranscriptBlock>,
}

#[derive(Serialize)]
struct TranscriptBlock {
    start: f64,
    timestamp: String,
    text: String,
    /// The video at this moment, once a video ID is recorded.
    watch: Option<String>,
}

/// The captions as timestamped paragraphs, parsed by the engine rather than
/// the page.
async fn transcript(State(state): State<Server>, WebPath(base): WebPath<String>) -> Response {
    serve_file(state, move |config| {
        let folder = locate(config, &base)?;
        let source = format!("{base}.srt");
        let file = contained(&folder, &source)?;
        if fs::metadata(&file)?.len() > TRANSCRIPT_LIMIT {
            bail!("captions too large to show");
        }
        let cues = transcript::parse(&String::from_utf8_lossy(&fs::read(&file)?));
        let fields = episode::inspect(&folder)
            .map(|report| report.fields)
            .unwrap_or_default();
        let blocks = transcript::blocks(&cues, TRANSCRIPT_BLOCK_SECONDS)
            .into_iter()
            .map(|block| TranscriptBlock {
                timestamp: transcript::format_timestamp(block.start),
                watch: links::watch_at(&fields, block.start as u64),
                start: block.start,
                text: block.text,
            })
            .collect();
        let end = transcript::end_seconds(&cues);
        let body = serde_json::to_vec(&Transcript {
            source,
            end,
            end_timestamp: transcript::format_timestamp(end as f64),
            blocks,
        })?;
        Ok(("application/json", body))
    })
    .await
}

/// A refusal the page can show: one sentence, in a JSON `error` field.
fn refused(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

/// Check an action off the async runtime, since it reads the workspace.
async fn resolve(
    state: &Server,
    action: actions::Action,
) -> Result<actions::Resolved, (StatusCode, String)> {
    let config = state.config.clone();
    match tokio::task::spawn_blocking(move || action.resolve(&config)).await {
        Ok(Ok(resolved)) => Ok(resolved),
        Ok(Err(error)) => Err((StatusCode::UNPROCESSABLE_ENTITY, format!("{error:#}"))),
        Err(_) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "The request could not be checked.".to_owned(),
        )),
    }
}

/// The whole `eps` argument list for an action.
fn invocation(config: &Path, resolved: &actions::Resolved, dry_run: bool) -> Vec<OsString> {
    let mut arguments = vec![
        OsString::from("--config"),
        config.into(),
        "--format".into(),
        "json".into(),
    ];
    if dry_run {
        arguments.push("--dry-run".into());
    }
    arguments.extend(resolved.command.iter().map(OsString::from));
    arguments.extend(resolved.arguments.iter().cloned());
    arguments
}

/// An action's dry run: what it would do, shown before it can be run.
async fn plan(State(state): State<Server>, Json(action): Json<actions::Action>) -> Response {
    let resolved = match resolve(&state, action).await {
        Ok(resolved) => resolved,
        Err((status, message)) => return refused(status, message),
    };
    match state
        .jobs
        .plan(&invocation(&state.config, &resolved, true))
        .await
    {
        Ok(plan) => Json(json!({
            "action": resolved.action,
            "label": resolved.label,
            "safety": resolved.safety,
            "command": jobs::display(&invocation(&state.config, &resolved, false)),
            "plan": plan,
        }))
        .into_response(),
        Err(message) => refused(StatusCode::UNPROCESSABLE_ENTITY, message),
    }
}

async fn start_job(State(state): State<Server>, Json(action): Json<actions::Action>) -> Response {
    let resolved = match resolve(&state, action).await {
        Ok(resolved) => resolved,
        Err((status, message)) => return refused(status, message),
    };
    let spec = jobs::JobSpec {
        action: resolved.action,
        arguments: invocation(&state.config, &resolved, false),
        label: resolved.label,
        episode: resolved.episode,
        section: resolved.section,
        queue: resolved.queue,
    };
    match state.jobs.submit(spec) {
        Ok(id) => (StatusCode::ACCEPTED, Json(json!({ "id": id }))).into_response(),
        Err(_) => refused(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many jobs are waiting. Let some finish, then try again.",
        ),
    }
}

async fn list_jobs(State(state): State<Server>) -> Response {
    Json(json!({ "jobs": state.jobs.list() })).into_response()
}

async fn job_detail(State(state): State<Server>, WebPath(id): WebPath<u64>) -> Response {
    match state.jobs.detail(id) {
        Some((job, stderr)) => Json(json!({ "job": job, "stderr": stderr })).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn cancel_job(State(state): State<Server>, WebPath(id): WebPath<u64>) -> Response {
    match state.jobs.cancel(id) {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(jobs::Refusal::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => refused(StatusCode::CONFLICT, "That job has already finished."),
    }
}

/// Run a blocking single-file read. Every failure is a plain 404, so the
/// response never says whether a path exists outside what was asked for.
async fn serve_file<F>(state: Server, read: F) -> Response
where
    F: FnOnce(&Path) -> Result<(&'static str, Vec<u8>)> + Send + 'static,
{
    let Ok(permit) = state.files.clone().acquire_owned().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read(&state.config)
    })
    .await
    {
        Ok(Ok((content_type, bytes))) => {
            ([(header::CONTENT_TYPE, content_type)], bytes).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The folder of the one episode with this base name, after checking it and
/// its top-level entries stay inside the episodes root.
fn locate(config_path: &Path, base: &str) -> Result<PathBuf> {
    if lifecycle_base(base).is_none() {
        bail!("not an episode name");
    }
    let config = channel::load(config_path)?;
    let root = config.episodes_path(config_path)?;
    let matches = lifecycle::list(&root, None)?
        .episodes
        .into_iter()
        .filter(|entry| entry.base == base)
        .collect::<Vec<_>>();
    let [entry] = matches.as_slice() else {
        bail!("episode not found or ambiguous");
    };
    safe_episode(&entry.path, &root)?;
    Ok(entry.path.canonicalize()?)
}

fn lifecycle_base(base: &str) -> Option<&str> {
    (base.len() <= 200
        && !base.starts_with('.')
        && base
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')))
    .then_some(base)
}

/// A regular file at `relative` inside a canonical episode folder, refused if
/// any symlink takes it outside that folder.
fn contained(folder: &Path, relative: &str) -> Result<PathBuf> {
    let file = folder.join(relative).canonicalize()?;
    if !file.starts_with(folder) || !file.is_file() {
        bail!("not a file in the episode folder");
    }
    Ok(file)
}

fn read_image(file: &Path) -> Result<(&'static str, Vec<u8>)> {
    if fs::metadata(file)?.len() > IMAGE_LIMIT {
        bail!("image too large to preview");
    }
    let bytes = fs::read(file)?;
    let content_type = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else {
        bail!("not a PNG or JPEG image");
    };
    Ok((content_type, bytes))
}

fn read_workspace(config_path: &Path) -> Result<Workspace> {
    let config = channel::load(config_path)?;
    let episodes_path = config.episodes_path(config_path)?;
    let draftable = publicity::draftable(&channel::workspace_root(config_path)?);
    let mut entries = Vec::new();
    for entry in lifecycle::list(&episodes_path, None)?.episodes {
        let report = if entry.has_metadata {
            safe_episode(&entry.path, &episodes_path).and_then(|()| episode::inspect(&entry.path))
        } else {
            Err(anyhow::anyhow!("No episode record"))
        };
        let (report, error) = match report {
            Ok(report) => (Some(report), None),
            Err(_) => (
                None,
                Some(
                    if entry.has_metadata {
                        "Episode could not be inspected safely"
                    } else {
                        "No episode record"
                    }
                    .to_owned(),
                ),
            ),
        };
        let (links, frames, thumbnail, sources) = match &report {
            Some(report) => (
                links::for_episode(&config, &draftable, report).unwrap_or_default(),
                milestone::frames(&report.episode_path, &report.base)
                    .into_iter()
                    .take(FRAME_LIMIT)
                    .collect(),
                version(
                    &report
                        .episode_path
                        .join(format!("{}.thumbnail.png", report.base)),
                ),
                milestone::processing_sources(&report.episode_path, &report.base),
            ),
            None => (links::EpisodeLinks::default(), Vec::new(), None, Vec::new()),
        };
        entries.push(Entry {
            entry,
            report,
            error,
            links,
            frames,
            thumbnail,
            sources,
        });
    }
    let mut models = Vec::new();
    let channel_links = links::channel(&config);
    if let Some(policy) = config.llm {
        for (task, profile) in
            std::iter::once(("Default".to_owned(), policy.default_profile)).chain(policy.tasks)
        {
            if let Some(model) = policy.profiles.get(&profile) {
                models.push(Routing {
                    task,
                    profile,
                    provider: model.provider.clone(),
                    model: model.model.clone(),
                });
            }
        }
    }
    Ok(Workspace {
        api_version: API_VERSION,
        channel: config.channel,
        channel_links,
        stages: lifecycle::STAGES,
        models,
        actions: actions::available(),
        episodes: entries,
        fingerprint: workspace_fingerprint(config_path)?,
    })
}

/// Size and modification time of a file, as an opaque change marker.
fn version(path: &Path) -> Option<String> {
    let metadata = fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!("{}-{modified}", metadata.len()))
}

/// A cheap marker that changes when the configuration, the set of episode
/// folders, or any top-level file or frame in them changes. The page polls it
/// and refreshes only when it moves. Reads metadata only, never contents.
fn workspace_fingerprint(config_path: &Path) -> Result<String> {
    let config = channel::load(config_path)?;
    let root = config.episodes_path(config_path)?;
    let mut hasher = DefaultHasher::new();
    version(config_path).hash(&mut hasher);
    for entry in lifecycle::list(&root, None)?.episodes {
        entry.path.hash(&mut hasher);
        let frames = entry.path.join(format!("{}.frames", entry.base));
        for directory in [&entry.path, &frames] {
            let Ok(children) = fs::read_dir(directory) else {
                continue;
            };
            let mut seen = children
                .filter_map(|child| child.ok())
                .map(|child| {
                    let path = child.path();
                    (child.file_name(), version(&path))
                })
                .collect::<Vec<_>>();
            seen.sort();
            seen.hash(&mut hasher);
        }
    }
    Ok(format!("{:016x}", hasher.finish()))
}

// Inspection reads only canonical, top-level artefacts. Refuse symlinks outside
// the configured episodes root before letting that existing reader open them.
fn safe_episode(path: &Path, root: &Path) -> Result<()> {
    let root = root.canonicalize()?;
    if !path.canonicalize()?.starts_with(&root) {
        bail!("episode outside workspace");
    }
    for child in fs::read_dir(path)? {
        let child = child?.path();
        if child.is_symlink() && !child.canonicalize()?.starts_with(&root) {
            bail!("artefact outside workspace");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "[channel]\nid='fixture'\nname='Fixture'\ntimezone='Europe/London'\n";

    #[test]
    fn access_requires_exact_host_origin_and_api_token() {
        let server = Server {
            config: PathBuf::new(),
            frontend: Arc::new(Frontend {
                files: Default::default(),
            }),
            authority: "127.0.0.1:1234".into(),
            token: "secret".into(),
            reads: Arc::new(Semaphore::new(2)),
            files: Arc::new(Semaphore::new(2)),
            jobs: jobs::Jobs::new(PathBuf::new()),
        };
        let mut headers = HeaderMap::new();
        assert!(!authorised(&headers, &server, false));
        headers.insert(header::HOST, server.authority.parse().unwrap());
        assert!(authorised(&headers, &server, false));
        assert!(!authorised(&headers, &server, true));
        headers.insert(header::AUTHORIZATION, "Bearer secret".parse().unwrap());
        assert!(authorised(&headers, &server, true));
        for origin in [
            "https://example.org",
            "null",
            "http://localhost:1234",
            "http://127.0.0.1:9999",
        ] {
            headers.insert(header::ORIGIN, origin.parse().unwrap());
            assert!(!authorised(&headers, &server, true));
        }
        headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
        assert!(authorised(&headers, &server, true));
        headers.insert(header::HOST, "attacker.example:1234".parse().unwrap());
        assert!(!authorised(&headers, &server, true));
    }

    #[test]
    fn a_frontend_serves_its_page_scripts_styles_and_licences_only() {
        let frontend = Frontend::from_files(
            [
                ("index.html", "page"),
                ("assets/app.js", "script"),
                ("assets/app.css", "style"),
                ("assets/app.js.map", "source map"),
                ("licences.md", "# Licenses"),
                ("notes.md", "notes"),
            ]
            .map(|(key, text)| (key.to_owned(), Bytes::from_static(text.as_bytes()))),
        )
        .unwrap();
        let served = |key: &str| frontend.files.get(key).map(|(kind, _)| *kind);
        assert_eq!(served("index.html"), Some("text/html; charset=utf-8"));
        assert_eq!(
            served("assets/app.js"),
            Some("text/javascript; charset=utf-8")
        );
        assert_eq!(served("assets/app.css"), Some("text/css; charset=utf-8"));
        assert_eq!(served("licences.md"), Some("text/plain; charset=utf-8"));
        assert_eq!(served("assets/app.js.map"), None);
        assert_eq!(served("notes.md"), None);
        let pageless =
            Frontend::from_files([("assets/app.js".to_owned(), Bytes::from_static(b"script"))]);
        assert!(pageless.is_err_and(|error| error.to_string().contains("index.html")));
    }

    #[test]
    fn workspace_exposes_routing_but_not_credential_references() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("eps.toml");
        fs::write(&config, format!("{CONFIG}[llm]\ndefault_profile='editor'\n[llm.profiles.editor]\nprovider='anthropic'\nmodel='example'\napi_key_env='DO_NOT_EXPOSE_ME'\n")).unwrap();
        let value = serde_json::to_value(read_workspace(&config).unwrap()).unwrap();
        assert_eq!(value["models"][0]["model"], "example");
        assert!(!value.to_string().contains("DO_NOT_EXPOSE_ME"));
        assert_eq!(value["episodes"], serde_json::json!([]));
    }

    #[cfg(unix)]
    #[test]
    fn inspection_refuses_outside_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let folder = root.path().join("2026.11.23-example");
        fs::create_dir(&folder).unwrap();
        assert!(safe_episode(&folder, root.path()).is_ok());
        fs::write(outside.path().join("secret"), "private").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret"),
            folder.join("example.tags.txt"),
        )
        .unwrap();
        assert!(safe_episode(&folder, root.path()).is_err());
        assert!(safe_episode(outside.path(), root.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn served_files_stay_inside_their_episode_folder() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("eps.toml");
        fs::write(&config, CONFIG).unwrap();
        let base = "2026.11.23-example";
        let folder = temp.path().join("episodes/in-progress").join(base);
        let frames = folder.join(format!("{base}.frames"));
        fs::create_dir_all(&frames).unwrap();
        fs::write(
            folder.join(format!("{base}.thumbnail.png")),
            b"\x89PNG\r\n\x1a\nrest",
        )
        .unwrap();
        fs::write(frames.join("frame-01.jpg"), [0xFF, 0xD8, 0xFF, 0xE0]).unwrap();
        fs::write(frames.join("notes.jpg"), b"not an image").unwrap();
        // A symlink inside the frames directory that escapes the episode.
        fs::write(
            temp.path().join("eps-secret.png"),
            b"\x89PNG\r\n\x1a\nsecret",
        )
        .unwrap();
        std::os::unix::fs::symlink(temp.path().join("eps-secret.png"), frames.join("leak.png"))
            .unwrap();

        let folder = locate(&config, base).unwrap();
        let thumbnail = contained(&folder, &format!("{base}.thumbnail.png")).unwrap();
        assert_eq!(read_image(&thumbnail).unwrap().0, "image/png");
        let frame = contained(&folder, &format!("{base}.frames/frame-01.jpg")).unwrap();
        assert_eq!(read_image(&frame).unwrap().0, "image/jpeg");
        let disguised = contained(&folder, &format!("{base}.frames/notes.jpg")).unwrap();
        assert!(read_image(&disguised).is_err());
        assert!(contained(&folder, &format!("{base}.frames/leak.png")).is_err());
        assert!(contained(&folder, "../../../eps.toml").is_err());
        for bad in ["..", "../eps", ".hidden", "a/b", "2026.11.23-missing"] {
            assert!(locate(&config, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_fingerprint_moves_only_when_files_change() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("eps.toml");
        fs::write(&config, CONFIG).unwrap();
        let folder = temp.path().join("episodes/in-planning/2026.11.23-example");
        fs::create_dir_all(&folder).unwrap();
        let first = workspace_fingerprint(&config).unwrap();
        assert_eq!(first, workspace_fingerprint(&config).unwrap());
        fs::write(folder.join("2026.11.23-example.md"), "notes").unwrap();
        assert_ne!(first, workspace_fingerprint(&config).unwrap());
    }
}
