//! What an application's recordings show, whose they are and when they are made: the lists and
//! the choices of its session replay settings. One that could not do what it says is refused
//! when it is saved. What was stored before that is read so that nothing meant to be hidden is
//! shown.

use super::{css_selector, each_once, entries_of, texts_of, Checked};
use crate::js;
use serde_json::{json, Value};

/// Whether a recording waits until the visitor agrees (`SessionReplayConsentMode`).
pub(super) const CONSENT_MODES: [&str; 2] = ["NotRequired", "RequireExplicit"];
/// When a recording is uploaded (`SessionReplayCaptureTrigger`).
pub(super) const CAPTURE_TRIGGERS: [&str; 2] = ["Always", "OnErrorOrFrustration"];
/// How much a recording masks (`SessionReplayMaskingMode`).
pub(super) const MASKING_MODES: [&str; 3] =
    ["MaskSensitiveInputsOnly", "MaskInputsOnly", "MaskAllText"];

/// One of `choices`. `null` puts the setting back to its default.
pub(super) fn checked_choice(value: &Value, title: &str, choices: &[&str]) -> Checked<Value> {
    let is_one = value.as_str().is_some_and(|sent| choices.contains(&sent));
    if is_one || value.is_null() {
        return Ok(value.clone());
    }
    let sent = match value {
        Value::String(text) => format!("\"{}\"", js::refused_value(text)),
        other => js::refused_value(&other.to_string()),
    };
    let choices = match choices {
        [first @ .., last] => format!("{} or {last}", first.join(", ")),
        [] => String::new(),
    };
    Err(format!("{title} must be {choices}, not {sent}."))
}

/// A list of texts as it is stored: trimmed, each once. `kind` says what it lists, with an
/// example.
pub(super) fn checked_texts(value: &Value, title: &str, kind: &str) -> Checked<Value> {
    texts(value, title, kind).map(|texts| json!(texts))
}

fn texts(value: &Value, title: &str, kind: &str) -> Checked<Vec<String>> {
    texts_of(value)
        .map(each_once)
        .ok_or_else(|| format!("{title} must be a list of {kind}."))
}

/// A list of the elements a recording masks or leaves out. A selector no browser reads would
/// hide nothing.
pub(super) fn checked_selectors(value: &Value, title: &str, example: &str) -> Checked<Value> {
    let selectors = texts(value, title, &format!("CSS selectors, such as {example}"))?;
    for selector in &selectors {
        if let Some(problem) = css_selector::problem(selector) {
            return Err(format!(
                "{title}: \"{}\" {problem}",
                js::refused_value(selector)
            ));
        }
    }
    Ok(json!(selectors))
}

/// A list of texts as it is stored. Before it was checked, anything could be saved for one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTexts {
    /// What of it can be read, trimmed. A single text is a list of one.
    pub texts: Vec<String>,
    /// Whether that is all of it.
    pub is_whole: bool,
}

impl StoredTexts {
    /// Reads what is stored; nothing is no text.
    pub fn read(stored: Option<&Value>) -> Self {
        let entries = stored.map_or_else(Vec::new, |value| {
            entries_of(value).unwrap_or_else(|| vec![value.clone()])
        });
        let texts = entries.iter().filter_map(Value::as_str).map(js::trim);
        Self {
            texts: texts
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .collect(),
            is_whole: entries.iter().all(Value::is_string),
        }
    }
}

/// The origins recordings may come from; none is any. Where nothing of the setting can be read,
/// no page has the origin it names.
pub fn read_allowed_origins(stored: Option<&Value>) -> Vec<String> {
    let origins = StoredTexts::read(stored);
    match stored {
        Some(value) if origins.texts.is_empty() && !origins.is_whole => vec![value.to_string()],
        _ => origins.texts,
    }
}

/// Whether recording waits for the visitor's consent. It does for a mode there is not.
pub fn read_consent_mode(stored: Option<&str>) -> &'static str {
    match js::trim(stored.unwrap_or_default()) {
        "" | "NotRequired" => "NotRequired",
        _ => "RequireExplicit",
    }
}

/// When a recording is uploaded.
pub fn read_capture_trigger(stored: Option<&str>) -> &'static str {
    match stored {
        Some("OnErrorOrFrustration") => "OnErrorOrFrustration",
        _ => "Always",
    }
}

/// `parseSessionReplayMaskingMode`: a mode there is not masks all text.
pub fn parse_masking_mode(mode: Option<&str>) -> &'static str {
    MASKING_MODES
        .into_iter()
        .find(|known| mode == Some(*known))
        .unwrap_or("MaskAllText")
}

/// How much an application's recordings mask: all text too where one of the elements to mask
/// cannot be told.
pub fn read_masking_mode(stored: Option<&str>, mask_selectors: &StoredTexts) -> &'static str {
    parse_masking_mode(stored.filter(|_| mask_selectors.is_whole))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{saved, words};
    use super::*;

    const SELECTORS: [(&str, &str, &str); 2] = [
        (
            "sessionReplayMaskSelectors",
            "Additional mask selectors",
            "[\".customer-name\", \"#invoice-total\"]",
        ),
        (
            "sessionReplayBlockSelectors",
            "Block selectors",
            "[\"iframe.payment\", \".id-document\"]",
        ),
    ];

    #[test]
    fn elements_to_hide_are_stored_trimmed_and_each_once() {
        for (column, _, _) in SELECTORS {
            let sent = json!([
                " .id-document ",
                ".id-document",
                "",
                "[data-id=\"5\"], #total"
            ]);
            let kept = json!([".id-document", "[data-id=\"5\"], #total"]);
            assert_eq!(saved(column, sent.clone()), Ok(kept.clone()));
            // As the text a form sent, and as the settings page sends an emptied box.
            assert_eq!(saved(column, json!(sent.to_string())), Ok(kept));
            for none in [json!(null), json!([]), json!(""), json!(" \n"), json!("[]")] {
                assert_eq!(saved(column, none), Ok(json!([])));
            }
        }
    }

    #[test]
    fn elements_that_cannot_be_told_are_refused_with_what_to_send() {
        for (column, title, example) in SELECTORS {
            for no_list in [
                json!(".id-document"),
                json!(5),
                json!(true),
                json!({"selector": ".id-document"}),
                json!([".id-document", 5]),
                json!([null]),
                json!([[".id-document"]]),
                json!("[\".id-document\""),
            ] {
                assert_eq!(
                    words(saved(column, no_list)),
                    format!("{title} must be a list of CSS selectors, such as {example}.")
                );
            }
            for (selector, problem) in [
                (" div[ ", "\"div[\" is not a CSS selector: \"[\" is not closed."),
                (
                    ".total::before",
                    "\".total::before\" finds no element: \"before\" is only drawn. Name the element it belongs to.",
                ),
            ] {
                assert_eq!(
                    words(saved(column, json!([".id-document", selector]))),
                    format!("{title}: {problem}")
                );
            }
            let long = format!(".{}[", "a".repeat(200));
            assert_eq!(
                words(saved(column, json!([long]))),
                format!(
                    "{title}: \".{}…\" is not a CSS selector: \"[\" is not closed.",
                    "a".repeat(79)
                )
            );
        }
    }

    #[test]
    fn the_other_lists_hold_texts_only() {
        for (column, kind) in [
            (
                "sessionReplayAllowedOrigins",
                "Allowed origins must be a list of origins, such as [\"https://app.example.com\"].",
            ),
            (
                "sessionReplayIgnoreErrorPatterns",
                "Ignored error patterns must be a list of patterns, such as [\"ResizeObserver loop\"].",
            ),
            (
                "sessionReplayTracePropagationOrigins",
                "Trace propagation origins must be a list of origins, such as [\"https://api.example.com\"].",
            ),
        ] {
            assert_eq!(saved(column, json!([" a ", "b", "a", ""])), Ok(json!(["a", "b"])));
            for none in [json!(null), json!([]), json!("")] {
                assert_eq!(saved(column, none), Ok(json!([])));
            }
            for no_list in [json!("https://app.example.com"), json!({}), json!(["a", 5])] {
                assert_eq!(words(saved(column, no_list)), kind);
            }
        }
    }

    #[test]
    fn a_choice_there_is_not_is_refused_with_those_there_are() {
        for (column, choices, refusal) in [
            (
                "sessionReplayConsentMode",
                &CONSENT_MODES[..],
                "Consent must be NotRequired or RequireExplicit",
            ),
            (
                "sessionReplayCaptureTrigger",
                &CAPTURE_TRIGGERS[..],
                "When to upload a recording must be Always or OnErrorOrFrustration",
            ),
            (
                "sessionReplayMaskingMode",
                &MASKING_MODES[..],
                "Masking mode must be MaskSensitiveInputsOnly, MaskInputsOnly or MaskAllText",
            ),
        ] {
            for choice in choices {
                assert_eq!(saved(column, json!(choice)), Ok(json!(choice)));
            }
            assert_eq!(saved(column, json!(null)), Ok(json!(null)));
            for other in [
                json!("None"),
                json!(choices[0].to_lowercase()),
                json!(""),
                json!(5),
                json!([choices[0]]),
            ] {
                assert_eq!(
                    words(saved(column, other.clone())),
                    format!("{refusal}, not {other}.")
                );
            }
        }
    }

    #[test]
    fn what_was_stored_before_is_read_with_nothing_meant_to_be_hidden_shown() {
        let read = |stored: Value| {
            let list = StoredTexts::read(Some(&stored));
            (list.texts, list.is_whole)
        };
        let texts = |texts: &[&str]| {
            texts
                .iter()
                .map(|text| text.to_string())
                .collect::<Vec<_>>()
        };
        assert!(StoredTexts::read(None).is_whole);
        for none in [json!(null), json!([]), json!(""), json!([" "])] {
            assert_eq!(read(none), (Vec::new(), true));
        }
        for (stored, selectors) in [
            (json!([" .a ", ".b"]), texts(&[".a", ".b"])),
            (json!(" .a "), texts(&[".a"])),
            (json!(".a, .b"), texts(&[".a, .b"])),
            (json!("[\".a\", \".b\"]"), texts(&[".a", ".b"])),
        ] {
            assert_eq!(read(stored), (selectors, true));
        }
        for (stored, selectors) in [
            (json!([".a", 5]), texts(&[".a"])),
            (json!([{"selector": ".a"}]), Vec::new()),
            (json!({"selectors": [".a"]}), Vec::new()),
            (json!(false), Vec::new()),
        ] {
            assert_eq!(read(stored), (selectors, false));
        }

        let whole = StoredTexts::read(Some(&json!([".a"])));
        let broken = StoredTexts::read(Some(&json!([5])));
        for mode in MASKING_MODES {
            assert_eq!(read_masking_mode(Some(mode), &whole), mode);
            assert_eq!(read_masking_mode(Some(mode), &broken), "MaskAllText");
        }
        for mode in [None, Some(""), Some("Strict")] {
            assert_eq!(read_masking_mode(mode, &whole), "MaskAllText");
        }
        for (stored, waits) in [
            (None, false),
            (Some(""), false),
            (Some("NotRequired"), false),
            (Some("RequireExplicit"), true),
            (Some("requireExplicit"), true),
            (Some("None"), true),
        ] {
            let mode = read_consent_mode(stored);
            assert_eq!(mode == "RequireExplicit", waits, "{stored:?}: {mode}");
        }
        for (stored, origins) in [
            (json!([]), texts(&[])),
            (
                json!("https://a.example.com"),
                texts(&["https://a.example.com"]),
            ),
            (
                json!(["https://a.example.com", 5]),
                texts(&["https://a.example.com"]),
            ),
            // An empty list would let in every page.
            (json!([5]), texts(&["[5]"])),
            (json!({"origin": "x"}), texts(&["{\"origin\":\"x\"}"])),
        ] {
            assert_eq!(read_allowed_origins(Some(&stored)), origins, "{stored}");
        }
    }
}
