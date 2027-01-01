//! The final Telegram preview is a receipt, not a second draft. A tap
//! consumes it in the transaction that creates the publication and jobs.
use content::Locale;
use content::draft_content::draft_locale_content;
use content::site::Edits;
use db::rusqlite::params;
use foundation::errors::StudioError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::Publishing;
use super::chain_plan::draft_content;
use super::publication_plan::effective_publication_targets;
use crate::Result;
use crate::application::ports::{ClearConversationSession, ConversationSessionKind, DraftRecord};
use crate::repositories::{ConversationSessionStore, StudioSettingsStore};
use crate::targets::{TargetMap, is_site_target};

pub const PREVIEW_STEP: &str = "confirm_publish";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostPreviewReceipt {
    pub stamp: String,
    pub site: Edits,
}

#[derive(Debug)]
pub struct ConfirmationSource {
    pub stamp: String,
    pub targets: TargetMap,
    pub edit_ru: bool,
    pub edit_en: bool,
}

impl ConfirmationSource {
    pub fn can_omit_site(&self) -> bool {
        self.targets.enabled().any(is_site_target) && self.targets.enabled().any(|id| !is_site_target(id))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ConfirmPost {
    pub actor_id: i64,
    pub revision: i64,
    pub without_site: bool,
}

/// Where the site editions a plan publishes were approved.
pub(crate) enum Confirmation<'a> {
    /// On the preview card, which keeps them in its conversation session.
    Tap(ConfirmPost),
    /// Outside the bot, together with the post itself.
    Reviewed(&'a Edits),
}

fn stale() -> StudioError {
    StudioError::new("action.session-stale")
}

impl Publishing<'_> {
    pub(crate) fn confirmation_source(&self, draft: &DraftRecord) -> Result<ConfirmationSource> {
        // A scheduled post has its own time and cancellation controls. An
        // old Publish tap must not turn it back into an immediate send.
        if !matches!(draft.status.as_str(), "draft" | "needs_review") {
            return Err(stale().into());
        }
        let effective = self.effective_draft(draft)?;
        let content = draft_content(draft);
        let counts = [Locale::Ru, Locale::En].map(|locale| draft_locale_content(&content, locale).media.len());
        let cards = self
            .boundaries
            .story_cards
            .ready_media(self.sqlite, draft.id)?
            .is_some();
        let targets = effective_publication_targets(
            &TargetMap::parse(Some(&effective.targets_json)),
            None,
            counts,
            cards,
            draft.story_publish_mode.as_deref(),
        );
        let enabled = StudioSettingsStore::new(self.sqlite).profile()?.site_enabled != 0;
        let editable = |locale: &str| -> Result<bool> {
            if !enabled || !targets.get(&format!("site_{locale}")) {
                return Ok(false);
            }
            Ok(self.sqlite.query_row(
                "SELECT EXISTS(SELECT 1 FROM post_locales
                 WHERE draft_id = ? AND locale = ? AND seo_title IS NULL
                   AND length(trim(coalesce(approved_text,source_text))) BETWEEN 10 AND 16000)",
                params![draft.id, locale],
                |row| row.get(0),
            )?)
        };
        let (edit_ru, edit_en) = (editable("ru")?, editable("en")?);
        // A timestamp alone misses a same-millisecond edit, a changed
        // translation, or a destination disconnected while GPT was working.
        let input = serde_json::to_vec(&(draft, targets.to_json(), edit_ru, edit_en))?;
        let stamp = format!("{:x}", Sha256::digest(input));
        Ok(ConfirmationSource {
            stamp,
            targets,
            edit_ru,
            edit_en,
        })
    }

    /// Check uniqueness before showing a title. The unique constraint is
    /// still authoritative if two posts were previewed concurrently.
    pub fn available_site_edits(&self, draft_id: i64, mut edits: Edits) -> Result<Edits> {
        for (locale, edition) in [("ru", &mut edits.ru), ("en", &mut edits.en)] {
            let Some(value) = edition else { continue };
            let duplicate: bool = self.sqlite.query_row(
                "SELECT EXISTS(SELECT 1 FROM site_intros
                 WHERE draft_id <> ? AND locale = ? AND title = ? COLLATE NOCASE)",
                params![draft_id, locale, value.title],
                |row| row.get(0),
            )?;
            if duplicate {
                *edition = None;
            }
        }
        Ok(edits)
    }

    pub(super) fn consume_confirmation(&self, draft: &mut DraftRecord, tap: ConfirmPost, now: &str) -> Result<Edits> {
        let sessions = ConversationSessionStore::new(self.sqlite);
        let kind = ConversationSessionKind::Post;
        let session = sessions
            .get(tap.actor_id, kind)?
            .filter(|s| {
                s.active == 1
                    && s.draft_id == Some(draft.id)
                    && s.step.as_deref() == Some(PREVIEW_STEP)
                    && s.revision == tap.revision
                    && s.expires_at.as_deref().is_some_and(|time| time > now)
            })
            .ok_or_else(stale)?;
        let receipt: PostPreviewReceipt =
            serde_json::from_value(serde_json::Value::Object(session.data)).map_err(|_| stale())?;
        let source = self.confirmation_source(draft)?;
        if receipt.stamp != source.stamp
            || (tap.without_site && !source.can_omit_site())
            || (receipt.site.ru.is_some() && !source.edit_ru)
            || (receipt.site.en.is_some() && !source.edit_en)
            || !sessions.clear_if_current(&ClearConversationSession {
                draft_id: Some(draft.id),
                actor_id: tap.actor_id,
                kind,
                step: Some(PREVIEW_STEP.into()),
                expected_revision: Some(tap.revision),
                updated_at: now.into(),
            })?
        {
            return Err(stale().into());
        }
        if !tap.without_site {
            return Ok(receipt.site);
        }
        // Exclude both languages from this draft only. Do not toggle them
        // separately: either both the selection and the plan commit, or neither does.
        let targets = TargetMap::parse(Some(&draft.targets_json))
            .map(|id, on| on && !is_site_target(id))
            .to_json();
        let changed = self.sqlite.execute(
            "UPDATE drafts SET targets_json=?1 WHERE id=?2 AND actor_id=?3 AND status=?4
               AND updated_at=?5 AND targets_json=?6
               AND NOT EXISTS(SELECT 1 FROM post_locales WHERE draft_id=?2 AND site_enabled=1 AND published_at<=?7)",
            params![
                targets,
                draft.id,
                draft.actor_id,
                draft.status,
                draft.updated_at,
                draft.targets_json,
                now
            ],
        )?;
        if changed != 1 {
            return Err(stale().into());
        }
        draft.targets_json = targets;
        Ok(Edits::default())
    }

    pub(super) fn publish_site_edits(&self, draft_id: i64, edits: &Edits) -> Result<()> {
        for (locale, edition) in [("ru", &edits.ru), ("en", &edits.en)] {
            let Some(edition) = edition else { continue };
            let changed = self.sqlite.execute(
                "INSERT INTO site_intros (draft_id,locale,title,lead,body_json)
                 SELECT draft_id,locale,?3,'',?4 FROM post_locales
                 WHERE draft_id=?1 AND locale=?2 AND site_enabled=1 AND published_at IS NOT NULL AND seo_title IS NULL
                 ON CONFLICT DO NOTHING",
                params![draft_id, locale, edition.title, serde_json::to_string(&edition.body)?],
            )?;
            if changed != 1 {
                return Err(stale().into());
            }
        }
        Ok(())
    }
}
