//! The delivery previews:
//! what each platform will receive, rendered from Studio's delivery
//! projections. It owns no planning decisions.

use content::message::{Entity, MediaItem};
use content::site::{Edition, Edits};
use content::thread::joined_thread;
use domain::studio::projections::DeliveryProjection;
use domain::targets::{TargetMap, is_site_target};
use foundation::i18n::{Key, t};
use foundation::logger::{LogLevel, log};
use foundation::markdown::escape_markdown;
use serde_json::{Map, Value, json};

use crate::Fut;
use crate::api::FileSource;
use crate::api::payload::{InputFile, Payload};
use crate::context::Ctx;
use crate::effects::{Below, Effect, error_js_string};

const TELEGRAM_MEDIA_GROUP_LIMIT: usize = 10;

/// Telegram allows 1024 characters in a caption; a preview stops short of
/// that so the text it shows is the post's own. Past the budget the media
/// goes first and the text follows as its own message.
const PREVIEW_CAPTION_LIMIT: usize = 1000;

fn below<F>(run: F) -> Below
where
    F: for<'a> FnOnce(&'a Ctx) -> Fut<'a, crate::Result<()>> + 'static,
{
    Box::new(run)
}

/// The `delivery-previews` effect: the previews, below whatever the update
/// has already shown.
pub fn effect(projections: Vec<DeliveryProjection>) -> Effect {
    Effect::Below(below(move |ctx| {
        Box::pin(async move {
            send(ctx, &projections).await;
            Ok(())
        })
    }))
}

/// `sendTelegramDeliveryPreviews`: one unrenderable projection must not
/// swallow the previews that follow it.
pub async fn send(ctx: &Ctx, projections: &[DeliveryProjection]) {
    for projection in projections {
        if let Err(error) = send_projection(ctx, projection).await {
            log(
                LogLevel::Error,
                "telegram delivery preview failed",
                Some(json!({"projection": projection.id, "error": error_js_string(&*error)})),
            );
        }
    }
}

async fn send_projection(ctx: &Ctx, projection: &DeliveryProjection) -> crate::Result<()> {
    let targets = match projection.targets.join(" · ") {
        joined if joined.is_empty() => t(Key::PreviewNoCompatibleTarget, &[]),
        joined => joined,
    };
    let header = format!(
        "👁 *{}*\n{}",
        escape_markdown(&projection.label),
        escape_markdown(&targets)
    );
    ctx.reply(&header, Payload::new().markdown()).await?;
    if !projection.targets.is_empty() {
        send_projection_content(ctx, projection).await?;
    }
    if !projection.notes.is_empty() {
        let notes: Vec<String> = projection
            .notes
            .iter()
            .map(|note| format!("ℹ️ {}", escape_markdown(note)))
            .collect();
        ctx.reply(&notes.join("\n"), Payload::new().markdown()).await?;
    }
    Ok(())
}

async fn send_projection_content(ctx: &Ctx, projection: &DeliveryProjection) -> crate::Result<()> {
    let metadata = projection.metadata.as_ref().map(format_metadata).unwrap_or_default();
    let text = [projection.text.as_str(), metadata.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    // Metadata is preview-only and has no source entities; formatting is kept
    // only when the projection carries its original post text unchanged.
    let entities: &[Entity] = if metadata.is_empty() { &projection.entities } else { &[] };
    send_media(ctx, &projection.media, &text, entities).await?;
    // A thread is previewed post by post, in the order it will be read.
    for part in projection.thread.iter().flatten() {
        send_media(ctx, &part.media, &part.text, &part.entities).await?;
    }
    Ok(())
}

struct Renderable {
    source: FileSource,
    video: bool,
}

/// Sends whatever of `media` Telegram can address, with `text` attached once.
async fn send_media(ctx: &Ctx, media: &[MediaItem], text: &str, entities: &[Entity]) -> crate::Result<()> {
    // An item with neither a local path nor a file id cannot be sent; dropping
    // it keeps the rest of the album from riding on the first item's fate.
    let items: Vec<Renderable> = media
        .iter()
        .filter_map(|item| {
            media_source(item).map(|source| Renderable {
                source,
                video: is_video(item),
            })
        })
        .collect();
    let length = text.encode_utf16().count();
    let Some(first) = items.first() else {
        if !text.is_empty() {
            ctx.reply(text, entity_options("entities", entities, length)).await?;
        }
        return Ok(());
    };
    let has_caption = !text.is_empty() && length <= PREVIEW_CAPTION_LIMIT;
    let caption = if has_caption {
        Payload::new()
            .set("caption", text)
            .extend(entity_options("caption_entities", entities, length))
    } else {
        Payload::new()
    };
    if items.len() > 1 {
        // Telegram rejects an album larger than 10 outright, which would lose
        // the whole preview: the first ten go as the album, the rest one by one.
        let mut payload = Payload::new().set("chat_id", ctx.chat_id().unwrap_or_default());
        let mut group = Vec::new();
        for (index, item) in items.iter().take(TELEGRAM_MEDIA_GROUP_LIMIT).enumerate() {
            let kind = if item.video { "video" } else { "photo" };
            let media = match &item.source {
                FileSource::Upload(file) => payload.attach(kind, file.clone()),
                FileSource::Id(id) => id.clone(),
            };
            let mut entry = Map::new();
            entry.insert("type".into(), kind.into());
            entry.insert("media".into(), media.into());
            if index == 0 {
                for (key, value) in caption.entries() {
                    if let crate::api::payload::Field::Json(value) = value {
                        entry.insert(key.clone(), value.clone());
                    }
                }
            }
            group.push(Value::Object(entry));
        }
        ctx.call("sendMediaGroup", ctx.reply_fields(payload).set("media", group))
            .await?;
        for item in items.iter().skip(TELEGRAM_MEDIA_GROUP_LIMIT) {
            let (method, key) = file_method(item.video);
            ctx.reply_with_file(method, key, item.source.clone(), Payload::new())
                .await?;
        }
    } else {
        let (method, key) = file_method(first.video);
        ctx.reply_with_file(method, key, first.source.clone(), caption).await?;
    }
    if !text.is_empty() && !has_caption {
        ctx.reply(text, entity_options("entities", entities, length)).await?;
    }
    Ok(())
}

fn file_method(video: bool) -> (&'static str, &'static str) {
    if video {
        ("sendVideo", "video")
    } else {
        ("sendPhoto", "photo")
    }
}

fn is_video(media: &MediaItem) -> bool {
    let kind = match media.get("type") {
        None | Some(Value::Null) => "photo".to_owned(),
        Some(Value::String(kind)) => kind.clone(),
        Some(other) => other.to_string(),
    };
    kind.to_lowercase() == "video"
}

/// `{ <key>: entities }` when any survive, else nothing: an entity reaching
/// past the text it annotates is a 400 from Telegram, so it is clamped or dropped.
fn entity_options(key: &str, entities: &[Entity], length: usize) -> Payload {
    let safe = safe_entities(entities, length);
    if safe.is_empty() {
        Payload::new()
    } else {
        Payload::new().set(key, safe)
    }
}

fn safe_entities(entities: &[Entity], length: usize) -> Vec<Value> {
    let length = length as u64;
    entities
        .iter()
        .filter_map(|entity| {
            let (offset, entity_length) = content::message::entity_span(entity)?;
            if entity_length == 0 || offset >= length {
                return None;
            }
            let mut entity = entity.clone();
            entity.insert("offset".into(), json!(offset));
            entity.insert("length".into(), json!(entity_length.min(length - offset)));
            Some(Value::Object(entity))
        })
        .collect()
}

fn string_field<'a>(media: &'a MediaItem, key: &str) -> Option<&'a str> {
    media.get(key).and_then(Value::as_str)
}

/// A local file uploads itself; otherwise the Telegram file id, if any.
pub fn media_source(media: &MediaItem) -> Option<FileSource> {
    let path = string_field(media, "local_path").or_else(|| string_field(media, "localPath"));
    if let Some(path) = path.filter(|path| !path.is_empty()) {
        return Some(FileSource::Upload(InputFile::path(path)));
    }
    string_field(media, "file_id")
        .or_else(|| string_field(media, "fileId"))
        .map(|id| FileSource::Id(id.to_owned()))
}

/// The preview-only metadata of a video projection.
fn format_metadata(metadata: &Map<String, Value>) -> String {
    let text = |key: &str| {
        metadata
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let mut lines = Vec::new();
    if let Some(title) = text("title") {
        lines.push(format!("{}: {title}", t(Key::PreviewMetadataTitle, &[])));
    }
    if let Some(description) = text("description") {
        lines.push(format!("{}: {description}", t(Key::PreviewMetadataDescription, &[])));
    }
    if let Some(caption) = text("caption") {
        lines.push(format!("{}: {caption}", t(Key::PreviewMetadataCaption, &[])));
    }
    if let Some(Value::Array(tags)) = metadata.get("tags")
        && !tags.is_empty()
    {
        let tags: Vec<&str> = tags.iter().filter_map(Value::as_str).collect();
        lines.push(format!("{}: {}", t(Key::PreviewMetadataTags, &[]), tags.join(", ")));
    }
    if let Some(game) = text("gameUrl") {
        lines.push(format!("{}: {game}", t(Key::PreviewMetadataGame, &[])));
    }
    lines.join("\n")
}

/// A post has one author preview per language, regardless of how many
/// destinations or platform-specific cuts share it.
fn social(projection: &DeliveryProjection, targets: &TargetMap) -> bool {
    projection
        .targets
        .iter()
        .any(|id| !is_site_target(id) && targets.get(id))
}

fn website(projection: &DeliveryProjection, targets: &TargetMap) -> bool {
    projection
        .targets
        .iter()
        .any(|id| is_site_target(id) && targets.get(id))
}

pub(crate) async fn originals(ctx: &Ctx, projections: &[DeliveryProjection], targets: &TargetMap) -> crate::Result<()> {
    for projection in projections.iter().filter(|p| social(p, targets)) {
        send_post(ctx, projection, Key::PostPreviewLanguage, None, true).await?;
    }
    Ok(())
}

pub(crate) async fn site(
    ctx: &Ctx,
    projections: &[DeliveryProjection],
    targets: &TargetMap,
    edits: &Edits,
) -> crate::Result<()> {
    for projection in projections.iter().filter(|p| website(p, targets)) {
        let edition = projection.locale.and_then(|locale| edits.get(locale));
        // Attachments shown just above are shared. Do not upload them twice.
        send_post(
            ctx,
            projection,
            Key::PostPreviewSite,
            edition,
            !social(projection, targets),
        )
        .await?;
    }
    Ok(())
}

/// At a schedule prompt only the source is known. A scheduled site's
/// editing request belongs to its due job, not to this dialog.
pub(crate) fn scheduled(projections: Vec<DeliveryProjection>, targets: TargetMap) -> Effect {
    Effect::Below(below(move |ctx| {
        Box::pin(async move {
            for p in &projections {
                if social(p, &targets) || website(p, &targets) {
                    send_post(ctx, p, Key::PostPreviewLanguage, None, true).await?;
                }
            }
            Ok(())
        })
    }))
}

fn labeled_post(projection: &DeliveryProjection, label: Key, edition: Option<&Edition>) -> (String, Vec<Entity>) {
    let language = projection.locale.map_or(String::new(), |l| l.as_str().to_uppercase());
    let header = t(label, &[("language", &language)]);
    let bold = |offset: usize, text: &str| {
        let mut entity = Entity::new();
        entity.insert("type".into(), json!("bold"));
        entity.insert("offset".into(), json!(offset));
        entity.insert("length".into(), json!(text.encode_utf16().count()));
        entity
    };
    let mut entities = vec![bold(0, &header)];
    let mut text = format!("{header}\n\n");
    let (body, spans) = if let Some(edition) = edition {
        entities.push(bold(text.encode_utf16().count(), &edition.title));
        text.push_str(&edition.title);
        text.push_str("\n\n");
        (edition.body.text.clone(), edition.body.entities.clone())
    } else {
        joined_thread(
            &projection.text,
            &projection.entities,
            projection.thread.as_deref().unwrap_or_default(),
        )
    };
    let shift = text.encode_utf16().count() as u64;
    for mut entity in spans {
        if let Some((offset, _)) = content::message::entity_span(&entity) {
            entity.insert("offset".into(), json!(offset.saturating_add(shift)));
            entities.push(entity);
        }
    }
    text.push_str(&body);
    (text, entities)
}

// Telegram entity offsets count UTF-16 units. Adding even a short heading
// to a full-length post may require another message; never drop the tail.
fn message_parts<'a>(mut text: &'a str, entities: &[Entity]) -> Vec<(&'a str, Vec<Entity>)> {
    let mut out = Vec::new();
    let mut base = 0u64;
    while !text.is_empty() {
        let mut used = 0;
        let mut bytes = 0;
        for c in text.chars() {
            if used + c.len_utf16() > 4096 {
                break;
            }
            used += c.len_utf16();
            bytes += c.len_utf8();
        }
        let (body, rest) = text.split_at(bytes);
        let end = base + used as u64;
        let local = entities
            .iter()
            .filter_map(|entity| {
                let (start, length) = content::message::entity_span(entity)?;
                let finish = start.saturating_add(length).min(end);
                let start = start.max(base);
                if start >= finish {
                    return None;
                }
                let mut item = entity.clone();
                item.insert("offset".into(), json!(start - base));
                item.insert("length".into(), json!(finish - start));
                Some(item)
            })
            .collect();
        out.push((body, local));
        text = rest;
        base = end;
    }
    out
}

async fn send_post(
    ctx: &Ctx,
    projection: &DeliveryProjection,
    label: Key,
    edition: Option<&Edition>,
    include_media: bool,
) -> crate::Result<()> {
    let (text, entities) = labeled_post(projection, label, edition);
    let mut media = if include_media {
        projection.media.clone()
    } else {
        Vec::new()
    };
    if include_media {
        for part in projection.thread.iter().flatten() {
            media.extend_from_slice(&part.media);
        }
    }
    for (body, spans) in message_parts(&text, &entities) {
        send_media(ctx, &media, body, &spans).await?;
        media.clear();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use content::Locale;

    #[test]
    fn site_preview_preserves_the_link_after_a_title_and_bisected_emoji_boundary() {
        let header = "🌐 Сайт · RU\n\n";
        let title = "Мои заметки о Codex";
        let prefix = format!("{header}{title}\n\n");
        // The last available unit is too short for the emoji. One link
        // crosses that boundary and must remain clickable in both parts.
        let pad = 4095 - prefix.encode_utf16().count() - 2;
        let mut link = Entity::new();
        link.insert("type".into(), json!("text_link"));
        link.insert("url".into(), json!("https://example.test/"));
        link.insert("offset".into(), json!(pad));
        link.insert("length".into(), json!(6));
        let edition = Edition {
            title: title.into(),
            body: content::site::Body {
                text: format!("{}до😀ок", "а".repeat(pad)),
                entities: vec![link],
            },
        };
        let projection = DeliveryProjection {
            id: "1".into(),
            label: String::new(),
            locale: Some(Locale::Ru),
            targets: vec!["site_ru".into()],
            text: "Оригинал для соцсетей.".into(),
            entities: vec![],
            media: vec![],
            thread: None,
            chains: None,
            unavailable_targets: None,
            notes: vec![],
            metadata: None,
        };
        let (social, _) = labeled_post(&projection, Key::PostPreviewLanguage, None);
        assert!(social.ends_with(&projection.text));
        assert!(!social.contains(title));
        let (body, spans) = labeled_post(&projection, Key::PostPreviewSite, Some(&edition));
        assert!(!body.contains(&projection.text));
        let parts = message_parts(&body, &spans);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].0.encode_utf16().count(), 4095);
        assert_eq!(parts[1].0, "😀ок");
        assert_eq!(
            format!("{}{}", parts[0].0, parts[1].0),
            format!("{prefix}{}", edition.body.text)
        );
        assert_eq!(content::message::entity_span(&parts[0].1[2]), Some((4093, 2)));
        assert_eq!(content::message::entity_span(&parts[1].1[0]), Some((0, 4)));
        assert_eq!(parts[1].1[0]["url"], "https://example.test/");
    }
}
