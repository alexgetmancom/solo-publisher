//! Optional site copy belongs to a due site job, not to the draft, a
//! translation, a social delivery, or an operator rebuilding media.
use super::{BTreeSet, Connection, Delivery, Result, SiteFailures, insert_site_event, json, params};
use content::Locale;
use site_editor::{Intro, Originals};

// Use the same gate at dispatch and at commit. A job that has lost its lease,
// its selected target, its publication time or its source cannot add copy.
// Only exact site_{locale} reasons are original publication jobs.
const ELIGIBLE: &str = "
    FROM site_jobs j
    JOIN drafts d ON 'post:' || d.post_id = j.publication_key
    JOIN post_locales l ON l.draft_id = d.id AND j.reason = 'site_' || l.locale
    JOIN studio_profile profile ON profile.id = 1 AND profile.site_enabled = 1
    WHERE j.publication_key = ?1 AND j.locked_by = ?2 AND j.status = 'rendering'
      AND (j.next_attempt_at IS NULL OR j.next_attempt_at <= ?3)
      AND j.reason IN ('site_ru','site_en') AND json_type(d.targets_json, '$.' || j.reason) = 'true'
      AND d.status IN ('scheduled','published','failed') AND d.publish_mode = 'scheduled'
      AND l.site_enabled = 1 AND l.published_at <= ?3 AND l.slug <> '' AND l.seo_title IS NULL
      AND length(trim(coalesce(l.approved_text,l.source_text))) BETWEEN 10 AND 16000
      AND NOT EXISTS (SELECT 1 FROM publication_cancellations WHERE publication_key = j.publication_key)
      AND NOT EXISTS (SELECT 1 FROM site_intros WHERE draft_id = d.id AND locale = l.locale)";

struct Edition {
    job_id: i64,
    draft_id: i64,
    locale: Locale,
    text: String,
    html: Option<String>,
    updated_at: String,
    published_at: String,
}

struct Lease<'a> {
    db: &'a Connection,
    key: &'a str,
    lock: &'a str,
}

impl Lease<'_> {
    fn sources(&self, now: &str) -> Result<Vec<Edition>> {
        let sql = format!(
            "SELECT j.job_id, d.id, l.locale, coalesce(l.approved_text,l.source_text),
                    l.html, l.updated_at, l.published_at {ELIGIBLE} ORDER BY j.job_id"
        );
        let mut statement = self.db.prepare_cached(&sql)?;
        let rows = statement.query_map(params![self.key, self.lock, now], |row| {
            Ok(Edition {
                job_id: row.get(0)?,
                draft_id: row.get(1)?,
                locale: if row.get::<_, String>(2)? == "ru" {
                    Locale::Ru
                } else {
                    Locale::En
                },
                text: row.get(3)?,
                html: row.get(4)?,
                updated_at: row.get(5)?,
                published_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<db::rusqlite::Result<_>>()?)
    }

    fn store(&self, source: &Edition, intro: &Intro, now: &str) -> Result<bool> {
        let sql = format!(
            "INSERT INTO site_intros (draft_id,locale,title,lead)
             SELECT l.draft_id,l.locale,?4,?5 {ELIGIBLE}
               AND j.job_id = ?6 AND d.id = ?7 AND l.locale = ?8 AND l.updated_at = ?9
               AND coalesce(l.approved_text,l.source_text) = ?10 AND l.html IS ?11 AND l.published_at = ?12
             ON CONFLICT DO NOTHING"
        );
        let changed = self.db.execute(
            &sql,
            params![
                self.key,
                self.lock,
                now,
                intro.title,
                intro.lead,
                source.job_id,
                source.draft_id,
                source.locale.as_str(),
                source.updated_at,
                source.text,
                source.html,
                source.published_at,
            ],
        )?;
        Ok(changed == 1)
    }
}

fn originals(editions: &[Edition]) -> Originals {
    let source = |locale| {
        editions
            .iter()
            .find(|row| row.locale == locale)
            .map(|row| row.text.clone())
    };
    Originals {
        ru: source(Locale::Ru),
        en: source(Locale::En),
    }
}

pub(super) async fn prepare(delivery: &Delivery<'_>, lock: &str, keys: &BTreeSet<String>, failures: &SiteFailures) {
    let data = delivery.config().data_dir.as_ref();
    if !site_editor::configured(data) {
        return;
    }
    // One plan call per post, with only the languages due now. Re-read the
    // next publication after the previous await, never cache a whole batch.
    for key in keys.iter().filter(|key| !failures.has(key)) {
        let lease = Lease {
            db: delivery.sqlite(),
            key,
            lock,
        };
        let sources = match lease.sources(&delivery.now()) {
            Ok(sources) if sources.is_empty() => continue,
            Ok(sources) => sources,
            Err(_) => {
                record(delivery, key, "site editor source unavailable", &[]);
                continue;
            }
        };
        let started = delivery.now_ms();
        let result = site_editor::edit(data, originals(&sources)).await;
        delivery.boundaries.usage.record(
            lease.db,
            "publishing.site.editor",
            result.is_ok(),
            (delivery.now_ms() - started).max(0) as u64,
        );
        let edits = match result {
            Ok(edits) => edits,
            Err(reason) => {
                record(delivery, key, reason, &[]);
                continue;
            }
        };
        let mut applied = Vec::new();
        let mut message = "kept the original site copy";
        for source in sources {
            if let Some(intro) = edits.get(source.locale) {
                match lease.store(&source, intro, &delivery.now()) {
                    Ok(true) => applied.push(source.locale.as_str()),
                    Ok(false) => message = "site edition changed or duplicate title",
                    Err(_) => message = "site introduction not stored",
                }
            }
        }
        if !applied.is_empty() {
            message = "site introduction added";
        }
        record(delivery, key, message, &applied);
    }
}

// This is diagnostic information, not an alert asking the author to review a
// post. Neither an editing nor a logging failure should reschedule delivery.
fn record(delivery: &Delivery<'_>, key: &str, message: &str, applied: &[&str]) {
    let _ = insert_site_event(
        delivery.sqlite(),
        "site.editor",
        "info",
        message,
        &json!({"publicationKey":key,"applied":applied}),
        &delivery.now(),
    );
}

#[cfg(test)]
mod tests;
