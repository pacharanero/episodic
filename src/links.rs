// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Links an episode needs, generated from the episode record and channel
//! configuration. Generating a link contacts nothing.
//!
//! Every surface (CLI, MCP, GUI) takes its links from here, so no surface
//! assembles a URL itself. Only `https` URLs are emitted: a configured value
//! with any other scheme, whitespace or control characters is dropped rather
//! than handed to a browser.

use crate::channel::ChannelConfig;
use crate::document::{Document, SocialSection};
use crate::episode::{EpisodeFields, EpisodeReport};
use crate::publicity::{self, Counting, Platform};
use crate::skeleton;
use anyhow::Result;
use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    YoutubeWatch,
    YoutubeStudio,
    YoutubeChannel,
    YoutubeChannelStudio,
    Recording,
    Destination,
    Post,
    Compose,
}

#[derive(Debug, Serialize)]
pub struct Link {
    pub kind: LinkKind,
    pub label: String,
    pub url: String,
}

/// One publicity destination, a platform section in the episode record, a
/// platform the workspace can draft for, or a configured archive topic, with
/// what a human needs to post by hand: the text, its length against the
/// channel limit, and either a composer link that carries the text or a page
/// to paste it into.
#[derive(Debug, Serialize)]
pub struct Publicity {
    pub platform: String,
    /// Whether the record has a section for this destination yet. Drafting
    /// into the record adds it.
    pub in_record: bool,
    pub text: Option<String>,
    /// `draft` when the record holds a reviewed draft, `title_and_link` when
    /// the text is the episode title and watch URL because no draft exists.
    pub text_source: Option<&'static str>,
    pub characters: usize,
    pub max_characters: Option<u32>,
    /// How `characters` was counted, when it is not one per character.
    pub counting: Option<&'static str>,
    /// The comment that carries the episode link, for a channel that posts
    /// the link there rather than in the post.
    pub first_comment: Option<String>,
    pub post_url: Option<Link>,
    pub post_date: Option<String>,
    /// A composer prefilled with the text.
    pub compose: Option<Link>,
    /// Where to paste the text when no composer can be prefilled: LinkedIn,
    /// or a forum topic, since Discourse cannot prefill a reply.
    pub paste_into: Option<Link>,
    /// How eps can draft the post into the record. Offered once the episode
    /// has a recorded video, since every post links to it.
    pub drafting: Option<Drafting>,
}

/// How eps drafts a destination's post into the episode record.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Drafting {
    /// A model writes it: `metadata social <task> --into-record`.
    Social { task: &'static str },
    /// It is built from the record: `metadata archive --archive <archive>
    /// --into-record`.
    Archive { archive: String },
}

#[derive(Debug, Default, Serialize)]
pub struct EpisodeLinks {
    pub youtube: Vec<Link>,
    pub recording: Vec<Link>,
    pub destinations: Vec<Link>,
    pub publicity: Vec<Publicity>,
}

impl EpisodeLinks {
    pub fn as_text(&self) -> String {
        let mut lines = Vec::new();
        for (heading, links) in [
            ("YouTube", &self.youtube),
            ("Recording", &self.recording),
            ("Channel destinations", &self.destinations),
        ] {
            if links.is_empty() {
                continue;
            }
            lines.push(format!("{heading}:"));
            lines.extend(
                links
                    .iter()
                    .map(|link| format!("- {}: {}", link.label, link.url)),
            );
        }
        if !self.publicity.is_empty() {
            lines.push("Publicity:".to_owned());
            for item in &self.publicity {
                let posted = match (&item.post_url, &item.post_date) {
                    (Some(link), _) => format!("posted {}", link.url),
                    (None, Some(date)) => format!("posted {date}"),
                    (None, None) => "not posted".to_owned(),
                };
                let mut length = match item.max_characters {
                    Some(limit) => format!("{}/{limit} characters", item.characters),
                    None => format!("{} characters", item.characters),
                };
                if let Some(note) = item.counting {
                    length = format!("{length} {note}");
                }
                let record = if item.in_record {
                    ""
                } else {
                    "; not in the record yet"
                };
                lines.push(format!("- {}: {posted}; {length}{record}", item.platform));
                if let Some(compose) = &item.compose {
                    lines.push(format!("  compose: {}", compose.url));
                }
                if let Some(target) = &item.paste_into {
                    lines.push(format!("  copy the text, then open: {}", target.url));
                }
                if let Some(comment) = &item.first_comment {
                    lines.push(format!("  first comment: {comment}"));
                }
                match &item.drafting {
                    Some(Drafting::Social { task }) => lines.push(format!(
                        "  draft into the record: eps metadata social {task} --episode <episode> --into-record"
                    )),
                    Some(Drafting::Archive { archive }) => lines.push(format!(
                        "  draft into the record: eps metadata archive <episode> --archive {archive} --into-record"
                    )),
                    None => {}
                }
            }
        }
        if lines.is_empty() {
            return "No links: no recorded Video ID, recording links or publicity sections."
                .to_owned();
        }
        lines.join("\n")
    }
}

/// Every link for one episode. `draftable` is the platforms the workspace
/// has a drafting prompt for ([`publicity::draftable`]).
pub fn for_episode(
    config: &ChannelConfig,
    draftable: &[&Platform],
    report: &EpisodeReport,
) -> Result<EpisodeLinks> {
    let youtube = youtube(&report.fields);
    let watch = youtube
        .iter()
        .find(|link| link.kind == LinkKind::YoutubeWatch)
        .map(|link| link.url.clone());

    // Recording links are only useful before the episode is out.
    let recording = if matches!(report.stage.as_str(), "in-planning" | "in-progress") {
        recording(config)
    } else {
        Vec::new()
    };

    let destinations = config
        .archive
        .iter()
        .filter_map(|(name, target)| {
            link(
                LinkKind::Destination,
                format!("Archive: {}", humanise(name)),
                target.topic_url.as_deref()?,
            )
        })
        .collect();

    let document = Document::read(&report.metadata_path)?;
    let fallback = match (&watch, &report.fields.title) {
        (Some(url), Some(title)) => Some(format!("{title}\n\n{url}")),
        _ => None,
    };
    let archives = config
        .archive
        .iter()
        .map(|(name, target)| (name, skeleton::archive_heading(name), target))
        .collect::<Vec<_>>();
    let is_archive = |platform: &str| {
        archives
            .iter()
            .any(|(_, heading, _)| heading.eq_ignore_ascii_case(platform))
    };

    let platform_item = |section: SocialSection, in_record: bool| {
        let platform = publicity::platform_for_heading(&section.platform);
        let task = platform.map_or_else(
            || format!("{}-draft", section.platform.to_ascii_lowercase()),
            |platform| platform.task.to_owned(),
        );
        let counting = platform.map_or(Counting::Characters, |platform| platform.counting);
        let max_characters = config
            .metadata
            .as_ref()
            .and_then(|policy| policy.social.get(&task))
            .and_then(|limits| limits.max_characters);
        let drafting = platform
            .filter(|platform| {
                watch.is_some() && draftable.iter().any(|found| found.task == platform.task)
            })
            .map(|platform| Drafting::Social {
                task: platform.task,
            });
        let paste_into = paste_target(&section.platform);
        publicity_item(
            section,
            fallback.as_deref(),
            (counting, max_characters),
            (paste_into, drafting, in_record),
        )
    };
    let sections = document
        .social_sections()
        .into_iter()
        .filter(|section| !is_archive(&section.platform))
        .collect::<Vec<_>>();
    // Platforms the workspace drafts for are offered even when the record
    // predates them; drafting adds the section.
    let missing = draftable
        .iter()
        .filter(|platform| {
            !sections
                .iter()
                .any(|section| section.platform.eq_ignore_ascii_case(platform.heading))
        })
        .map(|platform| empty_section(platform.heading.to_owned()))
        .collect::<Vec<_>>();
    let mut publicity = sections
        .into_iter()
        .map(|section| platform_item(section, true))
        .chain(
            missing
                .into_iter()
                .map(|section| platform_item(section, false)),
        )
        .collect::<Vec<_>>();

    // Archive topics come from configuration, so they are offered even for a
    // record written before the archive existed.
    for (name, heading, target) in archives {
        let Some(topic) = target
            .topic_url
            .as_deref()
            .and_then(|url| link(LinkKind::Destination, "Copy and open topic".to_owned(), url))
        else {
            continue;
        };
        let (mut section, in_record) = match document.publicity_section(&heading) {
            Some(section) => (section, true),
            None => (empty_section(heading), false),
        };
        // New records name the topic where the post's URL will go.
        if section.post_url.as_deref() == Some(topic.url.as_str()) {
            section.post_url = None;
        }
        publicity.push(publicity_item(
            section,
            fallback.as_deref(),
            (Counting::Characters, None),
            (
                Some(topic),
                watch.is_some().then(|| Drafting::Archive {
                    archive: name.clone(),
                }),
                in_record,
            ),
        ));
    }

    Ok(EpisodeLinks {
        youtube,
        recording,
        destinations,
        publicity,
    })
}

/// Watch and Studio links from a recorded video ID. Nothing is guessed: an
/// absent or malformed ID produces no links.
pub fn youtube(fields: &EpisodeFields) -> Vec<Link> {
    let Some(id) = fields.video_id.as_deref().filter(|id| is_video_id(id)) else {
        return Vec::new();
    };
    vec![
        Link {
            kind: LinkKind::YoutubeWatch,
            label: "Watch on YouTube".to_owned(),
            url: format!("https://www.youtube.com/watch?v={id}"),
        },
        Link {
            kind: LinkKind::YoutubeStudio,
            label: "Edit in YouTube Studio".to_owned(),
            url: format!("https://studio.youtube.com/video/{id}/edit"),
        },
    ]
}

/// The channel's own YouTube page and Studio dashboard.
pub fn channel(config: &ChannelConfig) -> Vec<Link> {
    let Some(id) = config
        .youtube
        .as_ref()
        .map(|youtube| youtube.channel_id.as_str())
        .filter(|id| is_channel_id(id))
    else {
        return Vec::new();
    };
    vec![
        Link {
            kind: LinkKind::YoutubeChannel,
            label: "Channel on YouTube".to_owned(),
            url: format!("https://www.youtube.com/channel/{id}"),
        },
        Link {
            kind: LinkKind::YoutubeChannelStudio,
            label: "Channel in YouTube Studio".to_owned(),
            url: format!("https://studio.youtube.com/channel/{id}"),
        },
    ]
}

fn recording(config: &ChannelConfig) -> Vec<Link> {
    let mut links = Vec::new();
    for (tool, profile) in &config.recording {
        for (role, url) in [
            ("guest", &profile.guest_url),
            ("host", &profile.host_url),
            ("director", &profile.director_url),
        ] {
            if let Some(found) = url.as_deref().and_then(|url| {
                link(
                    LinkKind::Recording,
                    format!("{} {role}", humanise(tool)),
                    url,
                )
            }) {
                links.push(found);
            }
        }
    }
    links
}

fn link(kind: LinkKind, label: String, url: &str) -> Option<Link> {
    is_safe_url(url).then(|| Link {
        kind,
        label,
        url: url.to_owned(),
    })
}

fn empty_section(platform: String) -> SocialSection {
    SocialSection {
        platform,
        post_url: None,
        post_date: None,
        draft: None,
        first_comment: None,
    }
}

/// The draft, or the title and watch link when there is none, with the ways
/// to post it and its length as the platform counts it. Paste targets are
/// offered only when there is text to paste.
fn publicity_item(
    section: SocialSection,
    fallback: Option<&str>,
    (counting, max_characters): (Counting, Option<u32>),
    (paste_into, drafting, in_record): (Option<Link>, Option<Drafting>, bool),
) -> Publicity {
    let (text, text_source) = match (section.draft, fallback) {
        (Some(draft), _) => (Some(draft), Some("draft")),
        (None, Some(fallback)) => (Some(fallback.to_owned()), Some("title_and_link")),
        (None, None) => (None, None),
    };
    let compose = text
        .as_deref()
        .and_then(|text| compose_url(&section.platform, text))
        .map(|url| Link {
            kind: LinkKind::Compose,
            label: format!("Compose on {}", section.platform),
            url,
        });
    Publicity {
        in_record,
        characters: text.as_deref().map_or(0, |text| counting.length(text)),
        counting: counting.note(),
        post_url: section
            .post_url
            .as_deref()
            .and_then(|url| link(LinkKind::Post, format!("{} post", section.platform), url)),
        paste_into: paste_into.filter(|_| text.is_some()),
        platform: section.platform,
        text,
        text_source,
        max_characters,
        first_comment: section.first_comment,
        post_date: section.post_date,
        compose,
        drafting,
    }
}

/// The watch URL for the recorded video.
pub fn watch_url(fields: &EpisodeFields) -> Option<String> {
    let id = fields.video_id.as_deref().filter(|id| is_video_id(id))?;
    Some(format!("https://www.youtube.com/watch?v={id}"))
}

/// The short watch URL, as posts carry it.
pub fn short_watch_url(fields: &EpisodeFields) -> Option<String> {
    let id = fields.video_id.as_deref().filter(|id| is_video_id(id))?;
    Some(format!("https://youtu.be/{id}"))
}

/// The watch URL at a moment in the video, for transcript timestamps.
pub fn watch_at(fields: &EpisodeFields, seconds: u64) -> Option<String> {
    let id = fields.video_id.as_deref().filter(|id| is_video_id(id))?;
    Some(format!("https://www.youtube.com/watch?v={id}&t={seconds}s"))
}

/// Composer URLs for platforms that accept prefilled text. Platforms without
/// one (Mastodon needs an instance, LinkedIn documents no text parameter,
/// forums need a topic) get the text to copy instead.
fn compose_url(platform: &str, text: &str) -> Option<String> {
    let encoded = percent_encode(text);
    match platform.to_ascii_lowercase().as_str() {
        "bluesky" => Some(format!("https://bsky.app/intent/compose?text={encoded}")),
        "x" | "twitter" => Some(format!("https://x.com/intent/post?text={encoded}")),
        "threads" => Some(format!(
            "https://www.threads.net/intent/post?text={encoded}"
        )),
        _ => None,
    }
}

/// Where to paste a draft for a platform whose composer cannot be prefilled.
/// LinkedIn's `shareActive` opens its post box; if LinkedIn drops the
/// undocumented parameter, the link still lands on the feed.
fn paste_target(platform: &str) -> Option<Link> {
    match platform.to_ascii_lowercase().as_str() {
        "linkedin" => Some(Link {
            kind: LinkKind::Compose,
            label: "Copy and open LinkedIn".to_owned(),
            url: "https://www.linkedin.com/feed/?shareActive=true".to_owned(),
        }),
        _ => None,
    }
}

/// RFC 3986 percent-encoding of everything except unreserved characters.
fn percent_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// An `https` URL with a host, of bounded length, without whitespace or
/// control characters: the only kind handed to a browser or recorded as a
/// post.
pub fn is_safe_url(url: &str) -> bool {
    url.len() <= 2048
        && url
            .strip_prefix("https://")
            .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
        && !url
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

fn is_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn is_channel_id(id: &str) -> bool {
    id.len() == 24
        && id.starts_with("UC")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn humanise(key: &str) -> String {
    key.split(['_', '-'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut characters = word.chars();
            characters
                .next()
                .map(|first| first.to_uppercase().chain(characters).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_links_use_only_a_valid_recorded_video_id() {
        let mut fields = EpisodeFields::default();
        for id in [
            None,
            Some("[To be added]"),
            Some("javascript:alert(1)"),
            Some("../secrets"),
        ] {
            fields.video_id = id.map(str::to_owned);
            assert!(youtube(&fields).is_empty());
        }
        fields.video_id = Some("dQw4w9WgXcQ".into());
        let links = youtube(&fields);
        assert_eq!(links[0].url, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert_eq!(
            links[1].url,
            "https://studio.youtube.com/video/dQw4w9WgXcQ/edit"
        );
    }

    #[test]
    fn only_https_urls_reach_a_browser() {
        for url in [
            "javascript:alert(1)",
            "http://example.org",
            "https://",
            "https:///path",
            "https://example.org/a b",
            "https://example.org/\u{0007}",
        ] {
            assert!(!is_safe_url(url), "{url}");
        }
        assert!(is_safe_url("https://vdo.ninja/?room=example&push=guest"));
    }

    #[test]
    fn compose_text_is_fully_encoded() {
        assert_eq!(
            compose_url("Bluesky", "A & B #tag\nhttps://x.y/?a=1").unwrap(),
            "https://bsky.app/intent/compose?text=A%20%26%20B%20%23tag%0Ahttps%3A%2F%2Fx.y%2F%3Fa%3D1"
        );
        assert_eq!(compose_url("Mastodon", "text"), None);
        assert_eq!(compose_url("LinkedIn", "text"), None);
        assert_eq!(percent_encode("é"), "%C3%A9");
    }

    #[test]
    fn transcript_timestamps_link_into_the_video_only_with_a_valid_id() {
        let mut fields = EpisodeFields::default();
        assert_eq!(watch_at(&fields, 83), None);
        fields.video_id = Some("../secrets".into());
        assert_eq!(watch_at(&fields, 83), None);
        fields.video_id = Some("dQw4w9WgXcQ".into());
        assert_eq!(
            watch_at(&fields, 83).as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=83s")
        );
    }

    #[test]
    fn publicity_offers_a_composer_or_a_page_to_paste_into() {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("eps.toml");
        std::fs::write(
            &config_path,
            "[channel]\nid='fixture'\nname='Fixture'\ntimezone='Europe/London'\n\n[archive.forum]\ntopic_url='https://forum.invalid/t/archive/1'\n",
        )
        .unwrap();
        let base = "2026.11.23-fixture";
        let folder = temp.path().join("episodes/published").join(base);
        std::fs::create_dir_all(&folder).unwrap();
        let record = folder.join(format!("{base}.episode-data.md"));
        let social = "## Social Media & Publicity\n\n### Bluesky\n\n- **Post URL**: [To be added]\n\n### LinkedIn\n\n- **Post URL**: [To be added]\n\n#### Draft\n\n```text\nA LinkedIn draft.\n```\n\n### Forum Archive\n\n- **Archive post URL**: https://forum.invalid/t/archive/1\n- **Posted**: 2026-11-24T10:00:00Z\n";
        std::fs::write(
            &record,
            format!("- **Title**: Fixture\n- **Video ID**: dQw4w9WgXcQ\n\n{social}"),
        )
        .unwrap();
        let config = crate::channel::load(&config_path).unwrap();
        let links = for_episode(&config, &[], &crate::episode::inspect(&folder).unwrap()).unwrap();

        let [bluesky, linkedin, archive] = links.publicity.as_slice() else {
            panic!("expected three destinations, got {:?}", links.publicity);
        };
        assert!(
            bluesky
                .compose
                .as_ref()
                .unwrap()
                .url
                .starts_with("https://bsky.app/intent/compose?text=Fixture")
        );
        assert!(bluesky.paste_into.is_none());
        assert_eq!(linkedin.text.as_deref(), Some("A LinkedIn draft."));
        assert!(linkedin.compose.is_none());
        assert_eq!(
            linkedin.paste_into.as_ref().unwrap().url,
            "https://www.linkedin.com/feed/?shareActive=true"
        );
        assert_eq!(archive.platform, "Forum Archive");
        assert_eq!(archive.text_source, Some("title_and_link"));
        assert_eq!(archive.post_date.as_deref(), Some("2026-11-24T10:00:00Z"));
        // The topic named where the post's URL goes is not the post.
        assert!(archive.post_url.is_none());
        assert!(
            matches!(&archive.drafting, Some(Drafting::Archive { archive }) if archive == "forum")
        );
        assert!(archive.compose.is_none());
        assert_eq!(
            archive.paste_into.as_ref().unwrap().url,
            "https://forum.invalid/t/archive/1"
        );
        assert!(
            links
                .as_text()
                .contains("copy the text, then open: https://forum.invalid/t/archive/1")
        );

        // An archive draft is used, and the section is not listed twice.
        std::fs::write(
            &record,
            format!(
                "- **Title**: Fixture\n\n{social}\n#### Draft\n\n```text\nArchive entry.\n```\n"
            ),
        )
        .unwrap();
        let links = for_episode(&config, &[], &crate::episode::inspect(&folder).unwrap()).unwrap();
        let archive = links
            .publicity
            .iter()
            .filter(|item| item.platform == "Forum Archive")
            .collect::<Vec<_>>();
        assert_eq!(archive.len(), 1);
        assert_eq!(archive[0].text.as_deref(), Some("Archive entry."));
        // Without a video ID or draft there is nothing to post, so no links,
        // and nothing to draft, since every post links to the video.
        let bluesky = &links.publicity[0];
        assert_eq!(
            (bluesky.text.as_deref(), bluesky.compose.is_none()),
            (None, true)
        );
        assert!(links.publicity.iter().all(|item| item.drafting.is_none()));
    }

    #[test]
    fn platforms_the_workspace_drafts_for_are_offered_even_when_the_record_lacks_them() {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("eps.toml");
        std::fs::write(
            &config_path,
            "[channel]\nid='fixture'\nname='Fixture'\ntimezone='Europe/London'\n",
        )
        .unwrap();
        std::fs::create_dir_all(temp.path().join("prompts")).unwrap();
        for task in ["x-draft", "linkedin-draft"] {
            std::fs::write(temp.path().join(format!("prompts/{task}.md")), "Prompt").unwrap();
        }
        let base = "2026.11.23-fixture";
        let folder = temp.path().join("episodes/published").join(base);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join(format!("{base}.episode-data.md")),
            "- **Title**: Fixture\n- **Video ID**: dQw4w9WgXcQ\n\n## Social Media & Publicity\n\n### LinkedIn\n\n#### Draft\n\n```text\nA post.\n```\n\n#### First Comment Draft\n\n```text\nhttps://youtu.be/dQw4w9WgXcQ\n```\n\n### Mastodon\n\n- **Post URL**: [To be added]\n",
        )
        .unwrap();
        let config = crate::channel::load(&config_path).unwrap();
        let draftable = publicity::draftable(temp.path());
        let links = for_episode(
            &config,
            &draftable,
            &crate::episode::inspect(&folder).unwrap(),
        )
        .unwrap();

        let [linkedin, mastodon, x] = links.publicity.as_slice() else {
            panic!("expected three destinations, got {:?}", links.publicity);
        };
        assert!(linkedin.in_record);
        assert!(matches!(
            linkedin.drafting,
            Some(Drafting::Social {
                task: "linkedin-draft"
            })
        ));
        assert_eq!(
            linkedin.first_comment.as_deref(),
            Some("https://youtu.be/dQw4w9WgXcQ")
        );
        // No Mastodon prompt, so eps cannot draft it.
        assert!(mastodon.in_record && mastodon.drafting.is_none());
        assert_eq!(x.platform, "X");
        assert!(!x.in_record);
        assert!(matches!(
            x.drafting,
            Some(Drafting::Social { task: "x-draft" })
        ));
        assert_eq!(x.text_source, Some("title_and_link"));
        assert!(
            x.compose
                .as_ref()
                .unwrap()
                .url
                .starts_with("https://x.com/intent/post?text=Fixture")
        );
        assert_eq!(x.counting, Some("as X counts them, with each link as 23"));
        let text = links.as_text();
        assert!(text.contains("- X: not posted; 32 characters as X counts them, with each link as 23; not in the record yet"), "{text}");
        assert!(
            text.contains("eps metadata social x-draft --episode <episode> --into-record"),
            "{text}"
        );
        assert!(
            text.contains("first comment: https://youtu.be/dQw4w9WgXcQ"),
            "{text}"
        );
    }

    #[test]
    fn each_draft_is_measured_against_its_own_task_limit_as_its_platform_counts() {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("eps.toml");
        std::fs::write(
            &config_path,
            "[channel]\nid='fixture'\nname='Fixture'\ntimezone='Europe/London'\n\n[metadata.social.x-draft]\nmax_characters=280\n\n[metadata.social.instagram-caption]\nmax_characters=2200\n",
        )
        .unwrap();
        let base = "2026.11.23-fixture";
        let folder = temp.path().join("episodes/published").join(base);
        std::fs::create_dir_all(&folder).unwrap();
        let link = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        std::fs::write(
            folder.join(format!("{base}.episode-data.md")),
            format!(
                "- **Title**: Fixture\n\n## Social Media & Publicity\n\n### X\n\n- **Post URL**: [To be added]\n\n#### Draft\n\n```text\nA post.\n\n{link}\n```\n\n### Instagram\n\n#### Draft\n\n```text\nA caption.\n```\n"
            ),
        )
        .unwrap();
        let config = crate::channel::load(&config_path).unwrap();
        let links = for_episode(&config, &[], &crate::episode::inspect(&folder).unwrap()).unwrap();
        let [x, instagram] = links.publicity.as_slice() else {
            panic!("expected two destinations, got {:?}", links.publicity);
        };
        assert_eq!((x.characters, x.max_characters), (7 + 2 + 23, Some(280)));
        assert_eq!(
            (instagram.characters, instagram.max_characters),
            (10, Some(2200))
        );
    }

    #[test]
    fn configuration_keys_read_as_labels() {
        assert_eq!(humanise("vdo_ninja"), "Vdo Ninja");
        assert_eq!(humanise("forum"), "Forum");
    }
}
