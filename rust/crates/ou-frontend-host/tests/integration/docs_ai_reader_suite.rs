//! The docs as Ask AI and the MCP server's `search_docs` and `read_docs` read them
//! (`src/docs/ai_reader.rs`), held to Node's tests of the reader it ports, as they were at
//! 9d77202ce4e (`packages/App/Tests/FeatureSet/Docs`: AIDocsReader.test.ts,
//! AIDocsReaderSearchWords.test.ts, AIDocsReaderIndexCache.test.ts, DocsIndexRealDocs.test.ts,
//! AskAiHowDoIRetrieval.test.ts, DocsSearchWords.test.ts and the code identifiers of
//! DocsThemeAndCodeSearch.test.ts), over the docs in this repository: the words a question and
//! a page are compared by, the ranking, every docs language's index, the questions Ask AI was
//! held to in every language (`fixtures/docs_ai_questions.json`), a page read whole, and how
//! long a language's index is kept.
//!
//! What only the docs site's own search box reads is held to its tests in
//! `docs_search_suite.rs`. Not ported: the size of an index in memory, which Node measured with its
//! garbage collector.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use ou_frontend_host::docs::ai_index::{
    DocsAiLanguageIndex, DocsIndexBuilder, DocsIndexPageInput, DocsIndexSectionInput,
    DocsIndexedSection, IN_PAGE_HEADINGS, IN_PAGE_SUMMARY, IN_PAGE_TITLE,
};
use ou_frontend_host::docs::ai_markdown::{
    split_docs_body, strip_inline_markdown, summarize_docs_page,
};
use ou_frontend_host::docs::ai_reader::{
    build_docs_ai_index, compounds_of, cut_question_words, extract_docs_code_identifiers,
    normalize_docs_page, rank, read_question, split_docs_words, split_question_words,
    stem_docs_word, tokenize_for_docs, tokenize_query_for_docs, DocsAiIndexBuilder, DocsAiReader,
    DocsAiSearchHit, DocsAiSection, DocsAiSource, DocsStemmer, DOCS_INDEX_IDLE,
    DOCS_INDEX_IDLE_CHECK, DOCS_INDEX_TTL, GLOSSARY_PAGE,
};
use ou_frontend_host::docs::search_words::{
    docs_search_question_phrases, docs_search_question_words, docs_search_separable_particles,
    docs_search_synonyms, fold_docs_search_word, is_docs_search_compounding_language,
    typo_allowance, within_edit_distance, DocsSearchSynonym, DocsVocabulary, DocsVocabularyMatch,
};
use ou_frontend_host::docs::{
    slugify_markdown_heading, DocsContentStore, DocsLocaleStrings, DocsNavGroup, DocsNavLink,
    DocsPlaceholderContext, SUPPORTED_DOCS_LANGUAGES,
};
use ou_frontend_host::repo_docs::read_docs_nav_ts;
use ou_frontend_host::testing::docs::{repo_docs_ai_source, repo_docs_nav, repo_docs_root};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::json;

pub(super) type TestResult = Result<(), Box<dyn Error>>;

pub(super) fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_string()).collect()
}

fn holds_all(found: &[String], words: &[&str]) -> bool {
    words.iter().all(|word| found.iter().any(|f| f == word))
}

fn languages() -> impl Iterator<Item = &'static str> {
    SUPPORTED_DOCS_LANGUAGES
        .iter()
        .map(|language| language.code)
}

fn pages_of(hits: &[DocsAiSearchHit]) -> Vec<String> {
    hits.iter().map(|hit| hit.page.clone()).collect()
}

// ============================================================================
// The words a question and a page are compared by (AIDocsReader.test.ts)
// ============================================================================

#[test]
fn a_page_is_read_however_it_is_passed_and_never_from_outside_the_docs() {
    for (value, page) in [
        ("monitor/website-monitor", "monitor/website-monitor"),
        (
            "/docs/de/monitor/website-monitor#ssl",
            "monitor/website-monitor",
        ),
        (
            "https://oneuptime.com/docs/monitor/website-monitor/",
            "monitor/website-monitor",
        ),
        ("monitor/website-monitor.md", "monitor/website-monitor"),
    ] {
        assert_eq!(normalize_docs_page(value).as_deref(), Some(page), "{value}");
    }
    for value in [
        "../../etc/passwd",
        "monitor/../secrets",
        "",
        "monitor/Website Monitor",
    ] {
        assert_eq!(normalize_docs_page(value), None, "{value}");
    }
}

#[test]
fn a_question_s_own_words_endings_and_accents_are_left_out() {
    assert_eq!(
        tokenize_for_docs("How do I create monitors?", "en"),
        strings(&["creat", "monitor"])
    );
    assert_eq!(
        stem_docs_word("bereitschaftspläne", "en"),
        stem_docs_word("bereitschaftsplan", "en")
    );
    assert_eq!(
        stem_docs_word("paging", "en"),
        stem_docs_word("paged", "en")
    );
    assert_eq!(
        stem_docs_word("subscribers", "en"),
        stem_docs_word("subscribe", "en")
    );
    // Devanagari's vowel signs stay in their word, and Persian words whole.
    assert_eq!(
        tokenize_for_docs("मॉनिटर बनाएँ", "en"),
        strings(&["मॉनिटर", "बनाएँ"])
    );
    assert_eq!(
        tokenize_for_docs("صفحه وضعیت", "en"),
        strings(&["صفحه", "وضعیت"])
    );
    // Chinese and Japanese, written without spaces, in pairs of characters.
    assert_eq!(
        tokenize_for_docs("状态页面", "en"),
        strings(&["状态", "态页", "页面"])
    );
    // A newcomer's word for what the docs call otherwise is read into a question only.
    let question = tokenize_query_for_docs("get a text", "en");
    assert!(holds_all(&question, &["text", "sms"]), "{question:?}");
    assert!(!tokenize_for_docs("get a text", "en").contains(&"sms".to_string()));
}

/// The forms of a word meet in every docs language (#7875, #8335, #8700, #8775): a page's
/// word and a question's are both read without their language's ending.
#[test]
fn the_forms_of_a_word_are_one_word_in_every_language() {
    let mut apart: Vec<String> = Vec::new();
    for (language, forms) in ONE_WORD {
        let stems: HashSet<String> = forms
            .iter()
            .map(|form| stem_docs_word(form, language))
            .collect();
        if stems.len() != 1 {
            apart.push(format!("{language}: {forms:?} are read as {stems:?}"));
        }
    }
    assert_eq!(apart, Vec::<String>::new());
}

#[test]
fn words_that_only_look_alike_stay_apart() {
    for (language, one, other) in APART {
        assert_ne!(
            stem_docs_word(one, language),
            stem_docs_word(other, language),
            "{language}: {one} and {other}"
        );
    }
}

#[test]
fn english_and_german_endings_stay_as_they_were_and_english_s_read_a_latin_word_elsewhere() {
    // The eight English endings, on English and German words alike, and a language the docs
    // do not have reads as English.
    for language in ["en", "de", "xx"] {
        assert_eq!(stem_docs_word("monitoring", language), "monitor");
        assert_eq!(stem_docs_word("subscribers", language), "subscrib");
        assert_eq!(
            stem_docs_word("bereitschaftspläne", language),
            "bereitschaftsplan"
        );
        assert_eq!(stem_docs_word("überwache", language), "uberwach");
        assert_eq!(stem_docs_word("websted", language), "webst");
    }
    // A Latin-script word on a Russian, Korean or Persian page: English's endings.
    for language in ["ru", "ko", "fa"] {
        assert_eq!(stem_docs_word("monitors", language), "monitor");
    }
    // A word of a script its language has no endings for is compared as written.
    assert_eq!(stem_docs_word("сайта", "en"), "сайта");
    assert_eq!(stem_docs_word("웹사이트를", "ja"), "웹사이트를");
    assert_eq!(stem_docs_word("監視", "ja"), "監視");
}

#[test]
fn a_german_compound_joined_at_its_s_is_read_as_its_two_words_too() {
    // The Escalation Rules page is named "Eskalationsregeln": a question's "eskaliere" is its
    // first word (#8775).
    assert_eq!(
        tokenize_for_docs("Eskalationsregeln", "de"),
        strings(&["eskalationsregeln", "eskal", "regeln"])
    );
    let methods = tokenize_for_docs("Benachrichtigungsmethoden", "de");
    assert!(
        holds_all(&methods, &["benachrichtigungsmethod", "benachrichtigung"]),
        "{methods:?}"
    );
    assert_eq!(
        tokenize_query_for_docs("Wie eskaliere ich, wenn niemand antwortet?", "de"),
        strings(&["eskal", "antwortet"])
    );
    // No other word is cut, and no other language's.
    assert_eq!(
        tokenize_for_docs("Versionsnummer", "de"),
        strings(&["versionsnumm"])
    );
    assert_eq!(
        tokenize_for_docs("Eskalationsregeln", "en"),
        strings(&["eskalationsregeln"])
    );
}

#[test]
fn a_page_is_read_in_its_index_s_language() {
    // Norwegian's Website Monitor is named for the website.
    assert_eq!(
        tokenize_for_docs("Nettsted-overvåking", "no"),
        strings(&["nettsted", "overvak", "nettstedovervak"])
    );
    // With English's endings, as every language was read: "nettst".
    assert_eq!(
        tokenize_for_docs("Nettsted-overvåking", "en"),
        strings(&["nettst", "overvak", "nettstedovervak"])
    );
}

/// Every docs language leaves a question's own words out of it, not out of a page (#7875).
#[test]
fn a_question_s_own_words_are_left_out_of_it_in_every_language_and_kept_in_a_page() {
    for (language, question, words) in ASKS_ABOUT {
        assert_eq!(
            tokenize_query_for_docs(question, language),
            strings(words),
            "{language}: {question}"
        );
    }
    // How to Reach Me's name is read word for word.
    for (language, name, words) in PAGE_KEEPS_THEM {
        assert_eq!(
            tokenize_for_docs(name, language),
            strings(words),
            "{language}: {name}"
        );
    }
    // A question that is only its language's question words asks about nothing.
    assert!(tokenize_query_for_docs("Comment puis-je ?", "fr").is_empty());
    assert!(tokenize_query_for_docs("如何", "zh-CN").is_empty());
    assert!(tokenize_query_for_docs("どうすればいいですか", "ja").is_empty());
    // Another language's question words are words: "hur" is not left out of a Danish question.
    assert_eq!(tokenize_query_for_docs("hur", "da"), strings(&["hur"]));
}

#[test]
fn a_german_question_s_own_words_are_left_out_of_it_not_out_of_a_page() {
    // The German docs say "Sie" and "Ihre": a question's "ich" and "meine" are on few pages
    // (#7799).
    assert_eq!(
        tokenize_query_for_docs("Wie überwache ich meine Website?", "de"),
        strings(&["uberwach", "websit"])
    );
    assert_eq!(
        tokenize_query_for_docs(
            "Wie kann man einen Bereitschaftsplan für unser Team einrichten?",
            "de"
        ),
        strings(&[
            "bereitschaftsplan",
            "bereitschaft",
            "plan",
            "team",
            "einricht"
        ])
    );
    // A page keeps them: "Wie ich erreichbar bin" is a page's name.
    assert_eq!(
        tokenize_for_docs("Wie ich erreichbar bin", "en"),
        strings(&["wie", "ich", "erreichbar", "bin"])
    );
    // An English question reads as it did: "ist" is German's, IST a time zone.
    assert_eq!(
        tokenize_query_for_docs("How do I monitor my website?", "en"),
        strings(&["monitor", "websit"])
    );
    assert_eq!(
        tokenize_query_for_docs("How do I show times in IST?", "en"),
        strings(&["show", "tim", "ist"])
    );
}

/// A Russian noun in "-ние" meets itself in every case, the plural's too (DocsSearchWords).
#[test]
fn a_russian_noun_in_nie_is_one_word_in_every_case_and_its_verb_with_it() {
    for (forms, stem) in [
        (
            &[
                "уведомление",
                "уведомления",
                "уведомлению",
                "уведомлением",
                "уведомлении",
                "уведомлений",
                "уведомлениям",
                "уведомлениями",
                "уведомлениях",
                "уведомлять",
            ][..],
            "уведомл",
        ),
        (
            &[
                "расписание",
                "расписания",
                "расписаний",
                "расписаниям",
                "расписаниями",
                "расписаниях",
            ][..],
            "распис",
        ),
    ] {
        for form in forms {
            assert_eq!(tokenize_for_docs(form, "ru"), strings(&[stem]), "{form}");
        }
    }
    // A word whose "-ений" is no ending keeps the stem it had.
    assert_eq!(tokenize_for_docs("гений", "ru"), strings(&["ген"]));
    // Nor do the endings reach words they would join wrongly: a token is no current.
    assert_eq!(tokenize_for_docs("токен", "ru"), strings(&["токен"]));
    assert_eq!(tokenize_for_docs("ток", "ru"), strings(&["ток"]));
}

#[test]
fn a_question_s_own_words_are_cut_out_where_words_are_not_spaced() {
    // Chinese question words, wherever they stand, longest first: "我们的" (our) before "我" (I).
    assert_eq!(
        cut_question_words("如何监控我的网站", "zh-CN"),
        strings(&["监控", "网站"])
    );
    assert_eq!(
        cut_question_words("如何设置我们的值班计划", "zh-CN"),
        strings(&["设置", "值班计划"])
    );
    assert_eq!(
        cut_question_words("我的網站在哪裡", "zh-TW"),
        strings(&["網站在"])
    );
    assert!(cut_question_words("如何", "zh-CN").is_empty());
    // A Japanese question's ending and its "を".
    assert_eq!(
        cut_question_words("ウェブサイトを監視するにはどうすればいいですか", "ja"),
        strings(&["ウェブサイト", "監視"])
    );
    assert_eq!(
        cut_question_words("モニターを作成する方法を教えてください", "ja"),
        strings(&["モニター", "作成する"])
    );
    // A word of a spaced language, and another language's words, stay as they are.
    assert_eq!(
        cut_question_words("website", "zh-CN"),
        strings(&["website"])
    );
    assert_eq!(cut_question_words("如何监控", "ko"), strings(&["如何监控"]));
    assert_eq!(cut_question_words("如何监控", "en"), strings(&["如何监控"]));
    // A question split into the words it asks with, in order.
    assert_eq!(
        split_question_words("Hvordan overvåker jeg nettstedet mitt?", "no"),
        strings(&["overvåker", "nettstedet"])
    );
    assert_eq!(
        split_question_words("如何监控我的网站？", "zh-CN"),
        strings(&["监控", "网站"])
    );
    assert_eq!(
        split_question_words("Wie ich erreichbar bin", "de"),
        strings(&["erreichbar"])
    );
}

// ============================================================================
// Reading words (AIDocsReaderSearchWords.test.ts, DocsThemeAndCodeSearch.test.ts)
// ============================================================================

#[test]
fn a_hyphenated_word_is_read_whole_and_in_its_parts_but_not_an_id_or_a_range() {
    assert_eq!(
        split_docs_words("Set up On-Call, then 2FA."),
        strings(&["set", "up", "on-call", "then", "2fa"])
    );
    assert!(split_docs_words(" -- - ").is_empty());
    assert_eq!(
        tokenize_for_docs("on-call", "en"),
        strings(&["call", "oncall"])
    );
    assert_eq!(
        tokenize_for_docs("two-factor", "en"),
        strings(&["two", "factor", "twofactor"])
    );
    let german = tokenize_for_docs("Zwei-Faktor-Authentifizierung", "en");
    assert!(
        holds_all(&german, &["zweifaktor", "zweifaktorauthentifizierung"]),
        "{german:?}"
    );
    // Not an id, a version or a number range.
    assert_eq!(
        tokenize_for_docs("a1b2-c3d4-e5f6-a7b8-c9d0", "en"),
        strings(&["a1b2", "c3d4", "e5f6", "a7b8", "c9d0"])
    );
    assert_eq!(tokenize_for_docs("10-20", "en"), strings(&["10", "20"]));
    // Chinese and Japanese in pairs of characters, joined or not.
    assert_eq!(
        tokenize_for_docs("ステータス-ページ", "en"),
        strings(&["ステ", "テー", "ータ", "タス", "ペー", "ージ"])
    );
}

#[test]
fn a_reader_s_word_is_read_into_a_question_in_the_question_s_language() {
    let text = tokenize_query_for_docs("get a text", "en");
    assert!(holds_all(&text, &["text", "sms"]), "{text:?}");
    let outage = tokenize_query_for_docs("ausfall", "de");
    assert!(holds_all(&outage, &["ausfall", "vorfall"]), "{outage:?}");
    let two_factor = tokenize_query_for_docs("2fa", "en");
    assert!(holds_all(&two_factor, &["twofactor"]), "{two_factor:?}");
    // A word start needs the docs' words, so it is left to the reader's index.
    assert_eq!(tokenize_query_for_docs("pager", "da"), strings(&["pag"]));
}

#[test]
fn env_vars_and_dotted_config_paths_are_read_whole_but_not_web_addresses() {
    let sample = [
        "Set `OTEL_EXPORTER_OTLP_ENDPOINT` and `clickhouse.enabled=true`.",
        "See https://oneuptime.com/docs/example.png for details.",
        "```yaml",
        "resourceSpecs.enabled: true",
        "k8s.pod.name: checkout-7d9f",
        "```",
    ]
    .join("\n");
    let ids = extract_docs_code_identifiers(&sample);
    assert!(
        holds_all(
            &ids,
            &[
                "otel_exporter_otlp_endpoint",
                "clickhouse.enabled",
                "resourcespecs.enabled",
                "k8s.pod.name",
            ]
        ),
        "{ids:?}"
    );
    assert!(!ids.contains(&"oneuptime.com".to_string()), "{ids:?}");
    assert!(!ids.contains(&"example.png".to_string()), "{ids:?}");
    let words = tokenize_for_docs("OTEL_EXPORTER_OTLP_ENDPOINT", "en");
    assert!(
        holds_all(
            &words,
            &[
                "otel",
                "export",
                "otlp",
                "endpoint",
                "otel_exporter_otlp_endpoint"
            ]
        ),
        "{words:?}"
    );
}

// ============================================================================
// The words docs search forgives (DocsSearchWords.test.ts)
// ============================================================================

fn terms_of(matches: &[DocsVocabularyMatch]) -> Vec<String> {
    matches.iter().map(|found| found.term.clone()).collect()
}

#[test]
fn a_word_is_folded_lowered_and_without_a_latin_word_s_accents() {
    assert_eq!(fold_docs_search_word("Caída"), "caida");
    assert_eq!(fold_docs_search_word("  Störung "), "storung");
    assert_eq!(fold_docs_search_word("ON-CALL"), "on-call");
    // Other scripts keep their marks: they are part of their letters.
    assert_eq!(fold_docs_search_word("ऑन-कॉल"), "ऑन-कॉल");
    assert_eq!(fold_docs_search_word("ДЕЖУРСТВО"), "дежурство");
    assert_eq!(fold_docs_search_word("ステータス"), "ステータス");
}

#[test]
fn a_typo_is_forgiven_by_the_word_s_length_in_characters() {
    for (word, allowed) in [
        ("sms", 0),
        ("api", 0),
        ("", 0),
        ("page", 1),
        ("monitor", 1),
        ("escalaton", 2),
        ("notifcations", 2),
        // Four characters each, in Cyrillic and in Devanagari.
        ("сбой", 1),
        ("घटना", 1),
    ] {
        assert_eq!(typo_allowance(word), allowed, "{word}");
    }
    for (a, b, max, distance) in [
        ("monitor", "monitor", 1, Some(0)),
        ("escalaton", "escalation", 2, Some(1)),
        ("monitorr", "monitor", 1, Some(1)),
        ("monitar", "monitor", 1, Some(1)),
        // Two neighbours swapped count as one.
        ("moniotr", "monitor", 1, Some(1)),
        ("teh", "the", 1, Some(1)),
        ("monitor", "mentors", 1, None),
        ("incident", "accident", 1, None),
        ("incident", "accident", 2, Some(2)),
        ("a", "abcd", 2, None),
        ("инцидетн", "инцидент", 1, Some(1)),
        ("घटना", "घटनाएँ", 2, Some(2)),
    ] {
        assert_eq!(within_edit_distance(a, b, max), distance, "{a} {b} {max}");
    }
}

#[test]
fn the_vocabulary_finds_the_words_a_start_begins_and_a_typo_nearly_spells() {
    let vocabulary = DocsVocabulary::new(
        [
            ("kubernet", 60),
            ("kubectl", 8),
            ("kube", 10),
            ("escalation", 30),
            ("escalat", 12),
            ("monitor", 300),
            ("mentor", 1),
            ("notification", 90),
            ("notifications", 5),
        ]
        .map(|(term, pages)| (term.to_string(), pages)),
    );
    assert!(vocabulary.has("monitor"));
    assert!(!vocabulary.has("monitors"));
    assert_eq!(vocabulary.pages_holding("kubernet"), 60);
    assert_eq!(vocabulary.pages_holding("nothing"), 0);
    // A start's words, most used first, and not the start itself.
    assert_eq!(
        terms_of(&vocabulary.starting_with("kube", 10)),
        strings(&["kubernet", "kubectl"])
    );
    assert_eq!(
        terms_of(&vocabulary.starting_with("kube", 1)),
        strings(&["kubernet"])
    );
    assert!(vocabulary.starting_with("zz", 10).is_empty());
    assert!(vocabulary.starting_with("", 10).is_empty());
    // A typo's words, closest first, then most used.
    let escalation = vocabulary.near("escalaton", 2, 10);
    assert_eq!(terms_of(&escalation), strings(&["escalation", "escalat"]));
    assert_eq!(
        escalation
            .iter()
            .map(|found| found.distance)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(
        terms_of(&vocabulary.near("notifcation", 2, 10)),
        strings(&["notification", "notifications"])
    );
    // A typo's first letter is kept: "nonitor" is not "monitor".
    assert_eq!(
        terms_of(&vocabulary.near("monitar", 1, 10)),
        strings(&["monitor"])
    );
    assert!(vocabulary.near("nonitor", 1, 10).is_empty());
    // Nothing is forgiven when nothing may be, and the limit is kept.
    assert!(vocabulary.near("monitar", 0, 10).is_empty());
    assert_eq!(
        terms_of(&vocabulary.near("notifcations", 2, 1)),
        strings(&["notifications"])
    );
}

fn synonym(words: &str, is_word_start: bool) -> DocsSearchSynonym {
    DocsSearchSynonym {
        words: words.to_string(),
        is_word_start,
    }
}

#[test]
fn a_reader_s_words_are_read_as_the_docs_words_in_every_language() {
    // The issue's four pairs, in every language: pager, uptime, outage and 2FA.
    for language in languages() {
        let synonyms = docs_search_synonyms(language);
        for word in ["pager", "uptime", "outage", "2fa"] {
            assert!(synonyms.contains_key(word), "{language}: {word}");
        }
    }
    let english = docs_search_synonyms("en");
    assert_eq!(english.get("pager"), Some(&vec![synonym("on-call", false)]));
    assert_eq!(
        english.get("outage"),
        Some(&vec![synonym("incident", false)])
    );
    assert_eq!(
        english.get("2fa"),
        Some(&vec![
            synonym("two-factor", false),
            synonym("two factor", false)
        ])
    );
    assert_eq!(english.get("text"), Some(&vec![synonym("sms", false)]));
    // A language's own list answers a word, and the English list the rest.
    let german = docs_search_synonyms("de");
    assert_eq!(
        german.get("pager"),
        Some(&vec![synonym("bereitschaft", true)])
    );
    assert_eq!(
        german.get("storung"),
        Some(&vec![synonym("vorfall", false)])
    );
    assert_eq!(german.get("k8s"), Some(&vec![synonym("kubernetes", false)]));
    // A language the docs do not have reads as English.
    assert_eq!(
        docs_search_synonyms("xx").get("pager"),
        english.get("pager")
    );
    // A Nordic reader's word for a website is the docs' (#7875).
    assert_eq!(
        docs_search_synonyms("da").get("hjemmeside"),
        Some(&vec![synonym("websted", false)])
    );
    assert_eq!(
        docs_search_synonyms("no").get("hjemmeside"),
        Some(&vec![synonym("nettsted", false)])
    );
    assert_eq!(
        docs_search_synonyms("sv").get("hemsida"),
        Some(&vec![synonym("webbplats", false)])
    );
}

#[test]
fn the_question_words_are_each_language_s_own_and_never_what_is_asked() {
    let german = docs_search_question_words("de");
    for word in ["wie", "ich", "meine", "ein", "fur"] {
        assert!(german.contains(word), "{word}");
    }
    assert!(german.contains(&fold_docs_search_word("Können")));
    // None in English (the reader leaves English's out of every page and question), or in a
    // language the docs do not have; every other language has its own.
    for language in ["en", "xx", "constructor"] {
        assert!(
            docs_search_question_words(language).is_empty(),
            "{language}"
        );
    }
    for language in languages().filter(|language| *language != "en") {
        assert!(
            !docs_search_question_words(language).is_empty(),
            "{language}"
        );
    }
    for (language, words) in QUESTION_WORDS {
        let listed = docs_search_question_words(language);
        let missing: Vec<&&str> = words
            .iter()
            .filter(|word| !listed.contains(**word))
            .collect();
        assert!(missing.is_empty(), "{language}: {missing:?}");
    }
    // What a review of each list added (#8335).
    for (language, words) in QUESTION_WORDS_A_REVIEW_ADDED {
        let listed = docs_search_question_words(language);
        let missing: Vec<&&str> = words
            .iter()
            .filter(|word| !listed.contains(&fold_docs_search_word(word)))
            .collect();
        assert!(missing.is_empty(), "{language}: {missing:?}");
    }
    // "Website", "monitor" and "site" are what is asked, in any language; and a question word
    // is left out before its synonyms are read, so none is a word a synonym reads.
    for language in languages() {
        let listed = docs_search_question_words(language);
        for word in ["website", "monitor", "site", "web", "сайт", "监控"] {
            assert!(!listed.contains(word), "{language}: {word}");
        }
        let synonyms = docs_search_synonyms(language);
        let read: Vec<&String> = listed
            .iter()
            .filter(|word| synonyms.contains_key(word.as_str()))
            .collect();
        assert!(read.is_empty(), "{language}: {read:?}");
    }
}

#[test]
fn dutch_aan_and_in_are_read_with_the_verb_a_question_writes_them_after() {
    let dutch = docs_search_question_words("nl");
    // "maak ... aan" is "aanmaken", "stel ... in" is "instellen" (#8335).
    assert!(!dutch.contains("aan"));
    assert!(!dutch.contains("in"));
    let particles = docs_search_separable_particles("nl");
    for particle in ["aan", "in", "uit", "af", "toe"] {
        assert!(particles.contains(particle), "{particle}");
    }
    // Every particle is there to join: none is a question word, which a question leaves out
    // first.
    assert!(particles.iter().all(|particle| !dutch.contains(*particle)));
    // Only Dutch has them; Danish, Norwegian and Swedish join any two words.
    for language in languages().filter(|language| *language != "nl") {
        assert!(
            docs_search_separable_particles(language).is_empty(),
            "{language}"
        );
    }
    assert!(docs_search_separable_particles("constructor").is_empty());
    for language in languages() {
        assert_eq!(
            is_docs_search_compounding_language(language),
            ["da", "no", "sv"].contains(&language),
            "{language}"
        );
    }
}

#[test]
fn chinese_and_japanese_question_words_are_cut_out_longest_first() {
    let chinese = docs_search_question_phrases("zh-CN");
    let at = |phrase: &str| chinese.iter().position(|found| found == phrase);
    assert!(at("如何").is_some());
    assert!(at("我们的") < at("我"), "{chinese:?}");
    assert!(at("我们的").is_some());
    assert_eq!(
        docs_search_question_phrases("ja")
            .first()
            .map(String::as_str),
        Some("どうすればいいでしょうか")
    );
    assert!(docs_search_question_phrases("fr").is_empty());
    assert!(docs_search_question_phrases("en").is_empty());
}

// ============================================================================
// An index made by hand (DocsSearchHelpers.ts makeDocsIndex)
// ============================================================================

/// A page made by hand.
#[derive(Default)]
pub(super) struct Made<'a> {
    pub(super) page: &'a str,
    pub(super) title: &'a str,
    /// "Docs" when it is not said.
    pub(super) group: &'a str,
    pub(super) summary: &'a str,
    pub(super) is_guide: bool,
    /// Each section's heading, and what it says.
    pub(super) sections: Vec<(&'a str, &'a str)>,
    /// A Glossary's other names: each with its term's anchor, and what that says.
    pub(super) other_names: Vec<(&'a str, &'a str, &'a str)>,
}

fn counts(words: Vec<String>) -> HashMap<String, u32> {
    let mut found: HashMap<String, u32> = HashMap::new();
    for word in words {
        *found.entry(word).or_insert(0) += 1;
    }
    found
}

fn word_set(text: &str, language: &str) -> HashSet<String> {
    tokenize_for_docs(text, language).into_iter().collect()
}

/// An index of pages made by hand, laid out by the builder the real one is
/// (`makeDocsIndex`): a page's body is its summary and each section's heading and text.
pub(super) fn made_index(pages: &[Made<'_>], language: &str) -> DocsAiLanguageIndex {
    let mut builder = DocsIndexBuilder::new(language);
    let section = |title: &str, anchor: String, text: &str, is_other_name: bool| {
        let words = if is_other_name { title } else { text };
        DocsIndexSectionInput {
            title: title.to_string(),
            anchor,
            is_other_name,
            terms: counts(tokenize_for_docs(words, language)),
            title_terms: word_set(title, language),
            text: text.to_string(),
        }
    };
    for made in pages {
        let group = if made.group.is_empty() {
            "Docs"
        } else {
            made.group
        };
        let body = std::iter::once(made.summary.to_string())
            .chain(
                made.sections
                    .iter()
                    .map(|(title, text)| format!("{title}\n{text}")),
            )
            .collect::<Vec<String>>()
            .join("\n");
        let body_words = tokenize_for_docs(&body, language);
        let headings = made
            .sections
            .iter()
            .map(|(title, _)| *title)
            .collect::<Vec<&str>>()
            .join(" ");
        builder.add_page(DocsIndexPageInput {
            page: made.page.to_string(),
            title: made.title.to_string(),
            group: group.to_string(),
            summary: made.summary.to_string(),
            language: language.to_string(),
            is_guide: made.is_guide,
            title_terms: word_set(made.title, language),
            group_terms: word_set(group, language),
            summary_terms: word_set(made.summary, language),
            heading_terms: word_set(&headings, language),
            body_length: body_words.len() as u32,
            body_terms: counts(body_words),
            sections: made
                .sections
                .iter()
                .map(|(title, text)| section(title, slugify_markdown_heading(title), text, false))
                .chain(
                    made.other_names
                        .iter()
                        .map(|(name, anchor, text)| section(name, anchor.to_string(), text, true)),
                )
                .collect(),
        });
    }
    builder.build()
}

fn swedish() -> DocsAiLanguageIndex {
    made_index(
        &[
            Made {
                page: "monitor/website-monitor",
                title: "Webbplatsövervakning",
                summary: "En webbplatsmonitor kontrollerar att en webbsida svarar.",
                ..Made::default()
            },
            Made {
                page: "status-pages/index",
                title: "Statussidor",
                summary: "Berätta för kunderna vad som händer.",
                ..Made::default()
            },
        ],
        "sv",
    )
}

#[test]
fn two_of_a_question_s_words_are_read_as_the_one_word_they_make() {
    let index = swedish();
    // In either order (#7875).
    assert_eq!(
        compounds_of(&index, &strings(&["övervaka", "webbplats"])),
        strings(&["webbplatsovervak"])
    );
    assert_eq!(
        compounds_of(&index, &strings(&["webbplats", "övervakar"])),
        strings(&["webbplatsovervak"])
    );
    // With the "s" that links them: Norwegian "nettstedsmonitor".
    let norwegian = made_index(
        &[Made {
            page: "monitor/website-monitor",
            title: "Nettsted-overvåking",
            summary: "En nettstedsmonitor sjekker at en nettside svarer.",
            ..Made::default()
        }],
        "no",
    );
    assert_eq!(
        compounds_of(&norwegian, &strings(&["monitor", "nettstedet"])),
        strings(&["nettstedsmonitor"])
    );
    // Only words the docs hold, and only where a language writes them as one.
    assert!(compounds_of(&index, &strings(&["övervaka", "status"])).is_empty());
    assert!(compounds_of(&index, &strings(&["webbplats"])).is_empty());
    let english = made_index(
        &[Made {
            page: "monitor/website-monitor",
            title: "Websitemonitor",
            ..Made::default()
        }],
        "en",
    );
    assert!(compounds_of(&english, &strings(&["monitor", "website"])).is_empty());
    // Swedish's Website Monitor is the first page for the question.
    let question = "Hur övervakar jag min webbplats?";
    assert_eq!(
        pages_of(&rank(&index, question, 2))
            .first()
            .map(String::as_str),
        Some("monitor/website-monitor")
    );
    assert!(read_question(&index, question).contains(&"webbplatsovervak".to_string()));
}

#[test]
fn a_dutch_verb_a_question_writes_in_two_parts_is_the_one_word_the_docs_write() {
    let dutch = made_index(
        &[
            Made {
                page: "permissions/inviting-people",
                title: "Mensen uitnodigen",
                summary: "Nodig een collega uit voor je project.",
                ..Made::default()
            },
            Made {
                page: "api-reference/api-reference",
                title: "API-referentie",
                summary: "Een API-sleutel aanmaken en een verzoek sturen.",
                ..Made::default()
            },
        ],
        "nl",
    );
    // "nodig ... uit" is "uitnodigen", "maak ... aan" is "aanmaken" (#8335).
    assert_eq!(
        compounds_of(&dutch, &strings(&["nodig", "collega", "uit"])),
        strings(&["uitnodig"])
    );
    assert_eq!(
        compounds_of(&dutch, &strings(&["maak", "api-sleutel", "aan"])),
        strings(&["aanmak"])
    );
    assert_eq!(
        pages_of(&rank(
            &dutch,
            "Hoe nodig ik een collega uit voor mijn project?",
            2
        ))
        .first()
        .map(String::as_str),
        Some("permissions/inviting-people")
    );
}

#[test]
fn a_page_s_name_is_not_cut_for_the_words_of_the_question_it_does_not_say() {
    // "Wie richte ich einen Bereitschaftsplan ein?" in small: the page named for schedules
    // never says "set up", and a migration page says every word of the question in passing
    // (#7799).
    let index = made_index(
        &[
            Made {
                page: "on-call/schedules",
                title: "Schedules",
                summary: "A schedule says who is on call, and when.",
                sections: vec![("Layers", "Each layer of a schedule takes turns.")],
                ..Made::default()
            },
            Made {
                page: "moving-to-oneuptime/pagerduty",
                title: "Moving from PagerDuty",
                summary: "Bring your PagerDuty account over.",
                sections: vec![(
                    "Import your account",
                    "Set up the import, and your schedules come over too.",
                )],
                ..Made::default()
            },
            Made {
                page: "status-pages/index",
                title: "Status Pages",
                summary: "Tell customers what is happening.",
                sections: vec![("Branding", "Add your logo and colors.")],
                ..Made::default()
            },
            Made {
                page: "incidents/index",
                title: "Incidents",
                summary: "Declare and resolve incidents.",
                sections: vec![("Severity", "Each incident has a severity.")],
                ..Made::default()
            },
            Made {
                page: "monitor/index",
                title: "Monitors",
                summary: "Check that things work.",
                sections: vec![("Probes", "Probes run the checks.")],
                ..Made::default()
            },
            Made {
                page: "workflows/index",
                title: "Workflows",
                summary: "Automate what happens next.",
                sections: vec![("Triggers", "A trigger starts a workflow.")],
                ..Made::default()
            },
        ],
        "en",
    );
    assert_eq!(
        pages_of(&rank(&index, "How do I set up a schedule?", 2)),
        strings(&["on-call/schedules", "moving-to-oneuptime/pagerduty"])
    );
}

#[test]
fn a_page_is_split_at_its_h2_and_h3_headings_never_inside_a_fence() {
    let (before, sections) = split_docs_body(
        &[
            "Intro.",
            "## Add a `phone` number",
            "Steps.",
            "```",
            "## not a heading",
            "```",
            "### Verify it",
            "Code.",
        ]
        .join("\n"),
    );
    assert_eq!(before, "Intro.");
    assert_eq!(
        sections
            .iter()
            .map(|section| (section.title.as_str(), section.anchor.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("Add a phone number", "add-a-phone-number"),
            ("Verify it", "verify-it")
        ]
    );
    assert!(sections
        .first()
        .is_some_and(|section| section.body.contains("## not a heading")));
}

// ============================================================================
// The docs in this repository (AIDocsReader.test.ts, AIDocsReaderSearchWords.test.ts)
// ============================================================================

/// This checkout's docs, as the reader reads them: their absence is a broken checkout.
fn docs() -> Result<DocsAiSource, Box<dyn Error>> {
    Ok(repo_docs_ai_source()?
        .ok_or("this checkout has no docs (packages/App/FeatureSet/Docs/Content/en)")?)
}

static INDEXES: LazyLock<Mutex<HashMap<String, Arc<DocsAiLanguageIndex>>>> =
    LazyLock::new(Mutex::default);

/// `language`'s index of this checkout's docs, built once a process.
pub(super) fn index_of(language: &str) -> Result<Arc<DocsAiLanguageIndex>, Box<dyn Error>> {
    if let Some(index) = INDEXES.lock().get(language) {
        return Ok(Arc::clone(index));
    }
    let index = Arc::new(build_docs_ai_index(&docs()?, language));
    INDEXES
        .lock()
        .insert(language.to_string(), Arc::clone(&index));
    Ok(index)
}

#[tokio::test]
async fn search_finds_the_page_that_answers_a_question_in_the_language_asked() -> TestResult {
    let reader = DocsAiReader::new(docs()?);
    // The page that answers it, with the section that does.
    let hits = reader
        .search(
            "How do I add a phone number for SMS notifications?",
            "en",
            5,
        )
        .await?;
    let hit = hits
        .iter()
        .take(3)
        .find(|hit| hit.page == "notifications/notification-methods")
        .ok_or_else(|| format!("not in the first three: {hits:?}"))?;
    assert!(!hit.title.is_empty() && !hit.group.is_empty() && !hit.summary.is_empty());
    assert!(
        hit.section
            .as_ref()
            .is_some_and(|section| !section.anchor.is_empty()),
        "{hit:?}"
    );
    assert_eq!(hit.language, "en");
    // The limit is kept, and nothing is found for words no page has.
    assert_eq!(reader.search("monitor", "en", 3).await?.len(), 3);
    assert!(reader.search("zzqxv qqxzv", "en", 3).await?.is_empty());
    assert!(reader.search("how do I", "en", 3).await?.is_empty());
    // A translated page is searched in its language, and says so.
    let german = reader.search("Statusseite erstellen", "de", 6).await?;
    assert!(german.iter().any(|hit| hit.language == "de"), "{german:?}");
    // A language the docs do not have reads as English, from English's index.
    let klingon = reader.search("status page", "tlh", 2).await?;
    assert_eq!(
        klingon.first().map(|hit| hit.language.as_str()),
        Some("en"),
        "{klingon:?}"
    );
    assert_eq!(reader.kept_languages(), strings(&["en", "de"]));
    Ok(())
}

#[test]
fn the_index_keeps_every_word_with_how_many_pages_hold_it_and_marks_the_guides() -> TestResult {
    let index = index_of("en")?;
    assert_eq!(index.language, "en");
    let escalation = index
        .pages
        .iter()
        .find(|page| page.page == "on-call/escalation-rules")
        .ok_or("on-call/escalation-rules is not indexed")?;
    assert!(escalation.sections.len() > 3, "{escalation:?}");
    assert!(escalation
        .sections
        .iter()
        .any(|section| section.word_count > 15));
    for word in ["escalation", "oncall"] {
        assert!(index.vocabulary.has(word), "{word}");
    }
    // A word's pages hold it in their title, headings, summary or body, or a Glossary other
    // name: not only in their nav group.
    for word in ["escalation", "oncall", "monitor", "catalog"] {
        let holding = index
            .pages
            .iter()
            .filter(|page| {
                index.body_count(word, page.number).is_some()
                    || index.page_holds(
                        word,
                        page.number,
                        IN_PAGE_TITLE | IN_PAGE_SUMMARY | IN_PAGE_HEADINGS,
                    )
                    || page.sections.iter().any(|section| {
                        section.is_other_name && index.section_title_holds(word, section.number)
                    })
            })
            .count();
        assert!(holding > 0, "{word}");
        assert_eq!(index.document_frequency(word) as usize, holding, "{word}");
        assert_eq!(
            index.vocabulary.pages_holding(word),
            index.document_frequency(word)
        );
    }

    // The guides are the nav's: the Quickstart and the Self-Hosting Guide among them.
    let root = repo_docs_root().ok_or("no docs")?;
    let nav_guides: Vec<String> = repo_docs_nav(&root)?
        .iter()
        .flat_map(|group| group.links.iter())
        .filter(|link| link.is_guide)
        .map(|link| link.url.trim_start_matches("/docs/").to_string())
        .collect();
    let guides: Vec<String> = index
        .pages
        .iter()
        .filter(|page| page.is_guide)
        .map(|page| page.page.clone())
        .collect();
    assert_eq!(guides, nav_guides);
    assert!(holds_all(
        &guides,
        &["introduction/quickstart", "installation/self-hosting-guide"]
    ));
    Ok(())
}

/// The Glossary's other names: sections that open their term, by its English anchor.
fn glossary_other_names(index: &DocsAiLanguageIndex) -> Result<Vec<DocsIndexedSection>, String> {
    let glossary = index
        .pages
        .iter()
        .find(|page| page.page == GLOSSARY_PAGE)
        .ok_or("the Glossary is not indexed")?;
    let other_names: Vec<DocsIndexedSection> = glossary
        .sections
        .iter()
        .filter(|section| section.is_other_name)
        .cloned()
        .collect();
    let service: Vec<&DocsIndexedSection> = other_names
        .iter()
        .filter(|section| section.anchor == "service")
        .collect();
    assert!(other_names.len() > 30, "{}", other_names.len());
    let first = service
        .first()
        .ok_or("the Service term has no other name")?;
    // "Service Catalog (Service)": the other name, then its term in brackets.
    let bracketed = first
        .title
        .strip_suffix(')')
        .and_then(|title| title.split_once('('))
        .is_some_and(|(_, term)| !term.is_empty());
    assert!(bracketed, "{}", first.title);
    assert!(first.word_count > 0);
    Ok(other_names)
}

#[test]
fn the_glossary_s_other_names_open_their_term_in_english() -> TestResult {
    let index = index_of("en")?;
    let other_names = glossary_other_names(&index)?;
    assert!(
        other_names
            .iter()
            .any(|section| section.anchor == "service"
                && section.title == "Service Catalog (Service)"),
        "{other_names:?}"
    );
    // An other name is found by its words: it counts as a page's word.
    assert!(index.vocabulary.has("catalog"));
    Ok(())
}

#[test]
fn the_glossary_s_other_names_open_their_term_in_german() -> TestResult {
    glossary_other_names(&*index_of("de")?)?;
    Ok(())
}

#[test]
fn a_misspelt_word_is_read_as_the_docs_word_it_nearly_spells() -> TestResult {
    let index = index_of("en")?;
    let read = read_question(&index, "escalaton rules");
    assert!(read.contains(&"escalation".to_string()), "{read:?}");
    // A word nothing in the docs is like stays as it is, and finds nothing.
    assert_eq!(read_question(&index, "zzqxv"), strings(&["zzqxv"]));
    let shown = pages_of(&rank(&index, "How do I set up escalaton rules?", 3));
    assert!(
        shown.contains(&"on-call/escalation-rules".to_string()),
        "{shown:?}"
    );
    Ok(())
}

#[test]
fn a_word_start_synonym_is_read_as_the_docs_most_used_word_it_starts() -> TestResult {
    let read = read_question(&*index_of("da")?, "pager");
    assert!(read.iter().any(|word| word.starts_with("vagt")), "{read:?}");
    Ok(())
}

#[tokio::test]
async fn a_page_is_read_as_the_docs_draw_it_in_the_reader_s_language() -> TestResult {
    let root = repo_docs_root().ok_or("no docs")?;
    let reader = DocsAiReader::new(docs()?);
    // Its nav title, without its title line.
    let page = reader
        .read_page("notifications/notification-methods", "en")
        .await?
        .ok_or("notifications/notification-methods was not read")?;
    let source =
        std::fs::read_to_string(root.join("Content/en/notifications/notification-methods.md"))?;
    let title_line = source.split('\n').next().unwrap_or_default();
    assert_eq!(page.language, "en");
    assert!(!title_line.is_empty());
    assert!(!page.markdown.starts_with(title_line));
    assert!(!page.sections.is_empty());
    assert!(!page.title.is_empty());
    // The person's language where the page is translated.
    assert!(root.join("Content/de/status-pages/index.md").is_file());
    let german = reader
        .read_page("/docs/de/status-pages/index", "de")
        .await?
        .ok_or("status-pages/index was not read")?;
    assert_eq!(german.language, "de");
    assert_eq!(german.page, "status-pages/index");
    // The docs' placeholders, filled in as the page fills them.
    let probe = reader
        .read_page("probe/custom-probe", "en")
        .await?
        .ok_or("probe/custom-probe was not read")?;
    let written = std::fs::read_to_string(root.join("Content/en/probe/custom-probe.md"))?;
    assert!(written.contains("{{PROBE_IMAGE_TAG}}"));
    assert!(!probe.markdown.contains("{{PROBE_IMAGE_TAG}}"));
    assert!(!probe.markdown.contains("{{IP_WHITELIST}}"));
    let addresses = reader
        .read_page("configuration/ip-addresses", "en")
        .await?
        .ok_or("configuration/ip-addresses was not read")?;
    let written = std::fs::read_to_string(root.join("Content/en/configuration/ip-addresses.md"))?;
    assert!(written.contains("{{IP_WHITELIST}}"));
    assert!(!addresses.markdown.contains("{{IP_WHITELIST}}"));
    // Nothing for a page the nav does not list, or no page at all.
    assert_eq!(reader.read_page("made/up-page", "en").await?, None);
    assert_eq!(reader.read_page("../../../package", "en").await?, None);
    // Reading a page builds no index.
    assert!(reader.kept_languages().is_empty());
    Ok(())
}

/// Two pages, one translated into German: the other is searched and read in English.
fn two_pages() -> Result<DocsAiSource, Box<dyn Error>> {
    let nav = vec![DocsNavGroup {
        section: "Status Pages".to_string(),
        title: "Status Pages".to_string(),
        links: vec![
            DocsNavLink {
                title: "Overview".to_string(),
                url: "/docs/status-pages/index".to_string(),
                is_guide: false,
            },
            DocsNavLink {
                title: "Custom Domains".to_string(),
                url: "/docs/status-pages/custom-domains".to_string(),
                is_guide: false,
            },
        ],
    }];
    let page = |language: &str, page: &str, markdown: &str| {
        (
            (language.to_string(), page.to_string()),
            markdown.to_string(),
        )
    };
    let memory_pages = HashMap::from([
        page(
            "en",
            "status-pages/index",
            "# Status Pages\n\nTell your customers what is happening.\n\n## Subscribers\n\nThey hear of every incident.\n",
        ),
        page(
            "de",
            "status-pages/index",
            "# Statusseiten\n\nSagen Sie Ihren Kunden, was passiert.\n\n## Abonnenten\n\nSie erfahren von jedem Vorfall.\n",
        ),
        page(
            "en",
            "status-pages/custom-domains",
            "# Custom Domains\n\nServe your status page on your own domain.\n\n## Certificates\n\nAllow {{IP_WHITELIST}} and check out {{RELEASE_GIT_REF}} at {{timestamp}}.\n",
        ),
    ]);
    let locales: HashMap<String, DocsLocaleStrings> = HashMap::from([
        (
            "en".to_string(),
            serde_json::from_value(json!({
                "navGroups": { "Status Pages": "Status Pages" },
                "navLinks": { "Overview": "Overview", "Custom Domains": "Custom Domains" },
            }))?,
        ),
        (
            "de".to_string(),
            serde_json::from_value(json!({
                "navGroups": { "Status Pages": "Statusseiten" },
                "navLinks": { "Overview": "Überblick", "Custom Domains": "Eigene Domains" },
            }))?,
        ),
    ]);
    Ok(DocsAiSource::new(
        &nav,
        DocsContentStore {
            content_root: None,
            static_root: None,
            memory_pages,
        },
        locales,
    ))
}

#[tokio::test]
async fn a_page_not_translated_yet_is_searched_and_read_in_english() -> TestResult {
    let placeholders = DocsPlaceholderContext {
        app_version: "18.8.0".to_string(),
        ip_whitelist: "203.0.113.7".to_string(),
        ..DocsPlaceholderContext::from_runtime()
    };
    let reader = DocsAiReader::new(two_pages()?).with_placeholders(placeholders);

    let hits = reader.search("eigene Domain", "de", 5).await?;
    let domains = hits
        .iter()
        .find(|hit| hit.page == "status-pages/custom-domains")
        .ok_or_else(|| format!("{hits:?}"))?;
    // Its title is the German nav's; its words and language are the English copy's.
    assert_eq!(domains.title, "Eigene Domains");
    assert_eq!(domains.group, "Statusseiten");
    assert_eq!(domains.language, "en");
    assert_eq!(
        domains.summary,
        "Serve your status page on your own domain."
    );
    let overview = reader.search("Abonnenten", "de", 5).await?;
    assert_eq!(
        overview
            .first()
            .map(|hit| (hit.page.as_str(), hit.language.as_str())),
        Some(("status-pages/index", "de"))
    );
    assert_eq!(
        overview.first().and_then(|hit| hit.section.clone()),
        Some(DocsAiSection {
            title: "Abonnenten".to_string(),
            anchor: "abonnenten".to_string(),
        })
    );

    let page = reader
        .read_page("status-pages/custom-domains", "de")
        .await?
        .ok_or("status-pages/custom-domains was not read")?;
    assert_eq!(page.language, "en");
    assert_eq!(page.title, "Eigene Domains");
    assert_eq!(page.group, "Statusseiten");
    assert_eq!(
        page.sections,
        vec![DocsAiSection {
            title: "Certificates".to_string(),
            anchor: "certificates".to_string(),
        }]
    );
    // Without its title line; its placeholders filled in, and only the docs' own.
    assert!(
        page.markdown.starts_with("\nServe your status page"),
        "{}",
        page.markdown
    );
    assert!(page.markdown.contains("203.0.113.7"), "{}", page.markdown);
    assert!(
        page.markdown.contains("check out 18.8.0"),
        "{}",
        page.markdown
    );
    assert!(
        page.markdown.contains("at {{timestamp}}."),
        "{}",
        page.markdown
    );
    assert!(!page.markdown.contains("{{IP_WHITELIST}}"));
    Ok(())
}

// ============================================================================
// The questions Ask AI was held to (AskAiHowDoIRetrieval.test.ts, AIDocsReader.test.ts)
// ============================================================================

/// A question, with the docs page that answers it and others that do too.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Question {
    #[serde(default)]
    pub(super) language: Option<String>,
    #[serde(default)]
    r#where: Option<String>,
    pub(super) question: String,
    #[serde(default)]
    search_words: Option<String>,
    docs_page: String,
    #[serde(default)]
    also_answers: Vec<String>,
}

impl Question {
    pub(super) fn answering(&self) -> Vec<&str> {
        std::iter::once(self.docs_page.as_str())
            .chain(self.also_answers.iter().map(String::as_str))
            .collect()
    }
}

/// Node's lists (`fixtures/docs_ai_questions.json`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Questions {
    how_do_i: Vec<Question>,
    website: Vec<Question>,
    in_every_language: Vec<Question>,
    translated: Vec<Question>,
    by_language: Vec<Question>,
    on_a_page: Vec<Question>,
    named_for_the_question: Vec<(String, String, String)>,
}

impl Questions {
    /// Every question asked in a language other than English, with its language (`TRANSLATED`).
    pub(super) fn asked_in_a_language(&self) -> impl Iterator<Item = &Question> {
        self.translated
            .iter()
            .chain(&self.website)
            .chain(&self.in_every_language)
            .chain(&self.by_language)
    }
}

pub(super) fn questions() -> Result<Questions, serde_json::Error> {
    serde_json::from_str(include_str!("../fixtures/docs_ai_questions.json"))
}

/// As many results as `search_docs` hands the model by default.
const SHOWN_RESULTS: usize = 6;

#[test]
fn the_questions_ask_in_every_language_each_once_for_pages_the_docs_have() -> TestResult {
    let questions = questions()?;
    let root = repo_docs_root().ok_or("no docs")?;
    let nav_pages: HashSet<String> = repo_docs_nav(&root)?
        .iter()
        .flat_map(|group| group.links.iter())
        .map(|link| link.url.trim_start_matches("/docs/").to_string())
        .collect();
    assert!(questions.how_do_i.len() >= 40);
    for entry in questions
        .how_do_i
        .iter()
        .chain(questions.asked_in_a_language())
        .chain(&questions.on_a_page)
    {
        for page in entry.answering() {
            assert!(nav_pages.contains(page), "{}: {page}", entry.question);
        }
    }
    for (_, question, page) in &questions.named_for_the_question {
        assert!(nav_pages.contains(page), "{question}: {page}");
    }
    // How to monitor a website in every docs language, and the same questions in every one
    // but English (#7875), and about ten more in each, as each asks them (#8335).
    for language in languages() {
        let asked = |list: &[Question]| {
            list.iter()
                .filter(|entry| entry.language.as_deref() == Some(language))
                .count()
        };
        assert!(asked(&questions.website) >= 1, "{language}");
        let own = questions
            .asked_in_a_language()
            .filter(|entry| entry.language.as_deref() == Some(language))
            .count();
        assert!(own >= if language == "en" { 1 } else { 4 }, "{language}");
        assert!(
            asked(&questions.by_language) >= if language == "en" { 0 } else { 9 },
            "{language}"
        );
    }
    for entry in questions.asked_in_a_language() {
        let language = entry.language.as_deref().unwrap_or_default();
        assert!(
            languages().any(|code| code == language),
            "{}",
            entry.question
        );
    }
    // Each question is asked once.
    let mut seen: HashSet<String> = HashSet::new();
    for entry in questions.asked_in_a_language() {
        let key = format!("{:?} {}", entry.language, entry.question);
        assert!(seen.insert(key), "{}", entry.question);
    }
    let mut seen: HashSet<String> = HashSet::new();
    for entry in &questions.on_a_page {
        assert!(entry.r#where.is_some(), "{}", entry.question);
        assert!(entry.search_words.is_some(), "{}", entry.question);
        let key = format!("{:?} {}", entry.r#where, entry.question);
        assert!(seen.insert(key), "{}", entry.question);
    }
    Ok(())
}

/// The questions asked in `language` find a page that answers them among the six
/// `search_docs` shows; the ones named for a page find it first.
fn questions_in(language: &str) -> TestResult {
    let questions = questions()?;
    let index = index_of(language)?;
    let mut asked = 0;
    let mut missed: Vec<String> = Vec::new();
    let mut shows_an_answer = |searched: &str, entry: &Question| {
        asked += 1;
        let shown = pages_of(&rank(&index, searched, SHOWN_RESULTS));
        let answering = entry.answering();
        if !shown.iter().any(|page| answering.contains(&page.as_str())) {
            missed.push(format!(
                "{:?} (searched as {searched:?}) showed {shown:?}, none of {answering:?}",
                entry.question
            ));
        }
    };
    for entry in questions
        .asked_in_a_language()
        .filter(|entry| entry.language.as_deref() == Some(language))
    {
        shows_an_answer(&entry.question, entry);
    }
    if language == "en" {
        // Ask AI's how-do-I list, searched as the model searched it.
        for entry in &questions.how_do_i {
            shows_an_answer(
                entry.search_words.as_deref().unwrap_or(&entry.question),
                entry,
            );
        }
        // Asked on a page of the dashboard, searched with the page's words.
        for entry in &questions.on_a_page {
            shows_an_answer(
                entry.search_words.as_deref().unwrap_or(&entry.question),
                entry,
            );
        }
    }
    // Named for what it asks about, once its words are read without their endings and the
    // question's own words (#7799, #7875): first.
    let named = questions
        .named_for_the_question
        .iter()
        .map(|(language, question, page)| (language.as_str(), question.as_str(), page.as_str()))
        .chain(questions.website.iter().map(|entry| {
            (
                entry.language.as_deref().unwrap_or_default(),
                entry.question.as_str(),
                entry.docs_page.as_str(),
            )
        }));
    for (_, question, page) in named.filter(|(asked_in, _, _)| *asked_in == language) {
        asked += 1;
        let first = pages_of(&rank(&index, question, SHOWN_RESULTS))
            .into_iter()
            .next();
        if first.as_deref() != Some(page) {
            missed.push(format!("{question:?} found {first:?} first, not {page}"));
        }
    }
    assert!(asked > 1, "no question is asked in {language}");
    assert_eq!(missed, Vec::<String>::new(), "{language}");
    Ok(())
}

/// Every page's body holds the words of the body read whole, and every section is the page's
/// as written (`DocsIndexRealDocs.test.ts`).
fn every_word_is_indexed_where_it_is_written(language: &str) -> TestResult {
    let root = repo_docs_root().ok_or("no docs")?;
    let index = index_of(language)?;
    assert!(index.pages.len() > 300, "{}", index.pages.len());
    // tokenize_for_docs, remembering the stems it has read.
    let mut stemmer = DocsStemmer::new(language);
    let mut word_counts = |text: &str| counts(stemmer.tokenize(text));
    let mut differing: Vec<String> = Vec::new();
    for page in &index.pages {
        let markdown = std::fs::read_to_string(
            root.join("Content")
                .join(&page.language)
                .join(format!("{}.md", page.page)),
        )?;
        // Its copy's language, without its title line.
        let body = markdown
            .split('\n')
            .skip(1)
            .collect::<Vec<&str>>()
            .join("\n");
        let words = word_counts(&body);
        for (term, count) in &words {
            let indexed = index.body_count(term, page.number);
            if indexed != Some(*count) {
                differing.push(format!(
                    "{}: {term:?} {indexed:?} times, not {count}",
                    page.page
                ));
            }
        }
        let total: u32 = words.values().sum();
        if page.body_length != total {
            differing.push(format!(
                "{}: {} words, not {total}",
                page.page, page.body_length
            ));
        }
        let (_, sections) = split_docs_body(&body);
        let written = page
            .sections
            .iter()
            .filter(|section| !section.is_other_name)
            .count();
        if written != sections.len() {
            differing.push(format!(
                "{}: {written} sections, not {}",
                page.page,
                sections.len()
            ));
        }
        for (at, section) in sections.iter().enumerate() {
            let Some(indexed) = page.sections.get(at).filter(|indexed| {
                !indexed.is_other_name
                    && indexed.title == section.title
                    && indexed.anchor == section.anchor
            }) else {
                differing.push(format!("{}#{}: not as written", page.page, section.anchor));
                continue;
            };
            let words = word_counts(&section.body);
            for (term, count) in &words {
                let found = index.section_count(term, indexed.number);
                if found != Some(*count) {
                    differing.push(format!(
                        "{}#{}: {term:?} {found:?} times, not {count}",
                        page.page, section.anchor
                    ));
                }
            }
            for term in tokenize_for_docs(&section.title, language) {
                if !index.section_title_holds(&term, indexed.number) {
                    differing.push(format!(
                        "{}#{}: its heading's {term:?}",
                        page.page, section.anchor
                    ));
                }
            }
            let total: u32 = words.values().sum();
            if indexed.word_count != total {
                differing.push(format!(
                    "{}#{}: {} words, not {total}",
                    page.page, section.anchor, indexed.word_count
                ));
            }
        }
    }
    differing.truncate(20);
    assert_eq!(differing, Vec::<String>::new(), "{language}");
    Ok(())
}

/// A module a docs language, with a test of its questions.
macro_rules! questions_in_each_language {
    ($($module:ident: $language:literal,)*) => {
        $(
            mod $module {
                #[test]
                fn questions_find_a_page_that_answers_them() -> super::TestResult {
                    super::questions_in($language)
                }
            }
        )*

        /// The languages whose questions are asked.
        const QUESTIONS_ASKED_IN: &[&str] = &[$($language),*];
    };
}

questions_in_each_language! {
    en: "en",
    de: "de",
    fr: "fr",
    es: "es",
    it: "it",
    pt: "pt",
    nl: "nl",
    da: "da",
    no: "no",
    sv: "sv",
    ru: "ru",
    ja: "ja",
    ko: "ko",
    zh_cn: "zh-CN",
    zh_tw: "zh-TW",
    hi: "hi",
    fa: "fa",
}

#[test]
fn questions_are_asked_in_every_docs_language() {
    assert_eq!(QUESTIONS_ASKED_IN, languages().collect::<Vec<&str>>());
}

/// A language of each script the docs are written in, and German's compounds.
mod every_word_is_indexed_where_it_is_written {
    use super::{every_word_is_indexed_where_it_is_written as check, TestResult};

    #[test]
    fn en() -> TestResult {
        check("en")
    }

    #[test]
    fn de() -> TestResult {
        check("de")
    }

    #[test]
    fn ru() -> TestResult {
        check("ru")
    }

    #[test]
    fn hi() -> TestResult {
        check("hi")
    }

    #[test]
    fn fa() -> TestResult {
        check("fa")
    }

    #[test]
    fn ja() -> TestResult {
        check("ja")
    }

    #[test]
    fn ko() -> TestResult {
        check("ko")
    }

    #[test]
    fn zh_cn() -> TestResult {
        check("zh-CN")
    }
}

// ============================================================================
// How long a language's index is kept (AIDocsReaderIndexCache.test.ts)
// ============================================================================

const MINUTE: u64 = 60 * 1000;
const TEN_MINUTES: u64 = 10 * MINUTE;
const HALF_AN_HOUR: u64 = 30 * MINUTE;

/// The builds a reader asked for, in order; the next may fail, or wait to be let finish.
#[derive(Default)]
struct Builds {
    languages: Mutex<Vec<String>>,
    fail_next: Mutex<Option<String>>,
    gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    // Held by the builder: let go when the reader is.
    token: Arc<()>,
}

impl Builds {
    fn count(&self) -> usize {
        self.languages.lock().len()
    }

    /// Holds the next build until the sender is used (or dropped).
    fn hold_next(&self) -> std::sync::mpsc::Sender<()> {
        let (open, gate) = std::sync::mpsc::channel();
        *self.gate.lock() = Some(gate);
        open
    }
}

/// An index of one page, titled `name`.
fn index_named(name: &str) -> DocsAiLanguageIndex {
    made_index(
        &[Made {
            page: "x/page",
            title: name,
            ..Made::default()
        }],
        "en",
    )
}

fn builder(builds: &Arc<Builds>) -> DocsAiIndexBuilder {
    let builds = Arc::clone(builds);
    let token = Arc::clone(&builds.token);
    Arc::new(move |language: &str| {
        let _held = &token;
        let gate = builds.gate.lock().take();
        if let Some(gate) = gate {
            let _ = gate.recv();
        }
        let number = {
            let mut languages = builds.languages.lock();
            languages.push(language.to_string());
            languages.len()
        };
        if let Some(error) = builds.fail_next.lock().take() {
            return Err(error);
        }
        Ok(index_named(&format!("build-{number}")))
    })
}

/// A reader of `builds`' indexes, on the clock `now` (milliseconds).
fn kept_reader(builds: &Arc<Builds>, now: &Arc<AtomicU64>) -> DocsAiReader {
    let clock = Arc::clone(now);
    DocsAiReader::with_builder(builder(builds))
        .with_clock(Arc::new(move || clock.load(Ordering::SeqCst)))
}

fn start() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(1_800_000_000_000))
}

fn later(now: &AtomicU64, by: u64) {
    now.fetch_add(by, Ordering::SeqCst);
}

fn title_of(index: &DocsAiLanguageIndex) -> Option<&str> {
    index.pages.first().map(|page| page.title.as_str())
}

#[test]
fn an_index_is_rebuilt_after_ten_minutes_and_let_go_after_half_an_hour_unsearched() {
    assert_eq!(DOCS_INDEX_TTL, Duration::from_millis(TEN_MINUTES));
    assert_eq!(DOCS_INDEX_IDLE, Duration::from_millis(HALF_AN_HOUR));
    assert_eq!(DOCS_INDEX_IDLE_CHECK, Duration::from_millis(5 * MINUTE));
}

#[tokio::test]
async fn a_language_is_built_once_however_many_ask_while_it_builds() -> TestResult {
    let builds = Arc::new(Builds::default());
    let reader = kept_reader(&builds, &start());
    let open = builds.hold_next();
    let (first, second, third, _) = tokio::join!(
        reader.index("de"),
        reader.index("de"),
        reader.index("de"),
        async move {
            tokio::task::yield_now().await;
            open.send(())
        },
    );
    let (first, second, third) = (first?, second?, third?);
    assert_eq!(builds.count(), 1);
    assert!(Arc::ptr_eq(&first, &second) && Arc::ptr_eq(&first, &third));
    assert!(Arc::ptr_eq(&reader.index("de").await?, &first));
    assert_eq!(builds.count(), 1);
    Ok(())
}

#[tokio::test]
async fn each_language_is_built_on_its_own_and_one_the_docs_do_not_have_is_english() -> TestResult {
    let builds = Arc::new(Builds::default());
    let reader = kept_reader(&builds, &start());
    reader.index("de").await?;
    reader.index("xx").await?;
    reader.index("en").await?;
    assert_eq!(*builds.languages.lock(), strings(&["de", "en"]));
    Ok(())
}

#[tokio::test]
async fn an_old_index_answers_at_once_while_the_next_is_built_behind_it() -> TestResult {
    let builds = Arc::new(Builds::default());
    let now = start();
    let reader = kept_reader(&builds, &now);
    let first = reader.index("fr").await?;

    later(&now, TEN_MINUTES + 1);
    // Still the old one, while the next is held: nobody waits for the build.
    let open = builds.hold_next();
    assert!(Arc::ptr_eq(&reader.index("fr").await?, &first));
    open.send(())?;
    reader.settled().await;

    assert_eq!(builds.count(), 2);
    let second = reader.index("fr").await?;
    assert!(!Arc::ptr_eq(&second, &first));
    assert_eq!(title_of(&second), Some("build-2"));
    assert_eq!(builds.count(), 2);
    Ok(())
}

#[tokio::test]
async fn the_old_index_keeps_answering_when_the_next_one_fails() -> TestResult {
    let builds = Arc::new(Builds::default());
    let now = start();
    let reader = kept_reader(&builds, &now);
    let first = reader.index("es").await?;

    *builds.fail_next.lock() = Some("the disk went away".to_string());
    later(&now, TEN_MINUTES + 1);
    assert!(Arc::ptr_eq(&reader.index("es").await?, &first));
    reader.settled().await;
    assert_eq!(builds.count(), 2);
    assert!(Arc::ptr_eq(&reader.index("es").await?, &first));
    Ok(())
}

#[tokio::test]
async fn a_first_build_that_fails_fails_its_search_and_the_next_tries_again() -> TestResult {
    let builds = Arc::new(Builds::default());
    let reader = kept_reader(&builds, &start());
    *builds.fail_next.lock() = Some("not yet".to_string());
    let failed = reader.index("it").await;
    assert_eq!(failed.err().as_deref(), Some("not yet"));
    assert_eq!(reader.index("it").await?.pages.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_language_is_let_go_half_an_hour_after_its_last_search_and_built_again() -> TestResult {
    let builds = Arc::new(Builds::default());
    let now = start();
    let reader = kept_reader(&builds, &now);
    let first = reader.index("de").await?;

    later(&now, HALF_AN_HOUR - 1);
    assert!(reader.release_idle().is_empty());
    assert_eq!(reader.kept_languages(), strings(&["de"]));
    later(&now, 1);
    assert_eq!(reader.release_idle(), strings(&["de"]));
    assert!(reader.kept_languages().is_empty());

    let again = reader.index("de").await?;
    assert!(!Arc::ptr_eq(&again, &first));
    assert_eq!(builds.count(), 2);
    Ok(())
}

#[tokio::test]
async fn a_language_searched_in_within_the_half_hour_is_kept_however_old_its_index() -> TestResult {
    let builds = Arc::new(Builds::default());
    let now = start();
    let reader = kept_reader(&builds, &now);
    reader.index("fr").await?;
    // A search every twenty minutes: the index grows old and is rebuilt behind, but is in use.
    for _ in 0..6 {
        later(&now, 20 * MINUTE);
        reader.index("fr").await?;
        reader.settled().await;
        assert!(reader.release_idle().is_empty());
    }
    assert_eq!(reader.kept_languages(), strings(&["fr"]));
    assert_eq!(builds.count(), 7);
    Ok(())
}

#[tokio::test]
async fn building_an_index_again_behind_the_old_one_is_no_search_in_it() -> TestResult {
    let builds = Arc::new(Builds::default());
    let now = start();
    let reader = kept_reader(&builds, &now);
    reader.index("es").await?;

    // Searched at ten minutes and a moment: the old index answers, a new one is built...
    let open = builds.hold_next();
    later(&now, TEN_MINUTES + 1);
    reader.index("es").await?;
    // ...which takes five minutes.
    later(&now, 5 * MINUTE);
    open.send(())?;
    reader.settled().await;
    assert_eq!(builds.count(), 2);
    assert_eq!(title_of(&*reader.index("es").await?), Some("build-2"));

    // That last look was a search: half an hour after it, not after the build, it goes.
    later(&now, HALF_AN_HOUR - 1);
    assert!(reader.release_idle().is_empty());
    later(&now, 1);
    assert_eq!(reader.release_idle(), strings(&["es"]));
    Ok(())
}

#[tokio::test]
async fn the_time_of_the_last_search_is_kept_when_the_build_behind_it_ends_later() -> TestResult {
    let builds = Arc::new(Builds::default());
    let now = start();
    let reader = kept_reader(&builds, &now);
    reader.index("it").await?;

    let open = builds.hold_next();
    later(&now, TEN_MINUTES + 1);
    // The last search in Italian.
    reader.index("it").await?;
    // Its build ends twenty minutes later, with no search since.
    later(&now, 20 * MINUTE);
    open.send(())?;
    reader.settled().await;
    assert_eq!(builds.count(), 2);

    // Half an hour after the search, though ten minutes after the build.
    later(&now, 10 * MINUTE);
    assert_eq!(reader.release_idle(), strings(&["it"]));
    Ok(())
}

#[tokio::test]
async fn each_language_is_let_go_on_its_own() -> TestResult {
    let builds = Arc::new(Builds::default());
    let now = start();
    let reader = kept_reader(&builds, &now);
    reader.index("de").await?;
    later(&now, 20 * MINUTE);
    reader.index("ja").await?;
    later(&now, 11 * MINUTE);

    assert_eq!(reader.release_idle(), strings(&["de"]));
    assert_eq!(reader.kept_languages(), strings(&["ja"]));
    later(&now, 20 * MINUTE);
    assert_eq!(reader.release_idle(), strings(&["ja"]));
    assert!(reader.kept_languages().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_language_the_docs_do_not_have_is_kept_as_english() -> TestResult {
    let builds = Arc::new(Builds::default());
    let now = start();
    let reader = kept_reader(&builds, &now);
    reader.index("xx").await?;
    assert_eq!(reader.kept_languages(), strings(&["en"]));
    later(&now, HALF_AN_HOUR);
    assert_eq!(reader.release_idle(), strings(&["en"]));
    Ok(())
}

/// Lets the tasks woken run.
async fn run_woken() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

fn tasks_alive() -> usize {
    tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks()
}

#[tokio::test(start_paused = true)]
async fn indexes_nobody_searches_are_let_go_every_five_minutes_by_one_check() -> TestResult {
    let builds = Arc::new(Builds::default());
    let now = start();
    let reader = kept_reader(&builds, &now);
    reader.index("de").await?;
    reader.index("nl").await?;
    run_woken().await;
    assert_eq!(reader.kept_languages(), strings(&["de", "nl"]));
    // One check, however many languages are kept.
    assert!(reader.is_checking_for_idle());
    assert_eq!(tasks_alive(), 1);

    // Without a search to start it; and it stops once none is kept.
    later(&now, 31 * MINUTE);
    tokio::time::advance(DOCS_INDEX_IDLE_CHECK).await;
    run_woken().await;
    assert!(reader.kept_languages().is_empty());
    assert!(!reader.is_checking_for_idle());
    assert_eq!(tasks_alive(), 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn the_check_starts_again_with_the_next_index_kept() -> TestResult {
    let builds = Arc::new(Builds::default());
    let now = start();
    let reader = kept_reader(&builds, &now);
    reader.index("sv").await?;
    later(&now, 31 * MINUTE);
    tokio::time::advance(DOCS_INDEX_IDLE_CHECK).await;
    run_woken().await;
    assert!(!reader.is_checking_for_idle());
    assert_eq!(tasks_alive(), 0);

    reader.index("sv").await?;
    run_woken().await;
    assert!(reader.is_checking_for_idle());
    assert_eq!(tasks_alive(), 1);
    assert_eq!(reader.kept_languages(), strings(&["sv"]));
    Ok(())
}

/// Node's check was unref'd, so it never kept the process up; here it holds the reader only
/// weakly, so it never keeps a reader - and its indexes - alive.
#[tokio::test(start_paused = true)]
async fn the_check_does_not_keep_a_reader_alive() -> TestResult {
    let builds = Arc::new(Builds::default());
    let reader = kept_reader(&builds, &start());
    reader.index("pt").await?;
    run_woken().await;
    assert!(reader.is_checking_for_idle());
    assert_eq!(Arc::strong_count(&builds.token), 2);

    drop(reader);
    // The reader, and the builder it holds, are let go at once...
    assert_eq!(Arc::strong_count(&builds.token), 1);
    // ...and the check ends when it next looks.
    tokio::time::advance(DOCS_INDEX_IDLE_CHECK).await;
    run_woken().await;
    assert_eq!(tasks_alive(), 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn clearing_the_cache_lets_every_index_and_the_check_go() -> TestResult {
    let builds = Arc::new(Builds::default());
    let reader = kept_reader(&builds, &start());
    reader.index("ko").await?;
    run_woken().await;
    assert!(reader.is_checking_for_idle());

    reader.clear_cache();
    assert!(!reader.is_checking_for_idle());
    assert!(reader.kept_languages().is_empty());
    tokio::time::advance(DOCS_INDEX_IDLE_CHECK).await;
    run_woken().await;
    assert_eq!(tasks_alive(), 0);
    Ok(())
}

// ============================================================================
// Node's tables (AIDocsReader.test.ts, DocsSearchWords.test.ts)
// ============================================================================

/// A language's question words (DocsSearchWords.test.ts).
const QUESTION_WORDS: &[(&str, &[&str])] = &[
    ("fr", &["comment", "je", "mon", "puis-je"]),
    ("es", &["como", "puedo", "mi"]),
    ("it", &["come", "posso", "mio"]),
    ("pt", &["como", "faco", "para", "meu"]),
    ("nl", &["hoe", "ik", "mijn"]),
    ("da", &["hvordan", "jeg", "mit", "min"]),
    ("no", &["hvordan", "jeg", "mitt"]),
    ("sv", &["hur", "jag", "min", "kan"]),
    ("ru", &["как", "мой", "моего", "свой"]),
    ("ko", &["어떻게", "내", "해야", "하나요"]),
    ("hi", &["मैं", "अपनी", "कैसे", "करूँ"]),
    ("fa", &["چطور", "را", "کنم"]),
    ("ja", &["どうすればいいですか", "するには", "を"]),
    ("zh-CN", &["如何", "我的"]),
    ("zh-TW", &["如何", "我的"]),
];

/// What a review of each list added (#8335): "how much/many", "I want", "should", the rest of
/// a verb a question writes apart where the docs write the verb some other way, and spoken
/// Persian's "یه" (a).
const QUESTION_WORDS_A_REVIEW_ADDED: &[(&str, &[&str])] = &[
    ("de", &["an", "aus", "ab", "muss", "möchte"]),
    ("fr", &["combien", "veux", "voudrais"]),
    ("es", &["cuanto", "cuantos", "quiero", "necesito"]),
    ("it", &["quanto", "voglio", "vorrei"]),
    ("pt", &["quanto", "quero", "gostaria", "preciso"]),
    ("nl", &["hoeveel", "wil", "zou"]),
    ("da", &["op"]),
    ("no", &["opp"]),
    ("sv", &["upp"]),
    ("ru", &["могут", "можете", "хочу"]),
    ("ja", &["ばいいですか", "いいですか"]),
    ("zh-CN", &["怎么办", "能不能"]),
    ("zh-TW", &["怎麼辦", "能不能"]),
    ("hi", &["लूँ", "लें", "दूँ", "चाहता", "मिलेगा"]),
    (
        "fa",
        &[
            "آیا",
            "چقدر",
            "یه",
            "نمی",
            "کنید",
            "میتوانم",
            "خواهم",
            "شوند",
        ],
    ),
];

/// Forms of a word that are one word (#7875, #8335, #8700, #8775).
const ONE_WORD: &[(&str, &[&str])] = &[
    (
        "no",
        &["nettsted", "nettstedet", "nettstedene", "nettsteder"],
    ),
    (
        "no",
        &["overvåker", "overvåke", "overvåking", "overvåkingen"],
    ),
    ("no", &["opprett", "oppretter", "opprette"]),
    ("da", &["websted", "webstedet", "websteder", "webstederne"]),
    ("da", &["overvåger", "overvåge", "overvågning"]),
    ("da", &["opret", "opretter", "oprette"]),
    ("da", &["hændelse", "hændelser", "hændelsen", "hændelserne"]),
    (
        "sv",
        &["övervakar", "övervaka", "övervakning", "övervakningen"],
    ),
    ("sv", &["webbplatsen", "webbplatser"]),
    ("sv", &["statussida", "statussidor", "statussidan"]),
    ("sv", &["skapa", "skapar"]),
    (
        "pt",
        &["monitor", "monitorar", "monitoramento", "monitores"],
    ),
    ("pt", &["agendo", "agendar", "agendamento", "agendamentos"]),
    ("pt", &["crio", "criar", "criação"]),
    ("es", &["monitor", "monitorear", "monitoreo", "monitores"]),
    ("es", &["configuro", "configurar", "configuración"]),
    ("es", &["página", "páginas"]),
    ("it", &["monitor", "monitorare", "monitoraggio"]),
    (
        "it",
        &[
            "pianifico",
            "pianificare",
            "pianificazione",
            "pianificazioni",
        ],
    ),
    ("fr", &["surveiller", "surveillance"]),
    ("fr", &["configurer", "configuration"]),
    ("fr", &["déclarer", "déclaration"]),
    ("nl", &["maak", "maken"]),
    ("nl", &["stel", "stellen"]),
    (
        "ru",
        &["сайт", "сайта", "сайтом", "сайте", "сайты", "сайтов"],
    ),
    ("ru", &["отслеживать", "отслеживание", "отслеживания"]),
    ("ru", &["монитор", "мониторить", "монитора", "мониторы"]),
    ("ru", &["расписание", "расписания"]),
    (
        "ko",
        &["웹사이트", "웹사이트를", "웹사이트에서", "웹사이트의"],
    ),
    (
        "ko",
        &[
            "모니터링",
            "모니터링하나요",
            "모니터링하려면",
            "모니터링하세요",
        ],
    ),
    ("fa", &["سایت", "سایتم"]),
    ("fa", &["مانیتور", "مانیتورم"]),
    ("hi", &["बनाना", "बनाऊँ", "बनाएँ", "बनाने"]),
    ("hi", &["घटना", "घटनाएँ", "घटनाओं"]),
    ("hi", &["नीति", "नीतियाँ", "नीतियां", "नीतियों"]),
    ("hi", &["कुंजी", "कुंजियाँ", "कुंजियां", "कुंजियों"]),
    ("hi", &["अनुमति", "अनुमतियाँ", "अनुमतियों"]),
    ("hi", &["सूची", "सूचियाँ", "सूचियों"]),
    (
        "fa",
        &[
            "ساخت",
            "ساختن",
            "ساخته",
            "بسازم",
            "بسازید",
            "سازد",
            "میسازم",
            "نمیسازد",
            "سازی",
        ],
    ),
    ("fa", &["گرفتن", "گرفته", "بگیرم", "بگیرید", "گیری"]),
    ("fa", &["نوشتن", "نوشته", "بنویسم", "بنویسید", "نویسی"]),
    ("fa", &["گذاشتن", "بگذارم", "گذاری"]),
    ("fa", &["فرستادن", "بفرستم", "فرستاده"]),
    (
        "fa",
        &[
            "مانیتور",
            "مانیتورها",
            "مانیتورهای",
            "مانیتورهایی",
            "مانیتورم",
        ],
    ),
    ("fa", &["تنظیم", "تنظیمات"]),
    ("fa", &["کاربر", "کاربران"]),
    ("fa", &["مشترک", "مشترکان"]),
    (
        "ko",
        &[
            "만들기",
            "만드나요",
            "만드세요",
            "만드는",
            "만든",
            "만듭니다",
            "만들어",
            "만들려면",
            "만들고",
            "만들어진",
        ],
    ),
    ("ko", &["끄기", "끄나요", "끄세요", "꺼져", "꺼짐"]),
    ("ko", &["켜기", "켜나요", "켜세요", "켜져", "켜짐"]),
    (
        "ko",
        &["가져오기", "가져오나요", "가져와", "가져온", "가져오기가"],
    ),
    ("ko", &["내보내기", "내보내나요", "내보낸", "내보냅니다"]),
    ("ko", &["받기", "받나요", "받습니다", "받으려면"]),
    ("ko", &["slack", "slack을", "slack에서", "slack의"]),
    ("ko", &["api", "api를", "api가"]),
    (
        "ru",
        &[
            "настроить",
            "настройка",
            "настройки",
            "настроек",
            "настройками",
            "настройте",
            "настраивать",
        ],
    ),
    (
        "ru",
        &["установить", "установка", "установки", "установите"],
    ),
    ("ru", &["проверить", "проверка", "проверок", "проверьте"]),
    ("ru", &["создать", "создайте"]),
    ("ru", &["включить", "включите"]),
    ("ru", &["пригласить", "приглашение", "приглашения"]),
    (
        "ru",
        &["подписаться", "подписка", "подписчики", "подписчиков"],
    ),
    (
        "sv",
        &[
            "monitor",
            "monitorer",
            "monitorn",
            "monitorns",
            "monitorerna",
        ],
    ),
    ("sv", &["villkor", "villkoret", "villkoren"]),
    (
        "sv",
        &["administratör", "administratörer", "administratören"],
    ),
    ("sv", &["lista", "listor", "listorna"]),
    (
        "fr",
        &["planifier", "planifiée", "planifie", "planification"],
    ),
    ("fr", &["notifier", "notifié", "notifie", "notification"]),
    ("fr", &["vérifier", "vérifiez", "vérifiées", "vérification"]),
    ("fr", &["envoi", "envoie"]),
    (
        "es",
        &[
            "suscribo",
            "suscriben",
            "suscribirse",
            "suscriptor",
            "suscriptores",
        ],
    ),
    ("es", &["funciona", "funcionan", "funcionar"]),
    ("es", &["monitorear", "monitorean", "monitor"]),
    ("pt", &["assinar", "assinam", "assinante", "assinantes"]),
    ("pt", &["enviar", "enviam", "enviamos", "envia"]),
    ("pt", &["receber", "recebem", "recebe"]),
    ("es", &["imagen", "imágenes"]),
    ("es", &["volumen", "volúmenes"]),
    ("pt", &["mensagem", "mensagens"]),
    ("pt", &["nuvem", "nuvens"]),
    ("es", &["orden", "órdenes", "ordenar"]),
    ("es", &["almacén", "almacenes", "almacenar"]),
    ("es", &["token", "tokens"]),
    ("es", &["mantén", "mantener"]),
    ("pt", &["token", "tokens"]),
    ("pt", &["stream", "streams"]),
    ("pt", &["program", "programs"]),
    ("pt", &["problem", "problems"]),
    (
        "de",
        &[
            "eskaliere",
            "eskalieren",
            "eskaliert",
            "eskalation",
            "eskalationen",
        ],
    ),
    (
        "de",
        &[
            "konfiguriere",
            "konfigurieren",
            "konfiguriert",
            "konfiguration",
        ],
    ),
    (
        "de",
        &["aktiviere", "aktivieren", "aktivierung", "aktivierungen"],
    ),
    ("de", &["installiere", "installieren", "installation"]),
];

/// Words that only look alike, which stay apart.
const APART: &[(&str, &str, &str)] = &[
    ("sv", "webbplats", "webbplatsövervakning"),
    ("ru", "сайт", "сеть"),
    ("ko", "추가", "추"),
    ("no", "nettsted", "nettst"),
    ("pt", "estado", "este"),
    ("hi", "सूची", "सूचना"),
    ("de", "rotation", "rot"),
    ("de", "rotieren", "rote"),
    ("de", "datiert", "daten"),
    ("de", "passiert", "passen"),
    ("de", "probieren", "probe"),
    ("fa", "داده", "داد"),
    ("fa", "میزبان", "میز"),
    ("fa", "مهمان", "مهم"),
    ("fa", "کاربرد", "کاربر"),
    ("fa", "نویسه", "نوشتن"),
    ("ko", "탐색기", "탐색"),
    ("ko", "수집기", "수집"),
    ("sv", "villkor", "villk"),
    ("fr", "partie", "partez"),
    ("fr", "série", "serez"),
];

/// A question in each docs language, and the words it asks about (#7875).
const ASKS_ABOUT: &[(&str, &str, &[&str])] = &[
    (
        "fr",
        "Comment surveiller mon site web ?",
        &["surveill", "sit", "web"],
    ),
    (
        "fr",
        "Comment puis-je surveiller mon site web ?",
        &["surveill", "sit", "web"],
    ),
    (
        "es",
        "¿Cómo puedo monitorear mi sitio web?",
        &["monitor", "siti", "web"],
    ),
    (
        "it",
        "Come posso monitorare il mio sito web?",
        &["monitor", "sit", "web"],
    ),
    (
        "pt",
        "Como faço para monitorar meu site?",
        &["monitor", "sit"],
    ),
    ("nl", "Hoe monitor ik mijn website?", &["monitor", "websit"]),
    (
        "da",
        "Hvordan overvåger jeg mit websted?",
        &["overvag", "websted"],
    ),
    (
        "no",
        "Hvordan overvåker jeg nettstedet mitt?",
        &["overvak", "nettsted"],
    ),
    (
        "sv",
        "Hur kan jag övervaka min webbplats?",
        &["overvak", "webbplat"],
    ),
    (
        "ru",
        "Как я могу отслеживать свой сайт?",
        &["отслежив", "сайт"],
    ),
    (
        "ko",
        "웹사이트를 모니터링하려면 어떻게 해야 하나요?",
        &["웹사이트", "모니터링"],
    ),
    (
        "hi",
        "मैं अपनी वेबसाइट की निगरानी कैसे करूँ?",
        &["वेबसाइट", "निगरानि"],
    ),
    (
        "fa",
        "چطور وب\u{200c}سایتم را پایش کنم؟",
        &["وب", "سایت", "پایش"],
    ),
    ("fa", "چطوری میشه یه مانیتور ساخت؟", &["مانیتور", "ساخت"]),
    ("fa", "چطور یک مانیتور بسازم؟", &["مانیتور", "ساخت"]),
    (
        "fa",
        "آیا می\u{200c}توانم مانیتورها را گروه\u{200c}بندی کنم؟",
        &["مانیتور", "گروه", "بندی"],
    ),
    ("ko", "Slack을 어떻게 연결하나요?", &["slack", "연결"]),
    ("ko", "모니터를 어떻게 만드나요?", &["모니터", "만들"]),
    ("ru", "Как установить агент?", &["установ", "агент"]),
    ("hi", "मैं OneUptime का बैकअप कैसे लूँ?", &["oneuptim", "बैकअप"]),
    (
        "nl",
        "Hoe zet ik tweestapsverificatie aan?",
        &["zet", "tweestapsverificati", "tweefactorauthenticati"],
    ),
    (
        "es",
        "¿Cómo se suscriben mis clientes a la página de estado?",
        &["suscrib", "client", "pagin", "estad"],
    ),
    (
        "pt",
        "Como meus clientes assinam a página de status?",
        &["client", "assin", "pagin", "statu"],
    ),
    ("zh-CN", "如何监控我的网站？", &["监控", "网站"]),
    ("zh-TW", "如何監控我的網站？", &["監控", "網站"]),
    (
        "ja",
        "ウェブサイトを監視するにはどうすればいいですか？",
        &["ウェ", "ェブ", "ブサ", "サイ", "イト", "監視"],
    ),
];

/// How to Reach Me's name in five languages: a page keeps its question words.
const PAGE_KEEPS_THEM: &[(&str, &str, &[&str])] = &[
    ("fr", "Comment me joindre", &["comment", "joindr"]),
    (
        "nl",
        "Hoe ik bereikbaar ben",
        &["hoe", "ik", "bereikbar", "ben"],
    ),
    (
        "ru",
        "Как со мной связаться",
        &["как", "со", "мной", "связ"],
    ),
    ("zh-CN", "如何联系我", &["如何", "何联", "联系", "系我"]),
    (
        "fa",
        "راه\u{200c}های تماس با من",
        &["راه", "های", "تماس", "با", "من"],
    ),
];

#[tokio::test]
async fn ai_markdown_reader_vocabulary_index_and_repo_docs_edge_cases() -> TestResult {
    // 1. ai_markdown::strip_inline_markdown edge cases (triggers find_tag_ends DP pass,
    // unclosed comments, multiple comments, trailing `<` after last `>`, unclosed backtick,
    // reference links, multiline `**`, emphasis at index 0, empty `**`).
    assert_eq!(
        strip_inline_markdown(
            "before <div a=\"unclosed <span b='x' c=y>mid</span> <!-- c1 --> <!-- c2 --> <!-- never <!-- again <tail"
        ),
        "before div a=\"unclosed mid !-- never !-- again tail"
    );
    assert_eq!(
        strip_inline_markdown("`orphan backtick"),
        "`orphan backtick"
    );
    assert_eq!(
        strip_inline_markdown("see [Docs Ref][r1] now"),
        "see Docs Ref now"
    );
    assert_eq!(
        strip_inline_markdown("**multiline\nstill bold"),
        "**multiline still bold"
    );
    assert_eq!(
        strip_inline_markdown("*leading* and **empty** ** end"),
        "leading and empty ** end"
    );

    // 2. summarize_docs_page with `@tab` non-prose, quotes, images, and long description.
    let summary = summarize_docs_page(
        "# Title\n\n@tab CLI\n> quote\n\nFirst prose sentence with *emphasis*.\n\n## Section One\nBody\n",
    );
    assert_eq!(summary.description, "First prose sentence with emphasis.");
    assert_eq!(summary.headings.len(), 1);

    // 3. DocsAiSource + build_docs_ai_index edge cases (non-/docs/ URL, invalid path, missing
    // content, Glossary with fenced code + mismatched shape + no-link term + unclosed marks).
    let nav = vec![DocsNavGroup {
        section: "Core".to_string(),
        title: "Core".to_string(),
        links: vec![
            DocsNavLink {
                title: "External".to_string(),
                url: "https://example.com".to_string(),
                is_guide: false,
            },
            DocsNavLink {
                title: "Traversal".to_string(),
                url: "/docs/../etc/passwd".to_string(),
                is_guide: false,
            },
            DocsNavLink {
                title: "Missing".to_string(),
                url: "/docs/core/missing".to_string(),
                is_guide: false,
            },
            DocsNavLink {
                title: "Glossary".to_string(),
                url: format!("/docs/{GLOSSARY_PAGE}"),
                is_guide: false,
            },
            DocsNavLink {
                title: "GermanNote".to_string(),
                url: "/docs/core/bereitschaft".to_string(),
                is_guide: false,
            },
        ],
    }];
    // First test glossary without English copy -> hits glossary_other_name_sections None branch.
    let mut mem_no_en = HashMap::new();
    mem_no_en.insert(
        ("de".to_string(), GLOSSARY_PAGE.to_string()),
        "# Glossar\n\n## Kern\n\n### Begriff\nDefinition.\n".to_string(),
    );
    let src_no_en = DocsAiSource::new(
        &nav,
        DocsContentStore {
            content_root: None,
            static_root: None,
            memory_pages: mem_no_en,
        },
        HashMap::new(),
    );
    let _idx_no_en = build_docs_ai_index(&src_no_en, "de");

    // Next test glossary with fenced code, single-paragraph no-link term, unclosed `**`,
    // and mismatched localized shape falling back to English.
    let mut mem = HashMap::new();
    mem.insert(
        ("en".to_string(), GLOSSARY_PAGE.to_string()),
        "# Glossary\n\n## Core\n\n### Monitor\nChecks uptime.\n\n```sh\necho hi\n```\n\nAlso **Ping** `probe` **unclosed [Monitor](/docs/monitor/overview)\n\n### Solo\nSingle paragraph without links.\n"
            .to_string(),
    );
    mem.insert(
        ("de".to_string(), GLOSSARY_PAGE.to_string()),
        "# Glossar\n\n## Andere Struktur\n\n### NurEins\nText.\n".to_string(),
    );
    mem.insert(
        ("de".to_string(), "core/bereitschaft".to_string()),
        "# Bereitschaftdienst\n\nDer Bereitschaftdienst organisiert Rufdienst.\n".to_string(),
    );
    let source = DocsAiSource::new(
        &nav,
        DocsContentStore {
            content_root: None,
            static_root: None,
            memory_pages: mem,
        },
        HashMap::new(),
    );
    let de_index = build_docs_ai_index(&source, "de");
    assert!(de_index.entry_count() > 0);
    assert!(!de_index.page_holds("nonexistent_term_xyz", 0, IN_PAGE_TITLE));
    // German synonym `"pager" -> "bereitschaft*"` hits `starting_with` branch because
    // `"bereitschaft"` itself is absent while `"bereitschaftsdienst"` is present.
    let q_terms = read_question(&de_index, "pager");
    assert!(
        q_terms.iter().any(|t| t.starts_with("bereitschaft")),
        "{q_terms:?}"
    );

    // 4. DocsAiReader Debug, pages(), with_placeholders(), read_page(missing), and failing builder.
    let reader = DocsAiReader::new(source).with_placeholders(DocsPlaceholderContext::default());
    assert_eq!(reader.pages().len(), 3);
    assert!(format!("{reader:?}").contains("DocsAiReader"));
    assert!(reader
        .read_page("core/does-not-exist", "en")
        .await?
        .is_none());

    let failing_reader = DocsAiReader::with_builder(Arc::new(|_| {
        Err("simulated index build failure".to_string())
    }));
    assert!(failing_reader.pages().is_empty());
    assert!(failing_reader.index("en").await.is_err());
    failing_reader.settled().await;
    failing_reader.clear_cache();

    // 5. DocsVocabulary size, term_at, starting_with & near tie-breaking, transposition edit distance.
    let vocab = DocsVocabulary::new([
        ("alert1".to_string(), 2),
        ("alertA".to_string(), 2),
        ("alerta".to_string(), 2),
        ("alert2".to_string(), 2),
        ("form".to_string(), 3),
    ]);
    assert_eq!(vocab.size(), 5);
    assert!(vocab.term_at(0).is_some());
    assert!(vocab.term_at(99).is_none());
    let starts = vocab.starting_with("alert", 4);
    assert_eq!(starts.len(), 4);
    let near = vocab.near("alert0", 1, 4);
    assert!(!near.is_empty());
    assert_eq!(within_edit_distance("from", "form", 1), Some(1));

    // 6. repo_docs::read_docs_nav_ts error and flag branches.
    let parsed_nav = read_docs_nav_ts(
        "/* block\ncomment */\nconst DocsNav: NavGroup[] = [\n{\ntitle: \"G\",\nsection: \"S\",\nlinks: [\n{\ntitle: \"L\",\nurl: \"/docs/a/b\",\nisGuide: false,\n},\n],\n},\n];\n",
    )?;
    assert_eq!(parsed_nav.len(), 1);
    assert!(!parsed_nav[0].links[0].is_guide);
    assert!(read_docs_nav_ts("const DocsNav: NavGroup[] = [\n{\n").is_err());
    assert!(
        read_docs_nav_ts("const DocsNav: NavGroup[] = [\n{\nunknownKey: \"x\",\n},\n];\n").is_err()
    );
    assert!(
        read_docs_nav_ts("const DocsNav: NavGroup[] = [\n{\ntitle: notjson,\n},\n];\n").is_err()
    );
    assert!(repo_docs_nav(std::path::Path::new("/nonexistent/oneuptime/docs/dir")).is_err());

    Ok(())
}
