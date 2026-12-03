//! The Telegram loops as `start_telegram_workers` starts them: every loop the
//! readiness report expects, each recording its heartbeat, and the event loop
//! rung by a journalled event instead of waiting out its poll.

#[allow(dead_code)]
mod support;

use std::rc::Rc;
use std::time::Duration;

use db::BackendDb;
use domain::application::ports::{
    ApplicationPorts, ChannelConnection, DomainEventInput, NewStudioMediaAsset, Severity,
};
use domain::delivery::VideoCompletionNotice;
use domain::publishing::{Publishing, boundaries::VideoCompletion};
use domain::repositories::{record_event, set_event_bell};
use runtime::worker_signal::{WorkerQueue, set_worker_wake};
use runtime::worker_state::{HeartbeatLoops, TELEGRAM_WORKER_NAMES};
use serde_json::json;
use support::{Harness, Scratch, on_bot_thread};

#[test]
fn reel_copy_requires_confirmation_and_the_notice_updates_in_place() {
    on_bot_thread(async {
        let db = BackendDb::open(":memory:").unwrap();
        let now = foundation::time::parse_iso_instant("2026-08-20T09:00:00.000Z").unwrap();
        let harness = Harness::new(Scratch::new("video-notice"), db, &json!({}), now)
            .await
            .unwrap();
        let deps = harness.bot.deps();
        harness
            .zernio
            .script(&json!(["ZERNIO_API_KEY is set on the config"]), &deps.config);
        let db = db::unsafe_db(&deps.db);
        let clock = &*deps.clock;
        let ports = ApplicationPorts::within(db, clock);
        ports
            .channels()
            .upsert(
                &ChannelConnection {
                    id: "instagram_ru".into(),
                    platform: "instagram".into(),
                    locale: "ru".into(),
                    provider: "zernio".into(),
                    provider_account_id: Some("fixture-instagram".into()),
                    target_id: None,
                    label: "Instagram".into(),
                    enabled: 1,
                    source: "fixture".into(),
                },
                "2026-08-20T09:00:00.000Z",
            )
            .unwrap();
        let asset = ports
            .studio_media_assets()
            .insert_if_absent(&NewStudioMediaAsset {
                actor_id: 1001,
                kind: "video".into(),
                mime_type: "video/mp4".into(),
                filename: "clip.mp4".into(),
                local_path: concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml").into(),
                byte_size: 1,
                sha256: "clip".into(),
                source: "fixture".into(),
                created_at: "2026-08-20T09:00:00.000Z".into(),
            })
            .unwrap()
            .unwrap();
        let publishing = Publishing::new(db, clock, deps.host.publishing());
        let draft_id = publishing
            .create_video_draft(1001, asset.id, 24, content::Locale::Ru)
            .unwrap();
        publishing
            .replace_video_targets(draft_id, &["instagram_reels"])
            .unwrap();
        db.execute("update video_targets set delivery_provider = 'zernio', status = 'verification_required', provider_account_id = 'fixture-instagram', provider_post_id = 'zernio-1', updated_at = '2026-08-20T08:30:00.000Z' where video_draft_id = ?", [draft_id]).unwrap();
        let notice = VideoCompletionNotice::new(clock);
        harness.telegram.take_calls();
        notice.record_if_final(db, draft_id).unwrap();
        bot::workers::telegram_events(&harness.bot).await.unwrap();
        let first = harness.telegram.take_calls();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0]["method"], "sendMessage");
        let message_id = bot::cards::video_completion_message(db, draft_id, 1001)
            .unwrap()
            .unwrap();
        let buttons = &first[0]["payload"]["reply_markup"]["inline_keyboard"];
        assert_eq!(
            buttons[0][0]["callback_data"],
            format!("p:video:retry:{draft_id}:instagram_reels:notice")
        );
        let ask = buttons[1][0]["callback_data"].as_str().unwrap();
        let tap = |update_id: i64, data: &str, message: i64, text: &str| {
            json!({
                "update_id": update_id, "callback_query": {
                    "id": format!("copy-{update_id}"), "chat_instance": "fixture", "data": data,
                    "from": {"id": 1001, "is_bot": false, "first_name": "Admin"},
                    "message": {"message_id": message, "date": 1787216400, "chat": {"id":1001,"type":"private"},
                        "from": {"id":123456,"is_bot":true,"first_name":"Studio"}, "text": text}
                }
            })
        };
        let calls = harness.feed(&[tap(1, ask, message_id, "Pending")]).await.unwrap();
        let prompt = &calls.iter().find(|call| call["method"] == "sendMessage").unwrap()["payload"];
        let warning = prompt["text"].as_str().unwrap();
        assert!(warning.contains("МОГУТ ВЫЙТИ ДВА РОЛИКА"));
        assert!(publishing.get_video_draft(draft_id + 1).is_err());
        let confirm = prompt["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
            .as_str()
            .unwrap();
        let calls = harness.feed(&[tap(2, confirm, message_id + 1, warning)]).await.unwrap();
        assert!(calls.iter().any(|call| {
            call["payload"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("Копия поставлена в очередь"))
        }));
        let copies = publishing.list_video_targets(draft_id + 1).unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].target, "instagram_reels");
        assert_eq!(copies[0].status, "scheduled");
        harness.feed(&[tap(3, confirm, message_id + 1, warning)]).await.unwrap();
        assert!(publishing.get_video_draft(draft_id + 2).is_err());

        db.execute("update video_targets set status = 'failed', last_error = 'Instagram rejected the video' where video_draft_id = ?", [draft_id]).unwrap();
        notice.record_if_final(db, draft_id).unwrap();
        bot::workers::telegram_events(&harness.bot).await.unwrap();
        let failed = harness.telegram.take_calls();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0]["method"], "editMessageText");
        assert_eq!(failed[0]["payload"]["message_id"], message_id);
        assert!(failed[0].to_string().contains("Повторить: Instagram Reels"));
        assert!(failed[0].to_string().contains("Instagram rejected the video"));

        let reel = "https://www.instagram.com/reel/TestReel/";
        db.execute("update video_targets set status = 'published', external_url = ?, last_error = null where video_draft_id = ?", db::rusqlite::params![reel, draft_id]).unwrap();
        notice.record_if_final(db, draft_id).unwrap();
        notice.record_if_final(db, draft_id).unwrap();
        bot::workers::telegram_events(&harness.bot).await.unwrap();
        let published = harness.telegram.take_calls();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0]["method"], "editMessageText");
        assert_eq!(published[0]["payload"]["message_id"], message_id);
        assert!(published[0]["payload"]["text"].as_str().unwrap().contains(reel));
        assert_eq!(published[0]["payload"]["reply_markup"]["inline_keyboard"], json!([]));
    });
}

#[test]
fn the_loops_start_and_a_journalled_event_wakes_the_event_loop() {
    on_bot_thread(async {
        let db = BackendDb::open(":memory:").unwrap();
        let now = foundation::time::parse_iso_instant("2026-08-20T09:00:00.000Z").unwrap();
        let harness = Harness::new(Scratch::new("workers"), db, &json!({}), now)
            .await
            .unwrap();
        let bot = harness.bot.clone();
        let loops = HeartbeatLoops::new(Rc::new(bot.clone()), |bot: &bot::Bot| &bot.deps().db);
        let started = bot::workers::start_telegram_workers(&bot, harness.http.clone(), &loops);

        let names: Vec<&str> = started.iter().map(|started| started.name()).collect();
        assert_eq!(
            names,
            [
                "telegram-translations",
                "telegram-albums",
                "telegram-events",
                "telegram-alerts",
                "telegram-daily-backup"
            ],
            "the order startTelegramWorkers returns them in"
        );
        let mut expected = TELEGRAM_WORKER_NAMES.to_vec();
        expected.sort_unstable();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let sqlite = db::unsafe_db(&bot.deps().db);
        let recorded: Vec<String> = sqlite
            .prepare("select name from worker_state order by name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(recorded, expected, "every loop announces itself in worker_state");
        // The first cycles (the daily backup among them) have run; what follows is the ring alone.
        harness.telegram.take_calls();

        let details = json!({"actor_id": 1001, "title": "Пост", "targets": ["telegram"], "minutes": 5});
        record_event(
            sqlite,
            &*bot.deps().clock,
            &DomainEventInput {
                publication_ref: Some("post:7".into()),
                event_type: "studio.notification.reminder.due".into(),
                severity: Severity::Info,
                target: None,
                message: "Publication reminder: Пост".into(),
                details: details.as_object().cloned(),
                cooldown_seconds: None,
            },
        )
        .unwrap();
        // Well inside the five-second poll.
        tokio::time::sleep(Duration::from_millis(200)).await;
        bot.settled().await;
        let calls = harness.telegram.take_calls();
        let texts: Vec<&str> = calls
            .iter()
            .filter(|call| call["method"] == "sendMessage")
            .filter_map(|call| call["payload"]["text"].as_str())
            .collect();
        assert_eq!(
            texts,
            ["⏰ Через 5 мин. публикация:\n\n🎬 Пост\n\n• Telegram"],
            "the ring delivered the reminder before the poll: {calls:?}"
        );

        set_event_bell(None);
        set_worker_wake(WorkerQueue::TelegramEvents, None);
        for started in &started {
            started.stop().await;
        }
    });
}
