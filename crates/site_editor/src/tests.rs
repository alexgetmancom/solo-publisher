use super::*;
use siwc::{
    AppName,
    store::MemoryStore,
    testing::{FakeProvider, FakeResponse, FakeUser},
};
use std::time::Duration;

const EN: &str = "I found a hidden menu in Codex. The menu shows keyboard shortcuts for switching between local projects without a mouse.";
const RU: &str = "В Codex нашёл скрытое меню. Там показаны сочетания клавиш для переключения между проектами.";
const TITLE: &str = "How to find the hidden Codex menu";
const LEAD: &str = "The menu shows how to switch between local projects with keyboard shortcuts, without a mouse.";

fn en() -> Originals {
    Originals {
        ru: None,
        en: Some(EN.into()),
    }
}

fn suggestion(title: &str, lead: &str) -> serde_json::Value {
    json!({"title":title,"lead":lead,"review":false})
}

fn reply(title: &str, lead: &str) -> String {
    json!({"en":suggestion(title,lead)}).to_string()
}

fn client(provider: &FakeProvider) -> Client {
    Client::builder(AppName::new(APP).unwrap(), MemoryStore::new(), provider.transport())
        .resend_after_server_error(false)
        .build()
}

fn signed_in(provider: &FakeProvider) -> Client {
    let c = client(provider);
    let login = c.add_account().unwrap();
    provider.approve(&login, FakeUser::new("editor@example.invalid"));
    let account = login.finish(Duration::from_secs(2)).unwrap().into_account();
    c.select_account(Some(account.id())).unwrap();
    c
}

#[test]
fn one_dedicated_plan_request_for_selected_editions_only() {
    let provider = FakeProvider::new();
    let desktop = signed_in(&provider);
    let studio = client(&provider);
    let id = desktop.selected_account().unwrap().unwrap().id().clone();
    let wire = export(&desktop, &id).unwrap();
    account::import(&studio, &wire).unwrap();
    assert!(account::import(&studio, &wire).is_err());
    let json = json!({"en":suggestion(TITLE,LEAD), "ru":suggestion("Где в Codex найти скрытое меню","")});
    provider.push_response(FakeResponse::text(&[&json.to_string()]));
    let result = generate(&studio, &en(), &Canceller::new()).unwrap();
    assert!(result.ru.is_none());
    assert_eq!(
        result.en.unwrap(),
        Intro {
            title: TITLE.into(),
            lead: LEAD.into()
        }
    );
    let requests = provider.plan_requests();
    assert_eq!(requests.len(), 1);
    let request: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["reasoning"]["effort"], "low");
    assert_eq!(request["store"], false);
    assert_eq!(request["stream"], true);
    assert_eq!(request["input"][0]["content"], json!({"en":EN}).to_string());
}

#[tokio::test]
async fn dormant_until_sign_in_and_never_uses_an_empty_batch() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(status(dir.path()).unwrap(), SignIn::Disconnected);
    assert_eq!(edit(dir.path(), en()).await.unwrap(), Edits::default());
    assert!(!configured(dir.path()));
    let provider = FakeProvider::new();
    assert_eq!(
        generate(&client(&provider), &en(), &Canceller::new()).unwrap(),
        Edits::default()
    );
    assert_eq!(
        generate(&signed_in(&provider), &Originals::default(), &Canceller::new()).unwrap(),
        Edits::default()
    );
    assert!(provider.plan_requests().is_empty());
}

#[test]
fn partial_or_refused_responses_do_not_leak_or_retry() {
    let provider = FakeProvider::new();
    let c = signed_in(&provider);
    provider.push_response(FakeResponse::stream().delta(&reply(TITLE, LEAD)).interrupted());
    let stop = Canceller::new();
    assert!(generate(&c, &en(), &stop).is_err());
    provider.push_response(FakeResponse::detail(500, "private response body"));
    let error = generate(&c, &en(), &stop).unwrap_err();
    assert!(!error.contains("private"));
    provider.push_response(FakeResponse::refusal(429, "subscription_sharing_usage_limit_exceeded"));
    assert_eq!(
        generate(&c, &en(), &stop).unwrap_err(),
        "site editor plan limit reached"
    );
    assert_eq!(provider.plan_requests().len(), 3);
}

#[test]
fn checked_independently_per_language_and_per_field() {
    let both = Originals {
        ru: Some(RU.into()),
        ..en()
    };
    let title = "Где в Codex найти скрытое меню";
    let mut result = json!({"ru":suggestion(title,""),"en":suggestion(TITLE,LEAD)});
    result["en"]["review"] = true.into();
    let edits = validate(&both, &result.to_string()).unwrap();
    assert!(edits.en.is_none());
    assert_eq!(edits.ru.unwrap().title, title);
    let dodgy = LEAD.replace("keyboard", "47 keyboard");
    assert_eq!(validate(&en(), &reply(TITLE, &dodgy)).unwrap().en.unwrap().lead, "");
    assert!(
        validate(&en(), &reply(TITLE, "short"))
            .unwrap()
            .en
            .unwrap()
            .lead
            .is_empty()
    );
    assert!(validate(&en(), &reply(TITLE, LEAD).replace("false", "\"false\"")).is_err());
    assert!(
        validate(
            &en(),
            &reply(TITLE, LEAD).replace("false", "false,\"html\":\"ignored\"")
        )
        .is_err()
    );
}

#[test]
fn reject_unsupported_claims_echoes_and_unsafe_markup() {
    for title in [
        "Codex released a hidden menu",
        "My favorite hidden Codex menu",
        "Codex has 12 hidden shortcuts",
        "How to use the hidden menu in ChatGPT",
        "Google tests the hidden Codex menu",
        "An unrelated article about planets",
        "Как найти меню в Codex",
        "Hidden Codex menu at 22:00",
        "Hidden Codex menu on March 2",
        "Hidden Codex menu today",
        "🔥 Hidden Codex menu",
        "Codex menu at example.com",
        "Hidden Codex menu\nnext",
        "Hidden Codex <em>menu</em>",
        "Hidden Codex menu #tips",
        "I FOUND A HIDDEN MENU IN CODEX!",
    ] {
        assert_eq!(validate(&en(), &reply(title, "")).unwrap(), Edits::default(), "{title}");
    }
    let rumor = Originals {
        ru: None,
        en: Some("Rumor: has Codex released a new hidden menu? https://example.com/47".into()),
    };
    for title in [
        "Codex released its hidden menu",
        "Hidden Codex menu details",
        "Rumor: 47 hidden Codex menus",
    ] {
        assert_eq!(
            validate(&rumor, &reply(title, "")).unwrap(),
            Edits::default(),
            "{title}"
        );
    }
}

#[test]
fn a_forecast_is_not_evidence_that_the_author_got_it_right() {
    let post = Originals {
        ru: Some("Я уверен, что OpenAI сбросит лимиты на Рождество".into()),
        en: Some("I think OpenAI will reset usage limits at Christmas".into()),
    };
    let answer = json!({
        "ru":suggestion("Со сбросом лимитов OpenAI на Рождество я угадал",""),
        "en":suggestion("I called the OpenAI Christmas usage limit reset","")
    });
    assert_eq!(validate(&post, &answer.to_string()).unwrap(), Edits::default());
}

#[test]
fn a_separate_setting_tip_does_not_make_an_observed_change_speculative() {
    let report = "Тестовый черновик. В Solo Publisher поменял порядок превью. \
                  Раньше я дважды видел один и тот же текст: сначала для Telegram, потом для Threads. \
                  Теперь сначала вижу русский и английский посты для соцсетей, а ниже — обе версии для сайта.";
    let post = format!("{report} Если отключить сайт до просмотра, текст в редактор не уходит.");
    let accepts = |body: &str, title: &str| {
        checks::accept(
            body,
            Suggestion {
                title: title.into(),
                lead: String::new(),
                review: false,
            },
            true,
        )
        .is_some()
    };
    let title = "В Solo Publisher поменялся порядок превью";
    assert!(accepts(report, title));
    assert!(accepts(&post, title));
    assert!(accepts(&post, "Как изменился порядок превью в Solo Publisher"));
    assert!(!accepts(&post, "Текст для сайта не уходит в редактор"));
    assert!(!accepts(&format!("{report} Если правильно понял."), title));
    assert!(!accepts(&format!("Возможно, {post}"), title));
    assert!(!accepts(
        &format!("{report} Если отключить сайт, порядок превью поменяется."),
        title
    ));
    assert!(!accepts(
        &format!("{report} Если включить сайт, появятся 2 карточки."),
        "В Solo Publisher поменялся порядок превью: 2"
    ));
    assert!(!accepts("В Solo Publisher вижу порядок превью.", title));
    assert!(!accepts("В Solo Publisher хочу поменять порядок превью.", title));
    assert!(!accepts("В Solo Publisher не поменял порядок превью.", title));
    assert!(!accepts(
        "В Solo Publisher хочу поменять превью.",
        "В Solo Publisher изменилось превью"
    ));
    assert!(accepts(
        "В Solo Publisher поменял превью.",
        "В Solo Publisher изменилось превью"
    ));
}

#[test]
fn retain_limits_negation_and_uncertainty_in_both_languages() {
    for (ru, body, safe, distortion) in [
        (
            false,
            "Opus beats Astra in almost every benchmark.",
            "How Opus compares to Astra in benchmarks",
            "Opus beats Astra in every benchmark",
        ),
        (
            true,
            "Модель Opus обходит Astra почти по всем бенчмаркам.",
            "Opus и Astra в сравнении по бенчмаркам",
            "Opus обходит Astra по всем бенчмаркам",
        ),
        (
            false,
            "The Codex discount is up to 25% on this plan.",
            "How the Codex plan discount works",
            "Codex plan discount of 25%",
        ),
        (
            true,
            "Скидка на подписку Codex составляет до 25%.",
            "Скидка до 25% на подписку Codex",
            "Скидка 25% на подписку Codex",
        ),
        (
            false,
            "Claude made a film in Blender. No video generators were used.",
            "How Claude made a film with Blender",
            "Claude made the film using video generators",
        ),
        (
            true,
            "Claude снял фильм в Blender без генераторов видео.",
            "Как Claude снял фильм в Blender",
            "Как Claude снял фильм с генератором видео",
        ),
        (
            false,
            "If I understood the post, Tibo might reset Codex limits.",
            "Will Tibo reset the Codex limits?",
            "Tibo reset the Codex limits",
        ),
        (
            true,
            "Если правильно понял пост, Тибо сбросил лимиты Codex.",
            "Тибо сбросил лимиты в Codex?",
            "Тибо сбросил лимиты в Codex",
        ),
    ] {
        let accepts = |title: &str| {
            checks::accept(
                body,
                Suggestion {
                    title: title.into(),
                    lead: String::new(),
                    review: false,
                },
                ru,
            )
            .is_some()
        };
        assert!(accepts(safe), "{safe}");
        assert!(!accepts(distortion), "{distortion}");
    }
}

#[test]
fn shared_words_do_not_license_a_new_fact_or_a_change_of_actor() {
    for (body, title) in [
        ("Opus beats Astra in testing.", "Astra beats Opus in testing"),
        ("They added xQc Easter eggs to Codex.", "xQc added Easter eggs to Codex"),
        ("New GPT reset confirmed.", "New GPT reset postponed"),
        (
            "Codex reset landed. Another one in 24 hours.",
            "Codex reset every 24 hours",
        ),
        (
            "Karpathy appears to have left Anthropic.",
            "Why did Karpathy leave Anthropic?",
        ),
        ("Opus 5.6 and Sonnet 5.5 are here.", "Opus 5.5 and Sonnet 5.6"),
        (
            "I asked Claude to build a film. It built the film.",
            "I built the film with Claude",
        ),
        (EN, "Hidden Codex menu. How to find it"),
    ] {
        let post = Originals {
            ru: None,
            en: Some(body.into()),
        };
        assert_eq!(validate(&post, &reply(title, "")).unwrap(), Edits::default(), "{title}");
    }
}

#[test]
fn studio_sign_in_survives_restart_but_a_stale_registration_is_not_vacant() {
    use siwc::store::PrivateFiles;
    let data = tempfile::tempdir().unwrap();
    let dir = account::directory(data.path());
    let provider = FakeProvider::new();
    let desktop = signed_in(&provider);
    let account_id = desktop.selected_account().unwrap().unwrap().id().clone();
    let wire = export(&desktop, &account_id).unwrap();
    let studio = || {
        Client::builder(
            AppName::new(APP).unwrap(),
            PrivateFiles::open(&dir).unwrap(),
            provider.transport(),
        )
        .build()
    };
    account::import(&studio(), &wire).unwrap();
    assert_eq!(status(data.path()).unwrap(), SignIn::Connected);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o077, 0);
        for file in std::fs::read_dir(&dir).unwrap() {
            assert_eq!(file.unwrap().metadata().unwrap().permissions().mode() & 0o077, 0);
        }
    }
    let fresh = studio();
    let id = fresh.selected_account().unwrap().unwrap().id().clone();
    assert!(fresh.sign_out(&id).unwrap().revocation_confirmed());
    assert_eq!(status(data.path()).unwrap(), SignIn::NeedsSignIn);
    assert!(account::import(&fresh, &wire).is_err());
    assert!(!fresh.forget(&id).unwrap().revocation_confirmed());
    assert_eq!(status(data.path()).unwrap(), SignIn::Disconnected);
    assert!(provider.plan_requests().is_empty());
}
