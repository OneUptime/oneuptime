//! Numbers and lists as the evaluation log writes them (`MonitorCriteriaMessageFormatter.ts`).

use ou_sandbox::js::builtins::format_number_to_fixed;

/// How many entries of a list a sentence names.
const LISTED: usize = 5;
/// How much of a body a sentence shows, in UTF-16 units.
const SNIPPET_CHARS: usize = 120;

/// "1501.46", "10.00".
pub(super) fn hundredths(value: f64) -> String {
    format_number_to_fixed(value, 2)
}

/// "12.3%", "100%".
pub(super) fn percentage(value: f64) -> String {
    let digits = if value.abs() < 100.0 { 1 } else { 0 };
    format!("{}%", format_number_to_fixed(value, digits))
}

/// "512 B", "6.00 GB".
pub(super) fn bytes(bytes: f64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut size = bytes;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    let digits = match size {
        // Nobody has a part of a byte.
        _ if unit == 0 => 0,
        size if size >= 100.0 => 0,
        size if size >= 10.0 => 1,
        _ => 2,
    };
    format!("{} {}", format_number_to_fixed(size, digits), UNITS[unit])
}

/// The first of a list, and how many more there are: "a, b, c, d, e, +2 more".
pub(super) fn listed(items: &[String]) -> String {
    let named = items[..items.len().min(LISTED)].join(", ");
    match items.len().saturating_sub(LISTED) {
        0 => named,
        more => format!("{named}, +{more} more"),
    }
}

/// The start of a text on one line.
pub(super) fn snippet(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    super::quoted::cut(&words.join(" "), SNIPPET_CHARS)
}

/// "1 session", "2 sessions".
pub(super) fn counted(count: f64, one: &str, other: &str) -> String {
    let what = if count == 1.0 { one } else { other };
    format!("{} {what}", ou_config::js::number_to_string(count))
}

/// "latest 800.00 (min 512.35, max 800.00) across 2 data points". `None` without a value.
pub(super) fn summarized(values: &[f64], written: impl Fn(f64) -> String) -> Option<String> {
    let latest = written(*values.last()?);
    if values.len() == 1 {
        return Some(format!("latest {latest} across 1 data point"));
    }
    let lowest = written(values.iter().copied().fold(f64::INFINITY, f64::min));
    let highest = written(values.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    let count = values.len();
    Some(format!(
        "latest {latest} (min {lowest}, max {highest}) across {count} data points"
    ))
}
