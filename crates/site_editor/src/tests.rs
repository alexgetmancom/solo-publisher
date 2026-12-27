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
const EDITED: &str =
    "In Codex I found a hidden menu.\n\nIt shows keyboard shortcuts to switch between local projects without a mouse.";
const REWRITTEN_RU: &str = "Нашёл в Codex скрытое меню.\n\nВ нём — сочетания клавиш для переключения между проектами.";

fn en() -> Originals {
    Originals {
        ru: None,
        en: Some(EN.into()),
    }
}

fn suggestion(title: &str, body: &str) -> serde_json::Value {
    json!({"title":title,"body":body,"review":false})
}

fn reply(title: &str, body: &str) -> String {
    json!({"en":suggestion(title,body)}).to_string()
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
    let json = json!({"en":suggestion(TITLE,EDITED), "ru":suggestion("Где в Codex найти скрытое меню","")});
    provider.push_response(FakeResponse::text(&[&json.to_string()]));
    let result = generate(&studio, &en(), &Canceller::new()).unwrap().edits;
    assert!(result.ru.is_none());
    assert_eq!(
        result.en.unwrap(),
        Edition {
            title: TITLE.into(),
            body: EDITED.into()
        }
    );
    let requests = provider.plan_requests();
    assert_eq!(requests.len(), 1);
    let request: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["reasoning"]["effort"], "low");
    assert_eq!(request["store"], false);
    assert_eq!(request["stream"], true);
    assert_eq!(request["input"][0]["content"], json!({"en":{"text":EN}}).to_string());
}

#[tokio::test]
async fn dormant_until_sign_in_and_never_uses_an_empty_batch() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(status(dir.path()).unwrap(), SignIn::Disconnected);
    assert_eq!(edit(dir.path(), en()).await.unwrap(), Outcome::default());
    assert!(!configured(dir.path()));
    let provider = FakeProvider::new();
    assert_eq!(
        generate(&client(&provider), &en(), &Canceller::new()).unwrap(),
        Outcome::default()
    );
    assert_eq!(
        generate(&signed_in(&provider), &Originals::default(), &Canceller::new()).unwrap(),
        Outcome::default()
    );
    assert!(provider.plan_requests().is_empty());
}

#[test]
fn partial_or_refused_responses_do_not_leak_or_retry() {
    let provider = FakeProvider::new();
    let c = signed_in(&provider);
    provider.push_response(FakeResponse::stream().delta(&reply(TITLE, EDITED)).interrupted());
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
fn one_request_can_replace_both_bodies_without_translating_between_them() {
    let provider = FakeProvider::new();
    let studio = signed_in(&provider);
    let originals = Originals {
        ru: Some(RU.into()),
        ..en()
    };
    let answer = json!({
        "ru":suggestion("Где в Codex найти скрытое меню",REWRITTEN_RU),
        "en":suggestion(TITLE,EDITED)
    });
    provider.push_response(FakeResponse::text(&[&answer.to_string()]));
    let edits = generate(&studio, &originals, &Canceller::new()).unwrap().edits;
    assert_eq!(edits.ru.unwrap().body.text, REWRITTEN_RU);
    assert_eq!(edits.en.unwrap().body.text, EDITED);
    assert_eq!(provider.plan_requests().len(), 1);
    assert_eq!(originals.ru.unwrap().text, RU);
    assert_eq!(originals.en.unwrap().text, EN);
}

#[test]
fn alternate_heading_cannot_override_a_body_refusal_or_relax_a_title_check() {
    let mut answer =
        json!({"en":{"title":"The hidden Codex menu just launched","alternate":TITLE,"body":EDITED,"review":false}});
    let accepted = validate(&en(), &answer.to_string()).unwrap();
    assert_eq!(accepted.edits.en.unwrap().title, TITLE);
    assert!(accepted.declined.is_empty());
    answer["en"]["alternate"] = json!("Confirmed release of hidden menu");
    let declined = validate(&en(), &answer.to_string()).unwrap();
    assert_eq!(declined.edits, Edits::default());
    assert_eq!(declined.declined, BTreeMap::from([("en", "headline")]));
    answer["en"]["alternate"] = json!(TITLE);
    answer["en"]["body"] = json!(EDITED.replace("keyboard", "37 keyboard"));
    let declined = validate(&en(), &answer.to_string()).unwrap();
    assert_eq!(declined.edits, Edits::default());
    assert_eq!(declined.declined, BTreeMap::from([("en", "literal or quote")]));
    answer["en"]["review"] = true.into();
    let declined = validate(&en(), &answer.to_string()).unwrap();
    assert_eq!(declined.declined, BTreeMap::from([("en", "model declined")]));
}

#[test]
fn a_rejected_body_disables_only_its_own_edition() {
    let both = Originals {
        ru: Some(RU.into()),
        ..en()
    };
    let title = "Где в Codex найти скрытое меню";
    let mut result = json!({"ru":suggestion(title,REWRITTEN_RU),"en":suggestion(TITLE,EDITED)});
    result["en"]["review"] = true.into();
    let edits = validate(&both, &result.to_string()).unwrap().edits;
    assert!(edits.en.is_none());
    assert_eq!(edits.ru.unwrap().title, title);
    for bad in [
        EDITED.replace("keyboard", "47 keyboard"),
        "short".to_string(),
        EN.to_string(),
    ] {
        assert!(validate(&en(), &reply(TITLE, &bad)).unwrap().edits.en.is_none());
    }
    assert!(validate(&en(), &reply(TITLE, EDITED).replace("false", "\"false\"")).is_err());
    assert!(
        validate(
            &en(),
            &reply(TITLE, EDITED).replace("false", "false,\"html\":\"ignored\"")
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
        assert_eq!(
            validate(&en(), &reply(title, EDITED)).unwrap().edits,
            Edits::default(),
            "{title}"
        );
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
        assert!(
            !checks::headline(&rumor.en.as_ref().unwrap().text, title, false),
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
    assert!(!checks::headline(
        &post.ru.unwrap().text,
        "Со сбросом лимитов OpenAI на Рождество я угадал",
        true
    ));
    assert!(!checks::headline(
        &post.en.unwrap().text,
        "I called the OpenAI Christmas usage limit reset",
        false
    ));
}

#[test]
fn a_separate_setting_tip_does_not_make_an_observed_change_speculative() {
    let report = "Тестовый черновик. В Solo Publisher поменял порядок превью. \
                  Раньше я дважды видел один и тот же текст: сначала для Telegram, потом для Threads. \
                  Теперь сначала вижу русский и английский посты для соцсетей, а ниже — обе версии для сайта.";
    let post = format!("{report} Если отключить сайт до просмотра, текст в редактор не уходит.");
    let accepts = |body: &str, title: &str| checks::headline(body, title, true);
    let title = "В Solo Publisher поменялся порядок превью";
    let edited = "Поменял порядок превью в Solo Publisher.\n\nРаньше я дважды видел один и тот же текст — сначала для Telegram, потом для Threads. Теперь вижу сначала посты для соцсетей на русском и английском, а под ними — обе версии для сайта.\n\nЕсли отключить сайт до просмотра, текст не уходит в редактор.";
    let source = Originals {
        ru: Some(post.as_str().into()),
        en: None,
    };
    let response = json!({"ru":suggestion(title,edited)});
    let edition = validate(&source, &response.to_string()).unwrap().edits.ru.unwrap();
    assert_eq!(edition.body.text, edited);
    assert_eq!(source.ru.unwrap().text, post);
    for changed in [
        edited.replace("не уходит", "уходит"),
        edited.replace("Threads", "другой соцсети"),
        edited.replace("Telegram", "Telegram и Bluesky"),
        edited.replace("до просмотра", "после 20:00"),
        edited.replace("до просмотра", "после просмотра"),
        edited.replace("отключить сайт", "включить сайт"),
    ] {
        assert!(body::check(&post, &changed, true).is_err(), "{changed}");
    }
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
fn a_complete_english_rewrite_keeps_the_condition_and_the_authors_perspective() {
    let post = "Release notes. In Boardroom I changed the preview order. Before, I saw the same text twice: first for Mastodon, then for LinkedIn. Now I see the French and Spanish posts for social media first, and below that both versions for the blog. If you disable the blog before viewing, the text doesn't go to the editor.";
    let title = "The preview order changed in Boardroom";
    let edited = "I changed the order of previews in Boardroom.\n\nI used to see the same text twice, first for Mastodon and then for LinkedIn. Now I see the French and Spanish social posts first, with both blog versions below them.\n\nIf you turn off the blog before previewing, the text never goes to the editor.";
    assert!(checks::headline(post, title, false));
    assert!(body::check(post, edited, false).is_ok());
    assert!(
        body::check(
            post,
            &edited.replace("you turn off the blog", "the blog is turned off"),
            false
        )
        .is_ok()
    );
    assert_eq!(
        body::check(
            post,
            &edited.replace("you turn off the blog", "the blog is switched on"),
            false
        ),
        Err("condition")
    );
    assert!(body::check(post, &edited.replace("turn off the blog", "turn the blog off"), false).is_ok());
    assert!(body::check(post, &edited.replace("If you", "When you"), false).is_err());
    assert!(body::check(post, &edited.replace("turn off", "turn on"), false).is_err());
    assert!(body::check(post, &edited.replace("before previewing", "after previewing"), false).is_err());
}

#[test]
fn changes_of_fact_bound_certainty_links_or_markup_keep_the_original() {
    for (before, after) in [
        ("Opus beats Astra in testing.", "In testing, Astra beats Opus."),
        (
            "I saw Opus 5.6 and Sonnet 5.5 in the list.",
            "On the list I saw Sonnet 5.6 and Opus 5.5.",
        ),
        (
            "The Codex discount is up to 25% on this plan.",
            "On this plan the Codex discount is 25%.",
        ),
        (
            "I paid $12 for the Codex subscription.",
            "For the Codex subscription I paid €12.",
        ),
        ("I might get the new Codex menu.", "The new Codex menu is what I get."),
        (
            "I want to change the preview order in Codex.",
            "In Codex I changed the preview order.",
        ),
        (
            "I will change the preview order in Codex.",
            "In Codex I changed the preview order.",
        ),
        (
            "I tested the preview order in Codex.",
            "The author tested the preview order in Codex.",
        ),
        ("I found the Codex menu on Monday.", "On Friday I found the Codex menu."),
        (
            "I read «Codex for the web» in the menu.",
            "In the menu I read «Codex on the web».",
        ),
        (
            "I saw the name of the new model in Codex.",
            "In Codex the new model is now available.",
        ),
        (
            "I found the Codex menu on https://example.test/one.",
            "On https://example.test/two I found the Codex menu.",
        ),
        (
            EN,
            "In Codex I found a hidden menu. Visit example.org for switching projects without a mouse.",
        ),
        (
            EN,
            "In Codex I found a hidden menu. <b>Try switching projects without a mouse.</b>",
        ),
        (
            EN,
            "In Codex I found a hidden menu. **Keyboard shortcuts** switch between projects without a mouse.",
        ),
        (
            EN,
            "In Codex I found a hidden menu.\n\nMy neighborhood has lovely trees.\n\nSwitch projects without a mouse.",
        ),
        (EN, EN),
    ] {
        assert!(body::check(before, after, false).is_err(), "{after}");
    }
    assert!(body::check(EN, &format!("A hidden menu in Codex.\n\n{EN}"), false).is_err());
}

#[test]
fn hidden_destinations_stay_local_and_only_follow_unique_visible_phrases() {
    let mut source = en();
    let original = source.en.as_mut().unwrap();
    let link =
        json!({"type":"text_link","url":"https://example.test/private","offset":EN.find("Codex").unwrap(),"length":5});
    original.entities.push(link.as_object().unwrap().clone());
    let input = source.input().unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&input).unwrap(),
        json!({"en":{"text":EN,"verbatim":["Codex"]}})
    );
    let moved = format!("😀 {EDITED}");
    let result = validate(&source, &reply(TITLE, &moved)).unwrap().edits.en.unwrap();
    assert_eq!(result.body.entities[0]["url"], link["url"]);
    assert_eq!(result.body.entities[0]["offset"], "😀 In ".encode_utf16().count());
    let ambiguous = EDITED.replace("a hidden menu", "a hidden Codex menu");
    assert!(validate(&source, &reply(TITLE, &ambiguous)).unwrap().edits.en.is_none());
    assert!(
        source
            .en
            .as_ref()
            .unwrap()
            .rewritten(EDITED.replace("Codex", "Other"))
            .is_none()
    );
    assert!(
        source
            .en
            .as_ref()
            .unwrap()
            .rewritten(EDITED.replace("Codex", "OpenCodex"))
            .is_none()
    );
}

#[test]
fn long_editions_are_complete_or_rejected_not_truncated() {
    let numbered = |text: &str| {
        (1..=42)
            .map(|n| format!("{n}. {text}"))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let post = numbered(EN);
    let result = numbered(EDITED);
    let source = Originals {
        ru: None,
        en: Some(post.as_str().into()),
    };
    assert!(result.len() > 4096);
    assert_eq!(
        validate(&source, &reply(TITLE, &result))
            .unwrap()
            .edits
            .en
            .unwrap()
            .body
            .text,
        result
    );
    assert!(validate(&source, &reply(TITLE, EDITED)).unwrap().edits.en.is_none());
    assert!(validate(&source, &" ".repeat(256 * 1024 + 1)).is_err());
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
        let accepts = |title: &str| checks::headline(body, title, ru);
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
        assert!(!checks::headline(body, title, false), "{title}");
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
