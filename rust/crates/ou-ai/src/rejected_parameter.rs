//! Node's `RejectedRequestParameter`: which request parameter a provider's
//! error says the model does not accept.
//!
//! OpenAI names the parameter in a field of its own (`param`), which the
//! adaptation reads first. Anthropic does not: its 400 carries a sentence
//! and nothing else, and the gateways in front of a model (LiteLLM,
//! Databricks, OpenRouter) pass the sentence on inside their own words.
//! Then the sentence is all there is to go on:
//!
//! - Anthropic: "`temperature` is deprecated for this model."
//! - OpenAI: "Unsupported parameter: 'top_p' is not supported with this model."
//! - Azure: "Unrecognized request argument supplied: top_k"
//! - Databricks: "Model ... does not support the temperature parameter."
//! - Pydantic: "top_k: Extra inputs are not permitted"
//!
//! A parameter counts as rejected only when the error both names it and
//! says it is not accepted. An error that names a parameter for another
//! reason, such as a value out of range or two parameters that cannot be
//! sent together, is the operator's to read: leaving the parameter out is
//! not what it asks for.

/// Node's `REJECTION_PHRASES`, each alternative of a pattern written out:
/// matched without regard to case, each standing alone at both ends (`\b`
/// in a JavaScript pattern without the `u` flag: next to no ASCII letter,
/// digit or underscore).
const REJECTION_PHRASES: [&str; 14] = [
    "deprecated",
    "not supported",
    "unsupported",
    "does not support",
    "do not support",
    "did not support",
    "doesn't support",
    "don't support",
    "not permitted",
    "unrecognised",
    "unrecognized",
    "no longer supported",
    "no longer accepted",
    "no longer available",
];

/// Node's `NAME_CHARACTER`, `/[A-Za-z0-9_]/`: a character that may be part of
/// a parameter's name, and a word character to a JavaScript `\b`.
fn is_name_character(byte: Option<&u8>) -> bool {
    byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}

/// Where `name` stands alone in `text`, the first time it does: with no
/// [`is_name_character`] on either side. `top_p` stands alone in "'top_p' is
/// not supported", but not in "top_p_threshold".
fn position_of_name(text: &str, name: &str) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(found) = text.get(from..).and_then(|rest| rest.find(name)) {
        let at = from + found;
        let end = at + name.len();
        if !is_name_character(at.checked_sub(1).and_then(|before| bytes.get(before)))
            && !is_name_character(bytes.get(end))
        {
            return Some(at);
        }
        // On from the next character: a name may start inside the one it was found in.
        from = at + name.chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Whether `error_text` says a parameter is not accepted, in any of Node's
/// `REJECTION_PHRASES`.
pub fn says_parameter_is_not_accepted(error_text: &str) -> bool {
    let text = error_text.to_ascii_lowercase();
    REJECTION_PHRASES
        .iter()
        .any(|phrase| position_of_name(&text, phrase).is_some())
}

/// The first of `candidates` that `error_text` names as not accepted, by where
/// it stands in the text, or `None` when it names none of them (Node's
/// `findIn`).
pub fn find_in<'a>(
    error_text: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    if !says_parameter_is_not_accepted(error_text) {
        return None;
    }
    candidates
        .into_iter()
        .filter_map(|candidate| {
            position_of_name(error_text, candidate).map(|position| (position, candidate))
        })
        .min_by_key(|(position, _)| *position)
        .map(|(_, candidate)| candidate)
}
