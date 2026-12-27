//! JSON whose end is missing. A client that cuts a long text off does not look at what is in it:
//! Gemini CLI does so at 10,000 characters, an OpenTelemetry SDK at its limit for an attribute.
//! What stands before the cut can still be read.

use ou_config::js::trim;
use serde_json::Value;

use super::attributes::{half_of_a_character, parse_json};

/// How the mark opens that Gemini CLI leaves where it cut a text off, with the length the text
/// had: `...[TRUNCATED: original length 52133]`.
const MARK: &str = "[TRUNCATED";

/// What there is of a text whose end was cut off: the list, the map or the text in quotes it
/// begins, or the text before the mark. Nothing when nothing says that it was cut off.
pub(super) fn read_cut_off(text: &str) -> Option<Value> {
    let text = trim(text);
    let marked = before_the_mark(text);
    // Without a mark, numbers in brackets can be all there was: `[1, 2`.
    let can_be_json = match marked {
        Some(kept) => kept.starts_with(['[', '{', '"']),
        None => text.starts_with(['[', '{']) && text.contains('"'),
    };
    can_be_json
        .then(|| parse_json(&closed(marked.unwrap_or(text))?))
        .flatten()
        .or_else(|| marked.map(Value::from))
}

fn before_the_mark(text: &str) -> Option<&str> {
    let (before, mark) = text.rsplit_once(MARK)?;
    matches!(mark.split_once(']'), Some((_, "")))
        .then(|| before.strip_suffix("...").unwrap_or(before))
}

/// The list, the map or the text in quotes that `text` begins, closed where it stops. A text in
/// it keeps what there is of it; half a name, or a name without its value, is left out. Nothing
/// when `text` begins none of them: `[BUG] It is slow` does not.
fn closed(text: &str) -> Option<String> {
    // What closes each list and map that is open.
    let mut open: Vec<char> = Vec::new();
    let mut at = 0;
    // Up to where it can be read.
    let mut whole_to = 0;
    // Whether a text there is a value, and not the name of one.
    let mut is_value = true;
    while let Some(character) = text.get(at..)?.chars().next() {
        let from = at;
        at += character.len_utf8();
        match character {
            ' ' | '\n' | '\r' | '\t' => {}
            '[' | '{' => {
                open.push(if character == '[' { ']' } else { '}' });
                is_value = character == '[';
                whole_to = at;
            }
            ']' | '}' => {
                if open.pop() != Some(character) || open.is_empty() {
                    return None;
                }
                whole_to = at;
            }
            ',' => is_value = open.last() == Some(&']'),
            ':' => is_value = true,
            '"' => {
                let (length, is_closed) = text_in_quotes(text.get(at..)?);
                at += length;
                if is_closed {
                    // More stands after a text of its own: a quote only opens what was said.
                    if open.is_empty() {
                        return None;
                    }
                    at += 1;
                } else if is_value {
                    return Some(format!("{}\"{}", text.get(..at)?, closing(&open)));
                } else {
                    break;
                }
                if is_value {
                    whole_to = at;
                }
            }
            _ => {
                let rest = text.get(from..)?;
                let Some(length) = rest.find([',', ']', '}', ' ', '\n', '\r', '\t']) else {
                    if may_go_on(rest) {
                        break;
                    }
                    return None;
                };
                if !is_value || parse_json(rest.get(..length)?).is_none() {
                    return None;
                }
                at = from + length;
                whole_to = at;
            }
        }
    }
    Some(format!("{}{}", text.get(..whole_to)?, closing(&open)))
}

fn closing(open: &[char]) -> String {
    open.iter().rev().collect()
}

/// How far the text goes whose opening quote stands before `rest`, and whether a quote closes
/// it. An escape that was cut off is no part of it.
fn text_in_quotes(rest: &str) -> (usize, bool) {
    let mut length = 0;
    while let Some(here) = rest.get(length..).filter(|here| !here.is_empty()) {
        if here.starts_with('"') {
            return (length, true);
        }
        let next = if here.starts_with('\\') {
            escape_length(here)
        } else {
            here.chars().next().map(char::len_utf8)
        };
        let Some(next) = next else {
            break;
        };
        length += next;
    }
    (length, false)
}

/// How long the escape is that `text` starts with; nothing when its end is missing.
fn escape_length(text: &str) -> Option<usize> {
    let escaped = text.chars().nth(1)?;
    if escaped != 'u' {
        return Some(1 + escaped.len_utf8());
    }
    let after = text.get(6..)?;
    if half_of_a_character(text).is_none_or(|half| half >= 0xdc00) {
        return Some(6);
    }
    // The first half of a character: the second is an escape of its own.
    match after.strip_prefix("\\u") {
        Some(second) => second.get(..4).map(|_| 12),
        None => (!matches!(after, "" | "\\")).then_some(6),
    }
}

/// Whether a number, `true`, `false` or `null` can start as `rest` does, or `rest` is the dots a
/// client writes where it cut.
fn may_go_on(rest: &str) -> bool {
    ["true", "false", "null"]
        .iter()
        .any(|word| word.starts_with(rest))
        || rest.chars().all(|character| {
            character.is_ascii_digit() || matches!(character, '-' | '+' | '.' | 'e' | 'E' | '…')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_list_that_was_cut_off_is_read_as_far_as_it_goes() {
        let whole = r#"[{"role":"user","parts":[{"text":"Say \"hi\"\n\u00e9 \ud83d\ude00"}]},null,{"n":12,"ok":true,"none":null}]"#;
        let all = json!([
            { "role": "user", "parts": [{ "text": "Say \"hi\"\né 😀" }] },
            null,
            { "n": 12, "ok": true, "none": null },
        ]);
        assert_eq!(parse_json(whole).as_ref(), Some(&all));
        // Cut anywhere past its first quote it is a list, and says nothing that was not there.
        for (cut, _) in whole.char_indices().skip(3) {
            let read = whole.get(..cut).and_then(read_cut_off).unwrap_or_default();
            let items = read.as_array().map_or(0, Vec::len);
            assert!((1..=3).contains(&items), "cut at {cut}: {read}");
            let text = read[0]["parts"][0]["text"].as_str().unwrap_or_default();
            let said = "Say \"hi\"\né 😀";
            assert!(said.starts_with(text), "cut at {cut}: {read}");
        }
        for (cut_off, read) in [
            (r#"[{"role":"us"#, json!([{ "role": "us" }])),
            (r#"[{"role":"user","par"#, json!([{ "role": "user" }])),
            (r#"[{"role":"user","parts":"#, json!([{ "role": "user" }])),
            (
                r#"[{"role":"user"},{"n":1"#,
                json!([{ "role": "user" }, {}]),
            ),
            (r#"[{"role":"user"},..."#, json!([{ "role": "user" }])),
            (r#"{"a":[1,2,"x"],"b":fal"#, json!({ "a": [1, 2, "x"] })),
            (r#"["one", "tw"#, json!(["one", "tw"])),
        ] {
            assert_eq!(read_cut_off(cut_off), Some(read), "{cut_off}");
        }
    }

    #[test]
    fn the_mark_of_a_cut_is_no_part_of_what_was_said() {
        for (cut_off, read) in [
            (
                r#"[{"text":"Look at th...[TRUNCATED: original length 52133]"#,
                json!([{ "text": "Look at th" }]),
            ),
            (
                r#"[{"text":"Look"},{"te...[TRUNCATED: original length 12001]"#,
                json!([{ "text": "Look" }, {}]),
            ),
            ("[{...[TRUNCATED: original length 12001]", json!([{}])),
            (
                "Look at th...[TRUNCATED: original length 12001]",
                json!("Look at th"),
            ),
            (
                r#""Be brief.\nSay \"hi\"...[TRUNCATED: original length 12001]"#,
                json!("Be brief.\nSay \"hi\""),
            ),
            (
                r#""Hi", "hey" or "hel...[TRUNCATED: original length 12001]"#,
                json!("\"Hi\", \"hey\" or \"hel"),
            ),
            ("[BUG] Look at th...[TRUNCATED]", json!("[BUG] Look at th")),
        ] {
            assert_eq!(read_cut_off(cut_off), Some(read), "{cut_off}");
        }
    }

    #[test]
    fn a_text_that_opens_with_a_bracket_is_none_that_was_cut_off() {
        for text in [
            "[BUG] It is slow",
            "[BUG",
            "[1, 2, 3] - sum these",
            "[1, 2",
            "[link](https://example.com)",
            "[\"a\"] and [\"b\"]",
            "{not json",
            "{",
            "[TRUNCATED] logs, why?",
            "Why does it say [TRUNCATED: 5 lines] here?",
        ] {
            assert_eq!(read_cut_off(text), None, "{text}");
        }
    }
}
