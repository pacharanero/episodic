// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

use assert_cmd::cargo::cargo_bin;
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(Some(_)) = self.0.try_wait() {
            return;
        }
        // A terminated server stops the jobs it started; a killed one
        // would leave them running.
        #[cfg(unix)]
        {
            let _ = Command::new("kill").arg(self.0.id().to_string()).status();
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = self.0.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A running workbench, its root URL and its token.
fn serve(config: &Path, assets: &Path, environment: &[(&str, &Path)]) -> (Running, String, String) {
    let mut command = Command::new(cargo_bin!("eps"));
    command
        .arg("--config")
        .arg(config)
        .arg("gui")
        .arg("--assets")
        .arg(assets)
        .envs(environment.iter().copied());
    launch(command)
}

fn launch(mut command: Command) -> (Running, String, String) {
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut server = Running(child);
    let mut url = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut url)
        .unwrap();
    let (root, token) = url
        .trim()
        .split_once('#')
        .expect("GUI prints a private URL");
    (server, root.to_owned(), token.to_owned())
}

fn client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

#[test]
fn gui_serves_only_authenticated_read_only_workspace_data() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("eps.toml");
    std::fs::write(
        &config,
        "[channel]\nid='fixture'\nname='Fixture channel'\ntimezone='Europe/London'\n",
    )
    .unwrap();
    let assets = temp.path().join("frontend");
    std::fs::create_dir_all(assets.join("assets")).unwrap();
    std::fs::write(assets.join("index.html"), "<h1>Workbench</h1>").unwrap();
    std::fs::write(assets.join("assets/app.js"), "console.log('fixture');").unwrap();
    std::fs::write(assets.join("licences.md"), "# Licenses").unwrap();
    std::fs::write(assets.join("notes.md"), "not part of the page").unwrap();
    let episode = temp.path().join("episodes/in-planning/2026.11.23-fixture");
    std::fs::create_dir_all(&episode).unwrap();
    // Missing records must stay visible on the board.
    let (_server, base, token) = serve(&config, &assets, &[]);
    let (base, token) = (base.as_str(), token.as_str());
    let client = client();
    let api = format!("{base}api/workspace");
    assert_eq!(client.get(&api).send().unwrap().status(), 403);
    assert_eq!(
        client
            .get(&api)
            .bearer_auth("wrong")
            .send()
            .unwrap()
            .status(),
        403
    );
    for (header, value) in [
        ("Origin", "https://example.org"),
        ("Origin", "null"),
        ("Host", "attacker.example"),
    ] {
        assert_eq!(
            client
                .get(&api)
                .bearer_auth(token)
                .header(header, value)
                .send()
                .unwrap()
                .status(),
            403
        );
    }
    let response = client.get(&api).bearer_auth(token).send().unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(
        response
            .headers()
            .get("access-control-allow-origin")
            .is_none()
    );
    let value: serde_json::Value = response.json().unwrap();
    assert_eq!(value["channel"]["name"], "Fixture channel");
    assert_eq!(value["episodes"][0]["error"], "No episode record");
    assert_eq!(
        client
            .post(&api)
            .bearer_auth(token)
            .send()
            .unwrap()
            .status(),
        405
    );
    assert_eq!(
        client
            .post(format!("{base}api/commands"))
            .bearer_auth(token)
            .send()
            .unwrap()
            .status(),
        404
    );
    assert_eq!(value["api_version"], 6);
    assert_eq!(
        value["actions"],
        json!([
            { "action": "episode_new", "command": "episode/new", "safety": "local_write" },
            { "action": "audio_process", "command": "audio/process", "safety": "local_write" },
            { "action": "metadata_social", "command": "metadata/social", "safety": "local_write" },
            { "action": "metadata_archive", "command": "metadata/archive", "safety": "local_write" },
            { "action": "episode_mark_posted", "command": "episode/mark-posted", "safety": "local_write" },
            { "action": "episode_rename", "command": "episode/rename", "safety": "local_write" },
        ])
    );
    // A rebuild of the frontend while the server runs must not reach it: a
    // page newer than its server is what blanked the workbench.
    std::fs::write(assets.join("assets/app.js"), "console.log('rebuilt');").unwrap();
    std::fs::write(assets.join("assets/new.js"), "console.log('new');").unwrap();
    let served = client.get(format!("{base}assets/app.js")).send().unwrap();
    assert_eq!(served.status(), 200);
    assert_eq!(served.text().unwrap(), "console.log('fixture');");
    let licences = client.get(format!("{base}licences.md")).send().unwrap();
    assert_eq!(licences.status(), 200);
    assert_eq!(
        licences.headers()["content-type"],
        "text/plain; charset=utf-8"
    );
    assert_eq!(
        client
            .get(format!("{base}notes.md"))
            .send()
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .get(format!("{base}assets/new.js"))
            .send()
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .get(format!("{base}favicon.ico"))
            .send()
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        client
            .get(format!("{base}eps.toml"))
            .send()
            .unwrap()
            .status(),
        404
    );
    assert!(
        client
            .get(base)
            .send()
            .unwrap()
            .text()
            .unwrap()
            .contains("Workbench")
    );
    assert!(!episode.join("2026.11.23-fixture.episode-data.md").exists());
}

/// Without --assets, `eps gui` serves the frontend built into it. A build
/// made without gui/dist says how to get one instead; a build made with
/// EPS_REQUIRE_FRONTEND=1, as CI and the release workflows make it, must
/// serve the page, everything the page loads and the bundled licences.
#[test]
fn gui_serves_the_frontend_built_into_eps() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("eps.toml");
    std::fs::write(
        &config,
        "[channel]\nid='fixture'\nname='Fixture channel'\ntimezone='Europe/London'\n",
    )
    .unwrap();
    let plan = Command::new(cargo_bin!("eps"))
        .arg("--config")
        .arg(&config)
        .arg("--dry-run")
        .arg("gui")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&plan.stderr);
    if !plan.status.success() {
        assert_ne!(
            std::env::var("EPS_REQUIRE_FRONTEND").as_deref(),
            Ok("1"),
            "this build was to have the frontend: {said}"
        );
        assert!(
            said.contains("built without the workbench frontend") && said.contains("--assets"),
            "{said}"
        );
        return;
    }
    assert!(
        said.contains("Would serve the workbench built into eps"),
        "{said}"
    );
    let mut command = Command::new(cargo_bin!("eps"));
    command.arg("--config").arg(&config).arg("gui");
    let (_server, root, _token) = launch(command);
    let client = client();
    let page = client.get(&root).send().unwrap();
    assert_eq!(page.status(), 200);
    assert_eq!(page.headers()["content-type"], "text/html; charset=utf-8");
    let page = page.text().unwrap();
    let loaded: Vec<&str> = page
        .split('"')
        .filter(|part| part.starts_with("/assets/"))
        .collect();
    assert!(loaded.iter().any(|path| path.ends_with(".js")), "{page}");
    assert!(loaded.iter().any(|path| path.ends_with(".css")), "{page}");
    for path in loaded {
        let response = client.get(format!("{root}{}", &path[1..])).send().unwrap();
        assert_eq!(response.status(), 200, "{path}");
    }
    let licences = client
        .get(format!("{root}licences.md"))
        .send()
        .unwrap()
        .text()
        .unwrap();
    assert!(licences.contains("## react - "), "{licences}");
}

#[test]
fn gui_serves_episode_images_and_previews_only_with_the_token() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("eps.toml");
    std::fs::write(
        &config,
        "[channel]\nid='fixture'\nname='Fixture channel'\ntimezone='Europe/London'\n",
    )
    .unwrap();
    let assets = temp.path().join("frontend");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<h1>Workbench</h1>").unwrap();
    let base = "2026.11.23-fixture";
    let episode = temp.path().join("episodes/in-progress").join(base);
    std::fs::create_dir_all(episode.join(format!("{base}.frames"))).unwrap();
    std::fs::write(
        episode.join(format!("{base}.episode-data.md")),
        "- **Title**: Fixture\n- **Episode Date**: 2026-11-23\n- **Video ID**: dQw4w9WgXcQ\n",
    )
    .unwrap();
    std::fs::write(
        episode.join(format!("{base}.chapters.txt")),
        "0:00 Introduction\n",
    )
    .unwrap();
    let png = b"\x89PNG\r\n\x1a\nfixture".to_vec();
    std::fs::write(episode.join(format!("{base}.thumbnail.png")), &png).unwrap();
    std::fs::write(
        episode.join(format!("{base}.frames/frame-01.jpg")),
        [0xFF, 0xD8, 0xFF, 0xE0],
    )
    .unwrap();
    std::fs::write(
        episode.join(format!("{base}.srt")),
        "1\n00:00:01,000 --> 00:00:04,000\nHello and welcome\n\n2\n00:01:23,500 --> 00:01:30,000\nA later thought\n",
    )
    .unwrap();

    let (_server, root, token) = serve(&config, &assets, &[]);
    let (root, token) = (root.as_str(), token.as_str());
    let client = client();
    let get = |path: &str, authorised: bool| {
        let request = client.get(format!("{root}{path}"));
        let request = if authorised {
            request.bearer_auth(token)
        } else {
            request
        };
        request.send().unwrap()
    };

    let workspace: serde_json::Value = get("api/workspace", true).json().unwrap();
    let entry = &workspace["episodes"][0];
    assert_eq!(entry["frames"], serde_json::json!(["frame-01.jpg"]));
    assert!(entry["thumbnail"].is_string());
    assert_eq!(
        entry["links"]["youtube"][1]["url"],
        "https://studio.youtube.com/video/dQw4w9WgXcQ/edit"
    );
    assert_eq!(entry["report"]["milestones"].as_array().unwrap().len(), 11);
    assert!(workspace["fingerprint"].is_string());

    let thumbnail = format!("api/episodes/{base}/thumbnail");
    assert_eq!(get(&thumbnail, false).status(), 403);
    let response = get(&thumbnail, true);
    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(response.bytes().unwrap().to_vec(), png);
    assert_eq!(
        get(&format!("api/episodes/{base}/frames/frame-01.jpg"), true).headers()["content-type"],
        "image/jpeg"
    );

    let preview: serde_json::Value = get(&format!("api/episodes/{base}/artefacts/chapters"), true)
        .json()
        .unwrap();
    assert_eq!(preview["text"], "0:00 Introduction\n");
    assert_eq!(preview["truncated"], false);

    let path = format!("api/episodes/{base}/transcript");
    assert_eq!(get(&path, false).status(), 403);
    let transcript: serde_json::Value = get(&path, true).json().unwrap();
    assert_eq!(transcript["source"], format!("{base}.srt"));
    assert_eq!(transcript["end"], 90);
    assert_eq!(transcript["blocks"][1]["timestamp"], "1:23");
    assert_eq!(transcript["blocks"][1]["text"], "A later thought");
    assert_eq!(
        transcript["blocks"][1]["watch"],
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=83s"
    );

    for path in [
        format!("api/episodes/{base}/artefacts/credentials"),
        format!("api/episodes/{base}/frames/..%2F..%2F..%2Feps.toml"),
        format!("api/episodes/{base}/frames/%2E%2E"),
        "api/episodes/..%2F..%2Feps.toml/thumbnail".to_owned(),
        "api/episodes/2026.11.23-missing/thumbnail".to_owned(),
        "api/episodes/2026.11.23-missing/transcript".to_owned(),
    ] {
        assert_eq!(get(&path, true).status(), 404, "{path}");
    }
    let fingerprint: serde_json::Value = get("api/fingerprint", true).json().unwrap();
    assert_eq!(fingerprint["fingerprint"], workspace["fingerprint"]);
}

/// Writes to its last argument, and reports loudness when measuring. While
/// the SLOW file exists, measuring takes two seconds, leaving a marker when
/// it starts and another if it is still running when they are up.
#[cfg(unix)]
const FAKE_FFMPEG: &str = r#"
case " $* " in
  *" -f null "*)
    if [ -e "SLOW" ]; then
      touch "MARKERS/started-$$"
      sleep 2
      touch "MARKERS/survived-$$"
    fi
    echo '{"input_i":"-19.0","input_tp":"-2.0","input_lra":"6.0","input_thresh":"-29.0"}' >&2
    exit 0 ;;
esac
printf 'media' > "${!#}"
"#;

/// Accepts any non-empty file as audio-only media.
#[cfg(unix)]
const FAKE_FFPROBE: &str = r#"
target="${!#}"
case " $* " in
  *" stream=codec_type "*) echo "audio" ;;
esac
[ -s "$target" ] || exit 1
"#;

#[cfg(unix)]
fn fake(directory: &Path, name: &str, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = directory.join(name);
    std::fs::write(&path, format!("#!/usr/bin/env bash\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A job's detail once it has finished.
#[cfg(unix)]
fn settle(client: &Client, root: &str, token: &str, id: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let detail: Value = client
            .get(format!("{root}api/jobs/{id}"))
            .bearer_auth(token)
            .send()
            .unwrap()
            .json()
            .unwrap();
        if matches!(
            detail["job"]["state"].as_str(),
            Some("succeeded" | "failed" | "cancelled")
        ) {
            return detail;
        }
        assert!(
            Instant::now() < deadline,
            "job {id} did not finish: {detail}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(unix)]
fn markers(directory: &Path, prefix: &str) -> usize {
    std::fs::read_dir(directory)
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .is_ok_and(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        })
        .count()
}

#[cfg(unix)]
fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn gui_runs_typed_local_actions_as_jobs_after_a_dry_run() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path();
    let config = workspace.join("eps.toml");
    std::fs::write(
        &config,
        "[channel]\nid='fixture'\nname='Fixture channel'\ntimezone='Europe/London'\n",
    )
    .unwrap();
    let assets = workspace.join("frontend");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<h1>Workbench</h1>").unwrap();
    let base = "2026.11.23-fixture";
    let episode = workspace.join("episodes/in-progress").join(base);
    std::fs::create_dir_all(&episode).unwrap();
    std::fs::write(
        episode.join(format!("{base}.episode-data.md")),
        "- **Title**: Fixture\n- **Episode Date**: 2026-11-23\n",
    )
    .unwrap();
    std::fs::write(episode.join(format!("{base}.mp4")), "edited master").unwrap();
    std::fs::write(episode.join("camera-a.mov"), "camera").unwrap();
    let tools = workspace.join("tools");
    let marks = workspace.join("markers");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::create_dir_all(&marks).unwrap();
    let slow = workspace.join("slow");
    let ffmpeg = fake(
        &tools,
        "ffmpeg",
        &FAKE_FFMPEG
            .replace("SLOW", &slow.display().to_string())
            .replace("MARKERS", &marks.display().to_string()),
    );
    let ffprobe = fake(&tools, "ffprobe", FAKE_FFPROBE);
    // Jobs inherit the server's environment, so they use the stand-ins.
    let (mut server, root, token) = serve(
        &config,
        &assets,
        &[
            ("EPISODIC_FFMPEG_BIN", &ffmpeg),
            ("EPISODIC_FFPROBE_BIN", &ffprobe),
        ],
    );
    let client = client();
    let post = |path: &str, body: &Value| {
        client
            .post(format!("{root}{path}"))
            .bearer_auth(&token)
            .json(body)
            .send()
            .unwrap()
    };
    let started = |response: reqwest::blocking::Response| {
        assert_eq!(response.status(), 202);
        response.json::<Value>().unwrap()["id"].as_u64().unwrap()
    };

    let board: Value = client
        .get(format!("{root}api/workspace"))
        .bearer_auth(&token)
        .send()
        .unwrap()
        .json()
        .unwrap();
    let names = board["episodes"][0]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|source| source["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(names, [format!("{base}.mp4"), "camera-a.mov".to_owned()]);

    // A new episode: previewed without writing anything, then created.
    let new = json!({
        "action": "episode_new",
        "date": "2026-12-21",
        "title": "Rural health",
        "guest": "Dr Example",
    });
    for request in [
        client.post(format!("{root}api/plan")).json(&new),
        client
            .post(format!("{root}api/plan"))
            .bearer_auth(&token)
            .header("Origin", "https://example.org")
            .json(&new),
        client.post(format!("{root}api/jobs")).json(&new),
    ] {
        assert_eq!(request.send().unwrap().status(), 403);
    }
    let response = post("api/plan", &new);
    assert_eq!(response.status(), 200);
    let preview: Value = response.json().unwrap();
    assert_eq!(preview["safety"], "local_write");
    assert_eq!(preview["plan"]["applied"], false);
    let command = preview["command"].as_str().unwrap();
    assert!(
        command.ends_with(" episode new '--guest=Dr Example' -- 2026-12-21 'Rural health'"),
        "{command}"
    );
    assert!(!command.contains("--dry-run"), "{command}");
    let created = PathBuf::from(preview["plan"]["episode_path"].as_str().unwrap());
    let record = created.join(format!(
        "{}.episode-data.md",
        preview["plan"]["base"].as_str().unwrap()
    ));
    assert!(!created.exists());

    let id = started(post("api/jobs", &new));
    let detail = settle(&client, &root, &token, id);
    assert_eq!(detail["job"]["state"], "succeeded", "{detail}");
    assert_eq!(detail["job"]["result"]["applied"], true);
    assert_eq!(detail["job"]["command"], command);
    assert!(record.is_file());
    let jobs: Value = client
        .get(format!("{root}api/jobs"))
        .bearer_auth(&token)
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(jobs["jobs"][0]["id"], id);

    // The engine's own checks reach the page as one sentence.
    let response = post(
        "api/plan",
        &json!({ "action": "episode_new", "date": "2026-12-22", "title": "Two\nlines" }),
    );
    assert_eq!(response.status(), 422);
    let refusal: Value = response.json().unwrap();
    assert!(
        refusal["error"].as_str().unwrap().contains("one line"),
        "{refusal}"
    );

    // Only typed actions, with their own fields, naming offered media.
    for body in [
        json!({ "action": "cleanup_apply" }),
        json!({ "action": "episode_new", "date": "2026-12-22", "title": "T", "dry_run": false }),
        json!({ "action": "audio_process", "episode": base, "source": format!("{base}.mp4"), "output": "/tmp/elsewhere.mp4" }),
        json!({ "action": "audio_process", "episode": base, "source": "../../../eps.toml" }),
        json!({ "action": "audio_process", "episode": base, "source": format!("{base}.processed.mp4") }),
        json!({ "action": "audio_process", "episode": base, "source": format!("{base}.episode-data.md") }),
        json!({ "action": "audio_process", "episode": "2026.11.23-missing", "source": format!("{base}.mp4") }),
        json!({ "action": "audio_process", "episode": "..", "source": format!("{base}.mp4") }),
    ] {
        assert_eq!(post("api/jobs", &body).status(), 422, "{body}");
    }

    // Processing audio: always into the upload master.
    let process =
        json!({ "action": "audio_process", "episode": base, "source": format!("{base}.mp4") });
    let output = episode.join(format!("{base}.processed.mp4"));
    let preview: Value = post("api/plan", &process).json().unwrap();
    assert_eq!(preview["plan"]["skipped"], false, "{preview}");
    assert_eq!(
        preview["plan"]["outputs"][0],
        episode
            .canonicalize()
            .unwrap()
            .join(format!("{base}.processed.mp4"))
            .display()
            .to_string()
    );
    let id = started(post("api/jobs", &process));
    let detail = settle(&client, &root, &token, id);
    assert_eq!(detail["job"]["state"], "succeeded", "{detail}");
    assert_eq!(detail["job"]["episode"], base);
    assert!(
        detail["stderr"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line.as_str().unwrap().starts_with("Measuring loudness")),
        "{detail}"
    );
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "media");
    let again: Value = post("api/plan", &process).json().unwrap();
    assert_eq!(again["plan"]["skipped"], true, "{again}");

    let cancel = |id: u64| {
        client
            .post(format!("{root}api/jobs/{id}/cancel"))
            .bearer_auth(&token)
            .send()
            .unwrap()
            .status()
    };
    assert_eq!(cancel(id), 409);
    assert_eq!(cancel(9999), 404);

    // Cancelling stops FFmpeg too, and leaves no upload master.
    std::fs::remove_file(&output).unwrap();
    std::fs::write(&slow, "").unwrap();
    let id = started(post("api/jobs", &process));
    wait_until("FFmpeg to start", || markers(&marks, "started-") == 1);
    assert_eq!(cancel(id), 202);
    let detail = settle(&client, &root, &token, id);
    assert_eq!(detail["job"]["state"], "cancelled", "{detail}");

    // So does stopping the server with a job still running.
    started(post("api/jobs", &process));
    wait_until("FFmpeg to start again", || markers(&marks, "started-") == 2);
    let last_start = Instant::now();
    Command::new("kill")
        .arg(server.0.id().to_string())
        .status()
        .unwrap();
    wait_until("the server to stop", || {
        matches!(server.0.try_wait(), Ok(Some(_)))
    });
    assert!(server.0.wait().unwrap().success());
    std::thread::sleep(Duration::from_millis(2500).saturating_sub(last_start.elapsed()));
    assert_eq!(markers(&marks, "survived-"), 0, "FFmpeg outlived its job");
    assert!(!output.exists());
}

#[cfg(unix)]
#[test]
fn gui_renames_an_episode_after_a_dry_run() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path();
    let config = workspace.join("eps.toml");
    std::fs::write(
        &config,
        "[channel]\nid='fixture'\nname='Fixture channel'\ntimezone='Europe/London'\n",
    )
    .unwrap();
    let assets = workspace.join("frontend");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<h1>Workbench</h1>").unwrap();
    let base = "2026.11.23-fixture";
    let episode = workspace.join("episodes/in-progress").join(base);
    std::fs::create_dir_all(&episode).unwrap();
    std::fs::write(
        episode.join(format!("{base}.episode-data.md")),
        format!(
            "# Episode Data: Fixture\n\n- **Title**: Fixture\n- **Episode Date**: 2026-11-23\n- **Video File**: `{base}.mp4`\n"
        ),
    )
    .unwrap();
    std::fs::write(episode.join(format!("{base}.mp4")), "edited master").unwrap();
    let (_server, root, token) = serve(&config, &assets, &[]);
    let client = client();
    let post = |path: &str, body: &Value| {
        client
            .post(format!("{root}{path}"))
            .bearer_auth(&token)
            .json(body)
            .send()
            .unwrap()
    };
    let bases = || -> Vec<String> {
        let board: Value = client
            .get(format!("{root}api/workspace"))
            .bearer_auth(&token)
            .send()
            .unwrap()
            .json()
            .unwrap();
        board["episodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["entry"]["base"].as_str().unwrap().to_owned())
            .collect()
    };

    for body in [
        json!({ "action": "episode_rename", "episode": base }),
        json!({ "action": "episode_rename", "episode": base, "title": " ", "date": "" }),
        json!({ "action": "episode_rename", "episode": base, "title": "T", "force": true }),
        json!({ "action": "episode_rename", "episode": "2026.11.23-missing", "title": "T" }),
    ] {
        assert_eq!(post("api/plan", &body).status(), 422, "{body}");
    }

    let rename = json!({
        "action": "episode_rename",
        "episode": base,
        "title": "Rural fixture",
        "date": "2026-11-30",
    });
    let new = "2026.11.30-rural-fixture";
    let preview: Value = post("api/plan", &rename).json().unwrap();
    assert_eq!(preview["safety"], "local_write", "{preview}");
    assert_eq!(preview["label"], "Rename to Rural fixture");
    assert_eq!(
        (
            preview["plan"]["new_base"].as_str(),
            preview["plan"]["applied"].as_bool()
        ),
        (Some(new), Some(false))
    );
    assert!(episode.is_dir());
    assert_eq!(bases(), [base]);

    let response = post("api/jobs", &rename);
    assert_eq!(response.status(), 202);
    let id = response.json::<Value>().unwrap()["id"].as_u64().unwrap();
    let detail = settle(&client, &root, &token, id);
    assert_eq!(detail["job"]["state"], "succeeded", "{detail}");
    // The job belongs to the episode it renamed; its result names the new base.
    assert_eq!(detail["job"]["episode"], base);
    assert_eq!(detail["job"]["result"]["new_base"], new);
    assert!(!episode.exists());
    let record = std::fs::read_to_string(
        episode
            .with_file_name(new)
            .join(format!("{new}.episode-data.md")),
    )
    .unwrap();
    assert!(
        record.contains(&format!("- **Video File**: `{new}.mp4`\n")),
        "{record}"
    );
    assert_eq!(bases(), [new]);
}

/// Answers every prompt with one post, keeping the prompt and a count of
/// calls beside itself.
#[cfg(unix)]
const SCRIPTED_MODEL: &str = r#"
here="$(dirname "$0")"
echo called >> "$here/calls"
cat > "$here/prompt"
printf 'A post about the episode.\n'
"#;

#[cfg(unix)]
#[test]
fn gui_drafts_and_records_posts_in_the_episode_record() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path();
    let tools = workspace.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let model = fake(&tools, "fake-model", SCRIPTED_MODEL);
    let calls =
        || std::fs::read_to_string(tools.join("calls")).map_or(0, |calls| calls.lines().count());
    let config = workspace.join("eps.toml");
    std::fs::write(
        &config,
        format!(
            "[channel]\nid='fixture'\nname='Fixture channel'\ntimezone='Europe/London'\n\n[archive.forum]\ntopic_url='https://forum.invalid/t/1'\n\n[llm]\ndefault_profile='test'\n\n[llm.profiles.test]\nprovider='cli'\ncommand='{}'\nmodel='scripted'\ntimeout_seconds=30\n\n[metadata.social.x-draft]\nmax_characters=280\nurls=1\nepisode_link='end'\n",
            model.display()
        ),
    )
    .unwrap();
    std::fs::create_dir_all(workspace.join("prompts")).unwrap();
    std::fs::write(
        workspace.join("prompts/x-draft.md"),
        "Draft a post about {{title}}.\n\n{{transcript}}\n",
    )
    .unwrap();
    let eps = |arguments: &[&str]| {
        let output = Command::new(cargo_bin!("eps"))
            .arg("--config")
            .arg(&config)
            .args(arguments)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let base = "2026.12.21-drafting-fixture";
    eps(&["episode", "new", "2026-12-21", "Drafting fixture"]);
    let episode = workspace.join("episodes/in-planning").join(base);
    let record = episode.join(format!("{base}.episode-data.md"));
    eps(&[
        "episode",
        "set",
        episode.to_str().unwrap(),
        "Video ID=dQw4w9WgXcQ",
    ]);
    std::fs::write(
        episode.join(format!("{base}.srt")),
        "1\n00:00:00,000 --> 00:00:05,000\nRural broadband matters.\n",
    )
    .unwrap();
    std::fs::write(
        episode.join(format!("{base}.youtube-description.txt")),
        "An episode about rural broadband.\n",
    )
    .unwrap();
    let assets = workspace.join("frontend");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<h1>Workbench</h1>").unwrap();

    let (_server, root, token) = serve(&config, &assets, &[]);
    let client = client();
    let post = |path: &str, body: &Value| {
        client
            .post(format!("{root}{path}"))
            .bearer_auth(&token)
            .json(body)
            .send()
            .unwrap()
    };
    let run = |body: &Value| {
        let response = post("api/jobs", body);
        assert_eq!(response.status(), 202, "{body}");
        let id = response.json::<Value>().unwrap()["id"].as_u64().unwrap();
        let detail = settle(&client, &root, &token, id);
        assert_eq!(detail["job"]["state"], "succeeded", "{detail}");
        detail["job"].clone()
    };
    let publicity = |platform: &str| -> Value {
        let board: Value = client
            .get(format!("{root}api/workspace"))
            .bearer_auth(&token)
            .send()
            .unwrap()
            .json()
            .unwrap();
        board["episodes"][0]["links"]["publicity"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["platform"] == platform)
            .unwrap_or_else(|| panic!("no {platform} in {board}"))
            .clone()
    };

    // The page learns what each destination can do from the links.
    assert_eq!(
        publicity("X")["drafting"],
        json!({ "kind": "social", "task": "x-draft" })
    );
    assert_eq!(publicity("LinkedIn")["drafting"], Value::Null);
    assert_eq!(
        publicity("Forum Archive")["drafting"],
        json!({ "kind": "archive", "archive": "forum" })
    );

    // Drafting: the dry run names the model and asks it nothing. The
    // captions reach the prompt.
    let draft = json!({ "action": "metadata_social", "episode": base, "task": "x-draft" });
    let before = std::fs::read_to_string(&record).unwrap();
    let preview: Value = post("api/plan", &draft).json().unwrap();
    assert_eq!(preview["safety"], "local_write", "{preview}");
    assert_eq!(
        preview["plan"]["routing"],
        json!({ "profile": "test", "provider": "cli", "model": "scripted" })
    );
    assert_eq!(
        preview["plan"]["link_after_post"],
        "https://youtu.be/dQw4w9WgXcQ"
    );
    assert!(
        preview["plan"]["content"]
            .as_str()
            .unwrap()
            .contains("Rural broadband matters."),
        "{preview}"
    );
    assert_eq!(calls(), 0);
    assert_eq!(std::fs::read_to_string(&record).unwrap(), before);

    let job = run(&draft);
    assert_eq!(
        (job["label"].as_str(), job["section"].as_str()),
        (Some("Draft the X post"), Some("X"))
    );
    assert_eq!(
        job["result"]["content"],
        "A post about the episode.\n\nhttps://youtu.be/dQw4w9WgXcQ"
    );
    assert_eq!(calls(), 1);
    assert_eq!(publicity("X")["text_source"], "draft");
    // A draft in the record is kept unless the page asks to replace it.
    let kept: Value = post("api/plan", &draft).json().unwrap();
    assert_eq!(kept["plan"]["skipped"], true, "{kept}");
    let replace =
        json!({ "action": "metadata_social", "episode": base, "task": "x-draft", "replace": true });
    let replacing: Value = post("api/plan", &replace).json().unwrap();
    assert_eq!(replacing["plan"]["skipped"], false, "{replacing}");
    assert!(replacing["command"].as_str().unwrap().contains(" --force "));

    // The archive post is built from the record, with no model.
    let archive = json!({ "action": "metadata_archive", "episode": base, "archive": "forum" });
    let preview: Value = post("api/plan", &archive).json().unwrap();
    let content = preview["plan"]["content"].as_str().unwrap();
    assert!(
        content.starts_with("### Title\n\nDrafting fixture\n\n### Video\n\nhttps://www.youtube.com/watch?v=dQw4w9WgXcQ"),
        "{content}"
    );
    run(&archive);
    assert_eq!(publicity("Forum Archive")["text"], content);
    assert_eq!(calls(), 1);

    // Recording a post by hand: its address, in the section it belongs to.
    let x = "https://x.com/fixture/status/1";
    let posted =
        json!({ "action": "episode_mark_posted", "episode": base, "destination": "X", "url": x });
    let preview: Value = post("api/plan", &posted).json().unwrap();
    assert_eq!(
        preview["plan"]["changes"].as_array().unwrap().len(),
        2,
        "{preview}"
    );
    run(&posted);
    assert_eq!(publicity("X")["post_url"]["url"], x);
    let forum = "https://forum.invalid/t/1/9";
    run(
        &json!({ "action": "episode_mark_posted", "episode": base, "destination": "Forum Archive", "url": forum }),
    );
    assert_eq!(publicity("Forum Archive")["post_url"]["url"], forum);

    // Nothing the episode does not offer, and only https addresses.
    for body in [
        json!({ "action": "metadata_social", "episode": base, "task": "linkedin-draft" }),
        json!({ "action": "metadata_social", "episode": base, "task": "chapters" }),
        json!({ "action": "metadata_social", "episode": base, "task": "x-draft", "force": true }),
        json!({ "action": "metadata_archive", "episode": base, "archive": "elsewhere" }),
        json!({ "action": "episode_mark_posted", "episode": base, "destination": "LinkedIn", "url": "http://www.linkedin.com/x" }),
        json!({ "action": "episode_mark_posted", "episode": base, "destination": "Threads", "url": "https://www.threads.net/@a/post/1" }),
        json!({ "action": "episode_mark_posted", "episode": base, "destination": "X", "url": x, "date": "2026-12-21" }),
    ] {
        assert_eq!(post("api/plan", &body).status(), 422, "{body}");
        assert_eq!(post("api/jobs", &body).status(), 422, "{body}");
    }
    assert_eq!(calls(), 1);
}
