//! Tolerant JSON / JSON5 parser for user-typed workflow step JSON arguments
//! (`#14458` Finding 7, Node's `JSONFunctions.parse` JSON5 fallback).
//!
//! Accepts standard JSON first, as `JSON.parse` reads it, and on failure
//! normalizes common JSON5 syntax before parsing:
//! - Single-line (`// ...`) and block (`/* ... */`) comments outside string literals
//! - Single-quoted string literals (`'hello'`)
//! - Unquoted JavaScript identifier object keys (`{ foo: 1, $bar_2: 'x' }`)
//! - Trailing commas before `}` and `]`

use ou_config::js_json::{self, JsValue};
use serde_json::Value;

/// Parses `input` as JSON, falling back to JSON5-tolerant normalization when strict JSON fails.
pub fn parse_tolerant_json(input: &str) -> Result<Value, String> {
    parse_tolerant(input).map(Value::from)
}

/// [`parse_tolerant_json`], an object's keys in the order they were written in.
pub(crate) fn parse_tolerant(input: &str) -> Result<JsValue, String> {
    if let Some(value) = js_json::parse(input) {
        return Ok(value);
    }
    let normalized = normalize_json5_to_json(input)?;
    serde_json::from_str(&normalized).map_err(|error| error.to_string())
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

fn is_object_key_position(prev_significant: Option<char>) -> bool {
    matches!(prev_significant, Some('{' | ','))
}

/// Converts JSON5 subset (comments, single-quoted strings, unquoted keys, trailing commas)
/// into strict RFC 8259 JSON.
fn normalize_json5_to_json(input: &str) -> Result<String, String> {
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut out = String::with_capacity(input.len() + 16);
    let mut prev_sig: Option<char> = None;

    while i < len {
        let ch = chars[i];

        // Whitespace
        if ch.is_whitespace() {
            out.push(ch);
            i += 1;
            continue;
        }

        // Comments: `// ...` or `/* ... */`
        if ch == '/' && i + 1 < len {
            if chars[i + 1] == '/' {
                i += 2;
                while i < len && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            if chars[i + 1] == '*' {
                i += 2;
                let mut closed = false;
                while i + 1 < len {
                    if chars[i] == '*' && chars[i + 1] == '/' {
                        i += 2;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    return Err("Unterminated block comment in JSON".to_string());
                }
                continue;
            }
        }

        // Double-quoted string literal (preserve verbatim)
        if ch == '"' {
            out.push('"');
            i += 1;
            let mut closed = false;
            while i < len {
                let c = chars[i];
                out.push(c);
                i += 1;
                if c == '\\' && i < len {
                    out.push(chars[i]);
                    i += 1;
                } else if c == '"' {
                    closed = true;
                    break;
                }
            }
            if !closed {
                return Err("Unterminated string literal in JSON".to_string());
            }
            prev_sig = Some('"');
            continue;
        }

        // Single-quoted string literal -> convert to double-quoted JSON string
        if ch == '\'' {
            out.push('"');
            i += 1;
            let mut closed = false;
            while i < len {
                let c = chars[i];
                i += 1;
                if c == '\\' && i < len {
                    let next = chars[i];
                    i += 1;
                    match next {
                        '\'' => out.push('\''),
                        '"' => out.push_str("\\\""),
                        '\n' => {}
                        '\r' => {
                            if i < len && chars[i] == '\n' {
                                i += 1;
                            }
                        }
                        other => {
                            out.push('\\');
                            out.push(other);
                        }
                    }
                } else if c == '\'' {
                    closed = true;
                    break;
                } else if c == '"' {
                    out.push_str("\\\"");
                } else if c == '\n' {
                    out.push_str("\\n");
                } else if c == '\r' {
                    out.push_str("\\r");
                } else if c == '\t' {
                    out.push_str("\\t");
                } else {
                    out.push(c);
                }
            }
            if !closed {
                return Err("Unterminated single-quoted string literal in JSON".to_string());
            }
            out.push('"');
            prev_sig = Some('"');
            continue;
        }

        // Trailing comma: look ahead past whitespace & comments for `}` or `]`
        if ch == ',' {
            let next_sig = peek_next_significant(&chars, i + 1);
            if matches!(next_sig, Some('}' | ']')) {
                i += 1;
                continue;
            }
            out.push(',');
            prev_sig = Some(',');
            i += 1;
            continue;
        }

        // Unquoted identifier key at object key position (`{ key: ...` or `, key: ...`)
        if is_ident_start(ch) && is_object_key_position(prev_sig) {
            let start = i;
            i += 1;
            while i < len && is_ident_continue(chars[i]) {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            if peek_next_significant(&chars, i) == Some(':') {
                out.push('"');
                out.push_str(&ident);
                out.push('"');
                prev_sig = Some('"');
                continue;
            }
            // Not followed by `:` -> emit verbatim (e.g., `true`, `false`, `null` in array)
            out.push_str(&ident);
            prev_sig = chars.get(i.saturating_sub(1)).copied();
            continue;
        }

        out.push(ch);
        prev_sig = Some(ch);
        i += 1;
    }

    Ok(out)
}

fn peek_next_significant(chars: &[char], mut i: usize) -> Option<char> {
    let len = chars.len();
    while i < len {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == '/' && i + 1 < len {
            if chars[i + 1] == '/' {
                i += 2;
                while i < len && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            if chars[i + 1] == '*' {
                i += 2;
                while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                if i + 1 < len {
                    i += 2;
                } else {
                    return None;
                }
                continue;
            }
        }
        return Some(ch);
    }
    None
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
    }
}
