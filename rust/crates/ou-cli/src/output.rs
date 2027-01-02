//! Output formatting (`json`, `yaml`, `table`, `wide`, `-q/--quiet`) and ANSI color control
//! matching `packages/CLI/Core/OutputFormatter.ts` (`#13728`). What is printed is a
//! [`JsValue`]: an object's keys and a table's columns come in the order the server sent them,
//! or the CLI wrote them, as `JSON.parse` and object literals kept them for Node's CLI.

use crate::js_value::{number_text, JsObject, JsValue};
use crate::printable::{printable, printable_on_one_line};
use std::collections::HashMap;

/// Supported output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    /// Pretty-printed JSON (`JSON.stringify(data, null, 2)`).
    Json,
    /// Compact tabular view (up to 6 prioritized columns on lists, 60-char truncation).
    Table,
    /// Full tabular view (all columns on lists, 60-char truncation).
    Wide,
    /// YAML serialization.
    Yaml,
}

impl OutputFormat {
    /// The format `-o, --output <format>` names: exactly one of its choices, as commander
    /// takes them (`yml`, `JSON` or ` json` are none).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "json" => Some(Self::Json),
            "table" => Some(Self::Table),
            "wide" => Some(Self::Wide),
            "yaml" => Some(Self::Yaml),
            _ => None,
        }
    }
}

/// Global display options resolved from CLI flags + TTY + environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayOptions {
    /// Resolved output format.
    pub format: OutputFormat,
    /// Whether `--json` was explicitly passed (always wins over `-o`).
    pub explicit_json: bool,
    /// Whether `-o/--output` was explicitly passed.
    pub explicit_output: bool,
    /// Whether `-q/--quiet` was passed.
    pub quiet: bool,
    /// Whether ANSI colors are enabled.
    pub use_color: bool,
    /// Whether stdout is an interactive TTY.
    pub stdout_is_tty: bool,
    /// Whether a spinner may show while a command waits: standard error is a terminal, colour
    /// is not turned off and JSON was not asked for (`isSpinnerDisabled`).
    pub spinner: bool,
}

impl DisplayOptions {
    /// Resolves display options from the root options commander read (`crate::commandline`),
    /// TTY status, and whether output is painted, which `crate::color::color_enabled` decides
    /// from the whole command line: `--json` wins, then `-o`, then table on a terminal and
    /// JSON in a pipe (`resolveOutputFormat`).
    pub fn resolve(
        output: Option<OutputFormat>,
        json_flag: bool,
        quiet: bool,
        use_color: bool,
        stdout_is_tty: bool,
    ) -> Self {
        let format = if json_flag {
            OutputFormat::Json
        } else if let Some(format) = output {
            format
        } else if stdout_is_tty {
            OutputFormat::Table
        } else {
            OutputFormat::Json
        };
        Self {
            format,
            explicit_json: json_flag,
            explicit_output: output.is_some(),
            quiet,
            use_color,
            stdout_is_tty,
            spinner: false,
        }
    }

    /// True when the user explicitly asked for JSON (`--json` or `-o json`).
    pub fn is_json_requested(&self) -> bool {
        self.explicit_json || (self.explicit_output && self.format == OutputFormat::Json)
    }

    /// True when the user explicitly asked for structured output (`--json`, `-o json`, or `-o yaml`).
    pub fn is_structured_requested(&self) -> bool {
        self.explicit_json
            || (self.explicit_output
                && matches!(self.format, OutputFormat::Json | OutputFormat::Yaml))
    }
}

const PRIORITY_COLUMNS: &[&str] = &["_id", "name", "title", "status", "createdAt", "updatedAt"];

/// Formats a JSON value according to `DisplayOptions`.
pub fn format_value(value: &JsValue, opts: DisplayOptions) -> String {
    if opts.quiet {
        return format_quiet(value);
    }
    match opts.format {
        OutputFormat::Json => format_json(value),
        OutputFormat::Yaml => format_yaml(value),
        OutputFormat::Table => format_table(value, false, opts.use_color),
        OutputFormat::Wide => format_table(value, true, opts.use_color),
    }
}

/// Pretty-prints JSON with 2-space indentation, its keys in order.
pub fn format_json(value: &JsValue) -> String {
    format!("{value:#}")
}

/// Formats quiet (`-q`) output: extracts `_id`, `id`, or `name` per item, one per line.
pub fn format_quiet(value: &JsValue) -> String {
    let line = |item: &JsValue| printable_on_one_line(&extract_quiet_id(item)).into_owned();
    match value {
        JsValue::Array(items) => items
            .iter()
            .map(line)
            .filter(|id| !id.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        other => line(other),
    }
}

/// `extractQuietId`: an answer that is no object or list, as `String(item)` writes it; of a
/// record, its first `_id`, `id` or `name` that is text, or that holds some text in `value`
/// (as `{_type, value}` does); else nothing. A number or a true/false there is passed over.
fn extract_quiet_id(item: &JsValue) -> String {
    match item {
        JsValue::Null | JsValue::Array(_) => String::new(),
        JsValue::String(text) => text.clone(),
        JsValue::Number(number) => number_text(number),
        JsValue::Bool(flag) => flag.to_string(),
        JsValue::Object(map) => ["_id", "id", "name"]
            .into_iter()
            .filter_map(|key| map.get(key))
            .find_map(|raw| match raw {
                // Text is the ID, even an empty one, which leaves the record out.
                JsValue::String(text) => Some(text.clone()),
                JsValue::Object(inner) => inner
                    .get("value")
                    .and_then(JsValue::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string),
                _ => None,
            })
            .unwrap_or_default(),
    }
}

/// Formats a JSON value into YAML matching `OutputFormatter.ts`.
pub fn format_yaml(value: &JsValue) -> String {
    let mut out = String::new();
    write_yaml(&mut out, value, 0);
    out.trim_end_matches('\n').to_string()
}

fn write_yaml(out: &mut String, value: &JsValue, indent: usize) {
    let pad = " ".repeat(indent);
    match value {
        JsValue::Null => out.push_str("null"),
        JsValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsValue::Number(n) => out.push_str(&number_text(n)),
        JsValue::String(s) => write_yaml_string(out, s, indent),
        JsValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                    out.push_str(&pad);
                }
                match item {
                    JsValue::Object(map) if !map.is_empty() => {
                        out.push_str("- ");
                        write_yaml_map_entries(out, map, indent + 2);
                    }
                    JsValue::Array(sub) if !sub.is_empty() => {
                        out.push_str("-\n");
                        out.push_str(&" ".repeat(indent + 2));
                        write_yaml(out, item, indent + 2);
                    }
                    _ => {
                        out.push_str("- ");
                        write_yaml(out, item, indent + 2);
                    }
                }
            }
        }
        JsValue::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            write_yaml_map_entries(out, map, indent);
        }
    }
}

/// Writes `map` with its keys at column `indent`; the caller has already placed the
/// cursor where the first key goes.
fn write_yaml_map_entries(out: &mut String, map: &JsObject, indent: usize) {
    let pad = " ".repeat(indent);
    for (idx, (k, v)) in map.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
            out.push_str(&pad);
        }
        write_yaml_key(out, k);
        match v {
            JsValue::Object(sub) if !sub.is_empty() => {
                out.push_str(":\n");
                out.push_str(&" ".repeat(indent + 2));
                write_yaml_map_entries(out, sub, indent + 2);
            }
            JsValue::Array(sub) if !sub.is_empty() => {
                out.push_str(":\n");
                out.push_str(&" ".repeat(indent + 2));
                write_yaml(out, v, indent + 2);
            }
            _ => {
                out.push_str(": ");
                // Block scalars indent from the key's column, as `serializeYamlNode` does.
                write_yaml(out, v, indent);
            }
        }
    }
}

/// Writes a mapping key bare only when it is a plain identifier (`[A-Za-z_][A-Za-z0-9_.-]*`)
/// that YAML would not read as a boolean or null, JSON-quoted otherwise (as `formatYamlKey`).
fn write_yaml_key(out: &mut String, key: &str) {
    let mut chars = key.chars();
    let identifier = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if identifier && !is_yaml_keyword(key) {
        out.push_str(key);
    } else {
        out.push_str(&json_string(key));
    }
}

fn write_yaml_string(out: &mut String, s: &str, indent: usize) {
    if s.contains('\n') && !s.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        let chomp = if s.ends_with('\n') { "|" } else { "|-" };
        out.push_str(chomp);
        let pad = " ".repeat(indent + 2);
        let body = s.strip_suffix('\n').unwrap_or(s);
        for line in body.split('\n') {
            out.push('\n');
            if !line.is_empty() {
                out.push_str(&pad);
                out.push_str(line);
            }
        }
        return;
    }
    if needs_yaml_quoting(s) {
        out.push_str(&json_string(s));
    } else {
        out.push_str(s);
    }
}

/// Text as a JSON string (`JSON.stringify(text)`).
fn json_string(text: &str) -> String {
    JsValue::String(text.to_string()).to_string()
}

/// Words YAML reads as a boolean, null or special float rather than as a string.
fn is_yaml_keyword(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "true"
            | "false"
            | "yes"
            | "no"
            | "on"
            | "off"
            | "null"
            | "~"
            | ".inf"
            | "-.inf"
            | "+.inf"
            | ".nan"
    )
}

fn needs_yaml_quoting(s: &str) -> bool {
    if s.is_empty() || s.trim() != s || is_yaml_keyword(s) {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    if s.parse::<f64>().is_ok() || lower.starts_with("0x") || lower.starts_with("0o") {
        return true;
    }
    let first = s.chars().next().unwrap_or(' ');
    if matches!(
        first,
        '!' | '&'
            | '*'
            | '?'
            | '-'
            | ':'
            | '{'
            | '}'
            | '['
            | ']'
            | ','
            | '#'
            | '|'
            | '>'
            | '\''
            | '"'
            | '%'
            | '@'
            | '`'
    ) {
        return true;
    }
    s.contains(": ") || s.contains(" #") || s.ends_with(':') || s.chars().any(char::is_control)
}

/// Formats JSON as `formatTable` in `OutputFormatter.ts` does, for `table` and `wide`: a count
/// as it is, one record as a table of its fields and their values, a list as a table of its
/// records, whose columns are the first record's fields (six at most, the common ones first,
/// unless `wide`), in the order the first record has them.
pub fn format_table(value: &JsValue, wide: bool, use_color: bool) -> String {
    match value {
        JsValue::Null => "No data returned.".to_string(),
        JsValue::String(s) if s.is_empty() => "No data returned.".to_string(),
        JsValue::String(s) => printable(s).into_owned(),
        JsValue::Number(n) => number_text(n),
        JsValue::Bool(b) => b.to_string(),
        JsValue::Object(map) => {
            // `formatSingleObject`: each field and its value, whole.
            let rows: Vec<Vec<String>> = map
                .iter()
                .map(|(key, value)| {
                    vec![cyan(&printable(key), use_color), format_single_value(value)]
                })
                .collect();
            box_table(&[], &rows)
        }
        JsValue::Array(items) => {
            let Some(first) = items.first() else {
                return "No results found.".to_string();
            };
            let Some(first) = first.as_object() else {
                return format_json(value);
            };
            let mut columns: Vec<&str> = first.keys().collect();
            if !wide && columns.len() > 6 {
                columns = PRIORITY_COLUMNS
                    .iter()
                    .copied()
                    .filter(|column| columns.contains(column))
                    .chain(
                        columns
                            .iter()
                            .copied()
                            .filter(|column| !PRIORITY_COLUMNS.contains(column)),
                    )
                    .take(6)
                    .collect();
            }
            let head: Vec<String> = columns
                .iter()
                .map(|column| cyan(&printable(column), use_color))
                .collect();
            // Each record's fields put in their columns in one pass over the record, as an
            // object keeps its keys in a list: a field no column has is left out, and a column
            // the record has no field for is empty.
            let at: HashMap<&str, usize> = columns
                .iter()
                .enumerate()
                .map(|(place, column)| (*column, place))
                .collect();
            let rows: Vec<Vec<String>> = items
                .iter()
                .map(|item| {
                    let mut cells = vec![String::new(); columns.len()];
                    for (key, value) in item.as_object().into_iter().flat_map(JsObject::iter) {
                        if let Some(cell) = at.get(key).and_then(|place| cells.get_mut(*place)) {
                            *cell = truncate_value(value, 60);
                        }
                    }
                    cells
                })
                .collect();
            box_table(&head, &rows)
        }
    }
}

/// `chalk.cyan(text)`, or the text when output is not painted.
pub fn cyan(text: &str, use_color: bool) -> String {
    if use_color {
        format!("\x1b[36m{text}\x1b[39m")
    } else {
        text.to_string()
    }
}

/// A table as `cli-table3` draws it with OneUptime's options: a box of lines around every
/// cell, a line between each row, one space each side of a cell's text, each column as wide
/// as its widest text; `head`, when given, is the first row. A cell's lines are its text's.
pub fn box_table(head: &[String], rows: &[Vec<String>]) -> String {
    let mut table: Vec<&[String]> = Vec::with_capacity(rows.len() + 1);
    if !head.is_empty() {
        table.push(head);
    }
    table.extend(rows.iter().map(Vec::as_slice));
    let columns = table.iter().map(|row| row.len()).max().unwrap_or(0);
    let mut widths = vec![1usize; columns];
    for row in &table {
        for (x, cell) in row.iter().enumerate() {
            widths[x] = widths[x].max(text_width(cell) + 2);
        }
    }
    let rule = |left: char, mid: char, right: char| -> String {
        let mut line = String::new();
        line.push(left);
        for (x, width) in widths.iter().enumerate() {
            if x > 0 {
                line.push(mid);
            }
            line.push_str(&"─".repeat(*width));
        }
        line.push(right);
        line
    };
    let mut out: Vec<String> = Vec::new();
    for (y, row) in table.iter().enumerate() {
        out.push(if y == 0 {
            rule('┌', '┬', '┐')
        } else {
            rule('├', '┼', '┤')
        });
        let lines: Vec<Vec<&str>> = row.iter().map(|cell| cell.split('\n').collect()).collect();
        let height = lines.iter().map(Vec::len).max().unwrap_or(1);
        for line_number in 0..height {
            let mut line = String::new();
            for (x, cell_lines) in lines.iter().enumerate() {
                line.push('│');
                match cell_lines.get(line_number) {
                    Some(text) => {
                        line.push(' ');
                        line.push_str(text);
                        line.push_str(&" ".repeat(widths[x].saturating_sub(2 + text_width(text))));
                        line.push(' ');
                    }
                    None => line.push_str(&" ".repeat(widths[x])),
                }
            }
            line.push('│');
            out.push(line);
        }
    }
    if !table.is_empty() {
        out.push(rule('└', '┴', '┘'));
    }
    out.join("\n")
}

/// How many columns text takes in a terminal, its colors left out (`strlen` in
/// `cli-table3`, by `string-width`): the widest of its lines, a wide East Asian character
/// two, a combining mark none.
pub fn text_width(text: &str) -> usize {
    text.split('\n')
        .map(|line| {
            let mut width = 0;
            let mut chars = line.chars().peekable();
            while let Some(ch) = chars.next() {
                // An SGR escape (`\x1b[36m`) takes no room.
                if ch == '\x1b' && chars.peek() == Some(&'[') {
                    let mut rest = chars.clone();
                    rest.next();
                    let mut is_sgr = false;
                    while let Some(&next) = rest.peek() {
                        if next.is_ascii_digit() || next == ';' {
                            rest.next();
                        } else {
                            is_sgr = next == 'm';
                            break;
                        }
                    }
                    if is_sgr {
                        rest.next();
                        chars = rest;
                        continue;
                    }
                }
                width += char_width(ch);
            }
            width
        })
        .max()
        .unwrap_or(0)
}

/// The columns one character takes: none for a control character, a combining mark or a
/// zero-width one; two for a wide or full-width East Asian one, or an emoji; else one.
fn char_width(ch: char) -> usize {
    let code = u32::from(ch);
    let zero = code < 0x20
        || (0x7F..0xA0).contains(&code)
        || (0x300..=0x36F).contains(&code)
        || (0x1AB0..=0x1AFF).contains(&code)
        || (0x1DC0..=0x1DFF).contains(&code)
        || (0x200B..=0x200F).contains(&code)
        || (0x20D0..=0x20FF).contains(&code)
        || (0xFE00..=0xFE0F).contains(&code)
        || (0xFE20..=0xFE2F).contains(&code)
        || code == 0xFEFF;
    if zero {
        return 0;
    }
    let wide = (0x1100..=0x115F).contains(&code)
        || (0x2E80..=0x303E).contains(&code)
        || (0x3041..=0x33FF).contains(&code)
        || (0x3400..=0x4DBF).contains(&code)
        || (0x4E00..=0x9FFF).contains(&code)
        || (0xA000..=0xA4CF).contains(&code)
        || (0xAC00..=0xD7A3).contains(&code)
        || (0xF900..=0xFAFF).contains(&code)
        || (0xFE30..=0xFE4F).contains(&code)
        || (0xFF00..=0xFF60).contains(&code)
        || (0xFFE0..=0xFFE6).contains(&code)
        || (0x1F300..=0x1F64F).contains(&code)
        || (0x1F900..=0x1F9FF).contains(&code)
        || (0x20000..=0x3FFFD).contains(&code);
    if wide {
        2
    } else {
        1
    }
}

/// `text.substring(0, max - 3) + "..."` when the text is longer than `max` UTF-16 code units.
pub fn shorten(text: &str, max: usize) -> String {
    if text.encode_utf16().count() <= max {
        return text.to_string();
    }
    let mut units = 0;
    let mut kept = String::new();
    for ch in text.chars() {
        units += ch.len_utf16();
        if units > max - 3 {
            break;
        }
        kept.push(ch);
    }
    format!("{kept}...")
}

/// A value in a list's cell (`truncateValue`): what [`unwrap_value_for_table`] makes of it, or
/// its JSON, shortened to `max`.
fn truncate_value(value: &JsValue, max: usize) -> String {
    if value.is_null() {
        return String::new();
    }
    let text = unwrap_value_for_table(value).unwrap_or_else(|| match value {
        JsValue::Object(_) | JsValue::Array(_) => value.to_string(),
        other => scalar_to_string(other).unwrap_or_default(),
    });
    shorten(&printable(&text), max)
}

/// A value in a record's table (`formatSingleValue`): what [`unwrap_value_for_table`] makes of
/// it, or its JSON, whole.
fn format_single_value(value: &JsValue) -> String {
    if value.is_null() {
        return String::new();
    }
    let text = unwrap_value_for_table(value).unwrap_or_else(|| value.to_string());
    printable(&text).into_owned()
}

/// `unwrapPrimitive`: text, a number or a true/false, alone or in OneUptime's
/// `{_type, value}`; a UTC time as `2026-10-14 09:12:44 UTC`.
fn unwrap_primitive(value: &JsValue) -> Option<String> {
    match value {
        JsValue::String(s) => Some(format_iso_timestamp_for_table(s)),
        JsValue::Number(n) => Some(number_text(n)),
        JsValue::Bool(b) => Some(b.to_string()),
        JsValue::Object(map) if map.get("_type").and_then(JsValue::as_str).is_some() => {
            match map.get("value")? {
                JsValue::Null => Some(String::new()),
                JsValue::String(s) => Some(format_iso_timestamp_for_table(s)),
                JsValue::Number(n) => Some(number_text(n)),
                JsValue::Bool(b) => Some(b.to_string()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `unwrapValueForTable`: a value as a table shows it, or `None` for one it shows as JSON: a
/// list as its values, separated by commas; a related record as its name, title or ID.
fn unwrap_value_for_table(value: &JsValue) -> Option<String> {
    if value.is_null() {
        return Some(String::new());
    }
    if let Some(direct) = unwrap_primitive(value) {
        return Some(direct);
    }
    match value {
        JsValue::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                let unwrapped = unwrap_value_for_table(item)?;
                if !unwrapped.is_empty() {
                    parts.push(unwrapped);
                }
            }
            Some(parts.join(", "))
        }
        JsValue::Object(map) if map.contains_key("_id") => {
            let named = |key: &str| map.get(key).and_then(unwrap_primitive);
            named("name")
                .filter(|name| !name.is_empty())
                .or_else(|| named("title").filter(|title| !title.is_empty()))
                .or_else(|| named("_id"))
        }
        _ => None,
    }
}

/// `2026-10-14T09:12:44.000Z` as `2026-10-14 09:12:44 UTC` (`formatIsoTimestampForTable`);
/// any other text as it is.
fn format_iso_timestamp_for_table(text: &str) -> String {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    let matches = bytes.len() >= 20
        && digits(0..4)
        && bytes[4] == b'-'
        && digits(5..7)
        && bytes[7] == b'-'
        && digits(8..10)
        && bytes[10] == b'T'
        && digits(11..13)
        && bytes[13] == b':'
        && digits(14..16)
        && bytes[16] == b':'
        && digits(17..19)
        && bytes[bytes.len() - 1] == b'Z'
        && match &bytes[19..bytes.len() - 1] {
            [] => true,
            [b'.', fraction @ ..] => {
                !fraction.is_empty() && fraction.iter().all(u8::is_ascii_digit)
            }
            _ => false,
        };
    if matches {
        format!("{} {} UTC", &text[..10], &text[11..19])
    } else {
        text.to_string()
    }
}

fn scalar_to_string(v: &JsValue) -> Option<String> {
    match v {
        JsValue::String(s) => Some(s.clone()),
        JsValue::Number(n) => Some(number_text(n)),
        JsValue::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// A `json!` value, its keys sorted as `serde_json` holds them.
    fn js(value: Value) -> JsValue {
        JsValue::from(&value)
    }

    #[test]
    fn display_options_resolution() -> Result<(), Box<dyn std::error::Error>> {
        // TTY defaults to table
        let d1 = DisplayOptions::resolve(None, false, false, true, true);
        assert_eq!(d1.format, OutputFormat::Table);
        assert!(d1.use_color);
        assert!(!d1.is_json_requested());
        assert!(!d1.is_structured_requested());

        // Piped defaults to JSON
        let d2 = DisplayOptions::resolve(None, false, false, false, false);
        assert_eq!(d2.format, OutputFormat::Json);
        assert!(!d2.use_color);
        assert!(!d2.is_json_requested());

        // --json beats -o table
        let d3 = DisplayOptions::resolve(Some(OutputFormat::Table), true, false, false, true);
        assert_eq!(d3.format, OutputFormat::Json);
        assert!(d3.is_json_requested());
        assert!(d3.is_structured_requested());

        // -o yaml is structured, not json
        let d4 = DisplayOptions::resolve(Some(OutputFormat::Yaml), false, false, false, true);
        assert_eq!(d4.format, OutputFormat::Yaml);
        assert!(!d4.use_color);
        assert!(!d4.is_json_requested());
        assert!(d4.is_structured_requested());

        let d5 = DisplayOptions::resolve(Some(OutputFormat::Wide), false, false, false, true);
        assert_eq!(d5.format, OutputFormat::Wide);

        // Exactly the choices of `-o`.
        assert_eq!(OutputFormat::parse("json"), Some(OutputFormat::Json));
        assert_eq!(OutputFormat::parse("table"), Some(OutputFormat::Table));
        for refused in ["xml", "yml", "JSON", " json", "=json"] {
            assert_eq!(OutputFormat::parse(refused), None, "{refused}");
        }
        Ok(())
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn display(format: &str) -> Result<DisplayOptions, &'static str> {
        OutputFormat::parse(format)
            .map(|format| DisplayOptions::resolve(Some(format), false, false, false, true))
            .ok_or("no such format")
    }

    /// `fixtures/node_tables.json`: what `formatOutput` of the Node CLI (18.7.0, cli-table3)
    /// printed for each value as a table or a wide table, without colour and with it. The
    /// records' keys are in the order the CLI reads them.
    const NODE_TABLES_JSON: &str = include_str!("../fixtures/node_tables.json");

    #[derive(Debug, serde::Deserialize)]
    struct NodeTable {
        format: String,
        color: bool,
        data: JsValue,
        text: String,
    }

    #[test]
    fn tables_are_drawn_as_node_drew_them() -> TestResult {
        let cases: Vec<NodeTable> = serde_json::from_str(NODE_TABLES_JSON)?;
        assert_eq!(cases.len(), 20);
        for case in cases {
            let format = OutputFormat::parse(&case.format).ok_or("no such format")?;
            let display = DisplayOptions::resolve(Some(format), false, false, case.color, true);
            assert_eq!(format_value(&case.data, display), case.text, "{case:?}");
        }
        Ok(())
    }

    #[test]
    fn a_box_table_sizes_columns_to_their_widest_cell() {
        let head = vec![cyan("Name", true), "Wide 世界".to_string()];
        let rows = vec![
            vec!["a".to_string(), "b\nc".to_string()],
            vec!["\u{1b}[31mred\u{1b}[39m".to_string(), String::new()],
        ];
        assert_eq!(
            box_table(&head, &rows),
            [
                "┌──────┬───────────┐",
                "│ \u{1b}[36mName\u{1b}[39m │ Wide 世界 │",
                "├──────┼───────────┤",
                "│ a    │ b         │",
                "│      │ c         │",
                "├──────┼───────────┤",
                "│ \u{1b}[31mred\u{1b}[39m  │           │",
                "└──────┴───────────┘",
            ]
            .join("\n")
        );
        // No rows and no head: nothing at all.
        assert_eq!(box_table(&[], &[]), "");
    }

    #[test]
    fn what_a_server_sent_controls_no_terminal_in_any_format() -> TestResult {
        let sent = json!([{ "_id": "1\n2", "ti\x1b[2Jtle": "disk \x1b[2Jfull\u{9b}H" }]);
        for format in ["table", "wide", "yaml", "json"] {
            for value in [
                js(sent.clone()),
                js(sent[0].clone()),
                js(sent[0]["_id"].clone()),
            ] {
                let shown = format_value(&value, display(format)?);
                assert!(
                    !shown.contains(|ch: char| ch.is_control() && ch != '\n'),
                    "{format}: {shown:?}"
                );
            }
        }
        let quiet = DisplayOptions::resolve(None, false, true, false, false);
        assert_eq!(format_value(&js(sent), quiet), "1\\n2");
        // What is written out counts for the width of its column, so the box stays closed.
        let table = format_value(&js(json!([{ "title": "a\x1b[2Jb" }])), display("table")?);
        let widths: Vec<usize> = table.lines().map(text_width).collect();
        assert!(widths.windows(2).all(|pair| pair[0] == pair[1]), "{table}");
        Ok(())
    }

    #[test]
    fn values_are_cut_at_sixty_characters_counted_as_javascript_counts_them() {
        assert_eq!(shorten("short", 60), "short");
        let long = "x".repeat(61);
        assert_eq!(shorten(&long, 60), format!("{}...", "x".repeat(57)));
        // An emoji is two UTF-16 units, as `String.length` counts it.
        let emoji = "😀".repeat(31);
        assert_eq!(shorten(&emoji, 60).chars().count(), 28 + 3);
    }

    #[test]
    fn json_output_is_pretty_printed_with_two_spaces() -> TestResult {
        let value = js(json!({"a": [1, {"b": null}]}));
        let expected = "{\n  \"a\": [\n    1,\n    {\n      \"b\": null\n    }\n  ]\n}";
        assert_eq!(format_json(&value), expected);
        assert_eq!(format_value(&value, display("json")?), expected);
        Ok(())
    }

    #[test]
    fn quiet_prints_one_identifier_per_item_like_output_formatter_ts() -> TestResult {
        let quiet = DisplayOptions::resolve(None, false, true, false, true);
        let items = js(json!([
            null,
            "",
            "plain-id",
            7,
            false,
            [1, 2],
            {"_id": {"_type": "ObjectID", "value": "wrapped-id"}},
            {"_id": null, "id": "second-choice"},
            {"_id": {"_type": "ObjectID", "value": ""}, "name": "empty-wrapped-id-falls-through"},
            {"_id": [1], "name": "non-scalar-id-falls-through"},
            {"_id": {"_type": "ObjectID"}, "name": "valueless-wrapper-falls-through"},
            {"other": 1}
        ]));
        assert_eq!(
            format_value(&items, quiet),
            [
                "plain-id",
                "7",
                "false",
                "wrapped-id",
                "second-choice",
                "empty-wrapped-id-falls-through",
                "non-scalar-id-falls-through",
                "valueless-wrapper-falls-through",
            ]
            .join("\n")
        );
        assert_eq!(
            format_value(&js(json!([{"_id": "id-1", "name": "API Down"}])), quiet),
            "id-1"
        );
        assert_eq!(format_value(&js(json!({"id": "abc"})), quiet), "abc");
        assert_eq!(
            format_value(
                &js(json!({"name": {"_type": "Name", "value": "svc"}})),
                quiet
            ),
            "svc"
        );
        assert_eq!(format_value(&js(json!([])), quiet), "");
        assert_eq!(format_value(&JsValue::Null, quiet), "");
        assert_eq!(format_value(&js(json!(42)), quiet), "42");
        assert_eq!(format_value(&js(json!({"other": 1})), quiet), "");
        Ok(())
    }

    /// `extractQuietId` takes a record's ID only when it is text: a number or a true/false is
    /// passed over for the next of `_id`, `id` and `name` (#14781).
    #[test]
    fn quiet_passes_over_numeric_and_boolean_identifiers() {
        assert_eq!(format_quiet(&js(json!({"_id": 42}))), "");
        assert_eq!(format_quiet(&js(json!({"id": true}))), "");
        assert_eq!(
            format_quiet(&js(json!({"_id": 42, "id": true, "name": "svc"}))),
            "svc"
        );
        // An empty text ID is the record's ID: the record is left out, and `id` is not read.
        assert_eq!(
            format_quiet(&js(json!([{"_id": "", "id": "i2"}, {"_id": "i3"}]))),
            "i3"
        );
        // Text in `value` is read without `_type` too, as Node read it.
        assert_eq!(format_quiet(&js(json!({"_id": {"value": "v1"}}))), "v1");
    }

    // The YAML expectations below are what `formatYaml` in `OutputFormatter.ts` prints.

    #[test]
    fn yaml_matches_output_formatter_ts_for_nested_collections() -> TestResult {
        let value = js(json!({
            "flag": true,
            "quotedBool": "yes",
            "quotedNum": "42",
            "colonStr": "a: b",
            "special: key": "val",
            "multiline": "line1\nline2",
            "multilineTrail": "a\nb\n",
            "emptyArr": [],
            "emptyObj": {},
            "nestedArr": [[1, 2], "plain"],
            "nestedObj": {"inner": {"x": 1}},
            "items": [{"name": "one", "tags": ["a", "b"]}],
            "nil": null
        }));
        assert_eq!(
            format_value(&value, display("yaml")?),
            [
                "colonStr: \"a: b\"",
                "emptyArr: []",
                "emptyObj: {}",
                "flag: true",
                "items:",
                "  - name: one",
                "    tags:",
                "      - a",
                "      - b",
                "multiline: |-",
                "  line1",
                "  line2",
                "multilineTrail: |",
                "  a",
                "  b",
                "nestedArr:",
                "  -",
                "    - 1",
                "    - 2",
                "  - plain",
                "nestedObj:",
                "  inner:",
                "    x: 1",
                "nil: null",
                "quotedBool: \"yes\"",
                "quotedNum: \"42\"",
                "\"special: key\": val",
            ]
            .join("\n")
        );
        Ok(())
    }

    #[test]
    fn yaml_lists_of_objects_lists_and_empty_collections() {
        let value = js(json!([
            {"name": "one", "nested": {"x": 1, "y": {"z": 2}}, "tags": ["a", "b"]},
            {},
            [],
            [1, [2, 3]],
            "s"
        ]));
        assert_eq!(
            format_yaml(&value),
            [
                "- name: one",
                "  nested:",
                "    x: 1",
                "    y:",
                "      z: 2",
                "  tags:",
                "    - a",
                "    - b",
                "- {}",
                "- []",
                "-",
                "  - 1",
                "  -",
                "    - 2",
                "    - 3",
                "- s",
            ]
            .join("\n")
        );
        assert_eq!(
            format_yaml(&js(
                json!({"arrOfEmptyObj": [{}], "emptyNested": [[]], "matrix": [[1, 2], [3]]})
            )),
            [
                "arrOfEmptyObj:",
                "  - {}",
                "emptyNested:",
                "  - []",
                "matrix:",
                "  -",
                "    - 1",
                "    - 2",
                "  -",
                "    - 3",
            ]
            .join("\n")
        );
    }

    #[test]
    fn yaml_block_scalars_indent_two_past_their_key() {
        let value = js(json!({
            "items": [{"a": "x\ny"}],
            "list": [{"a": {"b": "c\nd"}}],
            "obj": {"k": "p\nq"},
            "text": "a\n\nb"
        }));
        assert_eq!(
            format_yaml(&value),
            [
                "items:",
                "  - a: |-",
                "      x",
                "      y",
                "list:",
                "  - a:",
                "      b: |-",
                "        c",
                "        d",
                "obj:",
                "  k: |-",
                "    p",
                "    q",
                "text: |-",
                "  a",
                "",
                "  b",
            ]
            .join("\n")
        );
        assert_eq!(format_yaml(&js(json!("a\nb"))), "|-\n  a\n  b");
        assert_eq!(format_yaml(&js(json!(["x\ny\n"]))), "- |\n    x\n    y");
    }

    #[test]
    fn yaml_keys_are_bare_only_when_plain_identifiers() {
        let value = js(json!({
            "": 6, "$ref": 3, "Null": 8, "a/b": 2, "my key": 1, "ok_key": 7, "true": 5, "x.y-z": 9
        }));
        assert_eq!(
            format_yaml(&value),
            [
                "\"\": 6",
                "\"$ref\": 3",
                "\"Null\": 8",
                "\"a/b\": 2",
                "\"my key\": 1",
                "ok_key: 7",
                "\"true\": 5",
                "x.y-z: 9",
            ]
            .join("\n")
        );
    }

    #[test]
    fn yaml_quotes_strings_yaml_would_read_differently() {
        let value = js(json!([
            "",
            " pad",
            "*ref",
            "-x",
            "a: b",
            "x #y",
            "tab\there",
            "yes",
            "1e5",
            "0x1F",
            "0o17",
            ".inf",
            "null",
            "~",
            "plain text",
            "trailing ",
            "-.5",
            "+1"
        ]));
        assert_eq!(
            format_yaml(&value),
            [
                "- \"\"",
                "- \" pad\"",
                "- \"*ref\"",
                "- \"-x\"",
                "- \"a: b\"",
                "- \"x #y\"",
                "- \"tab\\there\"",
                "- \"yes\"",
                "- \"1e5\"",
                "- \"0x1F\"",
                "- \"0o17\"",
                "- \".inf\"",
                "- \"null\"",
                "- \"~\"",
                "- plain text",
                "- \"trailing \"",
                "- \"-.5\"",
                "- \"+1\"",
            ]
            .join("\n")
        );
    }

    #[test]
    fn yaml_quotes_a_trailing_colon_and_unicode_line_breaks() {
        // `OutputFormatter.ts` leaves these bare, but `- end:` reads back as a mapping and
        // U+0085 is a YAML line break, so both are quoted here. Some terminals obey U+0085 as
        // well, so it is its escape.
        assert_eq!(
            format_yaml(&js(json!(["end:", "c1\u{85}", "inf"]))),
            "- \"end:\"\n- \"c1\\u0085\"\n- \"inf\""
        );
    }

    #[test]
    fn table_width_unwrapping_and_scalar_fallbacks() {
        // SGR ANSI sequences, combining marks (zero-width), and wide CJK/emoji chars
        assert_eq!(text_width("\x1b[31mhi\x1b[0m"), 2);
        assert_eq!(text_width("a\u{0301}\u{200B}"), 1);
        assert_eq!(text_width("日本語"), 6);

        // format_single_value & unwrap_primitive across {_type, value} variants
        assert_eq!(format_single_value(&JsValue::Null), "");
        assert_eq!(
            unwrap_primitive(&js(json!({ "_type": "T", "value": null }))),
            Some(String::new())
        );
        assert_eq!(
            unwrap_primitive(&js(json!({ "_type": "T", "value": 42 }))),
            Some("42".to_string())
        );
        assert_eq!(
            unwrap_primitive(&js(json!({ "_type": "T", "value": true }))),
            Some("true".to_string())
        );
        assert_eq!(
            unwrap_primitive(&js(json!({ "_type": "T", "value": { "nested": 1 } }))),
            None
        );

        // Non-matching ISO timestamp suffix after seconds
        assert_eq!(
            format_iso_timestamp_for_table("2026-10-14T09:12:44XZ"),
            "2026-10-14T09:12:44XZ"
        );

        // scalar_to_string across all variants
        assert_eq!(
            scalar_to_string(&JsValue::String("s".to_string())),
            Some("s".to_string())
        );
        assert_eq!(scalar_to_string(&js(json!(7))), Some("7".to_string()));
        assert_eq!(
            scalar_to_string(&JsValue::Bool(false)),
            Some("false".to_string())
        );
        assert_eq!(scalar_to_string(&JsValue::Null), None);
    }
}
