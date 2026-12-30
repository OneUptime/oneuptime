//! How a live read reads to the model (Node's `LiveRead/LiveReadFormat.ts`): compact plain text.
//!
//! ```text
//! Live from AWS at 2026-10-27T10:00:05Z (ECS DescribeServices): ECS service arn:aws:ecs:...
//! status: ACTIVE
//! tasks: desired 4, running 3, pending 1
//! events (newest 5 of 100):
//! - 2026-10-27T09:58:00Z (service web) has started 1 tasks.
//! ```
//!
//! The first line says what was read, from where, through which call and when; then one
//! labelled fact a line and lists of "- " items. Every value comes from the cloud and is read as
//! data: it is put on one line (a line break in a log message reads as " ⏎ ", any other control
//! character as a space) and cut to a length of its own, so no value can make a line of its own
//! or run on for megabytes. Lengths are JavaScript's: UTF-16 code units.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};

/// The longest fact value kept, and the longest list item.
pub const LIVE_READ_MAX_VALUE_LENGTH: usize = 500;
pub const LIVE_READ_MAX_ITEM_LENGTH: usize = 1000;
/// A log line is kept longer: its end is often the part that says what broke.
pub const LIVE_READ_MAX_LOG_LINE_LENGTH: usize = 2000;

const CUT_MARKER: &str = "…";
const LINE_BREAK_MARKER: &str = " ⏎ ";

/// A space, a line break or any other control character.
fn is_blank(c: char) -> bool {
    let code = u32::from(c);
    code <= 32 || code == 127 || (0x80..=0xa0).contains(&code) || code == 0x2028 || code == 0x2029
}

fn is_control(c: char) -> bool {
    let code = u32::from(c);
    code < 32 || code == 127 || (0x80..=0x9f).contains(&code) || code == 0x2028 || code == 0x2029
}

/// `text.length`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `sliceWhole`: the first `length` UTF-16 units, never ending on half of a character.
pub fn slice_whole(text: &str, length: usize) -> &str {
    let mut units = 0usize;
    for (index, c) in text.char_indices() {
        units += c.len_utf16();
        if units > length {
            return &text[..index];
        }
    }
    text
}

/// What a JSON value says as text for `liveText`: a string as it is, a finite number or a
/// boolean written out, anything else nothing.
pub fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number
            .as_f64()
            .filter(|n| n.is_finite())
            .map(js_number)
            .unwrap_or_default(),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

/// `String(number)`.
pub fn js_number(value: f64) -> String {
    crate::cloud_savings::cloud::js_string(&crate::cloud_savings::cloud::number_json(value))
}

/// `liveText`: a value from the cloud as one line of at most `max_length` characters.
pub fn live_text(text: &str, max_length: usize, keep_line_breaks: bool) -> String {
    let trimmed = text.trim_matches(is_blank);
    if trimmed.is_empty() {
        return String::new();
    }
    // Never scan more than twice what is kept.
    let scanned = slice_whole(trimmed, max_length * 2);
    let is_input_cut = scanned.len() < trimmed.len();
    let mut line = String::with_capacity(scanned.len());
    let mut last_was_space = true;
    let mut chars = scanned.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' || c == '\r' {
            // "\r\n" is one break.
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if keep_line_breaks {
                line.push_str(LINE_BREAK_MARKER);
                last_was_space = true;
            } else if !last_was_space {
                line.push(' ');
                last_was_space = true;
            }
            continue;
        }
        if is_control(c) || c == ' ' {
            if !last_was_space {
                line.push(' ');
                last_was_space = true;
            }
            continue;
        }
        line.push(c);
        last_was_space = false;
    }
    let mut line = line.trim().to_string();
    if utf16_len(&line) > max_length || is_input_cut {
        let kept = slice_whole(&line, max_length.saturating_sub(CUT_MARKER.chars().count()))
            .trim_end()
            .to_string();
        line = format!("{kept}{CUT_MARKER}");
    }
    line
}

/// `liveText` of a JSON value, at the fact length.
pub fn live(value: &Value) -> String {
    live_text(&value_text(value), LIVE_READ_MAX_VALUE_LENGTH, false)
}

/// `Date.parse` of a time a cloud writes: an ISO time, an offset written without its colon too
/// (`+0000`, as Lambda writes `LastModified`), which V8 reads as well. Epoch milliseconds.
pub fn parse_live_time(text: &str) -> Option<i64> {
    if let Some(ms) = crate::product_feedback::rules::parse_js_date(text) {
        return Some(ms);
    }
    let bytes = text.as_bytes();
    let length = bytes.len();
    let offset_without_colon = length > 5
        && matches!(bytes.get(length - 5), Some(b'+' | b'-'))
        && bytes
            .get(length - 4..)
            .is_some_and(|digits| digits.iter().all(u8::is_ascii_digit));
    if !offset_without_colon {
        return None;
    }
    let (head, minutes) = text.split_at(length - 2);
    crate::product_feedback::rules::parse_js_date(&format!("{head}:{minutes}"))
}

/// `liveTime`: ISO 8601 in UTC, to the second (or the millisecond); "" when it is no time.
pub fn live_time(value: &str, milliseconds: bool) -> String {
    let Some(ms) = parse_live_time(value.trim()) else {
        return String::new();
    };
    live_time_of_millis(ms, milliseconds)
}

/// `liveTime` of epoch milliseconds.
pub fn live_time_of_millis(ms: i64, milliseconds: bool) -> String {
    let Some(at) = DateTime::<Utc>::from_timestamp_millis(ms) else {
        return String::new();
    };
    live_time_of(&at, milliseconds)
}

/// `liveTime` of a time.
pub fn live_time_of(at: &DateTime<Utc>, milliseconds: bool) -> String {
    if milliseconds {
        at.to_rfc3339_opts(SecondsFormat::Millis, true)
    } else {
        at.to_rfc3339_opts(SecondsFormat::Secs, true)
    }
}

/// `formatNumber`: whole numbers as they are, others to two decimals.
pub fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return String::new();
    }
    if value.fract() == 0.0 {
        js_number(value)
    } else {
        js_number((value * 100.0).round() / 100.0)
    }
}

/// `liveUsage`: "64 of 128 (50%)", or "64 of 128" when the limit is 0.
pub fn live_usage(used: f64, limit: f64, unit: Option<&str>) -> String {
    let shown_unit = match unit {
        Some(unit) if unit != "None" && !unit.is_empty() => {
            format!(" {}", live_text(unit, LIVE_READ_MAX_VALUE_LENGTH, false))
        }
        _ => String::new(),
    };
    let percent = if limit > 0.0 {
        format!(" ({}%)", js_number((used / limit * 1000.0).round() / 10.0))
    } else {
        String::new()
    };
    format!(
        "{} of {}{shown_unit}{percent}",
        format_number(used),
        format_number(limit)
    )
}

/// `liveHeader`: "Live from AWS at <time> (<calls>): <what>".
pub fn live_header(cloud: &str, at: &DateTime<Utc>, calls: &[&str], subject: &str) -> String {
    format!(
        "Live from {cloud} at {} ({}): {}",
        live_time_of(at, false),
        calls.join(", "),
        live_text(subject, LIVE_READ_MAX_ITEM_LENGTH, false)
    )
}

/// The lines of one read's answer: the header first, then facts, lists and notes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveReadText {
    lines: Vec<String>,
}

impl LiveReadText {
    pub fn new(header: String) -> Self {
        Self {
            lines: vec![header],
        }
    }

    /// "label: value"; nothing when the value is empty.
    pub fn fact(&mut self, label: &str, value: &str) {
        self.fact_within(label, value, LIVE_READ_MAX_VALUE_LENGTH);
    }

    /// "label: value" of a JSON value.
    pub fn fact_value(&mut self, label: &str, value: Option<&Value>) {
        self.fact(label, &value.map(value_text).unwrap_or_default());
    }

    pub fn fact_within(&mut self, label: &str, value: &str, max_length: usize) {
        let text = live_text(value, max_length, false);
        if !text.is_empty() {
            self.lines.push(format!("{label}: {text}"));
        }
    }

    /// A line written by the reader itself (already made of safe values).
    pub fn line(&mut self, text: impl Into<String>) {
        self.lines.push(text.into());
    }

    /// "label (N):" and one "- item" a line, or "label: <empty>" when there are none.
    pub fn list(
        &mut self,
        label: &str,
        items: &[String],
        total: Option<usize>,
        empty: Option<&str>,
        max_item_length: Option<usize>,
    ) {
        let kept: Vec<String> = items
            .iter()
            .map(|item| {
                live_text(
                    item,
                    max_item_length.unwrap_or(LIVE_READ_MAX_ITEM_LENGTH),
                    true,
                )
            })
            .filter(|item| !item.is_empty())
            .collect();
        if kept.is_empty() {
            self.lines
                .push(format!("{label}: {}", empty.unwrap_or("none")));
            return;
        }
        let total = total
            .filter(|total| *total > kept.len())
            .unwrap_or(kept.len());
        let count = if total > kept.len() {
            format!("{} of {total}", kept.len())
        } else {
            kept.len().to_string()
        };
        self.lines.push(format!("{label} ({count}):"));
        for item in kept {
            self.lines.push(format!("- {item}"));
        }
    }

    /// "note: ..." for something the reader should know about the read itself.
    pub fn note(&mut self, text: &str) {
        let kept = live_text(text, LIVE_READ_MAX_ITEM_LENGTH, false);
        if !kept.is_empty() {
            self.lines.push(format!("note: {kept}"));
        }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

/// `liveEntries`: "key: value" items of a flat object, sorted by key, at most `max`.
pub fn live_entries(source: Option<&Map<String, Value>>, max: usize) -> Vec<String> {
    let Some(source) = source else {
        return Vec::new();
    };
    let mut keys: Vec<&String> = source.keys().collect();
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let mut entries = Vec::new();
    for key in keys {
        if entries.len() >= max {
            break;
        }
        let value = source.get(key).unwrap_or(&Value::Null);
        let shown = match value {
            Value::Array(items) => items
                .iter()
                .take(20)
                .map(|item| live_text(&value_text(item), 200, false))
                .filter(|item| !item.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
            other => live(other),
        };
        let name = live_text(key, 200, false);
        if !name.is_empty() && !shown.is_empty() {
            entries.push(format!("{name}: {shown}"));
        }
    }
    entries
}

/// `countEntries`: how many entries an object has, 0 for anything else.
pub fn count_entries(source: Option<&Value>) -> usize {
    source.and_then(Value::as_object).map_or(0, Map::len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_value_from_the_cloud_is_one_bounded_line() {
        assert_eq!(live_text("  a\n b\r\n\tc  ", 500, false), "a b c");
        assert_eq!(live_text("x\ny", 500, true), "x ⏎ y");
        assert_eq!(live_text(&"a".repeat(20), 10, false), "aaaaaaaaa…");
        assert_eq!(live_text("\u{0}\u{7f} ", 10, false), "");
        assert_eq!(format_number(2.0), "2");
        assert_eq!(format_number(2.345), "2.35");
        assert_eq!(live_usage(64.0, 128.0, None), "64 of 128 (50%)");
        assert_eq!(live_usage(1.0, 3.0, Some("Count")), "1 of 3 Count (33.3%)");
        assert_eq!(
            live_time("2026-10-27T10:00:05.123Z", false),
            "2026-10-27T10:00:05Z"
        );
        assert_eq!(
            live_time("2026-10-27T10:00:05.123Z", true),
            "2026-10-27T10:00:05.123Z"
        );
        assert_eq!(live_time("not a time", false), "");
        assert_eq!(
            live_time("2026-12-18T08:30:00.000+0000", false),
            "2026-12-18T08:30:00Z"
        );
        assert_eq!(
            live_time("2026-12-18T10:30:00.000+0200", false),
            "2026-12-18T08:30:00Z"
        );
        let tags = json!({"b": "2", "a": ["x", "y"], "c": {"no": "objects"}});
        assert_eq!(
            live_entries(tags.as_object(), 20),
            vec!["a: x, y".to_string(), "b: 2".to_string()]
        );
        let mut text = LiveReadText::new("Live".to_string());
        text.fact("status", "ACTIVE");
        text.fact("empty", " ");
        text.list(
            "events",
            &["one".to_string(), "two".to_string()],
            Some(5),
            None,
            None,
        );
        text.list("none", &[], None, Some("none in the last 6 hours"), None);
        text.note("a note");
        assert_eq!(
            text.text(),
            "Live\nstatus: ACTIVE\nevents (2 of 5):\n- one\n- two\nnone: none in the last 6 hours\nnote: a note"
        );
    }
}
