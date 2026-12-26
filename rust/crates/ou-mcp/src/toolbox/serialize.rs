//! A tool's result as Node's `ToolResultSerializer` writes it for a model
//! (`Common/Server/Utils/AI/Toolbox/Serializer.ts`): rows as a list of `field=value`, each value
//! redacted, with the data embedded in it left out, and cut; and the whole held to a size, saying
//! what it leaves out.
//!
//! Node also reads a phone number or a Social Security number by the name of the field it is in;
//! `ou-ai`'s rules have neither yet, so no field is passed on to them.

use ou_ai::{RedactionOptions, ToolResultSerializer, MAX_TOOL_RESULT_CHARS};
use ou_sandbox::js::utf16::{utf16_len, utf16_slice};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::Value;

/// The most rows shown: more are counted, so the agent narrows its question instead.
const MAX_ROWS: usize = 50;
/// The most of one value shown, in UTF-16 units: a whole stack trace, or a long log line.
const MAX_FIELD_LENGTH: usize = 4000;
/// The most one result holds, in bytes.
const MAX_PAYLOAD_BYTES: usize = 64 * 1024;
/// The most rows OneUptime AI's model is shown of one result, in UTF-16 units: the loop cuts the
/// end off a longer one. A result says more than its rows, and has a frame around it.
const MAX_SHOWN_ROWS_LENGTH: usize = MAX_TOOL_RESULT_CHARS - 2_000;

/// How a list with nothing in it reads.
pub(super) const NO_ROWS: &str = "(no rows found)";

/// A row's fields, in the order they are written.
pub(crate) type Row = Vec<(&'static str, Value)>;

/// A result as a model reads it (Node's `SerializedResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Serialized {
    pub(crate) text: String,
    pub(crate) row_count: usize,
    pub(crate) redaction_count: usize,
    pub(crate) is_truncated: bool,
}

/// What every tool hides: secrets and personal data, and the observables a security question is
/// about - addresses, emails, file hashes - too.
pub(crate) const HIDE_ALL: RedactionOptions = RedactionOptions {
    keep_security_observables: false,
};

/// What the security tools hide: secrets alone. A sign-in from an address that is left out cannot
/// be judged.
pub(crate) const KEEP_OBSERVABLES: RedactionOptions = RedactionOptions {
    keep_security_observables: true,
};

/// A value as JavaScript writes it into a row (`serializeValue`): nothing for `null`, an object
/// or a list as JSON.
fn value_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.as_f64().map_or_else(
            || number.to_string(),
            |n| match number.as_i64() {
                Some(whole) => whole.to_string(),
                None => number_to_js_string(n),
            },
        ),
        Value::Object(_) | Value::Array(_) => value.to_string(),
    }
}

/// `text` held to [`MAX_PAYLOAD_BYTES`] bytes: a character cut in two becomes U+FFFD, as it does
/// when Node decodes the bytes it kept.
fn cut_to_payload(text: &str) -> String {
    if text.len() <= MAX_PAYLOAD_BYTES {
        return text.to_owned();
    }
    String::from_utf8_lossy(&text.as_bytes()[..MAX_PAYLOAD_BYTES]).into_owned()
}

/// Rows as a list of `field=value` (`serializeRows`): the first [`MAX_ROWS`] of them, a row's
/// empty fields left out. A field is named by the tool, or by what it read, as a severity is.
pub(crate) fn serialize_rows<K: AsRef<str>>(
    rows: &[Vec<(K, Value)>],
    redaction: RedactionOptions,
) -> Serialized {
    serialize_first_rows(rows, MAX_ROWS, redaction)
}

/// [`serialize_rows`], with the first `most` of them: a chart's points are short, and one without
/// its beginning or its end answers for another time than the one asked.
pub(crate) fn serialize_first_rows<K: AsRef<str>>(
    rows: &[Vec<(K, Value)>],
    most: usize,
    redaction: RedactionOptions,
) -> Serialized {
    let shown = rows.len().min(most);
    let mut is_truncated = rows.len() > most;
    let mut redaction_count = 0;
    let mut lines: Vec<String> = Vec::with_capacity(shown);
    for row in &rows[..shown] {
        let mut parts: Vec<String> = Vec::with_capacity(row.len());
        for (key, value) in row {
            let key = key.as_ref();
            let raw = value_text(value);
            if raw.is_empty() {
                continue;
            }
            // The column's name hints what its value holds (`{ ...options, field: key }`).
            let redacted = ToolResultSerializer::redact_field_and_omit_embedded_data(
                &raw,
                redaction,
                Some(key),
            );
            redaction_count += redacted.redaction_count;
            if utf16_len(&redacted.text) <= MAX_FIELD_LENGTH {
                parts.push(format!("{key}={}", redacted.text));
            } else {
                is_truncated = true;
                parts.push(format!(
                    "{key}={}\u{2026} [truncated]",
                    utf16_slice(&redacted.text, 0, MAX_FIELD_LENGTH)
                ));
            }
        }
        lines.push(format!("- {}", parts.join(" | ")));
    }

    // The bytes of the lines joined by line breaks.
    let mut bytes: usize =
        lines.iter().map(String::len).sum::<usize>() + lines.len().saturating_sub(1);
    let mut text = if bytes > MAX_PAYLOAD_BYTES {
        is_truncated = true;
        while lines.len() > 1 && bytes > MAX_PAYLOAD_BYTES {
            bytes -= lines.pop().map_or(0, |line| line.len() + 1);
        }
        format!(
            "{}\n\u{2026} [payload truncated]",
            cut_to_payload(&lines.join("\n"))
        )
    } else {
        lines.join("\n")
    };
    if rows.is_empty() {
        text = NO_ROWS.to_owned();
    }
    if rows.len() > most {
        text.push_str(&format!(
            "\n\u{2026} [showing the first {most} of {} rows; narrow the query \u{2014} a shorter time range or more filters \u{2014} to see the rest]",
            rows.len()
        ));
    }
    Serialized {
        text,
        row_count: rows.len(),
        redaction_count,
        is_truncated,
    }
}

/// The last of `rows` that a model is shown whole together, as [`serialize_rows`] writes them: for
/// rows in order of time, whose newest matter most, while a result that is too long is cut off at
/// its end.
pub(crate) fn serialize_last_rows(rows: &[Row], redaction: RedactionOptions) -> Serialized {
    let (mut length, mut bytes) = (0, 0);
    let shown = rows
        .iter()
        .rev()
        .take(MAX_ROWS)
        .take_while(|row| {
            let line = serialize_rows(std::slice::from_ref(*row), redaction).text;
            length += utf16_len(&line) + 1;
            bytes += line.len() + 1;
            length <= MAX_SHOWN_ROWS_LENGTH && bytes <= MAX_PAYLOAD_BYTES
        })
        .count()
        .max(1);
    let mut serialized = serialize_rows(&rows[rows.len().saturating_sub(shown)..], redaction);
    serialized.is_truncated |= shown < rows.len();
    serialized
}

/// Free text, such as a trace's tree (`serializeText`), of `row_count` rows.
pub(crate) fn serialize_text(text: &str, row_count: usize) -> Serialized {
    let redacted = ToolResultSerializer::redact_and_omit_embedded_data(text, HIDE_ALL);
    let is_truncated = redacted.text.len() > MAX_PAYLOAD_BYTES;
    let text = if is_truncated {
        format!(
            "{}\u{2026} [payload truncated]",
            cut_to_payload(&redacted.text)
        )
    } else if redacted.text.is_empty() {
        "(no data found)".to_owned()
    } else {
        redacted.text
    };
    Serialized {
        text,
        row_count,
        redaction_count: redacted.redaction_count,
        is_truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rows_are_fields_in_order_without_the_empty_ones() {
        let rows = [
            vec![
                ("id", json!(42)),
                ("title", json!("Checkout down")),
                ("state", Value::Null),
                ("ratio", json!(0.5)),
            ],
            vec![
                ("id", json!(7.0)),
                ("title", json!("")),
                ("isResolved", json!(false)),
                ("labels", json!(["a"])),
            ],
        ];
        let written = serialize_rows(&rows, HIDE_ALL);
        assert_eq!(
            written.text,
            "- id=42 | title=Checkout down | ratio=0.5\n- id=7 | isResolved=false | labels=[\"a\"]"
        );
        assert_eq!(
            (
                written.row_count,
                written.redaction_count,
                written.is_truncated
            ),
            (2, 0, false)
        );
        let none = serialize_rows::<&str>(&[], HIDE_ALL);
        assert_eq!((none.text.as_str(), none.row_count), ("(no rows found)", 0));
    }

    #[test]
    fn values_are_redacted_and_a_security_tools_observables_kept() {
        let rows = [vec![(
            "actor",
            json!("ana@example.com from 8.8.8.8, password=hunter22"),
        )]];
        let written = serialize_rows(&rows, HIDE_ALL);
        assert_eq!(
            written.text,
            "- actor=[redacted-email] from [redacted-ip], password=[redacted]"
        );
        assert_eq!(written.redaction_count, 3);
        let written = serialize_rows(
            &rows,
            RedactionOptions {
                keep_security_observables: true,
            },
        );
        assert_eq!(
            written.text,
            "- actor=ana@example.com from 8.8.8.8, password=[redacted]"
        );
    }

    #[test]
    fn a_long_value_is_cut_and_more_rows_than_shown_are_counted() {
        let rows = [vec![("body", json!("ab ".repeat(2000)))]];
        let written = serialize_rows(&rows, HIDE_ALL);
        assert!(written.is_truncated);
        assert!(written.text.ends_with("\u{2026} [truncated]"));
        assert_eq!(
            utf16_len(&written.text),
            "- body=".len() + 4000 + 1 + " [truncated]".len()
        );

        let many: Vec<Row> = (0..60).map(|n| vec![("n", json!(n))]).collect();
        let written = serialize_rows(&many, HIDE_ALL);
        assert_eq!(written.row_count, 60);
        assert!(written.is_truncated);
        assert_eq!(written.text.lines().count(), 51);
        assert!(written.text.contains("- n=49\n\u{2026} [showing the first 50 of 60 rows; narrow the query \u{2014} a shorter time range or more filters \u{2014} to see the rest]"));

        // A chart's points are all shown.
        let written = serialize_first_rows(&many, 200, HIDE_ALL);
        assert!(!written.is_truncated);
        assert!(written.text.ends_with("- n=59"), "{}", written.text);
    }

    #[test]
    fn the_last_rows_are_the_ones_shown_when_not_all_fit() {
        let rows = |count: usize, text: &str| -> Vec<Row> {
            (0..count)
                .map(|n| vec![("n", json!(n)), ("text", json!(text))])
                .collect()
        };
        // All of them, while they fit.
        let few = rows(20, "short");
        assert_eq!(
            serialize_last_rows(&few, HIDE_ALL),
            serialize_rows(&few, HIDE_ALL)
        );
        assert_eq!(serialize_last_rows(&[], HIDE_ALL).text, "(no rows found)");
        // The newest of long ones, whole, however many bytes a character takes.
        for (letter, wanted) in [("a", 9), ("\u{4f60}", 8)] {
            let long = rows(30, &format!("{letter} ").repeat(2_000));
            let written = serialize_last_rows(&long, HIDE_ALL);
            assert_eq!(written.row_count, wanted, "{letter}");
            assert!(written.is_truncated);
            assert!(written.text.starts_with(&format!("- n={} | ", 30 - wanted)));
            assert!(written.text.contains("\n- n=29 | "));
            assert!(!written.text.contains("[payload truncated]"));
            assert!(utf16_len(&written.text) <= MAX_SHOWN_ROWS_LENGTH);
        }
        // No more rows than any result shows: the newest of them.
        let many = serialize_last_rows(&rows(60, "short"), HIDE_ALL);
        assert_eq!(many.row_count, MAX_ROWS);
        assert!(many.text.starts_with("- n=10 | "));
        assert!(many.text.ends_with("- n=59 | text=short"));
    }

    #[test]
    fn a_result_is_held_to_its_size() {
        let rows: Vec<Row> = (0..40)
            .map(|_| vec![("body", json!("ab ".repeat(1300)))])
            .collect();
        let written = serialize_rows(&rows, HIDE_ALL);
        assert!(written.is_truncated);
        assert!(written.text.ends_with("\n\u{2026} [payload truncated]"));
        assert!(written.text.len() <= MAX_PAYLOAD_BYTES + 40);
        assert_eq!(written.row_count, 40);

        let long = "- span (1ms)\n".repeat(8000);
        let written = serialize_text(&long, 8000);
        assert!(written.is_truncated);
        assert!(written.text.ends_with("\u{2026} [payload truncated]"));
        assert_eq!(serialize_text("", 0).text, "(no data found)");
    }
}
