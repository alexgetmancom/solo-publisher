//! A rewrite needs room for natural phrasing. Compare the parts that should
//! not change, then require a recognizable source for each paragraph. These
//! are rejection rules, not a way to prove a paraphrase true.
use super::checks::{claims_supported, key, terms};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

fn literals(text: &str) -> Vec<&str> {
    // Keep quantities in order, including their sign, bounds, and units.
    // Changing a URL path, adding a handle or swapping two prices is not copyediting.
    static LITERAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?ix)
        (?:\b[\w+-]+://|\bwww\.|\b[\w-]+(?:\.[\w-]+)*\.[a-z]{2,}\b|[@\#])\S* |
        \b(?:UTC|GMT|PT|PST|PDT|MSK|МСК|today|tomorrow|yesterday|сегодня|вчера|завтра|
             monday|tuesday|wednesday|thursday|friday|saturday|sunday|
             january|february|march|april|june|july|august|september|october|november|december|
             январ[ьяе]|феврал[ьяе]|март[ае]?|апрел[ьяе]|ма[йяе]|ию[нл][ьяе]|август[ае]?|
             сентябр[ьяе]|октябр[ьяе]|ноябр[ьяе]|декабр[ьяе])\b |
        «[^»\n]+» | “[^”\n]+” | "[^"\n]+" |
        (?:\b(?:up\s+to|at\s+least|more\s+than|less\s+than|almost|nearly|about|over|under|
               до|от|около|более|менее|свыше|почти|примерно)\s+)?
        [~≈<>≤≥±]?[+\-−]?[$€£₽¥]?\d+(?:[.,:/\-]\d+)*
        (?:\s*(?:[%‰×$€£₽¥]|(?:[kmbxх]|[kmg]b|[кмг]б|ms|мс|usd|руб|тыс|млн|млрд|million|billion|
        seconds?|minutes?|hours?|days?|months?|years?|секунд\w*|минут\w*|час(?:а|ов)?|дней|день|дня|месяц\w*|лет|год[а-я]?)\b))?
        "#).unwrap()
    });
    LITERAL
        .find_iter(text)
        .map(|m| {
            m.as_str()
                .trim_end_matches(['.', ',', '!', '?', ';', ':', ')', '»', '"'])
        })
        .collect()
}

fn names(text: &str, ru: bool) -> HashSet<&str> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}][\p{L}\d_]*").unwrap());
    WORD.find_iter(text)
        .filter_map(|m| {
            let word = m.as_str();
            let special = word.chars().skip(1).any(|c| c.is_uppercase() || c.is_ascii_digit());
            let mid_sentence = text[..m.start()]
                .trim_end_matches([' ', '\t', '«', '"', '“', '('])
                .ends_with(|c: char| c.is_alphanumeric() || c == ',');
            (special
                || (ru && word.starts_with(|c: char| c.is_ascii_alphabetic()))
                || (mid_sentence && word.starts_with(char::is_uppercase) && word != "I"))
                .then_some(word)
        })
        .collect()
}

fn qualifiers(text: &str) -> [bool; 7] {
    static CONDITIONAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:если|if|unless)\b").unwrap());
    static TENTATIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?ix)\b(?:может|возможно|наверное|похоже|предполага\w*|вероятно|кажется|думаю|ожида\w*|слух\w*|непонятно|
        could|might|may|maybe|seems?|apparently|probably|rumou?rs?|unconfirmed|i\ think|i\ expect|looks\ like|appears?\ to|not\ sure)\b"
    ).unwrap()
    });
    static LIMIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:почти|практически|almost|nearly)\b").unwrap());
    static INTENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\b(?:хочу|хотел\w*|планир\w*|собираюсь|want(?:ed)?|plan(?:ned|ning)?\s+to|going\s+to|hope\s+to)\b",
        )
        .unwrap()
    });
    static PLURAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:мы|наш[аиу]?|нам|нас|we|our|ours|us)\b").unwrap());
    static FUTURE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:will|shall|буду|будет|будут|будем|будешь|будете)\b|['’]ll\b").unwrap());
    static PERSONAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:i|me|my|mine|myself)\b").unwrap());
    [
        CONDITIONAL.is_match(text),
        TENTATIVE.is_match(text),
        LIMIT.is_match(text),
        INTENT.is_match(text),
        PLURAL.is_match(text),
        FUTURE.is_match(text),
        PERSONAL.is_match(text),
    ]
}

// Keep a setting tip tied to the same action and timing. A warning about
// disabling before preview does not apply to enabling after preview.
fn conditions(text: &str) -> Vec<[bool; 4]> {
    static IF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:если|if|unless)\b").unwrap());
    static BEFORE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:до|перед|заранее|прежде|before|prior to|ahead of)\b").unwrap());
    static AFTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:после|after)\b").unwrap());
    static ENABLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:включ\w*|enabl\w*|(?:turn|switch)(?:s|ed|ing)?(?: \w+){0,3} on)\b").unwrap()
    });
    static DISABLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:выключ\w*|отключ\w*|снять галочку|сним\w* галоч\w*|disabl\w*|(?:turn|switch)(?:s|ed|ing)?(?: \w+){0,3} off|uncheck\w*|deselect\w*)\b").unwrap()
    });
    IF.find_iter(text)
        .map(|m| {
            let clause = text[m.end()..]
                .split(['.', '!', '?', ';', '\n'])
                .next()
                .unwrap_or_default();
            [
                BEFORE.is_match(clause),
                AFTER.is_match(clause),
                ENABLE.is_match(clause),
                DISABLE.is_match(clause),
            ]
        })
        .collect()
}

fn negatives(text: &str) -> Vec<HashSet<String>> {
    static NEGATION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:не|нет|никогда|без|no|never|not|without)\b|n['’]t\b").unwrap());
    text.split(['.', '!', '?', ';', '\n', ','])
        .filter(|clause| NEGATION.is_match(clause))
        .map(terms)
        .collect()
}

pub(super) fn check(source: &str, body: &str, ru: bool) -> super::Result<()> {
    static UNSAFE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"[\p{Cc}&&[^\n]]|[\p{Zl}\p{Zp}\u{200B}\u{202A}-\u{202E}\u{2066}-\u{2069}\u{FEFF}]|</?[a-zA-Z!]|[*]{2}|\x60{3}|\]\("
    ).unwrap()
    });
    static CYRILLIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Cyrillic}").unwrap());
    let before = source.chars().count();
    let after = body.chars().count();
    if !(10..=20_000).contains(&after)
        || after * 2 < before
        || after > before * 3 / 2 + 24
        || body.trim() != body
        || UNSAFE.is_match(body)
        || body.contains("\n\n\n")
        || CYRILLIC.is_match(body) != ru
    {
        return Err("body format or length");
    }
    if literals(body) != literals(source) {
        return Err("literal or quote");
    }
    if qualifiers(body) != qualifiers(source) {
        return Err("voice or qualification");
    }
    if conditions(source) != conditions(body) {
        return Err("condition");
    }
    if !claims_supported(body, source) {
        return Err("claim or actor");
    }
    let old = key(source);
    let new = key(body);
    if new.contains(&old) || old.contains(&new) {
        return Err("echo");
    }

    // Proper names may move from sentence-initial to medial or vice versa.
    // Avoid counting an ordinary sentence opener as a new person.
    let has_names = |a: &str, b: &str| {
        let words: HashSet<_> = b.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
        names(a, ru).is_subset(&words)
    };
    if !has_names(source, body) || !has_names(body, source) {
        return Err("name");
    }
    let original_negatives = negatives(source);
    let rewritten_negatives = negatives(body);
    if original_negatives.len() != rewritten_negatives.len()
        || original_negatives
            .iter()
            .zip(&rewritten_negatives)
            .any(|(a, b)| a != b && a.is_disjoint(b))
    {
        return Err("negation");
    }
    let original = terms(source);
    let edited = terms(body);
    let common = original.intersection(&edited).count();
    if common < 2 || common * 3 < original.len().max(edited.len()) {
        return Err("body overlap");
    }
    if body
        .split("\n\n")
        .any(|p| terms(p).is_disjoint(&original) && !source.contains(p))
    {
        return Err("unsupported paragraph");
    }
    Ok(())
}
