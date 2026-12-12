//! Output formatting (`json`, `yaml`, `table`, `wide`, `-q/--quiet`) and ANSI color control
//! matching `packages/CLI/Core/OutputFormatter.ts` (`#13728`).

use ou_config::EnvSource;
use serde_json::Value;
use std::collections::BTreeSet;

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
    /// Parses `-o/--output` value (`json`, `table`, `wide`, `yaml`, `yml`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "table" => Ok(Self::Table),
            "wide" => Ok(Self::Wide),
            "yaml" | "yml" => Ok(Self::Yaml),
            other => Err(format!(
                "Invalid output format \"{other}\". Valid formats: json, table, wide, yaml."
            )),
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
}

impl DisplayOptions {
    /// Resolves display options from raw flags, TTY status, and environment (`NO_COLOR`).
    pub fn resolve(
        output_flag: Option<&str>,
        json_flag: bool,
        quiet: bool,
        no_color_flag: bool,
        stdout_is_tty: bool,
        env: &EnvSource,
    ) -> Result<Self, String> {
        let explicit_output = output_flag.is_some();
        let format = if json_flag {
            OutputFormat::Json
        } else if let Some(raw) = output_flag {
            OutputFormat::parse(raw)?
        } else if stdout_is_tty {
            OutputFormat::Table
        } else {
            OutputFormat::Json
        };
        let env_no_color = env.get("NO_COLOR").is_some();
        let use_color = stdout_is_tty && !no_color_flag && !env_no_color;
        Ok(Self {
            format,
            explicit_json: json_flag,
            explicit_output,
            quiet,
            use_color,
            stdout_is_tty,
        })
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
pub fn format_value(value: &Value, opts: DisplayOptions) -> String {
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

/// Pretty-prints JSON with 2-space indentation.
pub fn format_json(value: &Value) -> String {
    format!("{value:#}")
}

/// Formats quiet (`-q`) output: extracts `_id`, `id`, or `name` per item, one per line.
pub fn format_quiet(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Array(items) => items
            .iter()
            .filter_map(extract_quiet_item)
            .collect::<Vec<_>>()
            .join("\n"),
        other => extract_quiet_item(other).unwrap_or_default(),
    }
}

fn extract_quiet_item(item: &Value) -> Option<String> {
    match item {
        Value::Null => None,
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Object(map) => ["_id", "id", "name"]
            .into_iter()
            .filter_map(|key| map.get(key))
            .filter_map(|v| scalar_to_string(unwrap_wire_value(v)))
            .find(|s| !s.is_empty()),
        _ => None,
    }
}

/// Formats a JSON value into YAML matching `OutputFormatter.ts`.
pub fn format_yaml(value: &Value) -> String {
    let mut out = String::new();
    write_yaml(&mut out, value, 0);
    out.trim_end_matches('\n').to_string()
}

fn write_yaml(out: &mut String, value: &Value, indent: usize) {
    let pad = " ".repeat(indent);
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => write_yaml_string(out, s, indent),
        Value::Array(items) => {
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
                    Value::Object(map) if !map.is_empty() => {
                        out.push_str("- ");
                        write_yaml_map_entries(out, map, indent + 2);
                    }
                    Value::Array(sub) if !sub.is_empty() => {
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
        Value::Object(map) => {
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
fn write_yaml_map_entries(out: &mut String, map: &serde_json::Map<String, Value>, indent: usize) {
    let pad = " ".repeat(indent);
    for (idx, (k, v)) in map.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
            out.push_str(&pad);
        }
        write_yaml_key(out, k);
        match v {
            Value::Object(sub) if !sub.is_empty() => {
                out.push_str(":\n");
                out.push_str(&" ".repeat(indent + 2));
                write_yaml_map_entries(out, sub, indent + 2);
            }
            Value::Array(sub) if !sub.is_empty() => {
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
        out.push_str(&Value::from(key).to_string());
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
        out.push_str(&Value::from(s).to_string());
    } else {
        out.push_str(s);
    }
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

/// Formats JSON into a human-readable ASCII table (`table` or `wide`).
pub fn format_table(value: &Value, wide: bool, use_color: bool) -> String {
    match value {
        Value::Null => "No data returned.".to_string(),
        Value::String(s) if s.is_empty() => "No data returned.".to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Object(map) => {
            if map.is_empty() {
                return "No data returned.".to_string();
            }
            let rows: Vec<Vec<String>> = map
                .iter()
                .map(|(k, v)| vec![k.clone(), format_cell(v, false)])
                .collect();
            render_grid(&["Field", "Value"], &rows, use_color)
        }
        Value::Array(items) => {
            if items.is_empty() {
                return "No results found.".to_string();
            }
            if !items.iter().all(Value::is_object) {
                return format_json(value);
            }
            let mut all_cols = Vec::new();
            let mut seen = BTreeSet::new();
            for map in items.iter().filter_map(Value::as_object) {
                for k in map.keys() {
                    if seen.insert(k.clone()) {
                        all_cols.push(k.clone());
                    }
                }
            }
            let cols: Vec<String> = if wide || all_cols.len() <= 6 {
                all_cols
            } else {
                // The priority columns present, then the others in order, six at most.
                PRIORITY_COLUMNS
                    .iter()
                    .filter(|p| seen.contains(**p))
                    .map(|p| (*p).to_string())
                    .chain(
                        all_cols
                            .into_iter()
                            .filter(|c| !PRIORITY_COLUMNS.contains(&c.as_str())),
                    )
                    .take(6)
                    .collect()
            };
            let header_refs: Vec<&str> = cols.iter().map(String::as_str).collect();
            let rows: Vec<Vec<String>> = items
                .iter()
                .map(|item| {
                    cols.iter()
                        .map(|c| {
                            item.as_object()
                                .and_then(|m| m.get(c))
                                .map(|v| format_cell(v, true))
                                .unwrap_or_default()
                        })
                        .collect()
                })
                .collect();
            render_grid(&header_refs, &rows, use_color)
        }
    }
}

/// Renders an aligned plain table with optional cyan headers.
pub fn render_grid(headers: &[&str], rows: &[Vec<String>], use_color: bool) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }

    let mut lines = Vec::with_capacity(rows.len() + 2);
    let header_line: String = headers
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let padded = format!("{h:<width$}", width = widths[i]);
            if use_color {
                format!("\x1b[36m{padded}\x1b[0m")
            } else {
                padded
            }
        })
        .collect::<Vec<_>>()
        .join("  ");
    lines.push(header_line.trim_end().to_string());

    let sep_line: String = widths
        .iter()
        .map(|w| "-".repeat((*w).max(1)))
        .collect::<Vec<_>>()
        .join("  ");
    lines.push(sep_line);

    for row in rows {
        let line: String = row
            .iter()
            .enumerate()
            .map(|(i, cell)| {
                let w = widths.get(i).copied().unwrap_or(0);
                format!("{cell:<width$}", width = w)
            })
            .collect::<Vec<_>>()
            .join("  ");
        lines.push(line.trim_end().to_string());
    }

    lines.join("\n")
}

/// Formats a single cell value, unwrapping OneUptime `{_type, value}` wrappers,
/// ISO timestamps, and `{_id, name, title}` relations.
pub fn format_cell(value: &Value, truncate_at_60: bool) -> String {
    let raw = format_cell_raw(value);
    if truncate_at_60 {
        let chars: Vec<char> = raw.chars().collect();
        if chars.len() > 60 {
            let prefix: String = chars[..57].iter().collect();
            return format!("{prefix}...");
        }
    }
    raw
}

fn format_cell_raw(value: &Value) -> String {
    let v = unwrap_wire_value(value);
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format_iso_timestamp_if_utc(s).unwrap_or_else(|| s.clone()),
        Value::Array(items) => items
            .iter()
            .map(format_cell_raw)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(map) => ["name", "title", "_id"]
            .into_iter()
            .filter_map(|key| map.get(key))
            .map(format_cell_raw)
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| v.to_string()),
    }
}

fn unwrap_wire_value(v: &Value) -> &Value {
    v.as_object()
        .filter(|map| map.contains_key("_type"))
        .and_then(|map| map.get("value"))
        .unwrap_or(v)
}

fn scalar_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn format_iso_timestamp_if_utc(s: &str) -> Option<String> {
    // Matches YYYY-MM-DDTHH:mm:ss(.sss)?Z
    if s.len() < 20 || !s.ends_with('Z') || s.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let dt = chrono::DateTime::parse_from_rfc3339(s).ok()?;
    Some(
        dt.with_timezone(&chrono::Utc)
            .format("%Y-%m-%d %H:%M:%S UTC")
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn display_options_resolution() -> Result<(), Box<dyn std::error::Error>> {
        let empty = EnvSource::new();
        // TTY defaults to table, color on
        let d1 = DisplayOptions::resolve(None, false, false, false, true, &empty)?;
        assert_eq!(d1.format, OutputFormat::Table);
        assert!(d1.use_color);
        assert!(!d1.is_json_requested());
        assert!(!d1.is_structured_requested());

        // Piped defaults to JSON, color off
        let d2 = DisplayOptions::resolve(None, false, false, false, false, &empty)?;
        assert_eq!(d2.format, OutputFormat::Json);
        assert!(!d2.use_color);
        assert!(!d2.is_json_requested());

        // --json beats -o table
        let d3 = DisplayOptions::resolve(Some("table"), true, false, false, true, &empty)?;
        assert_eq!(d3.format, OutputFormat::Json);
        assert!(d3.is_json_requested());
        assert!(d3.is_structured_requested());

        // -o yaml is structured, not json
        let d4 = DisplayOptions::resolve(Some("yaml"), false, false, true, true, &empty)?;
        assert_eq!(d4.format, OutputFormat::Yaml);
        assert!(!d4.use_color);
        assert!(!d4.is_json_requested());
        assert!(d4.is_structured_requested());

        // NO_COLOR disables color even when empty string
        let no_color_env = EnvSource::from_pairs([("NO_COLOR", "")]);
        let d5 = DisplayOptions::resolve(Some("wide"), false, false, false, true, &no_color_env)?;
        assert_eq!(d5.format, OutputFormat::Wide);
        assert!(!d5.use_color);

        assert!(OutputFormat::parse("xml").is_err());
        assert_eq!(OutputFormat::parse("yml")?, OutputFormat::Yaml);
        Ok(())
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn display(format: &str) -> Result<DisplayOptions, String> {
        DisplayOptions::resolve(Some(format), false, false, true, true, &EnvSource::new())
    }

    fn incident_row() -> Value {
        json!({
            "_id": "id-1",
            "name": "API Down",
            "title": "Critical outage",
            "status": {"_id": "s1", "name": "Investigating"},
            "createdAt": {"_type": "DateTime", "value": "2026-12-11T10:20:30.000Z"},
            "updatedAt": "2026-12-11T11:00:00Z",
            "extraCol": "this-is-a-very-long-description-exceeding-sixty-characters-total-length-xyz",
            "labels": [{"_id": "l1", "name": "prod"}, {"_id": "l2", "title": "p1"}]
        })
    }

    #[test]
    fn table_picks_six_columns_and_unwraps_relations_and_timestamps() -> TestResult {
        let tbl = format_value(&json!([incident_row()]), display("table")?);
        assert!(tbl.contains("Investigating"));
        assert!(tbl.contains("2026-12-11 10:20:30 UTC"));
        assert!(!tbl.contains("extraCol"));
        Ok(())
    }

    #[test]
    fn wide_table_shows_every_column_and_truncates_long_cells() -> TestResult {
        let wide = format_value(&json!([incident_row()]), display("wide")?);
        assert!(wide.contains("extraCol"));
        assert!(wide.contains("this-is-a-very-long-description-exceeding-sixty-character..."));
        assert!(wide.contains("prod, p1"));
        Ok(())
    }

    #[test]
    fn single_object_table_lists_fields_without_truncating() -> TestResult {
        let single = format_value(&incident_row(), display("table")?);
        assert!(single.starts_with("Field      Value"));
        assert!(single.contains(
            "this-is-a-very-long-description-exceeding-sixty-characters-total-length-xyz"
        ));
        Ok(())
    }

    #[test]
    fn table_headers_are_cyan_with_color() {
        let tbl = format_table(&json!([{"_id": "x"}]), false, true);
        assert_eq!(tbl, "\x1b[36m_id\x1b[0m\n---\nx");
    }

    #[test]
    fn table_of_empty_or_scalar_values() {
        assert_eq!(
            format_table(&Value::Null, false, false),
            "No data returned."
        );
        assert_eq!(format_table(&json!(""), false, false), "No data returned.");
        assert_eq!(format_table(&json!({}), false, false), "No data returned.");
        assert_eq!(format_table(&json!([]), false, false), "No results found.");
        assert_eq!(format_table(&json!(42), false, false), "42");
        assert_eq!(format_table(&json!(true), false, false), "true");
        assert_eq!(format_table(&json!("hello"), false, false), "hello");
        assert_eq!(
            format_table(&json!([1, {"a": 2}]), false, false),
            "[\n  1,\n  {\n    \"a\": 2\n  }\n]"
        );
    }

    #[test]
    fn table_with_more_than_six_columns_puts_present_priority_columns_first() {
        let rows = json!([
            {"_id": "i1", "a": "a1", "b": "b1", "c": "c1", "d": "d1", "e": "e1", "name": "n1"},
            {"_id": "i2", "a": "a2", "b": "b2", "c": "c2", "d": "d2", "e": "e2", "name": "n2"}
        ]);
        assert_eq!(
            format_table(&rows, false, false),
            [
                "_id  name  a   b   c   d",
                "---  ----  --  --  --  --",
                "i1   n1    a1  b1  c1  d1",
                "i2   n2    a2  b2  c2  d2",
            ]
            .join("\n")
        );
    }

    #[test]
    fn table_cells_show_null_blank_and_booleans_as_text() {
        let rows = json!([{"_id": "x", "done": true, "note": null}]);
        assert_eq!(
            format_table(&rows, false, false),
            "_id  done  note\n---  ----  ----\nx    true"
        );
    }

    #[test]
    fn relation_cell_falls_back_from_empty_name_to_title_then_id() {
        assert_eq!(
            format_cell(
                &json!({"_id": "r1", "name": "", "title": "Fallback"}),
                false
            ),
            "Fallback"
        );
        assert_eq!(format_cell(&json!({"_id": "r1", "name": ""}), false), "r1");
    }

    #[test]
    fn cell_for_plain_objects_and_valueless_wrappers_stays_json() {
        assert_eq!(format_cell(&json!({"k": 1}), false), "{\"k\":1}");
        assert_eq!(
            format_cell(&json!({"_type": "ObjectID"}), false),
            "{\"_type\":\"ObjectID\"}"
        );
    }

    #[test]
    fn json_output_is_pretty_printed_with_two_spaces() -> TestResult {
        let value = json!({"a": [1, {"b": null}]});
        let expected = "{\n  \"a\": [\n    1,\n    {\n      \"b\": null\n    }\n  ]\n}";
        assert_eq!(format_json(&value), expected);
        assert_eq!(format_value(&value, display("json")?), expected);
        Ok(())
    }

    #[test]
    fn quiet_prints_one_identifier_per_item_like_output_formatter_ts() -> TestResult {
        let quiet = DisplayOptions::resolve(None, false, true, true, true, &EnvSource::new())?;
        let items = json!([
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
        ]);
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
        assert_eq!(format_value(&json!([incident_row()]), quiet), "id-1");
        assert_eq!(format_value(&json!({"id": "abc"}), quiet), "abc");
        assert_eq!(
            format_value(&json!({"name": {"_type": "Name", "value": "svc"}}), quiet),
            "svc"
        );
        assert_eq!(format_value(&json!([]), quiet), "");
        assert_eq!(format_value(&Value::Null, quiet), "");
        assert_eq!(format_value(&json!(42), quiet), "42");
        assert_eq!(format_value(&json!({"other": 1}), quiet), "");
        Ok(())
    }

    #[test]
    fn quiet_prints_numeric_and_boolean_identifiers() {
        assert_eq!(format_quiet(&json!({"_id": 42})), "42");
        assert_eq!(format_quiet(&json!({"id": true})), "true");
    }

    // The YAML expectations below are what `formatYaml` in `OutputFormatter.ts` prints.

    #[test]
    fn yaml_matches_output_formatter_ts_for_nested_collections() -> TestResult {
        let value = json!({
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
        });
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
        let value = json!([
            {"name": "one", "nested": {"x": 1, "y": {"z": 2}}, "tags": ["a", "b"]},
            {},
            [],
            [1, [2, 3]],
            "s"
        ]);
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
            format_yaml(
                &json!({"arrOfEmptyObj": [{}], "emptyNested": [[]], "matrix": [[1, 2], [3]]})
            ),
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
        let value = json!({
            "items": [{"a": "x\ny"}],
            "list": [{"a": {"b": "c\nd"}}],
            "obj": {"k": "p\nq"},
            "text": "a\n\nb"
        });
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
        assert_eq!(format_yaml(&json!("a\nb")), "|-\n  a\n  b");
        assert_eq!(format_yaml(&json!(["x\ny\n"])), "- |\n    x\n    y");
    }

    #[test]
    fn yaml_keys_are_bare_only_when_plain_identifiers() {
        let value = json!({
            "": 6, "$ref": 3, "Null": 8, "a/b": 2, "my key": 1, "ok_key": 7, "true": 5, "x.y-z": 9
        });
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
        let value = json!([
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
        ]);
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
        // U+0085 is a YAML line break, so both are quoted here.
        assert_eq!(
            format_yaml(&json!(["end:", "c1\u{85}", "inf"])),
            "- \"end:\"\n- \"c1\u{85}\"\n- \"inf\""
        );
    }
}
