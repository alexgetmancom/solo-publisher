//! Show the two author versions, then the site versions, then one decision.
//! Nothing is enqueued (not even site work) until that decision is consumed.
use std::path::Path;
use std::time::Instant;

use content::Locale;
use domain::application::conversation_flow::PublicationKind;
use domain::application::ports::{ConversationSessionKind, DomainEventInput, Severity};
use domain::publishing::confirmation::{ConfirmationSource, PREVIEW_STEP, PostPreviewReceipt};
use domain::studio::projections::DeliveryProjection;
use foundation::i18n::{Key, t};
use serde_json::Value;
use site_editor::{Body, Edits, Originals};

use crate::api::payload::Payload;
use crate::cards::is_superseded_card;
use crate::context::Ctx;
use crate::effects::{Effect, execute};
use crate::publication::{CardRequest, card_message, delivery_previews, render_card};
use crate::session::{ConversationState, ConversationStateInput};

/// Run below the tap so Telegram gets its acknowledgement before the model or
/// a media upload can hold it up.
pub(super) fn effect(actor: i64, id: i64) -> Effect {
    Effect::Below(Box::new(move |ctx| Box::pin(send(ctx, actor, id))))
}

pub(super) fn receipt(state: &ConversationState, id: i64, stamp: &str) -> Option<PostPreviewReceipt> {
    if state.draft_id != Some(id) || state.step != PREVIEW_STEP {
        return None;
    }
    let saved: PostPreviewReceipt = serde_json::from_value(Value::Object(state.data.clone())).ok()?;
    (saved.stamp == stamp).then_some(saved)
}

fn originals(source: &ConfirmationSource, projections: &[DeliveryProjection]) -> Originals {
    let text = |locale: Locale| {
        let p = projections.iter().find(|p| p.locale == Some(locale))?;
        Body::from_thread(&p.text, &p.entities, p.thread.as_deref().unwrap_or_default())
    };
    Originals {
        ru: if source.edit_ru { text(Locale::Ru) } else { None },
        en: if source.edit_en { text(Locale::En) } else { None },
    }
}

async fn prepare(
    ctx: &Ctx,
    source: &ConfirmationSource,
    projections: &[DeliveryProjection],
    cached: Option<PostPreviewReceipt>,
) -> Edits {
    if let Some(saved) = cached {
        return saved.site;
    }
    let data = Path::new(&ctx.config.data_dir);
    if !site_editor::configured(data) {
        return Edits::default();
    }
    let input = originals(source, projections);
    if input.ru.is_none() && input.en.is_none() {
        return Edits::default();
    }
    let start = Instant::now();
    let result = site_editor::edit(data, input).await;
    ctx.studio().publishing.boundaries.usage.record(
        ctx.db(),
        "publishing.site.editor",
        result.is_ok(),
        start.elapsed().as_millis() as u64,
    );
    // A successful stream can still yield no usable copy. Record only
    // local reason codes, never any text or provider response.
    let (edits, reasons) = match result {
        Ok(outcome) => (outcome.edits, outcome.declined),
        Err(reason) => (Edits::default(), std::collections::BTreeMap::from([("request", reason)])),
    };
    if !reasons.is_empty() {
        let _ = ctx.ports().events().record(&DomainEventInput {
            publication_ref: None,
            event_type: "site.editor.preview".into(),
            severity: Severity::Info,
            target: None,
            message: "kept original site copy in preview".into(),
            details: Some(reasons.into_iter().map(|(key, value)| (key.into(), Value::from(value))).collect()),
            cooldown_seconds: None,
        });
    }
    edits
}

async fn send(ctx: &Ctx, actor: i64, id: i64) -> crate::Result<()> {
    let Some(_guard) = ctx
        .bot
        .action_locks()
        .acquire(&format!("post-preview:{actor}"), ctx.now().as_millisecond())
    else {
        return Ok(());
    };
    let services = ctx.services();
    let source = services.posts.confirmation_source(actor, id)?;
    let projections = services.posts.preview(actor, id)?.delivery.projections;
    let sessions = ctx.sessions();
    let kind = ConversationSessionKind::Post;
    let dialogs = || -> crate::Result<_> {
        Ok((
            sessions.active(actor)?,
            sessions.get(actor, ConversationSessionKind::Intake)?,
            sessions.get(actor, ConversationSessionKind::Settings)?,
        ))
    };
    let before = dialogs()?;
    let previous = sessions.get(actor, kind)?;
    let cached = previous.as_ref().and_then(|state| receipt(state, id, &source.stamp));
    let current = || -> crate::Result<bool> {
        Ok(dialogs()? == before
            && !is_superseded_card(ctx, PublicationKind::Post, id)?
            && services.posts.confirmation_source(actor, id)?.stamp == source.stamp)
    };
    let (sent, edits) = tokio::join!(
        delivery_previews::originals(ctx, &projections, &source.targets),
        prepare(ctx, &source, &projections, cached),
    );
    sent?;
    let edits = ctx.studio().publishing.available_site_edits(id, edits)?;
    let sent_site = current()?;
    if sent_site {
        delivery_previews::site(ctx, &projections, &source.targets, &edits).await?;
    }
    // Never let a late response overwrite a newer dialog or authorize a
    // different draft. The enqueue transaction checks it all over again.
    if !sent_site || !current()? {
        ctx.reply(&t(Key::PostPreviewChanged, &[]), Payload::new()).await?;
        return Ok(());
    }
    let receipt = PostPreviewReceipt {
        stamp: source.stamp,
        site: edits,
    };
    let Value::Object(data) = serde_json::to_value(receipt)? else {
        return Err(crate::error("invalid post preview"));
    };
    sessions.save(
        actor,
        &ConversationStateInput {
            kind,
            draft_id: Some(id),
            step: PREVIEW_STEP.into(),
            data,
            control_message_id: None,
            revision: previous.as_ref().map(|state| state.revision),
        },
    )?;
    let card = render_card(
        ctx,
        PublicationKind::Post,
        &CardRequest {
            actor_id: actor,
            publication_id: id,
            view: Some(PREVIEW_STEP.into()),
            ..Default::default()
        },
    )?;
    execute(ctx, card_message(card)).await
}
