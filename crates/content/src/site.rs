//! A site edition is a separate document, never a patch to the author's post.
use crate::Locale;
use crate::message::{Entity, entity_span};
use crate::thread::{LocalizedThreadPart, joined_thread};
use foundation::text::{utf16_len, utf16_to_byte};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edits {
    pub ru: Option<Edition>,
    pub en: Option<Edition>,
}

impl Edits {
    pub fn get(&self, locale: Locale) -> Option<&Edition> {
        match locale {
            Locale::Ru => self.ru.as_ref(),
            Locale::En => self.en.as_ref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edition {
    pub title: String,
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    pub text: String,
    pub entities: Vec<Entity>,
}

impl From<&str> for Body {
    fn from(text: &str) -> Self {
        Self {
            text: text.into(),
            entities: Vec::new(),
        }
    }
}

// Styling may be lost when a phrase is reworded, but a hidden destination,
// quoted code or a spoiler must never be attached to a different phrase.
fn required(entity: &Entity) -> bool {
    !matches!(
        entity.get("type").and_then(|v| v.as_str()),
        Some("bold" | "italic" | "underline" | "heading" | "list_item")
    )
}

impl Body {
    /// Preview and scheduled delivery must edit the same whole post. Never
    /// shorten a thread to fit: a rewrite would then replace the missing tail.
    pub fn from_thread<M>(text: &str, entities: &[Entity], thread: &[LocalizedThreadPart<M>]) -> Option<Self> {
        let (text, entities) = joined_thread(text, entities, thread);
        (10..=16_000)
            .contains(&text.trim().chars().count())
            .then_some(Self { text, entities })
    }

    fn label(&self, entity: &Entity) -> Option<&str> {
        let (offset, length) = entity_span(entity)?;
        let start = utf16_to_byte(&self.text, offset.try_into().ok()?)?;
        let end = utf16_to_byte(&self.text, offset.checked_add(length)?.try_into().ok()?)?;
        self.text.get(start..end).filter(|s| !s.is_empty())
    }

    /// Only visible text belongs in the model request. In particular, never
    /// send the URL behind a text link, a Telegram user object or an offset.
    pub fn verbatim(&self) -> Vec<&str> {
        self.entities
            .iter()
            .filter(|e| required(e))
            .filter_map(|e| self.label(e))
            .collect()
    }

    pub fn rewritten(&self, text: String) -> Option<Self> {
        let mut entities = Vec::new();
        for entity in &self.entities {
            let relocate = || {
                let phrase = self.label(entity)?;
                let at = text.find(phrase)?;
                // A unique substring is not always the same label: a link
                // on "AI" must not end up inside "OpenAI".
                let word = |c: char| c.is_alphanumeric() || c == '_';
                if self.text.find(phrase) != self.text.rfind(phrase)
                    || text.rfind(phrase)? != at
                    || (phrase.starts_with(word) && text[..at].ends_with(word))
                    || (phrase.ends_with(word) && text[at + phrase.len()..].starts_with(word))
                {
                    return None;
                }
                let mut moved = entity.clone();
                moved.insert("offset".into(), utf16_len(&text[..at]).into());
                Some(moved)
            };
            match relocate() {
                Some(moved) => entities.push(moved),
                None if required(entity) => return None,
                None => {}
            }
        }
        Some(Self { text, entities })
    }
}
