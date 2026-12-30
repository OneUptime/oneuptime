//! Tolerant JSON / JSON5 parser for user-typed workflow step JSON arguments
//! (`#14458` Finding 7, Node's `JSONFunctions.parse` JSON5 fallback).
//!
//! Accepts standard JSON first, as `JSON.parse` reads it, and on failure
//! normalizes common JSON5 syntax before parsing:
//! - Single-line (`// ...`) and block (`/* ... */`) comments outside string literals
//! - Single-quoted string literals (`'hello'`)
//! - Unquoted JavaScript identifier object keys (`{ foo: 1, $bar_2: 'x' }`)
//! - Trailing commas before `}` and `]`
//! - Tabs and other control characters in a string, and a line that goes on after a `\`
//! - `\'`, `\x41` and other escapes in a string: a character that needs none stands for itself
//! - `+1`, `.5`, `5.` and `0x1F`, but not `Infinity` and `NaN`, which JSON cannot hold

use ou_config::js::{is_line_terminator, is_whitespace};
use ou_config::js_json::{self, JsValue};
use ou_config::TextRoom;
use serde_json::Value;

use crate::template::MAX_SETTINGS_MB;

/// Parses `input` as JSON, falling back to JSON5-tolerant normalization when strict JSON fails.
pub fn parse_tolerant_json(input: &str) -> Result<Value, String> {
    parse_tolerant(input).map(Value::from)
}

/// [`parse_tolerant_json`], an object's keys in the order they were written in.
pub(crate) fn parse_tolerant(input: &str) -> Result<JsValue, String> {
    if let Some(value) = js_json::parse(input) {
        return Ok(value);
    }
    let json = normalize_json5_to_json(input)?;
    // What a step may take was counted of the text as JSON, which has no single quotes.
    TextRoom::of_megabytes(MAX_SETTINGS_MB)
        .fits_value_of(&json)
        .map_err(|too_long| too_long.to_string())?;
    match js_json::parse(&json) {
        Some(value) => Ok(value),
        // Its error names the place.
        None => serde_json::from_str(&json).map_err(|error| error.to_string()),
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_ident_continue(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn is_object_key_position(prev_significant: Option<char>) -> bool {
    matches!(prev_significant, Some('{' | ','))
}

fn is_value_position(prev_significant: Option<char>) -> bool {
    matches!(prev_significant, None | Some('[' | ',' | ':'))
}

/// Converts JSON5 subset (comments, single-quoted strings, unquoted keys, trailing commas)
/// into strict RFC 8259 JSON.
fn normalize_json5_to_json(input: &str) -> Result<String, String> {
    let mut out = String::with_capacity(input.len() + 16);
    let mut prev_sig: Option<char> = None;
    let mut rest = input;

    while let Some(ch) = rest.chars().next() {
        let after = &rest[ch.len_utf8()..];

        if is_whitespace(ch) {
            // JSON knows four of them. Errors name the line.
            out.push(if ch == '\n' { ch } else { ' ' });
            rest = after;
            continue;
        }

        if let Some(comment) = comment_of(ch, after) {
            rest = after_comment(comment).ok_or("Unterminated block comment in JSON")?;
            continue;
        }

        if ch == '"' || ch == '\'' {
            rest = copy_string(after, ch, &mut out).ok_or("Unterminated string literal in JSON")?;
            prev_sig = Some('"');
            continue;
        }

        // Trailing comma
        if ch == ',' && matches!(next_significant(after), Some('}' | ']')) {
            rest = after;
            continue;
        }

        // Unquoted identifier key at object key position (`{ key: ...` or `, key: ...`)
        if is_ident_start(ch) && is_object_key_position(prev_sig) {
            let end = rest
                .find(|c: char| !is_ident_continue(c))
                .unwrap_or(rest.len());
            let (ident, after) = rest.split_at(end);
            rest = after;
            if next_significant(after) == Some(':') {
                out.push('"');
                out.push_str(ident);
                out.push('"');
                prev_sig = Some('"');
            } else {
                // Not followed by `:` -> emit verbatim (e.g., `true`, `false`, `null` in array)
                out.push_str(ident);
                prev_sig = ident.chars().last();
            }
            continue;
        }

        if is_value_position(prev_sig) {
            if let Some((number, after)) = number_as_json(rest) {
                out.push_str(&number);
                prev_sig = Some('0');
                rest = after;
                continue;
            }
        }

        out.push(ch);
        prev_sig = Some(ch);
        rest = after;
    }

    Ok(out)
}

/// The number at the start of `text` as JSON writes it, up to its exponent, and what follows.
fn number_as_json(text: &str) -> Option<(String, &str)> {
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(unsigned) => ("-", unsigned),
        None => ("", text.strip_prefix('+').unwrap_or(text)),
    };
    if let Some(hex) = unsigned.strip_prefix("0x").or(unsigned.strip_prefix("0X")) {
        let (digits, after) = split_digits(hex, char::is_ascii_hexdigit);
        let number = digits
            .chars()
            .filter_map(|digit| digit.to_digit(16))
            .fold(0.0, |number, digit| number * 16.0 + f64::from(digit));
        return (!digits.is_empty()).then(|| (format!("{sign}{number}"), after));
    }
    let (whole, after) = split_digits(unsigned, char::is_ascii_digit);
    let Some(decimals) = after.strip_prefix('.') else {
        // JSON writes one without a point alike, and errors count the characters.
        return (!whole.is_empty()).then(|| (format!("{sign}{whole}"), after));
    };
    let (decimals, after) = split_digits(decimals, char::is_ascii_digit);
    // On either side of the point JSON has a digit at least.
    (!whole.is_empty() || !decimals.is_empty())
        .then(|| (format!("{sign}{whole:0>1}.{decimals:0<1}"), after))
}

/// The digits at the start of `text`, and what follows them.
fn split_digits(text: &str, is_digit: fn(&char) -> bool) -> (&str, &str) {
    text.split_at(text.chars().take_while(is_digit).count())
}

/// The comment that `character` starts, without it: `// ...` or `/* ... */`.
fn comment_of(character: char, after: &str) -> Option<&str> {
    (character == '/' && after.starts_with(['/', '*'])).then_some(after)
}

/// What follows a [`comment_of`]; `None` when a block comment has no end.
fn after_comment(comment: &str) -> Option<&str> {
    match comment.strip_prefix('*') {
        Some(block) => block.split_once("*/").map(|(_, after)| after),
        None => Some(
            comment
                .find(is_line_terminator)
                .map_or("", |end| &comment[end..]),
        ),
    }
}

/// The first character of `text` that is neither white space nor in a comment.
fn next_significant(mut text: &str) -> Option<char> {
    loop {
        text = text.trim_start_matches(is_whitespace);
        let character = text.chars().next()?;
        match comment_of(character, &text[character.len_utf8()..]) {
            Some(comment) => text = after_comment(comment)?,
            None => return Some(character),
        }
    }
}

/// Writes the string that `text` holds up to `quote` as JSON writes one, and gives what follows
/// it; `None` when it has no end.
fn copy_string<'t>(text: &'t str, quote: char, out: &mut String) -> Option<&'t str> {
    out.push('"');
    let mut characters = text.chars();
    loop {
        match characters.next()? {
            end if end == quote => {
                out.push('"');
                return Some(characters.as_str());
            }
            '\\' => match characters.next()? {
                // The text goes on in the next line.
                '\r' => {
                    let line = characters.as_str();
                    characters = line.strip_prefix('\n').unwrap_or(line).chars();
                }
                line_end if is_line_terminator(line_end) => {}
                // An escape of JSON, or none at all, which the reader of the JSON refuses.
                escaped @ ('"' | '\\' | 'b' | 'f' | 'n' | 'r' | 't' | 'u' | '1'..='9') => {
                    out.extend(['\\', escaped]);
                }
                '0' => push_in_string(out, '\0'),
                'v' => push_in_string(out, '\u{b}'),
                // Its two digits follow.
                'x' => out.push_str("\\u00"),
                itself => push_in_string(out, itself),
            },
            // JSON5 has no line break in a string. In single quotes one was always taken here.
            line_break @ ('\n' | '\r') if quote == '"' => out.push(line_break),
            other => push_in_string(out, other),
        }
    }
}

/// Writes a character of a string as JSON writes it.
fn push_in_string(out: &mut String, character: char) {
    match character {
        '"' => out.push_str("\\\""),
        control if control < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(control))),
        other => out.push(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_trailing_commas_comments_single_quotes_and_unquoted_keys() {
        let input = r#"
        {
            // Line comment
            title: 'Database outage',
            /* Block comment */
            url: "https://example.com/a//b",
            customFields: {
                jiraKey: 'OPS-42',
            },
            tags: ['p1', 'db',],
        }
        "#;
        let parsed = parse_tolerant_json(input);
        assert_eq!(
            parsed,
            Ok(json!({
                "title": "Database outage",
                "url": "https://example.com/a//b",
                "customFields": { "jiraKey": "OPS-42" },
                "tags": ["p1", "db"]
            }))
        );
    }

    #[test]
    fn preserves_escaped_quotes_and_rejects_broken_json() {
        let parsed = parse_tolerant_json(r#"{ msg: 'say "hi" \'there\'' }"#);
        assert_eq!(parsed, Ok(json!({ "msg": "say \"hi\" 'there'" })));
        assert!(parse_tolerant_json("{ broken").is_err());

        // Single-quoted escapes, line continuations, raw control chars, comments before trailing comma, & unterminated errors
        let complex = "{\n  a: 'line1\\\nline2\\\r\nline3\\t\"q\"\n\r\t',\n  arr: [true, false, null, // comment\n  /* block */ ],\n  dq: \"esc\\\"quote\"\n}";
        let ok = parse_tolerant_json(complex);
        assert!(ok.is_ok(), "{ok:?}");
        assert!(parse_tolerant_json("{ /* unterminated").is_err());
        assert!(parse_tolerant_json("{ \"unterminated").is_err());
        assert!(parse_tolerant_json("{ 'unterminated").is_err());
        assert!(parse_tolerant_json("{ a: 1, /* unclosed").is_err());
        assert!(parse_tolerant_json("{ a: 'x\\").is_err());
    }

    #[test]
    fn strings_in_both_quotes_hold_what_json5_takes() {
        for (text, expected) in [
            (r#"["It\'s", 'It\'s']"#, json!(["It's", "It's"])),
            ("[\"a\tb\", 'a\tb']", json!(["a\tb", "a\tb"])),
            (
                "[\"\u{1b}[31mERROR\u{1b}[0m\", '\u{1b}']",
                json!(["\u{1b}[31mERROR\u{1b}[0m", "\u{1b}"]),
            ),
            (
                "[\"a\\\nb\", 'a\\\r\nb', \"a\\\rb\"]",
                json!(["ab", "ab", "ab"]),
            ),
            (
                "['a\nb', \"// no comment\", '/* nor this */']",
                json!(["a\nb", "// no comment", "/* nor this */"]),
            ),
            (
                r#"['100\%', "\_a\_", '\x41\0\v', '\ud83d']"#,
                json!(["100%", "_a_", "A\0\u{b}", "\u{fffd}"]),
            ),
            (
                "[+1, .5, -5., 0x1F, -0Xa, 5.e1, 12.25, 1e3,]",
                json!([1, 0.5, -5, 31, -10, 50, 12.25, 1000]),
            ),
            ("[1, // it's one\n 2, /* don't */ 3 /**/]", json!([1, 2, 3])),
            ("{größe: 1, _a$1: 2,}", json!({ "größe": 1, "_a$1": 2 })),
            ("\u{feff}{\u{a0}a: 1,\u{a0}}", json!({ "a": 1 })),
        ] {
            assert_eq!(parse_tolerant_json(text), Ok(expected), "{text}");
        }
        // JSON5 has no line break in a string either.
        for text in [
            "[\"a\nb\"]",
            "[1 2]",
            "[/]",
            "[1, /*/ 2]",
            r"['\1']",
            r"['\x4']",
            "[01,]",
            "[1.5.5]",
            "[+]",
            "[.]",
            "[0x]",
            "[NaN]",
        ] {
            assert!(parse_tolerant_json(text).is_err(), "{text}");
        }
    }

    // A `"` in single quotes opens nothing: what follows it is counted for what it is.
    #[test]
    fn a_text_that_makes_too_many_values_is_refused_before_they_are_made() {
        let text = format!("['\"', {}]", "[],".repeat(1_500_000));
        let too_long = TextRoom::of_megabytes(MAX_SETTINGS_MB).take(usize::MAX);
        assert_eq!(
            parse_tolerant_json(&text).err(),
            too_long.err().map(|error| error.to_string())
        );
    }
}
