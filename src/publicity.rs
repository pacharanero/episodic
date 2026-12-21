// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Social platforms and forum archives.
//!
//! The platform table names each platform's section in the episode record
//! and the `metadata social` task that drafts its post. New records, the
//! links panel, drafting into the record and the task contracts all read it,
//! so a platform is named and measured the same way everywhere.
//!
//! The archive post is built, not generated. Every post in the archive
//! threads it continues is the episode's title, watch link and YouTube
//! description in one fixed layout, so a model has nothing to add.

use crate::channel::{ArchiveTarget, ChannelConfig};
use crate::document::{Change, Document};
use crate::episode::EpisodeReport;
use crate::{links, skeleton};
use anyhow::{Context, Result, bail};
use std::fs;
use std::ops::Range;
use std::path::Path;

/// The record block holding a destination's post.
pub const DRAFT: &str = "Draft";
/// The record block holding the comment that carries the episode link, for
/// a platform whose channel posts the link as the first comment.
pub const FIRST_COMMENT: &str = "First Comment Draft";

/// How a platform measures a post against its limit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Counting {
    /// One per character.
    Characters,
    /// X's weighting: each link counts as 23 whatever its length, and
    /// characters outside X's single-weight ranges (most CJK scripts, many
    /// symbols, emoji) count as 2.
    X,
}

pub struct Platform {
    /// The section heading under the record's publicity heading.
    pub heading: &'static str,
    /// The `metadata social` task that drafts the platform's post.
    pub task: &'static str,
    pub counting: Counting,
}

/// Every platform new records carry a section for, in record order.
pub const PLATFORMS: &[Platform] = &[
    Platform {
        heading: "Bluesky",
        task: "bluesky-draft",
        counting: Counting::Characters,
    },
    Platform {
        heading: "X",
        task: "x-draft",
        counting: Counting::X,
    },
    Platform {
        heading: "Mastodon",
        task: "mastodon-draft",
        counting: Counting::Characters,
    },
    Platform {
        heading: "LinkedIn",
        task: "linkedin-draft",
        counting: Counting::Characters,
    },
    Platform {
        heading: "Instagram",
        task: "instagram-caption",
        counting: Counting::Characters,
    },
];

pub fn platform_for_heading(heading: &str) -> Option<&'static Platform> {
    PLATFORMS
        .iter()
        .find(|platform| platform.heading.eq_ignore_ascii_case(heading.trim()))
}

pub fn platform_for_task(task: &str) -> Option<&'static Platform> {
    PLATFORMS.iter().find(|platform| platform.task == task)
}

/// The platforms the workspace has a drafting prompt for.
pub fn draftable(workspace: &Path) -> Vec<&'static Platform> {
    PLATFORMS
        .iter()
        .filter(|platform| {
            workspace
                .join("prompts")
                .join(format!("{}.md", platform.task))
                .is_file()
        })
        .collect()
}

/// A post with the episode link on its own line after it.
pub fn with_link(post: &str, link: &str) -> String {
    format!("{}\n\n{link}", post.trim_end())
}

/// Each link counts as this many characters on X.
const X_LINK_LENGTH: usize = 23;

/// X counts these characters once and every other character twice, from
/// twitter-text's v3 configuration.
fn x_weight(character: char) -> usize {
    match u32::from(character) {
        0x0000..=0x10FF | 0x2000..=0x200D | 0x2010..=0x201F | 0x2032..=0x2037 => 1,
        _ => 2,
    }
}

impl Counting {
    pub fn for_task(task: &str) -> Self {
        platform_for_task(task).map_or(Self::Characters, |platform| platform.counting)
    }

    /// The post's length as the platform counts it.
    pub fn length(self, text: &str) -> usize {
        match self {
            Self::Characters => text.chars().count(),
            Self::X => {
                let mut length = 0;
                let mut from = 0;
                for link in links(text) {
                    length += text[from..link.start].chars().map(x_weight).sum::<usize>();
                    length += X_LINK_LENGTH;
                    from = link.end;
                }
                length + text[from..].chars().map(x_weight).sum::<usize>()
            }
        }
    }

    /// How the length was counted, when it is not one per character.
    pub fn note(self) -> Option<&'static str> {
        match self {
            Self::Characters => None,
            Self::X => Some("as X counts them, with each link as 23"),
        }
    }
}

/// The links in a post, as byte ranges: each `http://` or `https://` run up
/// to whitespace, less punctuation that closes the sentence around it. Bare
/// domains are not counted, although X links some of them.
pub fn links(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some((start, scheme)) = ["https://", "http://"]
        .into_iter()
        .filter_map(|scheme| {
            text[from..]
                .find(scheme)
                .map(|offset| (from + offset, scheme.len()))
        })
        .min()
    {
        let end = text[start..]
            .find(char::is_whitespace)
            .map_or(text.len(), |offset| start + offset);
        let mut link = &text[start..end];
        link = link.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '"']);
        // A closing bracket belongs to the link only when the link opened it.
        for (open, close) in [('(', ')'), ('[', ']')] {
            if link.ends_with(close) && !link.contains(open) {
                link = link[..link.len() - 1].trim_end_matches(['.', ',', ';', ':', '!', '?']);
            }
        }
        if link.len() > scheme {
            found.push(start..start + link.len());
        }
        from = end;
    }
    found
}

/// The archive destination a post is for: the one named, or the only one
/// configured.
pub fn archive<'a>(
    config: &'a ChannelConfig,
    name: Option<&str>,
) -> Result<(&'a str, &'a ArchiveTarget)> {
    let names = || {
        config
            .archive
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    match name {
        Some(name) => config
            .archive
            .get_key_value(name)
            .map(|(name, target)| (name.as_str(), target))
            .with_context(|| match config.archive.is_empty() {
                true => format!("no [archive.{name}] destination is configured"),
                false => format!(
                    "no [archive.{name}] destination is configured; configured: {}",
                    names()
                ),
            }),
        None => {
            let mut archives = config.archive.iter();
            match (archives.next(), archives.next()) {
                (Some((name, target)), None) => Ok((name.as_str(), target)),
                (None, _) => bail!("this channel configures no [archive.<name>] destination"),
                (Some(_), Some(_)) => bail!(
                    "several archive destinations are configured ({}); choose one with --archive",
                    names()
                ),
            }
        }
    }
}

/// A post published by hand, to record.
pub struct Posted<'a> {
    /// A platform section such as `X`, or an `[archive.<name>]` destination
    /// by name or heading.
    pub destination: &'a str,
    pub url: &'a str,
    /// When it was posted, if known.
    pub date: Option<&'a str>,
    /// Replace a post, or a date, already recorded.
    pub force: bool,
}

/// Record a post published by hand: its URL, and when, in the destination's
/// section of the episode record, adding the section if the record lacks
/// it.
///
/// A recorded post is never replaced without `force`, and recording the same
/// URL again changes nothing. New records name the archive topic in
/// `Archive post URL`, where the post's own URL goes, so that value counts as
/// unset. The date is the post's: without one given, a date the section
/// already records is kept, and `now` is recorded only where there is none
/// or another post replaces the recorded one.
pub fn mark_posted(
    document: &mut Document,
    config: &ChannelConfig,
    posted: &Posted,
    now: &str,
) -> Result<Vec<Change>> {
    let Posted {
        url, date, force, ..
    } = *posted;
    if !links::is_safe_url(url) {
        bail!("the post URL must be one https:// address, got '{url}'");
    }
    let destination = posted.destination.trim();
    let archive = config.archive.iter().find(|(name, _)| {
        name.eq_ignore_ascii_case(destination)
            || skeleton::archive_heading(name).eq_ignore_ascii_case(destination)
    });
    let mut changes = Vec::new();
    let (heading, labels, topic) = match archive {
        Some((name, target)) => {
            let heading = skeleton::archive_heading(name);
            let topic = target.topic_url.as_deref();
            changes.extend(document.add_archive(&heading, topic)?);
            (heading, ("Archive post URL", "Posted"), topic)
        }
        None => {
            let heading = platform_for_heading(destination)
                .map_or(destination, |platform| platform.heading)
                .to_owned();
            changes.extend(document.add_platform(&heading)?);
            (heading, ("Post URL", "Post Date"), None)
        }
    };
    // Write under the heading as the record spells it.
    let section = document
        .publicity_section(&heading)
        .with_context(|| format!("no '{heading}' section under the publicity heading"))?;
    let recorded = section
        .post_url
        .filter(|current| Some(current.as_str()) != topic);
    let replacing = match recorded {
        Some(recorded) if recorded == url => return Ok(changes),
        Some(recorded) if !force => bail!(
            "{} already records the post {recorded}; pass --force to replace it",
            section.platform
        ),
        Some(_) => true,
        None => false,
    };
    let (url_label, date_label) = labels;
    // Checked above, so the topic a new record names can be replaced.
    changes.extend(document.set_or_add_field(url_label, &section.platform, url, true)?);
    let date = match (date, &section.post_date) {
        (Some(date), _) => Some(date),
        (None, Some(_)) if !replacing => None,
        (None, _) => Some(now),
    };
    if let Some(date) = date {
        changes.extend(document.set_or_add_field(date_label, &section.platform, date, force)?);
    }
    Ok(changes)
}

/// The archive post for an episode: its publication date (or upload date)
/// when recorded, its title, watch link and formatted YouTube description,
/// laid out as the archive threads are.
pub fn archive_post(report: &EpisodeReport) -> Result<String> {
    let record = report.metadata_path.display();
    let title = report
        .fields
        .title
        .as_deref()
        .with_context(|| format!("{record} has no Title"))?;
    let watch = links::watch_url(&report.fields).with_context(|| {
        format!("{record} has no valid Video ID, and the archive post links to the video")
    })?;
    let path = report
        .artefacts
        .iter()
        .find(|artefact| artefact.kind == "description")
        .map(|artefact| artefact.path.as_path())
        .context("episode inspection reported no description artefact")?;
    let description = fs::read_to_string(path).with_context(|| {
        format!(
            "could not read the formatted description {}; create it with eps metadata description",
            path.display()
        )
    })?;
    let description = description.replace("\r\n", "\n");
    let description = description.trim();
    if description.is_empty() {
        bail!("the formatted description {} is empty", path.display());
    }

    let mut post = String::new();
    if let Some(date) = report
        .fields
        .publication_date
        .as_ref()
        .or(report.fields.upload_date.as_ref())
    {
        post.push_str(&format!("**Published Date**: {date}\n\n"));
    }
    post.push_str(&format!(
        "### Title\n\n{title}\n\n### Video\n\n{watch}\n\n### Description\n\n{description}"
    ));
    Ok(post)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::episode;

    #[test]
    fn x_counts_each_link_as_23_and_wide_characters_as_2() {
        let x = Counting::X;
        assert_eq!(x.length("Plain text"), 10);
        let link = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        assert_eq!(x.length(link), 23);
        assert_eq!(x.length(&format!("Watch: {link}.")), 7 + 23 + 1);
        // Curly quotes and dashes count once; CJK, the ellipsis and emoji twice.
        assert_eq!(x.length("\u{201C}a\u{2014}b\u{201D}"), 5);
        assert_eq!(x.length("日本"), 4);
        assert_eq!(x.length("\u{2026}"), 2);
        assert_eq!(x.length("\u{1F600}"), 2);
        // Every other platform here counts characters.
        assert_eq!(Counting::Characters.length(&format!("日 {link}")), 45);
        assert_eq!(Counting::for_task("x-draft"), Counting::X);
        assert_eq!(Counting::for_task("bluesky-draft"), Counting::Characters);
        assert_eq!(Counting::for_task("unknown"), Counting::Characters);
    }

    #[test]
    fn links_end_at_whitespace_and_leave_sentence_punctuation() {
        let found = |text: &str| {
            links(text)
                .into_iter()
                .map(|range| text[range].to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            found("See https://a.example/x, then (http://b.example/y)."),
            ["https://a.example/x", "http://b.example/y"]
        );
        assert_eq!(
            found("https://en.example/wiki/Foo_(bar) and https://c.example/?q=1!"),
            [
                "https://en.example/wiki/Foo_(bar)",
                "https://c.example/?q=1"
            ]
        );
        assert!(found("no links, just https:// and youtu.be/abc").is_empty());
    }

    #[test]
    fn platforms_are_found_by_heading_and_by_task() {
        assert_eq!(
            platform_for_heading(" linkedin ").unwrap().task,
            "linkedin-draft"
        );
        assert_eq!(platform_for_task("x-draft").unwrap().heading, "X");
        assert_eq!(
            platform_for_heading("Instagram").unwrap().task,
            "instagram-caption"
        );
        assert!(platform_for_heading("Baw Medical Archive").is_none());
    }

    /// A published episode, and the directory holding it.
    fn published(record: &str, description: Option<&str>) -> (tempfile::TempDir, EpisodeReport) {
        let temp = tempfile::tempdir().unwrap();
        let base = "2026.11.23-fixture";
        let folder = temp.path().join("published").join(base);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(format!("{base}.episode-data.md")), record).unwrap();
        if let Some(description) = description {
            fs::write(
                folder.join(format!("{base}.youtube-description.txt")),
                description,
            )
            .unwrap();
        }
        let report = episode::inspect(&folder).unwrap();
        (temp, report)
    }

    #[test]
    fn the_archive_post_keeps_the_archive_thread_layout() {
        let (_temp, report) = published(
            "- **Title**: Fixture episode\n- **Publication Date**: 2026-11-24\n- **Video ID**: dQw4w9WgXcQ\n",
            Some("First line.\r\n\r\nCHAPTERS\r\n\r\n0:00 Introduction\r\n"),
        );
        assert_eq!(
            archive_post(&report).unwrap(),
            "**Published Date**: 2026-11-24\n\n### Title\n\nFixture episode\n\n### Video\n\nhttps://www.youtube.com/watch?v=dQw4w9WgXcQ\n\n### Description\n\nFirst line.\n\nCHAPTERS\n\n0:00 Introduction"
        );

        // Without a publication date the upload date stands in, as it does
        // in the archive threads; without either the post starts at the title.
        let (_temp, report) = published(
            "- **Title**: Fixture episode\n- **Publication Date**: [To be added]\n- **Video ID**: dQw4w9WgXcQ\n- **Upload Date**: 2026-11-23T18:50:10Z\n",
            Some("Description."),
        );
        assert!(
            archive_post(&report)
                .unwrap()
                .starts_with("**Published Date**: 2026-11-23T18:50:10Z\n\n### Title\n\n")
        );
        let (_temp, report) = published(
            "- **Title**: Fixture episode\n- **Publication Date**: [To be added]\n- **Video ID**: dQw4w9WgXcQ\n",
            Some("Description."),
        );
        assert!(archive_post(&report).unwrap().starts_with("### Title\n\n"));
    }

    #[test]
    fn a_platform_is_draftable_when_the_workspace_has_its_prompt() {
        let temp = tempfile::tempdir().unwrap();
        assert!(draftable(temp.path()).is_empty());
        fs::create_dir_all(temp.path().join("prompts/x-draft.md")).unwrap();
        fs::write(temp.path().join("prompts/bluesky-draft.md"), "Prompt").unwrap();
        fs::write(temp.path().join("prompts/chapters.md"), "Prompt").unwrap();
        let found = draftable(temp.path())
            .into_iter()
            .map(|platform| platform.heading)
            .collect::<Vec<_>>();
        // A directory named like a prompt is not one.
        assert_eq!(found, ["Bluesky"]);
        assert_eq!(
            with_link("A post.\n", "https://youtu.be/dQw4w9WgXcQ"),
            "A post.\n\nhttps://youtu.be/dQw4w9WgXcQ"
        );
    }

    #[test]
    fn an_archive_post_needs_a_title_a_video_and_a_description() {
        for (record, description, expected) in [
            ("- **Video ID**: dQw4w9WgXcQ\n", Some("D."), "has no Title"),
            (
                "- **Title**: T\n- **Video ID**: [To be added]\n",
                Some("D."),
                "no valid Video ID",
            ),
            (
                "- **Title**: T\n- **Video ID**: dQw4w9WgXcQ\n",
                None,
                "eps metadata description",
            ),
            (
                "- **Title**: T\n- **Video ID**: dQw4w9WgXcQ\n",
                Some(" \n"),
                "is empty",
            ),
        ] {
            let (_temp, report) = published(record, description);
            let error = archive_post(&report).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn a_post_replaces_the_archive_topic_but_not_a_recorded_post() {
        let config: ChannelConfig = toml::from_str(
            "[channel]\nid='t'\nname='T'\ntimezone='Europe/London'\n[archive.forum]\ntopic_url='https://forum.invalid/t/1'\n",
        )
        .unwrap();
        // An older record: the topic where the post goes, and no Posted field.
        let source = "## Social Media & Publicity\n\n### Forum Archive\n\n- **Archive post URL**: https://forum.invalid/t/1\n";
        let mut document = Document::parse(Path::new("record.md"), source);
        let mark = |document: &mut Document, destination, url, force| {
            let posted = Posted {
                destination,
                url,
                date: None,
                force,
            };
            mark_posted(document, &config, &posted, "2026-12-21T10:00:00Z")
        };
        let changes = mark(
            &mut document,
            "Forum Archive",
            "https://forum.invalid/t/1/7",
            false,
        )
        .unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(
            document.render(),
            "## Social Media & Publicity\n\n### Forum Archive\n\n- **Archive post URL**: https://forum.invalid/t/1/7\n- **Posted**: 2026-12-21T10:00:00Z\n"
        );

        let error = mark(
            &mut document,
            "Forum Archive",
            "https://forum.invalid/t/1/8",
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("Forum Archive already records the post https://forum.invalid/t/1/7"),
            "{error}"
        );
        // By configuration name too, and only with force. A post given with
        // its date records that date.
        let posted = Posted {
            destination: "forum",
            url: "https://forum.invalid/t/1/8",
            date: Some("2026-12-22"),
            force: true,
        };
        mark_posted(&mut document, &config, &posted, "2026-12-23T00:00:00Z").unwrap();
        assert!(
            document
                .render()
                .ends_with("https://forum.invalid/t/1/8\n- **Posted**: 2026-12-22\n")
        );
    }

    #[test]
    fn a_post_date_already_recorded_is_kept_unless_the_post_is_replaced() {
        let config: ChannelConfig =
            toml::from_str("[channel]\nid='t'\nname='T'\ntimezone='Europe/London'\n").unwrap();
        // Posted by hand before eps recorded posts: a date, but no address.
        let source = "## Social Media & Publicity\n\n### Bluesky\n\n- **Post URL**: [To be added]\n- **Post Date**: 2026-04-27 12:45 UTC\n";
        let mut document = Document::parse(Path::new("record.md"), source);
        let mark = |document: &mut Document, url, force| {
            let posted = Posted {
                destination: "bluesky",
                url,
                date: None,
                force,
            };
            mark_posted(document, &config, &posted, "2026-12-21T10:00:00Z")
        };
        let changes = mark(&mut document, "https://bsky.app/profile/a/post/1", false).unwrap();
        assert_eq!(changes.len(), 1);
        assert!(
            document.render().ends_with(
                "- **Post URL**: https://bsky.app/profile/a/post/1\n- **Post Date**: 2026-04-27 12:45 UTC\n"
            ),
            "{}",
            document.render()
        );
        // A different post, forced, is posted now.
        mark(&mut document, "https://bsky.app/profile/a/post/2", true).unwrap();
        assert!(document.render().ends_with(
            "- **Post URL**: https://bsky.app/profile/a/post/2\n- **Post Date**: 2026-12-21T10:00:00Z\n"
        ));
    }

    #[test]
    fn the_archive_is_the_one_named_or_the_only_one() {
        let config = |archives: &str| -> ChannelConfig {
            toml::from_str(&format!(
                "[channel]\nid='t'\nname='T'\ntimezone='Europe/London'\n{archives}"
            ))
            .unwrap()
        };
        let none = config("");
        assert!(archive(&none, None).is_err());
        let one = config("[archive.forum]\ntopic_url='https://forum.invalid/t/1'\n");
        assert_eq!(archive(&one, None).unwrap().0, "forum");
        assert!(archive(&one, Some("other")).is_err());
        let two = config("[archive.forum]\n[archive.other]\n");
        let error = archive(&two, None).unwrap_err().to_string();
        assert!(error.contains("forum, other"), "{error}");
        assert_eq!(archive(&two, Some("other")).unwrap().0, "other");
    }
}
