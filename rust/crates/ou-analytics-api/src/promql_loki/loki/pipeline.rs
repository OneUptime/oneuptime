//! LogQL line/label pipeline execution (`LogQLPipeline.ts`, `LogQLValues.ts`):
//! `or`-joined line filters, `| json`, `| logfmt`, `| drop`, `| keep`, `| decolorize`,
//! typed label filter comparisons (numbers, Go durations, go-humanize bytes),
//! `| line_format`, and `| unwrap [duration|duration_seconds|bytes](label)` with
//! post-unwrap label filters (`| __error__=""`).

use super::super::*;
use super::labels::to_logql_label_name;
use ou_config::{TextRoom, TextTooLong};
use regex_automata::meta::Regex;
use std::collections::btree_map::Entry;

pub(super) const LOGQL_ERROR_LABEL: &str = "__error__";
pub(super) const LOGQL_ERROR_DETAILS_LABEL: &str = "__error_details__";
/// How much a query may make of all its log lines together, and one line of its own values, in MB:
/// more than the lines it may read hold themselves.
const MADE_OF_LINES_MB: usize = 256;
/// What a label takes in memory beside its name and its value.
const LABEL_BYTES: usize = 176;

/// The room for what one query makes of its log lines.
pub(super) const fn room_for_lines() -> TextRoom {
    TextRoom::of_megabytes(MADE_OF_LINES_MB)
}

/// What a query is told that makes more of its log lines than there is room for.
pub(super) fn too_much_of_lines(too_long: TextTooLong) -> PromEvalError {
    PromEvalError::Execution(format!(
        "This query makes {too_long} out of its log lines. Shorten the time range, add label \
         matchers or line filters, let line_format write less, or keep fewer labels, such as with \
         sum by (level) (...)."
    ))
}

/// What is kept in `all` for the series, or the stream, with `labels`. The labels of a new one
/// take their place in `room`.
pub(super) fn series_of<'a, T: Default>(
    all: &'a mut BTreeMap<String, (LabelMap, T)>,
    labels: LabelMap,
    room: &TextRoom,
) -> Result<&'a mut T, TextTooLong> {
    let (_, kept) = match all.entry(labels_signature(&labels)) {
        Entry::Occupied(known) => known.into_mut(),
        Entry::Vacant(new) => {
            room.take_value(&labels)?;
            new.insert((labels, T::default()))
        }
    };
    Ok(kept)
}

/// LogQL line filter operator (`|=`, `!=`, `|~`, `!~`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LineFilterOp {
    /// `|=`
    Contains,
    /// `!=`
    NotContains,
    /// `|~`
    Regex,
    /// `!~`
    NotRegex,
}

/// Rich line filter supporting Loki 3 `or`-joined values (`|= "error" or "fatal"`).
#[derive(Debug, Clone)]
pub(super) struct RichLineFilter {
    pub(super) op: LineFilterOp,
    pub(super) values: Vec<String>,
    /// The values, compiled, of a filter that takes regular expressions.
    patterns: Vec<Regex>,
}

impl RichLineFilter {
    pub(super) const fn of(op: LineFilterOp) -> Self {
        Self {
            op,
            values: Vec::new(),
            patterns: Vec::new(),
        }
    }

    /// Adds what `or` joins to the filter, or says that it is no regular expression.
    pub(super) fn add(
        &mut self,
        value: String,
        patterns: &mut QueryPatterns,
    ) -> Result<(), String> {
        if matches!(self.op, LineFilterOp::Regex | LineFilterOp::NotRegex) {
            self.patterns.push(patterns.of_lines(&value)?);
        }
        self.values.push(value);
        Ok(())
    }

    fn keeps(&self, line: &str) -> bool {
        let contains = || {
            self.values
                .iter()
                .any(|value| line.contains(value.as_str()))
        };
        let is_match = || self.patterns.iter().any(|pattern| pattern.is_match(line));
        match self.op {
            LineFilterOp::Contains => contains(),
            LineFilterOp::NotContains => !contains(),
            LineFilterOp::Regex => is_match(),
            LineFilterOp::NotRegex => !is_match(),
        }
    }
}

/// Numeric / duration / bytes comparison operator in a LogQL label filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LogQLCompareOp {
    Eq,
    Neq,
    Gt,
    Gte,
    Lt,
    Lte,
}

/// Unit interpretation of a LogQL typed label filter comparison (`LogQLValueKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LogQLValueKind {
    Number,
    Duration,
    Bytes,
}

/// Boolean label-filter expression (`a="1" and (latency > 1s or size >= 1KiB)`). The filters one
/// word joins stand side by side: only brackets nest.
#[derive(Debug, Clone)]
pub(super) enum LogQLLabelFilterExpr {
    And(Vec<LogQLLabelFilterExpr>),
    Or(Vec<LogQLLabelFilterExpr>),
    Match(CompiledMatcher),
    Compare {
        label: String,
        op: LogQLCompareOp,
        value: f64,
        kind: LogQLValueKind,
    },
}

/// Conversion applied by `| unwrap duration(x)` / `duration_seconds(x)` / `bytes(x)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LogQLUnwrapConversion {
    None,
    Duration,
    Bytes,
}

/// `| unwrap [duration|bytes](label)` plus optional post-unwrap label filters (`| __error__=""`).
#[derive(Debug, Clone)]
pub(super) struct LogQLUnwrap {
    pub(super) label: String,
    pub(super) conversion: LogQLUnwrapConversion,
    pub(super) post_filters: Vec<LogQLLabelFilterExpr>,
}

/// Full ordered pipeline stage in a LogQL log selector (`LogQLStage`).
#[derive(Debug, Clone)]
pub(super) enum RichLogStage {
    LineFilter(RichLineFilter),
    Json,
    Logfmt,
    LabelFilter(LogQLLabelFilterExpr),
    LineFormat(LineTemplate),
    Drop(Vec<String>),
    Keep(Vec<String>),
    Decolorize,
}

impl RichLogStage {
    pub(super) const fn rewrites_line(&self) -> bool {
        matches!(self, Self::LineFormat(_) | Self::Decolorize)
    }
}

/// Parses a Go `time.ParseDuration` string into seconds (`LogQLValues.parseLogQLDuration`):
/// e.g. `"1.5s"`, `"250ms"`, `"1h30m"`, `"-2m"`, `"0"`.
pub(super) fn parse_logql_duration_secs(text: &str) -> Option<f64> {
    let mut rest = text.trim();
    if rest.is_empty() {
        return None;
    }
    let mut sign = 1.0_f64;
    if let Some(after) = rest.strip_prefix('-') {
        sign = -1.0;
        rest = after;
    } else if let Some(after) = rest.strip_prefix('+') {
        rest = after;
    }
    if rest == "0" {
        return Some(0.0);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total = 0.0_f64;
    let mut pos = 0usize;
    while pos < rest.len() {
        let num_start = pos;
        let bytes = rest.as_bytes();
        while pos < bytes.len() && (bytes[pos].is_ascii_digit() || bytes[pos] == b'.') {
            pos += 1;
        }
        let num_str = &rest[num_start..pos];
        if num_str.is_empty() || num_str == "." {
            return None;
        }
        let num: f64 = num_str.parse().ok()?;
        let unit_start = pos;
        while pos < rest.len() {
            let ch = rest[pos..].chars().next()?;
            if ch.is_ascii_alphabetic() || ch == 'µ' || ch == 'μ' {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        let unit = &rest[unit_start..pos];
        let mult = match unit {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return None,
        };
        total += num * mult;
    }
    Some(sign * total)
}

/// Parses a go-humanize byte size into bytes (`LogQLValues.parseLogQLBytes`):
/// e.g. `"20MB"`, `"1.5KiB"`, `"512"`, `"4 kb"`.
pub(super) fn parse_logql_bytes(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut pos = 0usize;
    let mut seen_dot = false;
    let mut seen_digit = false;
    while pos < bytes.len() {
        if bytes[pos].is_ascii_digit() {
            seen_digit = true;
            pos += 1;
        } else if bytes[pos] == b'.' && !seen_dot {
            seen_dot = true;
            pos += 1;
        } else {
            break;
        }
    }
    if !seen_digit {
        return None;
    }
    let num: f64 = trimmed[..pos].parse().ok()?;
    let unit = trimmed[pos..].trim().to_ascii_lowercase();
    let mult = match unit.as_str() {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "ki" | "kib" => 1024.0,
        "m" | "mb" => 1e6,
        "mi" | "mib" => 1024.0_f64.powi(2),
        "g" | "gb" => 1e9,
        "gi" | "gib" => 1024.0_f64.powi(3),
        "t" | "tb" => 1e12,
        "ti" | "tib" => 1024.0_f64.powi(4),
        "p" | "pb" => 1e15,
        "pi" | "pib" => 1024.0_f64.powi(5),
        "e" | "eb" => 1e18,
        "ei" | "eib" => 1024.0_f64.powi(6),
        _ => return None,
    };
    Some(num * mult)
}

/// Strips ANSI CSI escape sequences (`\x1b\[[0-9;]*[A-Za-z]`) for `| decolorize`.
pub(super) fn strip_ansi_escapes(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let mut j = i + 2;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b';') {
                j += 1;
            }
            if j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                i = j + 1;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn set_pipeline_error(labels: &mut LabelMap, err: &str, details: &str) {
    if labels.get(LOGQL_ERROR_LABEL).is_some_and(|v| !v.is_empty()) {
        return;
    }
    labels.insert(LOGQL_ERROR_LABEL.to_string(), err.to_string());
    labels.insert(LOGQL_ERROR_DETAILS_LABEL.to_string(), details.to_string());
}

/// Adds what a parser read of a line. A name the line had a label for already gets `_extracted`.
/// Each newly inserted distinct label charges [`LABEL_BYTES`] against `room`.
fn add_extracted_labels(
    labels: &mut LabelMap,
    fields: Vec<(String, String)>,
    room: &TextRoom,
) -> Result<(), TextTooLong> {
    let extracted: Vec<(String, String)> = fields
        .into_iter()
        .filter_map(|(raw_key, value)| {
            let label = to_logql_label_name(&raw_key);
            if label.is_empty() {
                None
            } else if labels.contains_key(&label) {
                Some((format!("{label}_extracted"), value))
            } else {
                Some((label, value))
            }
        })
        .collect();
    for (key, value) in extracted {
        if !labels.contains_key(&key) {
            room.take(LABEL_BYTES)?;
        }
        labels.insert(key, value);
    }
    Ok(())
}

/// Refuses a line whose values do not fit into memory. `take` takes the room for them.
fn check_values_of_line(
    take: impl FnOnce(&TextRoom) -> Result<(), TextTooLong>,
) -> Result<(), String> {
    take(&TextRoom::of_megabytes(MADE_OF_LINES_MB)).map_err(|_| {
        format!("the values of the line would take over {MADE_OF_LINES_MB} MB of memory")
    })
}

/// The JSON object a log line is.
fn json_of_line(line: &str) -> Result<Value, String> {
    check_values_of_line(|room| room.take_value_of(line))?;
    match serde_json::from_str(line) {
        Ok(object @ Value::Object(_)) => Ok(object),
        Ok(_) => Err("the line is not a JSON object".to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// The pairs a log line of logfmt holds, charging each emitted key/value pair (including
/// bare tokens without `=`) incrementally against the per-line memory budget.
fn logfmt_of_line(line: &str) -> Result<Vec<(String, String)>, String> {
    let line_room = TextRoom::of_megabytes(MADE_OF_LINES_MB);
    parse_logfmt_pairs_bounded(line, Some(&line_room))
}

fn flatten_json_into(
    val: &Value,
    prefix: &str,
    room: &TextRoom,
    out: &mut Vec<(String, String)>,
) -> Result<(), TextTooLong> {
    match val {
        Value::Null | Value::Array(_) => {}
        Value::Object(map) => {
            for (k, v) in map {
                room.take(prefix.len() + k.len())?;
                let next = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}_{k}")
                };
                flatten_json_into(v, &next, room, out)?;
            }
        }
        Value::String(s) if !prefix.is_empty() => {
            room.take(s.len())?;
            out.push((prefix.to_string(), s.clone()));
        }
        Value::Number(n) if !prefix.is_empty() => out.push((prefix.to_string(), n.to_string())),
        Value::Bool(b) if !prefix.is_empty() => out.push((prefix.to_string(), b.to_string())),
        _ => {}
    }
    Ok(())
}

/// Parses a `key=value` logfmt line into `(key, value)` pairs (`LogQLPipeline.parseLogfmt`).
#[cfg(test)]
pub(in crate::promql_loki) fn parse_logfmt_pairs(
    line: &str,
) -> Result<Vec<(String, String)>, String> {
    parse_logfmt_pairs_bounded(line, None)
}

fn charge_logfmt_pair(
    line_room: Option<&TextRoom>,
    key_len: usize,
    val_len: usize,
) -> Result<(), String> {
    if let Some(room) = line_room {
        let bytes = LABEL_BYTES.saturating_add(key_len).saturating_add(val_len);
        room.take(bytes).map_err(|_| {
            format!("the values of the line would take over {MADE_OF_LINES_MB} MB of memory")
        })?;
    }
    Ok(())
}

fn parse_logfmt_pairs_bounded(
    line: &str,
    line_room: Option<&TextRoom>,
) -> Result<Vec<(String, String)>, String> {
    let mut pairs = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '=' {
            return Err("unexpected '='".to_string());
        }
        let mut key = String::new();
        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() || ch == '=' || ch == '"' {
                break;
            }
            key.push(ch);
            chars.next();
        }
        if chars.peek() == Some(&'"') {
            return Err("unexpected '\"' in key".to_string());
        }
        if chars.peek() != Some(&'=') {
            if !key.is_empty() {
                charge_logfmt_pair(line_room, key.len(), 0)?;
                pairs.push((key, String::new()));
            }
            continue;
        }
        chars.next(); // consume '='
        let val = if chars.peek() == Some(&'"') {
            chars.next();
            let mut s = String::new();
            let mut closed = false;
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if let Some(esc) = chars.next() {
                        match esc {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            other => s.push(other),
                        }
                        continue;
                    }
                }
                if ch == '"' {
                    closed = true;
                    break;
                }
                s.push(ch);
            }
            if !closed {
                return Err("unterminated quoted value".to_string());
            }
            s
        } else {
            let mut s = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                s.push(ch);
                chars.next();
            }
            s
        };
        if !key.is_empty() {
            charge_logfmt_pair(line_room, key.len(), val.len())?;
            pairs.push((key, val));
        }
    }
    Ok(pairs)
}

fn eval_label_filter_expr(expr: &LogQLLabelFilterExpr, labels: &mut LabelMap) -> bool {
    match expr {
        LogQLLabelFilterExpr::And(parts) => parts
            .iter()
            .all(|part| eval_label_filter_expr(part, labels)),
        LogQLLabelFilterExpr::Or(parts) => parts
            .iter()
            .any(|part| eval_label_filter_expr(part, labels)),
        LogQLLabelFilterExpr::Match(matcher) => matcher.accepts(labels),
        LogQLLabelFilterExpr::Compare {
            label,
            op,
            value,
            kind,
        } => {
            let raw = labels.get(label).map(String::as_str).unwrap_or("");
            let parsed = match kind {
                LogQLValueKind::Duration => parse_logql_duration_secs(raw),
                LogQLValueKind::Bytes => parse_logql_bytes(raw),
                LogQLValueKind::Number => {
                    let t = raw.trim();
                    (!t.is_empty())
                        .then(|| t.parse::<f64>().ok())
                        .flatten()
                        .filter(|v| !v.is_nan())
                }
            };
            let Some(left) = parsed else {
                set_pipeline_error(
                    labels,
                    "LabelFilterErr",
                    &format!("failed to parse {raw:?} for {label}"),
                );
                // Loki keeps lines with LabelFilterErr so `| __error__=""` can drop them.
                return true;
            };
            match op {
                LogQLCompareOp::Eq => left == *value,
                LogQLCompareOp::Neq => left != *value,
                LogQLCompareOp::Gt => left > *value,
                LogQLCompareOp::Gte => left >= *value,
                LogQLCompareOp::Lt => left < *value,
                LogQLCompareOp::Lte => left <= *value,
            }
        }
    }
}

/// What `| line_format` writes in place of a line.
#[derive(Debug, Clone)]
pub(super) struct LineTemplate {
    pub(super) written: String,
    parts: Vec<TemplatePart>,
}

#[derive(Debug, Clone)]
enum TemplatePart {
    Text(String),
    /// `{{.label}}`: its value, or nothing when a line has no such label.
    Label(String),
    /// `{{__line__}}`
    Line,
}

impl LineTemplate {
    /// Reads a template, or says which part of it is more than text, a label or the line.
    pub(super) fn of(written: String) -> Result<Self, String> {
        let mut parts = Vec::new();
        let mut rest = written.as_str();
        while let Some(open) = rest.find("{{") {
            let (text, after) = rest.split_at(open);
            let Some(close) = after.find("}}") else {
                return Err(format!(
                    "line_format's template has a {{{{ with no }}}}: {after:?}."
                ));
            };
            let (part, after) = after.split_at(close + 2);
            parts.push(TemplatePart::Text(text.to_string()));
            parts.push(
                TemplatePart::within_braces(part[2..close].trim()).ok_or_else(|| {
                    format!(
                    "line_format reads {{{{.label}}}} and {{{{__line__}}}} only, and {part:?} is \
                     neither: write each label as {{{{.name}}}}."
                )
                })?,
            );
            rest = after;
        }
        parts.push(TemplatePart::Text(rest.to_string()));
        Ok(Self { written, parts })
    }

    fn line(&self, body: &str, labels: &LabelMap, room: &TextRoom) -> Result<String, TextTooLong> {
        room.take(self.written.len())?;
        let mut line = String::with_capacity(self.written.len());
        for part in &self.parts {
            let value = match part {
                TemplatePart::Text(text) => {
                    line.push_str(text);
                    continue;
                }
                TemplatePart::Label(name) => labels.get(name).map_or("", String::as_str),
                TemplatePart::Line => body,
            };
            room.take(value.len())?;
            line.push_str(value);
        }
        Ok(line)
    }
}

impl TemplatePart {
    fn within_braces(written: &str) -> Option<Self> {
        if matches!(written, "__line__" | ".__line__") {
            return Some(Self::Line);
        }
        let name = written.strip_prefix('.')?;
        let is_label = !name.is_empty() && to_logql_label_name(name) == name;
        is_label.then(|| Self::Label(name.to_string()))
    }
}

/// Runs a full ordered `RichLogStage` pipeline over one log line & sanitized labels. What it makes
/// takes its place in `room`, which is the same for all lines of a query.
pub(super) fn run_rich_pipeline(
    stages: &[RichLogStage],
    mut body: String,
    mut labels: LabelMap,
    room: &TextRoom,
) -> Result<Option<(String, LabelMap)>, TextTooLong> {
    for stage in stages {
        match stage {
            RichLogStage::LineFilter(filter) => {
                if !filter.keeps(&body) {
                    return Ok(None);
                }
            }
            RichLogStage::Json => match json_of_line(&body) {
                Ok(object) => {
                    let mut fields = Vec::new();
                    flatten_json_into(&object, "", room, &mut fields)?;
                    add_extracted_labels(&mut labels, fields, room)?;
                }
                Err(problem) => set_pipeline_error(&mut labels, "JSONParserErr", &problem),
            },
            RichLogStage::Logfmt => {
                room.take(body.len())?;
                match logfmt_of_line(&body) {
                    Ok(pairs) => add_extracted_labels(&mut labels, pairs, room)?,
                    Err(e) => set_pipeline_error(&mut labels, "LogfmtParserErr", &e),
                }
            }
            RichLogStage::LabelFilter(expr) => {
                if !eval_label_filter_expr(expr, &mut labels) {
                    return Ok(None);
                }
            }
            RichLogStage::LineFormat(template) => {
                body = template.line(&body, &labels, room)?;
            }
            RichLogStage::Drop(names) => {
                for n in names {
                    labels.remove(n);
                }
            }
            RichLogStage::Keep(names) => {
                labels.retain(|k, _| names.iter().any(|keep| keep == k));
            }
            RichLogStage::Decolorize => {
                body = strip_ansi_escapes(&body);
            }
        }
    }
    Ok(Some((body, labels)))
}

/// Applies `| unwrap [duration|bytes](label)` and any post-unwrap label filters
/// (`LogQLUnwrapper.sample`), returning `(value, remaining_labels)` or `None` if filtered out.
pub(super) fn run_log_unwrap(
    unwrap: &LogQLUnwrap,
    mut labels: LabelMap,
) -> Option<(f64, LabelMap)> {
    let raw = labels.remove(&unwrap.label).unwrap_or_default();
    let parsed = match unwrap.conversion {
        LogQLUnwrapConversion::Duration => parse_logql_duration_secs(&raw),
        LogQLUnwrapConversion::Bytes => parse_logql_bytes(&raw),
        LogQLUnwrapConversion::None => {
            let trimmed = raw.trim();
            (!trimmed.is_empty())
                .then(|| trimmed.parse::<f64>().ok())
                .flatten()
                .filter(|v| v.is_finite())
        }
    };
    if parsed.is_none() {
        set_pipeline_error(
            &mut labels,
            "SampleExtractionErr",
            &format!("strconv.ParseFloat: parsing {raw:?}: invalid syntax"),
        );
    }
    for filter in &unwrap.post_filters {
        if !eval_label_filter_expr(filter, &mut labels) {
            return None;
        }
    }
    Some((parsed.unwrap_or(0.0), labels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_logql_bytes_handles_all_si_and_iec_units_and_rejects_bad_input() {
        let cases = [
            ("512", 512.0),
            ("512B", 512.0),
            ("4 kb", 4e3),
            ("2k", 2e3),
            ("1.5KiB", 1536.0),
            ("2ki", 2048.0),
            ("20MB", 20e6),
            ("3m", 3e6),
            ("2MiB", 2.0 * 1024.0_f64.powi(2)),
            ("1mi", 1024.0_f64.powi(2)),
            ("5GB", 5e9),
            ("1g", 1e9),
            ("2GiB", 2.0 * 1024.0_f64.powi(3)),
            ("1gi", 1024.0_f64.powi(3)),
            ("1TB", 1e12),
            ("2t", 2e12),
            ("1TiB", 1024.0_f64.powi(4)),
            ("1ti", 1024.0_f64.powi(4)),
            ("1PB", 1e15),
            ("1p", 1e15),
            ("1PiB", 1024.0_f64.powi(5)),
            ("1pi", 1024.0_f64.powi(5)),
            ("1EB", 1e18),
            ("1e", 1e18),
            ("1EiB", 1024.0_f64.powi(6)),
            ("1ei", 1024.0_f64.powi(6)),
        ];
        for (raw, expected) in cases {
            let got = parse_logql_bytes(raw);
            assert!(
                got.is_some_and(|v| (v - expected).abs() <= expected.abs() * 1e-12 + 1e-9),
                "{raw}: got {got:?}, expected {expected}"
            );
        }
        for bad in ["", "   ", ".", "MB", "10ZB", "-5MB"] {
            assert_eq!(parse_logql_bytes(bad), None, "expected None for {bad:?}");
        }
    }
}
