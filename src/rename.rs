// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Renaming an episode: a new title, a new date, or both.
//!
//! An episode's base, `YYYY.MM.DD-slug`, names its folder and most of the
//! files in it, and the record, the show notes and a composed thumbnail
//! refer to those files by name. A rename moves them together and rewrites
//! the references, so the episode reads the same under its new name. Editor
//! projects are only warned about, and nothing remote changes: a video
//! already on YouTube keeps the title it has there.

use crate::document::{self, Change, Document};
use crate::{episode, lifecycle, skeleton};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

/// Editor project formats, which link to media by path (R37).
const EDITOR_PROJECTS: &[&str] = &[
    "aup3", "blend", "drp", "fcpxml", "kdenlive", "mlt", "osp", "prproj", "xges",
];

/// A project larger than this is reported as unchecked rather than read.
const PROJECT_READ_LIMIT: u64 = 256 * 1024 * 1024;

/// How many folder levels down editor projects are looked for.
const PROJECT_DEPTH: usize = 3;

#[derive(Debug, Serialize)]
pub struct Rename {
    pub base: String,
    pub new_base: String,
    pub episode_path: PathBuf,
    pub new_episode_path: PathBuf,
    /// The title asked for, without any date it began with.
    pub title: Option<String>,
    /// The date asked for, as YYYY-MM-DD.
    pub date: Option<String>,
    /// Everything in the folder named for the episode, relative to the
    /// folder, deepest first.
    pub renames: Vec<Renamed>,
    /// Changes to the record and the show notes, at their new paths.
    pub edits: Vec<Edit>,
    /// What the rename leaves for a person to put right.
    pub warnings: Vec<String>,
    pub applied: bool,
    #[serde(skip)]
    documents: Vec<Staged>,
}

#[derive(Debug, Serialize)]
pub struct Renamed {
    pub from: PathBuf,
    pub to: PathBuf,
}

#[derive(Debug, Serialize)]
pub struct Edit {
    pub path: PathBuf,
    pub changes: Vec<Change>,
}

/// A document's content before and after, to write once the files have
/// moved, or to put back if the rename is undone.
#[derive(Debug)]
struct Staged {
    path: PathBuf,
    original: String,
    content: String,
}

impl Rename {
    pub fn changes_anything(&self) -> bool {
        self.new_base != self.base || !self.edits.is_empty()
    }

    pub fn as_text(&self) -> String {
        if !self.changes_anything() {
            return format!(
                "Nothing to change: {} already has that title and date",
                self.base
            );
        }
        let mut lines = Vec::new();
        if self.new_base != self.base {
            lines.push(format!(
                "{} {} to {}",
                if self.applied {
                    "Renamed"
                } else {
                    "Would rename"
                },
                self.base,
                self.new_base
            ));
            lines.push(format!(
                "  {} -> {}",
                self.episode_path.display(),
                self.new_episode_path.display()
            ));
            lines.extend(self.renames.iter().map(|renamed| {
                format!("  {} -> {}", renamed.from.display(), renamed.to.display())
            }));
        }
        for edit in &self.edits {
            lines.push(format!(
                "{} {} ({} change{})",
                if self.applied {
                    "Updated"
                } else {
                    "Would update"
                },
                edit.path.file_name().map_or_else(
                    || edit.path.display().to_string(),
                    |name| { name.to_string_lossy().into_owned() }
                ),
                edit.changes.len(),
                if edit.changes.len() == 1 { "" } else { "s" }
            ));
            lines.extend(edit.changes.iter().map(Change::as_text));
        }
        lines.extend(
            self.warnings
                .iter()
                .map(|warning| format!("Warning: {warning}")),
        );
        lines.join("\n")
    }
}

/// Plan a rename to a new title, a new date, or both. Nothing is changed
/// until [`apply`].
///
/// The slug comes from the new title as it does for `episode new`, and the
/// date prefix from the new date; whichever is not given is kept. Every
/// entry in the folder named for the episode takes the new base: the base
/// itself, or the base followed by anything that cannot continue a longer
/// name, such as `.mp4` or `-final.mp4`.
pub fn plan(input: &Path, title: Option<&str>, date: Option<&str>) -> Result<Rename> {
    if title.is_none() && date.is_none() {
        bail!("give the episode a new --title, a new --date, or both");
    }
    let title = title
        .map(|title| {
            document::check_single_line("Title", title)?;
            let title = skeleton::strip_leading_date(title);
            if title.is_empty() {
                bail!("the title was only a date; give a real title too");
            }
            Ok(title.to_owned())
        })
        .transpose()?;
    let date = date.map(skeleton::normalise_date).transpose()?;

    let (episode_path, metadata_path, base) = episode::locate(input)?;
    if episode_path.file_name().and_then(|name| name.to_str()) != Some(base.as_str()) {
        bail!(
            "{} holds {base}.episode-data.md; give the folder and its record the same name before renaming",
            episode_path.display()
        );
    }
    let parent = episode_path
        .parent()
        .context("the episode folder has no parent")?;
    let (old_date, old_slug) = match lifecycle::split_base(&base) {
        Some((date, slug)) => (Some(date), slug),
        None => (None, base.clone()),
    };
    let slug = match &title {
        Some(title) => {
            let slug = skeleton::slugify(title);
            if slug.is_empty() {
                bail!("title '{title}' contains no characters usable in a folder name");
            }
            slug
        }
        None => old_slug,
    };
    let new_base = match date.as_ref().or(old_date.as_ref()) {
        Some(iso) => lifecycle::join_base(iso, &slug),
        None => slug,
    };
    let new_episode_path = parent.join(&new_base);

    let mut renames = Vec::new();
    if new_base != base {
        if fs::symlink_metadata(&new_episode_path).is_ok() {
            bail!("{} already exists", new_episode_path.display());
        }
        let mut found = Vec::new();
        named_entries(&episode_path, Path::new(""), &base, &mut found)?;
        for from in found {
            let name = from
                .file_name()
                .and_then(|name| name.to_str())
                .expect("named entries have UTF-8 names");
            let target = episode_path
                .join(&from)
                .with_file_name(renamed(name, &base, &new_base));
            if fs::symlink_metadata(&target).is_ok() {
                bail!("{} already exists", target.display());
            }
            let to = from
                .iter()
                .map(|part| renamed(&part.to_string_lossy(), &base, &new_base))
                .collect();
            renames.push(Renamed { from, to });
        }
    }

    let mut warnings = Vec::new();
    let mut edits = Vec::new();
    let mut documents = Vec::new();
    let mut stage =
        |path: PathBuf, document: &Document, original: String, mut changes: Vec<Change>| {
            if changes.is_empty() {
                return;
            }
            changes.sort_by_key(|change| change.line);
            edits.push(Edit {
                path: path.clone(),
                changes,
            });
            documents.push(Staged {
                path,
                original,
                content: document.render(),
            });
        };

    let mut record = Document::read(&metadata_path)?;
    let original = record.render();
    let old_title = field(&record, "Title");
    let mut changes = Vec::new();
    for (label, value) in [("Title", &title), ("Episode Date", &date)] {
        let Some(value) = value else { continue };
        if field(&record, label).is_none() {
            warnings.push(format!(
                "The record has no {label} field, so the new {} is not recorded there.",
                label.to_lowercase()
            ));
            continue;
        }
        changes.extend(record.set_field(label, None, value, true)?);
    }
    if let (Some(title), Some(old)) = (&title, &old_title) {
        changes.extend(record.set_title_heading(
            &format!("Episode Data: {old}"),
            &format!("Episode Data: {title}"),
        )?);
    }
    if new_base != base {
        changes.extend(record.rewrite_lines(|line| mentions_renamed(line, &base, &new_base)));
    }
    stage(
        new_episode_path.join(format!("{new_base}.episode-data.md")),
        &record,
        original,
        changes,
    );

    let notes_path = episode_path.join(format!("{base}.md"));
    if notes_path.is_file() {
        let mut notes = Document::read(&notes_path)?;
        let original = notes.render();
        let mut changes = Vec::new();
        if let (Some(title), Some(old)) = (&title, &old_title) {
            changes.extend(notes.set_title_heading(old, title)?);
        }
        if let (Some(date), Some(old)) = (&date, &old_date) {
            // Show notes write the date dotted, as in the folder name.
            for (from, to) in [
                (old.replace('-', "."), date.replace('-', ".")),
                (old.clone(), date.clone()),
            ] {
                changes.extend(notes.set_text_under("Date", &from, &to)?);
            }
        }
        if new_base != base {
            changes.extend(notes.rewrite_lines(|line| mentions_renamed(line, &base, &new_base)));
        }
        stage(
            new_episode_path.join(format!("{new_base}.md")),
            &notes,
            original,
            changes,
        );
    }

    // A composed thumbnail links to its frame in `<base>.frames`.
    let thumbnail = episode_path.join(format!("{base}.thumbnail.svg"));
    if new_base != base && thumbnail.is_file() {
        match fs::read_to_string(&thumbnail) {
            Ok(source) => {
                let mut svg = Document::parse(&thumbnail, &source);
                let changes = svg.rewrite_lines(|line| mentions_renamed(line, &base, &new_base));
                stage(
                    new_episode_path.join(format!("{new_base}.thumbnail.svg")),
                    &svg,
                    source,
                    changes,
                );
            }
            Err(error) => warnings.push(format!(
                "{new_base}.thumbnail.svg could not be read ({error}), so its link to its frame still names {base}."
            )),
        }
    }

    if new_base != base {
        warnings.extend(editor_projects(&episode_path, &base, &renames));
    }
    let video_id = field(&record, "Video ID").filter(|id| !document::is_placeholder(id));
    if let Some(title) = &title
        && video_id.is_some()
        && old_title.as_ref() != Some(title)
    {
        warnings
            .push("YouTube keeps the video's old title; change it there separately.".to_owned());
    }
    let year = parent
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.len() == 4 && name.bytes().all(|byte| byte.is_ascii_digit()));
    if let (Some(date), Some(year)) = (&date, year)
        && old_date.as_ref() != Some(date)
        && !date.starts_with(year)
    {
        warnings.push(format!(
            "It stays filed under {year}, though its new date is in {}; move it by hand if the year matters.",
            &date[..4]
        ));
    }

    Ok(Rename {
        base,
        new_base,
        episode_path,
        new_episode_path,
        title,
        date,
        renames,
        edits,
        warnings,
        applied: false,
        documents,
    })
}

/// Rename everything planned, then write the edited documents. A failure
/// part way undoes what was done, so the episode is left as it was found.
pub fn apply(plan: &mut Rename) -> Result<()> {
    let mut moved = Vec::new();
    let mut written = Vec::new();
    if let Err(error) = move_and_write(plan, &mut moved, &mut written) {
        let failures = undo(&moved, &written);
        if failures.is_empty() {
            return Err(error.context("nothing was renamed"));
        }
        return Err(error.context(format!(
            "the rename was only partly undone ({}); check {} and {}",
            failures.join("; "),
            plan.episode_path.display(),
            plan.new_episode_path.display()
        )));
    }
    plan.applied = true;
    Ok(())
}

fn move_and_write<'a>(
    plan: &'a Rename,
    moved: &mut Vec<(PathBuf, PathBuf)>,
    written: &mut Vec<&'a Staged>,
) -> Result<()> {
    // Deepest first, so each entry's folder still has its old name.
    for renamed in &plan.renames {
        let from = plan.episode_path.join(&renamed.from);
        let to = from.with_file_name(renamed.to.file_name().expect("a renamed entry has a name"));
        move_to(&from, &to)?;
        moved.push((from, to));
    }
    if plan.new_episode_path != plan.episode_path {
        move_to(&plan.episode_path, &plan.new_episode_path)?;
        moved.push((plan.episode_path.clone(), plan.new_episode_path.clone()));
    }
    for staged in &plan.documents {
        Document::parse(&staged.path, &staged.content).write()?;
        written.push(staged);
    }
    Ok(())
}

/// Rename, refusing to replace anything: `fs::rename` would.
fn move_to(from: &Path, to: &Path) -> Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        bail!("{} already exists", to.display());
    }
    fs::rename(from, to)
        .with_context(|| format!("could not rename {} to {}", from.display(), to.display()))
}

/// Put back what was done, newest first, reporting what could not be.
fn undo(moved: &[(PathBuf, PathBuf)], written: &[&Staged]) -> Vec<String> {
    let mut failures = Vec::new();
    for staged in written.iter().rev() {
        if let Err(error) = Document::parse(&staged.path, &staged.original).write() {
            failures.push(format!("{error:#}"));
        }
    }
    for (from, to) in moved.iter().rev() {
        if let Err(error) = fs::rename(to, from) {
            failures.push(format!(
                "could not move {} back to {}: {error}",
                to.display(),
                from.display()
            ));
        }
    }
    failures
}

/// A field's value, when the record has the field at all.
fn field(document: &Document, label: &str) -> Option<String> {
    document
        .fields()
        .into_iter()
        .find(|(_, found, _)| found == label)
        .map(|(_, _, value)| value)
}

/// Whether a name is named for the episode: the base, then nothing or
/// something that cannot continue a longer name.
fn named_for(name: &str, base: &str) -> bool {
    name.strip_prefix(base)
        .is_some_and(|rest| !rest.starts_with(|character: char| character.is_ascii_alphanumeric()))
}

/// The name with the new base in place of the old.
fn renamed(name: &str, base: &str, new_base: &str) -> String {
    let (dot, rest) = name
        .strip_prefix('.')
        .map_or(("", name), |rest| (".", rest));
    rest.strip_prefix(base).map_or_else(
        || name.to_owned(),
        |suffix| format!("{dot}{new_base}{suffix}"),
    )
}

/// Entries named for the episode, deepest first: those in the folder, the
/// hidden ones eps keeps beside them (such as an upload session), and those
/// inside a folder that is itself named for the episode.
fn named_entries(
    folder: &Path,
    relative: &Path,
    base: &str,
    found: &mut Vec<PathBuf>,
) -> Result<()> {
    let directory = folder.join(relative);
    let mut entries = fs::read_dir(&directory)
        .with_context(|| format!("could not read {}", directory.display()))?
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    let top = relative.as_os_str().is_empty();
    for entry in entries {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let hidden = name.starts_with('.');
        let named = if hidden {
            top && named_for(&name[1..], base)
        } else {
            named_for(name, base)
        };
        if !named {
            continue;
        }
        let path = relative.join(name);
        if !hidden && entry.file_type()?.is_dir() {
            named_entries(folder, &path, base, found)?;
        }
        found.push(path);
    }
    Ok(())
}

/// The line with each mention of the old base changed to the new one. A
/// mention stands alone rather than running on into a longer name, and one
/// inside a web address is left as it is, since that names something remote.
fn mentions_renamed(line: &str, base: &str, new_base: &str) -> Option<String> {
    let joined = |character: Option<char>| character.is_some_and(|c| c.is_ascii_alphanumeric());
    let mut renamed = String::new();
    let mut copied = 0;
    for (start, _) in line.match_indices(base) {
        let end = start + base.len();
        if joined(line[..start].chars().next_back())
            || joined(line[end..].chars().next())
            || in_web_address(&line[..start])
        {
            continue;
        }
        renamed.push_str(&line[copied..start]);
        renamed.push_str(new_base);
        copied = end;
    }
    (copied > 0).then(|| renamed + &line[copied..])
}

/// Whether text ending here is inside a web address: the run back to the
/// last space, opening bracket or quote holds `://`.
fn in_web_address(before: &str) -> bool {
    before
        .rsplit(|character: char| character.is_whitespace() || "([<\"'`".contains(character))
        .next()
        .is_some_and(|run| run.contains("://"))
}

/// Editor projects in the folder that name the old base, whose links into
/// the folder the rename breaks (R37). A project that cannot be searched,
/// such as a compressed Blender file, is reported too, so silence means
/// every project was read and none names the episode.
fn editor_projects(folder: &Path, base: &str, renames: &[Renamed]) -> Vec<String> {
    let mut projects = Vec::new();
    find_projects(folder, Path::new(""), PROJECT_DEPTH, &mut projects);
    projects
        .into_iter()
        .filter_map(|relative| {
            let path = folder.join(&relative);
            let shown = after_rename(&relative, renames);
            let shown = shown.display();
            let unchecked = |why: &str| {
                format!(
                    "{shown} {why}; if it links to this episode's files, relink them in the editor after the rename."
                )
            };
            if fs::metadata(&path).map_or(true, |metadata| metadata.len() > PROJECT_READ_LIMIT) {
                return Some(unchecked("is too large to check"));
            }
            match search(&path, base.as_bytes()) {
                Ok(Search::Found) => Some(format!(
                    "{shown} names {base}, so its links to this episode's files will break; relink them in the editor."
                )),
                Ok(Search::Absent) => None,
                Ok(Search::Compressed) => Some(unchecked("is compressed, so eps could not check it")),
                Err(_) => Some(unchecked("could not be read")),
            }
        })
        .collect()
}

fn find_projects(folder: &Path, relative: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder.join(relative)) else {
        return;
    };
    let mut entries = entries.filter_map(Result::ok).collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = relative.join(&name);
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() && depth > 1 {
            find_projects(folder, &path, depth - 1, found);
        } else if kind.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    EDITOR_PROJECTS.contains(&extension.to_ascii_lowercase().as_str())
                })
        {
            found.push(path);
        }
    }
}

/// Where an entry will be once the rename is done.
fn after_rename(relative: &Path, renames: &[Renamed]) -> PathBuf {
    if let Some(renamed) = renames.iter().find(|renamed| renamed.from == relative) {
        return renamed.to.clone();
    }
    match (relative.parent(), relative.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
            after_rename(parent, renames).join(name)
        }
        _ => relative.to_path_buf(),
    }
}

#[derive(Debug, PartialEq)]
enum Search {
    Found,
    Absent,
    /// Compressed, so the bytes on disk say nothing about the names inside.
    Compressed,
}

/// Compressed containers: zstd, which Blender writes when it compresses a
/// file, and gzip, which older Blender versions wrote.
const COMPRESSED: &[&[u8]] = &[&[0x28, 0xB5, 0x2F, 0xFD], &[0x1F, 0x8B]];

/// Whether the file holds `needle`, read a block at a time.
fn search(path: &Path, needle: &[u8]) -> std::io::Result<Search> {
    let mut file = fs::File::open(path)?;
    let mut start = Vec::with_capacity(4);
    (&mut file).take(4).read_to_end(&mut start)?;
    if COMPRESSED.iter().any(|magic| start.starts_with(magic)) {
        return Ok(Search::Compressed);
    }
    file.rewind()?;
    let mut buffer = vec![0; 1 << 20];
    let mut kept = 0;
    loop {
        let read = file.read(&mut buffer[kept..])?;
        if read == 0 {
            return Ok(Search::Absent);
        }
        let filled = kept + read;
        if buffer[..filled]
            .windows(needle.len())
            .any(|window| window == needle)
        {
            return Ok(Search::Found);
        }
        // A name split across two reads is found in the next.
        kept = filled.min(needle.len() - 1);
        buffer.copy_within(filled - kept..filled, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "2026.07.29-nhs-numbers";
    const NEW: &str = "2026.07.30-nhs-number-matching";

    #[test]
    fn names_for_the_episode_stop_where_a_longer_name_would_continue() {
        for named in [
            BASE,
            "2026.07.29-nhs-numbers.mp4",
            "2026.07.29-nhs-numbers-final.mp4",
            "2026.07.29-nhs-numbers(re-edit).mp4",
        ] {
            assert!(named_for(named, BASE), "{named}");
        }
        for other in ["2026.07.29-nhs-numbers2.mp4", "2026.07.29-nhs", "guest.jpg"] {
            assert!(!named_for(other, BASE), "{other}");
        }
        assert_eq!(
            renamed(".2026.07.29-nhs-numbers.youtube-upload-session", BASE, NEW),
            ".2026.07.30-nhs-number-matching.youtube-upload-session"
        );
        assert_eq!(
            renamed("2026.07.29-nhs-numbers-final.mp4", BASE, NEW),
            "2026.07.30-nhs-number-matching-final.mp4"
        );
    }

    #[test]
    fn mentions_change_except_in_longer_names_and_web_addresses() {
        let cases = [
            (
                "- **Video File**: `2026.07.29-nhs-numbers.mp4`",
                Some("- **Video File**: `2026.07.30-nhs-number-matching.mp4`"),
            ),
            (
                "- **Kdenlive Project**: `2026.07.29-nhs-numbers/2026.07.29-nhs-numbers.mlt`",
                Some(
                    "- **Kdenlive Project**: `2026.07.30-nhs-number-matching/2026.07.30-nhs-number-matching.mlt`",
                ),
            ),
            (
                "[2026.07.29-nhs-numbers](https://drive.invalid/2026.07.29-nhs-numbers/)",
                Some(
                    "[2026.07.30-nhs-number-matching](https://drive.invalid/2026.07.29-nhs-numbers/)",
                ),
            ),
            (
                "See https://example.invalid/2026.07.29-nhs-numbers.mp4",
                None,
            ),
            ("Part two is 2026.07.29-nhs-numbers2.", None),
            ("x2026.07.29-nhs-numbers", None),
            ("Nothing here", None),
        ];
        for (line, expected) in cases {
            assert_eq!(
                mentions_renamed(line, BASE, NEW).as_deref(),
                expected,
                "{line}"
            );
        }
    }

    #[test]
    fn a_rename_that_fails_part_way_is_undone() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("in-progress").join(BASE);
        fs::create_dir_all(&folder).unwrap();
        let record = format!(
            "# Episode Data: NHS numbers\n\n- **Title**: NHS numbers\n- **Video File**: `{BASE}.mp4`\n"
        );
        fs::write(folder.join(format!("{BASE}.episode-data.md")), &record).unwrap();
        fs::write(folder.join(format!("{BASE}.mp4")), "media").unwrap();
        fs::write(folder.join(format!("{BASE}.srt")), "captions").unwrap();

        let mut rename = plan(&folder, Some("NHS number matching"), Some("2026-07-30")).unwrap();
        assert_eq!(rename.new_base, NEW);
        // Something takes one of the new names after the plan was made, so
        // the last move fails after two have been made.
        fs::write(folder.join(format!("{NEW}.srt")), "in the way").unwrap();
        let error = format!("{:#}", apply(&mut rename).unwrap_err());
        assert!(error.starts_with("nothing was renamed"), "{error}");
        assert!(!rename.applied);
        let mut names = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            [
                format!("{BASE}.episode-data.md"),
                format!("{BASE}.mp4"),
                format!("{BASE}.srt"),
                format!("{NEW}.srt")
            ]
        );
        assert_eq!(
            fs::read_to_string(folder.join(format!("{BASE}.episode-data.md"))).unwrap(),
            record
        );
        assert!(!folder.with_file_name(NEW).exists());
    }

    #[test]
    fn finds_a_name_split_across_reads() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("project.kdenlive");
        let mut content = vec![b'x'; (1 << 20) - 5];
        content.extend_from_slice(format!("{BASE}.mp4").as_bytes());
        fs::write(&path, &content).unwrap();
        assert_eq!(search(&path, BASE.as_bytes()).unwrap(), Search::Found);
        assert_eq!(search(&path, NEW.as_bytes()).unwrap(), Search::Absent);
    }

    #[test]
    fn a_compressed_project_is_not_taken_as_naming_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("project.blend");
        for (start, expected) in [
            (&[0x28, 0xB5, 0x2F, 0xFD][..], Search::Compressed),
            (&[0x1F, 0x8B, 0x08][..], Search::Compressed),
            (&b"BLENDER-v405"[..], Search::Absent),
            (&b"x"[..], Search::Absent),
            (&[][..], Search::Absent),
        ] {
            fs::write(&path, start).unwrap();
            assert_eq!(
                search(&path, BASE.as_bytes()).unwrap(),
                expected,
                "{start:?}"
            );
        }
        // Folders are searched for projects, but not hidden ones.
        let folder = temp.path().join(BASE);
        fs::create_dir_all(folder.join(".git")).unwrap();
        fs::write(folder.join("scene.blend"), [0x28, 0xB5, 0x2F, 0xFD, 0]).unwrap();
        fs::write(folder.join(".git/scene.blend"), [0x28, 0xB5, 0x2F, 0xFD, 0]).unwrap();
        let warnings = editor_projects(temp.path(), BASE, &[]);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with(&format!(
                "{BASE}/scene.blend is compressed, so eps could not check it;"
            )),
            "{warnings:?}"
        );
    }
}
