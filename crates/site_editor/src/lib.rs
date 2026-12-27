//! Complete site editions, independent of the social copy. A refusal, an
//! unsafe rewrite or an ambiguous link leaves that language's original intact.
mod account;
mod body;
mod checks;

use serde::{Deserialize, Serialize};
use serde_json::json;
use siwc::{AccountState, Canceller, Client, plan::ResponseRequest};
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
        let mut input = std::collections::BTreeMap::new();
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
    body: String,
    review: bool,
}

const PROMPT: &str = include_str!("instructions.txt");

/// A failure code can be journalled. Never log the account, source, answer,
/// authorization link, or remote error body.
pub type Result<T> = std::result::Result<T, &'static str>;

pub fn configured(data: &Path) -> bool {
    account::directory(data).is_dir()
}

pub async fn edit(data: &Path, originals: Originals) -> Result<Edits> {
    if !configured(data) {
        return Ok(Edits::default());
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

fn generate(client: &Client, originals: &Originals, stop: &Canceller) -> Result<Edits> {
    if originals.ru.is_none() && originals.en.is_none() {
        return Ok(Edits::default());
    }
    let Some(account) = client.selected_account().map_err(account::safe)? else {
        return Ok(Edits::default());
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

fn validate(originals: &Originals, output: &str) -> Result<Edits> {
    // Two full multilingual editions, including Unicode and JSON escaping.
    if output.len() > 256 * 1024 {
        return Err("site editor answer too large");
    }
    let answer: Response = serde_json::from_str(output).map_err(|_| "invalid site editor answer")?;
    let accepted = |original: &Option<Body>, candidate: Option<Suggestion>, ru| {
        let original = original.as_ref()?;
        let Suggestion { title, body, review } = candidate?;
        if review || !checks::headline(&original.text, &title, ru) || !body::faithful(&original.text, &body, &title, ru)
        {
            return None;
        }
        Some(Edition {
            title,
            body: original.rewritten(body)?,
        })
    };
    Ok(Edits {
        ru: accepted(&originals.ru, answer.ru, true),
        en: accepted(&originals.en, answer.en, false),
    })
}

#[cfg(test)]
mod tests;
