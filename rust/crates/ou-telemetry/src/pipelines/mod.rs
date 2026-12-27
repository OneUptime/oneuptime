//! Linear-Time Telemetry Pipelines, Drop Filters, Fail-Closed Scrub Rules,
//! Metric Pipeline Rules, and LLM Pricing Catalog & GenAI Extractor.
//!
//! OneUptime's own patterns run on `regex_automata::meta::Regex`, the patterns people write as
//! the JavaScript regular expressions they are (`ou_model_hooks::linear_pattern`): both read a
//! text in time that grows with it alone, even a 16 MiB single-line log payload.

mod grok;
mod grok_patterns;
mod llm_prices;
mod log_trace_pipelines;
mod metric_llm;
mod room_for_rules;
mod scrub_rules;
mod scrub_services;

#[cfg(any(test, feature = "testkit"))]
pub use grok::compile_grok_pattern;
pub(crate) use grok::compiled_grok_cached;
pub use grok::{compile_grok_pattern_checked, CompiledGrok};
pub use llm_prices::*;
pub use log_trace_pipelines::*;
pub use metric_llm::*;
pub(crate) use room_for_rules::{bytes_of_attributes, bytes_of_log, bytes_of_span};
use room_for_rules::{bytes_of_span_alone, RoomForRules, TimeToRead};
pub use scrub_rules::*;
pub use scrub_services::*;

pub(super) use crate::openstack_log_defaults::{
    OPENSTACK_DEFAULTS_NAME_PREFIX, OPENSTACK_DEFAULT_DROP_FILTERS,
};
pub(super) use crate::otlp_codec::{
    compute_is_entry_span, format_ch_datetime, LogItemV3, MetricItemV3, ScrubRuleValueCountV1,
    SecurityAddressVaultV1, SecurityUserVaultV1, SpanItemV3,
};
pub(super) use crate::scrub_built_in_patterns::{
    does_key_name, utf16_ranges_to_bytes, BuiltInFinder,
};
pub(super) use crate::scrub_json_keys::{hide_under_sensitive_keys, JsonKeysRule};
pub(super) use crate::scrub_json_text::{
    numbers_of_json_text, scrub_list_or_map, scrub_text, PatternRule,
};
pub(super) use crate::security_vault::{
    is_user_token_recently_written, read_hashed_user_pair, read_hashed_users_of_log_line,
    read_log_row_hash_tokens, record_hashed_address_into, record_hashed_user_into,
    MAX_USER_VAULT_ENTRIES_PER_BATCH, MAX_USER_VAULT_LOG_LINES_PER_BATCH,
    SPAN_USER_VAULT_ATTRIBUTE_KEYS,
};
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Timelike, Utc};
pub(super) use ou_data_classifier::data_type_catalog::built_in_data_type;
pub(super) use ou_data_classifier::detector::digits_only;
pub(super) use ou_data_classifier::digit_readings::fold_digits;
pub(super) use ou_data_classifier::digit_readings::has_digit_beyond_ascii;
pub(super) use ou_data_classifier::field_name_hints::{
    hinted_data_type_ids, MAX_FIELD_PATH_LENGTH,
};
pub(super) use ou_data_classifier::fullwidth_forms::{
    fold_fullwidth_forms, fold_fullwidth_letters,
};
pub(super) use ou_data_classifier::fullwidth_forms::{
    holds_fullwidth_form_of_a_number, holds_fullwidth_letters_of_a_value,
};
pub(super) use ou_data_classifier::js::JsString;
pub(super) use ou_data_classifier::percent_decoded_text::PercentDecodedText;
pub(super) use ou_data_classifier::plus_as_space_text::PlusAsSpaceText;
pub(super) use ou_data_classifier::text_readings::{merge_ranges, ReadingNeeds, TextReadings};
pub(super) use ou_data_classifier::text_scanner::{find_sensitive_values_with, TextScanOptions};
pub(super) use ou_data_classifier::{classify_field, FieldValue, Scanner};
use ou_db_ch::{attribute_keys, resource_attribute_key};
pub(super) use ou_model_hooks::linear_pattern::{linear_regexp, JsRegExp};
use ou_security::log_parsers::matches_security_log_prefilter;
pub(super) use parking_lot::Mutex;
pub(super) use regex_automata::meta::Regex;
pub(super) use serde::{Deserialize, Serialize};
pub(super) use std::collections::{BTreeMap, HashMap, HashSet};
pub(super) use std::net::IpAddr;
pub(super) use std::sync::atomic::{AtomicU32, Ordering};
pub(super) use std::sync::{Arc, OnceLock};
pub(super) use std::time::Duration;
pub(super) use thiserror::Error;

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

pub(super) const SESSION_REPLAY_METRIC_PREFIX: &str = "oneuptime.rum.session.replay.";

/// Default redaction replacement string.
pub const SCRUB_REDACTED_TEXT: &str = "[REDACTED]";
/// Key derivation label for scrub Hash tokens (`ScrubHashToken.ts`).
pub const SCRUB_HASH_DERIVATION_LABEL: &str = "oneuptime-telemetry-scrub-hash";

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
pub(super) enum FilterOperator {
    Eq,
    Ne,
    Like,
    In,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Tok {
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
pub(super) fn is_js_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// JavaScript's `\w`, whose edges `\b` matches.
pub(super) fn is_js_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The keyword Node's `/^(AND|OR|NOT|LIKE|IN|!=)\b/i` finds at the start of
/// `rest`, with its length. (Its `!=` gives the same token as the plain `!=`
/// check after it, so it is left to that.)
pub(super) fn keyword_at(rest: &[char]) -> Option<(Tok, usize)> {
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
pub(super) fn tokenize_filter(query: &str) -> Option<Vec<Tok>> {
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
pub(super) const MAX_FILTER_DEPTH: usize = 128;

/// How many comparisons a filter may chain with `AND` and `OR`.
pub(super) const MAX_FILTER_COMPARISONS: usize = 1_000;

/// Reads a filter one level at a time, as it is then evaluated and freed: one nested past
/// [`MAX_FILTER_DEPTH`] or chained past [`MAX_FILTER_COMPARISONS`] would exhaust the stack, which
/// ends the process. It is no filter, as where Node's parser throws.
pub(super) struct FilterParser {
    pub(super) toks: Vec<Tok>,
    pub(super) pos: usize,
    pub(super) depth: usize,
    pub(super) comparisons: usize,
}

impl FilterParser {
    pub(super) fn nested(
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

    pub(super) fn next_is(&self, tok: &Tok) -> bool {
        self.toks.get(self.pos) == Some(tok)
    }

    pub(super) fn parse_or(&mut self) -> Option<CompiledFilter> {
        let mut left = self.parse_and()?;
        while self.next_is(&Tok::Or) {
            self.pos += 1;
            let right = self.parse_and()?;
            left = CompiledFilter::Or(Box::new(left), Box::new(right));
        }
        Some(left)
    }

    pub(super) fn parse_and(&mut self) -> Option<CompiledFilter> {
        let mut left = self.parse_not()?;
        while self.next_is(&Tok::And) {
            self.pos += 1;
            let right = self.parse_not()?;
            left = CompiledFilter::And(Box::new(left), Box::new(right));
        }
        Some(left)
    }

    pub(super) fn parse_not(&mut self) -> Option<CompiledFilter> {
        if self.next_is(&Tok::Not) {
            self.pos += 1;
            let inner = self.nested(Self::parse_not)?;
            return Some(CompiledFilter::Not(Box::new(inner)));
        }
        self.parse_primary()
    }

    /// A parenthesized expression (its `)` optional) or `field operator
    /// value`; `None` where Node's parser throws.
    pub(super) fn parse_primary(&mut self) -> Option<CompiledFilter> {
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

    pub(super) fn take_value(&mut self) -> Option<String> {
        let Some(Tok::Value(value)) = self.toks.get(self.pos) else {
            return None;
        };
        self.pos += 1;
        Some(value.clone())
    }

    /// Node's `parseInValues`: an optional `(`, then every value token up to
    /// the next `)`, passing over any other token - a word holding a comma,
    /// or the `AND` of a list left unclosed.
    pub(super) fn parse_in_values(&mut self) -> HashSet<String> {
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
pub(super) const JS_DOT: &str = r"[^\n\r\x{2028}\x{2029}]";

/// Node's `compileExpr` for `LIKE`: a pattern without `%` is a lowercased
/// substring; one with `%` an anchored, case-insensitive pattern in which `%`
/// is any run and `_` any one character (one UTF-16 unit in Node).
pub(super) fn like_op(raw: String) -> Option<FilterOp> {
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

pub(super) fn push_regex_escaped(out: &mut String, ch: char) {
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

/// The attribute that a person names `key`, as `attributes` holds it: the record's own, or where it
/// has none, its resource's.
fn attribute_named<'a>(
    attributes: &'a BTreeMap<String, String>,
    key: &str,
) -> Option<(&'a String, &'a String)> {
    let of_resource = || attributes.get_key_value(&resource_attribute_key(key)?);
    attributes.get_key_value(key).or_else(of_resource)
}

/// The text of the attribute that a person names `key` ([`attribute_named`]); empty where there is
/// none.
fn text_of_attribute(attributes: &BTreeMap<String, String>, key: &str) -> String {
    let named = attribute_named(attributes, key);
    named.map_or_else(String::new, |(_, text)| text.clone())
}

/// The keys of a row's attributes, which ClickHouse stores in `attributeKeys`, as one text.
fn keys_joined(attributes: &BTreeMap<String, String>) -> String {
    let keys: Vec<&str> = attributes.keys().map(String::as_str).collect();
    keys.join(",")
}

impl RowFieldLookup for LogItemV3 {
    fn get_field(&self, field: &str) -> String {
        if let Some(attr_key) = field.strip_prefix("attributes.") {
            return text_of_attribute(&self.attributes, attr_key);
        }
        let top_level = match field {
            "_id" => Some(self.id.clone()),
            "createdAt" => Some(self.created_at.clone()),
            "projectId" => Some(self.project_id.clone()),
            "primaryEntityId" => Some(self.primary_entity_id.clone()),
            "primaryEntityType" => self.primary_entity_type.clone(),
            "time" => Some(self.time.clone()),
            "timeUnixNano" => Some(self.time_unix_nano.to_string()),
            "body" => self.body.clone(),
            "severityText" => Some(self.severity_text.clone()),
            "severityNumber" => Some(self.severity_number.to_string()),
            "traceId" => self.trace_id.clone(),
            "spanId" => self.span_id.clone(),
            "sessionId" => Some(self.session_id.clone()),
            "observedTimeUnixNano" => self.observed_time_unix_nano.map(|v| v.to_string()),
            "droppedAttributesCount" => self.dropped_attributes_count.map(|v| v.to_string()),
            "flags" => self.flags.map(|v| v.to_string()),
            "retentionDate" => Some(self.retention_date.clone()),
            "serviceEntityKey" => Some(self.scalar_entity_keys.service_entity_key.clone()),
            "hostEntityKey" => Some(self.scalar_entity_keys.host_entity_key.clone()),
            "k8sPodEntityKey" => Some(self.scalar_entity_keys.k8s_pod_entity_key.clone()),
            "k8sNodeEntityKey" => Some(self.scalar_entity_keys.k8s_node_entity_key.clone()),
            "k8sClusterEntityKey" => Some(self.scalar_entity_keys.k8s_cluster_entity_key.clone()),
            "containerEntityKey" => Some(self.scalar_entity_keys.container_entity_key.clone()),
            "entityKeys" => Some(self.entity_keys.join(",")),
            "attributeKeys" => Some(keys_joined(&self.attributes)),
            _ => None,
        };
        match top_level {
            Some(v) => v,
            None => text_of_attribute(&self.attributes, field),
        }
    }
}

impl RowFieldLookup for SpanItemV3 {
    fn get_field(&self, field: &str) -> String {
        if let Some(attr_key) = field.strip_prefix("attributes.") {
            return text_of_attribute(&self.attributes, attr_key);
        }
        let top_level = match field {
            "_id" => Some(self.id.clone()),
            "createdAt" => Some(self.created_at.clone()),
            "projectId" => Some(self.project_id.clone()),
            "primaryEntityId" => Some(self.primary_entity_id.clone()),
            "primaryEntityType" => self.primary_entity_type.clone(),
            "startTime" => Some(self.start_time.clone()),
            "endTime" => Some(self.end_time.clone()),
            "startTimeUnixNano" => Some(self.start_time_unix_nano.to_string()),
            "durationUnixNano" => Some(self.duration_unix_nano.to_string()),
            "endTimeUnixNano" => Some(self.end_time_unix_nano.to_string()),
            "traceId" => Some(self.trace_id.clone()),
            "spanId" => Some(self.span_id.clone()),
            "sessionId" => Some(self.session_id.clone()),
            "parentSpanId" => self.parent_span_id.clone(),
            "traceState" => self.trace_state.clone(),
            "statusCode" => self.status_code.map(|c| c.to_string()),
            "statusMessage" => self.status_message.clone(),
            "name" => self.name.clone(),
            "kind" => self.kind.clone(),
            "hasException" => Some(self.has_exception.to_string()),
            "isRootSpan" => Some(self.is_root_span.to_string()),
            "isEntrySpan" => Some(self.is_entry_span.to_string()),
            "isLlmSpan" => Some(self.is_llm_span.to_string()),
            "llmSystem" => self.llm_system.clone(),
            "llmOperation" => self.llm_operation.clone(),
            "llmRequestModel" => self.llm_request_model.clone(),
            "llmResponseModel" => self.llm_response_model.clone(),
            "llmAgentName" => self.llm_agent_name.clone(),
            "llmToolName" => self.llm_tool_name.clone(),
            "llmInputTokens" => Some(self.llm_input_tokens.to_string()),
            "llmOutputTokens" => Some(self.llm_output_tokens.to_string()),
            "llmTotalTokens" => Some(self.llm_total_tokens.to_string()),
            "llmCost" => Some(self.llm_cost.to_string()),
            "llmConversationId" => Some(self.llm_conversation_id.clone()),
            "llmUserId" => self.llm_user_id.clone(),
            "llmUserEmail" => self.llm_user_email.clone(),
            "llmTeam" => self.llm_team.clone(),
            "llmCallKind" => Some(self.llm_call_kind.clone()),
            "llmIssues" => Some(self.llm_issues.join(",")),
            "llmUserMessagePreview" => Some(self.llm_user_message_preview.clone()),
            "retentionDate" => Some(self.retention_date.clone()),
            "serviceEntityKey" => Some(self.scalar_entity_keys.service_entity_key.clone()),
            "hostEntityKey" => Some(self.scalar_entity_keys.host_entity_key.clone()),
            "k8sPodEntityKey" => Some(self.scalar_entity_keys.k8s_pod_entity_key.clone()),
            "k8sNodeEntityKey" => Some(self.scalar_entity_keys.k8s_node_entity_key.clone()),
            "k8sClusterEntityKey" => Some(self.scalar_entity_keys.k8s_cluster_entity_key.clone()),
            "containerEntityKey" => Some(self.scalar_entity_keys.container_entity_key.clone()),
            "entityKeys" => Some(self.entity_keys.join(",")),
            "attributeKeys" => Some(keys_joined(&self.attributes)),
            _ => None,
        };
        match top_level {
            Some(v) => v,
            None => text_of_attribute(&self.attributes, field),
        }
    }
}

/// Evaluates a pre-compiled filter AST against a log or span row.
#[cfg(any(test, feature = "testkit"))]
pub fn evaluate_filter<R: RowFieldLookup>(row: &R, filter: &CompiledFilter) -> bool {
    evaluate_while(row, filter, &mut || true).unwrap_or_default()
}

/// [`evaluate_filter`] as long as there `is_time` for another comparison: nothing is said of the row
/// once there is none.
fn evaluate_while<R: RowFieldLookup>(
    row: &R,
    filter: &CompiledFilter,
    is_time: &mut dyn FnMut() -> bool,
) -> Option<bool> {
    Some(match filter {
        CompiledFilter::AlwaysTrue => true,
        CompiledFilter::AlwaysFalse => false,
        CompiledFilter::And(l, r) => {
            evaluate_while(row, l, is_time)? && evaluate_while(row, r, is_time)?
        }
        CompiledFilter::Or(l, r) => {
            evaluate_while(row, l, is_time)? || evaluate_while(row, r, is_time)?
        }
        CompiledFilter::Not(inner) => !evaluate_while(row, inner, is_time)?,
        CompiledFilter::Comparison(cmp) => {
            if !is_time() {
                return None;
            }
            let val = row.get_field(&cmp.field);
            match &cmp.op {
                FilterOp::Eq(target) => &val == target,
                FilterOp::Ne(target) => &val != target,
                FilterOp::LikeSubstring(sub) => val.to_lowercase().contains(sub.as_str()),
                FilterOp::LikeRegex(re, _) => re.is_match(&val),
                FilterOp::In(set) => set.contains(&val),
            }
        }
    })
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
    /// True when this is one of OneUptime's default OpenStack drop filters in a project where
    /// Security Events reads logs: the lines its scan reads are kept.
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
    #[cfg(any(test, feature = "testkit"))]
    pub fn should_drop_log<F: FnMut() -> f64>(
        log: &LogItemV3,
        filters: &[CompiledDropFilter],
        mut random_unit_fn: F,
    ) -> bool {
        let room = RoomForRules::in_a_record(bytes_of_log(log));
        Self::dropping_filter_with(log, filters, room, &mut random_unit_fn).is_some()
    }

    /// The filter that drops `log`, if one does: what a drop is counted under, by project and
    /// filter (`recordDrop`).
    pub fn dropping_filter<'a, F: FnMut() -> f64>(
        log: &LogItemV3,
        filters: &'a [CompiledDropFilter],
        mut random_unit_fn: F,
    ) -> Option<&'a CompiledDropFilter> {
        let room = RoomForRules::in_a_record(bytes_of_log(log));
        Self::dropping_filter_with(log, filters, room, &mut random_unit_fn)
    }

    fn dropping_filter_with<'a>(
        log: &LogItemV3,
        filters: &'a [CompiledDropFilter],
        mut room: RoomForRules,
        random_unit_fn: &mut dyn FnMut() -> f64,
    ) -> Option<&'a CompiledDropFilter> {
        for f in filters {
            if !room.takes(&f.compiled, log) {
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
        room.say(&log.project_id);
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
    #[cfg(any(test, feature = "testkit"))]
    pub fn should_drop_span<F: FnMut() -> f64>(
        span: &SpanItemV3,
        filters: &[CompiledDropFilter],
        mut random_unit_fn: F,
    ) -> bool {
        let room = RoomForRules::in_a_record(bytes_of_span_alone(span));
        Self::dropping_filter_with(span, filters, room, &mut random_unit_fn).is_some()
    }

    /// The filter that drops `span`, if one does: what a drop is counted under, by project and
    /// filter (`recordDrop`).
    pub fn dropping_filter<'a, F: FnMut() -> f64>(
        span: &SpanItemV3,
        filters: &'a [CompiledDropFilter],
        mut random_unit_fn: F,
    ) -> Option<&'a CompiledDropFilter> {
        let room = RoomForRules::in_a_record(bytes_of_span_alone(span));
        Self::dropping_filter_with(span, filters, room, &mut random_unit_fn)
    }

    fn dropping_filter_with<'a>(
        span: &SpanItemV3,
        filters: &'a [CompiledDropFilter],
        mut room: RoomForRules,
        random_unit_fn: &mut dyn FnMut() -> f64,
    ) -> Option<&'a CompiledDropFilter> {
        for f in filters {
            if !room.takes(&f.compiled, span) {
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
        room.say(&span.project_id);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{ScalarEntityKeys, SentAttributes};
    use std::collections::BTreeMap;

    #[test]
    fn row_field_lookup_reads_all_log_and_span_scalar_and_attribute_fields() {
        let mut attrs = BTreeMap::new();
        attrs.insert("http.method".to_string(), "POST".to_string());
        attrs.insert("custom".to_string(), "val".to_string());
        let scalars = ScalarEntityKeys {
            service_entity_key: "svc:api".to_string(),
            host_entity_key: "host:h1".to_string(),
            k8s_pod_entity_key: "pod:p1".to_string(),
            k8s_node_entity_key: "node:n1".to_string(),
            k8s_cluster_entity_key: "cluster:c1".to_string(),
            container_entity_key: "container:k1".to_string(),
        };
        let log = LogItemV3 {
            id: "lg-1".to_string(),
            created_at: "2026-01-01 00:00:00".to_string(),
            project_id: "proj-1".to_string(),
            primary_entity_id: "svc-1".to_string(),
            primary_entity_type: Some("service".to_string()),
            time: "2026-01-01 00:00:00".to_string(),
            time_unix_nano: 11,
            severity_text: "Error".to_string(),
            severity_number: 17,
            attributes: attrs.clone(),
            sent: SentAttributes::default(),
            entity_keys: vec!["svc:api".to_string(), "host:h1".to_string()],
            scalar_entity_keys: scalars.clone(),
            trace_id: Some("tr-1".to_string()),
            span_id: Some("sp-1".to_string()),
            session_id: "sess-1".to_string(),
            body: Some("boom".to_string()),
            observed_time_unix_nano: Some(12),
            dropped_attributes_count: Some(3),
            flags: Some(1),
            retention_date: "2026-02-01 00:00:00".to_string(),
        };
        for (field, expected) in [
            ("_id", "lg-1"),
            ("createdAt", "2026-01-01 00:00:00"),
            ("projectId", "proj-1"),
            ("primaryEntityId", "svc-1"),
            ("primaryEntityType", "service"),
            ("time", "2026-01-01 00:00:00"),
            ("timeUnixNano", "11"),
            ("body", "boom"),
            ("severityText", "Error"),
            ("severityNumber", "17"),
            ("traceId", "tr-1"),
            ("spanId", "sp-1"),
            ("sessionId", "sess-1"),
            ("observedTimeUnixNano", "12"),
            ("droppedAttributesCount", "3"),
            ("flags", "1"),
            ("retentionDate", "2026-02-01 00:00:00"),
            ("serviceEntityKey", "svc:api"),
            ("hostEntityKey", "host:h1"),
            ("k8sPodEntityKey", "pod:p1"),
            ("k8sNodeEntityKey", "node:n1"),
            ("k8sClusterEntityKey", "cluster:c1"),
            ("containerEntityKey", "container:k1"),
            ("entityKeys", "svc:api,host:h1"),
            ("attributeKeys", "custom,http.method"),
            ("attributes.http.method", "POST"),
            ("custom", "val"),
        ] {
            assert_eq!(log.get_field(field), expected, "log field {field}");
        }

        let span = SpanItemV3 {
            id: "sp-1".to_string(),
            created_at: "2026-01-01 00:00:00".to_string(),
            project_id: "proj-1".to_string(),
            primary_entity_id: "svc-1".to_string(),
            primary_entity_type: Some("service".to_string()),
            start_time: "2026-01-01 00:00:00".to_string(),
            end_time: "2026-01-01 00:00:01".to_string(),
            start_time_unix_nano: 100,
            duration_unix_nano: 50,
            end_time_unix_nano: 150,
            trace_id: "tr-1".to_string(),
            span_id: "sp-1".to_string(),
            session_id: "sess-1".to_string(),
            parent_span_id: Some("par-1".to_string()),
            trace_state: Some("k=v".to_string()),
            attributes: attrs,
            sent: SentAttributes::default(),
            entity_keys: vec!["svc:api".to_string()],
            scalar_entity_keys: scalars,
            events: Vec::new(),
            links: Vec::new(),
            status_code: Some(2),
            status_message: Some("err".to_string()),
            name: Some("chat".to_string()),
            kind: Some("CLIENT".to_string()),
            has_exception: true,
            is_root_span: true,
            is_entry_span: false,
            is_llm_span: true,
            llm_system: Some("openai".to_string()),
            llm_operation: Some("chat".to_string()),
            llm_request_model: Some("gpt-5".to_string()),
            llm_response_model: Some("gpt-5".to_string()),
            llm_agent_name: Some("planner".to_string()),
            llm_tool_name: Some("search".to_string()),
            llm_input_tokens: 10,
            llm_output_tokens: 20,
            llm_total_tokens: 30,
            llm_cost: 0.5,
            llm_conversation_id: "conv-1".to_string(),
            llm_user_id: Some("u-1".to_string()),
            llm_user_email: Some("u@acme.test".to_string()),
            llm_team: Some("core".to_string()),
            llm_call_kind: "chat".to_string(),
            llm_issues: vec!["slow".to_string()],
            llm_failed_without_status: false,
            llm_user_message_preview: "hello".to_string(),
            retention_date: "2026-02-01 00:00:00".to_string(),
        };
        for (field, expected) in [
            ("startTimeUnixNano", "100"),
            ("durationUnixNano", "50"),
            ("endTimeUnixNano", "150"),
            ("parentSpanId", "par-1"),
            ("traceState", "k=v"),
            ("statusCode", "2"),
            ("statusMessage", "err"),
            ("name", "chat"),
            ("kind", "CLIENT"),
            ("hasException", "true"),
            ("isRootSpan", "true"),
            ("isEntrySpan", "false"),
            ("isLlmSpan", "true"),
            ("llmSystem", "openai"),
            ("llmOperation", "chat"),
            ("llmRequestModel", "gpt-5"),
            ("llmResponseModel", "gpt-5"),
            ("llmAgentName", "planner"),
            ("llmToolName", "search"),
            ("llmInputTokens", "10"),
            ("llmOutputTokens", "20"),
            ("llmTotalTokens", "30"),
            ("llmCost", "0.5"),
            ("llmConversationId", "conv-1"),
            ("llmUserId", "u-1"),
            ("llmUserEmail", "u@acme.test"),
            ("llmTeam", "core"),
            ("llmCallKind", "chat"),
            ("llmIssues", "slow"),
            ("llmUserMessagePreview", "hello"),
            ("serviceEntityKey", "svc:api"),
            ("hostEntityKey", "host:h1"),
            ("k8sPodEntityKey", "pod:p1"),
            ("k8sNodeEntityKey", "node:n1"),
            ("k8sClusterEntityKey", "cluster:c1"),
            ("containerEntityKey", "container:k1"),
            ("entityKeys", "svc:api"),
            ("attributeKeys", "custom,http.method"),
            ("attributes.http.method", "POST"),
            ("custom", "val"),
        ] {
            assert_eq!(span.get_field(field), expected, "span field {field}");
        }
    }
}
