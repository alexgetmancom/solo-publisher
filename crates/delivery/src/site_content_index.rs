//! The public pages a site cycle changed.

use std::collections::BTreeSet;

use db::BackendDb;
use domain::application::ports::Clock;
use foundation::config::Config;
use public_site::FeedReader;

/// `siteUrlsForIndexNow`: the canonical, visible pages of the publications
/// completed in this site cycle.
///
/// A reader of its own: the feed just changed under these publications, so a
/// cached one would be rebuilt anyway.
pub fn site_urls_for_index_now(
    db: &BackendDb,
    config: &Config,
    clock: &dyn Clock,
    publication_keys: &BTreeSet<String>,
) -> domain::Result<Vec<String>> {
    if publication_keys.is_empty() {
        return Ok(Vec::new());
    }
    let base = config
        .public_base_url
        .strip_suffix('/')
        .unwrap_or(&config.public_base_url);
    let feed = FeedReader::default().load(db, clock)?;
    Ok(feed
        .iter()
        .filter(|post| publication_keys.contains(&post.id))
        .flat_map(|post| {
            let id = post.post_id.to_string();
            let en = post
                .slug_en
                .as_deref()
                .filter(|_| post.has_en && !post.text_en.is_empty())
                .and_then(|slug| post_url(base, "", &id, slug));
            let ru = post
                .slug_ru
                .as_deref()
                .filter(|_| post.has_ru && !post.text_ru.is_empty())
                .and_then(|slug| post_url(base, "/ru", &id, slug));
            [en, ru]
        })
        .flatten()
        .collect())
}

fn post_url(base: &str, locale_prefix: &str, id: &str, stored_slug: &str) -> Option<String> {
    // Match alexgetman-site's Item::site_slug so the submitted URL serves the
    // post directly. The stored slug still identifies the historical feed item.
    let slug = stored_slug.trim_matches('-');
    let slug = if let Some((end, _)) = slug.char_indices().nth(64) {
        let prefix = &slug[..end];
        prefix
            .rsplit_once('-')
            .map_or(prefix, |(words, _)| words)
            .trim_end_matches('-')
    } else {
        slug
    };
    if slug.is_empty()
        || matches!(slug, "." | "..")
        || slug.contains(['/', '\\', '?', '#', '%'])
        || slug.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    Some(format!("{base}{locale_prefix}/posts/{id}/{slug}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://studio.example";

    #[test]
    fn index_now_uses_the_canonical_cursor_post_slug_in_both_languages() {
        assert_eq!(
            post_url(
                BASE,
                "",
                "161",
                "cursor-brand-may-disappear-after-the-spacex-acquisition-the-name-is-expected-to-",
            )
            .as_deref(),
            Some("https://studio.example/posts/161/cursor-brand-may-disappear-after-the-spacex-acquisition-the/"),
        );
        assert_eq!(
            post_url(
                BASE,
                "/ru",
                "161",
                "бренд-cursor-скоро-может-исчезнуть-после-покупки-компанией-spacex-название-плани",
            )
            .as_deref(),
            Some("https://studio.example/ru/posts/161/бренд-cursor-скоро-может-исчезнуть-после-покупки-компанией/"),
        );
    }

    #[test]
    fn index_now_preserves_unicode_slug_boundaries_and_skips_invalid_paths() {
        let long_word = "я".repeat(65);
        assert_eq!(
            post_url(BASE, "/ru", "2", &long_word),
            Some(format!("{BASE}/ru/posts/2/{}/", "я".repeat(64))),
        );
        assert_eq!(
            post_url(BASE, "/ru", "2", "--ёж--").as_deref(),
            Some("https://studio.example/ru/posts/2/ёж/"),
        );
        for invalid in [
            "",
            "---",
            ".",
            "..",
            "one/two",
            "slug?query",
            "slug%2fother",
            "two words",
        ] {
            assert_eq!(post_url(BASE, "", "2", invalid), None, "{invalid:?}");
        }
    }
}
