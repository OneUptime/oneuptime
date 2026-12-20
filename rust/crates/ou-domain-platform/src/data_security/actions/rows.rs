//! A read action's rows as the agent reads them (Node's `ToolResultSerializer.serializeRows` of
//! `Server/Utils/AI/Toolbox/Serializer.ts` at `9d77202ce4e`): one line a row, `- key=value |
//! key=value`, each value redacted as the field it is (`ou_ai::ToolResultSerializer`), at most
//! [`MAX_ROWS`] rows, [`MAX_FIELD_LENGTH`] characters a value and [`MAX_PAYLOAD_BYTES`] in all.

use ou_ai::{RedactionOptions, ToolResultSerializer};
use ou_database_agent::js::{utf16_len, utf16_prefix};
use ou_database_agent::statements::js_number_text;
use serde_json::{Map, Value};

/// `MAX_ROWS`.
pub const MAX_ROWS: usize = 50;
/// `MAX_FIELD_LENGTH`, in JavaScript characters.
pub const MAX_FIELD_LENGTH: usize = 4000;
/// `MAX_PAYLOAD_BYTES`, in UTF-8.
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024;

/// Rows as text (`SerializedResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerializedRows {
    /// The text.
    pub text: String,
    /// How many rows there are.
    pub row_count: usize,
    /// How many values the redaction hid.
    pub redaction_count: usize,
    /// Whether anything was left out.
    pub is_truncated: bool,
    /// The text's length in UTF-8 bytes.
    pub bytes: usize,
}

/// `serializeValue`: none for nothing, JSON for an object or a list, else as `String` writes it.
fn serialize_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number
            .as_f64()
            .map_or_else(|| number.to_string(), js_number_text),
        Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

/// `truncateField`.
fn truncate_field(value: String) -> (String, bool) {
    if utf16_len(&value) <= MAX_FIELD_LENGTH {
        return (value, false);
    }
    (
        format!("{}… [truncated]", utf16_prefix(&value, MAX_FIELD_LENGTH)),
        true,
    )
}

/// `truncateToBytes`: the first `max_bytes` bytes, a character cut in two read as one U+FFFD, as
/// Node's `Buffer` reads it.
fn truncate_to_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    String::from_utf8_lossy(&text.as_bytes()[..max_bytes]).into_owned()
}

/// `serializeRows`: `rows`, of `total` rows in all (`rows.len()` when none is given).
pub fn serialize_rows(
    rows: &[Map<String, Value>],
    total: Option<usize>,
    options: RedactionOptions,
) -> SerializedRows {
    let mut is_truncated = rows.len() > MAX_ROWS;
    let mut redaction_count = 0;
    let mut lines: Vec<String> = Vec::new();
    for row in rows.iter().take(MAX_ROWS) {
        let mut parts: Vec<String> = Vec::new();
        for (key, value) in row {
            let raw = serialize_value(value);
            if raw.is_empty() {
                continue;
            }
            let redacted =
                ToolResultSerializer::redact_field_and_omit_embedded_data(&raw, options, Some(key));
            redaction_count += redacted.redaction_count;
            let (value, truncated) = truncate_field(redacted.text);
            is_truncated |= truncated;
            parts.push(format!("{key}={value}"));
        }
        lines.push(format!("- {}", parts.join(" | ")));
    }
    let mut text = lines.join("\n");
    if text.len() > MAX_PAYLOAD_BYTES {
        is_truncated = true;
        while lines.len() > 1 && lines.join("\n").len() > MAX_PAYLOAD_BYTES {
            lines.pop();
        }
        text = format!(
            "{}\n… [payload truncated]",
            truncate_to_bytes(&lines.join("\n"), MAX_PAYLOAD_BYTES)
        );
    }
    let row_count = total.unwrap_or(rows.len());
    if rows.is_empty() {
        text = "(no rows found)".to_string();
    }
    if rows.len() > MAX_ROWS {
        text = format!("{text}\n… [showing the first {MAX_ROWS} of {row_count} rows; narrow the query — a shorter time range or more filters — to see the rest]");
    }
    let bytes = text.len();
    SerializedRows {
        text,
        row_count,
        redaction_count,
        is_truncated,
        bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(row) => row,
            _ => Map::new(),
        }
    }

    #[test]
    fn each_row_is_a_line_of_its_values_in_key_order() {
        let rows = [
            row(
                json!({ "id": "p1", "kind": "ScrubRule", "riskScore": 80, "note": null,
                        "empty": "", "nested": { "a": [1, 2] }, "ok": true, "ratio": 1.5 }),
            ),
            row(json!({ "id": "p2" })),
        ];
        let serialized = serialize_rows(&rows, None, RedactionOptions::default());
        assert_eq!(
            serialized.text,
            "- id=p1 | kind=ScrubRule | nested={\"a\":[1,2]} | ok=true | ratio=1.5 | riskScore=80\n- id=p2"
        );
        assert_eq!(
            (
                serialized.row_count,
                serialized.is_truncated,
                serialized.redaction_count
            ),
            (2, false, 0)
        );
        assert_eq!(serialized.bytes, serialized.text.len());
    }

    #[test]
    fn no_rows_say_so_and_a_long_list_says_how_much_is_left() {
        let none = serialize_rows(&[], Some(0), RedactionOptions::default());
        assert_eq!(none.text, "(no rows found)");
        let many: Vec<Map<String, Value>> =
            (0..60).map(|index| row(json!({ "n": index }))).collect();
        let shown = serialize_rows(&many, Some(75), RedactionOptions::default());
        assert!(shown.is_truncated);
        assert_eq!(shown.row_count, 75);
        assert!(shown.text.starts_with("- n=0\n- n=1\n"));
        assert!(shown
            .text
            .contains("- n=49\n… [showing the first 50 of 75 rows;"));
        assert!(!shown.text.contains("n=50"));
    }

    #[test]
    fn a_long_value_is_cut_and_a_secret_is_hidden() {
        let long = "x".repeat(MAX_FIELD_LENGTH + 10);
        let cut = serialize_rows(
            &[row(json!({ "text": long }))],
            None,
            RedactionOptions::default(),
        );
        assert!(cut.is_truncated);
        assert!(cut.text.ends_with("… [truncated]"));
        assert_eq!(
            utf16_len(&cut.text),
            "- text=".len() + MAX_FIELD_LENGTH + "… [truncated]".encode_utf16().count()
        );
        let secret = serialize_rows(
            &[row(
                json!({ "header": "Bearer abcdefghijklmnopqrstuvwxyz0123456789" }),
            )],
            None,
            RedactionOptions::default(),
        );
        assert!(secret.redaction_count > 0, "{}", secret.text);
        assert!(!secret.text.contains("abcdefghijklmnopqrstuvwxyz0123456789"));
    }

    #[test]
    fn a_payload_past_its_bytes_keeps_its_first_rows() {
        let rows: Vec<Map<String, Value>> = (0..40)
            .map(|index| row(json!({ "n": index, "text": "é".repeat(MAX_FIELD_LENGTH - 10) })))
            .collect();
        let serialized = serialize_rows(&rows, None, RedactionOptions::default());
        assert!(serialized.is_truncated);
        assert!(serialized.text.ends_with("\n… [payload truncated]"));
        assert!(serialized.bytes <= MAX_PAYLOAD_BYTES + "\n… [payload truncated]".len());
        assert_eq!(truncate_to_bytes("aé", 2), "a\u{FFFD}");
    }
}
