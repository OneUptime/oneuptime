//! Linear-Time Telemetry Pipelines, Drop Filters, Fail-Closed Scrub Rules,
//! Metric Pipeline Rules, LLM Pricing Catalog & GenAI Extractor, and
//! `ou-cache` + Pub/Sub Rule Caching (`pipelines.rs`).
//!
//! All regex evaluation uses `regex_automata::meta::Regex`, guaranteeing linear
//! `O(n)` runtime immune to catastrophic backtracking even on 16 MiB single-line
//! log payloads.

use crate::openstack_log_defaults::{
    OPENSTACK_DEFAULTS_NAME_PREFIX, OPENSTACK_DEFAULT_DROP_FILTERS,
};
use crate::otlp_codec::{
    compute_is_entry_span, format_ch_datetime, LogItemV3, MetricItemV3, ScrubRuleValueCountV1,
    SpanItemV3,
};
use crate::scrub_built_in_patterns::{does_key_name, utf16_ranges_to_bytes, BuiltInFinder};
use crate::scrub_json_keys::{hide_under_sensitive_keys, JsonKeysRule};
use async_trait::async_trait;
use chrono::{DateTime, Timelike, Utc};
use hmac::{Hmac, Mac};
use ou_cache::{CacheBackend, PubSubBackend};
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_data_classifier::detector::digits_only;
use ou_data_classifier::digit_readings::fold_digits;
use ou_data_classifier::digit_readings::has_digit_beyond_ascii;
use ou_data_classifier::field_name_hints::{hinted_data_type_ids, MAX_FIELD_PATH_LENGTH};
use ou_data_classifier::fullwidth_forms::{fold_fullwidth_forms, fold_fullwidth_letters};
use ou_data_classifier::fullwidth_forms::{
    holds_fullwidth_form_of_a_number, holds_fullwidth_letters_of_a_value,
};
use ou_data_classifier::js::JsString;
use ou_data_classifier::percent_decoded_text::PercentDecodedText;
use ou_data_classifier::plus_as_space_text::PlusAsSpaceText;
use ou_data_classifier::text_readings::{merge_ranges, ReadingNeeds, TextReadings};
use ou_data_classifier::text_scanner::{find_sensitive_values_with, TextScanOptions};
use ou_data_classifier::{classify_field, FieldValue, Scanner};
use ou_model_hooks::linear_pattern::{linear_regexp, JsRegExp};
use parking_lot::Mutex;
use regex_automata::meta::Regex;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::Sha256;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use thiserror::Error;

type HmacSha256 = Hmac<Sha256>;

/// Prefixes of OneUptime's own metric names: a metric that `RenameMetric`
/// rules rename into one is dropped, as Node's `OtelMetricsIngestService`
/// drops it (session replay budget, product analytics, Kubernetes cost,
/// VMware swap rate, telemetry ingestion budget and telemetry usage).
pub const RESERVED_METRIC_PREFIXES: &[&str] = &[
    SESSION_REPLAY_METRIC_PREFIX,
    "oneuptime.rum.product.",
    "oneuptime.kubernetes.cost.",
    "oneuptime.vmware.",
    "oneuptime.telemetry.budget.",
    "oneuptime.telemetry.usage.",
];

const SESSION_REPLAY_METRIC_PREFIX: &str = "oneuptime.rum.session.replay.";

/// Default redaction replacement string.
pub const SCRUB_REDACTED_TEXT: &str = "[REDACTED]";
/// Maximum stored length for `llmUserMessagePreview`.
pub const LLM_USER_MESSAGE_PREVIEW_LEN: usize = 300;
/// Key derivation label for scrub Hash tokens (`ScrubHashToken.ts`).
pub const SCRUB_HASH_DERIVATION_LABEL: &str = "oneuptime-telemetry-scrub-hash";
/// Pub/sub channel prefix for telemetry config invalidation.
pub const CONFIG_INVALIDATE_CHANNEL_PREFIX: &str = "telemetry:config:invalidate:";

/// Fail-closed error raised whenever a project's scrub rules cannot be loaded.
/// Callers MUST return HTTP `503` / gRPC `UNAVAILABLE` and NEVER persist unscrubbed data.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("scrub rules unreadable for project {project_id} ({signal}): {reason}")]
pub struct ScrubRulesUnreadableError {
    /// Owning project ID.
    pub project_id: String,
    /// Signal (`"logs"` or `"traces"`).
    pub signal: String,
    /// Underlying store failure reason.
    pub reason: String,
}

// ============================================================================
// 1. Linear-Time Filter Query Compiler & Evaluator
// ============================================================================

/// Compiled boolean filter AST: a query as Node's `TelemetryFilterQuery`
/// tokenizes and parses it and `LogFilterEvaluator` compiles it (`=`, `!=`,
/// `LIKE`, `IN`, `AND`, `OR`, `NOT`, `()`). A query Node cannot parse - one
/// using any other operator, say - never matches.
#[derive(Debug)]
pub enum CompiledFilter {
    /// Always matches (used for pipeline with empty filter query).
    AlwaysTrue,
    /// Never matches (used for drop filter with empty filter query!).
    AlwaysFalse,
    /// Leaf comparison expression.
    Comparison(FilterComparison),
    /// Logical AND.
    And(Box<CompiledFilter>, Box<CompiledFilter>),
    /// Logical OR.
    Or(Box<CompiledFilter>, Box<CompiledFilter>),
    /// Logical NOT.
    Not(Box<CompiledFilter>),
}

/// Leaf comparison predicate.
#[derive(Debug)]
pub struct FilterComparison {
    /// Field name (`body`, `severityText`, `name`, `attributes.foo`, or bare attribute key).
    pub field: String,
    /// Operator.
    pub op: FilterOp,
}

/// Filter comparison operator.
#[derive(Debug)]
pub enum FilterOp {
    /// Exact equality (`=`).
    Eq(String),
    /// Inequality (`!=`).
    Ne(String),
    /// `LIKE` whose pattern has no `%`: a substring, compared lowercased (an
    /// `_` in it is literal).
    LikeSubstring(String),
    /// `LIKE` whose pattern has a `%`: the whole value must match, `%` any run
    /// and `_` any one character, neither crossing a line break, case aside.
    /// The compiled pattern, and its text, which ClickHouse's `match` reads the
    /// same way when a drop filter's matches are counted.
    LikeRegex(Regex, String),
    /// Membership (`IN (...)`).
    In(HashSet<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilterOperator {
    Eq,
    Ne,
    Like,
    In,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Field(String),
    Operator(FilterOperator),
    Value(String),
    And,
    Or,
    Not,
    LParen,
    RParen,
}

/// JavaScript's `\s`: its white space and line terminators.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// JavaScript's `\w`, whose edges `\b` matches.
fn is_js_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The keyword Node's `/^(AND|OR|NOT|LIKE|IN|!=)\b/i` finds at the start of
/// `rest`, with its length. (Its `!=` gives the same token as the plain `!=`
/// check after it, so it is left to that.)
fn keyword_at(rest: &[char]) -> Option<(Tok, usize)> {
    [
        ("AND", Tok::And),
        ("OR", Tok::Or),
        ("NOT", Tok::Not),
        ("LIKE", Tok::Operator(FilterOperator::Like)),
        ("IN", Tok::Operator(FilterOperator::In)),
    ]
    .into_iter()
    .find(|(word, _)| {
        rest.len() >= word.len()
            && rest
                .iter()
                .zip(word.chars())
                .all(|(c, w)| c.eq_ignore_ascii_case(&w))
            && !rest.get(word.len()).copied().is_some_and(is_js_word)
    })
    .map(|(word, tok)| (tok, word.len()))
}

/// Tokens of `query` as Node's `tokenizeTelemetryFilterQuery` makes them: a
/// word right after an operator is a value and any other word a field; a
/// comma is part of a word. `None` for a `!` not followed by `=`, on which
/// Node's loop stops advancing and never returns; here the query is then
/// unparsable.
fn tokenize_filter(query: &str) -> Option<Vec<Tok>> {
    let chars: Vec<char> = query.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0usize;
    while let Some(&c) = chars.get(i) {
        if is_js_space(c) {
            i += 1;
        } else if c == '(' {
            toks.push(Tok::LParen);
            i += 1;
        } else if c == ')' {
            toks.push(Tok::RParen);
            i += 1;
        } else if let Some((tok, len)) = keyword_at(&chars[i..]) {
            toks.push(tok);
            i += len;
        } else if c == '!' && chars.get(i + 1) == Some(&'=') {
            toks.push(Tok::Operator(FilterOperator::Ne));
            i += 2;
        } else if c == '=' {
            toks.push(Tok::Operator(FilterOperator::Eq));
            i += 1;
        } else if c == '\'' || c == '"' {
            i += 1;
            let mut val = String::new();
            while let Some(&ch) = chars.get(i).filter(|&&ch| ch != c) {
                // A backslash takes the next character as it is, unless the
                // backslash ends the query.
                if ch == '\\' && i + 1 < chars.len() {
                    i += 1;
                    val.push(chars[i]);
                } else {
                    val.push(ch);
                }
                i += 1;
            }
            i += 1;
            toks.push(Tok::Value(val));
        } else {
            let start = i;
            while chars
                .get(i)
                .is_some_and(|&ch| !is_js_space(ch) && !matches!(ch, '(' | ')' | '=' | '!'))
            {
                i += 1;
            }
            if i == start {
                return None;
            }
            let word: String = chars[start..i].iter().collect();
            toks.push(if matches!(toks.last(), Some(Tok::Operator(_))) {
                Tok::Value(word)
            } else {
                Tok::Field(word)
            });
        }
    }
    Some(toks)
}

/// How deep a filter may nest in parentheses and `NOT`s.
const MAX_FILTER_DEPTH: usize = 128;

/// How many comparisons a filter may chain with `AND` and `OR`.
const MAX_FILTER_COMPARISONS: usize = 1_000;

/// Reads a filter one level at a time, as it is then evaluated and freed: one nested past
/// [`MAX_FILTER_DEPTH`] or chained past [`MAX_FILTER_COMPARISONS`] would exhaust the stack, which
/// ends the process. It is no filter, as where Node's parser throws.
struct FilterParser {
    toks: Vec<Tok>,
    pos: usize,
    depth: usize,
    comparisons: usize,
}

impl FilterParser {
    fn nested(
        &mut self,
        read: impl FnOnce(&mut Self) -> Option<CompiledFilter>,
    ) -> Option<CompiledFilter> {
        if self.depth >= MAX_FILTER_DEPTH {
            return None;
        }
        self.depth += 1;
        let filter = read(self);
        self.depth -= 1;
        filter
    }

    fn next_is(&self, tok: &Tok) -> bool {
        self.toks.get(self.pos) == Some(tok)
    }

    fn parse_or(&mut self) -> Option<CompiledFilter> {
        let mut left = self.parse_and()?;
        while self.next_is(&Tok::Or) {
            self.pos += 1;
            let right = self.parse_and()?;
            left = CompiledFilter::Or(Box::new(left), Box::new(right));
        }
        Some(left)
    }

    fn parse_and(&mut self) -> Option<CompiledFilter> {
        let mut left = self.parse_not()?;
        while self.next_is(&Tok::And) {
            self.pos += 1;
            let right = self.parse_not()?;
            left = CompiledFilter::And(Box::new(left), Box::new(right));
        }
        Some(left)
    }

    fn parse_not(&mut self) -> Option<CompiledFilter> {
        if self.next_is(&Tok::Not) {
            self.pos += 1;
            let inner = self.nested(Self::parse_not)?;
            return Some(CompiledFilter::Not(Box::new(inner)));
        }
        self.parse_primary()
    }

    /// A parenthesized expression (its `)` optional) or `field operator
    /// value`; `None` where Node's parser throws.
    fn parse_primary(&mut self) -> Option<CompiledFilter> {
        if self.next_is(&Tok::LParen) {
            self.pos += 1;
            let inner = self.nested(Self::parse_or)?;
            if self.next_is(&Tok::RParen) {
                self.pos += 1;
            }
            return Some(inner);
        }
        let (Some(Tok::Field(field)), Some(Tok::Operator(operator))) =
            (self.toks.get(self.pos), self.toks.get(self.pos + 1))
        else {
            return None;
        };
        let (field, operator) = (field.clone(), *operator);
        self.pos += 2;
        self.comparisons += 1;
        if self.comparisons > MAX_FILTER_COMPARISONS {
            return None;
        }
        let op = match operator {
            FilterOperator::In => FilterOp::In(self.parse_in_values()),
            FilterOperator::Eq => FilterOp::Eq(self.take_value()?),
            FilterOperator::Ne => FilterOp::Ne(self.take_value()?),
            FilterOperator::Like => like_op(self.take_value()?)?,
        };
        Some(CompiledFilter::Comparison(FilterComparison { field, op }))
    }

    fn take_value(&mut self) -> Option<String> {
        let Some(Tok::Value(value)) = self.toks.get(self.pos) else {
            return None;
        };
        self.pos += 1;
        Some(value.clone())
    }

    /// Node's `parseInValues`: an optional `(`, then every value token up to
    /// the next `)`, passing over any other token - a word holding a comma,
    /// or the `AND` of a list left unclosed.
    fn parse_in_values(&mut self) -> HashSet<String> {
        if self.next_is(&Tok::LParen) {
            self.pos += 1;
        }
        let mut values = HashSet::new();
        while let Some(tok) = self.toks.get(self.pos) {
            self.pos += 1;
            match tok {
                Tok::RParen => break,
                Tok::Value(value) => {
                    values.insert(value.clone());
                }
                _ => {}
            }
        }
        values
    }
}

/// JavaScript's `.` without the `s` flag: any character but a line break.
const JS_DOT: &str = r"[^\n\r\x{2028}\x{2029}]";

/// Node's `compileExpr` for `LIKE`: a pattern without `%` is a lowercased
/// substring; one with `%` an anchored, case-insensitive pattern in which `%`
/// is any run and `_` any one character (one UTF-16 unit in Node).
fn like_op(raw: String) -> Option<FilterOp> {
    if !raw.contains('%') {
        return Some(FilterOp::LikeSubstring(raw.to_lowercase()));
    }
    let mut pat = String::from("(?i)^");
    for ch in raw.chars() {
        match ch {
            '%' => {
                pat.push_str(JS_DOT);
                pat.push('*');
            }
            '_' => pat.push_str(JS_DOT),
            c => push_regex_escaped(&mut pat, c),
        }
    }
    pat.push('$');
    let regex = Regex::new(&pat).ok()?;
    Some(FilterOp::LikeRegex(regex, pat))
}

fn push_regex_escaped(out: &mut String, ch: char) {
    if matches!(
        ch,
        '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
    ) {
        out.push('\\');
    }
    out.push(ch);
}

/// Compiles a OneUptime telemetry filter query as Node's `compileFilter`
/// does. Set `empty_query_matches = false` for drop filters (so an empty
/// filter NEVER drops everything!).
pub fn compile_filter(query: &str, empty_query_matches: bool) -> CompiledFilter {
    let Some(toks) = tokenize_filter(query) else {
        return CompiledFilter::AlwaysFalse;
    };
    if toks.is_empty() {
        return if empty_query_matches {
            CompiledFilter::AlwaysTrue
        } else {
            CompiledFilter::AlwaysFalse
        };
    }
    let mut parser = FilterParser {
        toks,
        pos: 0,
        depth: 0,
        comparisons: 0,
    };
    parser.parse_or().unwrap_or(CompiledFilter::AlwaysFalse)
}

/// Field accessor abstraction shared across `LogItemV3` and `SpanItemV3`.
pub trait RowFieldLookup {
    /// Resolves `field` (`body`, `severityText`, `name`, `attributes.<k>`, or bare attribute key).
    fn get_field(&self, field: &str) -> String;
}

fn lookup_attr_with_resource_fallback(attrs: &BTreeMap<String, String>, key: &str) -> String {
    if let Some(v) = attrs.get(key) {
        return v.clone();
    }
    if let Some(v) = attrs.get(&format!("resource.{key}")) {
        return v.clone();
    }
    String::new()
}

impl RowFieldLookup for LogItemV3 {
    fn get_field(&self, field: &str) -> String {
        if let Some(attr_key) = field.strip_prefix("attributes.") {
            return lookup_attr_with_resource_fallback(&self.attributes, attr_key);
        }
        match field {
            "body" => self.body.clone().unwrap_or_default(),
            "severityText" => self.severity_text.clone(),
            "severityNumber" => self.severity_number.to_string(),
            "traceId" => self.trace_id.clone().unwrap_or_default(),
            "spanId" => self.span_id.clone().unwrap_or_default(),
            "sessionId" => self.session_id.clone(),
            other => lookup_attr_with_resource_fallback(&self.attributes, other),
        }
    }
}

impl RowFieldLookup for SpanItemV3 {
    fn get_field(&self, field: &str) -> String {
        if let Some(attr_key) = field.strip_prefix("attributes.") {
            return lookup_attr_with_resource_fallback(&self.attributes, attr_key);
        }
        match field {
            "name" => self.name.clone().unwrap_or_default(),
            "kind" => self.kind.clone().unwrap_or_default(),
            "statusCode" => self.status_code.map(|c| c.to_string()).unwrap_or_default(),
            "statusMessage" => self.status_message.clone().unwrap_or_default(),
            "traceId" => self.trace_id.clone(),
            "spanId" => self.span_id.clone(),
            "parentSpanId" => self.parent_span_id.clone().unwrap_or_default(),
            "durationUnixNano" => self.duration_unix_nano.to_string(),
            other => lookup_attr_with_resource_fallback(&self.attributes, other),
        }
    }
}

/// Evaluates a pre-compiled filter AST against a log or span row.
pub fn evaluate_filter<R: RowFieldLookup>(row: &R, filter: &CompiledFilter) -> bool {
    match filter {
        CompiledFilter::AlwaysTrue => true,
        CompiledFilter::AlwaysFalse => false,
        CompiledFilter::And(l, r) => evaluate_filter(row, l) && evaluate_filter(row, r),
        CompiledFilter::Or(l, r) => evaluate_filter(row, l) || evaluate_filter(row, r),
        CompiledFilter::Not(inner) => !evaluate_filter(row, inner),
        CompiledFilter::Comparison(cmp) => {
            let val = row.get_field(&cmp.field);
            match &cmp.op {
                FilterOp::Eq(target) => &val == target,
                FilterOp::Ne(target) => &val != target,
                FilterOp::LikeSubstring(sub) => val.to_lowercase().contains(sub.as_str()),
                FilterOp::LikeRegex(re, _) => re.is_match(&val),
                FilterOp::In(set) => set.contains(&val),
            }
        }
    }
}

// ============================================================================
// 2. Drop Filters (`LogDropFilterService` & `TraceDropFilterService`)
// ============================================================================

/// Drop filter action (`Drop` or `Sample`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DropFilterAction {
    /// Drop 100% of matching records.
    Drop,
    /// Keep `sample_percentage`% of matching records and drop the rest.
    Sample,
}

impl DropFilterAction {
    /// The action as Node names it (`LogDropFilterAction`): `drop` or `sample`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Drop => "drop",
            Self::Sample => "sample",
        }
    }
}

/// Configured log or trace drop filter rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropFilterRule {
    /// Filter rule ID.
    pub id: String,
    /// Human-readable filter name.
    pub name: String,
    /// Filter query string (empty matches NOTHING!).
    pub filter_query: String,
    /// Action (`Drop` or `Sample`).
    pub action: DropFilterAction,
    /// Percentage to KEEP (`1..=99`); `None` / `<=0` / `>=100` fails safe to keep-all.
    pub sample_percentage: Option<f64>,
    /// Evaluation order ascending.
    pub sort_order: i32,
}

/// Pre-compiled drop filter.
#[derive(Debug)]
pub struct CompiledDropFilter {
    /// Underlying filter rule.
    pub rule: DropFilterRule,
    /// Pre-compiled filter AST (`empty_query_matches: false`).
    pub compiled: CompiledFilter,
    /// True when this is one of OneUptime's default OpenStack drop filters in a
    /// project where Security Events reads logs (so security-prefilter lines are kept).
    pub keeps_security_events_lines: bool,
}

/// Returns `true` when `rule` matches one of OneUptime's default OpenStack drop filters
/// ([`crate::openstack_log_defaults::OPENSTACK_DEFAULT_DROP_FILTERS`]): its name and its query.
pub fn is_openstack_default_drop_filter(rule: &DropFilterRule) -> bool {
    let q = rule.filter_query.trim();
    rule.name.starts_with(OPENSTACK_DEFAULTS_NAME_PREFIX)
        && OPENSTACK_DEFAULT_DROP_FILTERS
            .iter()
            .any(|filter| filter.filter_query == q)
}

/// Fast security-log prefilter detector preserving security-relevant log lines
/// (SSH/sudo/audit/WAF/CloudTrail/K8s audit/OpenStack audit/SQLi/traversal)
/// against default OpenStack drop filters.
pub fn matches_security_log_prefilter(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "failed password",
        "accepted publickey",
        "authentication failure",
        "sudo:",
        "cef:0|",
        "leef:",
        "audit.k8s.io/v1",
        "cloudtrail",
        "cadf:",
        "keystone.auth",
        "union select",
        "../etc/passwd",
        "access denied",
        "unauthorized",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

/// Shared fail-safe sampling decision (`DropFilterSampling.ts`):
/// returns `true` when the record should be DROPPED.
/// Any `sample_percentage` that is `None`, non-finite, `<= 0.0`, or `>= 100.0`
/// resolves to keep-all (returns `false`).
pub fn should_drop_by_sampling(sample_percentage: Option<f64>, random_unit: f64) -> bool {
    let Some(pct) = sample_percentage else {
        return false;
    };
    if !pct.is_finite() || pct <= 0.0 || pct >= 100.0 {
        return false;
    }
    random_unit * 100.0 >= pct
}

/// Log drop filter evaluator.
#[derive(Debug, Default)]
pub struct LogDropFilterService;

impl LogDropFilterService {
    /// Compiles and sorts drop filters by `sort_order` ascending.
    pub fn compile(
        mut rules: Vec<DropFilterRule>,
        security_events_reads_logs: bool,
    ) -> Vec<CompiledDropFilter> {
        rules.sort_by_key(|r| r.sort_order);
        rules
            .into_iter()
            .map(|rule| {
                let keeps_security =
                    security_events_reads_logs && is_openstack_default_drop_filter(&rule);
                let compiled = compile_filter(&rule.filter_query, false);
                CompiledDropFilter {
                    rule,
                    compiled,
                    keeps_security_events_lines: keeps_security,
                }
            })
            .collect()
    }

    /// Returns `true` if `log` should be dropped, using an injectable `random_unit_fn` in `[0.0, 1.0)`.
    pub fn should_drop_log<F: FnMut() -> f64>(
        log: &LogItemV3,
        filters: &[CompiledDropFilter],
        mut random_unit_fn: F,
    ) -> bool {
        Self::dropping_filter_with(log, filters, &mut random_unit_fn).is_some()
    }

    /// The filter that drops `log`, if one does: what a drop is counted under, by project and
    /// filter (`recordDrop`).
    pub fn dropping_filter<'a, F: FnMut() -> f64>(
        log: &LogItemV3,
        filters: &'a [CompiledDropFilter],
        mut random_unit_fn: F,
    ) -> Option<&'a CompiledDropFilter> {
        Self::dropping_filter_with(log, filters, &mut random_unit_fn)
    }

    fn dropping_filter_with<'a>(
        log: &LogItemV3,
        filters: &'a [CompiledDropFilter],
        random_unit_fn: &mut dyn FnMut() -> f64,
    ) -> Option<&'a CompiledDropFilter> {
        for f in filters {
            if !evaluate_filter(log, &f.compiled) {
                continue;
            }
            if f.keeps_security_events_lines
                && matches_security_log_prefilter(log.body.as_deref().unwrap_or(""))
            {
                continue;
            }
            match f.rule.action {
                DropFilterAction::Drop => return Some(f),
                DropFilterAction::Sample => {
                    if should_drop_by_sampling(f.rule.sample_percentage, random_unit_fn()) {
                        return Some(f);
                    }
                }
            }
        }
        None
    }
}

/// Trace drop filter evaluator.
#[derive(Debug, Default)]
pub struct TraceDropFilterService;

impl TraceDropFilterService {
    /// Compiles and sorts trace drop filters by `sort_order` ascending.
    pub fn compile(mut rules: Vec<DropFilterRule>) -> Vec<CompiledDropFilter> {
        rules.sort_by_key(|r| r.sort_order);
        rules
            .into_iter()
            .map(|rule| {
                let compiled = compile_filter(&rule.filter_query, false);
                CompiledDropFilter {
                    rule,
                    compiled,
                    keeps_security_events_lines: false,
                }
            })
            .collect()
    }

    /// Returns `true` if `span` should be dropped.
    pub fn should_drop_span<F: FnMut() -> f64>(
        span: &SpanItemV3,
        filters: &[CompiledDropFilter],
        mut random_unit_fn: F,
    ) -> bool {
        Self::dropping_filter_with(span, filters, &mut random_unit_fn).is_some()
    }

    /// The filter that drops `span`, if one does: what a drop is counted under, by project and
    /// filter (`recordDrop`).
    pub fn dropping_filter<'a, F: FnMut() -> f64>(
        span: &SpanItemV3,
        filters: &'a [CompiledDropFilter],
        mut random_unit_fn: F,
    ) -> Option<&'a CompiledDropFilter> {
        Self::dropping_filter_with(span, filters, &mut random_unit_fn)
    }

    fn dropping_filter_with<'a>(
        span: &SpanItemV3,
        filters: &'a [CompiledDropFilter],
        random_unit_fn: &mut dyn FnMut() -> f64,
    ) -> Option<&'a CompiledDropFilter> {
        for f in filters {
            if !evaluate_filter(span, &f.compiled) {
                continue;
            }
            match f.rule.action {
                DropFilterAction::Drop => return Some(f),
                DropFilterAction::Sample => {
                    if should_drop_by_sampling(f.rule.sample_percentage, random_unit_fn()) {
                        return Some(f);
                    }
                }
            }
        }
        None
    }
}

// ============================================================================
// 3. Fail-Closed Scrubbing (`LogScrubRuleService` & `TraceScrubRuleService`)
// ============================================================================

/// All 10 scrub pattern types (`LogScrubPatternType` / `TraceScrubPatternType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScrubPatternType {
    /// Email addresses.
    Email,
    /// Credit card numbers (16-digit / Amex 15-digit).
    CreditCard,
    /// US Social Security numbers (`NNN-NN-NNNN`).
    Ssn,
    /// Phone numbers.
    PhoneNumber,
    /// IPv4 and IPv6 addresses.
    IpAddress,
    /// US/UK/CA postal codes.
    PostalCode,
    /// Geographic latitude/longitude coordinates.
    Coordinates,
    /// Attributes whose keys match the sensitive-key denylist.
    SensitiveKeys,
    /// Explicitly named attribute keys (`attribute_keys`).
    NamedKeys,
    /// User-authored linear-time custom regular expression.
    Custom,
}

/// Scrub replacement action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScrubActionType {
    /// Replace with `[REDACTED]`.
    Redact,
    /// Replace with type-specific masked hint (`***`).
    Mask,
    /// Replace with project-keyed HMAC token `[HASHED:<16-lower-hex>]`.
    Hash,
}

/// Which fields of a log or span a rule inspects: a log rule's body,
/// attributes or both (`LogScrubField`); a trace rule's name, attributes,
/// events or all (`TraceScrubField`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScrubFieldsTarget {
    /// A log's body and attributes; for a span, as [`Self::All`].
    #[default]
    Both,
    /// A log's body; for a span, as [`Self::Name`].
    Body,
    /// The attributes: a log's, or a span's own and its links'.
    Attributes,
    /// A span's name.
    Name,
    /// A span's events' attributes.
    Events,
    /// Every text a span stores: its name, its status message, its own, its
    /// links' and its events' attributes, and its events' names.
    All,
}

/// Configured log or trace scrub rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrubRule {
    /// Rule ID.
    pub id: String,
    /// Rule display name.
    pub name: String,
    /// Pattern type.
    pub pattern_type: ScrubPatternType,
    /// Custom regex pattern (for `ScrubPatternType::Custom`).
    pub custom_regex: Option<String>,
    /// Action (`Redact`, `Mask`, `Hash`).
    pub scrub_action: ScrubActionType,
    /// Target fields (`Both`, `Body`, `Attributes`).
    pub fields_to_scrub: ScrubFieldsTarget,
    /// Optional service ID scope (only scrubs records belonging to this service).
    pub service_id: Option<String>,
    /// Explicit attribute key names (required for `NamedKeys`; optional narrowing for pattern rules).
    pub attribute_keys: Vec<String>,
    /// Evaluation sort order ascending.
    pub sort_order: i32,
}

/// Fail-closed rule loader trait: returning `Err` aborts ingestion with HTTP `503`.
#[async_trait]
pub trait ScrubRuleStore: Send + Sync {
    /// Loads enabled log scrub rules for `project_id`.
    async fn load_log_scrub_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError>;

    /// Loads enabled trace scrub rules for `project_id`.
    async fn load_trace_scrub_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError>;
}

/// In-memory `ScrubRuleStore` supporting simulated store failures for fail-closed tests.
#[derive(Debug, Default)]
pub struct InMemoryScrubRuleStore {
    log_rules: parking_lot::Mutex<HashMap<String, Vec<ScrubRule>>>,
    trace_rules: parking_lot::Mutex<HashMap<String, Vec<ScrubRule>>>,
    fail_projects: parking_lot::Mutex<HashSet<String>>,
}

impl InMemoryScrubRuleStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets log scrub rules for `project_id`.
    pub fn set_log_rules(&self, project_id: impl Into<String>, rules: Vec<ScrubRule>) {
        self.log_rules.lock().insert(project_id.into(), rules);
    }

    /// Sets trace scrub rules for `project_id`.
    pub fn set_trace_rules(&self, project_id: impl Into<String>, rules: Vec<ScrubRule>) {
        self.trace_rules.lock().insert(project_id.into(), rules);
    }

    /// Simulates a database outage for `project_id` to verify fail-closed `503` behavior.
    pub fn set_unreadable(&self, project_id: impl Into<String>, unreadable: bool) {
        let id = project_id.into();
        if unreadable {
            self.fail_projects.lock().insert(id);
        } else {
            self.fail_projects.lock().remove(&id);
        }
    }
}

#[async_trait]
impl ScrubRuleStore for InMemoryScrubRuleStore {
    async fn load_log_scrub_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError> {
        if self.fail_projects.lock().contains(project_id) {
            return Err(ScrubRulesUnreadableError {
                project_id: project_id.to_string(),
                signal: "logs".to_string(),
                reason: "scrub rule store unreachable".to_string(),
            });
        }
        Ok(self
            .log_rules
            .lock()
            .get(project_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn load_trace_scrub_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError> {
        if self.fail_projects.lock().contains(project_id) {
            return Err(ScrubRulesUnreadableError {
                project_id: project_id.to_string(),
                signal: "traces".to_string(),
                reason: "scrub rule store unreachable".to_string(),
            });
        }
        Ok(self
            .trace_rules
            .lock()
            .get(project_id)
            .cloned()
            .unwrap_or_default())
    }
}

/// Sidecar records accumulated during scrubbing of a batch.
///
/// A Hash rule keeps nothing of what it hid. Node kept a hidden address or user beside its token
/// in Security Events' vaults (`SecurityAddressVaultV1`, `SecurityUserVaultV1`) only for its
/// scans to look tokens up, only when Security Events reads the project's logs or traces, and
/// never for a person erased on request (`SecurityAddressVaultWriter`,
/// `SecurityUserVaultWriter`). Nothing here looks a token up, so nothing is kept: a scan that
/// comes to read the vaults brings those writers, with their conditions.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScrubSidecars {
    /// Per-rule value change counts for `ScrubRuleValueCountV1`.
    pub value_counts: Vec<ScrubRuleValueCountV1>,
}

/// Pre-compiled scrub rule ready for linear-time execution.
#[derive(Debug)]
pub struct CompiledScrubRule {
    /// Original rule config.
    pub rule: ScrubRule,
    /// Linear-time `regex-automata` matcher: a custom pattern's, a Sensitive Attribute Keys
    /// rule's key denylist. `None` for `NamedKeys` and for the built-in patterns
    /// `scrub_built_in_patterns` finds.
    pub regex: Option<Regex>,
    /// The attributes the rule names: those a Named Attributes rule hides,
    /// or the only ones a pattern rule reads (none: it reads every one).
    pub keys: ScrubRuleKeyMatcher,
    /// A Custom Regex rule's pattern with a look-ahead or a look-behind, which the linear-time
    /// matcher has not and Node's `LinearRegExp` ran (see [`LookAroundScrubPattern`]).
    pub look_around: Option<LookAroundScrubPattern>,
    /// A Custom Regex rule whose pattern no matcher here runs: it hides every value it reads
    /// whole, rather than letting through what it was saved to hide.
    pub hides_whole_values: bool,
    /// A Phone Number or SSN rule read as it was before #11030: its own pattern's matches alone,
    /// without what Data Security finds ([`with_own_phone_and_ssn_patterns`]).
    pub own_pattern_only: bool,
}

/// A rule's keys, compiled once for every attribute a record holds
/// (`ScrubRuleKeyMatcher`): a key names an attribute exactly, or by a
/// dotted prefix (`user` names `user.email` and `user[].email`), compared as
/// [`compared_scrub_rule_key`] compares them.
#[derive(Debug, Clone, Default)]
pub struct ScrubRuleKeyMatcher {
    keys: Vec<String>,
    exact: HashSet<String>,
}

impl ScrubRuleKeyMatcher {
    /// The matcher of `keys`, as a rule saved them.
    pub fn new(keys: &[String]) -> Self {
        let keys: Vec<String> = keys
            .iter()
            .map(|key| compared_scrub_rule_key(key))
            .filter(|key| !key.is_empty())
            .collect();
        Self {
            exact: keys.iter().cloned().collect(),
            keys,
        }
    }

    /// Whether the rule names no attribute.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Whether the rule names the attribute `attribute_key`.
    pub fn matches(&self, attribute_key: &str) -> bool {
        if self.keys.is_empty() {
            return false;
        }
        let key = compared_scrub_rule_key(attribute_key);
        self.exact.contains(&key)
            || self.keys.iter().any(|named| {
                key.strip_prefix(named.as_str())
                    .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
            })
    }
}

/// A key as a rule compares it (`toComparedScrubRuleKey`): trimmed, its
/// numbered parts folded as Data Security names a place
/// (`gen_ai.prompt.3.content` is `gen_ai.prompt[].content`), in lower case.
pub fn compared_scrub_rule_key(key: &str) -> String {
    let mut folded = String::new();
    for part in trim_js(key).split('.') {
        if !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) {
            folded.push_str("[]");
        } else {
            if !folded.is_empty() {
                folded.push('.');
            }
            folded.push_str(part);
        }
    }
    folded.to_lowercase()
}

/// `String.prototype.trim`: the white space and line terminators JavaScript
/// trims, which are Rust's white space but the next-line control, and the
/// byte order mark.
pub fn trim_js(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// Whether JavaScript's `\s` and `trim()` take a character as white space:
/// Unicode's, but for U+0085, and U+FEFF.
pub fn is_js_whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// The pattern a rule's own regular expression holds: the key denylist of a Sensitive Attribute
/// Keys rule. The built-in patterns are found by `scrub_built_in_patterns`, with Data Security's
/// detectors.
struct BuiltInScrubRegexes {
    sensitive_keys: Option<Regex>,
}

fn compile_static_regex(pat: &str) -> Option<Regex> {
    Regex::new(pat).ok()
}

fn builtin_scrub_regexes() -> &'static BuiltInScrubRegexes {
    static RE: OnceLock<BuiltInScrubRegexes> = OnceLock::new();
    RE.get_or_init(|| BuiltInScrubRegexes {
        sensitive_keys: compile_static_regex(
            r"(?i)(password|passwd|pwd|secret|token|api[._-]?key|access[._-]?key|private[._-]?key|client[._-]?secret|authorization|auth[._-]?header|cookie|session[._-]?id|credit[._-]?card|card[._-]?number|ssn|csrf|xsrf)",
        ),
    })
}

/// Compiles a list of `ScrubRule`s into linear-time `CompiledScrubRule`s sorted by `sort_order`.
pub fn compile_scrub_rules(mut rules: Vec<ScrubRule>) -> Vec<CompiledScrubRule> {
    rules.sort_by_key(|r| r.sort_order);
    let builtins = builtin_scrub_regexes();
    let mut out = Vec::with_capacity(rules.len());
    for rule in rules {
        // A Sensitive Attribute Keys rule reads every key: it names none.
        let keys = match rule.pattern_type {
            ScrubPatternType::SensitiveKeys => ScrubRuleKeyMatcher::default(),
            _ => ScrubRuleKeyMatcher::new(&rule.attribute_keys),
        };

        let regex = match rule.pattern_type {
            ScrubPatternType::NamedKeys => {
                if !keys.is_empty() {
                    out.push(CompiledScrubRule {
                        rule,
                        regex: None,
                        keys,
                        look_around: None,
                        hides_whole_values: false,
                        own_pattern_only: false,
                    });
                }
                continue;
            }
            // Found by `scrub_built_in_patterns`, with Data Security's detectors.
            ScrubPatternType::Email
            | ScrubPatternType::CreditCard
            | ScrubPatternType::Ssn
            | ScrubPatternType::PhoneNumber
            | ScrubPatternType::PostalCode
            | ScrubPatternType::Coordinates
            | ScrubPatternType::IpAddress => None,
            ScrubPatternType::SensitiveKeys => builtins.sensitive_keys.clone(),
            ScrubPatternType::Custom => {
                // Compiled as stored, as Node's compileScrubRuleCustomRegex
                // compiles it: only an empty pattern is none.
                let pat = rule.custom_regex.as_deref().unwrap_or("");
                if pat.is_empty() {
                    continue;
                }
                // One that matches empty text still scrubs: the API refuses
                // to save it, but ingest scrubs with one saved before.
                match Regex::new(pat) {
                    Ok(re) => Some(re),
                    Err(_) => {
                        // A look-ahead or a look-behind, which Node's LinearRegExp ran and
                        // the linear-time matcher has not, runs on the bounded backtracking
                        // matcher. A pattern neither runs hides each value it reads whole.
                        let look_around =
                            compile_look_around_scrub_pattern(pat).map(LookAroundScrubPattern::new);
                        let hides_whole_values = look_around.is_none();
                        out.push(CompiledScrubRule {
                            rule,
                            regex: None,
                            keys,
                            look_around,
                            hides_whole_values,
                            own_pattern_only: false,
                        });
                        continue;
                    }
                }
            }
        };

        out.push(CompiledScrubRule {
            rule,
            regex,
            keys,
            look_around: None,
            hides_whole_values: false,
            own_pattern_only: false,
        });
    }
    out
}

/// The rules as they read before #11030 (Node's `withOwnPhoneAndSsnPatterns`): since #11030 a
/// Phone Number or SSN rule hides what Data Security finds - an international number, a Social
/// Security number set apart by dots, a number in another script's digits - beside its own
/// pattern's matches; before, each hid its own pattern's matches alone. An exception found in a
/// log before #10434 was grouped by what the rules then left of it, and it is still found by
/// that: these rules leave it as they did then. `None` when the rules hold no Phone Number or SSN
/// rule: they read as they did.
pub fn with_own_phone_and_ssn_patterns(
    rules: &[CompiledScrubRule],
) -> Option<Vec<CompiledScrubRule>> {
    let reads_own_pattern = |rule: &ScrubRule| {
        matches!(
            rule.pattern_type,
            ScrubPatternType::PhoneNumber | ScrubPatternType::Ssn
        )
    };
    if !rules
        .iter()
        .any(|compiled| reads_own_pattern(&compiled.rule))
    {
        return None;
    }
    let mut earlier =
        compile_scrub_rules(rules.iter().map(|compiled| compiled.rule.clone()).collect());
    for compiled in &mut earlier {
        compiled.own_pattern_only = reads_own_pattern(&compiled.rule);
    }
    Some(earlier)
}

/// How many steps one search of a look-around scrub pattern may backtrack: past it the value
/// is hidden whole, as Node hid a value its `LinearRegExp` could not finish reading
/// (`PatternWorkLimitError`: "a scrub rule scrubs the whole value").
pub const LOOK_AROUND_SCRUB_BACKTRACK_LIMIT: usize = 100_000;

/// How many searches of one compiled look-around pattern may run past their limit: after them
/// the pattern hides every value it reads whole without being run again, so one pattern takes
/// a batch's work no further (Node's `PatternWork` allowance for a batch).
pub const LOOK_AROUND_SCRUB_OVERRUNS_PER_BATCH: u32 = 8;

/// A Custom Regex rule's pattern with a look-ahead or a look-behind, compiled for one batch of
/// records: run by a backtracking matcher held to [`LOOK_AROUND_SCRUB_BACKTRACK_LIMIT`] steps a
/// search and [`LOOK_AROUND_SCRUB_OVERRUNS_PER_BATCH`] searches past it.
#[derive(Debug)]
pub struct LookAroundScrubPattern {
    regex: fancy_regex::Regex,
    overruns: AtomicU32,
}

impl LookAroundScrubPattern {
    /// The pattern, with none of its batch's work spent.
    pub fn new(regex: fancy_regex::Regex) -> Self {
        Self {
            regex,
            overruns: AtomicU32::new(0),
        }
    }

    /// Every match in `input`, as a global JavaScript pattern finds them (see
    /// [`js_global_matches`]), the text before each search read by its look-behinds. The whole
    /// value when a search cannot be finished within its limit, and once the batch's overruns
    /// are spent.
    fn ranges(&self, input: &str) -> Vec<(usize, usize)> {
        if self.overruns.load(Ordering::Relaxed) >= LOOK_AROUND_SCRUB_OVERRUNS_PER_BATCH {
            return whole_value_range(input);
        }
        let mut ranges = Vec::new();
        let mut from = 0usize;
        while from <= input.len() {
            match self.regex.find_from_pos(input, from) {
                Ok(Some(m)) => {
                    let (start, end) = (m.start(), m.end());
                    ranges.push((start, end));
                    from = if start == end {
                        match input[end..].chars().next() {
                            Some(c) => end + c.len_utf8(),
                            None => break,
                        }
                    } else {
                        end
                    };
                }
                Ok(None) => break,
                Err(_) => {
                    self.overruns.fetch_add(1, Ordering::Relaxed);
                    return whole_value_range(input);
                }
            }
        }
        ranges
    }
}

/// A Custom Regex pattern that the linear-time matcher cannot compile, compiled for the matcher
/// that runs look-aheads and look-behinds (JavaScript's `(?=`, `(?!`, `(?<=`, `(?<!`, as Node's
/// `LinearRegExp` ran them), held to [`LOOK_AROUND_SCRUB_BACKTRACK_LIMIT`] steps a search.
/// `None` for one that does not compile there either, and for one that refers back to what a
/// group matched (`\1`, `\k<name>`), which Node's matcher refused as well.
pub fn compile_look_around_scrub_pattern(pattern: &str) -> Option<fancy_regex::Regex> {
    if refers_back_to_a_group(pattern) {
        return None;
    }
    fancy_regex::RegexBuilder::new(pattern)
        .backtrack_limit(LOOK_AROUND_SCRUB_BACKTRACK_LIMIT)
        .build()
        .ok()
}

/// Whether a pattern refers back to what an earlier group matched (`\1` to `\9`, `\k<name>`)
/// outside a character class: Node's `LinearRegExp` refused such a pattern (`BackReference`).
pub fn refers_back_to_a_group(pattern: &str) -> bool {
    let mut chars = pattern.chars().peekable();
    let mut in_class = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('1'..='9') if !in_class => return true,
                Some('k') if !in_class && chars.peek() == Some(&'<') => return true,
                _ => {}
            },
            '[' if !in_class => in_class = true,
            ']' if in_class => in_class = false,
            _ => {}
        }
    }
    false
}

/// The whole of `input` as one range: none for an empty value.
fn whole_value_range(input: &str) -> Vec<(usize, usize)> {
    if input.is_empty() {
        Vec::new()
    } else {
        vec![(0, input.len())]
    }
}

/// Whether an address is written plainly - ASCII, no escape - and so reads as it is written
/// (`isPlainAsciiAddress`).
fn is_plain_ascii_address(address: &str) -> bool {
    !address.bytes().any(|byte| byte >= 0x80 || byte == b'%')
}

/// An address as one spelling for every way it is written (`ScrubIpAddress.canonicalize`), so the
/// same address always makes the same Hash token and the address vault keeps it once: an IPv4
/// address as it is, the IPv4 address an IPv4-mapped one stands for (`::ffff:203.0.113.7` and
/// `::ffff:cb00:7107` are `203.0.113.7`), any other IPv6 address in RFC 5952's form
/// (`2001:DB8:0:0:0:0:0:1` is `2001:db8::1`). One written in a percent-encoded URL is read with its
/// escapes read (`2001%3Adb8%3A%3A1` is `2001:db8::1`, #10467), and one typed in another script's
/// digits or wholly in fullwidth as the detectors read it (#11340). Text that is no address comes
/// back as it is.
pub fn canonicalize_ip(raw: &str) -> String {
    let read = if is_plain_ascii_address(raw) {
        raw.to_string()
    } else {
        let units = JsString::from(raw);
        JsString::from(fold_fullwidth_letters(&fold_digits(
            PercentDecodedText::readable_of(units.as_js()).units(),
        )))
        .to_string()
    };
    match trim_js(&read).parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Ok(IpAddr::V6(v6)) => v6
            .to_ipv4_mapped()
            .map_or_else(|| v6.to_string(), |mapped| mapped.to_string()),
        Err(_) => raw.to_string(),
    }
}

/// HMAC-SHA256 of `data` under `key`. HMAC takes a key of any length, so the
/// zero fallback is never taken.
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    HmacSha256::new_from_slice(key)
        .map(|mut mac| {
            mac.update(data);
            mac.finalize().into_bytes().into()
        })
        .unwrap_or([0u8; 32])
}

/// Computes project-keyed HMAC scrub hash token (`[HASHED:<16-lower-hex>]`, never all digits).
pub fn scrub_hash_token(secret: &str, project_id: &str, value: &str) -> String {
    let pid = project_id.trim().to_lowercase();
    if pid.is_empty() {
        return SCRUB_REDACTED_TEXT.to_string();
    }
    let project_key = hmac_sha256(
        secret.as_bytes(),
        format!("{SCRUB_HASH_DERIVATION_LABEL}:{pid}").as_bytes(),
    );
    let digest_hex = hex::encode(hmac_sha256(&project_key, value.as_bytes()));

    // The first 16-hex chunk holding a hex letter (a-f), so the token never
    // reads as a 16-digit card number; Node's fallback for a digest of
    // digits alone (never seen: a chance in ten trillion) is kept.
    let all_digits_fallback = format!("f{}", &digest_hex[1..16]);
    let hex_part = (0..digest_hex.len() / 16)
        .map(|chunk| &digest_hex[chunk * 16..chunk * 16 + 16])
        .find(|chunk| !chunk.bytes().all(|b| b.is_ascii_digit()))
        .map_or(all_digits_fallback, str::to_string);
    format!("[HASHED:{hex_part}]")
}

/// Whether a match is written plainly - ASCII, no escape, and for a number no "+" a URL's query
/// string writes a space as - and so reads as it is written (`isPlainAsciiMatch`).
fn is_plain_ascii_match(text: &str, disallows_plus: bool) -> bool {
    !text
        .bytes()
        .any(|byte| byte >= 0x80 || byte == b'%' || (disallows_plus && byte == b'+'))
}

/// A match as the value it reads as, for its Hash token and its mask (`ScrubAction.asItReads`),
/// so it makes the token and the mask the value written plainly makes: an email address in a
/// percent-encoded URL with its escapes read (`jane.doe%40acmecorp.io`, #10935) and one typed in
/// fullwidth in ASCII (#11385); a card, a phone number and a Social Security number in another
/// script's digits or typed wholly in fullwidth in ASCII digits and signs (#10960, #11030, #11115),
/// with another dash between its groups as a hyphen (#11385), and in a URL as its query string
/// reads it (`card=4539+1488+0343+6467` is `4539 1488 0343 6467`, #11199); a postal code so too, its
/// letters typed in fullwidth among them (#11502); a custom pattern's match with its escapes read,
/// in ASCII digits and letters (#11031, #11115). Anything else, and a value written plainly, as it
/// is.
pub fn scrub_match_as_it_reads(matched: &str, pattern_type: ScrubPatternType) -> String {
    let units = JsString::from(matched);
    let read = match pattern_type {
        ScrubPatternType::Email if !is_plain_ascii_match(matched, false) => {
            fold_fullwidth_letters(PercentDecodedText::readable_of(units.as_js()).units())
        }
        ScrubPatternType::CreditCard | ScrubPatternType::Ssn | ScrubPatternType::PhoneNumber
            if !is_plain_ascii_match(matched, true) =>
        {
            fold_fullwidth_forms(&fold_digits(
                PlusAsSpaceText::readable_of(units.as_js()).units(),
            ))
        }
        ScrubPatternType::PostalCode if !is_plain_ascii_match(matched, true) => {
            fold_fullwidth_letters(&fold_fullwidth_forms(&fold_digits(
                PlusAsSpaceText::readable_of(units.as_js()).units(),
            )))
        }
        ScrubPatternType::Custom if !is_plain_ascii_match(matched, false) => {
            fold_fullwidth_letters(&fold_digits(
                PercentDecodedText::readable_of(units.as_js()).units(),
            ))
        }
        _ => return matched.to_string(),
    };
    JsString::from(read).to_string()
}

/// What Mask leaves of an IPv6 address: its eight groups, and none of its digits.
const IPV6_ADDRESS_MASK: &str = "****:****:****:****:****:****:****:****";

/// What Mask leaves of an IPv4 address: its four parts, and none of its digits.
const IPV4_ADDRESS_MASK: &str = "***.***.***.***";

/// A value's first and last characters, whole, and at least three stars between them: three stars
/// for a value of two characters or fewer, which keeping both ends would keep whole
/// (`maskKeepingEnds`). The stars are as many as the UTF-16 code units between the ends.
fn mask_keeping_ends(value: &str) -> String {
    let (Some(first), Some(last)) = (value.chars().next(), value.chars().next_back()) else {
        return "***".to_string();
    };
    let length = value.encode_utf16().count();
    let ends = first.len_utf16() + last.len_utf16();
    if ends >= length {
        return "***".to_string();
    }
    format!("{first}{}{last}", "*".repeat((length - ends).max(3)))
}

/// The last four digits of a match as it reads, in ASCII whatever their script, and none of an
/// escape's (`digitsOnly`): none when it holds fewer.
fn last_four_digits(value: &str, pattern_type: ScrubPatternType) -> Option<String> {
    let read = scrub_match_as_it_reads(value, pattern_type);
    let digits = digits_only(JsString::from(read.as_str()).as_js()).to_string();
    (digits.len() >= 4).then(|| digits[digits.len() - 4..].to_string())
}

/// What Mask leaves of a match of a pattern type (`ScrubAction.mask`): an email's first character
/// and domain ending, a card's, phone number's or Social Security number's last four digits, an IP
/// address's shape and none of its digits, anything else its first and last characters - each of
/// the value as it reads ([`scrub_match_as_it_reads`]).
pub fn scrub_mask_value(value: &str, pattern_type: ScrubPatternType) -> String {
    match pattern_type {
        ScrubPatternType::Email => {
            let address = scrub_match_as_it_reads(value, pattern_type);
            let masked = address
                .find('@')
                .filter(|&at| at > 0)
                .and_then(|at| address.rfind('.').filter(|&dot| dot > at))
                .and_then(|dot| {
                    let first = address.chars().next()?;
                    Some(format!("{first}***@***{}", &address[dot..]))
                });
            masked.unwrap_or_else(|| "***@***.***".to_string())
        }
        ScrubPatternType::CreditCard => last_four_digits(value, pattern_type).map_or_else(
            || "****-****-****-****".to_string(),
            |last| format!("****-****-****-{last}"),
        ),
        ScrubPatternType::Ssn => last_four_digits(value, pattern_type).map_or_else(
            || "***-**-****".to_string(),
            |last| format!("***-**-{last}"),
        ),
        ScrubPatternType::PhoneNumber => last_four_digits(value, pattern_type).map_or_else(
            || "***-***-****".to_string(),
            |last| format!("***-***-{last}"),
        ),
        // Its shape and none of its digits: an IPv4 address's four parts, an IPv6 address's eight
        // groups; an IPv4-mapped address is an IPv4 address (`ScrubIpAddress.mask`).
        ScrubPatternType::IpAddress => {
            if (is_plain_ascii_address(value) && !value.contains(':'))
                || !canonicalize_ip(value).contains(':')
            {
                IPV4_ADDRESS_MASK.to_string()
            } else {
                IPV6_ADDRESS_MASK.to_string()
            }
        }
        ScrubPatternType::Custom | ScrubPatternType::PostalCode => {
            mask_keeping_ends(&scrub_match_as_it_reads(value, pattern_type))
        }
        _ => mask_keeping_ends(value),
    }
}

fn apply_scrub_action(matched: &str, rule: &ScrubRule, project_id: &str, secret: &str) -> String {
    match rule.scrub_action {
        ScrubActionType::Redact => SCRUB_REDACTED_TEXT.to_string(),
        ScrubActionType::Mask => scrub_mask_value(matched, rule.pattern_type),
        ScrubActionType::Hash => {
            if rule.pattern_type == ScrubPatternType::IpAddress {
                scrub_hash_token(secret, project_id, &canonicalize_ip(matched))
            } else {
                scrub_hash_token(
                    secret,
                    project_id,
                    &scrub_match_as_it_reads(matched, rule.pattern_type),
                )
            }
        }
    }
}

/// Every match of `re` in `input` as a global JavaScript pattern finds them
/// (`String.prototype.replace`, Node's `LinearRegExp`): left to right, none
/// overlapping, an empty match kept even right after another match, and
/// the next search after an empty match one character on. (Node moves one
/// UTF-16 unit on, which can put a match between a surrogate pair's halves;
/// text here holds whole characters only.)
fn js_global_matches<'a>(
    re: &'a Regex,
    input: &'a str,
) -> impl Iterator<Item = regex_automata::Match> + 'a {
    let mut from = Some(0usize);
    std::iter::from_fn(move || {
        let m = re.search(&regex_automata::Input::new(input).range(from?..))?;
        from = if m.is_empty() {
            input[m.end()..]
                .chars()
                .next()
                .map(|c| m.end() + c.len_utf8())
        } else {
            Some(m.end())
        };
        Some(m)
    })
}

/// The finder of a built-in pattern type, built on Data Security's detectors
/// (`compileBuiltInScrubPattern`): Email Address, Credit Card, Phone Number, SSN, Postal Code,
/// Coordinates and IP Address. None for a custom pattern and a rule of keys.
pub fn built_in_finder(pattern_type: ScrubPatternType) -> Option<BuiltInFinder> {
    match pattern_type {
        ScrubPatternType::Email => Some(BuiltInFinder::Email),
        ScrubPatternType::CreditCard => Some(BuiltInFinder::CreditCard),
        ScrubPatternType::PhoneNumber => Some(BuiltInFinder::PhoneNumber),
        ScrubPatternType::Ssn => Some(BuiltInFinder::Ssn),
        ScrubPatternType::PostalCode => Some(BuiltInFinder::PostalCode),
        ScrubPatternType::Coordinates => Some(BuiltInFinder::Coordinates),
        ScrubPatternType::IpAddress => Some(BuiltInFinder::IpAddress),
        ScrubPatternType::SensitiveKeys
        | ScrubPatternType::NamedKeys
        | ScrubPatternType::Custom => None,
    }
}

/// Where a rule that reads values finds what it hides in `input`, as byte ranges, left to right:
/// a built-in pattern's matches and what Data Security's detectors find of its type
/// (`scrub_built_in_patterns`) - an IP Address rule's public and documentation addresses among
/// them - and a custom pattern's matches.
fn scrub_ranges(input: &str, compiled: &CompiledScrubRule) -> Vec<(usize, usize)> {
    if let Some(finder) = built_in_finder(compiled.rule.pattern_type) {
        if compiled.own_pattern_only {
            return finder.find_own_pattern(input).unwrap_or_default();
        }
        return finder.find(input, false);
    }
    if compiled.hides_whole_values {
        return whole_value_range(input);
    }
    if compiled.rule.pattern_type == ScrubPatternType::Custom {
        return custom_ranges(input, compiled);
    }
    match compiled.look_around.as_ref() {
        Some(pattern) => pattern.ranges(input),
        None => compiled
            .regex
            .iter()
            .flat_map(|re| js_global_matches(re, input))
            .map(|m| (m.start(), m.end()))
            .collect(),
    }
}

/// What a custom rule's pattern finds in a text as it is written: its look-around matcher's
/// matches, or its linear-time one's.
fn custom_matches_in(compiled: &CompiledScrubRule, text: &str) -> Vec<(usize, usize)> {
    match (compiled.look_around.as_ref(), compiled.regex.as_ref()) {
        (Some(pattern), _) => pattern.ranges(text),
        (None, Some(re)) => js_global_matches(re, text)
            .map(|m| (m.start(), m.end()))
            .collect(),
        (None, None) => Vec::new(),
    }
}

/// Whether a text may read otherwise than as written, in a way a custom pattern reads it
/// (`mayReadOtherwise`): an escape, a "+", a digit beyond ASCII, a number's fullwidth sign or
/// separator or another dash between two digits, or some of a value typed in fullwidth letters.
/// Nearly no text does, and is read as written alone.
fn may_read_otherwise(text: &str) -> bool {
    if text.as_bytes().contains(&b'%') || text.as_bytes().contains(&b'+') {
        return true;
    }
    if !text.chars().any(|character| u32::from(character) >= 0x0660) {
        return false;
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    has_digit_beyond_ascii(&units)
        || holds_fullwidth_form_of_a_number(&units)
        || holds_fullwidth_letters_of_a_value(&units)
}

/// Byte ranges of `text` as ranges of its UTF-16 code units.
fn byte_ranges_to_utf16(text: &str, ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let unit_at = |byte: usize| text.get(..byte).map(|before| before.encode_utf16().count());
    ranges
        .iter()
        .filter_map(|&(start, end)| Some((unit_at(start)?, unit_at(end)?)))
        .collect()
}

/// Where a custom pattern finds its matches in `input`, as byte ranges, left to right
/// (`ReadingsScrubRegExp.matchRanges`, #11031, #11033, #11199, #11115, #11385): as written, and in
/// every reading Data Security's detectors read a value in - with its percent-escapes read, as a
/// URL's query string reads it, with every script's digits read by their values, with its
/// fullwidth forms and letters read - each match placed on the characters the text writes it with,
/// escapes and "+"s and fullwidth forms and all; what two readings share is one match. A text that
/// reads only as written is read as before, an empty match kept; in another reading a match of no
/// text hides nothing.
fn custom_ranges(input: &str, compiled: &CompiledScrubRule) -> Vec<(usize, usize)> {
    if !may_read_otherwise(input) {
        return custom_matches_in(compiled, input);
    }
    let units = JsString::from(input);
    let readings = TextReadings::new(units.as_js());
    let every = readings.readings_for(ReadingNeeds::EVERY);
    if every.len() <= 1 {
        return custom_matches_in(compiled, input);
    }
    let mut found = Vec::new();
    for reading in every {
        let text = reading.text().to_string();
        let matches: Vec<(usize, usize)> = custom_matches_in(compiled, &text)
            .into_iter()
            .filter(|(start, end)| end > start)
            .collect();
        for (start, end) in byte_ranges_to_utf16(&text, &matches) {
            found.push((reading.to_written(start), reading.to_written(end)));
        }
    }
    utf16_ranges_to_bytes(input, &merge_ranges(found))
}

/// Whether a custom pattern, as written, finds the whole of a text as one match.
fn custom_matches_whole(compiled: &CompiledScrubRule, text: &str) -> bool {
    custom_matches_in(compiled, text)
        .iter()
        .any(|&(start, end)| start == 0 && end == text.len())
}

/// A custom pattern's match as the reading it was found in reads it, for Mask and Hash
/// (`ReadingsScrubRegExp.readMatch`, #11199): as written - Mask and Hash read its escapes and
/// every script's digits, as they always have - unless the pattern finds it whole only with its
/// "+"s read as the spaces a query string writes them for: then as it reads so, `DE44+5001+0517`
/// as `DE44 5001 0517`, so its mask is the value's and its token the one the value written
/// plainly has. A "+" the pattern matches as written - a base64 key's, `jane+news@example.com`'s -
/// is the value's own, and stays.
fn custom_read_match(compiled: &CompiledScrubRule, matched: &str) -> String {
    let units = JsString::from(matched);
    let decoded = PercentDecodedText::readable_of(units.as_js()).to_string();
    if !decoded.contains('+') {
        return matched.to_string();
    }
    let folded = |text: &str| JsString::from(fold_digits(JsString::from(text).units())).to_string();
    let forms = |text: &str| {
        JsString::from(fold_fullwidth_forms(&fold_digits(
            JsString::from(text).units(),
        )))
        .to_string()
    };
    let as_written = [
        matched.to_string(),
        decoded.clone(),
        folded(matched),
        folded(&decoded),
        forms(matched),
        forms(&decoded),
    ];
    if as_written
        .iter()
        .any(|reading| custom_matches_whole(compiled, reading))
    {
        return matched.to_string();
    }
    let spaced = PlusAsSpaceText::readable_of(units.as_js()).to_string();
    if spaced == decoded {
        return matched.to_string();
    }
    if [spaced.clone(), folded(&spaced), forms(&spaced)]
        .iter()
        .any(|reading| custom_matches_whole(compiled, reading))
    {
        return spaced;
    }
    matched.to_string()
}

/// What a rule leaves in place of a match it found: its action on the match as the match reads - a
/// custom pattern's as the reading it was found in reads it ([`custom_read_match`]).
fn apply_rule_action(
    matched: &str,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
) -> String {
    let reads_as = matches!(
        compiled.rule.scrub_action,
        ScrubActionType::Mask | ScrubActionType::Hash
    ) && compiled.rule.pattern_type == ScrubPatternType::Custom;
    if reads_as {
        apply_scrub_action(
            &custom_read_match(compiled, matched),
            &compiled.rule,
            project_id,
            secret,
        )
    } else {
        apply_scrub_action(matched, &compiled.rule, project_id, secret)
    }
}

/// Whether a rule finds what it hides in `text`, as ingest finds it when it scrubs a value
/// (`ScrubRegExp.matchRanges` holds a match): an IP Address rule a public or documentation
/// address, a built-in pattern its own pattern's matches and what Data Security's detectors find
/// of its type, a Custom rule a match of its pattern. False for a rule that reads keys rather than
/// values (Sensitive Attribute Keys, Named Attributes): what it hides is told by the key.
pub fn does_scrub_rule_find(compiled: &CompiledScrubRule, text: &str) -> bool {
    does_scrub_rule_find_under_key(compiled, None, text)
}

/// Whether a rule finds what it hides in `text` held under `key`, as ingest reads an attribute's
/// value there (`scrubRegExpUnderKey`, #11383): a Phone Number rule a national number alone under
/// `user.phone`, an SSN rule nine digits under `customer.ssn`, a Postal Code rule a ZIP code under
/// `address.zip`, and in a list or a map what its own words name (#11500). No key, or a key that
/// names nothing, reads a text as [`does_scrub_rule_find`].
pub fn does_scrub_rule_find_under_key(
    compiled: &CompiledScrubRule,
    key: Option<&str>,
    text: &str,
) -> bool {
    !matches!(
        compiled.rule.pattern_type,
        ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
    ) && !found_under_key(text, key, HeldValue::Text, compiled)
        .ranges
        .is_empty()
}

/// What a value a rule reads under a key is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldValue {
    /// A text: an attribute's value as the table stores it, a list's or a map's JSON text among
    /// them.
    Text,
    /// A number sent as one, as an event's or a link's attributes keep it.
    Number,
    /// A list or a map sent as one, as an event's or a link's attributes keep it, read as its JSON
    /// text: every rule reads its texts one by one, and never a key.
    Nested,
}

/// What a text, a key or a number of a list or a map stored as its JSON text is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum JsonTextPartKind {
    /// A text of the value, and the escapes written in it.
    Text(Vec<(usize, usize)>),
    /// A map's key, which a rule never changes.
    Key,
    /// A number, as JSON writes it (#11500).
    Number,
}

/// A text, a key or a number of a list or a map stored as its JSON text, and where it is written:
/// `[start, end)` of the JSON text, between a text's quotes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct JsonTextPart {
    start: usize,
    end: usize,
    kind: JsonTextPartKind,
}

/// The texts, keys and numbers of `text`, left to right, when it is the JSON text of a list or a
/// map - as ingest stores an attribute's list, or a map it does not spread into keys of its own
/// (`readStoredText`) - and none for any other text.
fn json_text_parts(text: &str) -> Option<Vec<JsonTextPart>> {
    let trimmed = text.trim_start();
    if !(trimmed.starts_with('[') || trimmed.starts_with('{'))
        || !serde_json::from_str::<serde_json::Value>(text)
            .is_ok_and(|value| value.is_array() || value.is_object())
    {
        return None;
    }
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut index = 0usize;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'"' {
            let start = index + 1;
            let mut escapes = Vec::new();
            index = start;
            while let Some(&byte) = bytes.get(index) {
                match byte {
                    b'"' => break,
                    b'\\' => {
                        let length = if bytes.get(index + 1) == Some(&b'u') {
                            6
                        } else {
                            2
                        };
                        escapes.push((index, index + length));
                        index += length;
                    }
                    _ => index += 1,
                }
            }
            let end = index;
            index += 1;
            // A key is followed by its colon.
            let is_key = bytes
                .get(index..)
                .unwrap_or_default()
                .iter()
                .find(|byte| !byte.is_ascii_whitespace())
                == Some(&b':');
            let kind = if is_key {
                JsonTextPartKind::Key
            } else {
                JsonTextPartKind::Text(escapes)
            };
            parts.push(JsonTextPart { start, end, kind });
        } else if byte == b'-' || byte.is_ascii_digit() {
            let start = index;
            while bytes.get(index).is_some_and(|byte| {
                byte.is_ascii_digit() || matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E')
            }) {
                index += 1;
            }
            parts.push(JsonTextPart {
                start,
                end: index,
                kind: JsonTextPartKind::Number,
            });
        } else {
            index += 1;
        }
    }
    Some(parts)
}

/// The parts of `ranges` - left to right, none overlapping - inside `[start, end)`.
fn ranges_inside(
    ranges: &[(usize, usize)],
    start: usize,
    end: usize,
) -> impl Iterator<Item = (usize, usize)> + '_ {
    let first = ranges.partition_point(|&(_, range_end)| range_end <= start);
    ranges
        .get(first..)
        .unwrap_or_default()
        .iter()
        .take_while(move |&&(range_start, _)| range_start < end)
        .map(move |&(range_start, range_end)| (range_start.max(start), range_end.min(end)))
        .filter(|(range_start, range_end)| range_start < range_end)
}

/// What a rule hides in a value held under a key.
#[derive(Debug, Default)]
struct FoundUnderKey {
    /// Byte ranges, left to right, none overlapping.
    ranges: Vec<(usize, usize)>,
    /// The numbers of a list or a map stored as its JSON text that a range is on (#11500).
    numbers: Vec<(usize, usize)>,
}

/// What a rule hides in a value held under `key` (`scrubRegExpUnderKey`, `readsUnderKey`, #11383,
/// #11500, #11502). A rule whose type Data Security also finds by a field's name or a word beside
/// a value - Credit Card, Phone Number, SSN, Postal Code, Coordinates - reads a value as Data
/// Security reads it:
///
/// - a text under a key whose name names the type is read with the name for the word every
///   candidate needs, and whole by the type's shape: a national number alone under `user.phone`,
///   nine digits under `customer.ssn`, `020 1234 5678` under `phone_number`; under any other key, or
///   none, a text is read alone;
/// - a list or a map stored as its JSON text is read as that text too, with its own words - a map's
///   key is a word right beside its value, `[{"system":"phone","value":"02012345678"}]` - and with
///   the key's name when it names the type. What the type's detectors find there is placed on the
///   texts and the numbers that hold it, never on a key or on what JSON writes around them
///   (`placeRangesOnStrings`, `placeRangesOnNumbers`), and each text is read alone as well;
/// - a number sent as one is read as its text under a key that names the type, and under any other
///   key only where the type's detectors find a value in its digits alone, a card number's
///   (`readsNumberAlone`, #11565): a timestamp, a count or an id stays the number it is.
///
/// Every other rule reads a text alone, the texts of a list or a map sent as one one by one, and
/// no number.
fn found_under_key(
    input: &str,
    key: Option<&str>,
    held: HeldValue,
    compiled: &CompiledScrubRule,
) -> FoundUnderKey {
    found_under_keys(input, key.as_slice(), held, compiled)
}

/// [`found_under_key`], for a value held under every one of `keys` at once
/// (`scrubRegExpUnderKeys`): the rule reads it as any of them names its type.
fn found_under_keys(
    input: &str,
    keys: &[&str],
    held: HeldValue,
    compiled: &CompiledScrubRule,
) -> FoundUnderKey {
    // A rule read as before #11030 reads its own pattern alone, wherever the value is held.
    let finder = built_in_finder(compiled.rule.pattern_type)
        .filter(|finder| finder.reads_under_key() && !compiled.own_pattern_only);
    let is_custom = compiled.rule.pattern_type == ScrubPatternType::Custom;
    let hinted = finder.is_some_and(|finder| {
        keys.iter()
            .any(|key| does_key_name(key, finder.data_type_id()))
    });
    // A text alone, as the rule reads one held anywhere.
    let read_alone = |text: &str| match finder {
        Some(finder) => finder.find(text, false),
        None => scrub_ranges(text, compiled),
    };
    match (held, finder) {
        // A custom pattern reads a number under an attribute it names as its text
        // (`readsNumbersOfNamed`); no other rule without a finder reads a number.
        (HeldValue::Number, None) => {
            return FoundUnderKey {
                ranges: if is_custom {
                    scrub_ranges(input, compiled)
                } else {
                    Vec::new()
                },
                numbers: Vec::new(),
            };
        }
        (HeldValue::Number, Some(finder)) => {
            return FoundUnderKey {
                ranges: if hinted {
                    finder.find(input, true)
                } else {
                    finder.find_by_detectors(input, false)
                },
                numbers: Vec::new(),
            };
        }
        (HeldValue::Text, None) if !is_custom => {
            return FoundUnderKey {
                ranges: scrub_ranges(input, compiled),
                numbers: Vec::new(),
            };
        }
        (HeldValue::Text | HeldValue::Nested, _) => {}
    }
    let Some(parts) = json_text_parts(input) else {
        return FoundUnderKey {
            ranges: match finder {
                Some(finder) => finder.find(input, hinted),
                None => scrub_ranges(input, compiled),
            },
            numbers: Vec::new(),
        };
    };
    // What the type's detectors find in the whole JSON text, by its own words and the key's name.
    // A custom pattern's matches in the whole JSON text, which Data Security reads, placed on the
    // texts and numbers that hold them as the type's detectors' are (`underKey`, #11502).
    let found = match finder {
        Some(finder) => finder.find_by_detectors(input, hinted),
        None if is_custom => scrub_ranges(input, compiled),
        None => Vec::new(),
    };
    let mut placed = FoundUnderKey::default();
    for part in parts {
        match part.kind {
            JsonTextPartKind::Key => {}
            JsonTextPartKind::Number => {
                let before = placed.ranges.len();
                placed
                    .ranges
                    .extend(ranges_inside(&found, part.start, part.end));
                if placed.ranges.len() > before {
                    placed.numbers.push((part.start, part.end));
                }
            }
            JsonTextPartKind::Text(escapes) => {
                // The text read alone, and what the detectors found on it in the whole value.
                let mut ranges: Vec<(usize, usize)> = read_alone(&input[part.start..part.end])
                    .into_iter()
                    .map(|(start, end)| (part.start + start, part.start + end))
                    .collect();
                ranges.extend(ranges_inside(&found, part.start, part.end));
                // A range that starts or ends inside an escape is left out: no escape is cut.
                let cuts_an_escape =
                    |at: usize| escapes.iter().any(|&(start, end)| start < at && at < end);
                placed.ranges.extend(
                    merge_ranges(ranges)
                        .into_iter()
                        .filter(|&(start, end)| !cuts_an_escape(start) && !cuts_an_escape(end)),
                );
            }
        }
    }
    placed
}

/// `input`, a value held under `key` - a text, or a number's text (`held`) - with what `compiled`
/// hides in it replaced, and how many pieces it replaced: as [`scrub_string_with_rule`], read under
/// its key ([`found_under_key`]). A
/// number of a list or a map stored as its JSON text that the rule hides anything in is written as
/// a text - the number with what the rule hides replaced, the rule's text where it hides it all -
/// as Node wrote one (#11500), so the JSON stays JSON.
#[allow(clippy::too_many_arguments)]
fn scrub_value_under_key(
    input: &str,
    key: Option<&str>,
    held: HeldValue,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
) -> (String, u64) {
    scrub_value_under_keys(input, key.as_slice(), held, compiled, project_id, secret)
}

/// [`scrub_value_under_key`], for a value held under every one of `keys` at once.
fn scrub_value_under_keys(
    input: &str,
    keys: &[&str],
    held: HeldValue,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
) -> (String, u64) {
    let FoundUnderKey { ranges, numbers } = found_under_keys(input, keys, held, compiled);
    if ranges.is_empty() {
        return (input.to_string(), 0);
    }
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    let mut count = 0u64;
    let mut pending = ranges.as_slice();
    for (number_start, number_end) in numbers {
        while let Some((&(start, end), rest)) = pending
            .split_first()
            .filter(|(&(start, _), _)| start < number_start)
        {
            out.push_str(&input[last..start]);
            out.push_str(&apply_rule_action(
                &input[start..end],
                compiled,
                project_id,
                secret,
            ));
            last = end;
            count += 1;
            pending = rest;
        }
        let mut text = String::with_capacity(number_end - number_start);
        let mut in_number = number_start;
        while let Some((&(start, end), rest)) = pending
            .split_first()
            .filter(|(&(start, _), _)| start < number_end)
        {
            text.push_str(&input[in_number..start]);
            text.push_str(&apply_rule_action(
                &input[start..end],
                compiled,
                project_id,
                secret,
            ));
            in_number = end;
            count += 1;
            pending = rest;
        }
        text.push_str(&input[in_number..number_end]);
        out.push_str(&input[last..number_start]);
        out.push_str(&serde_json::Value::String(text).to_string());
        last = number_end;
    }
    for &(start, end) in pending {
        out.push_str(&input[last..start]);
        out.push_str(&apply_rule_action(
            &input[start..end],
            compiled,
            project_id,
            secret,
        ));
        last = end;
        count += 1;
    }
    out.push_str(&input[last..]);
    (out, count)
}

/// The longest text of a session replay recording the rules read, in UTF-16 code units
/// (`MAX_SCANNED_STRING_LENGTH`): an inlined stylesheet of megabytes is no place a person's text
/// sits, and reading it with every rule of the project is a real cost. Longer ones are counted
/// as skipped, never silently passed over.
pub const MAX_REPLAY_SCANNED_TEXT_UNITS: usize = 64 * 1024;

/// What the rules did to one value of a session replay recording.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplayValueScrub {
    /// What the rules left of the value, when they changed it.
    pub scrubbed: Option<String>,
    /// How many times a rule changed it (`stringsScrubbed`).
    pub changes: u64,
    /// Whether it was too long to be read (`skippedOversizedStrings`).
    pub is_oversized: bool,
}

/// The rules of `rules` that apply to a session replay of the RUM application
/// `rum_application_id` (`getScrubRulesOfRecord`, #10433): those for every service and
/// application, and the application's own - a rule that names another service scrubs that
/// service's logs alone, and a replay is no service's.
pub fn replay_scrub_rules(
    rules: Vec<CompiledScrubRule>,
    rum_application_id: &str,
) -> Vec<CompiledScrubRule> {
    rules
        .into_iter()
        .filter(|compiled| {
            compiled
                .rule
                .service_id
                .as_deref()
                .map(trim_js)
                .is_none_or(|service| service.is_empty() || service == rum_application_id)
        })
        .collect()
}

/// The keys a value is read under, one for each set of types they name (`keysReadApart`,
/// #11501): a pattern rule reads a value under a key by the types the key names, and a Custom
/// rule alike under any, so a field's `name="phone"` and `type="tel"` read it alike - once.
fn replay_keys_read_apart<'a>(keys: &[&'a str]) -> Vec<&'a str> {
    const READ_UNDER_KEY: [BuiltInFinder; 5] = [
        BuiltInFinder::PhoneNumber,
        BuiltInFinder::Ssn,
        BuiltInFinder::CreditCard,
        BuiltInFinder::PostalCode,
        BuiltInFinder::Coordinates,
    ];
    let mut named: HashSet<Vec<bool>> = HashSet::new();
    let mut apart = Vec::new();
    for key in keys.iter().filter(|key| !key.is_empty()) {
        let types: Vec<bool> = READ_UNDER_KEY
            .iter()
            .map(|finder| does_key_name(key, finder.data_type_id()))
            .collect();
        if named.insert(types) {
            apart.push(*key);
        }
    }
    apart
}

/// The value rules over one text of a session replay recording
/// (`SessionReplayScrubService.scrubString`): `key` is the property or DOM attribute it is the
/// value of, when it is one, and `also_keys` what else names it - a form field's name, id,
/// autocomplete and type (#11501) - and a pattern rule reads it as those keys say
/// (`scrubRegExpUnderKeys`, #11383): a Phone Number rule hides `02012345678` under `data-phone`.
/// A rule of keys finds nothing in free text: a Sensitive Attribute Keys rule is told by the key
/// ([`scrub_replay_value_for_key`]), a Named Attributes rule reads no value of a recording.
pub fn scrub_replay_text(
    value: &str,
    key: Option<&str>,
    also_keys: &[String],
    rules: &[CompiledScrubRule],
    project_id: &str,
    secret: &str,
) -> ReplayValueScrub {
    let mut outcome = ReplayValueScrub::default();
    if value.is_empty() {
        return outcome;
    }
    if utf16_len(value) > MAX_REPLAY_SCANNED_TEXT_UNITS {
        outcome.is_oversized = true;
        return outcome;
    }
    let keys: Vec<&str> = key
        .into_iter()
        .chain(also_keys.iter().map(String::as_str))
        .collect();
    let read_under = replay_keys_read_apart(&keys);
    let mut result = value.to_string();
    for compiled in rules.iter().filter(|compiled| {
        !matches!(
            compiled.rule.pattern_type,
            ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
        )
    }) {
        let (scrubbed, changed) = scrub_value_under_keys(
            &result,
            &read_under,
            HeldValue::Text,
            compiled,
            project_id,
            secret,
        );
        if changed > 0 && scrubbed != result {
            outcome.changes += 1;
            result = scrubbed;
        }
    }
    if result != value {
        outcome.scrubbed = Some(result);
    }
    outcome
}

/// What the rules leave of a text held under `key` in a session replay recording
/// (`SessionReplayScrubService.scrubValueForKey`): a Sensitive Attribute Keys rule whose key
/// pattern `key` - or what else names the value, `also_keys` - matches hides the whole value,
/// which is what catches a secret of no shape (a random password, an opaque token) under
/// `attributes.value` or `attributes["data-token"]`; else the value rules read it under them
/// ([`scrub_replay_text`]).
pub fn scrub_replay_value_for_key(
    key: &str,
    value: &str,
    also_keys: &[String],
    rules: &[CompiledScrubRule],
    project_id: &str,
    secret: &str,
) -> ReplayValueScrub {
    for compiled in rules
        .iter()
        .filter(|compiled| compiled.rule.pattern_type == ScrubPatternType::SensitiveKeys)
    {
        let Some(regex) = compiled.regex.as_ref() else {
            continue;
        };
        if regex.is_match(key) || also_keys.iter().any(|naming| regex.is_match(naming)) {
            return ReplayValueScrub {
                scrubbed: Some(apply_scrub_action(
                    value,
                    &compiled.rule,
                    project_id,
                    secret,
                )),
                changes: 1,
                is_oversized: false,
            };
        }
    }
    scrub_replay_text(value, Some(key), also_keys, rules, project_id, secret)
}

/// A number under `key` in a session replay recording, as a log rule reads one
/// (`SessionReplayScrubService.scrubNumberForKey`, #11383, #11500): kept, unless a pattern rule
/// reads a number under that key - a Phone Number rule under `phone` - or finds a value of its
/// type in its digits alone (a card number, #11565), and hides some of its text: then the rule's
/// text, as a string. Under a key that looks secret, a Sensitive Attribute Keys rule hides a
/// number Data Security finds sensitive data in, and keeps every other. `None` when it stays the
/// number it is; with how many times a rule changed it.
pub fn scrub_replay_number(
    key: &str,
    number: &serde_json::Number,
    rules: &[CompiledScrubRule],
    project_id: &str,
    secret: &str,
) -> (Option<String>, u64) {
    if number.as_f64().is_none_or(|value| !value.is_finite()) {
        return (None, 0);
    }
    let text = number.to_string();
    let mut result = text.clone();
    let mut changes = 0u64;
    for compiled in rules {
        match compiled.rule.pattern_type {
            ScrubPatternType::NamedKeys => {}
            ScrubPatternType::SensitiveKeys => {
                let names_secret = compiled.regex.as_ref().is_some_and(|re| re.is_match(key));
                let hides = names_secret
                    && matches!(
                        sensitive_key_numbers(key, &serde_json::Value::Number(number.clone())),
                        HiddenNumbers::Written(ref written) if written.contains(&text)
                    );
                if hides {
                    return (
                        Some(apply_scrub_action(
                            &text,
                            &compiled.rule,
                            project_id,
                            secret,
                        )),
                        1,
                    );
                }
            }
            _ => {
                // A custom pattern reads a number only under a key it names, as a log rule does.
                if compiled.rule.pattern_type == ScrubPatternType::Custom
                    && !compiled.keys.matches(key)
                {
                    continue;
                }
                let (scrubbed, changed) = scrub_value_under_keys(
                    &result,
                    &[key],
                    HeldValue::Number,
                    compiled,
                    project_id,
                    secret,
                );
                if changed > 0 && scrubbed != result {
                    changes += 1;
                    result = scrubbed;
                }
            }
        }
    }
    if result == text {
        (None, changes)
    } else {
        (Some(result), changes)
    }
}

/// A session's tags as the project's rules leave them (`SessionReplayScrubService.scrubTags`,
/// #11458): read as a log record's attributes are, by the log engine - a pattern rule finds its
/// matches in their values, a Sensitive Attribute Keys rule hides every tag under a key that
/// looks secret, a Named Attributes rule the whole value of each tag it names. The keys stay as
/// the page wrote them; nothing is counted as a log's.
pub fn scrub_replay_tags(
    tags: &BTreeMap<String, String>,
    rules: &[CompiledScrubRule],
    project_id: &str,
    rum_application_id: &str,
    secret: &str,
) -> BTreeMap<String, String> {
    if rules.is_empty() || tags.is_empty() {
        return tags.clone();
    }
    let mut record = LogItemV3 {
        id: String::new(),
        created_at: String::new(),
        project_id: project_id.to_string(),
        primary_entity_id: rum_application_id.to_string(),
        primary_entity_type: None,
        time: String::new(),
        time_unix_nano: 0,
        severity_text: String::new(),
        severity_number: 0,
        attributes: tags.clone(),
        attribute_keys: Vec::new(),
        entity_keys: Vec::new(),
        scalar_entity_keys: crate::otlp_codec::ScalarEntityKeys::default(),
        trace_id: None,
        span_id: None,
        session_id: String::new(),
        body: None,
        observed_time_unix_nano: None,
        dropped_attributes_count: None,
        flags: None,
        retention_date: String::new(),
    };
    let mut sidecars = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut record, rules, secret, Utc::now(), &mut sidecars);
    tags.iter()
        .map(|(key, value)| {
            let left = record.attributes.get(key).unwrap_or(value);
            (key.clone(), left.clone())
        })
        .collect()
}

/// Whether a Sensitive Attribute Keys rule's denylist names an attribute's key, as ingest reads
/// the key (`SCRUB_RULE_SENSITIVE_KEY_REGEX`, case aside).
pub fn is_sensitive_attribute_key(key: &str) -> bool {
    builtin_scrub_regexes()
        .sensitive_keys
        .as_ref()
        .is_some_and(|re| re.is_match(key))
}

fn scrub_string_with_rule(
    input: &str,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
) -> (String, u64) {
    let matched_ranges = scrub_ranges(input, compiled);

    if matched_ranges.is_empty() {
        return (input.to_string(), 0);
    }

    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    let mut count = 0u64;
    for (start, end) in matched_ranges {
        if start < last {
            continue;
        }
        out.push_str(&input[last..start]);
        let rep = apply_rule_action(&input[start..end], compiled, project_id, secret);
        out.push_str(&rep);
        last = end;
        count += 1;
    }
    if count == 0 {
        return (input.to_string(), 0);
    }
    out.push_str(&input[last..]);
    (out, count)
}

fn truncate_hour_str(dt: DateTime<Utc>) -> String {
    let floored = dt
        .with_minute(0)
        .and_then(|d| d.with_second(0))
        .and_then(|d| d.with_nanosecond(0))
        .unwrap_or(dt);
    format_ch_datetime(floored)
}

/// Adds `delta` (callers pass only counts above zero) to `rule_id`'s count.
fn record_value_count(counts: &mut HashMap<String, u64>, rule_id: &str, delta: u64) {
    *counts.entry(rule_id.to_string()).or_insert(0) += delta;
}

fn flush_value_counts(
    counts: HashMap<String, u64>,
    project_id: &str,
    signal: &str,
    service_id: &str,
    service_version: &str,
    now: DateTime<Utc>,
    sidecars: &mut ScrubSidecars,
) {
    let hour = truncate_hour_str(now);
    let now_str = format_ch_datetime(now);
    for (rule_id, value_count) in counts {
        sidecars.value_counts.push(ScrubRuleValueCountV1 {
            project_id: project_id.to_string(),
            scrub_rule_id: rule_id,
            signal: signal.to_string(),
            service_id: service_id.to_string(),
            service_version: service_version.to_string(),
            hour: hour.clone(),
            value_count,
            last_changed_at: now_str.clone(),
        });
    }
}

/// The attributes the session replay recorders write a record's session id in
/// (`SESSION_ID_ATTRIBUTE_KEYS`): the id a recording is filed under, which the browser and mobile
/// recorders hand the page's own telemetry, and which its `sessionId` column keeps.
pub const SESSION_ID_ATTRIBUTE_KEYS: [&str; 2] = ["session.id", "resource.session.id"];

/// Where an AI call's conversation id is read from (`LlmConversationIdAttributeKeys`), as
/// [`LlmModelPriceService::enrich_span`] reads it.
pub const LLM_CONVERSATION_ID_ATTRIBUTE_KEYS: [&str; 5] = [
    "gen_ai.conversation.id",
    "session.id",
    "langfuse.session.id",
    "traceloop.association.properties.session_id",
    "ai.telemetry.metadata.sessionId",
];

/// The attribute keys of a record that hold its own session id or AI conversation id - the
/// very value its `sessionId` or `llmConversationId` column stores (`correlationIdAttributeKeys`,
/// #8924). They are correlation ids, as a trace id is, not secrets: a Sensitive Attribute Keys
/// or Named Attributes rule keeps them, since the record keeps the same id in its column and
/// hiding it in one field protects nothing while unlinking the record from its recording, its
/// erasure and what reads the attribute. Every other value under such a key is hidden as before.
/// Read before any rule changes them.
pub fn correlation_id_attribute_keys(
    attributes: &BTreeMap<String, String>,
    session_id: &str,
    llm_conversation_id: &str,
) -> HashSet<&'static str> {
    let mut kept = HashSet::new();
    // Each read as its column reads it: the text, trimmed (`extract_session_id`).
    if !session_id.is_empty() {
        for key in SESSION_ID_ATTRIBUTE_KEYS {
            if attributes
                .get(key)
                .is_some_and(|value| value.trim() == session_id)
            {
                kept.insert(key);
            }
        }
    }
    if !llm_conversation_id.is_empty() {
        for key in LLM_CONVERSATION_ID_ATTRIBUTE_KEYS {
            if attributes
                .get(key)
                .is_some_and(|value| value.trim() == llm_conversation_id)
            {
                kept.insert(key);
            }
        }
    }
    kept
}

/// Fail-closed log scrubbing service.
#[derive(Debug, Default)]
pub struct LogScrubRuleService;

impl LogScrubRuleService {
    /// Loads and compiles log scrub rules fail-closed from `store`.
    pub async fn load_compiled(
        store: &dyn ScrubRuleStore,
        project_id: &str,
    ) -> Result<Vec<CompiledScrubRule>, ScrubRulesUnreadableError> {
        let rules = store.load_log_scrub_rules(project_id).await?;
        Ok(compile_scrub_rules(rules))
    }

    /// Scrubs a `LogItemV3` in place and records value-count sidecars.
    pub fn scrub_log(
        log: &mut LogItemV3,
        rules: &[CompiledScrubRule],
        encryption_secret: &str,
        now: DateTime<Utc>,
        sidecars: &mut ScrubSidecars,
    ) {
        if rules.is_empty() {
            return;
        }
        let mut counts: HashMap<String, u64> = HashMap::new();
        let service_version = log
            .attributes
            .get("resource.service.version")
            .cloned()
            .unwrap_or_default();
        // The attributes holding the log's own session id, which its column keeps (#8924).
        let correlation_keys = correlation_id_attribute_keys(&log.attributes, &log.session_id, "");

        // The Sensitive Attribute Keys rules read the keys of a body that is the JSON text of a
        // list or a map before any rule changes its text, whatever their scope says (#6513): every
        // text under a key that looks secret is hidden, inside a JSON text a string of it holds
        // too (#8993).
        for compiled in
            rules.iter().filter(|compiled| {
                compiled.rule.pattern_type == ScrubPatternType::SensitiveKeys
                    && compiled.rule.service_id.as_ref().is_none_or(|service| {
                        service.is_empty() || service == &log.primary_entity_id
                    })
            })
        {
            if let Some(body) = log.body.as_mut() {
                let (scrubbed, n) =
                    hide_json_secrets(body, compiled, &log.project_id, encryption_secret);
                if n > 0 {
                    *body = scrubbed;
                    record_value_count(&mut counts, &compiled.rule.id, n);
                }
            }
        }

        for compiled in rules {
            if let Some(svc_scope) = &compiled.rule.service_id {
                if !svc_scope.is_empty() && svc_scope != &log.primary_entity_id {
                    continue;
                }
            }

            let is_key_targeted = matches!(
                compiled.rule.pattern_type,
                ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
            );

            // 1. Body scrubbing (non-key-targeted rules)
            if !is_key_targeted
                && matches!(
                    compiled.rule.fields_to_scrub,
                    ScrubFieldsTarget::Both | ScrubFieldsTarget::Body
                )
            {
                if let Some(body) = log.body.as_mut() {
                    let (scrubbed, n) =
                        scrub_string_with_rule(body, compiled, &log.project_id, encryption_secret);
                    if n > 0 {
                        *body = scrubbed;
                        record_value_count(&mut counts, &compiled.rule.id, n);
                    }
                }
            }

            // 2. Attributes scrubbing
            if is_key_targeted
                || matches!(
                    compiled.rule.fields_to_scrub,
                    ScrubFieldsTarget::Both | ScrubFieldsTarget::Attributes
                )
            {
                for (k, v) in &mut log.attributes {
                    if is_key_targeted && correlation_keys.contains(k.as_str()) {
                        continue;
                    }
                    let changed_n: u64 = if compiled.rule.pattern_type
                        == ScrubPatternType::NamedKeys
                    {
                        if compiled.keys.matches(k) && !v.is_empty() {
                            *v = apply_scrub_action(
                                v,
                                &compiled.rule,
                                &log.project_id,
                                encryption_secret,
                            );
                            1
                        } else {
                            0
                        }
                    } else if compiled.rule.pattern_type == ScrubPatternType::SensitiveKeys {
                        if compiled.regex.as_ref().is_some_and(|re| re.is_match(k)) && !v.is_empty()
                        {
                            *v = apply_scrub_action(
                                v,
                                &compiled.rule,
                                &log.project_id,
                                encryption_secret,
                            );
                            1
                        } else {
                            // The secrets under the keys of a JSON text it holds (#8993).
                            let (scrubbed, n) =
                                hide_json_secrets(v, compiled, &log.project_id, encryption_secret);
                            if n > 0 {
                                *v = scrubbed;
                            }
                            n
                        }
                    } else {
                        if !compiled.keys.is_empty() && !compiled.keys.matches(k) {
                            continue;
                        }
                        let (scrubbed, n) = scrub_value_under_key(
                            v,
                            Some(k.as_str()),
                            HeldValue::Text,
                            compiled,
                            &log.project_id,
                            encryption_secret,
                        );
                        if n > 0 {
                            *v = scrubbed;
                        }
                        n
                    };

                    if changed_n > 0 {
                        record_value_count(&mut counts, &compiled.rule.id, changed_n);
                    }
                }
            }
        }

        flush_value_counts(
            counts,
            &log.project_id,
            "logs",
            &log.primary_entity_id,
            &service_version,
            now,
            sidecars,
        );
    }
}

/// Fail-closed trace scrubbing service.
#[derive(Debug, Default)]
pub struct TraceScrubRuleService;

impl TraceScrubRuleService {
    /// Loads and compiles trace scrub rules fail-closed from `store`.
    pub async fn load_compiled(
        store: &dyn ScrubRuleStore,
        project_id: &str,
    ) -> Result<Vec<CompiledScrubRule>, ScrubRulesUnreadableError> {
        let rules = store.load_trace_scrub_rules(project_id).await?;
        Ok(compile_scrub_rules(rules))
    }

    /// Scrubs a `SpanItemV3` (name, attributes, event attributes, link attributes) in place.
    pub fn scrub_span(
        span: &mut SpanItemV3,
        rules: &[CompiledScrubRule],
        encryption_secret: &str,
        now: DateTime<Utc>,
        sidecars: &mut ScrubSidecars,
    ) {
        if rules.is_empty() {
            return;
        }
        let mut counts: HashMap<String, u64> = HashMap::new();
        let service_version = span
            .attributes
            .get("resource.service.version")
            .cloned()
            .unwrap_or_default();
        // The span's own attributes holding its session id or, on an AI call, its conversation
        // id: what its columns keep (#8924). The conversation id column is read once the span is
        // scrubbed, from what this keeps, so it is read here as it will be.
        let conversation_id = if span.llm_conversation_id.is_empty() {
            llm_conversation_id_of(&span.attributes)
        } else {
            span.llm_conversation_id.clone()
        };
        let correlation_keys =
            correlation_id_attribute_keys(&span.attributes, &span.session_id, &conversation_id);

        for compiled in rules {
            if let Some(svc_scope) = &compiled.rule.service_id {
                if !svc_scope.is_empty() && svc_scope != &span.primary_entity_id {
                    continue;
                }
            }
            let reads = SpanFieldsRead::of(&compiled.rule);
            // A key-targeted rule reads keys, never free text.
            let reads_text = !matches!(
                compiled.rule.pattern_type,
                ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
            );
            let mut scrub_text = |text: &mut String| {
                let (scrubbed, n) =
                    scrub_string_with_rule(text, compiled, &span.project_id, encryption_secret);
                if n > 0 {
                    *text = scrubbed;
                    record_value_count(&mut counts, &compiled.rule.id, n);
                }
            };

            // Span name
            if reads.name && reads_text {
                if let Some(name) = span.name.as_mut() {
                    scrub_text(name);
                }
            }

            // The status message: free text a span sets on itself, which only All reaches.
            if reads.all && reads_text {
                if let Some(message) = span.status_message.as_mut().filter(|m| !m.is_empty()) {
                    scrub_text(message);
                }
            }

            // Event names: only All reaches them.
            if reads.all && reads_text {
                for ev in &mut span.events {
                    if let Some(serde_json::Value::String(name)) = ev.get_mut("name") {
                        scrub_text(name);
                    }
                }
            }

            // Span attributes
            if reads.attributes {
                for (k, v) in &mut span.attributes {
                    if !reads_text && correlation_keys.contains(k.as_str()) {
                        continue;
                    }
                    let n = scrub_kv_value(
                        k,
                        k,
                        HeldValue::Text,
                        v,
                        compiled,
                        &span.project_id,
                        encryption_secret,
                    );
                    if n > 0 {
                        record_value_count(&mut counts, &compiled.rule.id, n);
                    }
                }
            }

            // A link's attributes are the span's, about the span it points at, each read under its
            // key; an event's are read under the name Data Security gives them, its event's name
            // before its key (#11383): the `number` of an event named `phone` is a phone's.
            let reads_under_key = !compiled.own_pattern_only
                && built_in_finder(compiled.rule.pattern_type)
                    .is_some_and(BuiltInFinder::reads_under_key);
            let reads_values = !matches!(
                compiled.rule.pattern_type,
                ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
            );
            let mut maps: Vec<(String, &mut serde_json::Map<String, serde_json::Value>)> =
                Vec::new();
            if reads.attributes {
                maps.extend(
                    span.links
                        .iter_mut()
                        .filter_map(|link| link.get_mut("attributes"))
                        .filter_map(serde_json::Value::as_object_mut)
                        .map(|attributes| (String::new(), attributes)),
                );
            }
            // Event attributes (e.g. exception.message / exception.stacktrace)
            if reads.events {
                for event in &mut span.events {
                    let prefix = format!(
                        "{}.",
                        event
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                    );
                    if let Some(attributes) = event
                        .get_mut("attributes")
                        .and_then(serde_json::Value::as_object_mut)
                    {
                        maps.push((prefix, attributes));
                    }
                }
            }
            for (prefix, attrs_obj) in maps {
                for (k, val) in attrs_obj.iter_mut() {
                    let prefixed;
                    let read_under: &str = if reads_under_key && !prefix.is_empty() {
                        prefixed = format!("{prefix}{k}");
                        &prefixed
                    } else {
                        k
                    };
                    // A number is read by a rule whose type Data Security finds in one: under a key
                    // that names the type, or by its digits alone (#11383, #11565) - a timestamp or
                    // an id stays the number it is. A list's or a map's texts are read by every
                    // rule that reads values, and its numbers as the type's detectors find a value
                    // on them in its JSON text (#11500).
                    let nested = val.is_array() || val.is_object();
                    // A rule of keys over a number, a list or a map (#11383, #11565): a Named
                    // Attributes rule hides the whole value of what it names, every text and number;
                    // a Sensitive Attribute Keys rule every text under a key that looks secret, and
                    // a number there only where Data Security finds sensitive data in it.
                    if !reads_values && (nested || val.is_number()) {
                        let numbers = match compiled.rule.pattern_type {
                            ScrubPatternType::NamedKeys if compiled.keys.matches(k) => {
                                Some(HiddenNumbers::All)
                            }
                            ScrubPatternType::SensitiveKeys
                                if compiled.regex.as_ref().is_some_and(|re| re.is_match(k)) =>
                            {
                                Some(sensitive_key_numbers(k, val))
                            }
                            // A list or a map under a key that names no secret: the texts under
                            // the secret keys inside it (#8993), read as its JSON text.
                            ScrubPatternType::SensitiveKeys if nested => {
                                let (scrubbed, n) = hide_json_secrets(
                                    &val.to_string(),
                                    compiled,
                                    &span.project_id,
                                    encryption_secret,
                                );
                                if let Some(read) = (n > 0)
                                    .then(|| serde_json::from_str(&scrubbed).ok())
                                    .flatten()
                                {
                                    *val = read;
                                    record_value_count(&mut counts, &compiled.rule.id, n);
                                }
                                None
                            }
                            _ => None,
                        };
                        if let Some(numbers) = numbers {
                            let n = hide_texts_of_value(
                                val,
                                &numbers,
                                &compiled.rule,
                                &span.project_id,
                                encryption_secret,
                            );
                            if n > 0 {
                                record_value_count(&mut counts, &compiled.rule.id, n);
                            }
                        }
                        continue;
                    }
                    let (mut owned, held) = match val {
                        serde_json::Value::String(text) => (text.clone(), HeldValue::Text),
                        serde_json::Value::Number(number)
                            if reads_under_key
                                || (compiled.rule.pattern_type == ScrubPatternType::Custom
                                    && compiled.keys.matches(k)) =>
                        {
                            (number.to_string(), HeldValue::Number)
                        }
                        serde_json::Value::Array(_) | serde_json::Value::Object(_)
                            if reads_values =>
                        {
                            (val.to_string(), HeldValue::Nested)
                        }
                        _ => continue,
                    };
                    let n = scrub_kv_value(
                        k,
                        read_under,
                        held,
                        &mut owned,
                        compiled,
                        &span.project_id,
                        encryption_secret,
                    );
                    if n > 0 {
                        // A list or a map keeps its shape: what the rule hides is replaced in its
                        // texts, and a number it hides is the rule's text.
                        *val = if nested {
                            serde_json::from_str(&owned).unwrap_or(serde_json::Value::String(owned))
                        } else {
                            serde_json::Value::String(owned)
                        };
                        record_value_count(&mut counts, &compiled.rule.id, n);
                    }
                }
            }
        }

        flush_value_counts(
            counts,
            &span.project_id,
            "traces",
            &span.primary_entity_id,
            &service_version,
            now,
            sidecars,
        );
    }
}

/// What of a span a rule reads, as Node's `TraceScrubEngine` reads it: a
/// Sensitive Attribute Keys rule everything, a Named Attributes rule saved
/// for the name everything (it reads no name), any other rule what it was
/// saved for; a log rule's scope reads as the trace scope it stands for.
#[derive(Debug, Clone, Copy)]
struct SpanFieldsRead {
    all: bool,
    name: bool,
    attributes: bool,
    events: bool,
}

impl SpanFieldsRead {
    fn of(rule: &ScrubRule) -> Self {
        let fields = match (rule.pattern_type, rule.fields_to_scrub) {
            (ScrubPatternType::SensitiveKeys, _)
            | (ScrubPatternType::NamedKeys, ScrubFieldsTarget::Name | ScrubFieldsTarget::Body) => {
                ScrubFieldsTarget::All
            }
            (_, fields) => fields,
        };
        let all = matches!(fields, ScrubFieldsTarget::All | ScrubFieldsTarget::Both);
        Self {
            all,
            name: all || matches!(fields, ScrubFieldsTarget::Name | ScrubFieldsTarget::Body),
            attributes: all || fields == ScrubFieldsTarget::Attributes,
            events: all || fields == ScrubFieldsTarget::Events,
        }
    }
}

/// What a Sensitive Attribute Keys rule hides of a text no secret key names - an attribute's
/// value, an event's text, a log body - and how many texts it hid: when the text is the JSON text
/// of a list or a map, the texts under each key inside it that names a secret, a key inside an OTLP
/// `{key, value}` pair naming its value, and the JSON texts its strings hold read the same way
/// (`hideUnderSensitiveKeys`, #8993, #6513). Any other text is kept as it is.
fn hide_json_secrets(
    text: &str,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
) -> (String, u64) {
    let is_sensitive_key = |key: &str| compiled.regex.as_ref().is_some_and(|re| re.is_match(key));
    let mut hide_text = |text: &str| apply_scrub_action(text, &compiled.rule, project_id, secret);
    let mut rule = JsonKeysRule::new(&is_sensitive_key, &mut hide_text);
    let scrubbed = hide_under_sensitive_keys(text, &mut rule);
    let hidden = rule.hidden();
    (scrubbed, hidden)
}

/// Which numbers of a value a rule of keys hides.
#[derive(Debug, PartialEq, Eq)]
enum HiddenNumbers {
    /// Every one: a Named Attributes rule hides the whole value of what it names.
    All,
    /// Those written as one of these: what Data Security finds sensitive data in (#11565).
    Written(HashSet<String>),
}

/// The longest JSON text of a list or a map read for the numbers in it: what a scan reads of a
/// value (`MAX_STORED_TEXT_LENGTH`), in UTF-16 code units.
const MAX_STORED_TEXT_LENGTH: usize = 64 * 1024;

/// `text`'s first `units` UTF-16 code units, a character never cut.
fn first_utf16_units(text: &str, units: usize) -> &str {
    let mut counted = 0usize;
    for (byte, character) in text.char_indices() {
        counted += character.len_utf16();
        if counted > units {
            return &text[..byte];
        }
    }
    text
}

/// The numbers of a value under a key that looks secret a Sensitive Attribute Keys rule hides
/// (`findSensitiveKeyNumbers`, #11565): a number Data Security finds sensitive data in, read as
/// the field it classifies - a card's or an SSN's digits - and in a list or a map the numbers a
/// finding in its JSON text is on, or every one of them under a key that names a type found by its
/// name alone. An AI call's token counts, a count, a timestamp stay the numbers they are.
fn sensitive_key_numbers(key: &str, value: &serde_json::Value) -> HiddenNumbers {
    let read_key = first_utf16_units(key, MAX_FIELD_PATH_LENGTH);
    let mut written = HashSet::new();
    match value {
        serde_json::Value::Number(number) => {
            let is_sensitive = number
                .as_f64()
                .filter(|value| value.is_finite())
                .is_some_and(|value| {
                    !classify_field(read_key, &[FieldValue::Number(value)], Scanner::built_in())
                        .is_empty()
                });
            if is_sensitive {
                written.insert(number.to_string());
            }
        }
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            let stored = value.to_string();
            let numbers: Vec<(usize, usize)> = json_text_parts(&stored)
                .unwrap_or_default()
                .into_iter()
                .filter(|part| part.kind == JsonTextPartKind::Number)
                .map(|part| (part.start, part.end))
                .collect();
            if numbers.is_empty() {
                return HiddenNumbers::Written(written);
            }
            let hinted = hinted_data_type_ids(JsString::from(read_key).as_js(), &[]);
            if hinted
                .iter()
                .any(|id| built_in_data_type(id).is_some_and(|info| info.is_found_by_name))
            {
                return HiddenNumbers::All;
            }
            let text = first_utf16_units(&stored, MAX_STORED_TEXT_LENGTH);
            let options = TextScanOptions {
                hinted_data_type_ids: &hinted,
                recognized: &[],
            };
            let found: Vec<(usize, usize)> =
                find_sensitive_values_with(text, Scanner::built_in(), &options)
                    .into_iter()
                    .map(|found| (found.start, found.end))
                    .collect();
            for (start, end) in utf16_ranges_to_bytes(text, &found) {
                for &(number_start, number_end) in &numbers {
                    if start < number_end && number_start < end {
                        written.insert(stored[number_start..number_end].to_string());
                    }
                }
            }
        }
        _ => {}
    }
    HiddenNumbers::Written(written)
}

/// Every text of `value` hidden with the rule's action - a map's keys as they are - and each
/// number `numbers` names written as the rule's text, in place; how many pieces it hid.
fn hide_texts_of_value(
    value: &mut serde_json::Value,
    numbers: &HiddenNumbers,
    rule: &ScrubRule,
    project_id: &str,
    secret: &str,
) -> u64 {
    match value {
        serde_json::Value::String(text) if !text.is_empty() => {
            *text = apply_scrub_action(text, rule, project_id, secret);
            1
        }
        serde_json::Value::Number(number) => {
            let written = number.to_string();
            let hides = match numbers {
                HiddenNumbers::All => true,
                HiddenNumbers::Written(texts) => texts.contains(&written),
            };
            if !hides {
                return 0;
            }
            *value =
                serde_json::Value::String(apply_scrub_action(&written, rule, project_id, secret));
            1
        }
        serde_json::Value::Array(items) => items
            .iter_mut()
            .map(|item| hide_texts_of_value(item, numbers, rule, project_id, secret))
            .sum(),
        serde_json::Value::Object(map) => map
            .values_mut()
            .map(|item| hide_texts_of_value(item, numbers, rule, project_id, secret))
            .sum(),
        _ => 0,
    }
}

/// One rule over an attribute's value `v`, in place, and how many pieces it hid: a key-targeted
/// rule reads the key `k`, a pattern rule the value - a text, a number's text or a list's or a
/// map's JSON text (`held`) - as the key it is read under says (`read_under`: `k`, or an event's
/// name before it, #11383).
#[allow(clippy::too_many_arguments)]
fn scrub_kv_value(
    k: &str,
    read_under: &str,
    held: HeldValue,
    v: &mut String,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
) -> u64 {
    if v.is_empty() {
        return 0;
    }
    match compiled.rule.pattern_type {
        ScrubPatternType::NamedKeys => {
            if compiled.keys.matches(k) {
                *v = apply_scrub_action(v, &compiled.rule, project_id, secret);
                1
            } else {
                0
            }
        }
        ScrubPatternType::SensitiveKeys => {
            if compiled.regex.as_ref().is_some_and(|re| re.is_match(k)) {
                *v = apply_scrub_action(v, &compiled.rule, project_id, secret);
                1
            } else {
                // The secrets under the keys of a JSON text it holds (#8993).
                let (scrubbed, n) = hide_json_secrets(v, compiled, project_id, secret);
                if n > 0 {
                    *v = scrubbed;
                }
                n
            }
        }
        _ => {
            if !compiled.keys.is_empty() && !compiled.keys.matches(k) {
                return 0;
            }
            let (scrubbed, n) =
                scrub_value_under_key(v, Some(read_under), held, compiled, project_id, secret);
            if n > 0 {
                *v = scrubbed;
            }
            n
        }
    }
}

// ============================================================================
// 4. LogPipelineService (5 Processors)
// ============================================================================

/// Category rule for `CategoryProcessor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryRule {
    /// Category label written to `target_key`.
    pub name: String,
    /// Filter query selecting this category.
    pub filter_query: String,
}

/// Severity mapping entry for `SeverityRemapper`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeverityMapping {
    /// The attribute's value it matches, whatever the case of either.
    pub match_value: String,
    /// The severity it sets, read as Node reads a severity's text
    /// ([`normalize_log_severity`]): `crit` sets Error and its number, 17.
    pub severity_text: String,
}

/// All 5 `LogPipelineProcessor` variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "processorType", rename_all = "camelCase")]
pub enum LogPipelineProcessor {
    /// Copies or moves an attribute key to a new key.
    AttributeRemapper {
        /// Source attribute key.
        source_key: String,
        /// Target attribute key.
        target_key: String,
        /// Keep source key if true.
        preserve_source: bool,
        /// Overwrite existing target key if true.
        override_on_conflict: bool,
    },
    /// Remaps `severityText` and `severityNumber` from a source attribute.
    SeverityRemapper {
        /// Source attribute key (or `"severityText"`).
        source_key: String,
        /// Value-to-severity mappings.
        mappings: Vec<SeverityMapping>,
    },
    /// Assigns the first matching category label to `target_key`.
    CategoryProcessor {
        /// Target attribute key.
        target_key: String,
        /// Ordered category rules.
        categories: Vec<CategoryRule>,
    },
    /// Extracts structured fields from a line using Grok macros (`%{IP:client_ip} %{INT:status}`).
    GrokParser {
        /// Source field (`"body"`, `"attributes.foo"`, or bare key).
        source: String,
        /// Grok pattern containing `%{MACRO:name}` placeholders.
        pattern: String,
        /// Optional prefix prepended to extracted attribute keys.
        target_prefix: Option<String>,
    },
    /// Parses `key=value` pairs from a field into attributes.
    KeyValueParser {
        /// Source field (defaults to `"body"`).
        source: String,
        /// Pair delimiter (defaults to whitespace).
        pair_delimiter: Option<String>,
        /// Key-value separator (defaults to `"="`).
        kv_delimiter: Option<String>,
        /// Optional prefix prepended to parsed keys.
        target_prefix: Option<String>,
        /// Overwrite an attribute the log already carries (Node's default: no,
        /// so a line cannot replace what ingest set, such as its device).
        override_on_conflict: bool,
    },
}

/// Ordered log pipeline definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogPipeline {
    /// Pipeline ID.
    pub id: String,
    /// Pipeline name.
    pub name: String,
    /// Filter query (empty matches ALL logs).
    pub filter_query: String,
    /// Execution order ascending.
    pub sort_order: i32,
    /// Ordered processors.
    pub processors: Vec<LogPipelineProcessor>,
}

/// Optional type coercion declared on a Grok capture (`%{PATTERN:field:type}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrokFieldType {
    /// Keep captured text as-is.
    String,
    /// Normalize integer text (parsed as `i64`).
    Int,
    /// Normalize float text (parsed as `f64`).
    Float,
    /// Normalize boolean text (`true`/`false`).
    Boolean,
}

#[derive(Debug, Clone)]
struct GrokCaptureSpec {
    synthetic_group: String,
    field_name: String,
    field_type: GrokFieldType,
}

/// Pre-compiled Grok pattern using linear-time `regex-automata`, supporting all
/// 64 Node `GrokPatterns`, recursive macro expansion, typed captures (`:int`, `:float`,
/// `:boolean`, `:string`), duplicate field names, and special field characters (`-`, `.`, `@`).
#[derive(Debug)]
pub struct CompiledGrok {
    regex: Regex,
    captures: Vec<GrokCaptureSpec>,
    group_names: Vec<String>,
}

impl CompiledGrok {
    /// Extracted field names declared by this pattern.
    pub fn group_names(&self) -> &[String] {
        &self.group_names
    }

    /// Executes this compiled Grok pattern against `input` and returns extracted
    /// `(field_name, value)` pairs.
    pub fn extract(&self, input: &str) -> Option<Vec<(String, String)>> {
        let mut caps = self.regex.create_captures();
        self.regex.captures(input, &mut caps);
        if !caps.is_match() {
            return None;
        }
        let mut out: Vec<(String, String)> = Vec::new();
        for spec in &self.captures {
            let Some(span) = caps.get_group_by_name(&spec.synthetic_group) else {
                continue;
            };
            let raw = &input[span.start..span.end];
            let coerced = match spec.field_type {
                GrokFieldType::String => raw.to_string(),
                GrokFieldType::Int => raw
                    .trim()
                    .parse::<i64>()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|_| raw.to_string()),
                GrokFieldType::Float => raw
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| raw.to_string()),
                GrokFieldType::Boolean => match raw.trim().to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" => "true".to_string(),
                    "false" | "0" | "no" => "false".to_string(),
                    _ => raw.to_string(),
                },
            };
            if let Some(existing) = out.iter_mut().find(|(k, _)| k == &spec.field_name) {
                existing.1 = coerced;
            } else {
                out.push((spec.field_name.clone(), coerced));
            }
        }
        Some(out)
    }
}

const MAX_GROK_EXPANSION_DEPTH: usize = 16;
const MAX_CACHED_GROK_PATTERNS: usize = 2048;
const MAX_CACHED_FILTER_EXPRESSIONS: usize = 2048;

fn expand_grok_recursive(
    pattern: &str,
    depth: usize,
    captures: &mut Vec<GrokCaptureSpec>,
    group_names: &mut Vec<String>,
) -> Result<String, String> {
    if depth > MAX_GROK_EXPANSION_DEPTH {
        return Err("Grok pattern exceeds maximum macro nesting depth.".to_string());
    }
    let mut expanded = String::with_capacity(pattern.len().saturating_mul(2));
    let bytes = pattern.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'%' && bytes.get(i + 1) == Some(&b'{') {
            let Some(rel_end) = pattern[i + 2..].find('}') else {
                return Err("Unterminated Grok macro `%{...` (missing `}`).".to_string());
            };
            let token = &pattern[i + 2..i + 2 + rel_end];
            let mut parts = token.split(':');
            let macro_name = parts.next().unwrap_or("").trim();
            let field_name = parts.next().map(str::trim).filter(|s| !s.is_empty());
            let type_name = parts.next().map(str::trim).filter(|s| !s.is_empty());
            if parts.next().is_some() {
                return Err(format!(
                    "Invalid Grok token `%{{{token}}}`: too many `:` segments."
                ));
            }

            if let Some(fname) = field_name {
                if fname.chars().any(char::is_whitespace) {
                    return Err(format!(
                        "Invalid Grok capture name `{fname}`: field names cannot contain whitespace."
                    ));
                }
            }

            let field_type = match type_name {
                None | Some("string") => GrokFieldType::String,
                Some("int") => GrokFieldType::Int,
                Some("float") => GrokFieldType::Float,
                Some("boolean") | Some("bool") => GrokFieldType::Boolean,
                Some(other) => {
                    return Err(format!(
                        "Unsupported Grok type coercion `{other}` in `%{{{token}}}` (expected string, int, float, or boolean)."
                    ));
                }
            };

            let raw_sub = grok_macro_pattern(macro_name)
                .ok_or_else(|| format!("Unknown Grok pattern `%{macro_name}`."))?;
            let expanded_sub = expand_grok_recursive(raw_sub, depth + 1, captures, group_names)?;

            if let Some(name) = field_name {
                let synthetic = format!("__g{}", captures.len());
                expanded.push_str(&format!("(?P<{synthetic}>{expanded_sub})"));
                captures.push(GrokCaptureSpec {
                    synthetic_group: synthetic,
                    field_name: name.to_string(),
                    field_type,
                });
                if !group_names.iter().any(|g| g == name) {
                    group_names.push(name.to_string());
                }
            } else {
                expanded.push_str(&format!("(?:{expanded_sub})"));
            }
            i = i + 2 + rel_end + 1;
            continue;
        }
        let ch_start = i;
        i += 1;
        while i < bytes.len() && !pattern.is_char_boundary(i) {
            i += 1;
        }
        expanded.push_str(&pattern[ch_start..i]);
    }
    Ok(expanded)
}

/// Expands and compiles a Grok pattern into a linear-time `regex-automata` pattern,
/// returning a descriptive error when any macro is unknown or the resulting regex is invalid.
pub fn compile_grok_pattern_checked(pattern: &str) -> Result<CompiledGrok, String> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Err("Grok pattern cannot be empty.".to_string());
    }
    let mut captures = Vec::new();
    let mut group_names = Vec::new();
    let expanded = expand_grok_recursive(trimmed, 0, &mut captures, &mut group_names)?;
    let regex =
        Regex::new(&expanded).map_err(|e| format!("Invalid Grok regular expression: {e}"))?;
    Ok(CompiledGrok {
        regex,
        captures,
        group_names,
    })
}

/// Expands standard Grok macros (`%{TYPE:name}` / `%{TYPE:name:type}`) into a
/// linear-time `regex-automata` pattern.
pub fn compile_grok_pattern(pattern: &str) -> Option<CompiledGrok> {
    compile_grok_pattern_checked(pattern).ok()
}

fn compiled_grok_cached(pattern: &str) -> Option<Arc<CompiledGrok>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<CompiledGrok>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().get(pattern) {
        return hit.clone();
    }
    let compiled = compile_grok_pattern(pattern).map(Arc::new);
    let mut guard = cache.lock();
    if guard.len() >= MAX_CACHED_GROK_PATTERNS {
        guard.clear();
    }
    guard.insert(pattern.to_string(), compiled.clone());
    compiled
}

type CompiledFilterCache = Mutex<HashMap<(bool, String), Arc<CompiledFilter>>>;

fn compiled_filter_cached(query: &str, empty_query_matches: bool) -> Arc<CompiledFilter> {
    static CACHE: OnceLock<CompiledFilterCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (empty_query_matches, query.to_string());
    if let Some(hit) = cache.lock().get(&key) {
        return Arc::clone(hit);
    }
    let compiled = Arc::new(compile_filter(query, empty_query_matches));
    let mut guard = cache.lock();
    if guard.len() >= MAX_CACHED_FILTER_EXPRESSIONS {
        guard.clear();
    }
    guard.insert(key, Arc::clone(&compiled));
    compiled
}

/// Returns all supported built-in Grok pattern names, sorted alphabetically.
pub fn grok_pattern_names() -> Vec<&'static str> {
    let mut names = vec![
        "BASE10NUM",
        "BASE16NUM",
        "CISCOMAC",
        "COMBINEDAPACHELOG",
        "COMMONAPACHELOG",
        "COMMONMAC",
        "DATA",
        "DATE",
        "DATESTAMP",
        "DATE_EU",
        "DATE_US",
        "DAY",
        "EMAILADDRESS",
        "EMAILLOCALPART",
        "GREEDYDATA",
        "HOSTNAME",
        "HOSTPORT",
        "HOUR",
        "HTTPDATE",
        "HTTPMETHOD",
        "INT",
        "IP",
        "IPORHOST",
        "IPV4",
        "IPV6",
        "ISO8601_TIMEZONE",
        "JAVACLASS",
        "LOGLEVEL",
        "MAC",
        "MINUTE",
        "MONTH",
        "MONTHDAY",
        "MONTHNUM",
        "MONTHNUM2",
        "NONNEGINT",
        "NOTSPACE",
        "NUMBER",
        "PATH",
        "POSINT",
        "PROG",
        "QS",
        "QUOTEDSTRING",
        "SECOND",
        "SPACE",
        "SYSLOGBASE",
        "SYSLOGFACILITY",
        "SYSLOGPROG",
        "SYSLOGTIMESTAMP",
        "TIME",
        "TIMESTAMP_ISO8601",
        "TZ",
        "UNIXPATH",
        "URI",
        "URIHOST",
        "URIPARAM",
        "URIPATH",
        "URIPATHPARAM",
        "URIPROTO",
        "USER",
        "USERNAME",
        "UUID",
        "WINDOWSMAC",
        "WINPATH",
        "WORD",
        "YEAR",
    ];
    names.sort_unstable();
    names
}

/// Full 64-pattern Node `GrokPatterns.ts` catalog plus `HTTPMETHOD`.
fn grok_macro_pattern(name: &str) -> Option<&'static str> {
    match name {
        // Primitives
        "USERNAME" => Some(r"[a-zA-Z0-9._-]+"),
        "USER" => Some(r"%{USERNAME}"),
        "INT" => Some(r"(?:[+-]?(?:[0-9]+))"),
        "BASE10NUM" => Some(r"(?:[+-]?(?:[0-9]+(?:\.[0-9]+)?|\.[0-9]+))"),
        "NUMBER" => Some(r"(?:%{BASE10NUM})"),
        "BASE16NUM" => Some(r"(?:0[xX])?(?:[0-9A-Fa-f]+)"),
        "POSINT" => Some(r"\b(?:[1-9][0-9]*)\b"),
        "NONNEGINT" => Some(r"\b(?:[0-9]+)\b"),
        "WORD" => Some(r"(?-u:\b\w+\b)"),
        "NOTSPACE" => Some(r"\S+"),
        "SPACE" => Some(r"\s*"),
        "DATA" => Some(r".*?"),
        "GREEDYDATA" => Some(r".*"),
        "QUOTEDSTRING" => Some(r#"(?:"(?:\\.|[^\\"])*"|'(?:\\.|[^\\'])*')"#),
        "QS" => Some(r"%{QUOTEDSTRING}"),
        "UUID" => Some(r"[A-Fa-f0-9]{8}-(?:[A-Fa-f0-9]{4}-){3}[A-Fa-f0-9]{12}"),

        // Network
        "IPV4" => Some(
            r"\b(?:(?:25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\.){3}(?:25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\b",
        ),
        "IPV6" => Some(
            r"(?:::(?:[Ff]{4}(?::0{1,4})?:)?%{IPV4}|(?:[0-9A-Fa-f]{1,4}:){1,4}:%{IPV4}|(?:[0-9A-Fa-f]{1,4}:){7}[0-9A-Fa-f]{1,4}|[0-9A-Fa-f]{1,4}:(?::[0-9A-Fa-f]{1,4}){1,6}|(?:[0-9A-Fa-f]{1,4}:){1,2}(?::[0-9A-Fa-f]{1,4}){1,5}|(?:[0-9A-Fa-f]{1,4}:){1,3}(?::[0-9A-Fa-f]{1,4}){1,4}|(?:[0-9A-Fa-f]{1,4}:){1,4}(?::[0-9A-Fa-f]{1,4}){1,3}|(?:[0-9A-Fa-f]{1,4}:){1,5}(?::[0-9A-Fa-f]{1,4}){1,2}|(?:[0-9A-Fa-f]{1,4}:){1,6}:[0-9A-Fa-f]{1,4}|(?:[0-9A-Fa-f]{1,4}:){1,7}:|:(?:(?::[0-9A-Fa-f]{1,4}){1,7}|:))",
        ),
        "IP" => Some(r"(?:%{IPV6}|%{IPV4})"),
        "HOSTNAME" => {
            Some(r"\b(?:[0-9A-Za-z][0-9A-Za-z-]{0,62})(?:\.(?:[0-9A-Za-z][0-9A-Za-z-]{0,62}))*\.?")
        }
        "IPORHOST" => Some(r"(?:%{IP}|%{HOSTNAME})"),
        "HOSTPORT" => Some(r"%{IPORHOST}:%{POSINT}"),
        "COMMONMAC" => Some(r"(?:(?:[A-Fa-f0-9]{2}:){5}[A-Fa-f0-9]{2})"),
        "CISCOMAC" => Some(r"(?:(?:[A-Fa-f0-9]{4}\.){2}[A-Fa-f0-9]{4})"),
        "WINDOWSMAC" => Some(r"(?:(?:[A-Fa-f0-9]{2}-){5}[A-Fa-f0-9]{2})"),
        "MAC" => Some(r"(?:%{CISCOMAC}|%{WINDOWSMAC}|%{COMMONMAC})"),
        "EMAILLOCALPART" => Some(
            r"[a-zA-Z0-9!#$%&'*+\-/=?^_{|}~]{1,64}(?:\.[a-zA-Z0-9!#$%&'*+\-/=?^_{|}~]{1,62}){0,63}",
        ),
        "EMAILADDRESS" => Some(r"%{EMAILLOCALPART}@%{HOSTNAME}"),

        // Paths and URIs
        "UNIXPATH" => Some(r"(?:/[\w_%!$@:.,+~-]*)+"),
        "WINPATH" => Some(r"(?:[A-Za-z]+:|\\)(?:\\[^\\?*]*)+"),
        "PATH" => Some(r"(?:%{UNIXPATH}|%{WINPATH})"),
        "URIPROTO" => Some(r"[A-Za-z][A-Za-z0-9+.-]+"),
        "URIHOST" => Some(r"%{IPORHOST}(?::%{POSINT})?"),
        "URIPATH" => Some(r"(?:/[A-Za-z0-9$.+!*'(){},~:;=@#%&_-]*)+"),
        "URIPARAM" => Some(r"\?[A-Za-z0-9$.+!*'|(){},~@#%&/=:;_?<>\[\]-]*"),
        "URIPATHPARAM" => Some(r"%{URIPATH}(?:%{URIPARAM})?"),
        "URI" => Some(r"%{URIPROTO}://(?:%{USER}(?::[^@]*)?@)?(?:%{URIHOST})?(?:%{URIPATHPARAM})?"),

        // Dates and times
        "MONTH" => Some(
            r"\b(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|Jun(?:e)?|Jul(?:y)?|Aug(?:ust)?|Sep(?:tember)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)\b",
        ),
        "MONTHNUM" => Some(r"(?:0?[1-9]|1[0-2])"),
        "MONTHNUM2" => Some(r"(?:0[1-9]|1[0-2])"),
        "MONTHDAY" => Some(r"(?:0[1-9]|[12][0-9]|3[01]|[1-9])"),
        "DAY" => Some(
            r"(?:Mon(?:day)?|Tue(?:sday)?|Wed(?:nesday)?|Thu(?:rsday)?|Fri(?:day)?|Sat(?:urday)?|Sun(?:day)?)",
        ),
        "YEAR" => Some(r"(?:\d\d){1,2}"),
        "HOUR" => Some(r"(?:2[0123]|[01]?[0-9])"),
        "MINUTE" => Some(r"(?:[0-5][0-9])"),
        "SECOND" => Some(r"(?:(?:[0-5]?[0-9]|60)(?:[:.,][0-9]+)?)"),
        "TIME" => Some(r"(?:%{HOUR}:%{MINUTE}(?::%{SECOND})?)"),
        "DATE_US" => Some(r"%{MONTHNUM}[/-]%{MONTHDAY}[/-]%{YEAR}"),
        "DATE_EU" => Some(r"%{MONTHDAY}[./-]%{MONTHNUM}[./-]%{YEAR}"),
        "DATE" => Some(r"(?:%{DATE_US}|%{DATE_EU})"),
        "ISO8601_TIMEZONE" => Some(r"(?:Z|[+-]%{HOUR}(?::?%{MINUTE})?)"),
        "TIMESTAMP_ISO8601" => Some(
            r"%{YEAR}-%{MONTHNUM2}-%{MONTHDAY}[T ]%{HOUR}:?%{MINUTE}(?::?%{SECOND})?(?:%{ISO8601_TIMEZONE})?",
        ),
        "DATESTAMP" => Some(r"%{DATE}[- ]%{TIME}"),
        "TZ" => Some(r"(?:[APMCE][SD]T|UTC|GMT)"),
        "HTTPDATE" => Some(r"%{MONTHDAY}/%{MONTH}/%{YEAR}:%{TIME} %{INT}"),
        "SYSLOGTIMESTAMP" => Some(r"%{MONTH} +%{MONTHDAY} %{TIME}"),

        // Log shapes
        "LOGLEVEL" => Some(
            r"(?:[Aa]lert|ALERT|[Tt]race|TRACE|[Dd]ebug|DEBUG|[Nn]otice|NOTICE|[Ii]nfo(?:rmation)?|INFO(?:RMATION)?|[Ww]arn(?:ing)?|WARN(?:ING)?|[Ee]rr(?:or)?|ERR(?:OR)?|[Cc]rit(?:ical)?|CRIT(?:ICAL)?|[Ff]atal|FATAL|[Ss]evere|SEVERE|[Ee]merg(?:ency)?|EMERG(?:ENCY)?)",
        ),
        "PROG" => Some(r"[\x21-\x5a\x5c\x5e-\x7e]+"),
        "SYSLOGPROG" => Some(r"%{PROG:program}(?:\[%{POSINT:pid}\])?"),
        "SYSLOGFACILITY" => Some(r"<%{NONNEGINT:facility}\.%{NONNEGINT:priority}>"),
        "SYSLOGBASE" => Some(
            r"%{SYSLOGTIMESTAMP:timestamp} (?:%{SYSLOGFACILITY} )?%{IPORHOST:logsource} %{SYSLOGPROG}:",
        ),
        "JAVACLASS" => Some(r"(?:[a-zA-Z$_][a-zA-Z$_0-9]*\.)*[a-zA-Z$_][a-zA-Z$_0-9]*"),
        "COMMONAPACHELOG" => Some(
            r#"%{IPORHOST:clientip} %{USER:ident} %{USER:auth} \[%{HTTPDATE:timestamp}\] "(?:%{WORD:verb} %{NOTSPACE:request}(?: HTTP/%{NUMBER:httpversion})?|%{DATA:rawrequest})" %{NUMBER:response} (?:%{NUMBER:bytes}|-)"#,
        ),
        "COMBINEDAPACHELOG" => Some(r"%{COMMONAPACHELOG} %{QS:referrer} %{QS:agent}"),
        "HTTPMETHOD" => Some(r"(?:GET|POST|PUT|DELETE|PATCH|HEAD|OPTIONS|CONNECT|TRACE)"),
        _ => None,
    }
}

// A line's key=value pairs (`Utils/Log/KeyValueParser.ts`) are read in `ou-network-events`, which
// the syslog normalizer of the probe and of ingest share with the Key=Value Parser processor.
pub use ou_network_events::syslog::key_value::{
    parse_key_value_pairs, resolve_key_value_parser_options, DEFAULT_KEY_VALUE_DELIMITER,
    MAX_KEY_VALUE_DELIMITER_LENGTH, MAX_KEY_VALUE_INPUT_LENGTH, MAX_KEY_VALUE_KEY_LENGTH,
    MAX_KEY_VALUE_PAIRS, MAX_KEY_VALUE_VALUE_LENGTH,
};

/// Log pipeline execution engine.
#[derive(Debug, Default)]
pub struct LogPipelineService;

impl LogPipelineService {
    /// Processes `log` through all enabled pipelines sorted by `sort_order` ascending.
    pub fn process_log(log: &mut LogItemV3, pipelines: &[LogPipeline]) {
        let mut ordered: Vec<&LogPipeline> = pipelines.iter().collect();
        ordered.sort_by_key(|p| p.sort_order);

        for pipeline in ordered {
            let filter = compiled_filter_cached(&pipeline.filter_query, true);
            if !evaluate_filter(log, &filter) {
                continue;
            }
            for proc in &pipeline.processors {
                Self::apply_processor(log, proc);
            }
        }
        log.attribute_keys = log.attributes.keys().cloned().collect();
    }

    fn apply_processor(log: &mut LogItemV3, proc: &LogPipelineProcessor) {
        match proc {
            LogPipelineProcessor::AttributeRemapper {
                source_key,
                target_key,
                preserve_source,
                override_on_conflict,
            } => remap_attribute(
                &mut log.attributes,
                source_key,
                target_key,
                *preserve_source,
                *override_on_conflict,
            ),
            LogPipelineProcessor::SeverityRemapper {
                source_key,
                mappings,
            } => {
                // The attribute's value, whatever its case (`applySeverityRemapper`).
                let Some(source) = log.attributes.get(source_key) else {
                    return;
                };
                let source = source.to_lowercase();
                let Some(mapping) = mappings
                    .iter()
                    .find(|mapping| mapping.match_value.to_lowercase() == source)
                else {
                    return;
                };
                // A severity no log has changes nothing.
                if let Some((text, number)) = normalize_log_severity(&mapping.severity_text) {
                    log.severity_text = text.to_string();
                    log.severity_number = number;
                }
            }
            LogPipelineProcessor::CategoryProcessor {
                target_key,
                categories,
            } => {
                for cat in categories {
                    let f = compiled_filter_cached(&cat.filter_query, true);
                    if evaluate_filter(log, &f) {
                        log.attributes.insert(target_key.clone(), cat.name.clone());
                        break;
                    }
                }
            }
            LogPipelineProcessor::GrokParser {
                source,
                pattern,
                target_prefix,
            } => {
                let pattern = trim_js(pattern);
                let src_val = log.get_field(source_field(source));
                if pattern.is_empty() || src_val.is_empty() {
                    return;
                }
                let Some(compiled) = compiled_grok_cached(pattern) else {
                    return;
                };
                let Some(extracted) = compiled.extract(&src_val) else {
                    return;
                };
                let prefix = normalize_target_prefix(target_prefix.as_deref());
                for (name, value) in extracted {
                    log.attributes.insert(format!("{prefix}{name}"), value);
                }
            }
            LogPipelineProcessor::KeyValueParser {
                source,
                pair_delimiter,
                kv_delimiter,
                target_prefix,
                override_on_conflict,
            } => {
                let src_val = log.get_field(source_field(source));
                if src_val.is_empty() {
                    return;
                }
                let prefix = normalize_target_prefix(target_prefix.as_deref());
                let mut parsed = std::collections::HashSet::new();
                for (k, v) in parse_key_value_pairs(
                    &src_val,
                    pair_delimiter.as_deref(),
                    kv_delimiter.as_deref(),
                ) {
                    let key = format!("{prefix}{k}");
                    // The first value of a key the line repeats; and what the log
                    // already carries, unless told to overwrite it.
                    let repeated = !parsed.insert(key.clone());
                    if repeated || (!override_on_conflict && log.attributes.contains_key(&key)) {
                        continue;
                    }
                    log.attributes.insert(key, v);
                }
            }
        }
    }
}

/// The field a parser reads: the body, unless it names another.
fn source_field(source: &str) -> &str {
    match trim_js(source) {
        "" => "body",
        named => named,
    }
}

/// A parser's prefix as Node makes it a namespace (`normalizeTargetPrefix`):
/// `http` and `status` make `http.status`, while `http_` keeps its own
/// separator, as `.`, `-` and `:` do.
pub fn normalize_target_prefix(target_prefix: Option<&str>) -> String {
    let prefix = trim_js(target_prefix.unwrap_or_default());
    if prefix.is_empty() || prefix.ends_with(['.', '_', '-', ':']) {
        prefix.to_string()
    } else {
        format!("{prefix}.")
    }
}

/// Moves or copies an attribute as Node's remappers do: nothing when the
/// source is not there or, unless told to overwrite, the target is; the
/// source let go unless kept, even when it is the target.
fn remap_attribute(
    attributes: &mut BTreeMap<String, String>,
    source_key: &str,
    target_key: &str,
    preserve_source: bool,
    override_on_conflict: bool,
) {
    let Some(value) = attributes.get(source_key).cloned() else {
        return;
    };
    if !override_on_conflict && attributes.contains_key(target_key) {
        return;
    }
    attributes.insert(target_key.to_string(), value);
    if !preserve_source {
        attributes.remove(source_key);
    }
}

/// The words Node reads a severity's text as beside `TRACE`..`FATAL`, their
/// `2`..`4` steps and slog's offsets (`LOG_SEVERITY_NUMBER_BY_TEXT`).
const LOG_SEVERITY_WORDS: [(&str, i32); 35] = [
    ("FINEST", 1),
    ("VERBOSE", 5),
    ("FINER", 5),
    ("FINE", 6),
    ("CONFIG", 7),
    ("INFORMATION", 9),
    ("INFORMATIONAL", 9),
    ("WARNING", 13),
    ("SEVERE", 17),
    ("DPANIC", 18),
    ("PANIC", 21),
    ("NOTICE", 10),
    ("ERR", 17),
    ("CRIT", 18),
    ("ALERT", 19),
    ("EMERG", 21),
    ("EMERGENCY", 21),
    ("CRITICAL", 21),
    ("TRC", 1),
    ("TRCE", 1),
    ("VRB", 5),
    ("DBG", 5),
    ("DBUG", 5),
    ("INF", 9),
    ("NOTE", 9),
    ("WRN", 13),
    ("EROR", 17),
    ("FAIL", 17),
    ("FTL", 21),
    ("PNC", 21),
    ("TRAC", 1),
    ("DEBU", 5),
    ("ERRO", 17),
    ("FATA", 21),
    ("PANI", 21),
];

/// The severity number Node reads an upper-cased severity text as
/// (`logSeverityNumberFromText`); 0 for none.
pub fn log_severity_number_from_text(upper: &str) -> i32 {
    if let Some((_, number)) = LOG_SEVERITY_WORDS.iter().find(|(word, _)| *word == upper) {
        return *number;
    }
    // TRACE..FATAL, and each one's 2 to 4: its second to fourth steps.
    let levels = [
        ("TRACE", 1),
        ("DEBUG", 5),
        ("INFO", 9),
        ("WARN", 13),
        ("ERROR", 17),
        ("FATAL", 21),
    ];
    for (level, first) in levels {
        for step in 0..4 {
            let word = match step {
                0 => level.to_string(),
                step => format!("{level}{}", step + 1),
            };
            if upper == word {
                return first + step;
            }
        }
    }
    // Slog's DEBUG-4..ERROR+7: the level's offset from INFO's 9.
    let offsets: [(&str, i32, &[i32]); 4] = [
        ("DEBUG", -4, &[-4, -3, -2, -1, 1, 2, 3]),
        ("INFO", 0, &[1, 2, 3]),
        ("WARN", 4, &[1, 2, 3]),
        ("ERROR", 8, &[1, 2, 3, 4, 5, 6, 7]),
    ];
    for (name, level, allowed) in offsets {
        for offset in allowed {
            let sign = if *offset > 0 { "+" } else { "" };
            if upper == format!("{name}{sign}{offset}") {
                return level + offset + 9;
            }
        }
    }
    0
}

/// A severity's text as Node's remapper reads it (`normalizeLogSeverity`):
/// its `LogSeverity` and that severity's number; none for text no log has.
pub fn normalize_log_severity(text: &str) -> Option<(&'static str, i32)> {
    let upper = trim_js(text).to_uppercase();
    if upper == "UNSPECIFIED" {
        return Some(("Unspecified", 0));
    }
    match log_severity_number_from_text(&upper) {
        1..=4 => Some(("Trace", 1)),
        5..=8 => Some(("Debug", 5)),
        9..=12 => Some(("Information", 9)),
        13..=16 => Some(("Warning", 13)),
        17..=20 => Some(("Error", 17)),
        21..=24 => Some(("Fatal", 21)),
        _ => None,
    }
}

// ============================================================================
// 5. TracePipelineService (5 Processors + EntrySpan/LLM Recompute)
// ============================================================================

/// Span name mapping entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanNameMapping {
    /// Exact source value to match.
    pub match_value: String,
    /// New span name.
    pub new_name: String,
}

/// Span status mapping entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanStatusMapping {
    /// Exact source attribute value to match.
    pub match_value: String,
    /// Target OTel status code (`0`, `1`, `2`).
    pub status_code: i32,
    /// Optional target status message.
    pub status_message: Option<String>,
}

/// Span kind mapping entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanKindMapping {
    /// Exact source value to match.
    pub match_value: String,
    /// Target SpanKind string (`"SPAN_KIND_SERVER"`, `"SPAN_KIND_CONSUMER"`, ...).
    pub kind: String,
}

/// All 5 `TracePipelineProcessor` variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "processorType", rename_all = "camelCase")]
pub enum TracePipelineProcessor {
    /// Copies or moves an attribute key.
    AttributeRemapper {
        /// Source key.
        source_key: String,
        /// Target key.
        target_key: String,
        /// Preserve source key.
        preserve_source: bool,
        /// Overwrite target if present.
        override_on_conflict: bool,
    },
    /// Remaps span `name`.
    SpanNameRemapper {
        /// Source attribute key or `"name"`.
        source_key: String,
        /// Exact match mappings.
        mappings: Vec<SpanNameMapping>,
    },
    /// Remaps span `statusCode` / `statusMessage`.
    StatusRemapper {
        /// Source attribute key.
        source_key: String,
        /// Exact match mappings.
        mappings: Vec<SpanStatusMapping>,
    },
    /// Remaps span `kind`.
    SpanKindRemapper {
        /// Source attribute key or `"kind"`.
        source_key: String,
        /// Exact match mappings.
        mappings: Vec<SpanKindMapping>,
    },
    /// Assigns category label to `target_key`.
    CategoryProcessor {
        /// Target attribute key.
        target_key: String,
        /// Ordered category rules.
        categories: Vec<CategoryRule>,
    },
}

/// Ordered trace pipeline definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TracePipeline {
    /// Pipeline ID.
    pub id: String,
    /// Pipeline name.
    pub name: String,
    /// Filter query (empty matches ALL spans).
    pub filter_query: String,
    /// Execution order ascending.
    pub sort_order: i32,
    /// Ordered processors.
    pub processors: Vec<TracePipelineProcessor>,
}

/// Trace pipeline execution engine.
#[derive(Debug, Default)]
pub struct TracePipelineService;

impl TracePipelineService {
    /// Processes `span` through all trace pipelines sorted by `sort_order` ascending,
    /// then recomputes `isEntrySpan`, `llmIssues`, and post-scrub `llmUserMessagePreview`.
    pub fn process_span(
        span: &mut SpanItemV3,
        pipelines: &[TracePipeline],
        price_overrides: &[LlmModelPrice],
    ) {
        let mut ordered: Vec<&TracePipeline> = pipelines.iter().collect();
        ordered.sort_by_key(|p| p.sort_order);

        for pipeline in ordered {
            let filter = compiled_filter_cached(&pipeline.filter_query, true);
            if !evaluate_filter(span, &filter) {
                continue;
            }
            for proc in &pipeline.processors {
                Self::apply_processor(span, proc);
            }
        }
        span.attribute_keys = span.attributes.keys().cloned().collect();
        // Recompute entry span after any SpanKindRemapper change.
        span.is_entry_span = compute_is_entry_span(span.is_root_span, span.kind.as_deref());
        // Extract/recompute all 17 LLM columns (including final statusCode -> llmIssues & post-scrub preview).
        LlmModelPriceService::enrich_span(span, price_overrides);
    }

    fn apply_processor(span: &mut SpanItemV3, proc: &TracePipelineProcessor) {
        match proc {
            TracePipelineProcessor::AttributeRemapper {
                source_key,
                target_key,
                preserve_source,
                override_on_conflict,
            } => remap_attribute(
                &mut span.attributes,
                source_key,
                target_key,
                *preserve_source,
                *override_on_conflict,
            ),
            TracePipelineProcessor::SpanNameRemapper {
                source_key,
                mappings,
            } => {
                // The span's name, or an attribute; nothing without one.
                let src = if source_key == "name" {
                    span.name.clone()
                } else {
                    span.attributes.get(source_key).cloned()
                };
                let Some(src) = src else {
                    return;
                };
                if let Some(m) = mappings.iter().find(|m| m.match_value == src) {
                    span.name = Some(m.new_name.clone());
                }
            }
            TracePipelineProcessor::StatusRemapper {
                source_key,
                mappings,
            } => {
                let Some(src) = span.attributes.get(source_key).cloned() else {
                    return;
                };
                for m in mappings {
                    if m.match_value == src {
                        span.status_code = Some(m.status_code);
                        if let Some(msg) = &m.status_message {
                            span.status_message = Some(msg.clone());
                        }
                        break;
                    }
                }
            }
            TracePipelineProcessor::SpanKindRemapper {
                source_key,
                mappings,
            } => {
                // The span's kind, or an attribute; nothing without one.
                let src = if source_key == "kind" {
                    span.kind.clone()
                } else {
                    span.attributes.get(source_key).cloned()
                };
                let Some(src) = src else {
                    return;
                };
                if let Some(m) = mappings.iter().find(|m| m.match_value == src) {
                    span.kind = Some(m.kind.clone());
                }
            }
            TracePipelineProcessor::CategoryProcessor {
                target_key,
                categories,
            } => {
                for cat in categories {
                    let f = compiled_filter_cached(&cat.filter_query, false);
                    if evaluate_filter(span, &f) {
                        span.attributes.insert(target_key.clone(), cat.name.clone());
                        break;
                    }
                }
            }
        }
    }
}

// ============================================================================
// 6. MetricPipelineRuleService (Service-Scoped Before Project-Wide, All 8 Types)
// ============================================================================

/// All 8 `MetricPipelineRuleType` variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricPipelineRuleType {
    /// Keep only matching rows; drop non-matching rows.
    Filter,
    /// Drop matching rows.
    Drop,
    /// Keep `sample_percentage`% of matching rows.
    Sample,
    /// Rename metric name (forbids reserved OneUptime prefixes!).
    RenameMetric,
    /// Rename attribute key (`rename_from_key` -> `rename_to_key`).
    RenameAttribute,
    /// Add or overwrite attribute (`add_attribute_key` = `add_attribute_value`).
    AddAttribute,
    /// Remove attribute (`add_attribute_key`).
    RemoveAttribute,
    /// Redact attribute (`add_attribute_key` = `redact_replacement`).
    RedactAttribute,
}

/// Filter combinator (`All` = AND, `Any` = OR).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MetricFilterCombinator {
    /// All conditions must match.
    #[default]
    All,
    /// Any condition may match.
    Any,
}

/// Target field of a metric pipeline filter condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricFilterCheckOn {
    /// Metric name (`row.name`).
    MetricName,
    /// Specific attribute value (`row.attributes[attribute_key]`).
    Attribute,
}

/// Condition operator for a metric pipeline filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricFilterConditionType {
    /// Exact equality.
    Equals,
    /// Inequality.
    NotEquals,
    /// Substring match.
    Contains,
    /// Linear-time `regex-automata` match.
    MatchesRegex,
    /// Negated linear-time regex match.
    DoesNotMatchRegex,
    /// Attribute key exists.
    IsPresent,
    /// Attribute key absent.
    IsNotPresent,
    /// Attribute value is empty or absent.
    IsEmpty,
    /// Attribute value is present and non-empty.
    IsNotEmpty,
    /// The text does not hold the value.
    NotContains,
    /// The text starts with the value.
    StartsWith,
    /// The text ends with the value.
    EndsWith,
    /// The text holds what the built-in scrub pattern the value names finds
    /// (email, creditCard, ssn, phoneNumber, ipAddress, postalCode, coordinates).
    MatchesPatternType,
    /// A check or condition Node does not know: never holds.
    Never,
}

/// Single filter predicate on a `MetricPipelineRule`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricRuleFilter {
    /// Check metric name or an attribute.
    pub check_on: MetricFilterCheckOn,
    /// Attribute key (when `check_on == Attribute`).
    pub attribute_key: Option<String>,
    /// Condition type.
    pub condition_type: MetricFilterConditionType,
    /// Comparison value or regex pattern.
    pub value: Option<String>,
}

/// Configured metric pipeline rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricPipelineRule {
    /// Rule ID.
    pub id: String,
    /// Optional service ID scope (`Some` = service-scoped, runs BEFORE project-wide rules).
    pub service_id: Option<String>,
    /// Rule type.
    pub rule_type: MetricPipelineRuleType,
    /// Filter combinator (`All` or `Any`).
    pub filter_condition: MetricFilterCombinator,
    /// Filter predicates (empty matches all rows).
    pub filters: Vec<MetricRuleFilter>,
    /// Source key for `RenameAttribute`.
    pub rename_from_key: Option<String>,
    /// Target name/key for `RenameMetric` or `RenameAttribute`.
    pub rename_to_key: Option<String>,
    /// Attribute key for `AddAttribute`, `RemoveAttribute`, `RedactAttribute`.
    pub add_attribute_key: Option<String>,
    /// Attribute value for `AddAttribute`.
    pub add_attribute_value: Option<String>,
    /// Replacement string for `RedactAttribute` (defaults to `[REDACTED]`).
    pub redact_replacement: Option<String>,
    /// Percentage to keep for `Sample` (defaults to 100).
    pub sample_percentage: Option<f64>,
    /// Evaluation order ascending within tier.
    pub sort_order: i32,
}

/// Returns `true` if `metric_name` begins with a reserved OneUptime prefix,
/// lowercased and trimmed as JavaScript does - except that Node's
/// session-replay check does not trim.
pub fn is_reserved_metric_name(metric_name: &str) -> bool {
    let lower = metric_name.to_lowercase();
    let trimmed = lower.trim_matches(is_js_space);
    RESERVED_METRIC_PREFIXES.iter().any(|prefix| {
        let name = if *prefix == SESSION_REPLAY_METRIC_PREFIX {
            lower.as_str()
        } else {
            trimmed
        };
        name.starts_with(prefix)
    })
}

/// Metric pipeline rule engine (service-scoped rules before project-wide rules).
#[derive(Debug, Default)]
pub struct MetricPipelineRuleService;

impl MetricPipelineRuleService {
    /// Applies all applicable rules to `row`. Returns `Some(row)` if surviving,
    /// or `None` if dropped (including when the rules leave it renamed into a
    /// reserved OneUptime prefix).
    pub fn apply_rules<F: FnMut() -> f64>(
        row: MetricItemV3,
        all_rules: &[MetricPipelineRule],
        mut random_unit_fn: F,
    ) -> Option<MetricItemV3> {
        Self::apply_rules_with(row, all_rules, &mut random_unit_fn)
    }

    fn apply_rules_with(
        mut row: MetricItemV3,
        all_rules: &[MetricPipelineRule],
        random_unit_fn: &mut dyn FnMut() -> f64,
    ) -> Option<MetricItemV3> {
        let original_name = row.name.clone();

        let mut service_rules: Vec<&MetricPipelineRule> = all_rules
            .iter()
            .filter(|r| r.service_id.as_deref() == Some(row.primary_entity_id.as_str()))
            .collect();
        service_rules.sort_by_key(|r| r.sort_order);

        let mut project_rules: Vec<&MetricPipelineRule> = all_rules
            .iter()
            .filter(|r| r.service_id.as_deref().is_none_or(str::is_empty))
            .collect();
        project_rules.sort_by_key(|r| r.sort_order);

        let mut dirty_keys = false;
        for rule in service_rules.into_iter().chain(project_rules) {
            row = Self::apply_one(row, rule, &mut dirty_keys, random_unit_fn)?;
        }

        if row.name != original_name && is_reserved_metric_name(&row.name) {
            return None;
        }

        if dirty_keys {
            // In JavaScript's order: by UTF-16 code unit.
            let mut keys: Vec<String> = row.attributes.keys().cloned().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            row.attribute_keys = keys;
        }
        Some(row)
    }

    fn apply_one(
        mut row: MetricItemV3,
        rule: &MetricPipelineRule,
        dirty_keys: &mut bool,
        random_unit_fn: &mut dyn FnMut() -> f64,
    ) -> Option<MetricItemV3> {
        if !Self::matches_rule(&row, rule) {
            // A filter keeps only the rows it matches; any other rule leaves
            // the rest as they are.
            return (rule.rule_type != MetricPipelineRuleType::Filter).then_some(row);
        }

        match rule.rule_type {
            MetricPipelineRuleType::Filter => Some(row),
            MetricPipelineRuleType::Drop => None,
            MetricPipelineRuleType::Sample => {
                let pct = rule.sample_percentage.unwrap_or(100.0);
                if random_unit_fn() * 100.0 >= pct {
                    None
                } else {
                    Some(row)
                }
            }
            MetricPipelineRuleType::RenameMetric => {
                if let Some(to) = rule.rename_to_key.as_deref().filter(|s| !s.is_empty()) {
                    row.name = to.to_string();
                }
                Some(row)
            }
            MetricPipelineRuleType::RenameAttribute => {
                if let (Some(from), Some(to)) = (
                    rule.rename_from_key.as_deref().filter(|s| !s.is_empty()),
                    rule.rename_to_key.as_deref().filter(|s| !s.is_empty()),
                ) {
                    // Written under the new key, then the old one let go: a rule
                    // that renames a key to itself removes it, as Node's does.
                    if let Some(val) = row.attributes.get(from).cloned() {
                        row.attributes.insert(to.to_string(), val);
                        row.attributes.remove(from);
                        *dirty_keys = true;
                    }
                }
                Some(row)
            }
            MetricPipelineRuleType::AddAttribute => {
                if let Some(key) = rule.add_attribute_key.as_deref().filter(|s| !s.is_empty()) {
                    row.attributes.insert(
                        key.to_string(),
                        rule.add_attribute_value.clone().unwrap_or_default(),
                    );
                    *dirty_keys = true;
                }
                Some(row)
            }
            MetricPipelineRuleType::RemoveAttribute => {
                if let Some(key) = rule.add_attribute_key.as_deref().filter(|s| !s.is_empty()) {
                    if row.attributes.remove(key).is_some() {
                        *dirty_keys = true;
                    }
                }
                Some(row)
            }
            MetricPipelineRuleType::RedactAttribute => {
                if let Some(key) = rule.add_attribute_key.as_deref().filter(|s| !s.is_empty()) {
                    if let Some(slot) = row.attributes.get_mut(key) {
                        *slot = rule
                            .redact_replacement
                            .clone()
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| SCRUB_REDACTED_TEXT.to_string());
                    }
                }
                Some(row)
            }
        }
    }

    fn matches_rule(row: &MetricItemV3, rule: &MetricPipelineRule) -> bool {
        if rule.filters.is_empty() {
            return true;
        }
        match rule.filter_condition {
            MetricFilterCombinator::All => rule
                .filters
                .iter()
                .all(|f| Self::eval_condition(row, f, rule.rule_type)),
            MetricFilterCombinator::Any => rule
                .filters
                .iter()
                .any(|f| Self::eval_condition(row, f, rule.rule_type)),
        }
    }

    /// Whether a filter holds for a row, as Node's `evaluateFilter` asks it.
    fn eval_condition(
        row: &MetricItemV3,
        filter: &MetricRuleFilter,
        rule_type: MetricPipelineRuleType,
    ) -> bool {
        use MetricFilterConditionType as Condition;
        // The value asked of, and the key of the attribute holding it.
        let (val, key) = match filter.check_on {
            MetricFilterCheckOn::MetricName => (row.name.as_str(), None),
            MetricFilterCheckOn::Attribute => {
                let Some(key) = filter
                    .attribute_key
                    .as_deref()
                    .map(trim_js)
                    .filter(|s| !s.is_empty())
                else {
                    return false;
                };
                let value = row.attributes.get(key);
                match filter.condition_type {
                    Condition::IsPresent => return value.is_some(),
                    Condition::IsNotPresent => return value.is_none(),
                    Condition::IsEmpty => return value.is_none_or(String::is_empty),
                    Condition::IsNotEmpty => return value.is_some_and(|v| !v.is_empty()),
                    _ => {}
                }
                let Some(value) = value else {
                    return false;
                };
                (value.as_str(), Some(key))
            }
        };
        let target = filter.value.as_deref().unwrap_or("");
        match filter.condition_type {
            Condition::Equals => val == target,
            Condition::NotEquals => val != target,
            Condition::Contains => val.contains(target),
            Condition::NotContains => !val.contains(target),
            Condition::StartsWith => val.starts_with(target),
            Condition::EndsWith => val.ends_with(target),
            Condition::MatchesRegex | Condition::DoesNotMatchRegex => {
                let Some(re) = compile_metric_filter_regex(target) else {
                    return false;
                };
                let matched = re.test(val)
                    || (filter.condition_type == Condition::MatchesRegex
                        && is_hiding_metric_rule_type(rule_type)
                        && matches_in_other_readings(&re, val));
                if filter.condition_type == Condition::MatchesRegex {
                    matched
                } else {
                    !matched
                }
            }
            Condition::MatchesPatternType => builtin_pattern_holds(target, val, key),
            // Asked of a metric's name, which is always there, Node compares
            // none of these.
            Condition::IsPresent
            | Condition::IsNotPresent
            | Condition::IsEmpty
            | Condition::IsNotEmpty
            | Condition::Never => false,
        }
    }
}

/// Maximum number of metric filter regex patterns memoized per process
/// (matching Node's `MetricPipelineEngine` `REGEX_MEMO_MAX_ENTRIES`).
const METRIC_REGEX_CACHE_MAX_ENTRIES: usize = 1000;

/// Maximum length of an invalid pattern stored directly in the memo table
/// (matching Node's `REGEX_MEMO_MAX_KEY_LENGTH`).
const METRIC_REGEX_INVALID_CACHE_MAX_KEY_LEN: usize = 1000;

/// Compiles and caches a `MetricPipelineRuleService` regex filter with Node's
/// `getLinearRegExp` semantics (`ou_model_hooks::linear_pattern::linear_regexp`),
/// supporting JS lookaheads, lookbehinds, and inline modifier groups while
/// rejecting backreferences and oversized patterns.
fn compile_metric_filter_regex(pattern: &str) -> Option<Arc<JsRegExp>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<JsRegExp>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let invalid_key = |pat: &str| -> String {
        if pat.len() <= METRIC_REGEX_INVALID_CACHE_MAX_KEY_LEN {
            pat.to_string()
        } else {
            let prefix: String = pat
                .chars()
                .take(METRIC_REGEX_INVALID_CACHE_MAX_KEY_LEN)
                .collect();
            format!("{}\0{prefix}", pat.len())
        }
    };
    {
        let guard = cache.lock();
        if let Some(entry) = guard.get(pattern) {
            return entry.clone();
        }
        if pattern.len() > METRIC_REGEX_INVALID_CACHE_MAX_KEY_LEN {
            let key = invalid_key(pattern);
            if let Some(entry @ None) = guard.get(&key) {
                return entry.clone();
            }
        }
    }
    let compiled = match linear_regexp(pattern, "") {
        Ok(re) => Some(re),
        Err(err) => {
            tracing::warn!(
                pattern_len = pattern.len(),
                reason = ?err,
                "MetricPipelineRuleService: invalid or non-linear regex filter pattern (treating as non-matching)"
            );
            None
        }
    };
    let mut guard = cache.lock();
    if guard.len() >= METRIC_REGEX_CACHE_MAX_ENTRIES {
        guard.clear();
    }
    let key = if compiled.is_some() {
        pattern.to_string()
    } else {
        invalid_key(pattern)
    };
    guard.insert(key, compiled.clone());
    compiled
}

/// Rule types that hide matched telemetry (`HIDING_RULE_TYPES` in Node's
/// `MetricPipelineEngine`): a `MatchesRegex` filter on these also tests
/// alternate readings (`TextReadings`), matching Data Security scrub rules.
fn is_hiding_metric_rule_type(rule_type: MetricPipelineRuleType) -> bool {
    matches!(
        rule_type,
        MetricPipelineRuleType::Drop
            | MetricPipelineRuleType::RedactAttribute
            | MetricPipelineRuleType::RemoveAttribute
    )
}

/// Whether `re` matches `value` in any alternate reading (`matchesInOtherReadings`
/// in Node's `MetricPipelineEngine`: percent-decoded, `+`-as-space, non-ASCII
/// digits, fullwidth forms and letters).
fn matches_in_other_readings(re: &JsRegExp, value: &str) -> bool {
    if !may_read_otherwise(value) {
        return false;
    }
    let units = JsString::from(value);
    let readings = TextReadings::new(units.as_js());
    let every = readings.readings_for(ReadingNeeds::EVERY);
    for reading in every.iter().skip(1) {
        let text = reading.text().to_string();
        if re.test(&text) {
            return true;
        }
    }
    false
}

/// Whether a value holds what the built-in scrub pattern `pattern_type` names finds
/// (`holdsPatternType`): the very finder a log or trace scrub rule of that type runs - what Data
/// Security calls an IP address, an email address, a card number, a phone number, a Social
/// Security number, a postal code or a precise location, found by its own detectors in every
/// reading they read (#10934, #10935, #10936, #10960, #11112, #11502) - a national number or nine
/// digits beside the word that names them (#11114), or under an attribute whose key names them, as
/// a log or trace rule reads one (`key`, #11383): `02012345678` under `user.phone`. A value that
/// names no such pattern type, and an empty value, match nothing.
fn builtin_pattern_holds(pattern_type: &str, value: &str, key: Option<&str>) -> bool {
    let pattern_type = match pattern_type {
        "email" => ScrubPatternType::Email,
        "creditCard" => ScrubPatternType::CreditCard,
        "ssn" => ScrubPatternType::Ssn,
        "phoneNumber" => ScrubPatternType::PhoneNumber,
        "ipAddress" => ScrubPatternType::IpAddress,
        "postalCode" => ScrubPatternType::PostalCode,
        "coordinates" => ScrubPatternType::Coordinates,
        _ => return false,
    };
    if value.is_empty() {
        return false;
    }
    built_in_finder(pattern_type).is_some_and(|finder| {
        let hinted = finder.reads_under_key()
            && key.is_some_and(|key| does_key_name(key, finder.data_type_id()));
        !finder.find(value, hinted).is_empty()
    })
}

// ============================================================================
// 7. LlmModelPriceService & 17-Column OTel GenAI Span Extraction
// ============================================================================

/// Model pricing entry (USD per 1,000,000 tokens).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmModelPrice {
    /// Lowercase normalized model prefix (e.g. `"gpt-4o-mini"`, `"claude-sonnet-4-5"`).
    pub model_prefix: String,
    /// Input price USD / 1M tokens.
    pub input_price_per_million: f64,
    /// Output price USD / 1M tokens.
    pub output_price_per_million: f64,
    /// Optional prompt-cache read price USD / 1M tokens.
    pub cache_read_price_per_million: Option<f64>,
    /// Optional prompt-cache write price USD / 1M tokens.
    pub cache_write_price_per_million: Option<f64>,
}

/// JavaScript's `text.trim().toLowerCase()`.
fn js_lowercase_trim(text: &str) -> String {
    text.trim_matches(is_js_space).to_lowercase()
}

/// A string's length as JavaScript counts it, in UTF-16 units.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn push_unique(cands: &mut Vec<String>, cand: String) {
    if !cands.contains(&cand) {
        cands.push(cand);
    }
}

const ROUTING_PREFIX_TOKENS: &[&str] = &[
    "us",
    "eu",
    "apac",
    "jp",
    "au",
    "global",
    "anthropic",
    "openai",
    "google",
    "meta",
    "amazon",
    "mistral",
    "mistralai",
    "cohere",
    "ai21",
    "deepseek",
    "xai",
    "azure",
    "models",
];

/// Built-in LLM list-price catalog matching `LlmCostCatalog.ts`.
pub fn builtin_llm_pricing_catalog() -> &'static [LlmModelPrice] {
    static CATALOG: OnceLock<Vec<LlmModelPrice>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        vec![
            // OpenAI
            LlmModelPrice {
                model_prefix: "gpt-5.4-pro".into(),
                input_price_per_million: 30.0,
                output_price_per_million: 180.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5.4-mini".into(),
                input_price_per_million: 0.75,
                output_price_per_million: 4.5,
                cache_read_price_per_million: Some(0.075),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5.4-nano".into(),
                input_price_per_million: 0.2,
                output_price_per_million: 1.25,
                cache_read_price_per_million: Some(0.02),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5.4".into(),
                input_price_per_million: 2.5,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.25),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5-mini".into(),
                input_price_per_million: 0.25,
                output_price_per_million: 2.0,
                cache_read_price_per_million: Some(0.025),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5-nano".into(),
                input_price_per_million: 0.05,
                output_price_per_million: 0.4,
                cache_read_price_per_million: Some(0.005),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-5".into(),
                input_price_per_million: 1.25,
                output_price_per_million: 10.0,
                cache_read_price_per_million: Some(0.125),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4.1-mini".into(),
                input_price_per_million: 0.4,
                output_price_per_million: 1.6,
                cache_read_price_per_million: Some(0.1),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4.1-nano".into(),
                input_price_per_million: 0.1,
                output_price_per_million: 0.4,
                cache_read_price_per_million: Some(0.025),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4.1".into(),
                input_price_per_million: 2.0,
                output_price_per_million: 8.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4o-mini".into(),
                input_price_per_million: 0.15,
                output_price_per_million: 0.6,
                cache_read_price_per_million: Some(0.075),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4o-2024-05-13".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4o".into(),
                input_price_per_million: 2.5,
                output_price_per_million: 10.0,
                cache_read_price_per_million: Some(1.25),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4-turbo".into(),
                input_price_per_million: 10.0,
                output_price_per_million: 30.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-4".into(),
                input_price_per_million: 30.0,
                output_price_per_million: 60.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gpt-3.5-turbo".into(),
                input_price_per_million: 0.5,
                output_price_per_million: 1.5,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "o3-mini".into(),
                input_price_per_million: 1.1,
                output_price_per_million: 4.4,
                cache_read_price_per_million: Some(0.55),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "o3".into(),
                input_price_per_million: 2.0,
                output_price_per_million: 8.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "o4-mini".into(),
                input_price_per_million: 1.1,
                output_price_per_million: 4.4,
                cache_read_price_per_million: Some(0.275),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "text-embedding-3-small".into(),
                input_price_per_million: 0.02,
                output_price_per_million: 0.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "text-embedding-3-large".into(),
                input_price_per_million: 0.13,
                output_price_per_million: 0.0,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            // Anthropic
            LlmModelPrice {
                model_prefix: "claude-opus-5".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 25.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: Some(6.25),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4-8".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 25.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: Some(6.25),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4-7".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 25.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: Some(6.25),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4-6".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 25.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: Some(6.25),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4-5".into(),
                input_price_per_million: 5.0,
                output_price_per_million: 25.0,
                cache_read_price_per_million: Some(0.5),
                cache_write_price_per_million: Some(6.25),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4-1".into(),
                input_price_per_million: 15.0,
                output_price_per_million: 75.0,
                cache_read_price_per_million: Some(1.5),
                cache_write_price_per_million: Some(18.75),
            },
            LlmModelPrice {
                model_prefix: "claude-opus-4".into(),
                input_price_per_million: 15.0,
                output_price_per_million: 75.0,
                cache_read_price_per_million: Some(1.5),
                cache_write_price_per_million: Some(18.75),
            },
            LlmModelPrice {
                model_prefix: "claude-sonnet-4-6".into(),
                input_price_per_million: 3.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.3),
                cache_write_price_per_million: Some(3.75),
            },
            LlmModelPrice {
                model_prefix: "claude-sonnet-4-5".into(),
                input_price_per_million: 3.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.3),
                cache_write_price_per_million: Some(3.75),
            },
            LlmModelPrice {
                model_prefix: "claude-sonnet-4".into(),
                input_price_per_million: 3.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.3),
                cache_write_price_per_million: Some(3.75),
            },
            LlmModelPrice {
                model_prefix: "claude-haiku-4-5".into(),
                input_price_per_million: 1.0,
                output_price_per_million: 5.0,
                cache_read_price_per_million: Some(0.1),
                cache_write_price_per_million: Some(1.25),
            },
            LlmModelPrice {
                model_prefix: "claude-3-7-sonnet".into(),
                input_price_per_million: 3.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.3),
                cache_write_price_per_million: Some(3.75),
            },
            LlmModelPrice {
                model_prefix: "claude-3-5-sonnet".into(),
                input_price_per_million: 3.0,
                output_price_per_million: 15.0,
                cache_read_price_per_million: Some(0.3),
                cache_write_price_per_million: Some(3.75),
            },
            LlmModelPrice {
                model_prefix: "claude-3-5-haiku".into(),
                input_price_per_million: 0.8,
                output_price_per_million: 4.0,
                cache_read_price_per_million: Some(0.08),
                cache_write_price_per_million: Some(1.0),
            },
            // Google Gemini
            LlmModelPrice {
                model_prefix: "gemini-2.5-pro".into(),
                input_price_per_million: 1.25,
                output_price_per_million: 10.0,
                cache_read_price_per_million: Some(0.125),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gemini-2.5-flash".into(),
                input_price_per_million: 0.3,
                output_price_per_million: 2.5,
                cache_read_price_per_million: Some(0.03),
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "gemini-2.0-flash".into(),
                input_price_per_million: 0.1,
                output_price_per_million: 0.4,
                cache_read_price_per_million: Some(0.025),
                cache_write_price_per_million: None,
            },
            // Meta Llama
            LlmModelPrice {
                model_prefix: "llama-3.3-70b".into(),
                input_price_per_million: 0.72,
                output_price_per_million: 0.72,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
            LlmModelPrice {
                model_prefix: "llama-3.1-8b".into(),
                input_price_per_million: 0.22,
                output_price_per_million: 0.22,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            },
        ]
    })
}

/// LLM model pricing lookup and 17-column GenAI span extractor.
#[derive(Debug, Default)]
pub struct LlmModelPriceService;

impl LlmModelPriceService {
    /// Expands a decorated model ID (`us.anthropic.claude-3-5-sonnet-20241022-v2:0`,
    /// `models/gemini-2.5-pro`, `anthropic/claude-sonnet-4.5`) into normalized
    /// candidates, as Node's `normalizedCandidates` does - except that a
    /// dotted Claude ID is dashed here where Node canonicalizes it with
    /// `ClaudeModelId` (not ported).
    pub fn normalized_candidates(model: &str) -> Vec<String> {
        let norm = js_lowercase_trim(model);
        if norm.is_empty() {
            return Vec::new();
        }
        let mut cands = vec![norm.clone()];
        let last_seg = norm
            .rsplit_once('/')
            .map_or(norm.as_str(), |(_, last)| last);
        if !last_seg.is_empty() {
            push_unique(&mut cands, last_seg.to_string());
        }
        for base in cands.clone() {
            let mut rem = base.as_str();
            while let Some(dot) = rem.find('.').filter(|&dot| dot > 0) {
                if !ROUTING_PREFIX_TOKENS.contains(&&rem[..dot]) {
                    break;
                }
                rem = &rem[dot + 1..];
                if !rem.is_empty() {
                    push_unique(&mut cands, rem.to_string());
                }
            }
        }
        // Normalize dotted Claude 4.x minor version (e.g. `claude-sonnet-4.5` -> `claude-sonnet-4-5`)
        for c in cands.clone() {
            if c.starts_with("claude-") && c.contains('.') {
                push_unique(&mut cands, c.replace('.', "-"));
            }
        }
        cands
    }

    /// Word-boundary & later-version guard for built-in catalog entries:
    /// `"gpt-5"` matches `"gpt-5"` / `"gpt-5-20250807"` but NEVER `"gpt-5.4"` or `"gpt-5-mini"`.
    pub fn builtin_prefix_matches(prefix: &str, candidate: &str) -> bool {
        if prefix.is_empty() || !candidate.starts_with(prefix) {
            return false;
        }
        let rest = &candidate[prefix.len()..];
        if rest.is_empty() {
            return true;
        }
        // Continues the same word? (e.g. "gpt-4" vs "gpt-4o")
        if rest
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        {
            return false;
        }
        // Prefix ends in a digit and rest starts with a minor version `.N` or `-1..99` (not date/0-prefixed)?
        let ends_digit = prefix.as_bytes().last().is_some_and(u8::is_ascii_digit);
        if ends_digit {
            if rest.starts_with('.') && rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
                return false;
            }
            if let Some(after_dash) = rest.strip_prefix('-') {
                let digits_len = after_dash.bytes().take_while(u8::is_ascii_digit).count();
                if (1..=2).contains(&digits_len)
                    && !after_dash.starts_with('0')
                    && after_dash
                        .as_bytes()
                        .get(digits_len)
                        .is_none_or(|b| !b.is_ascii_alphanumeric())
                {
                    return false;
                }
            }
        }
        true
    }

    /// Finds the best price entry across project custom overrides and the
    /// built-in catalog, as Node's `findPriceForModel`: the longest prefix
    /// wins (in UTF-16 units); on equal length, a project override beats a
    /// built-in entry.
    pub fn find_price(model: &str, overrides: &[LlmModelPrice]) -> Option<LlmModelPrice> {
        let overrides = Self::sanitize_overrides(overrides);
        let mut best: Option<(&LlmModelPrice, bool)> = None;
        for cand in Self::normalized_candidates(model) {
            for entry in &overrides {
                if cand.starts_with(&entry.model_prefix)
                    && best.is_none_or(|(b, is_override)| {
                        let (len, best_len) =
                            (utf16_len(&entry.model_prefix), utf16_len(&b.model_prefix));
                        len > best_len || (len == best_len && !is_override)
                    })
                {
                    best = Some((entry, true));
                }
            }
            for entry in builtin_llm_pricing_catalog() {
                if Self::builtin_prefix_matches(&entry.model_prefix, &cand)
                    && best.is_none_or(|(b, _)| {
                        utf16_len(&entry.model_prefix) > utf16_len(&b.model_prefix)
                    })
                {
                    best = Some((entry, false));
                }
            }
        }
        best.map(|(price, _)| price.clone())
    }

    /// Node's `sanitizeOverrides`: an override keeps its prefix, trimmed and
    /// lowercased, and its input and output prices if both are finite and
    /// not negative - and nothing else, so its cached tokens are priced as
    /// input.
    fn sanitize_overrides(overrides: &[LlmModelPrice]) -> Vec<LlmModelPrice> {
        let usable = |price: f64| price.is_finite() && price >= 0.0;
        overrides
            .iter()
            .map(|ov| LlmModelPrice {
                model_prefix: js_lowercase_trim(&ov.model_prefix),
                input_price_per_million: ov.input_price_per_million,
                output_price_per_million: ov.output_price_per_million,
                cache_read_price_per_million: None,
                cache_write_price_per_million: None,
            })
            .filter(|ov| {
                !ov.model_prefix.is_empty()
                    && usable(ov.input_price_per_million)
                    && usable(ov.output_price_per_million)
            })
            .collect()
    }

    /// Computes estimated USD cost rounded to 8 decimal places, or `None` if model unknown/0 tokens.
    pub fn compute_cost_usd(
        model: &str,
        input_tokens: i32,
        output_tokens: i32,
        cache_read_tokens: i32,
        cache_write_tokens: i32,
        overrides: &[LlmModelPrice],
    ) -> Option<f64> {
        let cr = cache_read_tokens.max(0) as f64;
        let cw = cache_write_tokens.max(0) as f64;
        let out = output_tokens.max(0) as f64;
        let prompt = (input_tokens.max(0) as f64).max(cr + cw);
        if prompt == 0.0 && out == 0.0 {
            return None;
        }
        let price = Self::find_price(model, overrides)?;
        let uncached = (prompt - cr - cw).max(0.0);
        let cr_rate = price
            .cache_read_price_per_million
            .unwrap_or(price.input_price_per_million);
        let cw_rate = price
            .cache_write_price_per_million
            .unwrap_or(price.input_price_per_million);
        let cost = (uncached * price.input_price_per_million
            + cr * cr_rate
            + cw * cw_rate
            + out * price.output_price_per_million)
            / 1_000_000.0;
        Some((cost * 1e8).round() / 1e8)
    }

    /// Extracts and populates all 17 OTel GenAI LLM columns on `span`.
    pub fn enrich_span(span: &mut SpanItemV3, overrides: &[LlmModelPrice]) {
        let attrs = &span.attributes;

        let raw_system = first_attr(
            attrs,
            &[
                "gen_ai.system",
                "gen_ai.provider.name",
                "llm.system",
                "llm.provider",
            ],
        );
        let operation = first_attr(
            attrs,
            &[
                "gen_ai.operation.name",
                "llm.request.type",
                "openinference.span.kind",
            ],
        );
        let mut req_model = first_attr(
            attrs,
            &[
                "gen_ai.request.model",
                "llm.model_name",
                "llm.request.model",
            ],
        );
        let resp_model = first_attr(attrs, &["gen_ai.response.model", "llm.response.model"]);
        if req_model.is_empty() && !resp_model.is_empty() {
            req_model = resp_model.clone();
        }
        let agent_name = first_attr(attrs, &["gen_ai.agent.name", "agent.name"]);
        let tool_name = first_attr(attrs, &["gen_ai.tool.name", "tool.name"]);

        if !is_llm_span_attributes(attrs) {
            span.is_llm_span = false;
            return;
        }

        let system = normalize_llm_provider(
            &raw_system,
            &[
                attrs
                    .get("server.address")
                    .map(String::as_str)
                    .unwrap_or(""),
                attrs
                    .get("gen_ai.openai.api_base")
                    .map(String::as_str)
                    .unwrap_or(""),
            ],
        );

        // Match Node's `LlmTokenUsageUtil.read` (`packages/Common/Types/Telemetry/LlmTokenUsage.ts`):
        // - Standard OTel GenAI / LLM conventions first.
        // - When the span names its model or provider and carries no convention input/output count,
        //   read Claude Code traces-beta bare usage keys (`input_tokens`, `output_tokens`,
        //   `cache_read_tokens`, `cache_creation_tokens`), whose `input_tokens` excludes cached tokens.
        // - Whenever cached tokens were left out of `input_tokens` (Claude Code keys, or
        //   `cache_read + cache_write > input_count`), add them into `input_tokens`.
        let mut raw_cache_read = first_i32(
            attrs,
            &[
                "gen_ai.usage.cache_read.input_tokens",
                "gen_ai.usage.cache_read_input_tokens",
                "llm.token_count.prompt_details.cache_read",
            ],
        );
        let mut raw_cache_write = first_i32(
            attrs,
            &[
                "gen_ai.usage.cache_write.input_tokens",
                "gen_ai.usage.cache_creation.input_tokens",
                "gen_ai.usage.cache_creation_input_tokens",
                "llm.token_count.prompt_details.cache_write",
            ],
        );
        let mut raw_input = first_i32(
            attrs,
            &[
                "gen_ai.usage.input_tokens",
                "gen_ai.usage.prompt_tokens",
                "llm.token_count.prompt",
                "llm.usage.prompt_tokens",
            ],
        );
        let mut raw_output = first_i32(
            attrs,
            &[
                "gen_ai.usage.output_tokens",
                "gen_ai.usage.completion_tokens",
                "llm.token_count.completion",
                "llm.usage.completion_tokens",
            ],
        );
        let reported_total = first_i32(
            attrs,
            &[
                "gen_ai.usage.total_tokens",
                "llm.token_count.total",
                "llm.usage.total_tokens",
            ],
        );

        let names_model_or_provider =
            !raw_system.is_empty() || !req_model.is_empty() || !resp_model.is_empty();
        let mut cached_tokens_apart = false;
        if names_model_or_provider
            && raw_input.unwrap_or(0).max(0) == 0
            && raw_output.unwrap_or(0).max(0) == 0
        {
            let cc_input = first_i32(attrs, &["input_tokens"]);
            let cc_output = first_i32(attrs, &["output_tokens"]);
            let cc_cache_read = first_i32(attrs, &["cache_read_tokens"]);
            let cc_cache_write = first_i32(attrs, &["cache_creation_tokens"]);
            if cc_input.is_some()
                || cc_output.is_some()
                || cc_cache_read.is_some()
                || cc_cache_write.is_some()
            {
                raw_input = cc_input.or(raw_input);
                raw_output = cc_output.or(raw_output);
                raw_cache_read = cc_cache_read;
                raw_cache_write = cc_cache_write;
                cached_tokens_apart = true;
            }
        }

        let input_count = raw_input.unwrap_or(0).max(0);
        let output_tokens = raw_output.unwrap_or(0).max(0);
        let raw_cr = raw_cache_read.unwrap_or(0).max(0);
        let raw_cw = raw_cache_write.unwrap_or(0).max(0);
        let cached_tokens = raw_cr.saturating_add(raw_cw);
        if cached_tokens > input_count {
            cached_tokens_apart = true;
        }
        let input_tokens = if cached_tokens_apart {
            input_count.saturating_add(cached_tokens)
        } else {
            input_count
        };
        let cache_read = raw_cr.min(input_tokens);
        let cache_write = raw_cw.min(input_tokens.saturating_sub(cache_read));
        let derived_total = input_tokens.saturating_add(output_tokens);
        let total_count = reported_total.unwrap_or(0).max(0);
        let total_tokens = if total_count > 0 {
            if cached_tokens_apart {
                total_count.max(derived_total)
            } else {
                total_count
            }
        } else {
            derived_total
        };

        let reported_cost = first_f64(
            attrs,
            &[
                "gen_ai.usage.cost",
                "gen_ai.usage.cost_usd",
                "gen_ai.usage.total_cost",
                "llm.usage.total_cost",
                "gen_ai.cost.total_cost",
                "litellm.cost.total",
            ],
        );

        let model_for_pricing = if !resp_model.is_empty() {
            resp_model.as_str()
        } else {
            req_model.as_str()
        };
        let cost = match reported_cost {
            Some(c) if c.is_finite() && c >= 0.0 => c,
            _ => Self::compute_cost_usd(
                model_for_pricing,
                input_tokens,
                output_tokens,
                cache_read,
                cache_write,
                overrides,
            )
            .unwrap_or(0.0),
        };

        let conversation_id = first_attr(attrs, &LLM_CONVERSATION_ID_ATTRIBUTE_KEYS);
        // Employee identity ONLY (never gen_ai.user / llm.user / end_user_id!)
        let user_id = first_attr(
            attrs,
            &[
                "user.id",
                "enduser.id",
                "litellm.metadata.user_api_key_user_id",
                "metadata.user_api_key_user_id",
                "traceloop.association.properties.user_id",
                "langfuse.user.id",
                "resource.user.id",
                "resource.enduser.id",
            ],
        );
        let user_email = first_attr(
            attrs,
            &[
                "user.email",
                "litellm.metadata.user_api_key_user_email",
                "metadata.user_api_key_user_email",
                "resource.user.email",
            ],
        );
        let team = first_attr(
            attrs,
            &[
                "team.id",
                "team.name",
                "cost_center",
                "litellm.metadata.user_api_key_team_alias",
                "metadata.user_api_key_team_alias",
                "resource.team.id",
                "resource.team.name",
                "resource.cost_center",
            ],
        );

        let call_kind =
            classify_llm_call_kind(&operation, model_for_pricing, &tool_name, &agent_name);

        let mut issues = Vec::new();
        let failed = span.status_code == Some(2)
            || attrs.contains_key("error.type")
            || attrs
                .get("gen_ai.response.finish_reasons")
                .is_some_and(|r| r.to_ascii_lowercase().contains("error"));
        if failed {
            issues.push("failed".to_string());
        }
        if attrs
            .get("gen_ai.response.finish_reasons")
            .is_some_and(|r| r.to_ascii_lowercase().contains("length"))
        {
            issues.push("truncated".to_string());
        }

        let user_preview = extract_user_message_preview(attrs);

        span.is_llm_span = true;
        span.llm_system = (!system.is_empty()).then_some(system);
        span.llm_operation = (!operation.is_empty()).then_some(operation);
        span.llm_request_model = (!req_model.is_empty()).then_some(req_model);
        span.llm_response_model = (!resp_model.is_empty()).then_some(resp_model);
        span.llm_agent_name = (!agent_name.is_empty()).then_some(agent_name);
        span.llm_tool_name = (!tool_name.is_empty()).then_some(tool_name);
        span.llm_input_tokens = input_tokens;
        span.llm_output_tokens = output_tokens;
        span.llm_total_tokens = total_tokens;
        span.llm_cost = cost;
        span.llm_conversation_id = conversation_id;
        span.llm_user_id = (!user_id.is_empty()).then_some(user_id);
        span.llm_user_email = (!user_email.is_empty()).then_some(user_email);
        span.llm_team = (!team.is_empty()).then_some(team);
        span.llm_call_kind = call_kind.to_string();
        span.llm_issues = issues;
        span.llm_user_message_preview = user_preview;
    }
}

/// Whether a span's attributes say it is an AI call: an attribute of an AI namespace, or a
/// provider, a model, an operation, an agent or a tool named.
fn is_llm_span_attributes(attrs: &BTreeMap<String, String>) -> bool {
    let has_llm_namespace = attrs.keys().any(|k| {
        k.starts_with("gen_ai.")
            || k.starts_with("llm.")
            || k.starts_with("traceloop.")
            || k.starts_with("openinference.")
    });
    let named = |keys: &[&str]| !first_attr(attrs, keys).is_empty();
    has_llm_namespace
        || named(&[
            "gen_ai.system",
            "gen_ai.provider.name",
            "llm.system",
            "llm.provider",
        ])
        || named(&[
            "gen_ai.request.model",
            "llm.model_name",
            "llm.request.model",
            "gen_ai.response.model",
            "llm.response.model",
        ])
        || named(&[
            "gen_ai.operation.name",
            "llm.request.type",
            "openinference.span.kind",
        ])
        || named(&["gen_ai.agent.name", "agent.name"])
        || named(&["gen_ai.tool.name", "tool.name"])
}

/// An AI call's conversation id, as [`LlmModelPriceService::enrich_span`] reads it once the span
/// is scrubbed; none for a span that is no AI call.
fn llm_conversation_id_of(attrs: &BTreeMap<String, String>) -> String {
    if !is_llm_span_attributes(attrs) {
        return String::new();
    }
    first_attr(attrs, &LLM_CONVERSATION_ID_ATTRIBUTE_KEYS)
}

fn first_attr(attrs: &BTreeMap<String, String>, keys: &[&str]) -> String {
    for &k in keys {
        if let Some(v) = attrs.get(k) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

fn first_i32(attrs: &BTreeMap<String, String>, keys: &[&str]) -> Option<i32> {
    for &k in keys {
        if let Some(v) = attrs.get(k) {
            if let Ok(n) = v.trim().parse::<f64>() {
                if n.is_finite() {
                    return Some(n.clamp(0.0, f64::from(i32::MAX)) as i32);
                }
            }
        }
    }
    None
}

fn first_f64(attrs: &BTreeMap<String, String>, keys: &[&str]) -> Option<f64> {
    for &k in keys {
        if let Some(v) = attrs.get(k) {
            if let Ok(n) = v.trim().parse::<f64>() {
                if n.is_finite() {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn normalize_llm_provider(reported: &str, addresses: &[&str]) -> String {
    let lower = reported.trim().to_ascii_lowercase();
    for addr in addresses {
        let a = addr.to_ascii_lowercase();
        if a.contains(".openai.azure.com") || a.contains(".services.ai.azure.com") {
            return "azure.ai.openai".to_string();
        }
    }
    match lower.as_str() {
        "az.ai.openai" | "azure_openai" => "azure.ai.openai".to_string(),
        "bedrock" | "aws_bedrock" => "aws.bedrock".to_string(),
        "vertex" | "vertex_ai" | "google_vertex" => "gcp.vertex_ai".to_string(),
        other => other.to_string(),
    }
}

fn classify_llm_call_kind(
    operation: &str,
    model: &str,
    tool_name: &str,
    agent_name: &str,
) -> &'static str {
    let op = operation.trim().to_ascii_lowercase();
    if !tool_name.is_empty() || op.contains("tool") {
        "tool"
    } else if op.contains("embed") || model.to_ascii_lowercase().contains("embedding") {
        "embedding"
    } else if op.contains("retriev") {
        "retrieval"
    } else if !agent_name.is_empty() || op.contains("agent") {
        "agent"
    } else if matches!(
        op.as_str(),
        "chat" | "text_completion" | "generate_content" | "completion" | "llm"
    ) || !model.is_empty()
    {
        "answer"
    } else {
        "other"
    }
}

fn extract_message_text(msg: &serde_json::Value) -> Option<String> {
    if let Some(s) = msg.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(obj) = msg.as_object() {
        if let Some(content) = obj.get("content") {
            if let Some(s) = content.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
            if let Some(arr) = content.as_array() {
                let mut texts = Vec::new();
                for part in arr {
                    if let Some(t) = part
                        .get("content")
                        .or_else(|| part.get("text"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        texts.push(t);
                    }
                }
                if !texts.is_empty() {
                    return Some(texts.join(" "));
                }
            }
        }
        if let Some(parts) = obj.get("parts").and_then(serde_json::Value::as_array) {
            let mut texts = Vec::new();
            for part in parts {
                let is_text = part
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .map(|t| t.eq_ignore_ascii_case("text"))
                    .unwrap_or(true);
                if !is_text {
                    continue;
                }
                if let Some(t) = part
                    .get("content")
                    .or_else(|| part.get("text"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    texts.push(t);
                }
            }
            if !texts.is_empty() {
                return Some(texts.join(" "));
            }
        }
    }
    None
}

fn extract_user_message_from_json(raw: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let messages = parsed.as_array()?;
    let mut fallback: Option<String> = None;
    for msg in messages {
        let role = msg
            .get("role")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if let Some(text) = extract_message_text(msg) {
            if role.eq_ignore_ascii_case("user") || role.eq_ignore_ascii_case("human") {
                return Some(text);
            }
            if fallback.is_none() && !role.eq_ignore_ascii_case("system") {
                fallback = Some(text);
            }
        }
    }
    fallback
}

fn extract_user_message_preview(attrs: &BTreeMap<String, String>) -> String {
    let mut raw = String::new();
    // Prefer an explicit user-role indexed prompt (gen_ai.prompt.<n>.{role,content}).
    for idx in 0..8 {
        let content_key = format!("gen_ai.prompt.{idx}.content");
        if let Some(content) = attrs.get(&content_key).map(String::as_str).map(str::trim) {
            if content.is_empty() {
                continue;
            }
            let role_key = format!("gen_ai.prompt.{idx}.role");
            let role = attrs.get(&role_key).map(String::as_str).unwrap_or("");
            if role.eq_ignore_ascii_case("user") || role.eq_ignore_ascii_case("human") {
                raw = content.to_string();
                break;
            }
        }
    }
    if raw.is_empty() {
        if let Some(input_msgs) = attrs.get("gen_ai.input.messages") {
            if let Some(extracted) = extract_user_message_from_json(input_msgs) {
                raw = extracted;
            }
        }
    }
    if raw.is_empty() {
        raw = first_attr(
            attrs,
            &[
                "gen_ai.prompt.0.content",
                "gen_ai.input.messages",
                "llm.prompts.0.content",
            ],
        );
    }
    if raw.is_empty() {
        return String::new();
    }
    let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    clean.chars().take(LLM_USER_MESSAGE_PREVIEW_LEN).collect()
}

// ============================================================================
// 8. `ou-cache` + Pub/Sub Rule Set Cache with Invalidation Hooks
// ============================================================================

/// Generic project-keyed rule cache backed by `ou_cache::{CacheBackend, PubSubBackend}`
/// with pub/sub invalidation hooks (`telemetry:config:invalidate:<kind>`).
pub struct PipelineRuleCache<T> {
    kind: String,
    ttl: Duration,
    cache: Arc<dyn CacheBackend>,
    pubsub: Arc<dyn PubSubBackend>,
    _marker: std::marker::PhantomData<T>,
}

impl<T> std::fmt::Debug for PipelineRuleCache<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipelineRuleCache")
            .field("kind", &self.kind)
            .field("ttl", &self.ttl)
            .finish()
    }
}

impl<T> PipelineRuleCache<T>
where
    T: Serialize + DeserializeOwned + Send + Sync + 'static,
{
    /// Creates a rule cache for `kind` (e.g. `"log-drop-filters"`, `"log-scrub-rules"`).
    pub fn new(
        kind: impl Into<String>,
        ttl: Duration,
        cache: Arc<dyn CacheBackend>,
        pubsub: Arc<dyn PubSubBackend>,
    ) -> Self {
        Self {
            kind: kind.into(),
            ttl,
            cache,
            pubsub,
            _marker: std::marker::PhantomData,
        }
    }

    fn cache_key(&self, project_id: &str) -> String {
        format!("telemetry:rules:{}:{}", self.kind, project_id)
    }

    /// Pub/sub invalidation channel name.
    pub fn invalidation_channel(&self) -> String {
        format!("{CONFIG_INVALIDATE_CHANNEL_PREFIX}{}", self.kind)
    }

    /// Reads cached rules for `project_id`, or invokes `loader` and populates cache on miss.
    pub async fn get_or_load<E, F, Fut>(&self, project_id: &str, loader: F) -> Result<T, E>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, E>>,
    {
        let key = self.cache_key(project_id);
        if let Ok(Some(json)) = self.cache.get(&key).await {
            if let Ok(parsed) = serde_json::from_str::<T>(&json) {
                return Ok(parsed);
            }
        }
        let fresh = loader().await?;
        if let Ok(serialized) = serde_json::to_string(&fresh) {
            let _ = self.cache.set(&key, serialized, self.ttl).await;
        }
        Ok(fresh)
    }

    /// Invalidates `project_id` locally and publishes an invalidation event on pub/sub.
    pub async fn invalidate_and_broadcast(&self, project_id: &str) {
        let key = self.cache_key(project_id);
        let _ = self.cache.delete(&key).await;
        let _ = self
            .pubsub
            .publish(&self.invalidation_channel(), project_id.to_string())
            .await;
    }

    /// Spawns a background pub/sub listener that evicts cached rule sets whenever
    /// an invalidation message arrives for a project.
    pub async fn spawn_invalidation_listener(
        &self,
    ) -> Result<tokio::task::JoinHandle<()>, ou_cache::CacheError> {
        let mut rx = self.pubsub.subscribe(&self.invalidation_channel()).await?;
        let cache = Arc::clone(&self.cache);
        let kind = self.kind.clone();
        Ok(tokio::spawn(async move {
            while let Some(project_id) = rx.recv().await {
                let key = format!("telemetry:rules:{kind}:{project_id}");
                let _ = cache.delete(&key).await;
            }
        }))
    }
}
