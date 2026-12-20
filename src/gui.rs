// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Read-only browser adapter. There is deliberately no generic command endpoint.
//! Episode inspection, milestones and links use the same engine functions as
//! `episode inspect` and `episode links`.
//!
//! The only workspace files served are an episode's thumbnail, its frame
//! candidates, a fixed set of text artefacts and its captions read as a
//! transcript, each resolved by name inside one episode folder and refused if
//! it resolves outside the episodes root. This is not a workspace file server.

use crate::{channel, episode, lifecycle, links, milestone, transcript};
use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path as WebPath, State},
    http::{HeaderMap, Request, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Serialize;
use std::{
    collections::hash_map::DefaultHasher,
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
pub const API_VERSION: u32 = 3;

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
}

pub fn run(config: Option<PathBuf>, assets: PathBuf, port: u16, dry_run: bool) -> Result<()> {
    let config = channel::resolve_path(config.as_deref())?;
    channel::load(&config)?;
    // Loaded once: a server always serves the page it was started with, even
    // if gui/dist is rebuilt while it runs.
    let frontend = Arc::new(Frontend::load(&assets)?);
    if dry_run {
        eprintln!("Would serve a read-only workbench on 127.0.0.1:{port}");
        return Ok(());
    }
    tokio::runtime::Runtime::new()?.block_on(async move {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
        let authority = listener.local_addr()?.to_string();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let state = Server {
            config,
            frontend,
            authority: authority.clone(),
            token: token.clone(),
            reads: Arc::new(Semaphore::new(3)),
            files: Arc::new(Semaphore::new(4)),
        };
        println!("http://{authority}/#{token}");
        eprintln!("Read-only workbench. Keep the URL private. Press Ctrl+C to stop.");
        axum::serve(listener, router(state)).await?;
        Ok(())
    })
}

fn router(state: Server) -> Router {
    Router::new()
        .route("/api/workspace", get(workspace))
        .route("/api/fingerprint", get(fingerprint))
        .route("/api/episodes/{base}/thumbnail", get(thumbnail))
        .route("/api/episodes/{base}/frames/{name}", get(frame))
        .route("/api/episodes/{base}/artefacts/{kind}", get(preview))
        .route("/api/episodes/{base}/transcript", get(transcript))
        .route("/", get(index))
        .route("/assets/{*path}", get(asset))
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

/// The built frontend, held in memory: `index.html` and the HTML, JavaScript
/// and CSS directly under `assets/`. Nothing else in the directory is served.
struct Frontend {
    files: std::collections::HashMap<String, (&'static str, Vec<u8>)>,
}

impl Frontend {
    fn load(directory: &Path) -> Result<Self> {
        let directory = directory
            .canonicalize()
            .context("frontend directory not found; run npm ci && npm run build in gui/")?;
        let index = directory.join("index.html");
        if !index.is_file() {
            bail!("frontend index.html not found; run npm run build in gui/");
        }
        let mut candidates = vec![("index.html".to_owned(), index)];
        if let Ok(entries) = fs::read_dir(directory.join("assets")) {
            for entry in entries.filter_map(|entry| entry.ok()) {
                if let Ok(name) = entry.file_name().into_string() {
                    candidates.push((format!("assets/{name}"), entry.path()));
                }
            }
        }
        let mut files = std::collections::HashMap::new();
        let mut total = 0;
        for (key, path) in candidates {
            let content_type = match path.extension().and_then(|extension| extension.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("js") => "text/javascript; charset=utf-8",
                Some("css") => "text/css; charset=utf-8",
                _ => continue,
            };
            // Symlinks out of the frontend directory are not followed.
            let path = path.canonicalize()?;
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
            files.insert(key, (content_type, fs::read(&path)?));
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

#[derive(Serialize)]
struct Workspace {
    api_version: u32,
    channel: channel::ChannelIdentity,
    channel_links: Vec<links::Link>,
    stages: &'static [&'static str],
    models: Vec<Routing>,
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
        let (links, frames, thumbnail) = match &report {
            Some(report) => (
                links::for_episode(&config, report).unwrap_or_default(),
                milestone::frames(&report.episode_path, &report.base)
                    .into_iter()
                    .take(FRAME_LIMIT)
                    .collect(),
                version(
                    &report
                        .episode_path
                        .join(format!("{}.thumbnail.png", report.base)),
                ),
            ),
            None => (links::EpisodeLinks::default(), Vec::new(), None),
        };
        entries.push(Entry {
            entry,
            report,
            error,
            links,
            frames,
            thumbnail,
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
