//! The loop bodies run end to end over an empty Studio: nothing to renew,
//! refresh or apply, so no provider is called, and the observability tick
//! leaves its worker record.

use std::rc::Rc;

use db::{BackendDb, unsafe_db};
use foundation::config::{SharedConfig, load_config};
use providers::channels::loops::{credentials_tick, observability_tick, platform_tokens_tick, x_token_tick};
use runtime::http::{Fut, HttpClient, HttpRequest, HttpResponse, Transport, TransportFailure};

struct Unreachable;

impl Transport for Unreachable {
    fn send(&self, request: HttpRequest) -> Fut<'_, Result<HttpResponse, TransportFailure>> {
        panic!("no provider is called here, got {}", request.url)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn ticks_run_over_an_empty_studio() {
    let db = BackendDb::open(":memory:").unwrap();
    let config = SharedConfig::new(load_config([("TOKEN_ENCRYPTION_KEY".to_owned(), "22".repeat(32))]).unwrap());
    let http = HttpClient::new(Rc::new(Unreachable));
    credentials_tick(&config, &db).await.unwrap();
    platform_tokens_tick(&config, &db, &http).await.unwrap();
    x_token_tick(&config, &db, &http).await.unwrap();
    observability_tick(&config, &db, &http).await.unwrap();
    observability_tick(&config, &db, &http).await.unwrap();
    let state: String = unsafe_db(&db)
        .query_row(
            "SELECT state_json FROM worker_state WHERE name = 'observability'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(state.starts_with(r#"{"alerts":0,"credentials":0,"ok":true"#), "{state}");
    let restarts: i64 = unsafe_db(&db)
        .query_row(
            "SELECT count(*) FROM publication_events WHERE target = 'runtime'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        restarts, 0,
        "the first cycle adopts the boot identity, the second sees itself"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_web_client_is_shared_but_does_not_authorize_either_youtube_channel() {
    use providers::channels::youtube::store_youtube_client;
    let db = BackendDb::open(":memory:").unwrap();
    let config = SharedConfig::new(
        load_config([
            ("TOKEN_ENCRYPTION_KEY".to_owned(), "22".repeat(32)),
            ("PUBLIC_BASE_URL".to_owned(), "https://studio.example".to_owned()),
        ])
        .unwrap(),
    );
    let json = r#"{"web":{"client_id":"test.apps.googleusercontent.com","client_secret":"example-value","redirect_uris":["https://studio.example/oauth/youtube"]}}"#;
    let now = jiff::Timestamp::now();
    assert!(
        store_youtube_client(
            &config.load(),
            unsafe_db(&db),
            &json.replace("studio.example", "wrong.example"),
            now
        )
        .is_err()
    );
    store_youtube_client(&config.load(), unsafe_db(&db), json, now).unwrap();
    credentials_tick(&config, &db).await.unwrap();
    let current = config.load();
    assert_eq!(current.youtube_en_client_secret.as_deref(), Some("example-value"));
    assert_eq!(current.youtube_ru_client_id, current.youtube_en_client_id);
    assert!(current.youtube_en_refresh_token.is_none() && current.youtube_ru_refresh_token.is_none());
    assert!(store_youtube_client(&current, unsafe_db(&db), &json.replace("test.apps", "other.apps"), now).is_err());
}
