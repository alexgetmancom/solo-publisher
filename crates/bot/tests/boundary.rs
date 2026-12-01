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

#[test]
fn a_bare_video_asks_for_a_script_and_defaults_to_all_russian_platforms() {
    use domain::application::ports::ChannelConnection;
    use domain::repositories::ChannelStore;

    ensure_seeds();
    on_bot_thread(async {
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
        let script_prompt =
            "Пришлите сценарий — вставьте текст или прикрепите файл .txt или .md, в котором он написан.";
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
        assert_eq!(buttons[0][0]["callback_data"], "p:video:publish_now:1");
        assert_eq!(buttons[1][0]["callback_data"], "p:video:schedule:1");
    });
}
