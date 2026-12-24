//! What a sender wrote as text and meant as something else.

use ou_config::js;

/// The boolean a text names: `true` or `false`, in any case and with or without white space around
/// it. OpenTelemetry's Python SDK writes `True`. Any other text names none.
pub(crate) fn flag(text: &str) -> Option<bool> {
    let text = js::trim(text);
    if text.eq_ignore_ascii_case("true") {
        Some(true)
    } else if text.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// The number a text writes, as JavaScript reads one: `5`, ` 5 `, `5.0`, `1.7e+18`. None for a
/// blank text, for one that writes no number, and for one past what a double holds.
pub(crate) fn number(text: &str) -> Option<f64> {
    let text = js::trim(text);
    let number = (!text.is_empty()).then(|| js::number(text));
    number.filter(|number| number.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_writes_a_number_as_javascript_reads_it() {
        for (text, written) in [
            ("5", Some(5.0)),
            (" 5 ", Some(5.0)),
            ("5.0", Some(5.0)),
            ("-5.5", Some(-5.5)),
            ("+5", Some(5.0)),
            (".5", Some(0.5)),
            ("1e3", Some(1000.0)),
            ("1.7661234567890123e+18", Some(1_766_123_456_789_012_300.0)),
            ("", None),
            (" ", None),
            ("five", None),
            ("5 ms", None),
            ("5,5", None),
            ("1_000", None),
            ("NaN", None),
            ("Infinity", None),
            ("inf", None),
            ("1e999", None),
        ] {
            assert_eq!(number(text), written, "{text:?}");
        }
    }

    #[test]
    fn a_text_names_a_boolean_in_any_case() {
        for (text, named) in [
            ("true", Some(true)),
            ("True", Some(true)),
            ("TRUE", Some(true)),
            (" True\n", Some(true)),
            ("\u{feff}true\u{a0}", Some(true)),
            ("false", Some(false)),
            ("False", Some(false)),
            (" FALSE ", Some(false)),
            ("", None),
            (" ", None),
            ("1", None),
            ("0", None),
            ("yes", None),
            ("t", None),
            ("true.", None),
            ("tr ue", None),
            ("\"true\"", None),
            ("none", None),
        ] {
            assert_eq!(flag(text), named, "{text:?}");
        }
    }
}
