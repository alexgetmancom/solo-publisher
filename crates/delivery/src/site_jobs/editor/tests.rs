use super::*;
use db::{BackendDb, unsafe_db};
use domain::application::ports::{FixedClock, NewDraft};
use domain::repositories::DraftStore;
use std::cell::Cell;

const NOW: &str = "2026-03-01T10:00:00.000Z";
const LATER: &str = "2026-03-01T11:00:00.000Z";
const RU: &str = "Как я проверял переключение в Codex.";
const EN: &str = "I tested switching projects in Codex.";

fn fixture() -> BackendDb {
    let db = BackendDb::open(":memory:").unwrap();
    let sql = unsafe_db(&db);
    let clock = FixedClock(Cell::new(foundation::time::parse_iso_instant(NOW).unwrap()));
    let drafts = DraftStore::new(sql, &clock);
    let id = drafts
        .create(&NewDraft {
            actor_id: 42,
            text_ru: RU.into(),
            text_en_machine: Some("Unapproved machine translation".into()),
            text_en_approved: Some(EN.into()),
            targets_json: json!({"telegram":true,"site_ru":true,"site_en":true}).to_string(),
            media_ru_json: None,
            text_ru_entities_json: "[]".into(),
            story_publish_mode: None,
        })
        .unwrap();
    sql.execute("UPDATE studio_profile SET site_enabled = 1", []).unwrap();
    sql.execute(
        "UPDATE drafts SET status = 'scheduled', publish_mode='scheduled', post_id = 17 WHERE id = ?",
        [id],
    )
    .unwrap();
    sql.execute(
        "UPDATE post_locales SET site_enabled = 1, slug = locale, published_at = ? WHERE draft_id = ?",
        params![NOW, id],
    )
    .unwrap();
    for reason in ["site_ru", "site_en"] {
        sql.execute(
            "INSERT INTO site_jobs (publication_key,reason,status,locked_by,locked_at,created_at,updated_at)
            VALUES ('post:17',?,'rendering','lease',?2,?2,?2)",
            params![reason, NOW],
        )
        .unwrap();
    }
    db
}

fn lease(db: &BackendDb) -> Lease<'_> {
    Lease {
        db: unsafe_db(db),
        key: "post:17",
        lock: "lease",
    }
}

fn intro() -> Intro {
    Intro {
        title: "How I switched projects in Codex".into(),
        lead: String::new(),
    }
}

#[test]
fn even_a_leftover_job_cannot_send_an_unchecked_language() {
    let db = fixture();
    let sql = unsafe_db(&db);
    for (ru, en) in [(true, true), (false, true), (true, false), (false, false)] {
        let targets = json!({"telegram":true,"site_ru":ru,"site_en":en}).to_string();
        sql.execute("UPDATE drafts SET targets_json = ?", [targets]).unwrap();
        let texts = originals(&lease(&db).sources(NOW).unwrap());
        assert_eq!(texts.ru.as_deref(), ru.then_some(RU));
        assert_eq!(texts.en.as_deref(), en.then_some(EN));
    }
}

#[test]
fn only_the_due_published_copy_is_sent_not_a_rebuild_or_superseded_translation() {
    let db = fixture();
    let lease = lease(&db);
    lease
        .db
        .execute("UPDATE post_locales SET published_at = ? WHERE locale='en'", [LATER])
        .unwrap();
    let now = originals(&lease.sources(NOW).unwrap());
    assert_eq!(now.ru.as_deref(), Some(RU));
    assert_eq!(now.en, None);
    lease
        .db
        .execute("UPDATE site_jobs SET reason='rebuild_ru' WHERE reason='site_ru'", [])
        .unwrap();
    assert!(lease.sources(NOW).unwrap().is_empty());
    let later = originals(&lease.sources(LATER).unwrap());
    assert_eq!(later.en.as_deref(), Some(EN));
    assert_eq!(later.ru, None);
}

#[test]
fn delayed_answers_cannot_win_over_the_author_schedule_cancellation_or_another_worker() {
    for change in [
        "UPDATE post_locales SET site_enabled = 0",
        "UPDATE studio_profile SET site_enabled = 0",
        "UPDATE drafts SET targets_json = '{}'",
        "UPDATE drafts SET status = 'draft'",
        "UPDATE drafts SET publish_mode = 'immediate'",
        "UPDATE post_locales SET approved_text = 'Changed in the very same millisecond'",
        "UPDATE post_locales SET html = 'The thread changed'",
        "UPDATE post_locales SET published_at = '2026-04-01T10:00:00.000Z'",
        "UPDATE post_locales SET seo_title = 'My hand-written title'",
        "UPDATE site_jobs SET status = 'cancelled'",
        "UPDATE site_jobs SET locked_by = 'someone else'",
        "UPDATE site_jobs SET next_attempt_at = '2026-04-01T10:00:00.000Z'",
        "INSERT INTO publication_cancellations VALUES ('post:17',42,'2026-03-01T10:01:00.000Z')",
    ] {
        let db = fixture();
        let lease = lease(&db);
        let editions = lease.sources(NOW).unwrap();
        assert_eq!(editions.len(), 2);
        lease.db.execute(change, []).unwrap();
        for edition in editions {
            assert!(!lease.store(&edition, &intro(), NOW).unwrap(), "{change}");
        }
    }
}

#[test]
fn retries_are_idempotent_and_edits_invalidate_only_the_affected_language() {
    let db = fixture();
    let lease = lease(&db);
    let source = lease
        .sources(NOW)
        .unwrap()
        .into_iter()
        .find(|row| row.locale == Locale::En)
        .unwrap();
    assert!(lease.store(&source, &intro(), NOW).unwrap());
    assert!(!lease.store(&source, &intro(), NOW).unwrap());
    assert_eq!(originals(&lease.sources(NOW).unwrap()).en, None);
    lease
        .db
        .execute(
            "UPDATE post_locales SET source_text = 'Russian copy changed' WHERE locale='ru'",
            [],
        )
        .unwrap();
    assert_eq!(originals(&lease.sources(NOW).unwrap()).en, None);
    lease
        .db
        .execute(
            "UPDATE post_locales SET approved_text = 'New version of the post' WHERE locale='en'",
            [],
        )
        .unwrap();
    assert_eq!(
        originals(&lease.sources(NOW).unwrap()).en.as_deref(),
        Some("New version of the post")
    );
    assert!(!lease.store(&source, &intro(), NOW).unwrap());
}
