//! A monitor's URL as what its check reports names it (Node's
//! `MonitorUrlInText`, #10785): the server fills a monitor's secrets into the
//! URL it hands the probe, and a probe from before the probe wrote its own
//! reports so put that URL whole into its errors. Every http or https URL in
//! what a probe says of a check - its failure cause, each attempt's, why its
//! request failed, an External Status Page check's own - is named by its
//! scheme, host and port alone before the check is judged or kept: an
//! incident's root cause and its notifications read the check as written here.

use crate::json::truthy;
use serde_json::{Map, Value};

/// What a text says for an address that is not a URL: never the text itself.
pub const NOT_A_URL: &str = "(an address that is not a URL)";

/// What ends a sentence after a URL rather than the URL itself.
const TRAILING_PUNCTUATION: [char; 9] = ['.', ',', ';', ':', '!', '?', ')', ']', '}'];

/// The brackets a URL may open, each with the one that closes it.
const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

/// A URL by its scheme, host and port: never its path, query, fragment or
/// credentials, where a secret goes.
fn write(url: &str) -> String {
    let Ok(parsed) = url::Url::parse(url) else {
        return NOT_A_URL.to_string();
    };
    // An http or https URL that parses has a host (WHATWG URL).
    let host = parsed.host_str().unwrap_or_default();
    match parsed.port() {
        Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    }
}

/// A word character as JavaScript's `\b` reads one.
fn is_word(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

/// What JavaScript's `\s` matches.
fn is_space(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// What no URL a request is sent to holds as it is: a space, a quote, an
/// angle bracket or a backtick.
fn ends_url(character: char) -> bool {
    is_space(character) || matches!(character, '"' | '\'' | '<' | '>' | '`')
}

/// The length of the http or https URL that starts `text` at `at`, if one
/// does (`/\bhttps?:\/\/[^\s"'<>`]+/gi`).
fn url_at(text: &str, at: usize) -> Option<usize> {
    if text[..at].chars().next_back().is_some_and(is_word) {
        return None;
    }
    let rest = &text[at..];
    let scheme = rest
        .get(..4)
        .filter(|scheme| scheme.eq_ignore_ascii_case("http"))?;
    let mut length = scheme.len();
    if rest[length..].starts_with(['s', 'S']) {
        length += 1;
    }
    if !rest[length..].starts_with("://") {
        return None;
    }
    length += 3;
    let tail = rest[length..]
        .char_indices()
        .find(|(_, character)| ends_url(*character))
        .map_or(rest.len() - length, |(end, _)| end);
    (tail > 0).then_some(length + tail)
}

/// Where a URL found in a text ends: before the sentence marks after it, but
/// never before a closing bracket the URL itself opened.
fn end_of_url(found: &str) -> usize {
    let count = |wanted: char| {
        found
            .chars()
            .filter(|character| *character == wanted)
            .count()
    };
    let mut open: Vec<(char, usize, usize)> = BRACKETS
        .iter()
        .map(|(opening, closing)| (*closing, count(*opening), count(*closing)))
        .collect();
    let mut end = found.len();
    while let Some(last) = found[..end]
        .chars()
        .next_back()
        .filter(|last| TRAILING_PUNCTUATION.contains(last))
    {
        if let Some(bracket) = open.iter_mut().find(|(closing, _, _)| *closing == last) {
            // Taken off, this one would leave a bracket the URL opened unclosed.
            if bracket.1 >= bracket.2 {
                break;
            }
            bracket.2 -= 1;
        }
        end -= last.len_utf8();
    }
    end
}

/// A text with every http or https URL in it written by its scheme, host and
/// port, the sentence around it kept (`MonitorUrlInText.writeUrls`, as the
/// server calls it: with no URLs it knows were sent).
pub fn write_urls(text: &str) -> String {
    let mut written = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while let Some(character) = text[at..].chars().next() {
        let Some(length) = url_at(text, at) else {
            at += character.len_utf8();
            continue;
        };
        let found = &text[at..at + length];
        let end = end_of_url(found);
        written.push_str(&text[copied..at]);
        written.push_str(&write(&found[..end]));
        written.push_str(&found[end..]);
        at += length;
        copied = at;
    }
    written.push_str(&text[copied..]);
    written
}

/// Writes the string at `key` so, when it is one.
fn write_text_at(map: &mut Map<String, Value>, key: &str) {
    if let Some(Value::String(text)) = map.get_mut(key) {
        *text = write_urls(text);
    }
}

/// Each of a check's attempts (`probeAttempts`), when it has any, with its
/// failure cause written so (`writeAttempts`).
fn write_attempts(check: &mut Map<String, Value>) {
    if !truthy(check.get("probeAttempts")) {
        return;
    }
    let attempts = check.get_mut("probeAttempts").and_then(Value::as_array_mut);
    for attempt in attempts.into_iter().flatten() {
        if let Some(attempt) = attempt.as_object_mut() {
            write_text_at(attempt, "failureCause");
        }
    }
}

/// What a probe reports of a check, every URL in it written so
/// (`MonitorUrlInText.writeProbeResponse`): its failure cause, each
/// attempt's, why its request failed, and an External Status Page check's
/// own. Everything else is kept as it was.
pub fn write_probe_response(response: &mut Value) {
    let Some(response) = response.as_object_mut() else {
        return;
    };
    write_text_at(response, "failureCause");
    write_attempts(response);
    if truthy(response.get("requestFailedDetails")) {
        for details in response
            .get_mut("requestFailedDetails")
            .and_then(Value::as_object_mut)
            .into_iter()
        {
            write_text_at(details, "errorDescription");
            write_text_at(details, "rawErrorMessage");
        }
    }
    for page in response
        .get_mut("externalStatusPageResponse")
        .and_then(Value::as_object_mut)
        .into_iter()
    {
        write_text_at(page, "failureCause");
        write_attempts(page);
    }
}
