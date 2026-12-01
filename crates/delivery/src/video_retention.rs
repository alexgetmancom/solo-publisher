//! Reclaims video source files whose drafts
//! are final and past their retention window. Runs at the tail of every video
//! cycle; it touches no jobs, locks or targets.

use db::rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};
use domain::{repositories::StudioSettingsStore, studio::services::media::MediaSource};
use foundation::config::Config;
use foundation::json::json_record_array;
use foundation::time::iso_at;

use crate::story_derivatives::story_variant_paths;
use crate::{Delivery, Result};

const FINAL_STATUSES: [&str; 3] = ["published", "partial", "cancelled"];
const FAMILY_UPLOAD_RETENTION_MS: i64 = 7 * 24 * 60 * 60_000;

/// A draft the sweep decided on, with the values its claim is fenced by.
struct Candidate {
    id: i64,
    status: String,
    retention_until: Option<String>,
    studio_media_asset_id: Option<i64>,
}

/// `pruneExpiredVideos`.
pub fn prune_expired_videos(delivery: &Delivery<'_>) -> Result<()> {
    let sqlite = delivery.sqlite();
    let now = delivery.now();
    let retention_hours = StudioSettingsStore::new(sqlite).profile()?.video_retention_hours;
    let legacy_draft_expires_at = iso_at(delivery.now_ms() - retention_hours * 60 * 60_000);
    // The source is reclaimed exactly once (`source_pruned_at`): the deadline
    // is recomputed on every target change, so it cannot record that. The two
    // legacy branches pick up drafts from before assets had a retention
    // policy, once they have been final for a full window.
    let rows: Vec<Candidate> = sqlite
        .prepare(
            r#"select "id", "status", "retention_until", "studio_media_asset_id" from "video_drafts" where ("video_drafts"."source_pruned_at" is null and (("video_drafts"."retention_until" <= ? and ("video_drafts"."status" = 'published' or "video_drafts"."status" = 'partial' or "video_drafts"."status" = 'cancelled' or "video_drafts"."status" = 'editing')) or ("video_drafts"."retention_until" is null and "video_drafts"."status" in ('published', 'partial', 'cancelled') and "video_drafts"."updated_at" <= ?) or ("video_drafts"."status" = 'editing' and "video_drafts"."retention_until" is null and "video_drafts"."created_at" <= ?)))"#,
        )?
        .query_map(params![now, legacy_draft_expires_at, legacy_draft_expires_at], |row| {
            Ok(Candidate {
                id: row.get(0)?,
                status: row.get(1)?,
                retention_until: row.get(2)?,
                studio_media_asset_id: row.get(3)?,
            })
        })?
        .collect::<db::rusqlite::Result<_>>()?;
    for row in rows {
        // Claim the draft before touching the file. The decision above is a
        // snapshot, and a retry or reschedule in that window puts the draft
        // back to work; the claim carries the status and the deadline it was
        // decided on, so a draft that moved is skipped and re-decided next sweep.
        let claimed = sqlite
            .query_row(
                r#"update "video_drafts" set "status" = ?, "retention_until" = null, "source_pruned_at" = ?, "updated_at" = ? where ("video_drafts"."id" = ? and "video_drafts"."source_pruned_at" is null and "video_drafts"."status" = ? and "video_drafts"."retention_until" is ?) returning "id""#,
                params![
                    if row.status == "editing" { "cancelled" } else { row.status.as_str() },
                    now,
                    now,
                    row.id,
                    row.status,
                    row.retention_until
                ],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        if claimed.is_none() {
            continue;
        }
        if let Some(asset_id) = row.studio_media_asset_id {
            prune_studio_asset_source(delivery.config(), sqlite, asset_id, &now)?;
        }
    }
    prune_abandoned_family_uploads(delivery.config(), sqlite, delivery.now_ms())
}

fn prune_abandoned_family_uploads(config: &Config, sqlite: &Connection, now_ms: i64) -> Result<()> {
    let cutoff_ms = now_ms - FAMILY_UPLOAD_RETENTION_MS;
    let cutoff = iso_at(cutoff_ms);
    let source = MediaSource::FamilyUpload.as_str();
    let candidates: Vec<(i64, String)> = sqlite
        .prepare(
            r#"select id, local_path from studio_media_assets
                where source = ?1 and created_at <= ?2
                and not exists (select 1 from video_drafts where studio_media_asset_id = studio_media_assets.id)"#,
        )?
        .query_map(params![source, cutoff], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<db::rusqlite::Result<_>>()?;

    for (id, path) in candidates {
        if !is_managed_video_source(config, &path) {
            continue;
        }
        let transaction = Transaction::new_unchecked(sqlite, TransactionBehavior::Immediate)?;
        if post_draft_references_upload(&transaction, id, Some(&path))? || source_recently_reused(&path, cutoff_ms)? {
            continue;
        }
        let removed = transaction.execute(
            r#"delete from studio_media_assets where id = ?1 and source = ?2 and created_at <= ?3
                and not exists (select 1 from video_drafts where studio_media_asset_id = ?1)"#,
            params![id, source, cutoff],
        )?;
        if removed != 0 {
            remove_forced(&path)?;
        }
        transaction.commit()?;
    }
    Ok(())
}

fn source_recently_reused(path: &str, cutoff_ms: i64) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(info) if info.is_file() => {
            let modified_ms = info
                .modified()
                .and_then(|time| {
                    time.duration_since(std::time::UNIX_EPOCH)
                        .map_err(std::io::Error::other)
                })
                .map_err(|error| domain::Error::message(error.to_string()))?
                .as_millis();
            Ok(modified_ms > cutoff_ms.max(0) as u128)
        }
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(domain::Error::message(error.to_string())),
    }
}

/// `pruneStudioAssetSource`: the original upload is disposable once every
/// draft using it is final and no post draft attaches it; the asset's row
/// stays for published history and analytics.
fn prune_studio_asset_source(config: &Config, sqlite: &Connection, asset_id: i64, now: &str) -> Result<()> {
    let drafts: Vec<(String, Option<String>)> = sqlite
        .prepare(r#"select "status", "retention_until" from "video_drafts" where "video_drafts"."studio_media_asset_id" = ?"#)?
        .query_map([asset_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<db::rusqlite::Result<_>>()?;
    let all_final = drafts.iter().all(|(status, retention_until)| {
        FINAL_STATUSES.contains(&status.as_str()) && retention_until.as_deref().is_none_or(|until| until <= now)
    });
    if drafts.is_empty() || !all_final {
        return Ok(());
    }
    // Never remove a shared source merely because the video side became final.
    if post_draft_references_asset(sqlite, asset_id)? {
        return Ok(());
    }
    let asset: Option<(String, String)> = sqlite
        .query_row(
            r#"select "local_path", "kind" from "studio_media_assets" where "studio_media_assets"."id" = ?"#,
            [asset_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((local_path, kind)) = asset else {
        return Ok(());
    };
    if !is_managed_video_source(config, &local_path) {
        return Ok(());
    }
    remove_forced(&local_path)?;
    // A Story variant is named after its source's content hash and nothing
    // will look for it again once the source is gone: kept for exactly as
    // long as the source.
    for variant in story_variant_paths(config, &local_path, kind == "video").files() {
        remove_forced(variant)?;
    }
    Ok(())
}

/// `fs.rmSync(path, { force: true })`: a file already gone is not an error.
fn remove_forced(path: impl AsRef<std::path::Path>) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(domain::Error::message(error.to_string())),
        _ => Ok(()),
    }
}

/// `postDraftReferencesAsset`: post attachments are durable JSON, not a
/// foreign key, so the only way to know an asset is unreferenced is to read
/// every draft's media.
pub fn post_draft_references_asset(sqlite: &Connection, asset_id: i64) -> Result<bool> {
    post_draft_references_upload(sqlite, asset_id, None)
}

fn post_draft_references_upload(sqlite: &Connection, asset_id: i64, path: Option<&str>) -> Result<bool> {
    let media: Vec<Option<String>> = sqlite
        .prepare(r#"select "media_json" from "post_locales""#)?
        .query_map([], |row| row.get(0))?
        .collect::<db::rusqlite::Result<_>>()?;
    Ok(media.iter().any(|media| {
        json_record_array(media.as_deref()).iter().any(|item| {
            content::message::media_asset_id(item) == Some(asset_id)
                || path.is_some_and(|path| {
                    ["localPath", "local_path"]
                        .into_iter()
                        .any(|key| item.get(key).and_then(serde_json::Value::as_str) == Some(path))
                })
        })
    }))
}

/// `isManagedVideoSource`: only files under the Studio media directory are
/// the sweep's to delete.
fn is_managed_video_source(config: &Config, source: &str) -> bool {
    let resolved = public_site::paths::resolve("", source);
    let directory = public_site::paths::resolve("", &config.studio_media_dir.to_string_lossy());
    resolved.starts_with(&format!("{directory}/"))
}
