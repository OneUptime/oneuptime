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

#[cfg(test)]
mod tests {
    use super::*;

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
