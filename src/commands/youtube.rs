// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! YouTube commands.
//!
//! Every remote write is behind `--apply`. Without it the command reports the
//! plan and stops, so the default of any command in this family is to change
//! nothing.

use crate::channel;
use crate::document::utc_now;
use crate::output::{self, OutputFormat};
use crate::youtube::{Destination, api::YouTubeApi, auth, publish};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::path::Path;

fn connect(config_path: &Path) -> Result<YouTubeApi> {
    let config = channel::load(config_path)?;
    let workspace = channel::workspace_root(config_path)?;
    let (client_secret, token) = auth::credential_paths(&config, &workspace)?;
    YouTubeApi::connect(&client_secret, &token)
}

/// Show what an upload would do, without contacting the destination.
pub fn plan_upload(
    config_path: &Path,
    episode: &Path,
    playlists: &[String],
    privacy: Option<&str>,
    format: OutputFormat,
) -> Result<()> {
    let config = channel::load(config_path)?;
    let plan = publish::plan(episode, &config, playlists, privacy)?;
    output::write(format, &plan, &plan.as_text())
}

/// Upload an episode and record what the destination confirms.
pub fn upload(
    config_path: &Path,
    episode: &Path,
    playlists: &[String],
    privacy: Option<&str>,
    apply: bool,
    format: OutputFormat,
) -> Result<()> {
    let config = channel::load(config_path)?;
    let plan = publish::plan(episode, &config, playlists, privacy)?;

    if !apply {
        let text = format!(
            "{}\n\nThis is a plan. Pass --apply to upload.",
            plan.as_text()
        );
        return output::write(format, &plan, &text);
    }
    if !plan.blockers.is_empty() {
        bail!(
            "this episode is not ready to upload: {}",
            plan.blockers.join("; ")
        );
    }

    eprintln!("Uploading {} ...", plan.request.file.display());
    let destination = connect(config_path)?;
    let outcome = publish::apply(
        &destination,
        &plan,
        &utc_now(),
        &publish::Confirmation::default(),
    )?;
    let complete = outcome.is_complete();
    output::write(format, &outcome, &outcome.as_text())?;
    if !complete {
        bail!("some steps failed; the video ID is recorded, so they can be retried");
    }
    Ok(())
}

/// Compare the episode record against the destination.
pub fn verify(config_path: &Path, episode: &Path, format: OutputFormat) -> Result<()> {
    let config = channel::load(config_path)?;
    let destination = connect(config_path)?;
    let report = publish::verify(&destination, episode, &config)?;
    let clean = report.issues.is_empty();
    output::write(format, &report, &report.as_text())?;
    if !clean {
        bail!("verification found differences between the record and the destination");
    }
    Ok(())
}

/// Repair one post-upload component and record only the destination's answer.
pub fn repair(
    config_path: &Path,
    episode: &Path,
    kind: publish::RepairKind,
    apply: bool,
    format: OutputFormat,
) -> Result<()> {
    let config = channel::load(config_path)?;
    let plan = publish::plan_repair(episode, &config, kind)?;
    if !apply {
        let text = format!(
            "{}\n\nThis is a plan. Pass --apply to change YouTube.",
            plan.as_text()
        );
        return output::write(format, &plan, &text);
    }

    let destination = connect(config_path)?;
    let outcome = publish::apply_repair(
        &destination,
        &plan,
        &utc_now(),
        &publish::Confirmation::default(),
    )?;
    let failed = !outcome.failed.is_empty();
    output::write(format, &outcome, &outcome.as_text())?;
    if failed {
        bail!("the repair failed");
    }
    Ok(())
}

/// Compare the local formatted description with YouTube and optionally repair it.
pub fn repair_description(
    config_path: &Path,
    episode: &Path,
    apply: bool,
    format: OutputFormat,
) -> Result<()> {
    let destination = connect(config_path)?;
    let plan = publish::plan_description_repair(&destination, episode)?;
    if !apply {
        let text = format!(
            "{}\n\nThis is a plan. Pass --apply to change YouTube.",
            plan.as_text()
        );
        return output::write(format, &plan, &text);
    }
    let outcome = publish::apply_description_repair(
        &destination,
        &plan,
        &utc_now(),
        &publish::Confirmation::default(),
    )?;
    let failed = !outcome.failed.is_empty();
    output::write(format, &outcome, &outcome.as_text())?;
    if failed {
        bail!("the description repair failed");
    }
    Ok(())
}

#[derive(Serialize)]
struct PrivacyChange {
    video_id: String,
    from: Option<String>,
    to: String,
    applied: bool,
}

/// Make a video public. Deliberately separate from upload.
pub fn publish_video(
    config_path: &Path,
    episode: &Path,
    privacy: &str,
    apply: bool,
    format: OutputFormat,
) -> Result<()> {
    crate::youtube::api::validate_privacy(privacy)?;
    let report = crate::episode::inspect(episode)?;
    let video_id = report
        .fields
        .video_id
        .clone()
        .context("this episode has no recorded video ID")?;

    if !apply {
        let change = PrivacyChange {
            video_id: video_id.clone(),
            from: report.fields.privacy_status.clone(),
            to: privacy.to_owned(),
            applied: false,
        };
        let text = format!(
            "Would set {video_id} to {privacy}\n\nThis is a plan. Pass --apply to change it."
        );
        return output::write(format, &change, &text);
    }

    let destination = connect(config_path)?;
    destination.set_privacy(&video_id, privacy)?;

    // Read the value back rather than assuming the call did what was asked.
    let confirmed = destination
        .video(&video_id)?
        .and_then(|state| state.privacy_status)
        .unwrap_or_default();
    if confirmed != privacy {
        bail!("asked for {privacy} but the destination reports '{confirmed}'");
    }

    let (_, metadata_path, _) = crate::episode::locate(episode)?;
    let mut document = crate::document::Document::read(&metadata_path)?;
    if document
        .set_field("Privacy Status", None, &confirmed, true)
        .is_ok_and(|change| change.is_some())
    {
        document.write()?;
    }

    let change = PrivacyChange {
        video_id,
        from: report.fields.privacy_status,
        to: confirmed,
        applied: true,
    };
    let text = format!("Set {} to {}", change.video_id, change.to);
    output::write(format, &change, &text)
}
