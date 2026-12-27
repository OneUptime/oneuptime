//! Deterministic Multi-Detector Insight Correlator (Node's `InsightCorrelator.ts`).
//!
//! Clusters co-occurring `InsightCandidate`s and existing open `AIInsight` rows
//! into unified episodes when they:
//!   1. Share the same service (`telemetryServiceId`, or `serviceName` fallback,
//!      which a host or a cluster that is called like a service has not)
//!      OR share a 1-hop connected Service Map edge (`connected_services`), AND
//!   2. Have no conflicting release/commit metadata (distinct releases stay
//!      separate episodes), AND
//!   3. Overlap within a configurable deploy/time window (default 30 min)
//!      OR share the same `commitSha` / `releaseVersion`.
//!
//! Secondary siblings are stamped with `isPrimary: false`, `primaryFingerprint`,
//! `episodeKey`, and `suppressDuplicateFixDispatch: true` so only one fix PR /
//! coordinated triage is dispatched per correlated episode.
//!
//! What an insight tells of its episode's other findings is what everybody who reads the insight
//! may read: a finding of another service that is set apart from somebody is not among them
//! ([`SetApart`]).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::exception_text::slice_utf16;
use super::{
    is_about_no_service, SetApart, DATA_DRIFT, DEPLOY_REGRESSION, ERROR_LOG_SPIKE,
    EXCEPTION_MISSING_STACK_TRACE, EXCEPTION_SPIKE, FEATURE_FLAG_REGRESSION, LLM_BAD_ANSWER_SPIKE,
    LLM_COST_REGRESSION, LLM_TOOL_LOOP, LOG_ERROR_PATTERN, LOG_MISSING_LOGGING, LOG_NOISY_PATTERN,
    METRIC_DRIFT, METRIC_HIGH_CARDINALITY, METRIC_HISTOGRAM_BUCKETS, METRIC_MISSING_METRICS,
    METRIC_MISSING_REQUEST_METRICS, NEW_EXCEPTION, PRODUCT_FUNNEL_DROP, PROFILE_HOTSPOT,
    RUM_FRUSTRATION_SPIKE, RUM_WEB_VITALS_REGRESSION, TRACE_FAILING_OPERATION,
    TRACE_LATENCY_REGRESSION, TRACE_MISSING_TRACING, TRACE_SLOW_OPERATION,
};

pub const DEFAULT_CORRELATION_WINDOW_MINUTES: i64 = 30;
pub const MAX_CORRELATED_SUMMARIES: usize = 10;
pub const MAX_CORRELATED_SERVICES: usize = 10;
pub const MAX_CORRELATED_TITLE_LENGTH: usize = 160;
pub const MAX_UNIFIED_SUMMARY_LENGTH: usize = 1000;

const UNKNOWN_TYPE_PRIMARY_RANK: u8 = 6;
const UNKNOWN_SEVERITY_RANK: u8 = 3;
const MIN_COMMIT_SHA_PREFIX_LENGTH: usize = 7;
const MAX_DEPLOY_DETECTION_SPAN_MS: i64 = 90 * 60 * 1000;

/// Primary root-finding hierarchy rank (`INSIGHT_TYPE_PRIMARY_RANK`, lower wins).
pub fn primary_type_rank(insight_type: &str) -> u8 {
    match insight_type {
        DEPLOY_REGRESSION | FEATURE_FLAG_REGRESSION => 0,
        NEW_EXCEPTION | EXCEPTION_SPIKE => 1,
        TRACE_FAILING_OPERATION | LLM_BAD_ANSWER_SPIKE => 2,
        TRACE_LATENCY_REGRESSION | LLM_TOOL_LOOP => 3,
        ERROR_LOG_SPIKE
        | LOG_ERROR_PATTERN
        | LLM_COST_REGRESSION
        | RUM_FRUSTRATION_SPIKE
        | PRODUCT_FUNNEL_DROP => 4,
        METRIC_DRIFT | PROFILE_HOTSPOT | RUM_WEB_VITALS_REGRESSION => 5,
        TRACE_SLOW_OPERATION
        | DATA_DRIFT
        | TRACE_MISSING_TRACING
        | EXCEPTION_MISSING_STACK_TRACE
        | LOG_MISSING_LOGGING
        | LOG_NOISY_PATTERN
        | METRIC_HIGH_CARDINALITY
        | METRIC_HISTOGRAM_BUCKETS
        | METRIC_MISSING_METRICS
        | METRIC_MISSING_REQUEST_METRICS => 6,
        _ => UNKNOWN_TYPE_PRIMARY_RANK,
    }
}

/// Severity rank (`High` = 0, `Medium` = 1, `Low` = 2, unknown = 3).
pub fn severity_rank(severity: &str) -> u8 {
    match severity {
        "High" => 0,
        "Medium" => 1,
        "Low" => 2,
        _ => UNKNOWN_SEVERITY_RANK,
    }
}

/// Source of an input to [`correlate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrelatorSource {
    Candidate,
    OpenInsight,
}

/// Persisted `AIInsightCorrelatedFindingSummary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorrelatedFindingSummary {
    pub fingerprint: String,
    pub insight_type: String,
    pub title: String,
    pub severity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_name: Option<String>,
    pub is_primary: bool,
}

/// Persisted `AIInsight.evidence.correlation` (`AIInsightCorrelationEvidence`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorrelationEvidence {
    pub episode_key: String,
    pub is_primary: bool,
    pub primary_fingerprint: String,
    pub correlated_count: usize,
    pub correlated_types: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlated_services: Option<Vec<String>>,
    pub correlated_summaries: Vec<CorrelatedFindingSummary>,
    pub unified_summary: String,
    pub suppress_duplicate_fix_dispatch: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated_sibling_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlated_at: Option<String>,
}

impl CorrelationEvidence {
    /// Whether two correlation payloads are identical for open-insight refresh
    /// purposes (`InsightStore.isSameCorrelationEvidence`).
    pub fn same_as(&self, other: &Self) -> bool {
        self.episode_key == other.episode_key
            && self.is_primary == other.is_primary
            && self.primary_fingerprint == other.primary_fingerprint
            && self.correlated_count == other.correlated_count
            && self.suppress_duplicate_fix_dispatch == other.suppress_duplicate_fix_dispatch
            && self.unified_summary == other.unified_summary
            && self.correlated_types == other.correlated_types
            && self.correlated_summaries == other.correlated_summaries
    }

    /// Whether the insight's readers are told of the finding `fingerprint`.
    pub fn tells_of(&self, fingerprint: &str) -> bool {
        let mut findings = self.correlated_summaries.iter();
        findings.any(|finding| finding.fingerprint == fingerprint)
    }
}

/// True when `evidence.correlation.suppressDuplicateFixDispatch === true`
/// (`InsightCorrelator.isDuplicateFixSuppressed`).
pub fn is_duplicate_fix_suppressed(evidence: Option<&Value>) -> bool {
    evidence
        .and_then(Value::as_object)
        .and_then(|e| e.get("correlation"))
        .and_then(Value::as_object)
        .and_then(|c| c.get("suppressDuplicateFixDispatch"))
        .and_then(Value::as_bool)
        == Some(true)
}

/// Extract `evidence.correlation.episodeKey` when present and non-empty.
pub fn read_episode_key(evidence: Option<&Value>) -> Option<String> {
    evidence
        .and_then(Value::as_object)
        .and_then(|e| e.get("correlation"))
        .and_then(Value::as_object)
        .and_then(|c| c.get("episodeKey"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Parse persisted `evidence.correlation` if valid.
pub fn parse_correlation_evidence(evidence: Option<&Value>) -> Option<CorrelationEvidence> {
    let raw = evidence?.as_object()?.get("correlation")?;
    serde_json::from_value(raw.clone()).ok()
}

/// Stamp `evidence.correlation` onto a JSON value.
pub fn attach_correlation_evidence(evidence: &mut Value, correlation: &CorrelationEvidence) {
    let Ok(serialized) = serde_json::to_value(correlation) else {
        return;
    };
    if let Some(obj) = evidence.as_object_mut() {
        obj.insert("correlation".to_string(), serialized);
    } else {
        let mut map = Map::new();
        map.insert("correlation".to_string(), serialized);
        *evidence = Value::Object(map);
    }
}

/// Input item for [`correlate`].
#[derive(Debug, Clone)]
pub struct CorrelatableInsightInput {
    pub fingerprint: String,
    pub insight_type: String,
    pub title: String,
    pub severity: String,
    pub source: CorrelatorSource,
    pub insight_id: Option<String>,
    pub telemetry_service_id: Option<String>,
    /// What an owner or a label can set apart what it is about by ([`super::about::About::ids`]).
    /// Empty where nobody can tell what that is.
    pub about: Vec<String>,
    pub service_name: Option<String>,
    pub evidence: Option<Value>,
    pub impact_priority_score: Option<f64>,
    pub commit_sha: Option<String>,
    pub release_version: Option<String>,
    pub detected_at: Option<DateTime<Utc>>,
    pub first_seen_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub has_fix_dispatched: bool,
    pub fix_ai_run_id: Option<String>,
}

/// Configuration for [`correlate`].
#[derive(Debug, Clone, Default)]
pub struct CorrelatorOptions {
    pub connected_services: HashMap<String, HashSet<String>>,
    pub window_minutes: Option<i64>,
    pub now: Option<DateTime<Utc>>,
    pub max_summaries: Option<usize>,
    pub max_services: Option<usize>,
    pub max_title_length: Option<usize>,
    pub max_unified_summary_length: Option<usize>,
    pub set_apart: SetApart,
}

/// Member of a materialized episode (`InsightEpisodeMember`).
#[derive(Debug, Clone)]
pub struct InsightEpisodeMember {
    pub fingerprint: String,
    pub insight_type: String,
    pub title: String,
    pub severity: String,
    pub source: CorrelatorSource,
    pub insight_id: Option<String>,
    pub service_id: Option<String>,
    pub service_name: Option<String>,
    pub impact_priority_score: Option<f64>,
    pub commit_sha: Option<String>,
    pub release_version: Option<String>,
    pub has_fix_dispatched: bool,
    pub fix_ai_run_id: Option<String>,
    pub is_primary: bool,
    pub suppress_duplicate_fix_dispatch: bool,
    pub correlation: CorrelationEvidence,
}

/// Materialized episode (`InsightEpisode`).
#[derive(Debug, Clone)]
pub struct InsightEpisode {
    pub episode_key: String,
    pub primary: InsightEpisodeMember,
    pub siblings: Vec<InsightEpisodeMember>,
    pub members: Vec<InsightEpisodeMember>,
    pub is_correlated: bool,
    pub correlated_count: usize,
    pub correlated_types: Vec<String>,
    pub correlated_services: Vec<String>,
    pub correlated_summaries: Vec<CorrelatedFindingSummary>,
    pub unified_summary: String,
    pub truncated_sibling_count: usize,
    pub commit_sha: Option<String>,
    pub release_version: Option<String>,
    pub has_active_fix: bool,
    pub existing_fix_ai_run_id: Option<String>,
    pub window_start_at: Option<String>,
    pub window_end_at: Option<String>,
}

/// Correlation output (`InsightCorrelationResult`).
#[derive(Debug, Clone, Default)]
pub struct InsightCorrelationResult {
    pub episodes: Vec<InsightEpisode>,
    pub correlated_episodes: Vec<InsightEpisode>,
    pub member_by_fingerprint: HashMap<String, InsightEpisodeMember>,
    pub correlation_by_fingerprint: HashMap<String, CorrelationEvidence>,
}

#[derive(Debug, Clone)]
struct NormalizedNode {
    fingerprint: String,
    insight_type: String,
    title: String,
    severity: String,
    source: CorrelatorSource,
    insight_id: Option<String>,
    /// What its readers read: what it is about, by id. Empty where nobody can tell.
    about: Vec<String>,
    service_id: String,
    service_name: String,
    display_service_name: String,
    impact_priority_score: Option<f64>,
    commit_sha: Option<String>,
    release_version: Option<String>,
    window_start_ms: Option<i64>,
    window_end_ms: Option<i64>,
    has_fix_dispatched: bool,
    fix_ai_run_id: Option<String>,
    existing_episode_key: Option<String>,
}

/// How much an episode's evidence holds.
#[derive(Debug, Clone, Copy)]
struct SummaryLimits {
    summaries: usize,
    services: usize,
    title_length: usize,
    unified_summary_length: usize,
}

/// What some of an episode's findings say together.
#[derive(Debug, Clone, Default)]
struct EpisodeSummary {
    leading_fingerprint: String,
    count: usize,
    types: Vec<String>,
    services: Vec<String>,
    findings: Vec<CorrelatedFindingSummary>,
    truncated_count: usize,
    unified_summary: String,
    commit_sha: Option<String>,
    release_version: Option<String>,
}

struct WorkingEpisode {
    anchor: NormalizedNode,
    members: Vec<NormalizedNode>,
    commit_sha: Option<String>,
    release_version: Option<String>,
    window_start_ms: Option<i64>,
    window_end_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy)]
struct EpisodeMatchScore {
    episode_index: usize,
    shares_release: bool,
    same_service: bool,
    gap_ms: Option<i64>,
}

fn normalize_id(raw: Option<&str>) -> String {
    raw.unwrap_or_default().trim().to_ascii_lowercase()
}

fn normalize_name(raw: Option<&str>) -> String {
    raw.unwrap_or_default().trim().to_ascii_lowercase()
}

fn normalize_opt_lower(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().to_ascii_lowercase();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn sanitize_inline_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_space = false;
    for ch in value.chars() {
        let is_ws = ch == '\r' || ch == '\n' || ch == '\t' || ch.is_whitespace();
        if is_ws {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn truncate_text(value: &str, max_length: usize) -> String {
    let safe_max = max_length.max(1);
    let utf16_len: usize = value.encode_utf16().count();
    if utf16_len <= safe_max {
        return value.to_string();
    }
    if safe_max <= 1 {
        return slice_utf16(value, safe_max).to_string();
    }
    let prefix = slice_utf16(value, safe_max - 1).trim_end();
    format!("{prefix}…")
}

/// Exact UTF-16 dual FNV-1a 64-bit hex digest matching Node's `hashHex64`.
pub fn hash_hex_64(input: &str) -> String {
    let mut h1: u32 = 0x811c_9dc5;
    let mut h2: u32 = 0x9e37_79b9;

    for (i, code) in input.encode_utf16().enumerate() {
        let code_u32 = u32::from(code);
        h1 ^= code_u32;
        h1 = h1.wrapping_mul(0x0100_0193);

        h2 ^= code_u32.wrapping_add(i as u32);
        h2 = h2.wrapping_mul(0x85eb_ca6b);
    }

    h1 ^= h1 >> 16;
    h1 = h1.wrapping_mul(0x7feb_352d);
    h1 ^= h1 >> 15;

    h2 ^= h2 >> 16;
    h2 = h2.wrapping_mul(0x846c_a68b);
    h2 ^= h2 >> 15;

    format!("{h1:08x}{h2:08x}")
}

fn commit_shas_match(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if a.len() >= MIN_COMMIT_SHA_PREFIX_LENGTH && b.len() >= MIN_COMMIT_SHA_PREFIX_LENGTH {
        return a.starts_with(b) || b.starts_with(a);
    }
    false
}

fn read_json_str<'a>(value: Option<&'a Value>, path: &[&str]) -> Option<&'a str> {
    let mut current = value?;
    for key in path {
        current = current.as_object()?.get(*key)?;
    }
    current.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn read_json_f64(value: Option<&Value>, path: &[&str]) -> Option<f64> {
    let mut current = value?;
    for key in path {
        current = current.as_object()?.get(*key)?;
    }
    current.as_f64().filter(|v| v.is_finite())
}

fn extract_service_id(item: &CorrelatableInsightInput) -> String {
    let direct = normalize_id(item.telemetry_service_id.as_deref());
    if !direct.is_empty() {
        return direct;
    }
    let ev = item.evidence.as_ref();
    for path in [
        &["featureFlagRegression", "serviceId"][..],
        &["profile", "serviceId"][..],
        &["trace", "serviceId"][..],
        &["exception", "serviceId"][..],
        &["exceptionStackTrace", "serviceId"][..],
        &["log", "serviceId"][..],
        &["metric", "serviceId"][..],
        &["metricDrift", "primaryEntityId"][..],
        &["llmBadAnswer", "serviceId"][..],
        &["llmToolLoop", "serviceId"][..],
        &["llmCostRegression", "serviceId"][..],
    ] {
        if let Some(id) = read_json_str(ev, path) {
            return id.to_ascii_lowercase();
        }
    }
    String::new()
}

fn extract_raw_service_name(item: &CorrelatableInsightInput) -> &str {
    let names_a_service = item.telemetry_service_id.is_some();
    if is_about_no_service(&item.insight_type, !item.about.is_empty(), names_a_service) {
        return "";
    }
    if let Some(name) = item
        .service_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return name;
    }
    let ev = item.evidence.as_ref();
    if let Some(name) = ev
        .and_then(Value::as_object)
        .and_then(|e| e.get("logSpike"))
        .and_then(Value::as_object)
        .and_then(|s| s.get("topServices"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_object)
        .and_then(|first| first.get("serviceName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return name;
    }
    for path in [
        &["llmBadAnswer", "serviceName"][..],
        &["llmToolLoop", "serviceName"][..],
        &["llmCostRegression", "serviceName"][..],
    ] {
        if let Some(name) = read_json_str(ev, path) {
            return name;
        }
    }
    ""
}

fn extract_commit_sha(item: &CorrelatableInsightInput) -> Option<String> {
    if let Some(sha) = normalize_opt_lower(item.commit_sha.as_deref()) {
        return Some(sha);
    }
    let ev = item.evidence.as_ref();
    for path in [
        &["deployRegression", "response", "commitSha"][..],
        &["deployRegression", "commitSha"][..],
        &["llmCostRegression", "deployCommitSha"][..],
    ] {
        if let Some(sha) = read_json_str(ev, path) {
            return Some(sha.to_ascii_lowercase());
        }
    }
    None
}

fn extract_release_version(item: &CorrelatableInsightInput) -> Option<String> {
    if let Some(v) = normalize_opt_lower(item.release_version.as_deref()) {
        return Some(v);
    }
    let ev = item.evidence.as_ref();
    for path in [
        &["deployRegression", "version"][..],
        &["llmCostRegression", "deployVersion"][..],
    ] {
        if let Some(v) = read_json_str(ev, path) {
            return Some(v.to_ascii_lowercase());
        }
    }
    None
}

fn extract_impact_priority_score(item: &CorrelatableInsightInput) -> Option<f64> {
    item.impact_priority_score
        .filter(|v| v.is_finite())
        .or_else(|| read_json_f64(item.evidence.as_ref(), &["impactPriority", "score"]))
}

/// Deterministic primary root-finding comparator (`Ordering::Less` => `a` wins).
#[allow(clippy::too_many_arguments)]
pub fn compare_primary_priority(
    a_type: &str,
    a_score: Option<f64>,
    a_severity: &str,
    a_fingerprint: &str,
    b_type: &str,
    b_score: Option<f64>,
    b_severity: &str,
    b_fingerprint: &str,
) -> Ordering {
    primary_type_rank(a_type)
        .cmp(&primary_type_rank(b_type))
        .then_with(|| {
            let sa = a_score.filter(|v| v.is_finite()).unwrap_or(-1.0);
            let sb = b_score.filter(|v| v.is_finite()).unwrap_or(-1.0);
            sb.total_cmp(&sa)
        })
        .then_with(|| severity_rank(a_severity).cmp(&severity_rank(b_severity)))
        .then_with(|| a_fingerprint.cmp(b_fingerprint))
}

fn compare_nodes(a: &NormalizedNode, b: &NormalizedNode) -> Ordering {
    compare_primary_priority(
        &a.insight_type,
        a.impact_priority_score,
        &a.severity,
        &a.fingerprint,
        &b.insight_type,
        b.impact_priority_score,
        &b.severity,
        &b.fingerprint,
    )
}

fn normalize_adjacency(raw: &HashMap<String, HashSet<String>>) -> HashMap<String, HashSet<String>> {
    let mut adjacency: HashMap<String, HashSet<String>> = HashMap::new();
    for (raw_from, neighbours) in raw {
        let from_id = normalize_id(Some(raw_from));
        if from_id.is_empty() {
            continue;
        }
        for raw_to in neighbours {
            let to_id = normalize_id(Some(raw_to));
            if to_id.is_empty() || from_id == to_id {
                continue;
            }
            adjacency
                .entry(from_id.clone())
                .or_default()
                .insert(to_id.clone());
            adjacency.entry(to_id).or_default().insert(from_id.clone());
        }
    }
    adjacency
}

fn is_one_hop_adjacent(
    adjacency: &HashMap<String, HashSet<String>>,
    service_a: &str,
    service_b: &str,
) -> bool {
    if service_a.is_empty() || service_b.is_empty() || service_a == service_b {
        return false;
    }
    adjacency
        .get(service_a)
        .is_some_and(|s| s.contains(service_b))
        || adjacency
            .get(service_b)
            .is_some_and(|s| s.contains(service_a))
}

fn compute_interval_gap_ms(
    a_start: Option<i64>,
    a_end: Option<i64>,
    b_start: Option<i64>,
    b_end: Option<i64>,
) -> Option<i64> {
    let (a_start, a_end, b_start, b_end) = (a_start?, a_end?, b_start?, b_end?);
    Some(0_i64.max(a_start - b_end).max(b_start - a_end))
}

/// Deterministically cluster co-occurring candidates and open insights into
/// unified episodes (`InsightCorrelator.correlate`).
pub fn correlate(
    inputs: &[CorrelatableInsightInput],
    options: &CorrelatorOptions,
) -> InsightCorrelationResult {
    if inputs.is_empty() {
        return InsightCorrelationResult::default();
    }

    let window_minutes = options
        .window_minutes
        .filter(|&m| m >= 0)
        .unwrap_or(DEFAULT_CORRELATION_WINDOW_MINUTES);
    let window_ms = window_minutes.saturating_mul(60 * 1000);
    let at_least_one = |limit: Option<usize>, default| limit.filter(|&v| v >= 1).unwrap_or(default);
    let limits = SummaryLimits {
        summaries: at_least_one(options.max_summaries, MAX_CORRELATED_SUMMARIES),
        services: at_least_one(options.max_services, MAX_CORRELATED_SERVICES),
        title_length: at_least_one(options.max_title_length, MAX_CORRELATED_TITLE_LENGTH),
        unified_summary_length: at_least_one(
            options.max_unified_summary_length,
            MAX_UNIFIED_SUMMARY_LENGTH,
        ),
    };

    let adjacency = normalize_adjacency(&options.connected_services);
    let default_timestamp_ms = options.now.map(|t| t.timestamp_millis());
    let correlated_at_iso = options
        .now
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));

    // Step 1: Normalize and deduplicate by fingerprint.
    let mut nodes = normalize_and_deduplicate(inputs, window_ms, default_timestamp_ms);

    // Step 2: Unambiguously fill missing serviceIds from unique serviceName -> serviceId mappings.
    resolve_unambiguous_service_ids(&mut nodes);

    // Step 3: Canonical sort so clustering is 100% invariant to input ordering.
    nodes.sort_by(compare_nodes);

    // Step 4: Anchor-first deterministic clustering.
    let mut working_episodes: Vec<WorkingEpisode> = Vec::new();
    for node in nodes {
        let mut best_match: Option<EpisodeMatchScore> = None;
        for (idx, ep) in working_episodes.iter().enumerate() {
            if let Some(m) = evaluate_episode_match(&node, ep, idx, &adjacency, window_ms) {
                if best_match.is_none_or(|curr| is_better_match(m, curr)) {
                    best_match = Some(m);
                }
            }
        }

        if let Some(m) = best_match {
            if let Some(target) = working_episodes.get_mut(m.episode_index) {
                if target.commit_sha.is_none() && node.commit_sha.is_some() {
                    target.commit_sha = node.commit_sha.clone();
                }
                if target.release_version.is_none() && node.release_version.is_some() {
                    target.release_version = node.release_version.clone();
                }
                if let Some(start) = node.window_start_ms {
                    target.window_start_ms =
                        Some(target.window_start_ms.map_or(start, |prev| prev.min(start)));
                }
                if let Some(end) = node.window_end_ms {
                    target.window_end_ms =
                        Some(target.window_end_ms.map_or(end, |prev| prev.max(end)));
                }
                target.members.push(node);
            }
        } else {
            working_episodes.push(WorkingEpisode {
                commit_sha: node.commit_sha.clone(),
                release_version: node.release_version.clone(),
                window_start_ms: node.window_start_ms,
                window_end_ms: node.window_end_ms,
                anchor: node.clone(),
                members: vec![node],
            });
        }
    }

    // Step 5: Materialize episodes, episodeKeys, and bounded unified evidence summaries.
    let mut used_episode_keys: HashSet<String> = HashSet::new();
    let mut episodes = Vec::with_capacity(working_episodes.len());
    let mut correlated_episodes = Vec::new();
    let mut member_by_fingerprint = HashMap::new();
    let mut correlation_by_fingerprint = HashMap::new();

    for working in working_episodes {
        let episode = build_episode(
            &working,
            &mut used_episode_keys,
            limits,
            &options.set_apart,
            correlated_at_iso.as_deref(),
        );
        if episode.is_correlated {
            correlated_episodes.push(episode.clone());
        }
        for member in &episode.members {
            member_by_fingerprint.insert(member.fingerprint.clone(), member.clone());
            if episode.is_correlated {
                correlation_by_fingerprint
                    .insert(member.fingerprint.clone(), member.correlation.clone());
            }
        }
        episodes.push(episode);
    }

    InsightCorrelationResult {
        episodes,
        correlated_episodes,
        member_by_fingerprint,
        correlation_by_fingerprint,
    }
}

fn normalize_and_deduplicate(
    inputs: &[CorrelatableInsightInput],
    window_ms: i64,
    default_timestamp_ms: Option<i64>,
) -> Vec<NormalizedNode> {
    let mut by_fingerprint: HashMap<String, NormalizedNode> = HashMap::new();
    for input in inputs {
        let fingerprint = input.fingerprint.trim();
        if fingerprint.is_empty() {
            continue;
        }
        let normalized = normalize_node(input, fingerprint, window_ms, default_timestamp_ms);
        match by_fingerprint.get(fingerprint) {
            None => {
                by_fingerprint.insert(fingerprint.to_string(), normalized);
            }
            Some(existing) => {
                let merged = merge_duplicate_nodes(existing, &normalized);
                by_fingerprint.insert(fingerprint.to_string(), merged);
            }
        }
    }
    by_fingerprint.into_values().collect()
}

fn normalize_node(
    input: &CorrelatableInsightInput,
    fingerprint: &str,
    window_ms: i64,
    default_timestamp_ms: Option<i64>,
) -> NormalizedNode {
    let service_id = extract_service_id(input);
    let raw_service_name = extract_raw_service_name(input);
    let service_name = normalize_name(Some(raw_service_name));
    let display_service_name = sanitize_inline_text(raw_service_name);
    let impact_priority_score = extract_impact_priority_score(input);
    let commit_sha = extract_commit_sha(input);
    let release_version = extract_release_version(input);
    let fix_ai_run_id = input
        .fix_ai_run_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let has_fix_dispatched = input.has_fix_dispatched || fix_ai_run_id.is_some();
    let insight_id = input
        .insight_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let existing_episode_key = parse_correlation_evidence(input.evidence.as_ref()).and_then(|c| {
        if c.is_primary && c.primary_fingerprint == fingerprint {
            let trimmed = c.episode_key.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        } else {
            None
        }
    });

    let observed_ms = input
        .detected_at
        .or(input.last_seen_at)
        .or(input.first_seen_at)
        .map(|dt| dt.timestamp_millis())
        .or(default_timestamp_ms);

    let deploy_change_ms =
        read_json_str(input.evidence.as_ref(), &["deployRegression", "changeTime"])
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis());

    let (window_start_ms, window_end_ms) = match deploy_change_ms {
        None => (observed_ms, observed_ms),
        Some(deploy_ms) => match observed_ms {
            None => (Some(deploy_ms), Some(deploy_ms)),
            Some(obs_ms) => {
                let span_cap_ms = (window_ms.saturating_mul(2)).max(MAX_DEPLOY_DETECTION_SPAN_MS);
                if deploy_ms <= obs_ms && obs_ms - deploy_ms <= span_cap_ms {
                    (Some(deploy_ms), Some(obs_ms))
                } else {
                    (Some(deploy_ms), Some(deploy_ms))
                }
            }
        },
    };

    let title_src = if input.title.trim().is_empty() {
        input.insight_type.as_str()
    } else {
        input.title.as_str()
    };

    NormalizedNode {
        fingerprint: fingerprint.to_string(),
        insight_type: input.insight_type.clone(),
        title: sanitize_inline_text(title_src),
        severity: input.severity.clone(),
        source: input.source,
        insight_id,
        about: input
            .about
            .iter()
            .map(|id| normalize_id(Some(id)))
            .collect(),
        service_id,
        service_name,
        display_service_name,
        impact_priority_score,
        commit_sha,
        release_version,
        window_start_ms,
        window_end_ms,
        has_fix_dispatched,
        fix_ai_run_id,
        existing_episode_key,
    }
}

fn merge_duplicate_nodes(a: &NormalizedNode, b: &NormalizedNode) -> NormalizedNode {
    let (preferred, fallback) = if a.source != b.source {
        if a.source == CorrelatorSource::Candidate {
            (a, b)
        } else {
            (b, a)
        }
    } else if compare_nodes(a, b) != Ordering::Greater {
        (a, b)
    } else {
        (b, a)
    };

    let window_start_ms = match (preferred.window_start_ms, fallback.window_start_ms) {
        (Some(p), Some(f)) => Some(p.min(f)),
        (p, f) => p.or(f),
    };
    let window_end_ms = match (preferred.window_end_ms, fallback.window_end_ms) {
        (Some(p), Some(f)) => Some(p.max(f)),
        (p, f) => p.or(f),
    };

    NormalizedNode {
        fingerprint: preferred.fingerprint.clone(),
        insight_type: preferred.insight_type.clone(),
        title: if !preferred.title.is_empty() {
            preferred.title.clone()
        } else {
            fallback.title.clone()
        },
        severity: preferred.severity.clone(),
        source: preferred.source,
        insight_id: preferred
            .insight_id
            .clone()
            .or_else(|| fallback.insight_id.clone()),
        about: match preferred.about == fallback.about {
            true => preferred.about.clone(),
            false => Vec::new(),
        },
        service_id: if !preferred.service_id.is_empty() {
            preferred.service_id.clone()
        } else {
            fallback.service_id.clone()
        },
        service_name: if !preferred.service_name.is_empty() {
            preferred.service_name.clone()
        } else {
            fallback.service_name.clone()
        },
        display_service_name: if !preferred.display_service_name.is_empty() {
            preferred.display_service_name.clone()
        } else {
            fallback.display_service_name.clone()
        },
        impact_priority_score: preferred
            .impact_priority_score
            .or(fallback.impact_priority_score),
        commit_sha: preferred
            .commit_sha
            .clone()
            .or_else(|| fallback.commit_sha.clone()),
        release_version: preferred
            .release_version
            .clone()
            .or_else(|| fallback.release_version.clone()),
        window_start_ms,
        window_end_ms,
        has_fix_dispatched: preferred.has_fix_dispatched || fallback.has_fix_dispatched,
        fix_ai_run_id: preferred
            .fix_ai_run_id
            .clone()
            .or_else(|| fallback.fix_ai_run_id.clone()),
        existing_episode_key: fallback
            .existing_episode_key
            .clone()
            .or_else(|| preferred.existing_episode_key.clone()),
    }
}

fn resolve_unambiguous_service_ids(nodes: &mut [NormalizedNode]) {
    let mut ids_by_name: HashMap<String, HashSet<String>> = HashMap::new();
    for node in nodes.iter() {
        if !node.service_name.is_empty() && !node.service_id.is_empty() {
            ids_by_name
                .entry(node.service_name.clone())
                .or_default()
                .insert(node.service_id.clone());
        }
    }
    for node in nodes.iter_mut() {
        if node.service_id.is_empty() && !node.service_name.is_empty() {
            if let Some(ids) = ids_by_name.get(&node.service_name) {
                if ids.len() == 1 {
                    if let Some(only) = ids.iter().next() {
                        node.service_id = only.clone();
                    }
                }
            }
        }
    }
}

fn evaluate_episode_match(
    node: &NormalizedNode,
    episode: &WorkingEpisode,
    episode_index: usize,
    adjacency: &HashMap<String, HashSet<String>>,
    window_ms: i64,
) -> Option<EpisodeMatchScore> {
    let anchor = &episode.anchor;

    // 1. Service proximity (same service OR 1-hop connected edge).
    let same_service = if !node.service_id.is_empty() && !anchor.service_id.is_empty() {
        node.service_id == anchor.service_id
    } else if !node.service_name.is_empty() && !anchor.service_name.is_empty() {
        node.service_name == anchor.service_name
    } else {
        false
    };

    let one_hop_connected = !same_service
        && !node.service_id.is_empty()
        && !anchor.service_id.is_empty()
        && is_one_hop_adjacent(adjacency, &node.service_id, &anchor.service_id);

    if !same_service && !one_hop_connected {
        return None;
    }

    // 2. Release/commit compatibility.
    let has_commit_conflict = match (node.commit_sha.as_deref(), episode.commit_sha.as_deref()) {
        (Some(a), Some(b)) => !commit_shas_match(a, b),
        _ => false,
    };
    let has_version_conflict = match (
        node.release_version.as_deref(),
        episode.release_version.as_deref(),
    ) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    };
    if has_commit_conflict || has_version_conflict {
        return None;
    }

    // 3. Shared commit/release OR overlapping deploy/time window.
    let shares_commit = match (node.commit_sha.as_deref(), episode.commit_sha.as_deref()) {
        (Some(a), Some(b)) => commit_shas_match(a, b),
        _ => false,
    };
    let shares_version = match (
        node.release_version.as_deref(),
        episode.release_version.as_deref(),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    };
    let shares_release = shares_commit || shares_version;

    let gap_ms = compute_interval_gap_ms(
        node.window_start_ms,
        node.window_end_ms,
        anchor.window_start_ms,
        anchor.window_end_ms,
    );
    let overlaps_window = gap_ms.is_some_and(|g| g <= window_ms);

    if !shares_release && !overlaps_window {
        return None;
    }

    Some(EpisodeMatchScore {
        episode_index,
        shares_release,
        same_service,
        gap_ms,
    })
}

fn is_better_match(candidate: EpisodeMatchScore, current: EpisodeMatchScore) -> bool {
    if candidate.shares_release != current.shares_release {
        return candidate.shares_release;
    }
    if candidate.same_service != current.same_service {
        return candidate.same_service;
    }
    let cand_gap = candidate.gap_ms.unwrap_or(i64::MAX);
    let curr_gap = current.gap_ms.unwrap_or(i64::MAX);
    if cand_gap != curr_gap {
        return cand_gap < curr_gap;
    }
    candidate.episode_index < current.episode_index
}

fn build_episode_key(
    working: &WorkingEpisode,
    primary: &NormalizedNode,
    used_keys: &mut HashSet<String>,
) -> String {
    if let Some(existing) = primary.existing_episode_key.as_ref() {
        if !used_keys.contains(existing) {
            used_keys.insert(existing.clone());
            return existing.clone();
        }
    }

    let scope_service = if !primary.service_id.is_empty() {
        primary.service_id.as_str()
    } else if !primary.service_name.is_empty() {
        primary.service_name.as_str()
    } else {
        "global"
    };
    let release_tag = working
        .commit_sha
        .as_deref()
        .or(working.release_version.as_deref())
        .unwrap_or("");
    let base_seed = format!("{scope_service}|{}|{release_tag}", primary.fingerprint);
    let mut key = format!("ep-{}", hash_hex_64(&base_seed));

    if used_keys.contains(&key) {
        let disambiguator = match working.window_start_ms {
            Some(ms) => ms.to_string(),
            None => used_keys.len().to_string(),
        };
        key = format!(
            "ep-{}",
            hash_hex_64(&format!("{base_seed}|{disambiguator}"))
        );
    }

    used_keys.insert(key.clone());
    key
}

fn build_unified_summary(
    total_count: usize,
    primary: &CorrelatedFindingSummary,
    siblings: &[CorrelatedFindingSummary],
    correlated_services: &[String],
    truncated_sibling_count: usize,
    max_length: usize,
) -> String {
    let services_part = if correlated_services.is_empty() {
        String::new()
    } else {
        format!(" across {}", correlated_services.join(", "))
    };

    if total_count <= 1 {
        return truncate_text(
            &format!(
                "Standalone finding{services_part}: {} — {}.",
                primary.insight_type, primary.title
            ),
            max_length,
        );
    }

    let primary_service = primary
        .service_name
        .as_deref()
        .or(primary.service_id.as_deref())
        .unwrap_or("");

    let sibling_descriptions: Vec<String> = siblings
        .iter()
        .map(|sibling| {
            let sibling_service = sibling
                .service_name
                .as_deref()
                .or(sibling.service_id.as_deref())
                .unwrap_or("");
            let service_note = if !sibling_service.is_empty() && sibling_service != primary_service
            {
                format!(" on {sibling_service}")
            } else {
                String::new()
            };
            format!("{}{service_note} ({})", sibling.insight_type, sibling.title)
        })
        .collect();

    let overflow_note = if truncated_sibling_count > 0 {
        format!(" (+{truncated_sibling_count} more)")
    } else {
        String::new()
    };

    let raw = format!(
        "Correlated episode ({total_count} findings{services_part}): primary {} — {}; correlated with {}{overflow_note}.",
        primary.insight_type,
        primary.title,
        sibling_descriptions.join("; ")
    );
    truncate_text(&raw, max_length)
}

/// Sums `members` of an episode up, the first of them as the leading one.
fn summarize(members: &[&NormalizedNode], limits: SummaryLimits) -> EpisodeSummary {
    let mut types: Vec<String> = Vec::new();
    let mut seen_types: HashSet<&str> = HashSet::new();
    for member in members {
        if seen_types.insert(member.insight_type.as_str()) {
            types.push(member.insight_type.clone());
        }
    }

    let mut services: Vec<String> = Vec::new();
    let mut seen_services: HashSet<String> = HashSet::new();
    for member in members {
        let label = if !member.display_service_name.is_empty() {
            member.display_service_name.as_str()
        } else {
            member.service_id.as_str()
        };
        if label.is_empty() {
            continue;
        }
        let norm_key = label.to_ascii_lowercase();
        if seen_services.insert(norm_key) && services.len() < limits.services {
            services.push(label.to_string());
        }
    }

    let findings: Vec<CorrelatedFindingSummary> = members
        .iter()
        .take(limits.summaries)
        .enumerate()
        .map(|(idx, member)| CorrelatedFindingSummary {
            fingerprint: member.fingerprint.clone(),
            insight_type: member.insight_type.clone(),
            title: truncate_text(&member.title, limits.title_length),
            severity: member.severity.clone(),
            service_id: (!member.service_id.is_empty()).then(|| member.service_id.clone()),
            service_name: (!member.display_service_name.is_empty())
                .then(|| member.display_service_name.clone()),
            is_primary: idx == 0,
        })
        .collect();
    let Some((leading, siblings)) = findings.split_first() else {
        return EpisodeSummary::default();
    };

    let truncated_count = members.len().saturating_sub(findings.len());
    EpisodeSummary {
        leading_fingerprint: leading.fingerprint.clone(),
        count: members.len(),
        unified_summary: build_unified_summary(
            members.len(),
            leading,
            siblings,
            &services,
            truncated_count,
            limits.unified_summary_length,
        ),
        types,
        services,
        truncated_count,
        commit_sha: members.iter().find_map(|member| member.commit_sha.clone()),
        release_version: members
            .iter()
            .find_map(|member| member.release_version.clone()),
        findings,
    }
}

/// Whether everybody who reads the insight of `member` may read of the episode's finding `other`:
/// it is the same one, or about the same, or about what is set apart from nobody. A finding that
/// does not say what it is about is told only where nothing is set apart.
fn is_told_of(member: &NormalizedNode, other: &NormalizedNode, set_apart: &SetApart) -> bool {
    let is_known = !other.about.is_empty();
    set_apart.is_empty()
        || other.fingerprint == member.fingerprint
        || (is_known && member.about == other.about)
        || (is_known && !other.about.iter().any(|id| set_apart.has(id)))
}

/// What the insight of `member` tells of its episode, of which `whole` tells everything.
fn told_to_readers_of(
    member: &NormalizedNode,
    working: &WorkingEpisode,
    whole: &EpisodeSummary,
    limits: SummaryLimits,
    set_apart: &SetApart,
) -> EpisodeSummary {
    let told_of: Vec<&NormalizedNode> = working
        .members
        .iter()
        .filter(|other| is_told_of(member, other, set_apart))
        .collect();
    if told_of.len() == working.members.len() {
        whole.clone()
    } else {
        summarize(&told_of, limits)
    }
}

fn build_episode(
    working: &WorkingEpisode,
    used_keys: &mut HashSet<String>,
    limits: SummaryLimits,
    set_apart: &SetApart,
    correlated_at_iso: Option<&str>,
) -> InsightEpisode {
    let primary_node = &working.members[0];
    let episode_key = build_episode_key(working, primary_node, used_keys);
    let is_correlated = working.members.len() >= 2;
    let whole = summarize(&working.members.iter().collect::<Vec<_>>(), limits);

    let active_fix_member = working.members.iter().find(|m| m.has_fix_dispatched);
    let has_active_fix = active_fix_member.is_some();
    let existing_fix_ai_run_id = active_fix_member.and_then(|m| m.fix_ai_run_id.clone());

    let members: Vec<InsightEpisodeMember> = working
        .members
        .iter()
        .enumerate()
        .map(|(idx, member)| {
            let is_primary = idx == 0;
            let other_has_fix = working
                .members
                .iter()
                .any(|other| other.fingerprint != member.fingerprint && other.has_fix_dispatched);
            let suppress_duplicate_fix_dispatch = !is_primary || other_has_fix;

            let told = told_to_readers_of(member, working, &whole, limits, set_apart);
            let correlation = CorrelationEvidence {
                episode_key: episode_key.clone(),
                is_primary,
                primary_fingerprint: told.leading_fingerprint,
                correlated_count: told.count,
                correlated_types: told.types,
                correlated_services: (!told.services.is_empty()).then_some(told.services),
                correlated_summaries: told.findings,
                unified_summary: told.unified_summary,
                suppress_duplicate_fix_dispatch,
                commit_sha: told.commit_sha,
                release_version: told.release_version,
                truncated_sibling_count: (told.truncated_count > 0).then_some(told.truncated_count),
                correlated_at: correlated_at_iso.map(str::to_string),
            };

            InsightEpisodeMember {
                fingerprint: member.fingerprint.clone(),
                insight_type: member.insight_type.clone(),
                title: member.title.clone(),
                severity: member.severity.clone(),
                source: member.source,
                insight_id: member.insight_id.clone(),
                service_id: (!member.service_id.is_empty()).then(|| member.service_id.clone()),
                service_name: (!member.display_service_name.is_empty())
                    .then(|| member.display_service_name.clone()),
                impact_priority_score: member.impact_priority_score,
                commit_sha: member.commit_sha.clone(),
                release_version: member.release_version.clone(),
                has_fix_dispatched: member.has_fix_dispatched,
                fix_ai_run_id: member.fix_ai_run_id.clone(),
                is_primary,
                suppress_duplicate_fix_dispatch,
                correlation,
            }
        })
        .collect();

    let primary = members[0].clone();
    let siblings = members[1..].to_vec();

    let window_start_at = working
        .window_start_ms
        .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    let window_end_at = working
        .window_end_ms
        .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));

    InsightEpisode {
        episode_key,
        primary,
        siblings,
        correlated_count: members.len(),
        members,
        is_correlated,
        correlated_types: whole.types,
        correlated_services: whole.services,
        correlated_summaries: whole.findings,
        unified_summary: whole.unified_summary,
        truncated_sibling_count: whole.truncated_count,
        commit_sha: working.commit_sha.clone(),
        release_version: working.release_version.clone(),
        has_active_fix,
        existing_fix_ai_run_id,
        window_start_at,
        window_end_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_input(
        fp: &str,
        insight_type: &str,
        service_id: Option<&str>,
        service_name: Option<&str>,
        now: DateTime<Utc>,
    ) -> CorrelatableInsightInput {
        CorrelatableInsightInput {
            fingerprint: fp.to_string(),
            insight_type: insight_type.to_string(),
            title: format!("Title {fp}"),
            severity: "High".to_string(),
            source: CorrelatorSource::Candidate,
            insight_id: None,
            telemetry_service_id: service_id.map(str::to_string),
            about: service_id.map(str::to_string).into_iter().collect(),
            service_name: service_name.map(str::to_string),
            evidence: None,
            impact_priority_score: None,
            commit_sha: None,
            release_version: None,
            detected_at: Some(now),
            first_seen_at: None,
            last_seen_at: None,
            has_fix_dispatched: false,
            fix_ai_run_id: None,
        }
    }

    #[test]
    fn clusters_same_service_and_one_hop_neighbors_in_canonical_order() {
        let now = Utc::now();
        let a = mk_input(
            "fp-log",
            ERROR_LOG_SPIKE,
            Some("svc-a"),
            Some("checkout"),
            now,
        );
        let b = mk_input(
            "fp-deploy",
            DEPLOY_REGRESSION,
            Some("svc-a"),
            Some("checkout"),
            now,
        );
        let c = mk_input(
            "fp-exc",
            NEW_EXCEPTION,
            Some("svc-b"),
            Some("payments"),
            now,
        );

        let mut adj = HashMap::new();
        adj.insert("svc-a".to_string(), HashSet::from(["svc-b".to_string()]));
        let opts = CorrelatorOptions {
            connected_services: adj,
            now: Some(now),
            ..Default::default()
        };

        let r1 = correlate(&[a.clone(), b.clone(), c.clone()], &opts);
        let r2 = correlate(&[c, a, b], &opts);

        assert_eq!(r1.correlated_episodes.len(), 1);
        assert_eq!(r2.correlated_episodes.len(), 1);
        assert_eq!(
            r1.correlated_episodes[0].episode_key,
            r2.correlated_episodes[0].episode_key
        );
        let ep = &r1.correlated_episodes[0];
        assert_eq!(ep.primary.fingerprint, "fp-deploy");
        assert!(ep.primary.is_primary);
        assert!(!ep.primary.suppress_duplicate_fix_dispatch);
        assert_eq!(ep.correlated_count, 3);
        for sibling in &ep.siblings {
            assert!(!sibling.is_primary);
            assert!(sibling.suppress_duplicate_fix_dispatch);
        }
    }

    #[test]
    fn a_cluster_that_is_called_like_a_service_shares_no_episode_with_it() {
        let now = Utc::now();
        let checkout = Some("checkout");
        let deploy = mk_input("fp-deploy", DEPLOY_REGRESSION, Some("svc-a"), checkout, now);
        let mut of_another = mk_input("fp-log", ERROR_LOG_SPIKE, None, checkout, now);
        of_another.about = vec!["cluster-a".to_string()];
        of_another.evidence = Some(serde_json::json!({
            "logSpike": { "topServices": [{ "serviceName": "checkout", "count": 300 }] }
        }));
        let options = CorrelatorOptions {
            now: Some(now),
            ..Default::default()
        };
        let episodes = |other: &CorrelatableInsightInput| {
            let told = correlate(&[deploy.clone(), other.clone()], &options);
            told.correlated_episodes.len()
        };
        assert_eq!(episodes(&of_another), 0);
        // What a web application's visitors met goes by the application's name.
        of_another.insight_type = RUM_FRUSTRATION_SPIKE.to_string();
        assert_eq!(episodes(&of_another), 1);
    }

    #[test]
    fn an_insight_tells_of_the_findings_its_readers_read() {
        let now = Utc::now();
        let of_payroll = (Some("svc-payroll"), Some("payroll"));
        let of_shop = (Some("svc-shop"), Some("shop"));
        let input = |fp: &str, insight_type: &str, of: (Option<&str>, Option<&str>)| {
            mk_input(fp, insight_type, of.0, of.1, now)
        };
        let mut deploy = input("fp-deploy", DEPLOY_REGRESSION, of_payroll);
        deploy.commit_sha = Some("aaaa1111".to_string());
        let inputs = [
            deploy,
            input("fp-exc", NEW_EXCEPTION, of_shop),
            input("fp-log", ERROR_LOG_SPIKE, of_shop),
            // Of a web application that has the service's name, and that nobody could tell.
            input("fp-rum", RUM_FRUSTRATION_SPIKE, (None, Some("shop"))),
        ];
        let next_to = |service: &str| HashSet::from([service.to_string()]);
        let connected_services = HashMap::from([
            ("svc-shop".to_string(), next_to("svc-payroll")),
            ("svc-payroll".to_string(), next_to("svc-shop")),
        ]);
        let correlated = |set_apart: SetApart| {
            let options = CorrelatorOptions {
                connected_services: connected_services.clone(),
                now: Some(now),
                set_apart,
                ..Default::default()
            };
            let result = correlate(&inputs, &options);
            assert_eq!(result.correlated_episodes.len(), 1);
            assert_eq!(result.correlated_episodes[0].correlated_count, 4);
            result.correlation_by_fingerprint
        };
        let told = |correlation: &CorrelationEvidence| -> Vec<String> {
            let findings = correlation.correlated_summaries.iter();
            findings.map(|it| it.fingerprint.clone()).collect()
        };
        let everything = ["fp-deploy", "fp-exc", "fp-log", "fp-rum"];

        // Where nothing is set apart, each of them tells of all.
        let open = correlated(SetApart::default());
        for fingerprint in everything {
            let mut findings = told(&open[fingerprint]);
            findings.sort_unstable();
            assert_eq!(findings, everything);
            assert_eq!(open[fingerprint].primary_fingerprint, "fp-deploy");
            assert_eq!(open[fingerprint].commit_sha.as_deref(), Some("aaaa1111"));
        }

        let narrowed = correlated(SetApart::of(["SVC-PAYROLL"]));
        let of_exception = &narrowed["fp-exc"];
        let mut findings = told(of_exception);
        findings.sort_unstable();
        assert_eq!(findings, ["fp-exc", "fp-log"]);
        assert_eq!(of_exception.correlated_count, 2);
        assert_eq!(of_exception.primary_fingerprint, told(of_exception)[0]);
        assert_eq!(
            of_exception.correlated_services,
            Some(vec!["shop".to_string()])
        );
        assert_eq!(of_exception.commit_sha, None);
        let written = serde_json::to_string(of_exception).unwrap_or_default();
        assert!(
            !written.contains("payroll") && !written.contains("fp-deploy"),
            "{written}"
        );
        // Which of them the episode's fix is for stays as it is.
        assert_eq!(of_exception.episode_key, open["fp-exc"].episode_key);
        assert!(!of_exception.is_primary && of_exception.suppress_duplicate_fix_dispatch);

        // Whoever reads payroll's insight reads payroll, and the shop.
        let mut findings = told(&narrowed["fp-deploy"]);
        findings.sort_unstable();
        assert_eq!(findings, ["fp-deploy", "fp-exc", "fp-log"]);
        assert!(narrowed["fp-deploy"].is_primary);
        assert_eq!(narrowed["fp-deploy"].primary_fingerprint, "fp-deploy");

        // One that tells of no other stands alone.
        let alone = correlated(SetApart::of(["svc-payroll", "svc-shop"]));
        assert_eq!(told(&alone["fp-deploy"]), ["fp-deploy"]);
        assert_eq!(
            alone["fp-deploy"].unified_summary,
            "Standalone finding across payroll: DeployRegression — Title fp-deploy."
        );
        assert_eq!(told(&alone["fp-rum"]), ["fp-rum"]);
    }

    #[test]
    fn an_insight_about_no_service_tells_of_what_its_readers_read() {
        let now = Utc::now();
        let about = |fp: &str, insight_type: &str, ids: &[&str]| {
            let mut input = mk_input(fp, insight_type, None, Some("shop"), now);
            input.about = ids.iter().map(ToString::to_string).collect();
            // The service their evidence names brings them together: a host's name does not.
            input.evidence = Some(serde_json::json!({ "metric": { "serviceId": "svc-shop" } }));
            input
        };
        let inputs = [
            about("fp-app", RUM_FRUSTRATION_SPIKE, &["app"]),
            about("fp-vitals", RUM_WEB_VITALS_REGRESSION, &["APP"]),
            about("fp-host", NEW_EXCEPTION, &["host"]),
            about("fp-table", ERROR_LOG_SPIKE, &["orders", "store"]),
        ];
        let told = |set_apart: &[&str], fingerprint: &str| -> Vec<String> {
            let options = CorrelatorOptions {
                now: Some(now),
                set_apart: SetApart::of(set_apart),
                ..Default::default()
            };
            let result = correlate(&inputs, &options);
            let findings = &result.correlation_by_fingerprint[fingerprint].correlated_summaries;
            let mut told: Vec<_> = findings.iter().map(|it| it.fingerprint.clone()).collect();
            told.sort_unstable();
            told
        };
        let everything = ["fp-app", "fp-host", "fp-table", "fp-vitals"];
        assert_eq!(told(&["another"], "fp-host"), everything);
        assert_eq!(told(&["app"], "fp-host"), ["fp-host", "fp-table"]);
        assert_eq!(told(&["app"], "fp-app"), everything);
        assert_eq!(
            told(&["app", "host"], "fp-vitals"),
            ["fp-app", "fp-table", "fp-vitals"]
        );
        // A table goes with the data store it is in.
        assert_eq!(
            told(&["store"], "fp-app"),
            ["fp-app", "fp-host", "fp-vitals"]
        );
    }

    #[test]
    fn keeps_conflicting_releases_separate() {
        let now = Utc::now();
        let mut a = mk_input("fp-1", DEPLOY_REGRESSION, Some("svc-a"), Some("api"), now);
        a.commit_sha = Some("aaaa1111".to_string());
        let mut b = mk_input("fp-2", NEW_EXCEPTION, Some("svc-a"), Some("api"), now);
        b.commit_sha = Some("bbbb2222".to_string());

        let res = correlate(
            &[a, b],
            &CorrelatorOptions {
                now: Some(now),
                ..Default::default()
            },
        );
        assert!(res.correlated_episodes.is_empty());
        assert_eq!(res.episodes.len(), 2);
    }

    #[test]
    fn suppresses_primary_when_sibling_already_has_fix_dispatched() {
        let now = Utc::now();
        let a = mk_input(
            "fp-deploy",
            DEPLOY_REGRESSION,
            Some("svc-a"),
            Some("api"),
            now,
        );
        let mut b = mk_input("fp-exc", NEW_EXCEPTION, Some("svc-a"), Some("api"), now);
        b.has_fix_dispatched = true;
        b.fix_ai_run_id = Some("run-123".to_string());

        let res = correlate(
            &[a, b],
            &CorrelatorOptions {
                now: Some(now),
                ..Default::default()
            },
        );
        assert_eq!(res.correlated_episodes.len(), 1);
        let ep = &res.correlated_episodes[0];
        assert!(ep.has_active_fix);
        assert_eq!(ep.existing_fix_ai_run_id.as_deref(), Some("run-123"));
        assert!(ep.primary.suppress_duplicate_fix_dispatch);
    }
}

#[cfg(test)]
#[path = "correlator_tests.rs"]
mod coverage_tests;
