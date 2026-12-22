//! A text OneUptime AI wrote, held to the facts it was given (Node's
//! `Types/DataSecurity/ComplianceFacts.ts` "What a fact says, and whether a draft held to it", and
//! `cleanSectionMarkdown` of `Types/DataSecurity/ImpactAssessment.ts`, at `9d77202ce4e`).
//!
//! A compliance draft - a record of processing's field, an impact assessment's part, an exposure's
//! notice - is written by OneUptime AI from facts plain code read, each with an id it cites
//! (`F3`). Before a draft is kept, its words are held to those facts:
//!
//! - the ids it cited are taken out of its words ([`without_fact_ids`]): the page folds the facts
//!   out instead;
//! - a number it says that none of the facts holds - a count, a date, a deadline it made up - drops
//!   it, once the law's own references ("Article 33(1)", "164.312(b)") are set aside
//!   ([`unfounded_numbers`]);
//! - a Markdown part keeps paragraphs and lists only: no heading, no HTML, no image and no link,
//!   whose words stay ([`clean_section_markdown`]).
//!
//! The patterns are Node's, run by OneUptime's ECMAScript engine (`ou_sandbox::js::regexp`), so a
//! text is matched and replaced as JavaScript matched and replaced it: `\d`, `\w` and `\b` are
//! ASCII, `.` and the classes read UTF-16 as Node did, and `$1` is the first group. A pattern that
//! did not compile would match nothing; a test compiles every one. Pure.

use crate::data_security::compliance_facts::{fact_content, fact_keys, fact_text};
use ou_database_agent::js::js_trim;
use ou_sandbox::js::regexp::{expand_replacement, JsRegExp};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

/// One of Node's patterns, compiled once.
pub(crate) type JsPattern = LazyLock<Option<Arc<JsRegExp>>>;

/// `new RegExp(source, flags)`, for a [`JsPattern`].
pub(crate) fn compile(source: &str, flags: &str) -> Option<Arc<JsRegExp>> {
    JsRegExp::compile(source, flags).ok()
}

/// `text.match(pattern)` of a global pattern: the text of every match, none overlapping another.
pub(crate) fn js_matches(pattern: Option<&JsRegExp>, text: &str) -> Vec<String> {
    let Some(regex) = pattern else {
        return Vec::new();
    };
    regex
        .find_all(text)
        .into_iter()
        .map(|found| text[found.byte_start..found.byte_end].to_string())
        .collect()
}

/// `text.replace(pattern, replacement)` of a global pattern: every match replaced, `$1` and the
/// other replacement patterns expanded as JavaScript expands them.
pub(crate) fn js_replace_all(pattern: Option<&JsRegExp>, text: &str, replacement: &str) -> String {
    let Some(regex) = pattern else {
        return text.to_string();
    };
    let mut out = String::with_capacity(text.len());
    let mut copied_up_to = 0;
    for found in regex.find_all(text) {
        out.push_str(&text[copied_up_to..found.byte_start]);
        out.push_str(&expand_replacement(replacement, text, &found));
        copied_up_to = found.byte_end;
    }
    out.push_str(&text[copied_up_to..]);
    out
}

/// `pattern.test(text)` of a pattern that is neither global nor sticky.
pub(crate) fn js_test(pattern: Option<&JsRegExp>, text: &str) -> bool {
    pattern.is_some_and(|regex| regex.match_at(text, 0, false).is_some())
}

/// `NUMBER_IN_TEXT`: a number as written in a text - "1,200" and "1200" are the same number,
/// "7.5" is 7.5.
static NUMBER_IN_TEXT: JsPattern = LazyLock::new(|| compile(r"\d[\d,]*(?:\.\d+)?", "g"));

/// `LEGAL_REFERENCE`: a GDPR or framework reference inside a sentence ("Article 6(1)(f)",
/// "Art. 32", "A.8.13", "164.312(b)") - its numbers are the law's, not a claim about the store.
static LEGAL_REFERENCE: JsPattern = LazyLock::new(|| {
    compile(
        r"\b(?:Art(?:icle)?s?\.?|Recital|Sec(?:tion)?\.?|§)\s*\d+(?:\s*-\s*\d+)?(?:\(\d+\))*(?:\([a-z]\))*|\b[A-Z]{1,3}\.?\d+(?:\.\d+)*(?:\([a-z0-9]+\))*|\b\d{3}\.\d{3}(?:\([a-z0-9]+\))+",
        "g",
    )
});

/// `FACT_IDS_IN_TEXT`: what a draft may not say - the ids of facts, which the page folds out
/// instead.
static FACT_IDS_IN_TEXT: JsPattern = LazyLock::new(|| {
    compile(
        r"\s*[([](\s*[A-Z]\d{1,3}\s*(?:[,;]\s*[A-Z]\d{1,3}\s*)*)[)\]]",
        "g",
    )
});

/// White space left before a stop, once an id is taken out.
static SPACE_BEFORE_STOP: JsPattern = LazyLock::new(|| compile(r"\s+([.,;:])", "g"));

static SPACES_AND_TABS: JsPattern = LazyLock::new(|| compile(r"[ \t]+", "g"));

static BLANK_LINES: JsPattern = LazyLock::new(|| compile(r"\n{3,}", "g"));

static WHITE_SPACE: JsPattern = LazyLock::new(|| compile(r"\s+", "g"));

static LINE_BREAK: JsPattern = LazyLock::new(|| compile(r"\r\n?", "g"));

static HTML_TAG: JsPattern = LazyLock::new(|| compile(r"<[^>]*>", "g"));

static IMAGE: JsPattern = LazyLock::new(|| compile(r"!\[[^\]]*\]\([^)]*\)", "g"));

static LINK: JsPattern = LazyLock::new(|| compile(r"\[([^\]]+)\]\([^)]*\)", "g"));

/// `MARKDOWN_HEADING`: a Markdown heading line - the document draws each part's heading itself.
static MARKDOWN_HEADING: JsPattern = LazyLock::new(|| compile(r"^\s{0,3}#{1,6}\s", ""));

/// `numbersOf`: the numbers a text says, each as `String(Number(...))` writes it - "1,200" is
/// "1200", "09" is "9" - or as written, when it is too long to be a number.
fn numbers_of(text: &str) -> Vec<String> {
    js_matches(NUMBER_IN_TEXT.as_deref(), text)
        .into_iter()
        .map(|written| {
            let value = written.replace(',', "").parse::<f64>().unwrap_or(f64::NAN);
            if value.is_finite() {
                number_to_js_string(value)
            } else {
                written
            }
        })
        .collect()
}

/// A JSON value as `JSON.stringify` writes it: no space, a number as JavaScript writes it.
fn js_json_text(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => match number.as_f64() {
            Some(number) if number.is_finite() => out.push_str(&number_to_js_string(number)),
            _ => out.push_str("null"),
        },
        Value::String(text) => {
            out.push_str(&serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string()));
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                js_json_text(item, out);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            out.push('{');
            for (index, (key, item)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_string()));
                out.push(':');
                js_json_text(item, out);
            }
            out.push('}');
        }
    }
}

/// `getFactNumbers`: every number a fact holds, in any of its values - a count, a day, a number in
/// a name.
pub fn fact_numbers(fact: &Value) -> HashSet<String> {
    let mut text = String::new();
    js_json_text(&fact_content(fact), &mut text);
    numbers_of(&text).into_iter().collect()
}

/// `getUnfoundedNumbers`: the numbers a text says that none of the facts holds - a count, a number
/// of days it made up - once the law's own references are set aside. A draft that says one is
/// dropped: a record that says "kept for 2 years" must rest on a fact that says so.
pub fn unfounded_numbers(text: &str, facts: &[Value]) -> Vec<String> {
    let known: HashSet<String> = facts.iter().flat_map(fact_numbers).collect();
    numbers_of(&js_replace_all(LEGAL_REFERENCE.as_deref(), text, " "))
        .into_iter()
        .filter(|number| !known.contains(number))
        .collect()
}

/// `withoutFactIds`: a text without the ids of the facts it cited.
pub fn without_fact_ids(text: &str) -> String {
    js_replace_all(
        SPACE_BEFORE_STOP.as_deref(),
        &js_replace_all(FACT_IDS_IN_TEXT.as_deref(), text, ""),
        "$1",
    )
}

/// The characters of a text (`Array.from(text).length`).
pub(crate) fn char_count(text: &str) -> usize {
    text.chars().count()
}

/// A text cut to `max_length` characters: when longer, its first `max_length - 1`, trimmed, and
/// an ellipsis (`` `${characters.slice(0, maxLength - 1).join("").trim()}…` ``).
pub(crate) fn cut_with_ellipsis(text: &str, max_length: usize) -> String {
    if char_count(text) <= max_length {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_length.saturating_sub(1)).collect();
    format!("{}…", js_trim(&kept))
}

/// A text OneUptime AI wrote, held to its facts (`HeldText`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldText {
    /// Its words, without the ids it cited.
    pub text: String,
    /// The keys of the facts it rests on.
    pub fact_keys: Vec<String>,
}

/// What [`hold_text_to_facts`] holds, as Node's `holdTextToFacts` is given it.
#[derive(Debug, Clone, Copy)]
pub struct TextToHold<'a> {
    /// The text, as the answer has it: anything but text is no text.
    pub text: Option<&'a Value>,
    /// The ids it cited, as the answer has them: anything but a list cites none.
    pub cited: Option<&'a Value>,
    /// The facts it was given.
    pub facts: &'a [Value],
    /// The most characters it keeps.
    pub max_length: usize,
    /// The fewest that say anything (8 when not given).
    pub min_length: Option<usize>,
    /// Whether it is put on one line (when not given, it is): `Some(false)` keeps its paragraphs.
    pub is_one_line: Option<bool>,
}

/// `holdTextToFacts`: a text OneUptime AI wrote, held to the facts it was given - cut to its
/// length, with the ids it cited taken out of the words; dropped when it cites no fact it was
/// given, says too little, or says a number none of the facts it cites holds.
pub fn hold_text_to_facts(hold: TextToHold<'_>) -> Option<HeldText> {
    let text = hold.text?.as_str()?;
    let ids: Vec<String> = hold
        .cited
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let keys = fact_keys(hold.facts, &ids);
    if keys.is_empty() {
        return None;
    }
    let spaced = if hold.is_one_line == Some(false) {
        let text = js_replace_all(SPACES_AND_TABS.as_deref(), text, " ");
        js_trim(&js_replace_all(BLANK_LINES.as_deref(), &text, "\n\n")).to_string()
    } else {
        js_trim(&js_replace_all(WHITE_SPACE.as_deref(), text, " ")).to_string()
    };
    let cleaned = js_trim(&without_fact_ids(&spaced)).to_string();
    let text = cut_with_ellipsis(&cleaned, hold.max_length);
    if char_count(&text) < hold.min_length.unwrap_or(8) {
        return None;
    }
    let cited: Vec<Value> = hold
        .facts
        .iter()
        .filter(|fact| keys.iter().any(|key| key == fact_text(fact, "key")))
        .cloned()
        .collect();
    if !unfounded_numbers(&text, &cited).is_empty() {
        return None;
    }
    Some(HeldText {
        text,
        fact_keys: keys,
    })
}

/// `cleanSectionMarkdown`: a part's words as a document may hold them - Markdown paragraphs and
/// lists, with no headings of its own (the document draws each part's), no HTML, no image and no
/// link: a link's words stay. Whatever a model, or a person, writes is cleaned the same way.
pub fn clean_section_markdown(markdown: &str) -> String {
    let text = js_replace_all(LINE_BREAK.as_deref(), markdown, "\n");
    let text = js_replace_all(HTML_TAG.as_deref(), &text, "");
    let text = js_replace_all(IMAGE.as_deref(), &text, "");
    let text = js_replace_all(LINK.as_deref(), &text, "$1");
    let text = text
        .split('\n')
        .filter(|line| !js_test(MARKDOWN_HEADING.as_deref(), line))
        .collect::<Vec<_>>()
        .join("\n");
    js_trim(&js_replace_all(BLANK_LINES.as_deref(), &text, "\n\n")).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn facts() -> Vec<Value> {
        vec![
            json!({ "id": "F1", "key": "store:holds", "kind": "StoreHolds", "dataTypes": ["Email address"],
                    "categories": ["Contact and identity"], "sensitivity": "Confidential", "records": 48000 }),
            json!({ "id": "F2", "key": "exposure:window", "kind": "ExposureWindow",
                    "foundAt": "2026-11-02T09:00:00.000Z", "start": "2026-11-02T09:00:00.000Z",
                    "startIsExact": false, "end": "2026-11-11T09:00:00.000Z", "endKind": "ResponseAction",
                    "isStillOpen": false, "hours": 216, "days": 9 }),
        ]
    }

    #[test]
    fn every_pattern_compiles() {
        for pattern in [
            &NUMBER_IN_TEXT,
            &LEGAL_REFERENCE,
            &FACT_IDS_IN_TEXT,
            &SPACE_BEFORE_STOP,
            &SPACES_AND_TABS,
            &BLANK_LINES,
            &WHITE_SPACE,
            &LINE_BREAK,
            &HTML_TAG,
            &IMAGE,
            &LINK,
            &MARKDOWN_HEADING,
        ] {
            assert!(pattern.is_some());
        }
    }

    #[test]
    fn a_number_is_read_as_javascript_writes_it() {
        assert_eq!(
            numbers_of("About 48,000 records, 09:00 on day 1.50 of 2026, 1,2,3 and 4."),
            vec!["48000", "9", "0", "1.5", "2026", "123", "4"]
        );
        // Too long to be a number: as written. Long enough to be one: as JavaScript writes it.
        let long = "9".repeat(400);
        assert_eq!(numbers_of(&long), vec![long.clone()]);
        assert_eq!(
            numbers_of("123456789012345678901234567890"),
            vec!["1.2345678901234568e+29"]
        );
    }

    #[test]
    fn a_fact_holds_every_number_in_any_of_its_values() {
        let numbers = fact_numbers(&facts()[1]);
        for number in ["2026", "11", "2", "9", "0", "216"] {
            assert!(numbers.contains(number), "{number}");
        }
        // Its id is not what it says.
        assert!(!fact_numbers(&json!({ "id": "F7", "key": "store" })).contains("7"));
        // A number kept as a float is the same number.
        assert!(fact_numbers(&json!({ "key": "store", "records": 48000.0 })).contains("48000"));
    }

    #[test]
    fn a_number_none_of_the_facts_holds_is_unfounded_once_the_law_s_references_are_set_aside() {
        let facts = facts();
        assert!(unfounded_numbers(
            "About 48,000 email addresses were open for 9 days, from 2 November 2026, 09:00 UTC.",
            &facts
        )
        .is_empty());
        assert_eq!(
            unfounded_numbers("About 50,000 email addresses, for 72 hours.", &facts),
            vec!["50000", "72"]
        );
        // The law's own numbers are not claims about the store.
        assert!(unfounded_numbers(
            "Under GDPR Article 33(1), Art. 34 and Recital 85, A.8.13 and 164.312(b), Section 5 - 7.",
            &facts
        )
        .is_empty());
        // "§" is a reference only after a word, as JavaScript's \b reads it.
        assert!(unfounded_numbers("Under Code§ 501", &facts).is_empty());
        assert_eq!(unfounded_numbers("Under § 501", &facts), vec!["501"]);
    }

    #[test]
    fn the_ids_a_text_cites_are_taken_out_of_its_words() {
        assert_eq!(
            without_fact_ids(
                "Open for 9 days (F1, F2). Due within 72 hours [F3]; see it (F4 ; G12) ."
            ),
            "Open for 9 days. Due within 72 hours; see it."
        );
        // Words in brackets are no ids.
        assert_eq!(
            without_fact_ids("Tell [contact details of your data protection officer] (soon)."),
            "Tell [contact details of your data protection officer] (soon)."
        );
    }

    #[test]
    fn a_text_is_held_to_the_facts_it_cites() {
        let facts = facts();
        let held = hold_text_to_facts(TextToHold {
            text: Some(&json!("  It holds   about 48,000\nemail addresses (F1). ")),
            cited: Some(&json!(["f1", 7, "F99"])),
            facts: &facts,
            max_length: 200,
            min_length: None,
            is_one_line: None,
        });
        assert_eq!(
            held,
            Some(HeldText {
                text: "It holds about 48,000 email addresses.".to_string(),
                fact_keys: vec!["store:holds".to_string()],
            })
        );
        // Paragraphs kept, when asked.
        let held = hold_text_to_facts(TextToHold {
            text: Some(&json!("It was open.\t\tFor 9 days.\n\n\n\nThen closed.")),
            cited: Some(&json!(["F2"])),
            facts: &facts,
            max_length: 200,
            min_length: None,
            is_one_line: Some(false),
        })
        .map(|held| held.text);
        assert_eq!(
            held.as_deref(),
            Some("It was open. For 9 days.\n\nThen closed.")
        );
    }

    #[test]
    fn a_text_that_cites_nothing_says_too_little_or_makes_a_number_up_is_dropped() {
        let facts = facts();
        let hold = |text: Value, cited: Value| {
            hold_text_to_facts(TextToHold {
                text: Some(&text),
                cited: Some(&cited),
                facts: &facts,
                max_length: 39,
                min_length: None,
                is_one_line: None,
            })
        };
        assert_eq!(hold(json!(7), json!(["F1"])), None);
        assert_eq!(hold(json!("It holds email addresses."), json!("F1")), None);
        assert_eq!(
            hold(json!("It holds email addresses."), json!(["F99"])),
            None
        );
        assert_eq!(hold(json!("Short."), json!(["F1"])), None);
        // Only the facts it cites: the window's 9 days are not the store's.
        assert_eq!(hold(json!("It was open for 9 days."), json!(["F1"])), None);
        // Cut to its length, with an ellipsis.
        assert_eq!(
            hold(
                json!("It holds about 48,000 email addresses of people, and more words."),
                json!(["F1"])
            )
            .map(|held| held.text),
            Some("It holds about 48,000 email addresses…".to_string())
        );
    }

    #[test]
    fn headings_html_images_and_links_are_cleaned_out_of_a_part() {
        assert_eq!(
            clean_section_markdown(
                "# A heading\r\n   ## Another\r\nSee [the store](https://example.com/a) <b>now</b>.\r\n#hashtag stays\n\n\n\n![a picture](https://example.com/b.png)- a list\n    # four spaces is no heading\n"
            ),
            "See the store now.\n#hashtag stays\n\n- a list\n    # four spaces is no heading"
        );
        assert_eq!(clean_section_markdown("  \n# Only a heading\n "), "");
    }

    #[test]
    fn a_text_is_cut_by_its_characters() {
        assert_eq!(cut_with_ellipsis("short", 10), "short");
        assert_eq!(cut_with_ellipsis("ab cd ef", 4), "ab…");
        assert_eq!(cut_with_ellipsis("ééééé", 3), "éé…");
        assert_eq!(char_count("😀é"), 2);
    }
}
