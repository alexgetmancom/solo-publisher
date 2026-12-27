//! Complete site editions, independent of the social copy. A refusal, an
//! unsafe rewrite or an ambiguous link leaves that language's original intact.
mod account;
mod body;
mod checks;

use serde::{Deserialize, Serialize};
use serde_json::json;
use siwc::{AccountState, Canceller, Client, plan::ResponseRequest};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

pub use account::{SignIn, connect, disconnect, export, status};
pub use content::site::{Body, Edition, Edits};

pub const APP: &str = "Solo Publisher";
pub const MODEL: &str = "gpt-6.3-astra";
pub const EFFORT: &str = "low";

/// Only the languages of the site jobs due in this batch, not the entire draft.
#[derive(Default)]
pub struct Originals {
    pub ru: Option<Body>,
    pub en: Option<Body>,
}

impl Originals {
    fn input(&self) -> Result<String> {
        #[derive(Serialize)]
        struct Source<'a> {
            text: &'a str,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            verbatim: Vec<&'a str>,
        }
        let mut input = BTreeMap::new();
        for (locale, body) in [("ru", &self.ru), ("en", &self.en)] {
            if let Some(body) = body {
                input.insert(
                    locale,
                    Source {
                        text: &body.text,
                        verbatim: body.verbatim(),
                    },
                );
            }
        }
        serde_json::to_string(&input).map_err(|_| "invalid site editor source")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    ru: Option<Suggestion>,
    en: Option<Suggestion>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Suggestion {
    title: String,
    #[serde(default)]
    alternate: String,
    body: String,
    review: bool,
}

// Only the checked edition enters the receipt. Fixed refusal codes let the
// operator distinguish a rejected answer from a transport or login failure
// without keeping the model response or the author's draft in the journal.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub edits: Edits,
    pub declined: BTreeMap<&'static str, &'static str>,
}

const PROMPT: &str = include_str!("instructions.txt");

/// A failure code can be journalled. Never log the account, source, answer,
/// authorization link, or remote error body.
pub type Result<T> = std::result::Result<T, &'static str>;

pub fn configured(data: &Path) -> bool {
    account::directory(data).is_dir()
}

pub async fn edit(data: &Path, originals: Originals) -> Result<Outcome> {
    if !configured(data) {
        return Ok(Outcome::default());
    }
    let data = data.to_owned();
    let stop = Canceller::new();
    let worker_stop = stop.clone();
    let task = tokio::task::spawn_blocking(move || generate(&account::client(&data)?, &originals, &worker_stop));
    // Include token renewal and provider-directed backoff in the same budget.
    match tokio::time::timeout(Duration::from_secs(30), task).await {
        Ok(result) => result.map_err(|_| "site editor worker failed")?,
        Err(_) => {
            stop.cancel();
            Err("site editor timed out")
        }
    }
}

fn generate(client: &Client, originals: &Originals, stop: &Canceller) -> Result<Outcome> {
    if originals.ru.is_none() && originals.en.is_none() {
        return Ok(Outcome::default());
    }
    let Some(account) = client.selected_account().map_err(account::safe)? else {
        return Ok(Outcome::default());
    };
    if account.state() != AccountState::SignedIn || !account.plan_use() {
        return Err("site editor sign-in required");
    }
    let input = originals.input()?;
    let request = ResponseRequest::from_json(
        &json!({
            "model": MODEL, "instructions":PROMPT, "reasoning":{"effort": EFFORT},
            "input":[{"role":"user","content":input}], "store":false, "stream":true
        })
        .to_string(),
    )
    .map_err(account::safe)?;
    // into_text discards partial streams. A cut-off answer is never JSON
    // we want to repair or retry at the expense of another plan request.
    let output = client
        .stream_response_cancellable(account.id(), &request, stop)
        .map_err(account::safe)?
        .into_text()
        .map_err(account::safe)?;
    validate(originals, &output)
}

fn checked(original: &Body, candidate: Option<Suggestion>, ru: bool) -> Result<Edition> {
    let Suggestion {
        title,
        alternate,
        body,
        review,
    } = candidate.ok_or("missing edition")?;
    if review {
        return Err("model declined");
    }
    body::check(&original.text, &body, ru)?;
    // A conservative second heading in the same response can salvage a
    // good rewrite. It must pass the very same checks as the first one.
    let title = [title, alternate]
        .into_iter()
        .find(|t| {
            checks::headline(&original.text, t, ru) && !body.lines().any(|line| checks::key(line) == checks::key(t))
        })
        .ok_or("headline")?;
    Ok(Edition {
        title,
        body: original.rewritten(body).ok_or("link or entity")?,
    })
}

fn validate(originals: &Originals, output: &str) -> Result<Outcome> {
    // Two full multilingual editions, including Unicode and JSON escaping.
    if output.len() > 256 * 1024 {
        return Err("site editor answer too large");
    }
    let answer: Response = serde_json::from_str(output).map_err(|_| "invalid site editor answer")?;
    let mut result = Outcome::default();
    for (locale, source, answer, accepted) in [
        ("ru", &originals.ru, answer.ru, &mut result.edits.ru),
        ("en", &originals.en, answer.en, &mut result.edits.en),
    ] {
        let Some(source) = source else { continue };
        match checked(source, answer, locale == "ru") {
            Ok(edition) => *accepted = Some(edition),
            Err(reason) => {
                result.declined.insert(locale, reason);
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
