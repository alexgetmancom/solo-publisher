//! What Delivery owns that the Studio reaches without the delivery workers:
//! the video completion notice. The publish and video workers themselves are
//! not here.

use db::rusqlite::{Connection, OptionalExtension};
use foundation::time::parse_iso_instant;
use serde_json::{Value, json};

use crate::Result;
use crate::application::ports::{Clock, DomainEventInput, Severity};
use crate::application::publication_ref::{PublicationRefKind, publication_ref};
use crate::publishing::boundaries::VideoCompletion;
use crate::publishing::state::is_video_target_final;
use crate::repositories::record_event;

/// How long the provider gets to confirm before the operator hears about it
/// (`PROVIDER_CONFIRMATION_GRACE_MS`).
pub const PROVIDER_CONFIRMATION_GRACE_MS: i64 = 15 * 60 * 1000;

/// Journals a video outcome after the provider's grace period, then journals
/// any change so Telegram can update the same completion message.
#[derive(Clone, Copy)]
pub struct VideoCompletionNotice<C> {
    clock: C,
}

impl<C: Clock> VideoCompletionNotice<C> {
    pub fn new(clock: C) -> Self {
        Self { clock }
    }
}

impl<C: Clock> VideoCompletion for VideoCompletionNotice<C> {
    fn record_if_final(&self, sqlite: &Connection, video_draft_id: i64) -> Result<()> {
        let targets = sqlite
            .prepare(
                r#"select "status", "provider_post_id", "updated_at", "delivery_provider" from "video_targets" where "video_draft_id" = ?"#,
            )?
            .query_map([video_draft_id], |row| {
                Ok(CompletionTarget {
                    status: row.get(0)?,
                    provider_post_id: row.get(1)?,
                    updated_at: row.get(2)?,
                    provider: row.get(3)?,
                })
            })?
            .collect::<db::rusqlite::Result<Vec<_>>>()?;
        if targets.is_empty() || !targets.iter().all(|target| is_video_target_final(&target.status)) {
            return Ok(());
        }
        // A target the provider still owes an answer for is in flight; bounded,
        // because a provider that never answers must not turn into silence.
        let now = self.clock.now().as_millisecond();
        let awaiting_provider = targets.iter().any(|target| {
            target.status == "verification_required"
                && target.provider_post_id.as_deref().is_some_and(|id| !id.is_empty())
                // `now - new Date(updatedAt)`: an unreadable instant is NaN, and NaN < grace is false.
                && parse_iso_instant(&target.updated_at)
                    .is_ok_and(|updated| now - updated.as_millisecond() < PROVIDER_CONFIRMATION_GRACE_MS)
        });
        if awaiting_provider {
            return Ok(());
        }
        let count = |wanted: &str| targets.iter().filter(|target| target.status == wanted).count();
        let (failed, awaiting, published) = (count("failed"), count("verification_required"), count("published"));
        let message = if failed > 0 {
            format!("Video #{video_draft_id} completed with {failed} failed target(s)")
        } else if awaiting > 0 {
            format!("Video #{video_draft_id} completed with {awaiting} unconfirmed target(s)")
        } else {
            format!("Video #{video_draft_id} published successfully")
        };
        let Value::Object(details) = json!({
            "videoDraftId": video_draft_id,
            "total": targets.len(),
            "failed": failed,
            "awaiting": awaiting,
            "published": published,
        }) else {
            unreachable!("built as an object")
        };
        let reference = publication_ref(PublicationRefKind::Video, video_draft_id);
        let provider_video = targets.iter().any(|target| target.provider == "zernio");
        if provider_video {
            let previous: Option<String> = sqlite
                .query_row(
                    r#"select "details_json" from "publication_events" where "publication_key" = ? and "target" is null and "event_type" = 'delivery.video.completed' order by "created_at" desc, "id" desc limit 1"#,
                    [&reference],
                    |row| row.get(0),
                )
                .optional()?;
            if previous
                .as_deref()
                .and_then(|value| serde_json::from_str(value).ok())
                .as_ref()
                == Some(&details)
            {
                return Ok(());
            }
        }
        record_event(
            sqlite,
            &self.clock,
            &DomainEventInput {
                publication_ref: Some(reference),
                event_type: "delivery.video.completed".into(),
                severity: if failed > 0 || awaiting > 0 {
                    Severity::Warn
                } else {
                    Severity::Info
                },
                target: None,
                message,
                details: Some(details),
                cooldown_seconds: (!provider_video).then_some(60 * 60),
            },
        )?;
        Ok(())
    }
}

struct CompletionTarget {
    status: String,
    provider_post_id: Option<String>,
    updated_at: String,
    provider: String,
}
