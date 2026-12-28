//! The performance patterns of one trace's spans (Node's `Utils/Traces/SpanTreeAnalyzer`): the
//! deterministic evidence a trace's performance fix is grounded in. No model reads anything
//! here - three mechanical patterns, each with hard thresholds and evidence in real counts and
//! durations:
//!
//! 1. N+1: 5 or more sibling spans under one parent with near-identical names (digits, ids and
//!    hex collapsed) and, when they carry one, near-identical statements.
//! 2. Dominant span: one span whose own time - its duration not covered by its children - is
//!    60% or more of the trace.
//! 3. Sequential: 3 or more same-name siblings run strictly one after another, together 50% or
//!    more of their parent - work that could run in parallel.
//!
//! The findings, biggest cost first, are rendered once here as the markdown a Runner's prompt
//! and the pull request quote.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex_automata::meta::Regex;
use serde::{Deserialize, Serialize};

/// 5 or more siblings are an N+1 (`N_PLUS_ONE_MIN_SIBLINGS`).
pub const N_PLUS_ONE_MIN_SIBLINGS: usize = 5;
/// A span whose own time is 60% of the trace dominates it (`DOMINANT_SPAN_MIN_FRACTION`).
pub const DOMINANT_SPAN_MIN_FRACTION: f64 = 0.6;
/// 3 or more siblings in a row are sequential (`SEQUENTIAL_MIN_SIBLINGS`).
pub const SEQUENTIAL_MIN_SIBLINGS: usize = 3;
/// Together 50% of their parent (`SEQUENTIAL_MIN_FRACTION_OF_PARENT`).
pub const SEQUENTIAL_MIN_FRACTION_OF_PARENT: f64 = 0.5;
/// The spans one finding names (`MAX_IMPLICATED_SPANS_PER_FINDING`).
pub const MAX_IMPLICATED_SPANS_PER_FINDING: usize = 10;

/// A UUID, any case.
static UUID: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}").ok()
});
/// A hex id of 8 characters or more, as a word.
static LONG_HEX: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?-u:\b)[0-9a-fA-F]{8,}(?-u:\b)").ok());
/// A run of digits.
static DIGITS: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[0-9]+").ok());
/// Whitespace, collapsed to one space.
static SPACES: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\s+").ok());
/// A quoted string literal.
static QUOTED: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"'[^']*'").ok());
/// A run of placeholders, as an IN-list writes them.
static PLACEHOLDERS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\?(?:\s*,\s*\?)+").ok());

/// `text` with every match of `pattern` replaced by `with`.
fn replace_all(pattern: &LazyLock<Option<Regex>>, text: &str, with: &str) -> String {
    let Some(pattern) = pattern.as_ref() else {
        return text.to_string();
    };
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for found in pattern.find_iter(text) {
        out.push_str(&text[last..found.start()]);
        out.push_str(with);
        last = found.end();
    }
    out.push_str(&text[last..]);
    out
}

/// A number in a statement, as `?` - but not a positional placeholder's (`$1`), which every
/// call writes alike (`STATEMENT_NUMBER_REGEX`, `(?<![$\d])\d+`).
fn replace_statement_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous: Option<char> = None;
    let mut in_kept_digits = false;
    let mut in_replaced_digits = false;
    for character in text.chars() {
        if character.is_ascii_digit() {
            if in_kept_digits {
                out.push(character);
            } else if !in_replaced_digits {
                if previous == Some('$') {
                    in_kept_digits = true;
                    out.push(character);
                } else {
                    in_replaced_digits = true;
                    out.push('?');
                }
            }
        } else {
            in_kept_digits = false;
            in_replaced_digits = false;
            out.push(character);
        }
        previous = Some(character);
    }
    out
}

/// What a finding is (`PerformanceFindingType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PerformanceFindingType {
    /// 5 or more near-identical siblings under one parent.
    #[serde(rename = "NPlusOneQuery")]
    NPlusOneQuery,
    /// One span whose own time is most of the trace.
    #[serde(rename = "DominantSpan")]
    DominantSpan,
    /// 3 or more siblings run one after another.
    #[serde(rename = "SequentialSiblings")]
    SequentialSiblings,
}

impl PerformanceFindingType {
    /// As the wire writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NPlusOneQuery => "NPlusOneQuery",
            Self::DominantSpan => "DominantSpan",
            Self::SequentialSiblings => "SequentialSiblings",
        }
    }
}

/// One span a finding names (`ImplicatedSpan`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImplicatedSpan {
    /// Its id.
    pub span_id: String,
    /// Its name.
    pub name: String,
    /// Its duration, to a tenth of a millisecond.
    pub duration_ms: f64,
}

/// A performance pattern of a trace, with its evidence (`PerformanceFinding`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceFinding {
    /// What it is.
    pub finding_type: PerformanceFindingType,
    /// One line, as a pull request is titled.
    pub headline: String,
    /// The proof, with the real numbers.
    pub evidence: String,
    /// How many spans it is of.
    pub span_count: u64,
    /// What they cost together, in milliseconds.
    pub combined_duration_ms: f64,
    /// The trace's duration, in milliseconds.
    pub trace_duration_ms: f64,
    /// Their share of the trace, in percent.
    pub percent_of_trace: f64,
    /// Sequential siblings' share of their parent, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent_of_parent: Option<f64>,
    /// The spans' name, with its variable parts collapsed.
    pub normalized_span_name: String,
    /// Their parent's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_span_name: Option<String>,
    /// Their statement, with its literals collapsed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalized_db_statement: Option<String>,
    /// Their database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_system: Option<String>,
    /// The URL they call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_url: Option<String>,
    /// Some of the spans.
    pub implicated_spans: Vec<ImplicatedSpan>,
}

/// One span as the analysis reads it (`AnalyzableSpan`): times in milliseconds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnalyzableSpan {
    /// Its id.
    pub span_id: String,
    /// Its parent's id.
    pub parent_span_id: Option<String>,
    /// Its name.
    pub name: String,
    /// When it started.
    pub start_ms: Option<f64>,
    /// When it ended.
    pub end_ms: Option<f64>,
    /// How long it took.
    pub duration_ms: Option<f64>,
    /// Its attributes, as text.
    pub attributes: HashMap<String, String>,
}

#[derive(Debug, Clone)]
struct NormalizedSpan {
    span_id: String,
    parent_span_id: Option<String>,
    name: String,
    normalized_name: String,
    start_ms: Option<f64>,
    end_ms: Option<f64>,
    duration_ms: f64,
    attributes: HashMap<String, String>,
}

impl NormalizedSpan {
    fn attribute(&self, names: [&str; 2]) -> Option<&str> {
        names
            .iter()
            .find_map(|name| self.attributes.get(*name))
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }

    fn db_statement(&self) -> Option<&str> {
        self.attribute(["db.statement", "db.query.text"])
    }

    fn db_system(&self) -> Option<String> {
        self.attribute(["db.system", "db.system.name"])
            .map(ToString::to_string)
    }

    fn http_url(&self) -> Option<String> {
        self.attribute(["http.url", "url.full"])
            .map(ToString::to_string)
    }

    fn normalized_statement(&self) -> Option<String> {
        self.db_statement().map(normalize_db_statement)
    }
}

/// A span's name with its variable parts collapsed (`normalizeSpanName`): "GET /users/42" and
/// "GET /users/97" both read "GET /users/{n}". Ids collapse before digit runs eat them.
pub fn normalize_span_name(name: &str) -> String {
    let name = replace_all(&UUID, name.trim(), "{id}");
    let name = replace_all(&LONG_HEX, &name, "{id}");
    let name = replace_all(&DIGITS, &name, "{n}");
    replace_all(&SPACES, &name, " ")
}

/// A statement with its literals collapsed (`normalizeDbStatement`): strings and numbers read
/// `?`, a run of them one `?`, and positional placeholders as written.
pub fn normalize_db_statement(statement: &str) -> String {
    let statement = replace_all(&QUOTED, statement.trim(), "?");
    let statement = replace_all(&UUID, &statement, "?");
    let statement = replace_statement_numbers(&statement);
    let statement = replace_all(&PLACEHOLDERS, &statement, "?");
    replace_all(&SPACES, &statement, " ")
}

/// To a tenth (`Math.round(x * 10) / 10`).
fn tenth(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// Milliseconds, as JavaScript writes the tenth (`formatMs`).
fn format_ms(ms: f64) -> String {
    format!("{}ms", tenth(ms))
}

/// A share, in percent to a tenth (`formatPercent`).
fn format_percent(fraction: f64) -> String {
    format!("{}%", (fraction * 1000.0).round() / 10.0)
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

fn normalize_spans(spans: &[AnalyzableSpan]) -> Vec<NormalizedSpan> {
    spans
        .iter()
        .filter(|span| !span.span_id.is_empty() && !span.name.is_empty())
        .map(|span| {
            let start_ms = finite(span.start_ms);
            let end_ms = finite(span.end_ms);
            let duration_ms = finite(span.duration_ms)
                .or_else(|| start_ms.zip(end_ms).map(|(start, end)| end - start))
                .unwrap_or(0.0)
                .max(0.0);
            NormalizedSpan {
                span_id: span.span_id.clone(),
                parent_span_id: span
                    .parent_span_id
                    .clone()
                    .filter(|parent| !parent.is_empty()),
                name: span.name.clone(),
                normalized_name: normalize_span_name(&span.name),
                start_ms,
                end_ms,
                duration_ms,
                attributes: span.attributes.clone(),
            }
        })
        .collect()
}

/// The trace's duration (`computeTraceDurationMs`): the envelope of the spans' times, else the
/// longest span.
fn trace_duration_ms(spans: &[NormalizedSpan]) -> f64 {
    let mut envelope: Option<(f64, f64)> = None;
    for span in spans {
        if let (Some(start), Some(end)) = (span.start_ms, span.end_ms) {
            envelope = Some(match envelope {
                None => (start, end),
                Some((min_start, max_end)) => (min_start.min(start), max_end.max(end)),
            });
        }
    }
    if let Some((start, end)) = envelope.filter(|(start, end)| end > start) {
        return end - start;
    }
    spans
        .iter()
        .map(|span| span.duration_ms)
        .fold(0.0, f64::max)
}

fn implicated(spans: &[&NormalizedSpan]) -> Vec<ImplicatedSpan> {
    spans
        .iter()
        .take(MAX_IMPLICATED_SPANS_PER_FINDING)
        .map(|span| ImplicatedSpan {
            span_id: span.span_id.clone(),
            name: span.name.clone(),
            duration_ms: tenth(span.duration_ms),
        })
        .collect()
}

/// Same-operation sibling groups, in the order they first appear (`groupSiblings`): by
/// normalized name, and normalized statement when there is one.
fn group_siblings<'s>(siblings: &[&'s NormalizedSpan]) -> Vec<(String, Vec<&'s NormalizedSpan>)> {
    let mut groups: Vec<(String, Vec<&NormalizedSpan>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for span in siblings {
        let key = format!(
            "{}\u{0}{}",
            span.normalized_name,
            span.normalized_statement().unwrap_or_default()
        );
        match index.get(&key) {
            Some(at) => groups[*at].1.push(span),
            None => {
                index.insert(key.clone(), groups.len());
                groups.push((key, vec![span]));
            }
        }
    }
    groups
}

/// The tree: each parent's children, parents in the order their first child appears.
struct Tree<'s> {
    by_id: HashMap<&'s str, &'s NormalizedSpan>,
    children: Vec<(&'s str, Vec<&'s NormalizedSpan>)>,
    children_index: HashMap<&'s str, usize>,
}

impl<'s> Tree<'s> {
    fn of(spans: &'s [NormalizedSpan]) -> Self {
        let mut tree = Self {
            by_id: spans
                .iter()
                .map(|span| (span.span_id.as_str(), span))
                .collect(),
            children: Vec::new(),
            children_index: HashMap::new(),
        };
        for span in spans {
            let Some(parent) = span.parent_span_id.as_deref() else {
                continue;
            };
            match tree.children_index.get(parent) {
                Some(at) => tree.children[*at].1.push(span),
                None => {
                    tree.children_index.insert(parent, tree.children.len());
                    tree.children.push((parent, vec![span]));
                }
            }
        }
        tree
    }

    fn children_of(&self, span_id: &str) -> &[&'s NormalizedSpan] {
        match self.children_index.get(span_id) {
            Some(at) => self.children[*at].1.as_slice(),
            None => &[],
        }
    }
}

/// `analyzeTrace`: the three patterns of a trace's spans, biggest cost first; none for none.
pub fn analyze_trace(spans: &[AnalyzableSpan]) -> Vec<PerformanceFinding> {
    let normalized = normalize_spans(spans);
    if normalized.is_empty() {
        return Vec::new();
    }
    let trace_ms = trace_duration_ms(&normalized);
    if trace_ms <= 0.0 {
        return Vec::new();
    }
    let tree = Tree::of(&normalized);
    // A group that is an N+1 is not reported as sequential too: batching subsumes it.
    let mut n_plus_one_groups: HashSet<String> = HashSet::new();
    let mut findings = detect_n_plus_one(&tree, trace_ms, &mut n_plus_one_groups);
    findings.extend(detect_dominant_spans(&normalized, &tree, trace_ms));
    findings.extend(detect_sequential_siblings(
        &tree,
        trace_ms,
        &n_plus_one_groups,
    ));
    findings.sort_by(|a, b| {
        b.combined_duration_ms
            .total_cmp(&a.combined_duration_ms)
            .then_with(|| a.finding_type.as_str().cmp(b.finding_type.as_str()))
            .then_with(|| a.normalized_span_name.cmp(&b.normalized_span_name))
    });
    findings
}

fn detect_n_plus_one(
    tree: &Tree<'_>,
    trace_ms: f64,
    groups_reported: &mut HashSet<String>,
) -> Vec<PerformanceFinding> {
    let mut findings = Vec::new();
    for (parent_id, siblings) in &tree.children {
        let parent = tree.by_id.get(parent_id);
        for (key, group) in group_siblings(siblings) {
            let Some(sample) = group
                .first()
                .filter(|_| group.len() >= N_PLUS_ONE_MIN_SIBLINGS)
            else {
                continue;
            };
            let count = group.len();
            let combined: f64 = group.iter().map(|span| span.duration_ms).sum();
            let statement = sample.normalized_statement();
            let parent_label = parent.map_or_else(
                || format!("parent span {parent_id}"),
                |parent| format!("\"{}\"", parent.name),
            );
            let mut evidence = vec![
                format!(
                    "{count} sibling spans named \"{}\" execute under {parent_label} in this trace — the classic N+1 shape (one span per item instead of one batched operation).",
                    sample.normalized_name
                ),
                format!(
                    "Combined they take {} of the {} trace ({}); average {} per span.",
                    format_ms(combined),
                    format_ms(trace_ms),
                    format_percent(combined / trace_ms),
                    format_ms(combined / count as f64)
                ),
            ];
            if let Some(statement) = &statement {
                evidence.push(format!(
                    "All {count} spans run a near-identical statement (literals normalized to ?): {statement}"
                ));
            }
            groups_reported.insert(format!("{parent_id}\u{0}{key}"));
            findings.push(PerformanceFinding {
                finding_type: PerformanceFindingType::NPlusOneQuery,
                headline: format!(
                    "N+1: {count}× \"{}\"{}",
                    sample.normalized_name,
                    parent.map_or_else(String::new, |parent| format!(" under \"{}\"", parent.name))
                ),
                evidence: evidence.join("\n"),
                span_count: count as u64,
                combined_duration_ms: tenth(combined),
                trace_duration_ms: tenth(trace_ms),
                percent_of_trace: (combined / trace_ms * 1000.0).round() / 10.0,
                percent_of_parent: None,
                normalized_span_name: sample.normalized_name.clone(),
                parent_span_name: parent.map(|parent| parent.name.clone()),
                normalized_db_statement: statement,
                db_system: sample.db_system(),
                http_url: sample.http_url(),
                implicated_spans: implicated(&group),
            });
        }
    }
    findings
}

/// A span's own time (`computeSelfTimeMs`): its duration less what its children cover - the
/// union of their intervals within its own when every one has times, else their sum.
fn self_time_ms(span: &NormalizedSpan, children: &[&NormalizedSpan]) -> f64 {
    if children.is_empty() {
        return span.duration_ms;
    }
    let timed: Vec<(f64, f64)> = children
        .iter()
        .filter_map(|child| child.start_ms.zip(child.end_ms))
        .collect();
    if let (Some(start), Some(end), true) =
        (span.start_ms, span.end_ms, timed.len() == children.len())
    {
        let mut intervals: Vec<(f64, f64)> = timed
            .iter()
            .map(|(child_start, child_end)| (child_start.max(start), child_end.min(end)))
            .filter(|(from, to)| to > from)
            .collect();
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut covered = 0.0;
        let mut current: Option<(f64, f64)> = None;
        for (from, to) in intervals {
            current = match current {
                Some((current_start, current_end)) if from <= current_end => {
                    Some((current_start, current_end.max(to)))
                }
                Some((current_start, current_end)) => {
                    covered += current_end - current_start;
                    Some((from, to))
                }
                None => Some((from, to)),
            };
        }
        if let Some((current_start, current_end)) = current {
            covered += current_end - current_start;
        }
        return (span.duration_ms - covered).max(0.0);
    }
    let sum: f64 = children.iter().map(|child| child.duration_ms).sum();
    (span.duration_ms - sum).max(0.0)
}

fn detect_dominant_spans(
    spans: &[NormalizedSpan],
    tree: &Tree<'_>,
    trace_ms: f64,
) -> Vec<PerformanceFinding> {
    let mut findings = Vec::new();
    for span in spans {
        let self_ms = self_time_ms(span, tree.children_of(&span.span_id));
        let share = self_ms / trace_ms;
        if share < DOMINANT_SPAN_MIN_FRACTION {
            continue;
        }
        let statement = span.normalized_statement();
        let mut evidence = vec![format!(
            "The single span \"{}\" (spanId {}) spends {} in its own work — {} of the {} trace. One operation dominates this request's latency.",
            span.name,
            span.span_id,
            format_ms(self_ms),
            format_percent(share),
            format_ms(trace_ms)
        )];
        if let Some(statement) = &statement {
            evidence.push(format!(
                "The span's statement (literals normalized to ?): {statement}"
            ));
        }
        findings.push(PerformanceFinding {
            finding_type: PerformanceFindingType::DominantSpan,
            headline: format!(
                "Dominant span: \"{}\" is {} of the trace",
                span.name,
                format_percent(share)
            ),
            evidence: evidence.join("\n"),
            span_count: 1,
            combined_duration_ms: tenth(self_ms),
            trace_duration_ms: tenth(trace_ms),
            percent_of_trace: (share * 1000.0).round() / 10.0,
            percent_of_parent: None,
            normalized_span_name: span.normalized_name.clone(),
            parent_span_name: None,
            normalized_db_statement: statement,
            db_system: span.db_system(),
            http_url: span.http_url(),
            implicated_spans: implicated(&[span]),
        });
    }
    findings
}

fn detect_sequential_siblings(
    tree: &Tree<'_>,
    trace_ms: f64,
    n_plus_one_groups: &HashSet<String>,
) -> Vec<PerformanceFinding> {
    let mut findings = Vec::new();
    for (parent_id, siblings) in &tree.children {
        let Some(parent) = tree
            .by_id
            .get(parent_id)
            .filter(|parent| parent.duration_ms > 0.0)
        else {
            continue;
        };
        for (key, group) in group_siblings(siblings) {
            if group.len() < SEQUENTIAL_MIN_SIBLINGS
                || n_plus_one_groups.contains(&format!("{parent_id}\u{0}{key}"))
            {
                continue;
            }
            // One after another is seen only with times.
            let Some(mut ordered) = group
                .iter()
                .map(|span| span.start_ms.zip(span.end_ms).map(|times| (times, *span)))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            ordered.sort_by(|a, b| a.0 .0.total_cmp(&b.0 .0));
            let is_sequential = ordered.windows(2).all(|pair| pair[1].0 .0 >= pair[0].0 .1);
            if !is_sequential {
                continue;
            }
            let ordered: Vec<&NormalizedSpan> = ordered.into_iter().map(|(_, span)| span).collect();
            let combined: f64 = ordered.iter().map(|span| span.duration_ms).sum();
            let of_parent = combined / parent.duration_ms;
            if of_parent < SEQUENTIAL_MIN_FRACTION_OF_PARENT {
                continue;
            }
            let Some(sample) = ordered.first() else {
                continue;
            };
            let count = ordered.len();
            findings.push(PerformanceFinding {
                finding_type: PerformanceFindingType::SequentialSiblings,
                headline: format!(
                    "Sequential: {count}× \"{}\" run one-after-another under \"{}\"",
                    sample.normalized_name, parent.name
                ),
                evidence: [
                    format!(
                        "{count} sibling spans named \"{}\" under \"{}\" execute strictly sequentially — each starts only after the previous one ends, so none of the work overlaps.",
                        sample.normalized_name, parent.name
                    ),
                    format!(
                        "Combined they take {} of the parent's {} ({}). If these operations are independent, running them concurrently would remove most of that wall-clock time.",
                        format_ms(combined),
                        format_ms(parent.duration_ms),
                        format_percent(of_parent)
                    ),
                ]
                .join("\n"),
                span_count: count as u64,
                combined_duration_ms: tenth(combined),
                trace_duration_ms: tenth(trace_ms),
                percent_of_trace: (combined / trace_ms * 1000.0).round() / 10.0,
                percent_of_parent: Some((of_parent * 1000.0).round() / 10.0),
                normalized_span_name: sample.normalized_name.clone(),
                parent_span_name: Some(parent.name.clone()),
                normalized_db_statement: sample.normalized_statement(),
                db_system: sample.db_system(),
                http_url: sample.http_url(),
                implicated_spans: implicated(&ordered),
            });
        }
    }
    findings
}

/// `renderFindingsMarkdown`: the findings as the markdown a Runner's prompt and the pull
/// request quote, rendered once on the server.
pub fn render_findings_markdown(findings: &[PerformanceFinding]) -> String {
    findings
        .iter()
        .enumerate()
        .map(|(index, finding)| {
            let mut lines = vec![
                format!("### Finding {}: {}", index + 1, finding.headline),
                String::new(),
                finding.evidence.clone(),
            ];
            if let Some(statement) = &finding.normalized_db_statement {
                lines.push(String::new());
                lines.push(format!(
                    "Normalized statement{}:",
                    finding
                        .db_system
                        .as_ref()
                        .map_or_else(String::new, |system| format!(" ({system})"))
                ));
                lines.push("```sql".to_string());
                lines.push(statement.clone());
                lines.push("```".to_string());
            }
            if let Some(url) = &finding.http_url {
                lines.push(String::new());
                lines.push(format!("HTTP URL: `{url}`"));
            }
            if !finding.implicated_spans.is_empty() {
                lines.push(String::new());
                lines.push("Implicated spans (name — duration):".to_string());
                for span in &finding.implicated_spans {
                    lines.push(format!(
                        "- \"{}\" — {} (spanId {})",
                        span.name,
                        format_ms(span.duration_ms),
                        span.span_id
                    ));
                }
                let shown = finding.implicated_spans.len() as u64;
                if finding.span_count > shown {
                    lines.push(format!("- … and {} more", finding.span_count - shown));
                }
            }
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(id: &str, parent: Option<&str>, name: &str, start: f64, end: f64) -> AnalyzableSpan {
        AnalyzableSpan {
            span_id: id.to_string(),
            parent_span_id: parent.map(ToString::to_string),
            name: name.to_string(),
            start_ms: Some(start),
            end_ms: Some(end),
            duration_ms: Some(end - start),
            attributes: HashMap::new(),
        }
    }

    #[test]
    fn names_and_statements_collapse_their_variable_parts() {
        assert_eq!(normalize_span_name("GET /users/42"), "GET /users/{n}");
        assert_eq!(
            normalize_span_name("GET /orders/3f2b8c1d-1111-4222-8333-444455556666  x"),
            "GET /orders/{id} x"
        );
        assert_eq!(normalize_span_name("cache deadbeef01"), "cache {id}");
        assert_eq!(
            normalize_db_statement("SELECT * FROM users WHERE id = 42 AND name = 'ada'"),
            "SELECT * FROM users WHERE id = ? AND name = ?"
        );
        assert_eq!(
            normalize_db_statement("SELECT * FROM t WHERE id IN (1, 2, 3) AND x = $1"),
            "SELECT * FROM t WHERE id IN (?) AND x = $1"
        );
        assert_eq!(normalize_db_statement("SELECT $12, v2"), "SELECT $12, v?");
    }

    #[test]
    fn an_n_plus_one_is_found_with_its_evidence() {
        let mut spans = vec![span("root", None, "GET /orders", 0.0, 400.0)];
        for i in 0..6 {
            let start = 10.0 + f64::from(i) * 50.0;
            let mut child = span(
                &format!("q{i}"),
                Some("root"),
                &format!("SELECT user {i}"),
                start,
                start + 40.0,
            );
            child.attributes.insert(
                "db.statement".to_string(),
                format!("SELECT * FROM users WHERE id = {i}"),
            );
            child
                .attributes
                .insert("db.system".to_string(), "postgresql".to_string());
            spans.push(child);
        }
        let findings = analyze_trace(&spans);
        // Batching subsumes parallelizing: the same group is not reported as sequential.
        assert_eq!(findings.len(), 1, "{findings:?}");
        let finding = &findings[0];
        assert_eq!(finding.finding_type, PerformanceFindingType::NPlusOneQuery);
        assert_eq!(
            finding.headline,
            "N+1: 6× \"SELECT user {n}\" under \"GET /orders\""
        );
        assert_eq!(finding.combined_duration_ms, 240.0);
        assert_eq!(finding.percent_of_trace, 60.0);
        assert_eq!(
            finding.normalized_db_statement.as_deref(),
            Some("SELECT * FROM users WHERE id = ?")
        );
        assert!(finding
            .evidence
            .contains("Combined they take 240ms of the 400ms trace (60%); average 40ms per span."));
        let markdown = render_findings_markdown(&findings);
        assert!(markdown.starts_with("### Finding 1: N+1: 6×"), "{markdown}");
        assert!(markdown.contains(
            "Normalized statement (postgresql):\n```sql\nSELECT * FROM users WHERE id = ?\n```"
        ));
    }

    #[test]
    fn a_dominant_span_is_its_own_time_not_its_childrens() {
        let spans = vec![
            span("root", None, "GET /report", 0.0, 1000.0),
            span("slow", Some("root"), "render pdf", 50.0, 900.0),
        ];
        let findings = analyze_trace(&spans);
        // The root covers the whole trace but spends little of it itself.
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(
            findings[0].finding_type,
            PerformanceFindingType::DominantSpan
        );
        assert_eq!(findings[0].combined_duration_ms, 850.0);
        assert_eq!(
            findings[0].headline,
            "Dominant span: \"render pdf\" is 85% of the trace"
        );
    }

    #[test]
    fn siblings_one_after_another_are_sequential() {
        let spans = vec![
            span("root", None, "GET /dashboard", 0.0, 1000.0),
            span("a", Some("root"), "fetch widget", 0.0, 200.0),
            span("b", Some("root"), "fetch widget", 200.0, 400.0),
            span("c", Some("root"), "fetch widget", 400.0, 600.0),
        ];
        let findings = analyze_trace(&spans);
        let sequential: Vec<&PerformanceFinding> = findings
            .iter()
            .filter(|finding| finding.finding_type == PerformanceFindingType::SequentialSiblings)
            .collect();
        assert_eq!(sequential.len(), 1, "{findings:?}");
        assert_eq!(sequential[0].percent_of_parent, Some(60.0));
        assert_eq!(sequential[0].span_count, 3);
        // Overlapping siblings are not.
        let overlapping = vec![
            span("root", None, "GET /dashboard", 0.0, 1000.0),
            span("a", Some("root"), "fetch widget", 0.0, 300.0),
            span("b", Some("root"), "fetch widget", 200.0, 500.0),
            span("c", Some("root"), "fetch widget", 400.0, 700.0),
        ];
        assert!(analyze_trace(&overlapping)
            .iter()
            .all(|finding| finding.finding_type != PerformanceFindingType::SequentialSiblings));
        assert!(analyze_trace(&[]).is_empty());
    }

    #[test]
    fn a_finding_is_written_as_the_dashboard_reads_it() {
        let finding = PerformanceFinding {
            finding_type: PerformanceFindingType::DominantSpan,
            headline: "h".to_string(),
            evidence: "e".to_string(),
            span_count: 1,
            combined_duration_ms: 850.0,
            trace_duration_ms: 1000.0,
            percent_of_trace: 85.0,
            percent_of_parent: None,
            normalized_span_name: "render pdf".to_string(),
            parent_span_name: None,
            normalized_db_statement: None,
            db_system: None,
            http_url: None,
            implicated_spans: vec![ImplicatedSpan {
                span_id: "slow".to_string(),
                name: "render pdf".to_string(),
                duration_ms: 850.0,
            }],
        };
        assert_eq!(
            serde_json::to_value(&finding).ok(),
            Some(serde_json::json!({
                "findingType": "DominantSpan", "headline": "h", "evidence": "e", "spanCount": 1,
                "combinedDurationMs": 850.0, "traceDurationMs": 1000.0, "percentOfTrace": 85.0,
                "normalizedSpanName": "render pdf",
                "implicatedSpans": [{ "spanId": "slow", "name": "render pdf", "durationMs": 850.0 }],
            }))
        );
    }
}
