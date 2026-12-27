//! The small, conservative subset of Signal Editor's blog checks suitable
//! for unattended publication. This is not a fact checker.
use super::{Intro, Suggestion};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

fn key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn echoes(s: &str, body: &str) -> bool {
    let candidate = key(s);
    candidate.is_empty() || key(body).contains(&candidate)
}

fn clean(s: &str, ru: bool, range: std::ops::RangeInclusive<usize>) -> bool {
    static UNSAFE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix) [\p{C}\p{Zl}\p{Zp}\p{Extended_Pictographic}\p{Regional_Indicator}<>@\#№\x60\[\]{}]
            | \*\* | www\. | \b[\w+-]+:// | \b[\w-]+\.(?:com|org|io|net|ru|dev|ai|me|app|co|xyz)\b
            | \b(?:мск|msk|московск\w*|utc|gmt|pt|pst|pdt|pm|noon|midnight|полдень|полночь)\b | \b\d{1,2}:\d\d\b
            | \b(?:january|february|march|april|june|july|august|september|october|november|december|
            январ[ьяе]|феврал[ьяе]|март[ае]?|апрел[ьяе]|ма[йяе]|ию[нл][ьяе]|август[ае]?|
            сентябр[ьяе]|октябр[ьяе]|ноябр[ьяе]|декабр[ьяе])\b | \bmay\s+\d | \b\d+(?:st|nd|rd|th)?\s+may\b
            | \b(?:я|мне|меня|мой|моя|моё|мои|мы|нам|нас|наш(?:и|а|е)?|i|me|my|mine|we|us|our|ours)\b
            | \b(?:через|вчера|завтра|сегодня|только\ что|сейчас|скоро|yesterday|tomorrow|today|right\ now|just\ now|soon)\b",
        ).unwrap()
    });
    static CYRILLIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Cyrillic}").unwrap());
    range.contains(&s.chars().count())
        && s.trim() == s
        && CYRILLIC.is_match(s) == ru
        && (ru || s.chars().any(|c| c.is_ascii_alphabetic()))
        && !s.contains("  ")
        && !UNSAFE.is_match(s)
}

// Only connecting words and neutral framing may be added. One unknown
// content word is enough to turn "reset" into "reset postponed".
static GLUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)^(?:a|an|in|on|to|is|it|at|as|of|if|by|the|and|but|for|its|was|are|has|had|can|did|have|with|without|
            from|into|about|what|where|why|which|who|when|how|many|long|does|this|that|their|your|
            will|would|could|might|there|like|find|between|these|another|next|inside|own|use|using|you|
            versions?|compares?|comparison|changes?|changed|works?|worked|together|alongside|kind|
            как|где|когда|почему|зачем|кто|что|како\w*|каки\w*|чем|чего|чтобы|будет|стало|для|вместе|без|это|
            его|если|про|или|вас|ждать|можно|известно|сколько|следующ\w*|этот|при|пока|так|найти|работает|
            верси[ияюей]|сравнение|сравнении|изменения)$",
    )
    .unwrap()
});

fn terms(s: &str) -> HashSet<String> {
    // The same completed change can be described with either verb. An
    // infinitive ("want to change") must not support a past-tense claim.
    static CHANGED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:измени|поменя)л(?:ся|[аои](?:сь)?)?$").unwrap());
    s.split(|c: char| !c.is_alphabetic())
        .filter(|t| t.chars().count() >= 3 && !GLUE.is_match(t))
        .map(|w| {
            if CHANGED.is_match(w) {
                "поменял".to_owned()
            } else {
                w.chars().take(5).collect::<String>().to_lowercase()
            }
        })
        .collect()
}

// Keep the scope of a negation: "no video generators" is not evidence
// that the author used one. Prefer the original when ambiguous.
fn negated(s: &str) -> HashSet<String> {
    static NEGATION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?ix)\b(?:без|нет|не|not|never|no|without)\b|n['’]t\b").unwrap());
    let mut negative = HashSet::new();
    for found in NEGATION.find_iter(s) {
        let phrase: String = s[found.end()..]
            .chars()
            .take(120)
            .take_while(|c| !".,!?;:\n".contains(*c))
            .collect();
        negative.extend(terms(&phrase.split_whitespace().take(4).collect::<Vec<_>>().join(" ")));
    }
    negative
}

fn qualified(s: &str, body: &str, candidate: &HashSet<String>) -> bool {
    static DOUBT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)\?|\b(?:возможно|похоже|предполага\w*|слух\w*|вероятно|судя|скоро|наверное|может|непонятно|
            ожида\w*|кажется|думаю|если|сможет|будет|may|might|could|seems?|rumou?rs?|unconfirmed|appears?\ to|
            looks\ like|if\ i|not\ sure|gonna|soon|will|going\ to|i\ think|i\ expect)\b",
        )
        .unwrap()
    });
    static LIMIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:почти|практически|almost|nearly)\b").unwrap());
    static ALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:все\w*|всё|all|every\w*)\b").unwrap());
    // A question mark is not enough: "Why did X leave?" asserts a departure.
    static PRESUMES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ix)\b(?:why|(?:how|when|where)\s+(?:did|has|was)|почему|зачем|как\s+именно)\b").unwrap()
    });
    if (DOUBT.is_match(body) && (!DOUBT.is_match(s) || PRESUMES.is_match(s)))
        || (LIMIT.is_match(body) && ALL.is_match(s) && !LIMIT.is_match(s))
    {
        return false;
    }
    let source_negatives = negated(body);
    let output_negatives = negated(s);
    source_negatives
        .intersection(candidate)
        .all(|t| output_negatives.contains(t))
        && output_negatives.is_subset(&source_negatives)
}

// A final, unrelated setting tip does not qualify an earlier observation.
// Remove it from *all* evidence, so it cannot lend names or numbers to the
// claim. Keep doubts, predictions and conditions about the same subject.
fn claim_evidence<'a>(body: &'a str, candidate: &HashSet<String>) -> &'a str {
    static TIP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)[.!]\s+если\s+(?:включить|выключить|отключить|нажать|выбрать|снять|переключить)\s+
            [^.!?\n,]+,\s+[^.!?\n]+[.!]?\s*\z",
        )
        .unwrap()
    });
    match TIP.find(body) {
        Some(tip) if candidate.is_disjoint(&terms(tip.as_str())) => &body[..tip.start()],
        _ => body,
    }
}

fn grounded(s: &str, body: &str) -> bool {
    static FACT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)\b\w+[\s-]\d+(?:\.\d+)+\b|
            (?:\b(?:up\s+to|at\s+least|more\s+than|less\s+than|до|от|более|менее)\s+)?[$€£₽¥]?\d+(?:[.,:]\d+)*(?:[%‰×]|[kmbxх]\b)?|
            \b(?:выш(?:ла|ел|ли|ло)|выпустил\w*|релиз\w*|запусти\w*|подтвер[дж]\w*|откры[лт]\w*|доступ\w*|
            обеща\w*|анонс\w*|официальн\w*|бесплатн\w*|заработал\w*|сбросил\w*|добавил\w*|отменил\w*|
            release[ds]?|launch(?:ed|es)?|roll(?:ed|ing)?\s+out|available|confirmed|official(?:ly)?|opens?|
            free|promised|announced|live|added|cancelled|now|guarantee\w*|permanent\w*|unlimited|always|forever|
            навсегда|безлимит\w*|гарант\w*|считаю|ошибся|поторопился|угадал\w*|оказался|предсказал\w*|
            больше\ всего|most|biggest|predicted|called|guessed|was\ right|was\ wrong)\b",
        ).unwrap()
    });
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:[A-Za-z][A-Za-z0-9._+-]*[A-Za-z0-9+]|[А-ЯЁ]{2,})\b").unwrap());
    let candidate = terms(s);
    let body = claim_evidence(body, &candidate);
    let evidence = terms(body);
    if candidate.len() < 2 || !candidate.is_subset(&evidence) || !qualified(s, body, &candidate) {
        return false;
    }
    let known: HashSet<_> = FACT.find_iter(body).map(|m| m.as_str().to_lowercase()).collect();
    if FACT.find_iter(s).any(|m| !known.contains(&m.as_str().to_lowercase())) {
        return false;
    }
    // Bag-of-words checks alone accept "B beats A" given "A beats B".
    // Keep an explicit actor attached to a comparison or release verb.
    static ATTRIBUTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)\b[\w.-]+(?:\s+\d+(?:\.\d+)*)?\s+(?:beats?|outperform\w*|wins?|released|launched|announced|added|
            обходит|обош[её]л\w*|победил\w*|опередил\w*|выпустил\w*|добавил\w*|запустил\w*|анонсировал\w*)\b",
        )
        .unwrap()
    });
    let attribution: HashSet<_> = ATTRIBUTION.find_iter(body).map(|m| m.as_str().to_lowercase()).collect();
    if ATTRIBUTION
        .find_iter(s)
        .any(|m| !attribution.contains(&m.as_str().to_lowercase()))
    {
        return false;
    }
    let names: HashSet<_> = NAME.find_iter(body).map(|m| m.as_str().to_lowercase()).collect();
    for token in NAME.find_iter(s) {
        let name = token.as_str();
        let distinctive = name.chars().skip(1).any(|c| c.is_uppercase() || c.is_ascii_digit())
            || (name.starts_with(char::is_uppercase) && !GLUE.is_match(name));
        if distinctive && !names.contains(&name.to_lowercase()) {
            return false;
        }
    }
    true
}

pub(super) fn accept(source: &str, candidate: Suggestion, ru: bool) -> Option<Intro> {
    static LINKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:https?://|www\.)\S+").unwrap());
    // The site stops its visible heading at the first sentence boundary.
    static SENTENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?]\s+").unwrap());
    let plain = LINKS.replace_all(source, " ");
    let source = plain.as_ref();
    let Suggestion {
        title,
        mut lead,
        review,
    } = candidate;
    if review
        || !clean(&title, ru, 10..=70)
        || SENTENCE.is_match(&title)
        || echoes(&title, source)
        || !grounded(&title, source)
    {
        return None;
    }
    // A useful title stands on its own. A weak lead must not disqualify it,
    // but neither should it be used as a fallback search description.
    if !lead.is_empty()
        && (!clean(&lead, ru, 80..=160)
            || key(&lead).contains(&key(&title))
            || SENTENCE.split(&lead).any(|line| echoes(line, source))
            || !grounded(&lead, source))
    {
        lead.clear();
    }
    Some(Intro { title, lead })
}
