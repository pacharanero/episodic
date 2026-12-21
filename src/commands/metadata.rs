// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Generated metadata: chapters, tags, descriptions, quotes, and social drafts.
//!
//! Generation, validation, and retry live together because they are one
//! operation. A model failure must never leave a completed artefact, so
//! nothing is written until an attempt has passed its task contract.

use crate::channel::{self, EpisodeLink, MetadataPolicy};
use crate::document::{self, Document};
use crate::episode;
use crate::links;
use crate::llm::{self, MAX_ATTEMPTS, Model};
use crate::output::{self, OutputFormat};
use crate::publicity;
use crate::skeleton;
use crate::transcript;
use crate::validate;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

/// Approximate seconds of speech per condensed transcript block.
const BLOCK_SECONDS: f64 = 30.0;

#[derive(Debug, Serialize)]
pub struct Generated {
    pub task: String,
    /// The output file, or the episode record when drafting into it.
    pub output_path: Option<PathBuf>,
    /// The record section the draft goes in, when drafting into the record.
    pub section: Option<String>,
    pub model: String,
    /// The profile, provider and model, unless an existing artefact was kept.
    pub routing: Option<llm::Routing>,
    pub attempts: u32,
    pub applied: bool,
    pub skipped: bool,
    /// Contract failures from attempts that were rejected, kept so a run that
    /// eventually succeeded still shows what the model got wrong.
    pub rejected: Vec<String>,
    pub content: String,
    /// The episode link eps adds on its own line after the model's text.
    pub link_after_post: Option<String>,
    /// The comment carrying the episode link, for a channel that posts the
    /// link there rather than in the post.
    pub first_comment: Option<String>,
}

impl Generated {
    pub fn as_text(&self) -> String {
        let destination = self.output_path.as_deref().map(|path| match &self.section {
            Some(section) => format!("the {section} draft in {}", path.display()),
            None => path.display().to_string(),
        });
        if self.skipped {
            return format!(
                "Already generated: {}\n{}",
                destination.unwrap_or_else(|| "standard output".to_owned()),
                self.content.trim_end()
            );
        }
        let heading = match (destination, self.applied) {
            (Some(destination), true) => format!("Wrote {destination}"),
            (Some(destination), false) => format!("Would write {destination}"),
            (None, _) => format!("Generated {}", self.task),
        };
        let mut lines = vec![format!(
            "{heading} using {} (attempt {} of {MAX_ATTEMPTS})",
            self.model, self.attempts
        )];
        lines.extend(
            self.rejected
                .iter()
                .map(|reason| format!("  rejected an attempt: {reason}")),
        );
        // A dry run shows the prompt, which does not contain the link.
        if self.attempts == 0
            && let Some(link) = &self.link_after_post
        {
            lines.push(format!(
                "  eps adds the episode link after the post: {link}"
            ));
        }
        lines.push("---".to_owned());
        lines.push(self.content.trim_end().to_owned());
        if let Some(comment) = &self.first_comment {
            lines.push("---".to_owned());
            lines.push(format!("First comment: {comment}"));
        }
        lines.join("\n")
    }
}

pub struct Request<'a> {
    pub task: &'a str,
    pub config_path: &'a Path,
    /// Episode to take title, URL, chapters, and show notes from.
    pub episode: Option<&'a Path>,
    /// Transcript to condense into the prompt, when the task needs one.
    pub transcript_path: Option<&'a Path>,
    /// Extra template variables, as `name=value`.
    pub variables: &'a [String],
    pub output: Option<&'a Path>,
    /// Write a social draft into the episode record's block for its platform.
    pub into_record: bool,
    pub force: bool,
    pub dry_run: bool,
}

/// Generate one artefact, retrying until it satisfies its contract.
pub fn generate(request: &Request, format: OutputFormat) -> Result<()> {
    let config = channel::load(request.config_path)?;
    let policy = config.metadata.unwrap_or_default();
    let workspace = channel::workspace_root(request.config_path)?;

    // What the episode decides is settled before any model is asked: the
    // link eps adds to the post, and whether the record already has a draft.
    let placement = policy
        .social
        .get(request.task)
        .and_then(|limits| limits.episode_link);
    let episode = match (request.episode, placement.is_some() || request.into_record) {
        (Some(path), true) => Some(episode::inspect(path)?),
        _ => None,
    };
    let link = match placement {
        None => None,
        Some(placement) => {
            let report = episode.as_ref().with_context(|| {
                format!(
                    "the channel adds the episode link to {}, so pass --episode",
                    request.task
                )
            })?;
            let link = links::short_watch_url(&report.fields).with_context(|| {
                format!(
                    "the channel adds the episode link to {}, but {} has no valid Video ID yet",
                    request.task,
                    report.metadata_path.display()
                )
            })?;
            Some((placement, link))
        }
    };
    let (link_after_post, first_comment) = match link {
        Some((EpisodeLink::End, link)) => (Some(link), None),
        Some((EpisodeLink::FirstComment, link)) => (None, Some(link)),
        None => (None, None),
    };
    let record = match (request.into_record, &episode) {
        (false, _) => None,
        (true, None) => bail!("--into-record needs --episode"),
        (true, Some(report)) => {
            let platform = publicity::platform_for_task(request.task).with_context(|| {
                format!(
                    "{} has no section in the episode record; write it with --output instead",
                    request.task
                )
            })?;
            Some((report.metadata_path.clone(), platform.heading))
        }
    };

    let skipped = |output_path: &Path, section: Option<&str>, content: String| Generated {
        task: request.task.to_owned(),
        output_path: Some(output_path.to_path_buf()),
        section: section.map(str::to_owned),
        model: String::new(),
        routing: None,
        attempts: 0,
        applied: false,
        skipped: true,
        rejected: Vec::new(),
        content,
        link_after_post: None,
        first_comment: None,
    };
    if let Some((path, heading)) = &record
        && !request.force
        && let Some(existing) = Document::read(path)?
            .publicity_section(heading)
            .and_then(|section| section.draft)
    {
        return report(skipped(path, Some(heading), existing), format);
    }
    if let Some(output) = request.output
        && !request.force
        && output.metadata().is_ok_and(|meta| meta.len() > 0)
    {
        let content = fs::read_to_string(output)?;
        return report(skipped(output, None, content), format);
    }

    let mut values = llm::config_values(request.config_path)?;
    for (name, path) in &policy.prompt_files {
        let path = workspace.join(path);
        let contents = fs::read_to_string(&path)
            .with_context(|| format!("prompt file for '{name}' not found: {}", path.display()))?;
        values.push((name.clone(), strip_comments(&contents)));
    }
    if let Some(episode) = request.episode {
        values.extend(episode_values(episode)?);
    }
    let mut transcript_end = None;
    if let Some(path) = request.transcript_path {
        let source = fs::read_to_string(path)
            .with_context(|| format!("could not read transcript {}", path.display()))?;
        let (digest, end) = transcript::digest(&source, BLOCK_SECONDS)?;
        eprintln!(
            "Transcript: {} blocks, ending at {}.",
            digest.lines().count(),
            transcript::format_timestamp(end as f64)
        );
        values.push(("transcript".to_owned(), digest));
        transcript_end = Some(end);
    }
    for variable in request.variables {
        let (name, value) = variable
            .split_once('=')
            .with_context(|| format!("expected NAME=VALUE, got '{variable}'"))?;
        values.push((name.trim().to_owned(), value.to_owned()));
    }

    let template = llm::load_template(&workspace, request.task)?;
    // The one variable read from a file rather than the record or the
    // configuration, so say where it comes from.
    if template.contains("{{transcript}}") && !values.iter().any(|(name, _)| name == "transcript") {
        bail!(
            "the {} prompt reads the transcript, and none was given; transcribe the episode, then pass its captions with --transcript",
            request.task
        );
    }
    let prompt = llm::render(&template, &values)?;

    let config = channel::load(request.config_path)?;
    let model = Model::for_task(&config, request.task)?;
    let output_path = match &record {
        Some((path, _)) => Some(path.clone()),
        None => request.output.map(Path::to_path_buf),
    };
    let section = record.as_ref().map(|(_, heading)| (*heading).to_owned());

    if request.dry_run {
        return report(
            Generated {
                task: request.task.to_owned(),
                output_path,
                section,
                model: model.describe(),
                routing: Some(model.routing()),
                attempts: 0,
                applied: false,
                skipped: false,
                rejected: Vec::new(),
                content: prompt,
                link_after_post,
                first_comment,
            },
            format,
        );
    }

    // The contract judges the post as it will be published, link included.
    let finish = |text: &str| match &link_after_post {
        Some(link) => publicity::with_link(text, link),
        None => text.to_owned(),
    };
    let (content, attempts, rejected) = attempt_until_valid(
        &model,
        &prompt,
        request.task,
        &policy,
        transcript_end,
        &finish,
    )?;

    if let Some((path, heading)) = &record {
        write_into_record(
            path,
            &Section::Platform(heading),
            &content,
            first_comment.as_deref(),
            request.force,
        )?;
    } else if let Some(output) = request.output {
        write_atomically(output, &content)?;
    }

    report(
        Generated {
            task: request.task.to_owned(),
            applied: output_path.is_some(),
            output_path,
            section,
            model: model.describe(),
            routing: Some(model.routing()),
            attempts,
            skipped: false,
            rejected,
            content,
            link_after_post,
            first_comment,
        },
        format,
    )
}

/// The section a draft goes in, so it can be added if the record lacks it.
enum Section<'a> {
    Platform(&'a str),
    Archive {
        heading: &'a str,
        topic_url: Option<&'a str>,
    },
}

/// Write a post, and the comment carrying its link when there is one, into
/// the record, adding the section and blocks it lacks. The record is read
/// again first: generating can take minutes, and the record is a document
/// people edit.
fn write_into_record(
    record: &Path,
    section: &Section,
    post: &str,
    first_comment: Option<&str>,
    force: bool,
) -> Result<()> {
    let mut document = Document::read(record)?;
    let heading = match section {
        Section::Platform(heading) => {
            document.add_platform(heading)?;
            *heading
        }
        Section::Archive { heading, topic_url } => {
            document.add_archive(heading, *topic_url)?;
            *heading
        }
    };
    if !force
        && document
            .publicity_section(heading)
            .is_some_and(|found| found.draft.is_some())
    {
        bail!(
            "{} gained a {heading} draft while this one was being prepared, so nothing was written; run again with --force to replace it",
            record.display()
        );
    }
    document.add_block(heading, publicity::DRAFT)?;
    document.set_draft(heading, publicity::DRAFT, post)?;
    if let Some(comment) = first_comment {
        document.add_block(heading, publicity::FIRST_COMMENT)?;
        document.set_draft(heading, publicity::FIRST_COMMENT, comment)?;
    }
    document.write()
}

pub struct ArchiveRequest<'a> {
    pub config_path: &'a Path,
    pub episode: &'a Path,
    /// The `[archive.<name>]` destination; optional when there is only one.
    pub archive: Option<&'a str>,
    pub into_record: bool,
    pub force: bool,
    pub dry_run: bool,
}

/// An archive post, built from the record rather than generated.
#[derive(Debug, Serialize)]
pub struct ArchiveDraft {
    pub archive: String,
    /// The record section the post belongs in.
    pub section: String,
    /// The episode record, when the post is written into it.
    pub output_path: Option<PathBuf>,
    pub applied: bool,
    pub skipped: bool,
    pub content: String,
}

impl ArchiveDraft {
    pub fn as_text(&self) -> String {
        let heading = match (&self.output_path, self.skipped, self.applied) {
            (Some(path), true, _) => format!(
                "Already drafted: the {} draft in {}",
                self.section,
                path.display()
            ),
            (Some(path), false, true) => {
                format!("Wrote the {} draft in {}", self.section, path.display())
            }
            (Some(path), false, false) => format!(
                "Would write the {} draft in {}",
                self.section,
                path.display()
            ),
            (None, _, _) => format!("Archive post for [archive.{}]", self.archive),
        };
        format!("{heading}\n---\n{}", self.content.trim_end())
    }
}

/// Build an episode's archive post, and write it into the record when
/// asked. Nothing is generated: the post is the record's title, watch link
/// and formatted description in the archive threads' layout.
pub fn archive(request: &ArchiveRequest, format: OutputFormat) -> Result<()> {
    let config = channel::load(request.config_path)?;
    let (name, target) = publicity::archive(&config, request.archive)?;
    let section = skeleton::archive_heading(name);
    let report = episode::inspect(request.episode)?;
    let output_path = request.into_record.then(|| report.metadata_path.clone());
    let existing = match &output_path {
        Some(path) if !request.force => Document::read(path)?
            .publicity_section(&section)
            .and_then(|found| found.draft),
        _ => None,
    };
    let (content, skipped) = match existing {
        Some(existing) => (existing, true),
        None => (publicity::archive_post(&report)?, false),
    };
    let applied = output_path.is_some() && !skipped && !request.dry_run;
    if applied {
        write_into_record(
            &report.metadata_path,
            &Section::Archive {
                heading: &section,
                topic_url: target.topic_url.as_deref(),
            },
            &content,
            None,
            request.force,
        )?;
    }
    let draft = ArchiveDraft {
        archive: name.to_owned(),
        section,
        output_path,
        applied,
        skipped,
        content,
    };
    output::write(format, &draft, &draft.as_text())
}

/// Ask the model until an answer passes, or give up.
///
/// Retrying is worth it because these failures are usually transient shape
/// errors, but the attempt count is bounded: a model that cannot satisfy the
/// contract will not be talked into it, and silently writing the last bad
/// answer would be worse than failing.
fn attempt_until_valid(
    model: &Model,
    prompt: &str,
    task: &str,
    policy: &MetadataPolicy,
    transcript_end: Option<u64>,
    finish: &dyn Fn(&str) -> String,
) -> Result<(String, u32, Vec<String>)> {
    let mut rejected = Vec::new();
    for attempt in 1..=MAX_ATTEMPTS {
        eprintln!(
            "Generating {task} with {} ({attempt}/{MAX_ATTEMPTS})...",
            model.describe()
        );
        let response = match model.complete(prompt) {
            Ok(response) => response,
            Err(error) if attempt < MAX_ATTEMPTS => {
                rejected.push(format!("{error:#}"));
                continue;
            }
            Err(error) => return Err(error),
        };
        let content = finish(response.trim());
        match validate::check(task, &content, policy, transcript_end) {
            Ok(()) => return Ok((content, attempt, rejected)),
            Err(error) => rejected.push(format!("{error:#}")),
        }
    }
    bail!(
        "{task} did not satisfy its contract after {MAX_ATTEMPTS} attempts:\n  {}",
        rejected.join("\n  ")
    )
}

/// Variables a prompt can take straight from the episode, so drafting a post
/// does not mean retyping the title and URL that are already recorded.
fn episode_values(path: &Path) -> Result<Vec<(String, String)>> {
    let (episode_path, metadata_path, base) = episode::locate(path)?;
    let document = Document::read(&metadata_path)?;
    let mut values = Vec::new();

    for (label, name) in [
        ("Title", "title"),
        ("YouTube URL", "youtube_url"),
        ("Guest", "guest"),
        ("Episode Date", "episode_date"),
        ("Duration", "duration"),
        ("Video ID", "video_id"),
    ] {
        if let Some((_, _, value)) = document
            .fields()
            .into_iter()
            .find(|(_, found, value)| found == label && !document::is_placeholder(value))
        {
            values.push((name.to_owned(), value.trim_matches('`').to_owned()));
        }
    }

    for (file, name) in [
        (format!("{base}.chapters.txt"), "chapters"),
        (format!("{base}.md"), "show_notes"),
    ] {
        if let Ok(contents) = fs::read_to_string(episode_path.join(&file)) {
            values.push((name.to_owned(), contents.trim_end().to_owned()));
        }
    }
    Ok(values)
}

/// Style-example files carry comments for the human maintaining them; the
/// model should see only the examples.
fn strip_comments(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

fn write_atomically(output: &Path, content: &str) -> Result<()> {
    let directory = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    fs::create_dir_all(&directory)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(&format!(
            ".{}.",
            output.file_name().unwrap_or_default().to_string_lossy()
        ))
        .tempfile_in(&directory)?;
    use std::io::Write;
    writeln!(temporary, "{}", content.trim_end())?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(output)
        .with_context(|| format!("could not write {}", output.display()))?;
    Ok(())
}

fn report(generated: Generated, format: OutputFormat) -> Result<()> {
    let text = generated.as_text();
    output::write(format, &generated, &text)
}

/// Validate an existing artefact without generating anything.
pub fn check(
    config_path: &Path,
    task: &str,
    input: &Path,
    transcript_path: Option<&Path>,
    format: OutputFormat,
) -> Result<()> {
    let config = channel::load(config_path)?;
    let policy = config.metadata.unwrap_or_default();
    let content =
        fs::read_to_string(input).with_context(|| format!("could not read {}", input.display()))?;
    let transcript_end = transcript_path
        .map(|path| -> Result<u64> {
            let source = fs::read_to_string(path)?;
            Ok(transcript::digest(&source, BLOCK_SECONDS)?.1)
        })
        .transpose()?;

    #[derive(Serialize)]
    struct Report<'a> {
        task: &'a str,
        input: &'a Path,
        valid: bool,
        issue: Option<String>,
    }

    let result = validate::check(task, content.trim(), &policy, transcript_end);
    let report = Report {
        task,
        input,
        valid: result.is_ok(),
        issue: result.as_ref().err().map(|error| format!("{error:#}")),
    };
    let text = match &report.issue {
        None => format!("{} satisfies the {task} contract", input.display()),
        Some(issue) => format!(
            "{} does not satisfy the {task} contract: {issue}",
            input.display()
        ),
    };
    output::write(format, &report, &text)?;
    if result.is_err() {
        bail!("{task} validation failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::strip_comments;

    #[test]
    fn shows_the_model_examples_not_the_notes_around_them() {
        let source =
            "# Proven lines, newest last\n\nA line that worked\n\n# a note\nAnother line\n";
        assert_eq!(strip_comments(source), "A line that worked\nAnother line");
    }
}
