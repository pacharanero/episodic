// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the workbench can ask the server to run.
//!
//! The page never sends a command name, a path or an argument list. It sends
//! one of these typed actions. The server resolves the episode and file the
//! action names inside the workspace, checks the command's safety class in
//! the registry, and builds the command line itself.

use super::{contained, locate};
use crate::cli::Cli;
use crate::command_registry::{Registry, Safety};
use crate::{channel, links, milestone, publicity, skeleton};
use anyhow::{Context, Result, bail};
use clap::CommandFactory;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::Path;
use std::sync::OnceLock;

/// Longest title or guest name accepted, in characters.
const TEXT_LIMIT: usize = 300;

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// `episode new`: a planning folder and its starting documents.
    EpisodeNew {
        date: String,
        title: String,
        #[serde(default)]
        guest: Option<String>,
    },
    /// `audio process`: the upload master, from a media file in the episode
    /// folder.
    AudioProcess { episode: String, source: String },
    /// `metadata social`: a model drafts one platform's post into the
    /// episode record, from the record and the episode's captions.
    MetadataSocial {
        episode: String,
        task: String,
        /// Replace the draft already in the record.
        #[serde(default)]
        replace: bool,
    },
    /// `metadata archive`: the archive post, built from the record.
    MetadataArchive {
        episode: String,
        archive: String,
        #[serde(default)]
        replace: bool,
    },
    /// `episode mark-posted`: the address of a post published by hand, in
    /// one of the destinations the episode's links offer.
    EpisodeMarkPosted {
        episode: String,
        destination: String,
        url: String,
    },
    /// `episode rename`: a new title, a new date, or both. The page sends
    /// only what it changed.
    EpisodeRename {
        episode: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        date: Option<String>,
    },
}

/// Each action's name and the registry command it runs.
const COMMANDS: &[(&str, &[&str])] = &[
    ("episode_new", &["episode", "new"]),
    ("audio_process", &["audio", "process"]),
    ("metadata_social", &["metadata", "social"]),
    ("metadata_archive", &["metadata", "archive"]),
    ("episode_mark_posted", &["episode", "mark-posted"]),
    ("episode_rename", &["episode", "rename"]),
];

/// An action the page can offer, with the safety class it shows beside it.
#[derive(Debug, Serialize)]
pub struct Available {
    pub action: &'static str,
    pub command: String,
    pub safety: Safety,
}

/// The actions and their registry entries, for the page to label.
pub fn available() -> Vec<Available> {
    COMMANDS
        .iter()
        .filter_map(|(action, path)| {
            let definition = definition(path).ok()?;
            Some(Available {
                action,
                command: definition.0,
                safety: definition.1,
            })
        })
        .collect()
}

/// An action ready to run: the registry command and its arguments.
#[derive(Debug)]
pub struct Resolved {
    pub action: &'static str,
    pub command: &'static [&'static str],
    pub safety: Safety,
    pub arguments: Vec<OsString>,
    /// One job at a time runs per queue: an episode, or episode creation.
    pub queue: String,
    pub episode: Option<String>,
    pub label: String,
    /// The section of the episode record the action writes, when it writes
    /// one.
    pub section: Option<String>,
}

impl Action {
    fn name(&self) -> &'static str {
        match self {
            Self::EpisodeNew { .. } => "episode_new",
            Self::AudioProcess { .. } => "audio_process",
            Self::MetadataSocial { .. } => "metadata_social",
            Self::MetadataArchive { .. } => "metadata_archive",
            Self::EpisodeMarkPosted { .. } => "episode_mark_posted",
            Self::EpisodeRename { .. } => "episode_rename",
        }
    }

    /// Check every field and build the command line. Reads the workspace, so
    /// call it off the async runtime.
    pub fn resolve(&self, config: &Path) -> Result<Resolved> {
        let action = self.name();
        let command = COMMANDS
            .iter()
            .find(|(name, _)| *name == action)
            .map(|(_, path)| *path)
            .expect("every action has a registry command");
        let (_, safety) = definition(command)?;
        // Remote and destructive commands need plan-then-apply with a plan
        // digest (R35); a dry run and a second click is not enough for them.
        if !matches!(safety, Safety::ReadOnly | Safety::LocalWrite) {
            bail!("{} is not a local step", command.join(" "));
        }

        let (arguments, queue, episode, label, section) = match self {
            Self::EpisodeNew { date, title, guest } => {
                let guest = guest.as_deref().map(str::trim).filter(|g| !g.is_empty());
                for (name, value) in [
                    ("Date", Some(date.as_str())),
                    ("Title", Some(title.as_str())),
                    ("Guest", guest),
                ] {
                    if value.is_some_and(|value| value.chars().count() > TEXT_LIMIT) {
                        bail!("{name} is longer than {TEXT_LIMIT} characters");
                    }
                }
                let mut arguments = Vec::new();
                if let Some(guest) = guest {
                    arguments.push(OsString::from(format!("--guest={guest}")));
                }
                // Everything the user typed follows `--`, so a title that
                // starts with a hyphen cannot be read as an option.
                arguments.extend(["--", date.trim(), title.trim()].map(OsString::from));
                (
                    arguments,
                    "new-episode".to_owned(),
                    None,
                    format!("New episode: {}", title.trim()),
                    None,
                )
            }
            Self::AudioProcess { episode, source } => {
                let folder = locate(config, episode).context("episode not found")?;
                if !milestone::processing_sources(&folder, episode)
                    .iter()
                    .any(|file| file.name == *source)
                {
                    bail!("{source} is not a media file in this episode's folder");
                }
                let output = folder.join(format!("{episode}.processed.mp4"));
                let arguments = vec![
                    option("--output=", &output),
                    "--".into(),
                    folder.join(source).into(),
                ];
                (
                    arguments,
                    format!("episode:{episode}"),
                    Some(episode.clone()),
                    format!("Process audio from {source}"),
                    None,
                )
            }
            Self::MetadataSocial {
                episode,
                task,
                replace,
            } => {
                let folder = locate(config, episode).context("episode not found")?;
                let platform = publicity::draftable(&channel::workspace_root(config)?)
                    .into_iter()
                    .find(|platform| platform.task == task)
                    .context("this workspace has no drafting prompt for that platform")?;
                let mut arguments = vec![option("--episode=", &folder), "--into-record".into()];
                // Drafting prompts take the transcript from the captions.
                if let Ok(captions) = contained(&folder, &format!("{episode}.srt")) {
                    arguments.push(option("--transcript=", &captions));
                }
                if *replace {
                    arguments.push("--force".into());
                }
                arguments.extend(["--", platform.task].map(OsString::from));
                (
                    arguments,
                    format!("episode:{episode}"),
                    Some(episode.clone()),
                    format!(
                        "{} the {} post",
                        if *replace { "Redraft" } else { "Draft" },
                        platform.heading
                    ),
                    Some(platform.heading.to_owned()),
                )
            }
            Self::MetadataArchive {
                episode,
                archive,
                replace,
            } => {
                let folder = locate(config, episode).context("episode not found")?;
                let channel = channel::load(config)?;
                let (name, _) = channel
                    .archive
                    .get_key_value(archive)
                    .context("the channel configures no such archive")?;
                let mut arguments = vec![
                    OsString::from(format!("--archive={name}")),
                    "--into-record".into(),
                ];
                if *replace {
                    arguments.push("--force".into());
                }
                arguments.extend(["--".into(), folder.into()]);
                let heading = skeleton::archive_heading(name);
                (
                    arguments,
                    format!("episode:{episode}"),
                    Some(episode.clone()),
                    format!(
                        "{} the {heading} post",
                        if *replace { "Redraft" } else { "Draft" }
                    ),
                    Some(heading),
                )
            }
            Self::EpisodeMarkPosted {
                episode,
                destination,
                url,
            } => {
                let folder = locate(config, episode).context("episode not found")?;
                let url = url.trim();
                if !links::is_safe_url(url) {
                    bail!("Enter the post's address as one link starting https://");
                }
                // Only a destination the links panel offers, so no other
                // section can be added to the record.
                let channel = channel::load(config)?;
                let draftable = publicity::draftable(&channel::workspace_root(config)?);
                let report = crate::episode::inspect(&folder)?;
                let section = links::for_episode(&channel, &draftable, &report)?
                    .publicity
                    .into_iter()
                    .map(|item| item.platform)
                    .find(|platform| platform == destination)
                    .context("not a publicity destination of this episode")?;
                let arguments = vec![
                    OsString::from("--"),
                    folder.into_os_string(),
                    OsString::from(&section),
                    OsString::from(url),
                ];
                (
                    arguments,
                    format!("episode:{episode}"),
                    Some(episode.clone()),
                    format!("Record the {section} post"),
                    Some(section),
                )
            }
            Self::EpisodeRename {
                episode,
                title,
                date,
            } => {
                let folder = locate(config, episode).context("episode not found")?;
                let title = title.as_deref().map(str::trim).filter(|t| !t.is_empty());
                let date = date.as_deref().map(str::trim).filter(|d| !d.is_empty());
                for (name, value) in [("Title", title), ("Date", date)] {
                    if value.is_some_and(|value| value.chars().count() > TEXT_LIMIT) {
                        bail!("{name} is longer than {TEXT_LIMIT} characters");
                    }
                }
                // One argument each, so typed text is never read as an option.
                let mut arguments = Vec::new();
                if let Some(title) = title {
                    arguments.push(OsString::from(format!("--title={title}")));
                }
                if let Some(date) = date {
                    arguments.push(OsString::from(format!("--date={date}")));
                }
                let label = match (title, date) {
                    (Some(title), _) => format!("Rename to {title}"),
                    (None, Some(date)) => format!("Change the date to {date}"),
                    (None, None) => bail!("Enter a new title or date"),
                };
                arguments.extend(["--".into(), folder.into()]);
                (
                    arguments,
                    format!("episode:{episode}"),
                    Some(episode.clone()),
                    label,
                    None,
                )
            }
        };
        Ok(Resolved {
            action,
            command,
            safety,
            arguments,
            queue,
            episode,
            label,
            section,
        })
    }
}

/// `--name=<path>`, one argument, so a path is never read as an option.
fn option(name: &str, path: &Path) -> OsString {
    let mut option = OsString::from(name);
    option.push(path);
    option
}

/// The registry ID and safety class of a command.
fn definition(path: &[&str]) -> Result<(String, Safety)> {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    let registry = REGISTRY.get_or_init(|| Registry::from_clap(&Cli::command()));
    let path = path
        .iter()
        .map(|part| (*part).to_owned())
        .collect::<Vec<_>>();
    let found = registry
        .get(&path)
        .with_context(|| format!("{} is not a registry command", path.join(" ")))?;
    Ok((found.id.clone(), found.safety))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn parse(json: &str) -> serde_json::Result<Action> {
        serde_json::from_str(json)
    }

    #[test]
    fn only_known_actions_and_fields_are_accepted() {
        for accepted in [
            r#"{"action":"episode_new","date":"2026-12-21","title":"T"}"#,
            r#"{"action":"metadata_social","episode":"e","task":"x-draft"}"#,
            r#"{"action":"metadata_archive","episode":"e","archive":"forum","replace":true}"#,
            r#"{"action":"episode_mark_posted","episode":"e","destination":"X","url":"https://x.com/a"}"#,
            r#"{"action":"episode_rename","episode":"e","title":"T"}"#,
            r#"{"action":"episode_rename","episode":"e","date":"2026-12-22"}"#,
        ] {
            assert!(parse(accepted).is_ok(), "refused {accepted}");
        }
        for refused in [
            r#"{"action":"cleanup_apply","episode":"x"}"#,
            r#"{"action":"episode_new","date":"2026-12-21","title":"T","force":true}"#,
            r#"{"action":"audio_process","episode":"x","source":"y","output":"/etc/x"}"#,
            r#"{"date":"2026-12-21","title":"T"}"#,
            r#"{"action":"metadata_social","episode":"e","task":"x-draft","force":true}"#,
            r#"{"action":"metadata_social","episode":"e","task":"x-draft","transcript":"/etc/passwd"}"#,
            r#"{"action":"episode_mark_posted","episode":"e","destination":"X","url":"https://x.com/a","date":"2026-12-21"}"#,
            r#"{"action":"episode_rename","episode":"e","title":"T","folder":"/tmp/x"}"#,
        ] {
            assert!(parse(refused).is_err(), "accepted {refused}");
        }
    }

    #[test]
    fn renaming_passes_only_what_changed_as_single_arguments() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("eps.toml");
        fs::write(
            &config,
            "[channel]\nid='t'\nname='T'\ntimezone='Europe/London'\n",
        )
        .unwrap();
        let base = "2026.12.21-example";
        let folder = temp.path().join("episodes/in-planning").join(base);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join(format!("{base}.episode-data.md")),
            "- **Title**: T\n",
        )
        .unwrap();
        let folder = folder.canonicalize().unwrap();

        let rename = |title: Option<&str>, date: Option<&str>| Action::EpisodeRename {
            episode: base.to_owned(),
            title: title.map(str::to_owned),
            date: date.map(str::to_owned),
        };
        let resolved = rename(Some(" --force "), None).resolve(&config).unwrap();
        assert_eq!(
            resolved.arguments,
            [
                OsString::from("--title=--force"),
                "--".into(),
                folder.clone().into_os_string()
            ]
        );
        assert_eq!(
            (resolved.label.as_str(), resolved.queue.as_str()),
            ("Rename to --force", "episode:2026.12.21-example")
        );
        let resolved = rename(Some(""), Some("2026-12-22"))
            .resolve(&config)
            .unwrap();
        assert_eq!(
            resolved.arguments,
            [
                OsString::from("--date=2026-12-22"),
                "--".into(),
                folder.into_os_string()
            ]
        );
        assert_eq!(resolved.label, "Change the date to 2026-12-22");

        let long = "x".repeat(TEXT_LIMIT + 1);
        for (title, date) in [
            (None, None),
            (Some(" "), Some("")),
            (Some(long.as_str()), None),
        ] {
            assert!(
                rename(title, date).resolve(&config).is_err(),
                "accepted {title:?} {date:?}"
            );
        }
        assert!(
            Action::EpisodeRename {
                episode: "../in-planning".to_owned(),
                title: Some("T".to_owned()),
                date: None,
            }
            .resolve(&config)
            .is_err()
        );
    }

    #[test]
    fn drafting_and_recording_name_only_what_the_episode_offers() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("eps.toml");
        fs::write(
            &config,
            "[channel]\nid='t'\nname='T'\ntimezone='Europe/London'\n[archive.forum]\ntopic_url='https://forum.invalid/t/1'\n",
        )
        .unwrap();
        fs::create_dir_all(temp.path().join("prompts")).unwrap();
        fs::write(temp.path().join("prompts/x-draft.md"), "Draft {{title}}").unwrap();
        let base = "2026.12.21-example";
        let folder = temp.path().join("episodes/published").join(base);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join(format!("{base}.episode-data.md")),
            "- **Title**: T\n- **Video ID**: dQw4w9WgXcQ\n",
        )
        .unwrap();
        let folder = folder.canonicalize().unwrap();

        // A platform the workspace has a drafting prompt for.
        let social = |task: &str, replace| Action::MetadataSocial {
            episode: base.to_owned(),
            task: task.to_owned(),
            replace,
        };
        for refused in ["linkedin-draft", "chapters", "../x-draft", "--force"] {
            assert!(
                social(refused, false).resolve(&config).is_err(),
                "accepted {refused}"
            );
        }
        let resolved = social("x-draft", false).resolve(&config).unwrap();
        assert_eq!(
            resolved.arguments,
            [
                option("--episode=", &folder),
                "--into-record".into(),
                "--".into(),
                "x-draft".into()
            ]
        );
        assert_eq!(
            (resolved.label.as_str(), resolved.section.as_deref()),
            ("Draft the X post", Some("X"))
        );
        assert_eq!(resolved.queue, format!("episode:{base}"));
        // With captions the prompt gets the transcript; replacing forces.
        let captions = folder.join(format!("{base}.srt"));
        fs::write(&captions, "1\n00:00:00,000 --> 00:00:01,000\nHello\n").unwrap();
        let resolved = social("x-draft", true).resolve(&config).unwrap();
        assert_eq!(
            resolved.arguments,
            [
                option("--episode=", &folder),
                "--into-record".into(),
                option("--transcript=", &captions),
                "--force".into(),
                "--".into(),
                "x-draft".into()
            ]
        );
        assert_eq!(resolved.label, "Redraft the X post");

        // A configured archive.
        let archive = |name: &str| Action::MetadataArchive {
            episode: base.to_owned(),
            archive: name.to_owned(),
            replace: false,
        };
        assert!(archive("elsewhere").resolve(&config).is_err());
        let resolved = archive("forum").resolve(&config).unwrap();
        assert_eq!(
            resolved.arguments,
            [
                "--archive=forum".into(),
                "--into-record".into(),
                "--".into(),
                folder.clone().into_os_string()
            ]
        );
        assert_eq!(resolved.section.as_deref(), Some("Forum Archive"));

        // One https address, in a destination the episode's links offer: X,
        // which has a prompt, and the archive.
        let posted = |destination: &str, url: &str| Action::EpisodeMarkPosted {
            episode: base.to_owned(),
            destination: destination.to_owned(),
            url: url.to_owned(),
        };
        for (destination, url) in [
            ("X", "http://x.com/a/status/1"),
            ("X", "javascript:alert(1)"),
            ("X", "https://x.com/a b"),
            ("X", "--force"),
            ("x", "https://x.com/a/status/1"),
            ("Threads", "https://www.threads.net/@a/post/1"),
            ("Social Media & Publicity", "https://x.com/a/status/1"),
        ] {
            assert!(
                posted(destination, url).resolve(&config).is_err(),
                "accepted {destination} {url}"
            );
        }
        let resolved = posted("Forum Archive", " https://forum.invalid/t/1/9\n")
            .resolve(&config)
            .unwrap();
        assert_eq!(
            resolved.arguments,
            [
                "--".into(),
                folder.into_os_string(),
                "Forum Archive".into(),
                "https://forum.invalid/t/1/9".into()
            ]
        );
        assert_eq!(resolved.label, "Record the Forum Archive post");
    }

    #[test]
    fn typed_text_follows_the_end_of_options() {
        let action = parse(
            r#"{"action":"episode_new","date":"2026-12-21","title":"--force","guest":"-n Dr Example"}"#,
        )
        .unwrap();
        let resolved = action.resolve(Path::new("/unused/eps.toml")).unwrap();
        assert_eq!(resolved.command, ["episode", "new"]);
        assert!(matches!(resolved.safety, Safety::LocalWrite));
        assert_eq!(
            resolved.arguments,
            ["--guest=-n Dr Example", "--", "2026-12-21", "--force"].map(OsString::from)
        );
        assert_eq!(resolved.queue, "new-episode");
    }

    #[test]
    fn audio_sources_must_be_offered_media_in_the_episode_folder() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("eps.toml");
        fs::write(
            &config,
            "[channel]\nid='t'\nname='T'\ntimezone='Europe/London'\n",
        )
        .unwrap();
        let base = "2026.12.21-example";
        let folder = temp.path().join("episodes/in-progress").join(base);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join(format!("{base}.episode-data.md")),
            "- **Title**: T\n",
        )
        .unwrap();
        fs::write(folder.join(format!("{base}.mp4")), "media").unwrap();
        fs::write(folder.join(format!("{base}.processed.mp4")), "media").unwrap();
        fs::write(temp.path().join("outside.mp4"), "media").unwrap();

        let action = |source: &str| Action::AudioProcess {
            episode: base.to_owned(),
            source: source.to_owned(),
        };
        for refused in [
            "../../../outside.mp4",
            "/etc/passwd",
            &format!("{base}.processed.mp4"),
            &format!("{base}.episode-data.md"),
            "missing.mp4",
        ] {
            assert!(
                action(refused).resolve(&config).is_err(),
                "accepted {refused}"
            );
        }
        assert!(
            Action::AudioProcess {
                episode: "../episodes".into(),
                source: format!("{base}.mp4"),
            }
            .resolve(&config)
            .is_err()
        );

        let resolved = action(&format!("{base}.mp4")).resolve(&config).unwrap();
        let folder = folder.canonicalize().unwrap();
        let mut output = OsString::from("--output=");
        output.push(folder.join(format!("{base}.processed.mp4")));
        assert_eq!(
            resolved.arguments,
            [
                output,
                "--".into(),
                folder.join(format!("{base}.mp4")).into()
            ]
        );
        assert_eq!(resolved.section, None);
        assert_eq!(resolved.episode.as_deref(), Some(base));
        assert_eq!(resolved.queue, format!("episode:{base}"));
    }

    #[test]
    fn every_action_names_a_local_registry_command() {
        let available = available();
        assert_eq!(available.len(), COMMANDS.len());
        assert!(
            available
                .iter()
                .all(|entry| matches!(entry.safety, Safety::LocalWrite))
        );
    }
}
