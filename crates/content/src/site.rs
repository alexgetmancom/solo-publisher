//! The website opening is separate from the author's text. The Telegram
//! preview and the public feed must compose it in exactly the same order.
use crate::Locale;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edits {
    pub ru: Option<Intro>,
    pub en: Option<Intro>,
}

impl Edits {
    pub fn get(&self, locale: Locale) -> Option<&Intro> {
        match locale {
            Locale::Ru => self.ru.as_ref(),
            Locale::En => self.en.as_ref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intro {
    pub title: String,
    pub lead: String,
}

impl Intro {
    pub fn prefix(&self) -> String {
        if self.lead.is_empty() {
            format!("{}\n\n", self.title)
        } else {
            format!("{}\n\n{}\n\n", self.title, self.lead)
        }
    }
}
