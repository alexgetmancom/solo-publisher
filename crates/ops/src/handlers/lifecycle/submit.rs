//! A reviewed file becomes a scheduled draft in one write transaction. The
//! preview needs only its digest, so a change of copy never uploads the file.

use std::path::Path;

use db::rusqlite::{OptionalExtension, params};
use delivery::site_media_storage::sha256_file;
use domain::channels::channel_for_video;
use domain::publishing::video_metadata_limits::assert_video_metadata;
use domain::publishing::video_types::VideoTarget;
use domain::repositories::immediate_transaction;
use domain::studio::access::primary_studio_actor_id;
use domain::studio::services::channels::ChannelStatus;
use domain::studio::services::media::{ImportedMediaFile, MediaSource};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{fields, locale};
use crate::context::{Fut, Input, OpError, OpResult, OperationContext};

type Destination = (VideoTarget, Map<String, Value>);

fn destinations(input: &Input) -> Result<Vec<Destination>, OpError> {
    let mut selected = Vec::new();
    if let Some(caption) = input.opt_str("instagram_caption") {
        selected.push((
            VideoTarget::InstagramReels,
            fields(json!({"caption":caption,"share_to_feed":true})),
        ));
    }
    if let Some(caption) = input.opt_str("tiktok_caption") {
        selected.push((VideoTarget::TikTok, fields(json!({"caption":caption}))));
    }
    if let Some(title) = input.opt_str("youtube_title") {
        let description = input.str("youtube_description");
        selected.push((
            VideoTarget::YoutubeShorts,
            fields(json!({"title":title,"description":description,"tags":[]})),
        ));
    } else if input.opt_str("youtube_description").is_some() {
        return Err(OpError::failed("a YouTube description needs a title"));
    }
    if selected.is_empty() {
        return Err(OpError::failed(
            "provide a caption or title for at least one video platform",
        ));
    }
    for (target, metadata) in &selected {
        assert_video_metadata(*target, metadata)?;
    }
    Ok(selected)
}

pub fn video_submit<'a>(context: &'a OperationContext<'a>, input: &'a Input) -> Fut<'a, OpResult> {
    Box::pin(async move {
        let config = context.config()?;
        let actor = primary_studio_actor_id(&config)
            .filter(|id| *id != 0)
            .ok_or_else(|| OpError::failed("video-submit needs a configured Studio actor"))?;
        let sqlite = context.sqlite()?;
        let services = context.services(&config)?;
        let language = input.str("locale");
        let hash = input.str("sha256");
        let selected = destinations(input)?;
        let preview = || -> OpResult {
            let channels = services.channels.report(true)?;
            let mut targets = Vec::new();
            let mut identity = Sha256::new();
            identity.update(config.public_base_url.as_bytes());
            identity.update(actor.to_le_bytes());
            for (target, metadata) in &selected {
                let connection = channel_for_video(sqlite, *target, language)?
                    .ok_or_else(|| OpError::failed(format!("no channel for {}/{language}", target.as_str())))?;
                let channel = channels
                    .iter()
                    .find(|row| row.id == connection.connection.id)
                    .filter(|row| row.publishable && row.status == ChannelStatus::Ready && !row.credential.blocked)
                    .ok_or_else(|| OpError::failed(format!("channel not ready: {}/{language}", target.as_str())))?;
                let previous = sqlite
                    .query_row(
                        "SELECT v.id FROM video_drafts v
                     JOIN studio_media_assets a ON a.id=v.studio_media_asset_id
                     JOIN video_targets t ON t.video_draft_id=v.id
                     WHERE a.sha256=? AND v.locale=? AND t.target=?
                       AND (v.status!='cancelled' OR t.status='published') LIMIT 1",
                        params![hash, language, target.as_str()],
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()?;
                if let Some(id) = previous {
                    return Err(OpError::failed(format!(
                        "{} already assigned to video:{id}",
                        target.as_str()
                    )));
                }
                let mut row = json!({"target":target,"channel":channel.id,"provider":channel.provider,
                    "account":channel.provider_account_id,"label":channel.label,"metadata":metadata});
                if *target == VideoTarget::YoutubeShorts {
                    row["signature"] = json!(services.settings.youtube_signature()?);
                    // The native YouTube connection has no provider account id.
                    // Bind the approval to the grant without exporting it.
                    let grant = if language == "en" {
                        &config.youtube_en_refresh_token
                    } else {
                        &config.youtube_ru_refresh_token
                    };
                    identity.update(grant.as_deref().unwrap_or_default().as_bytes());
                }
                if *target == VideoTarget::InstagramReels && channel.provider == "native" {
                    let user = if language == "en" {
                        &config.instagram_en_user_id
                    } else {
                        &config.instagram_ru_user_id
                    };
                    if user != &channel.provider_account_id {
                        return Err(OpError::failed("Instagram account differs from its channel"));
                    }
                }
                targets.push(row);
            }
            context.studio(&config)?.publishing.validate_video_channels(
                &config,
                language,
                selected.iter().map(|(target, _)| target.as_str()),
            )?;
            let mut result = json!({"sha256":hash,"locale":language,"targets":targets,"applied":false});
            identity.update(serde_json::to_vec(&result)?);
            result["review"] = json!(format!("{:x}", identity.finalize()));
            Ok(result)
        };
        let mut result = preview()?;
        if !input.bool("apply") {
            return Ok(result);
        }
        if input.opt_str("review") != result["review"].as_str() {
            return Err(OpError::failed(
                "missing or stale review; preview again before applying",
            ));
        }
        let consent = input.bool("tiktok_public_consent");
        if selected.iter().any(|(target, _)| *target == VideoTarget::TikTok) && !consent {
            return Err(OpError::failed("TikTok requires explicit public posting consent"));
        }
        let file = input
            .opt_str("file")
            .ok_or_else(|| OpError::failed("apply requires the reviewed MP4 file"))?;
        let path = context.cwd.join(file);
        if sha256_file(&path).await? != hash {
            return Err(OpError::failed("MP4 differs from the reviewed file"));
        }
        let asset = services.media.import_file(
            actor,
            &ImportedMediaFile {
                filename: path.file_name().and_then(|name| name.to_str()).unwrap_or("video.mp4"),
                content_type: "video/mp4",
                local_path: &path,
                byte_size: None,
                source: MediaSource::OpsUpload,
            },
        )?;
        if asset.asset.sha256 != hash || sha256_file(Path::new(&asset.asset.local_path)).await? != hash {
            return Err(OpError::failed("stored MP4 differs from the reviewed file"));
        }
        let checked = services.videos.check_upload(actor, asset.id).await?;
        let draft = immediate_transaction(sqlite, || {
            if preview()? != result {
                return Err(domain::Error::message("video review changed during upload"));
            }
            services
                .videos
                .publish_upload(checked, locale(language), &selected, consent)
        })?;
        result["draft_id"] = json!(draft);
        result["applied"] = json!(true);
        result["queued"] = json!(true);
        Ok(result)
    })
}
