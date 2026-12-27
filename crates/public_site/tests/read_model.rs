//! The read model's cache contract: what it reuses, what invalidates it, and
//! that tracking leaves the stored database alone.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use db::rusqlite::Connection;
use db::{BackendDb, unsafe_db};
use domain::application::ports::FixedClock;
use public_site::FeedReader;

fn clock() -> FixedClock {
    FixedClock(Cell::new(
        foundation::time::parse_iso_instant("2026-11-01T10:00:00.000Z").unwrap(),
    ))
}

fn seed(sqlite: &Connection, draft: i64, status: &str) {
    sqlite
        .execute_batch(&format!(
            "INSERT INTO drafts (id, actor_id, status, targets_json, post_id, created_at, updated_at)
               VALUES ({draft}, 7, '{status}', '{{}}', {draft}, '2026-10-01T00:00:00.000Z', '2026-10-0{draft}T00:00:00.000Z');
             INSERT INTO post_locales (draft_id, locale, source_text, site_enabled, published_at, updated_at)
               VALUES ({draft}, 'en', 'Post {draft}', 1, '2026-10-01T00:00:00.000Z', '2026-10-01T00:00:00.000Z');"
        ))
        .unwrap();
}

fn texts(feed: &public_site::Feed) -> Vec<String> {
    feed.iter().map(|item| item.text_en.clone()).collect()
}

#[test]
fn reuses_unchanged_posts_and_the_feed_itself() {
    let dir = tempdir("reuse");
    let db = BackendDb::open(dir.join("pipeline.db")).unwrap();
    let clock = clock();
    let reader = FeedReader::default();
    seed(unsafe_db(&db), 1, "published");
    seed(unsafe_db(&db), 2, "published");
    let first = reader.load(&db, &clock).unwrap();
    assert!(Rc::ptr_eq(&first, &reader.load(&db, &clock).unwrap()));
    // A private draft is no publication input.
    seed(unsafe_db(&db), 3, "draft");
    assert!(Rc::ptr_eq(&first, &reader.load(&db, &clock).unwrap()));
    unsafe_db(&db)
        .execute_batch("INSERT INTO post_metrics (publication_key, target, metric_name, value) VALUES ('post:1', 'telegram', 'views', 5)")
        .unwrap();
    let second = reader.load(&db, &clock).unwrap();
    assert!(!Rc::ptr_eq(&first, &second));
    assert_eq!(second[1].views, 5.0);
    // The other post keeps its identity.
    assert!(Rc::ptr_eq(&first[0], &second[0]));
}

#[test]
fn never_caches_pending_transaction_changes() {
    let dir = tempdir("transaction");
    let db = BackendDb::open(dir.join("pipeline.db")).unwrap();
    let clock = clock();
    let reader = FeedReader::default();
    seed(unsafe_db(&db), 1, "published");
    let before = reader.load(&db, &clock).unwrap();
    let sqlite = unsafe_db(&db);
    sqlite.execute_batch("BEGIN").unwrap();
    seed(sqlite, 2, "published");
    assert_eq!(texts(&reader.load(&db, &clock).unwrap()), ["Post 2", "Post 1"]);
    sqlite.execute_batch("ROLLBACK").unwrap();
    let after = reader.load(&db, &clock).unwrap();
    assert!(Rc::ptr_eq(&before, &after));
    assert_eq!(texts(&after), ["Post 1"]);
}

#[test]
fn observes_another_connection_and_leaves_the_schema_alone() {
    let dir = tempdir("external");
    let path = dir.join("pipeline.db");
    let db = BackendDb::open(&path).unwrap();
    let clock = clock();
    let reader = FeedReader::default();
    let schema = |sqlite: &Connection| -> Vec<String> {
        let mut statement = sqlite
            .prepare("SELECT name FROM main.sqlite_master ORDER BY name")
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let stored = schema(unsafe_db(&db));
    seed(unsafe_db(&db), 1, "published");
    assert_eq!(texts(&reader.load(&db, &clock).unwrap()), ["Post 1"]);
    assert_eq!(schema(unsafe_db(&db)), stored);
    let other = Connection::open(&path).unwrap();
    seed(&other, 2, "published");
    assert_eq!(texts(&reader.load(&db, &clock).unwrap()), ["Post 2", "Post 1"]);
    // A second reader on the same handle shares its tracking.
    assert_eq!(
        texts(&FeedReader::default().load(&db, &clock).unwrap()),
        ["Post 2", "Post 1"]
    );
}

fn tempdir(name: &str) -> std::path::PathBuf {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../_trash-rust/tmp/public-site-read-model/{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn intros_use_the_existing_wire_fields_without_changing_the_source_links_or_slug() {
    let dir = tempdir("intros");
    let db = BackendDb::open(dir.join("pipeline.db")).unwrap();
    let config = foundation::config::load_config([
        ("DATA_DIR", dir.to_str().unwrap()),
        ("PUBLIC_BASE_URL", "https://studio.example.com"),
    ])
    .unwrap();
    let sql = unsafe_db(&db);
    seed(sql, 1, "published");
    sql.execute_batch(
        "UPDATE post_locales SET slug = 'one', html = '<a href=\"https://example.com/\">Post 1</a>';
         INSERT INTO post_locales (draft_id,locale,source_text,slug,site_enabled,published_at,updated_at)
         VALUES (1,'ru','Unpublished','private',1,'2027-01-01T10:00:00.000Z','2026-10-01T00:00:00.000Z');",
    )
    .unwrap();
    let clock = clock();
    let site = public_site::PublicSite::new();
    let before = site.body(&db, &config, &clock).unwrap();
    let lead = "An introduction about links & markup in a test post, preserving the original body and its links.";
    sql.execute(
        "INSERT INTO site_intros (draft_id,locale,title,lead) VALUES (1, 'en', 'Links & markup', ?)",
        [lead],
    )
    .unwrap();
    sql.execute(
        "INSERT INTO site_intros (draft_id,locale,title,lead) VALUES (1, 'ru', 'Private localized headline', '')",
        [],
    )
    .unwrap();
    let edited = site.body(&db, &config, &clock).unwrap();
    assert_ne!(before.etag, edited.etag);
    assert!(!edited.body.contains("Private localized"));
    let item = &serde_json::from_str::<serde_json::Value>(&edited.body).unwrap()["items"][0];
    assert!(!edited.body.contains("site_intro_"));
    assert_eq!(item["seo_title_en"], "Links & markup");
    assert_eq!(item["text_en"], format!("Links & markup\n\n{lead}\n\nPost 1"));
    assert_eq!(
        item["html_en"],
        format!(
            "Links &amp; markup<br><br>{}<br><br><a href=\"https://example.com/\">Post 1</a>",
            lead.replace('&', "&amp;")
        )
    );
    assert_eq!(item["slug_en"], "one");
    let feed = FeedReader::default().load(&db, &clock).unwrap();
    assert_eq!(feed[0].text_en, "Post 1");
    assert_eq!(feed[0].seo_title_en, None);

    clock
        .0
        .set(foundation::time::parse_iso_instant("2027-01-01T10:00:00.000Z").unwrap());
    let both = site.body(&db, &config, &clock).unwrap();
    let item = &serde_json::from_str::<serde_json::Value>(&both.body).unwrap()["items"][0];
    assert_eq!(item["text"], "Private localized headline\n\nUnpublished");
    assert_eq!(item["text_ru"], item["text"]);
    assert_eq!(item["html"], "Private localized headline<br><br>Unpublished");
    sql.execute_batch(
        "UPDATE post_locales SET site_enabled = 0 WHERE locale = 'ru';
         UPDATE post_locales SET seo_title = 'By the author' WHERE locale = 'en';",
    )
    .unwrap();
    let manual = site.body(&db, &config, &clock).unwrap();
    assert!(manual.body.contains("By the author"));
    assert!(!manual.body.contains("Links & markup"));
    assert!(!manual.body.contains("Private localized"));
    assert_eq!(
        sql.query_row("SELECT count(*) FROM site_intros", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn the_site_replaces_the_whole_body_without_ever_replacing_the_social_text() {
    let dir = tempdir("edition");
    let db = BackendDb::open(dir.join("pipeline.db")).unwrap();
    let config = foundation::config::load_config([
        ("DATA_DIR", dir.to_str().unwrap()),
        ("PUBLIC_BASE_URL", "https://studio.example.com"),
    ])
    .unwrap();
    let sql = unsafe_db(&db);
    seed(sql, 1, "published");
    sql.execute_batch(
        "UPDATE post_locales SET slug='original', html='<b>Post 1</b>';
      INSERT INTO post_locales (draft_id,locale,source_text,slug,site_enabled,published_at,updated_at)
      VALUES (1,'ru','Текст автора','author',1,'2026-10-01T10:00:00.000Z','2026-10-01T00:00:00.000Z');",
    )
    .unwrap();
    let clock = clock();
    let site = public_site::PublicSite::new();
    let before = site.body(&db, &config, &clock).unwrap();
    let rewrite = serde_json::json!({"text":"😀 Here is the link.\n\nA & B","entities":[{"type":"text_link","url":"https://example.test/","offset":15,"length":4}]});
    sql.execute(
        "INSERT INTO site_intros (draft_id,locale,title,lead,body_json) VALUES (1,'en','Links & markup','',?)",
        [rewrite.to_string()],
    )
    .unwrap();
    let edited = site.body(&db, &config, &clock).unwrap();
    assert_ne!(before.etag, edited.etag);
    assert!(!edited.body.contains("Post 1"));
    assert!(!edited.body.contains("body_json"));
    let item = &serde_json::from_str::<serde_json::Value>(&edited.body).unwrap()["items"][0];
    assert_eq!(item["text_en"], "Links & markup\n\n😀 Here is the link.\n\nA & B");
    assert_eq!(
        item["html_en"],
        r#"Links &amp; markup<br><br>😀 Here is the <a href="https://example.test/" rel="noopener noreferrer">link</a>.<br><br>A &amp; B"#
    );
    assert_eq!(item["seo_title_en"], "Links & markup");
    assert_eq!(item["slug_en"], "original");
    assert_eq!(item["text_ru"], "Текст автора");
    assert_eq!(item["text"], item["text_ru"]);
    let feed = FeedReader::default().load(&db, &clock).unwrap();
    assert_eq!(feed[0].text_en, "Post 1");
    assert_eq!(feed[0].html_en, "<b>Post 1</b>");
    assert_eq!(feed[0].seo_title_en, None);
    sql.execute("UPDATE post_locales SET entities_json='[]' WHERE locale='en'", [])
        .unwrap();
    let back = site.body(&db, &config, &clock).unwrap();
    assert!(!back.body.contains("Links & markup"));
    assert!(back.body.contains("<b>Post 1</b>"));
}
