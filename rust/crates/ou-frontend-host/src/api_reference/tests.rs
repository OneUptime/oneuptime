use super::catalog::escape_html_attribute;
use super::kept::Kept;
use super::{ApiReferenceEngine, NOT_FOUND_PAGE};
use crate::docs::SUPPORTED_DOCS_LANGUAGES;
use crate::site_links::{ChatKind, ChatLink, DocsSiteLinks};
use axum::http::{header, HeaderMap, StatusCode};
use ou_security::http_guards::DEFAULT_REQUEST_BODY_BYTES;
use ou_wire::{DEFAULT_LIMIT, LIMIT_MAX};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// The reference with the repository's own words.
fn engine() -> ApiReferenceEngine {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/App/FeatureSet/APIReference/Static");
    ApiReferenceEngine::new("https://oneuptime.example.com", false, Some(root))
}

#[test]
fn escape_html_attribute_escapes_all_attribute_special_chars() {
    assert_eq!(
        escape_html_attribute(r#"A & B <tag> "quoted" 'single'"#),
        "A &amp; B &lt;tag&gt; &quot;quoted&quot; &#39;single&#39;"
    );
    assert_eq!(
        escape_html_attribute("Database resource `Monitor` served at `/api/monitor`."),
        "Database resource `Monitor` served at `/api/monitor`."
    );
}

#[tokio::test]
async fn render_page_html_handles_teams_other_chat_and_unknown_pages() {
    let engine = engine();
    for (kind, title) in [
        (ChatKind::MicrosoftTeams, "Microsoft Teams"),
        (ChatKind::Other, "Chat"),
    ] {
        let links = DocsSiteLinks {
            chat: Some(ChatLink {
                url: "https://chat.example.test".to_string(),
                kind,
                is_one_uptime: false,
            }),
            support_url: Some("https://support.example.test".to_string()),
            is_github_shown: false,
        };
        let html = engine
            .render_page_html("en", "introduction", Some(&links))
            .await
            .unwrap_or_default();
        assert!(html.contains(r#"href="https://chat.example.test""#));
        assert!(html.contains(title), "{title}");
        assert!(html.contains(r#"href="https://support.example.test""#));
        assert!(!html.contains("data-reference-github"));
    }
    assert!(engine
        .render_page_html("en", "does-not-exist", None)
        .await
        .is_none());
    engine.page_cache.invalidate_all();
    engine.page_cache.run_pending_tasks().await;
}

/// The words between a page's tags, without its styles and scripts.
fn words_of(html: &str) -> String {
    let mut words = String::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        words.push_str(&rest[..open]);
        words.push(' ');
        rest = &rest[open..];
        for (tag, end) in [("<style", "</style>"), ("<script", "</script>")] {
            if rest.starts_with(tag) {
                rest = rest.split_once(end).map_or("", |(_, after)| after);
            }
        }
        rest = rest.split_once('>').map_or("", |(_, after)| after);
    }
    words.push_str(rest);
    words
}

/// A key of the words that no language has is drawn as it is: `pages.errors.title`.
fn keys_left_in(words: &str) -> Vec<&str> {
    let is_key = |word: &&str| {
        ["ui.", "pages."].iter().any(|group| {
            word.strip_prefix(group)
                .is_some_and(|name| name.starts_with(|c: char| c.is_ascii_lowercase()))
        })
    };
    words.split_whitespace().filter(is_key).collect()
}

#[tokio::test]
async fn every_kind_of_page_is_written_in_every_language() {
    let engine = engine();
    let guides = super::guides::guides_of(false).map(|guide| guide.slug);
    let others = [
        NOT_FOUND_PAGE,
        "monitor-steps",
        "monitor",
        "logs",
        "on-call-duty-policy-schedule",
    ];
    for page in guides.chain(others) {
        let mut drawn: Vec<(String, &str)> = Vec::new();
        for language in SUPPORTED_DOCS_LANGUAGES {
            let kept = engine.page(language.code, page, None).await;
            let html = kept.map(|kept| kept.body()).unwrap_or_default();
            let html = String::from_utf8(html).unwrap_or_default();
            assert!(
                html.contains(&format!(r#"<html lang="{}""#, language.code)),
                "{page} in {}",
                language.code
            );
            let words = words_of(&html);
            assert_eq!(keys_left_in(&words), Vec::<&str>::new(), "{page}");
            let same = drawn.iter().find(|(other, _)| *other == words);
            assert_eq!(
                same.map(|(_, other)| *other),
                None,
                "{page} in {}",
                language.code
            );
            drawn.push((words, language.code));
        }
    }
}

/// The whole numbers of `text`, in any language's digits and marks between thousands.
fn numbers_in(text: &str) -> BTreeSet<usize> {
    let digit = |c: &char| {
        let is_persian = ('\u{6f0}'..='\u{6f9}').contains(c);
        let value = is_persian.then(|| *c as u32 - 0x6f0);
        value.or(c.to_digit(10)).map(|value| value as usize)
    };
    let chars: Vec<char> = text.chars().collect();
    let digits_at = |at: usize| chars[at..].iter().map_while(digit).collect::<Vec<usize>>();
    let mut found = BTreeSet::new();
    let mut at = 0;
    while at < chars.len() {
        let mut digits = digits_at(at);
        at += digits.len().max(1);
        if digits.is_empty() {
            continue;
        }
        // Thousands: a mark, then three digits.
        while chars
            .get(at)
            .is_some_and(|c| ",.\u{66c}\u{a0}\u{202f} ".contains(*c))
            && digits_at(at + 1).len() == 3
        {
            digits.extend(digits_at(at + 1));
            at += 4;
        }
        found.insert(digits.iter().fold(0, |number, digit| number * 10 + digit));
    }
    found
}

#[test]
fn the_guides_name_the_limits_the_server_keeps_to() {
    assert_eq!(
        numbers_in("10; at most 10,000, 10.000, 10\u{a0}000 or \u{6f1}\u{6f2}, not 7 5"),
        BTreeSet::from([5, 7, 10, 12, 10_000])
    );
    let engine = engine();
    for language in SUPPORTED_DOCS_LANGUAGES {
        let numbers = |key: &str| numbers_in(&engine.words.text(language.code, key));
        for page in ["pagination", "model"] {
            let limits = numbers(&format!("pages.{page}.limitDescription"));
            for limit in [DEFAULT_LIMIT, LIMIT_MAX] {
                assert!(
                    limits.contains(&(limit as usize)),
                    "{page} in {}: {limits:?}",
                    language.code
                );
            }
        }
        assert_eq!(
            numbers("pages.errors.status413"),
            BTreeSet::from([DEFAULT_REQUEST_BODY_BYTES >> 20]),
            "{}",
            language.code
        );
    }
}

/// The server's own chat is linked for a signed-in reader alone: only that reader's browser may
/// keep the page.
#[test]
fn a_page_with_the_servers_own_chat_is_kept_by_its_reader_alone() {
    for (is_one_uptime, cache_control) in [
        (true, "public, max-age=300, stale-while-revalidate=86400"),
        (false, "private, no-cache"),
    ] {
        let links = DocsSiteLinks {
            chat: Some(ChatLink {
                url: "https://chat.example.test".to_string(),
                kind: ChatKind::Other,
                is_one_uptime,
            }),
            support_url: None,
            is_github_shown: true,
        };
        let answer = Kept::page("<p>", Some(&links)).answer(StatusCode::OK, &HeaderMap::new());
        let kept = answer.headers().get(header::CACHE_CONTROL);
        assert_eq!(
            kept.and_then(|value| value.to_str().ok()),
            Some(cache_control)
        );
    }
}
