//! A finished post with the site's own article in each language, approved
//! outside the bot. The preview answers with what would go where and a digest
//! of it; `apply` publishes exactly that digest in one write transaction. The
//! articles are unique on the site, so the same file sent again answers with
//! the publication it already made.

use content::markdown::parse_markdown_article;
use content::site::{Body, Edition, Edits};
use db::rusqlite::{Connection, OptionalExtension, params};
use domain::application::publication_ref::{PublicationRefKind, publication_ref};
use domain::channels::effective_post_targets;
use domain::repositories::{StudioSettingsStore, immediate_transaction};
use domain::studio::access::primary_studio_actor_id;
use domain::studio::services::posts::ReviewedPost;
use domain::targets::{TargetMap, is_site_target, is_story_target, target_definition};
use foundation::text::TrimText;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::context::{Fut, Input, OpError, OpResult, OperationContext};

const SITES: [&str; 2] = ["site_ru", "site_en"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    /// Whether the default social channels publish `post`. Without them it
    /// stays on the draft, where `resend` finds it later.
    social: bool,
    ru: Copy,
    en: Copy,
}

/// One language of the package.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Copy {
    /// The site's page in Markdown; its `# ` heading is the title.
    article: String,
    /// The text of the social channels.
    post: String,
}

/// The limits of `site_intros`, said in words before its CHECK refuses them.
fn edition(locale: &str, article: &str) -> Result<Edition, OpError> {
    let parsed = parse_markdown_article(article);
    let title = parsed.title.chars().count();
    if !(10..=70).contains(&title) {
        return Err(OpError::Failed(format!(
            "the {locale} article needs a `# Title` of 10 to 70 characters, not {title}"
        )));
    }
    let body = parsed.body.text.chars().count();
    if !(10..=20_000).contains(&body) {
        return Err(OpError::Failed(format!(
            "the {locale} article needs a body of 10 to 20000 characters, not {body}"
        )));
    }
    Ok(Edition {
        title: parsed.title,
        body: Body {
            text: parsed.body.text,
            entities: parsed.body.entities,
        },
    })
}

/// Both sites, and the default social channels when the post goes there too.
/// Stories are left out: theirs is a generated card, which its author looks at
/// in the bot first.
fn targets(sqlite: &Connection, social: bool) -> Result<Vec<String>, OpError> {
    let mut wanted: TargetMap = SITES.iter().map(|id| ((*id).to_owned(), true)).collect();
    if social {
        for target in StudioSettingsStore::new(sqlite).profile()?.default_targets_json {
            if !is_site_target(&target) && !is_story_target(&target) {
                wanted.set(&target, true);
            }
        }
    }
    let connected = effective_post_targets(sqlite, &wanted)?;
    if let Some(site) = SITES.into_iter().find(|site| !connected.get(site)) {
        return Err(OpError::Failed(format!("no connected channel for {site}")));
    }
    let targets: Vec<String> = connected.enabled().map(str::to_owned).collect();
    if social && targets.len() == SITES.len() {
        return Err(OpError::failed(
            "no default social channel is connected; run `channels` to see what is",
        ));
    }
    Ok(targets)
}

/// The publication that already carries exactly these articles.
fn published(sqlite: &Connection, site: &Edits) -> Result<Option<i64>, OpError> {
    let (Some(ru), Some(en)) = (&site.ru, &site.en) else {
        return Ok(None);
    };
    Ok(sqlite
        .query_row(
            "SELECT d.post_id FROM drafts d
             JOIN site_intros r ON r.draft_id=d.id AND r.locale='ru' AND r.title=?1 AND r.body_json=?2
             JOIN site_intros e ON e.draft_id=d.id AND e.locale='en' AND e.title=?3 AND e.body_json=?4",
            params![
                ru.title,
                serde_json::to_string(&ru.body)?,
                en.title,
                serde_json::to_string(&en.body)?
            ],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn post_submit<'a>(context: &'a OperationContext<'a>, input: &'a Input) -> Fut<'a, OpResult> {
    Box::pin(async move {
        let config = context.config()?;
        let actor = primary_studio_actor_id(&config)
            .filter(|id| *id != 0)
            .ok_or_else(|| OpError::failed("post-submit needs a configured Studio actor"))?;
        let sqlite = context.sqlite()?;
        let posts = context.services(&config)?.posts;
        let publishing = context.studio(&config)?.publishing;
        let file = tokio::fs::read(context.cwd.join(input.str("file"))).await?;
        let package: Package =
            serde_json::from_slice(&file).map_err(|error| OpError::Failed(format!("Invalid post file: {error}")))?;
        let site = Edits {
            ru: Some(edition("ru", &package.ru.article)?),
            en: Some(edition("en", &package.en.article)?),
        };
        let review = || -> Result<(Value, Option<ReviewedPost>), OpError> {
            if let Some(post) = published(sqlite, &site)? {
                return Ok((
                    json!({
                        "ok": true,
                        "ref": publication_ref(PublicationRefKind::Post, post),
                        "post_id": post,
                        "already": true,
                        "applied": false,
                    }),
                    None,
                ));
            }
            let free = publishing.available_site_edits(0, site.clone())?;
            for (locale, edition) in [("ru", &free.ru), ("en", &free.en)] {
                if edition.is_none() {
                    return Err(OpError::Failed(format!(
                        "another page of the site already has this {locale} title"
                    )));
                }
            }
            let post = ReviewedPost {
                text_ru: package.ru.post.trim_text().to_owned(),
                text_en: package.en.post.trim_text().to_owned(),
                targets: targets(sqlite, package.social)?,
                site: site.clone(),
            };
            let issues = posts.review(&post)?;
            let rows: Vec<Value> = post
                .targets
                .iter()
                .map(|id| json!({"target": id, "label": target_definition(id).map(|target| target.label)}))
                .collect();
            let mut result = json!({"ok": issues.is_empty(), "targets": rows, "issues": issues, "applied": false});
            let mut identity = Sha256::new();
            identity.update(config.public_base_url.as_bytes());
            identity.update(actor.to_le_bytes());
            identity.update(&file);
            identity.update(serde_json::to_vec(&result)?);
            result["review"] = json!(format!("{:x}", identity.finalize()));
            Ok((result, Some(post)))
        };
        let (mut result, post) = review()?;
        if !input.bool("apply") || post.is_none() {
            return Ok(result);
        }
        if input.opt_str("review") != result["review"].as_str() {
            return Err(OpError::failed(
                "missing or stale review; preview again before applying",
            ));
        }
        if result["ok"] != true {
            return Err(OpError::Failed(format!("the post has issues: {}", result["issues"])));
        }
        let post = immediate_transaction(sqlite, || {
            // Another submission or a disconnected channel may have come
            // between the preview and this lock.
            let (now, post) = review()?;
            let post = post.filter(|_| now == result);
            let post =
                post.ok_or_else(|| domain::Error::message("the review changed; preview again before applying"))?;
            posts.publish_reviewed(actor, &post)
        })?;
        result["ref"] = json!(publication_ref(PublicationRefKind::Post, post));
        result["post_id"] = json!(post);
        result["applied"] = json!(true);
        Ok(result)
    })
}
