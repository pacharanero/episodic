// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the workbench can ask the server to run.
//!
//! The page never sends a command name, a path or an argument list. It sends
//! one of these typed actions. The server resolves the episode and file the
//! action names inside the workspace, checks the command's safety class in
//! the registry, and builds the command line itself.

use super::locate;
use crate::cli::Cli;
use crate::command_registry::{Registry, Safety};
use crate::milestone;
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
}

/// Each action's name and the registry command it runs.
const COMMANDS: &[(&str, &[&str])] = &[
    ("episode_new", &["episode", "new"]),
    ("audio_process", &["audio", "process"]),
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
}

impl Action {
    fn name(&self) -> &'static str {
        match self {
            Self::EpisodeNew { .. } => "episode_new",
            Self::AudioProcess { .. } => "audio_process",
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

        let (arguments, queue, episode, label) = match self {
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
                let mut output = OsString::from("--output=");
                output.push(folder.join(format!("{episode}.processed.mp4")));
                let arguments = vec![output, "--".into(), folder.join(source).into()];
                (
                    arguments,
                    format!("episode:{episode}"),
                    Some(episode.clone()),
                    format!("Process audio from {source}"),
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
        })
    }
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
        assert!(parse(r#"{"action":"episode_new","date":"2026-12-21","title":"T"}"#).is_ok());
        for refused in [
            r#"{"action":"cleanup_apply","episode":"x"}"#,
            r#"{"action":"episode_new","date":"2026-12-21","title":"T","force":true}"#,
            r#"{"action":"audio_process","episode":"x","source":"y","output":"/etc/x"}"#,
            r#"{"date":"2026-12-21","title":"T"}"#,
        ] {
            assert!(parse(refused).is_err(), "accepted {refused}");
        }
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
