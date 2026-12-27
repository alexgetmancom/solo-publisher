//! Optional site copy belongs to a due site job, not to the draft, a
//! translation, a social delivery, or an operator rebuilding media.
use super::{BTreeSet, Connection, Delivery, Result, SiteFailures, insert_site_event, json, params};
use content::Locale;
use content::thread::localized_thread;
use domain::application::ports::Clock;
use domain::repositories::ThreadPartStore;
use foundation::json::json_record_array;
use site_editor::{Body, Edition, Originals};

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

// A timestamp can survive a same-tick edit. Compare every input in the
// write itself, including links on later parts, but not the other language.
const SNAPSHOT: &str = "
    json_array(l.updated_at,l.published_at,coalesce(l.approved_text,l.source_text),l.html,l.entities_json,
      (SELECT json_group_array(json_array(p.position,
         CASE l.locale WHEN 'ru' THEN p.text_ru ELSE coalesce(p.text_en_approved,p.text_en) END,
         CASE l.locale WHEN 'ru' THEN p.entities_ru_json END) ORDER BY p.position)
       FROM draft_thread_parts p WHERE p.draft_id = d.id))";

struct Due {
    job_id: i64,
    draft_id: i64,
    locale: Locale,
    body: Body,
    snapshot: String,
}

struct Lease<'a> {
    db: &'a Connection,
    clock: &'a dyn Clock,
    key: &'a str,
    lock: &'a str,
}

impl Lease<'_> {
    fn sources(&self, now: &str) -> Result<Vec<Due>> {
        let sql = format!(
            "SELECT j.job_id, d.id, l.locale, coalesce(l.approved_text,l.source_text),
                    l.entities_json, {SNAPSHOT} {ELIGIBLE} ORDER BY j.job_id"
        );
        let mut statement = self.db.prepare_cached(&sql)?;
        let mut rows = statement.query(params![self.key, self.lock, now])?;
        let mut due = Vec::new();
        while let Some(row) = rows.next()? {
            let draft_id = row.get(1)?;
            let locale = if row.get::<_, String>(2)? == "ru" {
                Locale::Ru
            } else {
                Locale::En
            };
            let thread = ThreadPartStore::new(self.db, self.clock).list(draft_id)?;
            let Some(body) = Body::from_thread(
                &row.get::<_, String>(3)?,
                &json_record_array(row.get::<_, Option<String>>(4)?.as_deref()),
                &localized_thread(&thread, locale),
            ) else {
                continue;
            };
            due.push(Due {
                job_id: row.get(0)?,
                draft_id,
                locale,
                body,
                snapshot: row.get(5)?,
            });
        }
        Ok(due)
    }

    fn store(&self, source: &Due, edition: &Edition, now: &str) -> Result<bool> {
        let sql = format!(
            "INSERT INTO site_intros (draft_id,locale,title,lead,body_json)
             SELECT l.draft_id,l.locale,?4,'',?5 {ELIGIBLE}
               AND j.job_id = ?6 AND d.id = ?7 AND l.locale = ?8 AND {SNAPSHOT} = ?9
             ON CONFLICT DO NOTHING"
        );
        let changed = self.db.execute(
            &sql,
            params![
                self.key,
                self.lock,
                now,
                edition.title,
                serde_json::to_string(&edition.body)?,
                source.job_id,
                source.draft_id,
                source.locale.as_str(),
                source.snapshot
            ],
        )?;
        Ok(changed == 1)
    }
}

fn originals(editions: &[Due]) -> Originals {
    let source = |locale| {
        editions
            .iter()
            .find(|row| row.locale == locale)
            .map(|row| row.body.clone())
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
            clock: delivery.clock(),
            key,
            lock,
        };
        let sources = match lease.sources(&delivery.now()) {
            Ok(sources) if sources.is_empty() => continue,
            Ok(sources) => sources,
            Err(_) => {
                record(delivery, key, "site editor source unavailable", &[], None);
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
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(reason) => {
                record(delivery, key, reason, &[], None);
                continue;
            }
        };
        let mut applied = Vec::new();
        let mut message = "kept the original site copy";
        for source in sources {
            if let Some(edition) = outcome.edits.get(source.locale) {
                match lease.store(&source, edition, &delivery.now()) {
                    Ok(true) => applied.push(source.locale.as_str()),
                    Ok(false) => message = "site edition changed or duplicate title",
                    Err(_) => message = "site edition not stored",
                }
            }
        }
        if !applied.is_empty() {
            message = "site edition added";
        }
        record(delivery, key, message, &applied, Some(&outcome));
    }
}

// This is diagnostic information, not an alert asking the author to review a
// post. Neither an editing nor a logging failure should reschedule delivery.
fn record(delivery: &Delivery<'_>, key: &str, message: &str, applied: &[&str], outcome: Option<&site_editor::Outcome>) {
    let mut details = json!({"publicationKey":key,"applied":applied});
    if let Some(result) = outcome.filter(|result| !result.declined.is_empty()) {
        details["declined"] = json!(result.declined);
    }
    let _ = insert_site_event(
        delivery.sqlite(),
        "site.editor",
        "info",
        message,
        &details,
        &delivery.now(),
    );
}

#[cfg(test)]
mod tests;
