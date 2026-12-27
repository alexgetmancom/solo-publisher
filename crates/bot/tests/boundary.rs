//! The callback boundary and the menu plugin's format, checked on the core
//! alone: the boundary rules driven through the main menu,
//! the one menu the core owns.

#[allow(dead_code)]
mod support;

use bot::menu::tiny_hash;
use serde_json::{Value, json};
use support::{Harness, Scratch, ensure_seeds, on_bot_thread};

const ADMIN: i64 = 1001;

fn user() -> Value {
    json!({"id": ADMIN, "is_bot": false, "first_name": "Admin", "language_code": "ru"})
}

fn text(update_id: i64, message_id: i64, text: &str) -> Value {
    json!({"update_id": update_id, "message": {
        "message_id": message_id, "date": 1787216400,
        "chat": {"id": ADMIN, "type": "private", "first_name": "Admin"}, "from": user(), "text": text
    }})
}

fn tap(update_id: i64, id: &str, message_id: i64, data: &str) -> Value {
    json!({"update_id": update_id, "callback_query": {
        "id": id, "from": user(), "chat_instance": "chat-instance-1001", "data": data,
        "message": {"message_id": message_id, "date": 1787216400,
            "chat": {"id": ADMIN, "type": "private", "first_name": "Admin"},
            "from": {"id": 123456, "is_bot": true, "first_name": "Studio", "username": "studio_test_bot"},
            "text": "✅ Очередь пуста"}
    }})
}

fn methods(calls: &[Value]) -> Vec<String> {
    calls
        .iter()
        .map(|call| call["method"].as_str().unwrap().to_owned())
        .collect()
}

fn texts(calls: &[Value]) -> Vec<String> {
    calls
        .iter()
        .filter_map(|call| call["payload"]["text"].as_str().map(str::to_owned))
        .collect()
}

/// A bot on the default seeded Studio with the main menu sent as message 2.
async fn with_menu() -> Harness {
    let scratch = Scratch::new("boundary");
    let db = scratch.seed_database("entry", "start.db");
    let at = foundation::time::parse_iso_instant("2026-08-20T09:00:00.000Z").unwrap();
    let harness = Harness::new(scratch, db, &json!({}), at).await.unwrap();
    harness.telegram.prepare(&json!({"files": {}}), at.as_second());
    let calls = harness.feed(&[text(1, 1, "☰ Меню")]).await.unwrap();
    assert_eq!(texts(&calls), ["✅ Очередь пуста"]);
    harness
}

#[test]
fn a_redelivered_callback_is_answered_and_not_handled_again() {
    ensure_seeds();
    on_bot_thread(async {
        let harness = with_menu().await;
        let outdated = tap(2, "dup#1", 2, "main-menu/0/0//h0000");
        let first = harness.feed(std::slice::from_ref(&outdated)).await.unwrap();
        assert_eq!(
            methods(&first),
            ["answerCallbackQuery", "sendMessage", "editMessageReplyMarkup"]
        );
        assert_eq!(texts(&first), ["Menu was outdated, try again!"]);
        let again = harness.feed(&[outdated]).await.unwrap();
        assert_eq!(methods(&again), ["answerCallbackQuery"]);
        assert_eq!(again[0]["payload"], json!({"callback_query_id": "dup#1"}));
    });
}

#[test]
fn an_older_tap_on_the_same_button_waiting_its_turn_is_dropped() {
    ensure_seeds();
    on_bot_thread(async {
        let harness = with_menu().await;
        // The chat stays busy with the first tap's keyboard edit while two taps
        // on the same `menu_home` button of the same message arrive.
        harness
            .telegram
            .prepare(&json!({"files": {}, "hold": "editMessageReplyMarkup"}), 1787216400);
        let calls = harness
            .feed(&[
                tap(2, "s#1", 2, "main-menu/0/0//h0000"),
                tap(3, "s#2", 2, "menu_home"),
                tap(4, "s#3", 2, "menu_home"),
            ])
            .await
            .unwrap();
        assert_eq!(
            methods(&calls),
            [
                "answerCallbackQuery",
                "answerCallbackQuery",
                "answerCallbackQuery",
                "sendMessage",
                "editMessageReplyMarkup",
                "editMessageText"
            ]
        );
    });
}

#[test]
fn a_failing_tap_reads_as_the_error_the_typescript_bot_showed() {
    ensure_seeds();
    on_bot_thread(async {
        let harness = with_menu().await;
        let hash = tiny_hash("publishing:ru".chars().map(u32::from));
        let calls = harness
            .feed(&[tap(2, "e#1", 2, &format!("main-menu/zz/0//f{hash}"))])
            .await
            .unwrap();
        assert_eq!(
            texts(&calls),
            ["undefined is not an object (evaluating 'range[row][col]')"]
        );
        let calls = harness
            .feed(&[tap(3, "e#2", 2, &format!("main-menu/-1/0//f{hash}"))])
            .await
            .unwrap();
        assert_eq!(texts(&calls), ["Invalid button position '-1/0'"]);
        let calls = harness.feed(&[tap(4, "e#3", 2, "analytics_post")]).await.unwrap();
        assert_eq!(methods(&calls), ["answerCallbackQuery", "sendMessage"]);
        assert_eq!(texts(&calls), ["Неизвестное действие"]);
    });
}

#[test]
fn a_command_addressed_to_this_bot_runs() {
    ensure_seeds();
    on_bot_thread(async {
        let harness = with_menu().await;
        let mut start = text(2, 3, "/start@studio_test_bot");
        start["message"]["entities"] = json!([{"type": "bot_command", "offset": 0, "length": 22}]);
        let calls = harness.feed(&[start]).await.unwrap();
        assert_eq!(
            texts(&calls),
            ["Кнопка меню всегда останется внизу чата.", "✅ Очередь пуста"]
        );
    });
}

async fn instagram_review() -> (Harness, Value) {
    use domain::application::ports::ChannelConnection;
    use domain::repositories::ChannelStore;

    let scratch = Scratch::new("bare-video");
    let db = scratch.seed_database("video", "video-intake-single-platform.db");
    let at = foundation::time::parse_iso_instant("2026-08-20T09:00:00.000Z").unwrap();
    let channels = ChannelStore::new(db::unsafe_db(&db));
    for platform in ["instagram", "tiktok"] {
        channels
            .upsert(
                &ChannelConnection {
                    id: format!("{platform}_ru"),
                    platform: platform.into(),
                    locale: "ru".into(),
                    provider: "zernio".into(),
                    provider_account_id: Some(format!("test-{platform}")),
                    target_id: None,
                    label: platform.into(),
                    enabled: 1,
                    source: "fixture".into(),
                },
                &foundation::time::to_iso_string(at),
            )
            .unwrap();
    }
    let harness = Harness::new(scratch, db, &json!({}), at).await.unwrap();
    harness.telegram.prepare(
        &json!({"files": { "clip": support::recorder_tmp().join("fixtures/clip.mp4"), "script": support::recorder_tmp().join("fixtures/article.md") }}),
        at.as_second(),
    );
    let mut upload = text(1, 1, "");
    let message = upload["message"].as_object_mut().unwrap();
    message.remove("text");
    message.insert(
        "video".into(),
        json!({"file_id": "clip", "width": 270, "height": 480, "duration": 5}),
    );
    let calls = harness.feed(&[upload]).await.unwrap();
    let script_prompt = "Пришлите сценарий — вставьте текст или прикрепите файл .txt или .md, в котором он написан.";
    assert_eq!(texts(&calls), ["⏳ Скачиваю видео из Telegram…", script_prompt]);
    let prompt = &calls.last().unwrap()["payload"]["reply_markup"]["inline_keyboard"];
    assert_eq!(prompt[0][0]["text"], "⏭ Пропустить");
    assert_eq!(prompt[0][1]["text"], "Выбрать площадки");
    let choose = prompt[0][1]["callback_data"].as_str().unwrap();
    let calls = harness.feed(&[tap(2, "targets", 3, choose)]).await.unwrap();
    let options = &calls.last().unwrap()["payload"]["reply_markup"]["inline_keyboard"];
    assert_eq!(options[0][0]["text"], "✅ YouTube Shorts");
    assert_eq!(options[1][0]["text"], "✅ Instagram Reels");
    assert_eq!(options[2][0]["text"], "✅ TikTok");

    let toggle = options[0][0]["callback_data"].as_str().unwrap();
    let calls = harness.feed(&[tap(3, "toggle", 3, toggle)]).await.unwrap();
    let options = &calls.last().unwrap()["payload"]["reply_markup"]["inline_keyboard"];
    assert_eq!(options[0][0]["text"], "⬜ YouTube Shorts");
    let done = options[3][0]["callback_data"].as_str().unwrap();
    let calls = harness.feed(&[tap(4, "continue", 3, done)]).await.unwrap();
    assert_eq!(texts(&calls), [script_prompt]);
    let mut upload = text(5, 4, "");
    let message = upload["message"].as_object_mut().unwrap();
    message.remove("text");
    message.insert(
        "document".into(),
        json!({"file_id": "script", "file_name": "script.md", "mime_type": "text/markdown"}),
    );
    let calls = harness.feed(&[upload]).await.unwrap();
    assert_eq!(
        texts(&calls),
        ["⌨ Подпись для Instagram Reels и TikTok вместе с хэштегами (или `-`)?"]
    );
    let script: String = db::unsafe_db(&harness.bot.deps().db)
        .query_row("select script from video_drafts where id = 1", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        script,
        include_str!("../../../parity/bot-goldens/fixtures/article.md").trim()
    );
    let calls = harness.feed(&[text(6, 6, "New video #shorts")]).await.unwrap();
    let review = calls.last().unwrap();
    let buttons = &review["payload"]["reply_markup"]["inline_keyboard"];
    assert!(
        review["payload"]["text"]
            .as_str()
            .unwrap()
            .ends_with("Когда опубликовать видео?\n\n📸 *Instagram Reels*")
    );
    assert_eq!(buttons[0][0]["text"], "🔘 Обычный");
    assert_eq!(buttons[0][1]["text"], "⚪ Пробный");
    assert_eq!(buttons[1][0]["text"], "✅ Опубликовать сейчас");
    assert_eq!(buttons[2][0]["text"], "📅 Запланировать");
    assert_eq!(buttons[3][0]["text"], "← Отмена");
    harness.zernio.script(
        &json!(["ZERNIO_API_KEY is set on the config"]),
        &harness.bot.deps().config,
    );
    (harness, buttons.clone())
}

#[test]
fn a_bare_video_asks_for_a_script_and_defaults_to_all_russian_platforms() {
    ensure_seeds();
    on_bot_thread(async {
        let (harness, buttons) = instagram_review().await;
        let sqlite = db::unsafe_db(&harness.bot.deps().db);
        let card = bot::cards::video_card(sqlite, 1).unwrap().unwrap().message_id;
        let metadata = |target: &str| {
            let raw: String = sqlite
                .query_row(
                    "SELECT metadata_json FROM video_targets WHERE video_draft_id = 1 AND target = ?",
                    [target],
                    |row| row.get(0),
                )
                .unwrap();
            serde_json::from_str::<Value>(&raw).unwrap()
        };
        let caption = json!({"caption": "New video #shorts"});
        assert_eq!(metadata("instagram_reels"), caption);
        let trial = buttons[0][1]["callback_data"].as_str().unwrap();
        let stale_publish = buttons[1][0]["callback_data"].as_str().unwrap();
        let calls = harness.feed(&[tap(7, "trial", card, trial)]).await.unwrap();
        assert_eq!(methods(&calls), ["answerCallbackQuery", "editMessageText"]);
        let edited = &calls.last().unwrap()["payload"];
        assert_eq!(edited["message_id"], card);
        let buttons = &edited["reply_markup"]["inline_keyboard"];
        assert_eq!(buttons[0][0]["text"], "⚪ Обычный");
        assert_eq!(buttons[0][1]["text"], "🔘 Пробный");
        assert_eq!(
            metadata("instagram_reels"),
            json!({"caption":"New video #shorts", "instagramTrial":true})
        );
        assert_eq!(metadata("tiktok"), caption);
        let stale = harness.feed(&[tap(8, "old", card, stale_publish)]).await.unwrap();
        assert!(
            texts(&stale).iter().any(|text| text.contains("диалог устарел")),
            "{stale:?}"
        );
        let regular = buttons[0][0]["callback_data"].as_str().unwrap();
        let calls = harness.feed(&[tap(9, "regular", card, regular)]).await.unwrap();
        let buttons = &calls.last().unwrap()["payload"]["reply_markup"]["inline_keyboard"];
        assert_eq!(buttons[0][0]["text"], "🔘 Обычный");
        assert_eq!(metadata("instagram_reels"), caption);
        let trial = buttons[0][1]["callback_data"].as_str().unwrap();
        let calls = harness.feed(&[tap(10, "trial-again", card, trial)]).await.unwrap();
        let buttons = &calls.last().unwrap()["payload"]["reply_markup"]["inline_keyboard"];
        let publish = buttons[1][0]["callback_data"].as_str().unwrap();
        let sent = harness.feed(&[tap(11, "publish", card, publish)]).await.unwrap();
        assert!(
            texts(&sent)
                .iter()
                .any(|text| text.contains("Видео в очереди на публикацию.")),
            "{sent:?}"
        );
        assert_eq!(metadata("instagram_reels")["instagramTrial"], true);
        assert!(metadata("tiktok").get("instagramTrial").is_none());
        let stale = harness.feed(&[tap(12, "too-late", card, regular)]).await.unwrap();
        assert!(
            texts(&stale).iter().any(|text| text.contains("диалог устарел")),
            "{stale:?}"
        );
        assert_eq!(metadata("instagram_reels")["instagramTrial"], true);
    });
}

#[test]
fn scheduling_keeps_the_reviewed_reel_mode_without_an_extra_prompt() {
    ensure_seeds();
    on_bot_thread(async {
        for trial in [false, true] {
            let (harness, mut buttons) = instagram_review().await;
            let sqlite = db::unsafe_db(&harness.bot.deps().db);
            let card = || bot::cards::video_card(sqlite, 1).unwrap().unwrap().message_id;
            if trial {
                let mode = buttons[0][1]["callback_data"].as_str().unwrap();
                let calls = harness.feed(&[tap(7, "trial", card(), mode)]).await.unwrap();
                buttons = calls.last().unwrap()["payload"]["reply_markup"]["inline_keyboard"].clone();
            }
            let schedule = buttons[2][0]["callback_data"].as_str().unwrap();
            let calls = harness.feed(&[tap(8, "schedule", card(), schedule)]).await.unwrap();
            let slots = &calls.last().unwrap()["payload"]["reply_markup"]["inline_keyboard"];
            let slot = slots[0][0]["callback_data"].as_str().unwrap();
            assert!(slot.contains("p:video:sched_pick:1:"));
            let calls = harness.feed(&[tap(9, "pick", card(), slot)]).await.unwrap();
            let confirmation = &calls.last().unwrap()["payload"]["reply_markup"]["inline_keyboard"];
            let confirm = confirmation[1][0]["callback_data"].as_str().unwrap();
            assert!(confirm.ends_with("p:video:sched_confirm:1"));
            let result = harness.feed(&[tap(10, "confirm", card(), confirm)]).await.unwrap();
            let queued: i64 = sqlite
                .query_row(
                    "SELECT count(*) FROM video_targets WHERE video_draft_id = 1 AND status = 'scheduled'
                 AND (json_type(metadata_json,'$.instagramTrial') IS 'true') = (target = 'instagram_reels' AND ?)",
                    [trial],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(queued, 2, "{result:?}");
        }
    });
}

async fn bilingual_post() -> Harness {
    let scratch = Scratch::new("post-confirmation");
    let db = scratch.seed_database("post", "post-confirm-publish.db");
    let at = foundation::time::parse_iso_instant("2026-08-20T09:00:00.000Z").unwrap();
    let harness = Harness::new(scratch, db, &json!({}), at).await.unwrap();
    harness.telegram.prepare(&json!({"files":{}}), at.as_second());
    let example: Value = serde_json::from_str(include_str!(
        "../../../parity/bot-goldens/post/post-confirm-publish.json"
    ))
    .unwrap();
    for step in &example["steps"].as_array().unwrap()[..4] {
        harness.feed(std::slice::from_ref(&step["update"])).await.unwrap();
    }
    harness
}

#[test]
fn unchecked_site_languages_disappear_but_their_social_languages_remain() {
    ensure_seeds();
    on_bot_thread(async {
        for both in [false, true] {
            let harness = bilingual_post().await;
            harness
                .feed(&[tap(5, "en-off", 7, "p:post:toggle:1:site_en")])
                .await
                .unwrap();
            if both {
                harness
                    .feed(&[tap(6, "ru-off", 7, "p:post:toggle:1:site_ru")])
                    .await
                    .unwrap();
            }
            harness
                .feed(&[tap(7, "overview", 7, "p:post:view:1:overview")])
                .await
                .unwrap();
            let calls = harness.feed(&[tap(8, "preview", 7, "p:post:publish:1")]).await.unwrap();
            let rendered = texts(&calls);
            assert!(rendered[0].starts_with("👁 Превью · RU"));
            assert!(rendered[1].starts_with("👁 Превью · EN"));
            assert!(!rendered.iter().any(|t| t.starts_with("🌐 Сайт · EN")));
            assert_eq!(rendered[2].starts_with("🌐 Сайт · RU"), !both);
            assert_eq!(rendered.len(), if both { 3 } else { 4 });
            let rows = calls.last().unwrap()["payload"]["reply_markup"]["inline_keyboard"]
                .as_array()
                .unwrap();
            assert_eq!(rows.len(), if both { 2 } else { 3 });
            assert_eq!(rows[1][0]["text"] == "Опубликовать без сайта", !both);
        }
    });
}

/// Drive the actual Telegram buttons against a private copy of the bilingual
/// fixture. Looking at the keyboard is not proof of what got queued.
#[test]
fn post_preview_back_revokes_both_buttons_and_without_site_keeps_threads() {
    ensure_seeds();
    on_bot_thread(async {
        let harness = bilingual_post().await;
        let sql = db::unsafe_db(&harness.bot.deps().db);
        let counts = || {
            sql.query_row(
                "SELECT (SELECT count(*) FROM site_jobs), (SELECT count(*) FROM site_intros),
                    (SELECT count(*) FROM post_locales WHERE site_enabled=1 AND published_at IS NOT NULL),
                    (SELECT count(*) FROM publish_jobs)",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .unwrap()
        };
        let buttons = |calls: &[Value]| {
            let headings: Vec<_> = texts(calls)
                .into_iter()
                .map(|s| s.lines().next().unwrap().to_owned())
                .collect();
            assert_eq!(
                headings,
                [
                    "👁 Превью · RU",
                    "👁 Превью · EN",
                    "🌐 Сайт · RU",
                    "🌐 Сайт · EN",
                    "📝 *Пост #1*"
                ]
            );
            let rows = calls.last().unwrap()["payload"]["reply_markup"]["inline_keyboard"]
                .as_array()
                .unwrap();
            assert_eq!(rows.len(), 3);
            rows.iter()
                .map(|r| r[0]["callback_data"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let first = buttons(&harness.feed(&[tap(5, "preview", 7, "p:post:publish:1")]).await.unwrap());
        assert_eq!(counts(), (0, 0, 0, 0));
        let back = harness.feed(&[tap(6, "back", 12, &first[2])]).await.unwrap();
        assert!(texts(&back).iter().any(|t| t.contains("RU:") && t.contains("EN:")));
        let second = buttons(&harness.feed(&[tap(7, "again", 12, "p:post:publish:1")]).await.unwrap());
        assert_ne!(first, second);
        harness
            .feed(&[tap(8, "old-yes", 17, &first[0]), tap(9, "old-skip", 17, &first[1])])
            .await
            .unwrap();
        assert_eq!(counts(), (0, 0, 0, 0));
        let response = harness.feed(&[tap(10, "omit", 17, &second[1])]).await.unwrap();
        assert!(
            texts(&response).iter().any(|t| t.contains("поставлен в очередь")),
            "{response:?}"
        );
        assert_eq!(counts(), (0, 0, 0, 3));
        let active: String = sql
            .query_row(
                "SELECT group_concat(target,',') FROM (SELECT target FROM publish_jobs ORDER BY target)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(active, "telegram,threads_en,threads_ru");
        harness.feed(&[tap(11, "other-choice", 17, &second[0])]).await.unwrap();
        assert_eq!(counts(), (0, 0, 0, 3));
    });
}
