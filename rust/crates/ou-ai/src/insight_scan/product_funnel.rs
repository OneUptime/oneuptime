//! AI Insights' product funnel drop (Node's `ProductFunnelDropDetector`): a step of a product
//! funnel whose conversion fell clearly over the last six hours against the 24 hours before -
//! of a funnel the team saved, or of a flow from one page or event to the next most people take,
//! for an app with no saved funnel - with what it came with: more sessions with errors, slower or
//! failing browser requests, a release.
//!
//! A saved funnel is read as its Funnels page reads it ([`super::funnel_read`]); so that both
//! windows' people have the same time to finish it, the recent window ends the funnel's window
//! before now (at most an hour). A flow is each session's first pages and events, in order, from
//! the app's product analytics events. Deterministic: no LLM.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{ChParamType, ClickHouseClient, ParamOptions, Statement};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::funnel_read::{
    read_funnel, FunnelDefinition, FunnelRead, FunnelStepCount, EVENT_KIND_CUSTOM, EVENT_KIND_PAGE,
    EVENT_KIND_SESSION,
};
use super::rum_ux::{
    code_span, format_release_correlation_bullet, interactive_read_settings, js_number,
    load_active_rum_applications, load_recent_change_events, match_release_correlation,
    normalize_rum_route_for_fingerprint, normalize_sensitivity_multiplier, read_non_negative_int,
    read_optional_finite_number, read_trimmed_string, round_to, ActiveRumApplication,
    ReleaseCorrelation,
};
use super::{
    clickhouse_time, to_fixed, DetectorContext, InsightCandidate, InsightDetector,
    PRODUCT_FUNNEL_DROP, SEVERITY_HIGH, SEVERITY_MEDIUM,
};

/// The window a drop is looked for in (`PRODUCT_FUNNEL_RECENT_WINDOW_HOURS`).
pub const PRODUCT_FUNNEL_RECENT_WINDOW_HOURS: i64 = 6;
/// The baseline: the 24 hours before it (`PRODUCT_FUNNEL_BASELINE_WINDOW_HOURS`).
pub const PRODUCT_FUNNEL_BASELINE_WINDOW_HOURS: i64 = 24;
/// The longest a saved funnel's people are given to finish it here
/// (`PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS`).
pub const PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS: i64 = 60 * 60 * 1000;
/// The fewest people a step needs in each window (`PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS`).
pub const PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS: u64 = 30;
/// The fewest who went on in the baseline (`PRODUCT_FUNNEL_MIN_BASELINE_CONVERTED`).
pub const PRODUCT_FUNNEL_MIN_BASELINE_CONVERTED: u64 = 5;
/// A flow fewer than one in ten took before is none (`PRODUCT_FUNNEL_MIN_INFERRED_BASELINE_RATE`).
pub const PRODUCT_FUNNEL_MIN_INFERRED_BASELINE_RATE: f64 = 0.1;
/// A fall of 15 points is a drop (`PRODUCT_FUNNEL_MIN_PP_DROP`) ...
pub const PRODUCT_FUNNEL_MIN_PP_DROP: f64 = 15.0;
/// ... or of a quarter of the rate (`PRODUCT_FUNNEL_MIN_RELATIVE_DROP_PERCENT`), of 5 points at
/// least (`PRODUCT_FUNNEL_MIN_PP_DROP_FOR_RELATIVE`).
pub const PRODUCT_FUNNEL_MIN_RELATIVE_DROP_PERCENT: f64 = 25.0;
pub const PRODUCT_FUNNEL_MIN_PP_DROP_FOR_RELATIVE: f64 = 5.0;
/// 25 points, or 40% of the rate, is High (`PRODUCT_FUNNEL_HIGH_SEVERITY_PP_DROP`,
/// `PRODUCT_FUNNEL_HIGH_SEVERITY_RELATIVE_DROP_PERCENT`).
pub const PRODUCT_FUNNEL_HIGH_SEVERITY_PP_DROP: f64 = 25.0;
pub const PRODUCT_FUNNEL_HIGH_SEVERITY_RELATIVE_DROP_PERCENT: f64 = 40.0;
/// What a drop came with (`PRODUCT_FUNNEL_CORRELATION_*`).
pub const PRODUCT_FUNNEL_CORRELATION_MIN_ERROR_DELTA_PP: f64 = 2.0;
pub const PRODUCT_FUNNEL_CORRELATION_MIN_ERROR_RATIO: f64 = 1.5;
pub const PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_P95_MS: f64 = 1000.0;
pub const PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_P95_RATIO: f64 = 1.5;
pub const PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_ERROR_DELTA_PP: f64 = 2.0;
pub const PRODUCT_FUNNEL_CORRELATION_MIN_SESSIONS: u64 = 10;
pub const PRODUCT_FUNNEL_CORRELATION_MIN_SPANS: u64 = 10;
/// The most saved funnels read (`PRODUCT_FUNNEL_MAX_SAVED_FUNNELS`).
pub const PRODUCT_FUNNEL_MAX_SAVED_FUNNELS: i64 = 20;
/// The most steps of a session a flow is read from (`PRODUCT_FUNNEL_MAX_STEPS_PER_SESSION`).
pub const PRODUCT_FUNNEL_MAX_STEPS_PER_SESSION: u64 = 15;
/// The most steps and flows read (`PRODUCT_FUNNEL_MAX_INFERRED_ROWS`).
pub const PRODUCT_FUNNEL_MAX_INFERRED_ROWS: u64 = 150;
/// The most drops filed a scan (`PRODUCT_FUNNEL_MAX_INSIGHTS`).
pub const PRODUCT_FUNNEL_MAX_INSIGHTS: usize = 5;

/// `ProductAnalyticsSavedViewType.Funnel`.
const SAVED_FUNNEL: &str = "funnel";
/// `SpanStatus.Error`.
const SPAN_STATUS_ERROR: &str = "2";

/// One step of a funnel against the one before it (`FunnelStepComparisonInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepComparison {
    /// 1 is the first step to the second.
    pub step_index: usize,
    pub from_kind: String,
    pub from_name: String,
    pub to_kind: String,
    pub to_name: String,
    pub recent_entered: u64,
    pub recent_converted: u64,
    pub baseline_entered: u64,
    pub baseline_converted: u64,
}

/// Whether a step's conversion fell (`FunnelStepDropDecision`).
#[derive(Debug, Clone, PartialEq)]
pub struct StepDropDecision {
    pub is_drop: bool,
    pub step_index: usize,
    pub from_kind: String,
    pub from_name: String,
    pub to_kind: String,
    pub to_name: String,
    pub recent_entered: u64,
    pub recent_converted: u64,
    pub recent_conversion_rate_percent: f64,
    pub baseline_entered: u64,
    pub baseline_converted: u64,
    pub baseline_conversion_rate_percent: f64,
    pub percentage_point_drop: f64,
    pub relative_drop_percent: f64,
    pub severity: &'static str,
}

/// `evaluateStepDrop`: a fall of 15 points, or of a quarter of the rate and 5 points, once both
/// windows have the people to say so.
pub fn evaluate_step_drop(input: &StepComparison, sensitivity_multiplier: f64) -> StepDropDecision {
    let sensitivity = normalize_sensitivity_multiplier(sensitivity_multiplier);
    let recent_entered = input.recent_entered;
    let recent_converted = input.recent_converted.min(recent_entered);
    let baseline_entered = input.baseline_entered;
    let baseline_converted = input.baseline_converted.min(baseline_entered);
    let rate = |converted: u64, entered: u64| {
        if entered > 0 {
            converted as f64 / entered as f64
        } else {
            0.0
        }
    };
    let recent_rate = rate(recent_converted, recent_entered);
    let baseline_rate = rate(baseline_converted, baseline_entered);
    let recent_percent = recent_rate * 100.0;
    let baseline_percent = baseline_rate * 100.0;
    let percentage_point_drop = baseline_percent - recent_percent;
    let relative_drop_percent = if baseline_rate > 0.0 {
        (baseline_rate - recent_rate) / baseline_rate * 100.0
    } else {
        0.0
    };
    let decision = |is_drop: bool, severity: &'static str| StepDropDecision {
        is_drop,
        step_index: input.step_index,
        from_kind: input.from_kind.clone(),
        from_name: input.from_name.clone(),
        to_kind: input.to_kind.clone(),
        to_name: input.to_name.clone(),
        recent_entered,
        recent_converted,
        recent_conversion_rate_percent: recent_percent,
        baseline_entered,
        baseline_converted,
        baseline_conversion_rate_percent: baseline_percent,
        percentage_point_drop,
        relative_drop_percent,
        severity,
    };
    if recent_entered < PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS
        || baseline_entered < PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS
        || baseline_converted < PRODUCT_FUNNEL_MIN_BASELINE_CONVERTED
        || baseline_rate <= 0.0
        || percentage_point_drop <= 0.0
    {
        return decision(false, SEVERITY_MEDIUM);
    }
    let min_pp_drop = (PRODUCT_FUNNEL_MIN_PP_DROP * sensitivity).min(95.0);
    let min_relative_drop = (PRODUCT_FUNNEL_MIN_RELATIVE_DROP_PERCENT * sensitivity).min(95.0);
    let is_drop = percentage_point_drop >= min_pp_drop
        || (relative_drop_percent >= min_relative_drop
            && percentage_point_drop >= PRODUCT_FUNNEL_MIN_PP_DROP_FOR_RELATIVE);
    let is_high = percentage_point_drop >= PRODUCT_FUNNEL_HIGH_SEVERITY_PP_DROP
        || relative_drop_percent >= PRODUCT_FUNNEL_HIGH_SEVERITY_RELATIVE_DROP_PERCENT;
    decision(
        is_drop,
        if is_high {
            SEVERITY_HIGH
        } else {
            SEVERITY_MEDIUM
        },
    )
}

/// `evaluateFunnelDtoComparison`: the worst step of a funnel read over both windows - the
/// biggest fall in points, then relative - none when no step fell clearly.
pub fn evaluate_funnel_comparison(
    recent: &[FunnelStepCount],
    baseline: &[FunnelStepCount],
    sensitivity_multiplier: f64,
) -> Option<StepDropDecision> {
    let step_count = recent.len().min(baseline.len());
    if step_count < 2 {
        return None;
    }
    let mut worst: Option<StepDropDecision> = None;
    for index in 1..step_count {
        let decision = evaluate_step_drop(
            &StepComparison {
                step_index: index,
                from_kind: recent[index - 1].kind.clone(),
                from_name: recent[index - 1].name.clone(),
                to_kind: recent[index].kind.clone(),
                to_name: recent[index].name.clone(),
                recent_entered: recent[index - 1].people,
                recent_converted: recent[index].people,
                baseline_entered: baseline[index - 1].people,
                baseline_converted: baseline[index].people,
            },
            sensitivity_multiplier,
        );
        if !decision.is_drop {
            continue;
        }
        let is_worse = worst.as_ref().is_none_or(|worst| {
            decision.percentage_point_drop > worst.percentage_point_drop
                || (decision.percentage_point_drop == worst.percentage_point_drop
                    && decision.relative_drop_percent > worst.relative_drop_percent)
        });
        if is_worse {
            worst = Some(decision);
        }
    }
    worst
}

/// How many sessions reached a step in each window (`InferredStepEntryRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferredStepEntry {
    pub rum_application_id: String,
    pub step_key: String,
    pub recent_entered: u64,
    pub baseline_entered: u64,
}

/// How many sessions went from one step straight to the next (`InferredTransitionRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferredTransition {
    pub rum_application_id: String,
    pub from_step_key: String,
    pub to_step_key: String,
    pub recent_converted: u64,
    pub baseline_converted: u64,
}

/// `parseStepKey`: "kind:name", a custom event's name alone.
fn parse_step_key(step_key: &str) -> (String, String) {
    match step_key.split_once(':') {
        Some((kind, name)) => (kind.to_string(), name.to_string()),
        None => (EVENT_KIND_CUSTOM.to_string(), step_key.to_string()),
    }
}

/// `evaluateInferredTransitions`: each flow at least one in ten took before, whose conversion
/// fell clearly.
pub fn evaluate_inferred_transitions(
    entries: &[InferredStepEntry],
    transitions: &[InferredTransition],
    sensitivity_multiplier: f64,
) -> Vec<(String, StepDropDecision)> {
    let by_key: HashMap<String, &InferredStepEntry> = entries
        .iter()
        .map(|entry| {
            (
                format!(
                    "{}\u{0}{}",
                    entry.rum_application_id.to_lowercase(),
                    entry.step_key
                ),
                entry,
            )
        })
        .collect();
    let mut drops = Vec::new();
    for transition in transitions {
        if transition.from_step_key == transition.to_step_key {
            continue;
        }
        let Some(entry) = by_key.get(&format!(
            "{}\u{0}{}",
            transition.rum_application_id.to_lowercase(),
            transition.from_step_key
        )) else {
            continue;
        };
        if entry.baseline_entered == 0 {
            continue;
        }
        let baseline_rate = transition.baseline_converted as f64 / entry.baseline_entered as f64;
        if baseline_rate < PRODUCT_FUNNEL_MIN_INFERRED_BASELINE_RATE {
            continue;
        }
        let (from_kind, from_name) = parse_step_key(&transition.from_step_key);
        let (to_kind, to_name) = parse_step_key(&transition.to_step_key);
        let decision = evaluate_step_drop(
            &StepComparison {
                step_index: 1,
                from_kind,
                from_name,
                to_kind,
                to_name,
                recent_entered: entry.recent_entered,
                recent_converted: transition.recent_converted,
                baseline_entered: entry.baseline_entered,
                baseline_converted: transition.baseline_converted,
            },
            sensitivity_multiplier,
        );
        if decision.is_drop {
            drops.push((transition.rum_application_id.clone(), decision));
        }
    }
    drops
}

/// An app's sessions with errors in each window (`RumSessionErrorSummary`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionErrorSummary {
    pub recent_sessions: u64,
    pub recent_error_sessions: u64,
    pub baseline_sessions: u64,
    pub baseline_error_sessions: u64,
    pub recent_app_version: Option<String>,
    pub baseline_app_version: Option<String>,
}

/// An app's browser requests in each window (`RumNetworkSpanSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct NetworkSpanSummary {
    pub recent_spans: u64,
    pub recent_error_spans: u64,
    pub recent_p95_ms: f64,
    pub baseline_spans: u64,
    pub baseline_error_spans: u64,
    pub baseline_p95_ms: f64,
}

/// What a drop came with (`ProductFunnelCorrelationEvidence`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FunnelCorrelation {
    pub recent_error_session_rate_percent: Option<f64>,
    pub baseline_error_session_rate_percent: Option<f64>,
    pub error_rate_delta_percentage_points: Option<f64>,
    pub recent_network_p95_ms: Option<f64>,
    pub baseline_network_p95_ms: Option<f64>,
    pub recent_network_error_rate_percent: Option<f64>,
    pub baseline_network_error_rate_percent: Option<f64>,
    pub release: Option<ReleaseCorrelation>,
    pub reasons: Vec<String>,
}

impl FunnelCorrelation {
    fn to_json(&self) -> Value {
        let mut object = Map::new();
        for (key, value) in [
            (
                "recentErrorSessionRatePercent",
                self.recent_error_session_rate_percent,
            ),
            (
                "baselineErrorSessionRatePercent",
                self.baseline_error_session_rate_percent,
            ),
            (
                "errorRateDeltaPercentagePoints",
                self.error_rate_delta_percentage_points,
            ),
            ("recentNetworkP95Ms", self.recent_network_p95_ms),
            ("baselineNetworkP95Ms", self.baseline_network_p95_ms),
            (
                "recentNetworkErrorRatePercent",
                self.recent_network_error_rate_percent,
            ),
            (
                "baselineNetworkErrorRatePercent",
                self.baseline_network_error_rate_percent,
            ),
        ] {
            if let Some(value) = value {
                object.insert(key.to_string(), js_number(value));
            }
        }
        if let Some(release) = &self.release {
            object.insert("release".to_string(), release.to_json());
        }
        object.insert("reasons".to_string(), json!(self.reasons));
        Value::Object(object)
    }
}

/// JavaScript's `Math.round`: half up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `evaluateCorrelation`: whether the drop came with more sessions with errors, slower or more
/// often failing browser requests, or a release; none when it came with nothing.
pub fn evaluate_correlation(
    session_errors: Option<&SessionErrorSummary>,
    network_spans: Option<&NetworkSpanSummary>,
    release: Option<ReleaseCorrelation>,
) -> Option<FunnelCorrelation> {
    let mut correlation = FunnelCorrelation::default();
    if let Some(errors) = session_errors.filter(|errors| {
        errors.recent_sessions >= PRODUCT_FUNNEL_CORRELATION_MIN_SESSIONS
            && errors.baseline_sessions >= PRODUCT_FUNNEL_CORRELATION_MIN_SESSIONS
    }) {
        let recent = errors.recent_error_sessions as f64 / errors.recent_sessions as f64 * 100.0;
        let baseline =
            errors.baseline_error_sessions as f64 / errors.baseline_sessions as f64 * 100.0;
        let delta = recent - baseline;
        let ratio_met =
            baseline == 0.0 || recent >= baseline * PRODUCT_FUNNEL_CORRELATION_MIN_ERROR_RATIO;
        if delta >= PRODUCT_FUNNEL_CORRELATION_MIN_ERROR_DELTA_PP && ratio_met {
            correlation.recent_error_session_rate_percent = Some(round_to(recent, 2));
            correlation.baseline_error_session_rate_percent = Some(round_to(baseline, 2));
            correlation.error_rate_delta_percentage_points = Some(round_to(delta, 2));
            correlation.reasons.push(format!(
                "client error session rate rose from {}% to {}% (+{}pp)",
                to_fixed(baseline, 1),
                to_fixed(recent, 1),
                to_fixed(delta, 1)
            ));
        }
    }
    if let Some(spans) = network_spans.filter(|spans| {
        spans.recent_spans >= PRODUCT_FUNNEL_CORRELATION_MIN_SPANS
            && spans.baseline_spans >= PRODUCT_FUNNEL_CORRELATION_MIN_SPANS
    }) {
        let (recent_p95, baseline_p95) = (spans.recent_p95_ms, spans.baseline_p95_ms);
        if recent_p95.is_finite()
            && baseline_p95.is_finite()
            && recent_p95 >= PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_P95_MS
            && baseline_p95 > 0.0
            && recent_p95 >= baseline_p95 * PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_P95_RATIO
        {
            correlation.recent_network_p95_ms = Some(round_to(recent_p95, 1));
            correlation.baseline_network_p95_ms = Some(round_to(baseline_p95, 1));
            correlation.reasons.push(format!(
                "browser network p95 latency rose from {}\u{a0}ms to {}\u{a0}ms",
                ou_telemetry::inventory::js::js_number_to_string(js_round(baseline_p95)),
                ou_telemetry::inventory::js::js_number_to_string(js_round(recent_p95))
            ));
        }
        let recent = spans.recent_error_spans as f64 / spans.recent_spans as f64 * 100.0;
        let baseline = spans.baseline_error_spans as f64 / spans.baseline_spans as f64 * 100.0;
        let delta = recent - baseline;
        if delta >= PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_ERROR_DELTA_PP
            && (baseline == 0.0 || recent >= baseline * PRODUCT_FUNNEL_CORRELATION_MIN_ERROR_RATIO)
        {
            correlation.recent_network_error_rate_percent = Some(round_to(recent, 2));
            correlation.baseline_network_error_rate_percent = Some(round_to(baseline, 2));
            correlation.reasons.push(format!(
                "browser network error rate rose from {}% to {}% (+{}pp)",
                to_fixed(baseline, 1),
                to_fixed(recent, 1),
                to_fixed(delta, 1)
            ));
        }
    }
    if let Some(release) = release {
        let mut parts: Vec<String> = Vec::new();
        if let Some(title) = release
            .change_title
            .as_deref()
            .filter(|title| !title.is_empty())
        {
            parts.push(title.to_string());
        }
        if let Some(version) = release
            .app_version
            .as_deref()
            .filter(|version| !version.is_empty())
        {
            parts.push(
                match release
                    .previous_app_version
                    .as_deref()
                    .filter(|previous| !previous.is_empty())
                {
                    Some(previous) => format!("v{previous} -> v{version}"),
                    None => format!("version {version}"),
                },
            );
        }
        correlation.reasons.push(format!(
            "coincided with recent release{}",
            if parts.is_empty() {
                String::new()
            } else {
                format!(" ({})", parts.join(", "))
            }
        ));
        correlation.release = Some(release);
    }
    if correlation.reasons.is_empty() {
        return None;
    }
    Some(correlation)
}

/// `buildFingerprint`: one finding per app, funnel and step.
pub fn product_funnel_fingerprint(
    rum_application_id: &str,
    funnel_key: &str,
    step_index: usize,
) -> String {
    format!(
        "product-funnel:{}:{funnel_key}:step-{step_index}",
        rum_application_id
            .trim_matches(crate::llm::is_js_white_space)
            .to_lowercase()
    )
}

/// `normalizeStepToken`: a page by its route as a finding keys one, anything else by its kind
/// and its name, lower-case, its spaces as "_", at most 80 characters.
pub fn normalize_step_token(kind: &str, name: &str) -> String {
    if kind == EVENT_KIND_PAGE {
        return format!("page:{}", normalize_rum_route_for_fingerprint(name));
    }
    let trimmed = name
        .trim_matches(crate::llm::is_js_white_space)
        .to_lowercase();
    let mut clean = String::with_capacity(trimmed.len());
    let mut in_space = false;
    for character in trimmed.chars() {
        if crate::llm::is_js_white_space(character) {
            if !in_space {
                clean.push('_');
            }
            in_space = true;
        } else {
            clean.push(character);
            in_space = false;
        }
    }
    let clean = super::exception_text::slice_utf16(&clean, 80);
    let kind = if kind.is_empty() { "event" } else { kind };
    format!(
        "{}:{}",
        kind.trim_matches(crate::llm::is_js_white_space)
            .to_lowercase(),
        if clean.is_empty() { "unnamed" } else { clean }
    )
}

/// `formatStepLabel`: a session's start in words, else the step's name, else its kind.
pub fn format_step_label(kind: &str, name: &str) -> String {
    if kind == EVENT_KIND_SESSION {
        return "Session start".to_string();
    }
    if name.is_empty() {
        kind.to_string()
    } else {
        name.to_string()
    }
}

/// Where a drop was found (`funnelSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunnelSource {
    SavedFunnel,
    InferredTransition,
}

impl FunnelSource {
    fn key(self) -> &'static str {
        match self {
            Self::SavedFunnel => "saved-funnel",
            Self::InferredTransition => "inferred-transition",
        }
    }
}

/// One drop, before its correlation is read (`QualifiedFunnelDrop`).
#[derive(Debug, Clone)]
pub struct QualifiedFunnelDrop {
    pub app: ActiveRumApplication,
    pub saved_view_id: Option<String>,
    pub funnel_name: String,
    pub funnel_source: FunnelSource,
    pub funnel_key: String,
    pub decision: StepDropDecision,
    pub window_start: DateTime<Utc>,
    pub window_end: DateTime<Utc>,
    pub baseline_start: DateTime<Utc>,
    pub baseline_end: DateTime<Utc>,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `buildCandidate`: the insight a drop becomes - High when it fell far, or clearly and with
/// something it came with.
pub fn product_funnel_candidate(
    drop: &QualifiedFunnelDrop,
    correlation: Option<&FunnelCorrelation>,
) -> InsightCandidate {
    let decision = &drop.decision;
    let from = format_step_label(&decision.from_kind, &decision.from_name);
    let to = format_step_label(&decision.to_kind, &decision.to_name);
    let has_correlation = correlation.is_some_and(|correlation| !correlation.reasons.is_empty());
    let severity = if decision.severity == SEVERITY_HIGH
        || (has_correlation && decision.percentage_point_drop >= PRODUCT_FUNNEL_MIN_PP_DROP)
    {
        SEVERITY_HIGH
    } else {
        SEVERITY_MEDIUM
    };
    let mut lines = vec![
        format!(
            "**Product funnel conversion drop in {}**",
            code_span(&drop.app.name)
        ),
        String::new(),
        format!(
            "- Funnel: {} ({})",
            code_span(&drop.funnel_name),
            match drop.funnel_source {
                FunnelSource::SavedFunnel => "saved funnel",
                FunnelSource::InferredTransition => "inferred product flow",
            }
        ),
        format!(
            "- Regressing step: {} -> {}",
            code_span(&from),
            code_span(&to)
        ),
        format!(
            "- Conversion drop: **{}% -> {}%** (-{}pp, -{}% relative)",
            to_fixed(decision.baseline_conversion_rate_percent, 1),
            to_fixed(decision.recent_conversion_rate_percent, 1),
            to_fixed(decision.percentage_point_drop, 1),
            to_fixed(decision.relative_drop_percent, 1)
        ),
    ];
    if let Some(correlation) = correlation.filter(|correlation| !correlation.reasons.is_empty()) {
        lines.push(String::new());
        lines.push("**Correlated signals:**".to_string());
        lines.extend(
            correlation
                .reasons
                .iter()
                .map(|reason| format!("- {reason}")),
        );
        if let Some(bullet) = format_release_correlation_bullet(correlation.release.as_ref()) {
            lines.push(bullet);
        }
    }
    lines.extend([
        String::new(),
        "| Window | Entered | Converted | Conversion rate |".to_string(),
        "| --- | --- | --- | --- |".to_string(),
        format!(
            "| Recent ({PRODUCT_FUNNEL_RECENT_WINDOW_HOURS}h) | {} | {} | {}% |",
            decision.recent_entered,
            decision.recent_converted,
            to_fixed(decision.recent_conversion_rate_percent, 1)
        ),
        format!(
            "| Baseline (prior {PRODUCT_FUNNEL_BASELINE_WINDOW_HOURS}h) | {} | {} | {}% |",
            decision.baseline_entered,
            decision.baseline_converted,
            to_fixed(decision.baseline_conversion_rate_percent, 1)
        ),
    ]);

    let mut evidence = Map::new();
    let mut put = |key: &str, value: Value| {
        evidence.insert(key.to_string(), value);
    };
    put("rumApplicationId", Value::String(drop.app.id.clone()));
    put("rumApplicationName", Value::String(drop.app.name.clone()));
    if let Some(saved_view_id) = &drop.saved_view_id {
        put("savedViewId", Value::String(saved_view_id.clone()));
    }
    put("funnelName", Value::String(drop.funnel_name.clone()));
    put(
        "funnelSource",
        Value::String(drop.funnel_source.key().to_string()),
    );
    put("stepIndex", json!(decision.step_index));
    put("fromStepKind", Value::String(decision.from_kind.clone()));
    put("fromStepName", Value::String(decision.from_name.clone()));
    put("toStepKind", Value::String(decision.to_kind.clone()));
    put("toStepName", Value::String(decision.to_name.clone()));
    put("windowStartTime", Value::String(iso(drop.window_start)));
    put("windowEndTime", Value::String(iso(drop.window_end)));
    put("baselineStartTime", Value::String(iso(drop.baseline_start)));
    put("baselineEndTime", Value::String(iso(drop.baseline_end)));
    put("recentEnteredCount", json!(decision.recent_entered));
    put("recentConvertedCount", json!(decision.recent_converted));
    put(
        "recentConversionRatePercent",
        js_number(round_to(decision.recent_conversion_rate_percent, 2)),
    );
    put("baselineEnteredCount", json!(decision.baseline_entered));
    put("baselineConvertedCount", json!(decision.baseline_converted));
    put(
        "baselineConversionRatePercent",
        js_number(round_to(decision.baseline_conversion_rate_percent, 2)),
    );
    put(
        "percentagePointDrop",
        js_number(round_to(decision.percentage_point_drop, 2)),
    );
    put(
        "relativeDropPercent",
        js_number(round_to(decision.relative_drop_percent, 2)),
    );
    if let Some(correlation) = correlation {
        put("correlation", correlation.to_json());
    }

    InsightCandidate {
        insight_type: PRODUCT_FUNNEL_DROP,
        fingerprint: product_funnel_fingerprint(
            &drop.app.id,
            &drop.funnel_key,
            decision.step_index,
        ),
        title: format!(
            "Funnel conversion drop: {} ({from} -> {to}) fell -{}pp in {}",
            drop.funnel_name,
            to_fixed(decision.percentage_point_drop, 1),
            drop.app.name
        ),
        detail_markdown: lines.join("\n"),
        severity,
        evidence: json!({ "productFunnel": Value::Object(evidence) }),
        service_name: Some(drop.app.name.clone()),
        resource_id: Uuid::parse_str(drop.app.id.trim()).ok(),
        telemetry_service_id: None,
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: None,
    }
}

/* ---- Reads. ---- */

/// The windows of a read of the app's sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunnelWindows {
    pub baseline_start: DateTime<Utc>,
    pub recent_start: DateTime<Utc>,
    pub now: DateTime<Utc>,
}

/// Each session's first [`PRODUCT_FUNNEL_MAX_STEPS_PER_SESSION`] pages and events, each once, in
/// the order it first did them: `orderedSteps`, with `sessionStart`.
fn push_ordered_steps(
    statement: &mut Statement,
    project_id: Uuid,
    ids: &[String],
    windows: FunnelWindows,
) {
    statement
        .push_sql("SELECT rumApplicationId, sessionId, min(time) AS sessionStart, arraySlice(arrayDistinct(arrayMap(ev -> ev.2, arraySort(ev -> ev.1, groupArray((toUnixTimestamp64Milli(time), concat(toString(kind), ':', name)))))), 1, ")
        .push_param(
            ChParamType::UInt64,
            PRODUCT_FUNNEL_MAX_STEPS_PER_SESSION.to_string(),
        )
        .push_sql(") AS orderedSteps FROM RumProductAnalyticsEventV1 WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND rumApplicationId IN ")
        .push_text_array_param(ids, ParamOptions::plain())
        .push_sql(" AND kind IN ")
        .push_text_array_param(
            &[EVENT_KIND_PAGE.to_string(), EVENT_KIND_CUSTOM.to_string()],
            ParamOptions::plain(),
        )
        .push_sql(" AND name != '' AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            clickhouse_time(windows.baseline_start),
        )
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(windows.now))
        .push_sql(" GROUP BY rumApplicationId, sessionId");
}

/// `countIf(sessionStart >= recentStart)` and `< recentStart`, as `<recent>` and `<baseline>`.
fn push_window_counts(
    statement: &mut Statement,
    windows: FunnelWindows,
    recent: &str,
    baseline: &str,
) {
    statement
        .push_sql(", toFloat64(countIf(sessionStart >= ")
        .push_param(
            ChParamType::DateTime64,
            clickhouse_time(windows.recent_start),
        )
        .push_sql(&format!(
            ")) AS {recent}, toFloat64(countIf(sessionStart < "
        ))
        .push_param(
            ChParamType::DateTime64,
            clickhouse_time(windows.recent_start),
        )
        .push_sql(&format!(")) AS {baseline}"));
}

/// `buildInferredStepEntriesQuery`: how many sessions reached each step, in each window.
pub fn inferred_step_entries_statement(
    project_id: Uuid,
    ids: &[String],
    windows: FunnelWindows,
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql("SELECT rumApplicationId, stepKey");
    push_window_counts(&mut statement, windows, "recentEntered", "baselineEntered");
    statement.push_sql(" FROM (");
    push_ordered_steps(&mut statement, project_id, ids, windows);
    statement
        .push_sql(") ARRAY JOIN orderedSteps AS stepKey GROUP BY rumApplicationId, stepKey HAVING recentEntered >= ")
        .push_param(
            ChParamType::UInt64,
            PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS.to_string(),
        )
        .push_sql(" AND baselineEntered >= ")
        .push_param(
            ChParamType::UInt64,
            PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS.to_string(),
        )
        .push_sql(" ORDER BY recentEntered DESC LIMIT ")
        .push_param(ChParamType::UInt64, PRODUCT_FUNNEL_MAX_INFERRED_ROWS.to_string());
    statement
}

/// `buildInferredTransitionsQuery`: how many sessions went from each step straight to the next.
pub fn inferred_transitions_statement(
    project_id: Uuid,
    ids: &[String],
    windows: FunnelWindows,
) -> Statement {
    let mut statement = Statement::new();
    statement
        .push_sql("SELECT rumApplicationId, stepPair.1 AS fromStepKey, stepPair.2 AS toStepKey");
    push_window_counts(
        &mut statement,
        windows,
        "recentConverted",
        "baselineConverted",
    );
    statement.push_sql(" FROM (SELECT rumApplicationId, sessionStart, arrayMap(idx -> (orderedSteps[idx], orderedSteps[idx + 1]), range(1, length(orderedSteps))) AS stepPairs FROM (");
    push_ordered_steps(&mut statement, project_id, ids, windows);
    statement
        .push_sql(" HAVING length(orderedSteps) >= 2)) ARRAY JOIN stepPairs AS stepPair GROUP BY rumApplicationId, fromStepKey, toStepKey HAVING baselineConverted >= ")
        .push_param(
            ChParamType::UInt64,
            PRODUCT_FUNNEL_MIN_BASELINE_CONVERTED.to_string(),
        )
        .push_sql(" ORDER BY baselineConverted DESC LIMIT ")
        .push_param(ChParamType::UInt64, PRODUCT_FUNNEL_MAX_INFERRED_ROWS.to_string());
    statement
}

/// `buildSessionErrorsQuery`: each app's sessions, and those with errors, in each window, from
/// the product analytics sessions; and the app's version most of each window's sessions had.
pub fn session_errors_statement(
    project_id: Uuid,
    ids: &[String],
    windows: FunnelWindows,
) -> Statement {
    let recent = clickhouse_time(windows.recent_start);
    let mut statement = Statement::new();
    statement.push_sql("SELECT rumApplicationId");
    push_window_counts(
        &mut statement,
        windows,
        "recentSessions",
        "baselineSessions",
    );
    for (comparison, alias) in [
        (">=", "recentErrorSessions"),
        ("<", "baselineErrorSessions"),
    ] {
        statement
            .push_sql(&format!(", toFloat64(countIf(sessionStart {comparison} "))
            .push_param(ChParamType::DateTime64, recent.clone())
            .push_sql(&format!(" AND sessionErrors > 0)) AS {alias}"));
    }
    for (comparison, alias) in [(">=", "recentAppVersion"), ("<", "baselineAppVersion")] {
        statement
            .push_sql(&format!(
                ", arrayElement(topKIf(1)(sessionAppVersion, sessionStart {comparison} "
            ))
            .push_param(ChParamType::DateTime64, recent.clone())
            .push_sql(&format!(" AND sessionAppVersion != ''), 1) AS {alias}"));
    }
    statement
        .push_sql(" FROM (SELECT rumApplicationId, sessionId, startTime AS sessionStart, max(errorCount) AS sessionErrors, max(appVersion) AS sessionAppVersion FROM RumProductAnalyticsSessionV1 WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND rumApplicationId IN ")
        .push_text_array_param(ids, ParamOptions::plain())
        .push_sql(" AND startTime >= ")
        .push_param(
            ChParamType::DateTime64,
            clickhouse_time(windows.baseline_start),
        )
        .push_sql(" AND startTime <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(windows.now))
        .push_sql(" GROUP BY rumApplicationId, sessionId, startTime) GROUP BY rumApplicationId");
    statement
}

/// `buildNetworkSpansQuery`: each app's browser requests, the failed ones and their p95, in each
/// window.
pub fn network_spans_statement(
    project_id: Uuid,
    ids: &[String],
    windows: FunnelWindows,
) -> Statement {
    let recent = clickhouse_time(windows.recent_start);
    let mut statement = Statement::new();
    statement.push_sql("SELECT primaryEntityId AS rumApplicationId");
    for (comparison, window) in [(">=", "recent"), ("<", "baseline")] {
        statement
            .push_sql(&format!(", toFloat64(countIf(startTime {comparison} "))
            .push_param(ChParamType::DateTime64, recent.clone())
            .push_sql(&format!(")) AS {window}Spans, toFloat64(countIf(startTime {comparison} "))
            .push_param(ChParamType::DateTime64, recent.clone())
            .push_sql(" AND statusCode = ")
            .push_param(ChParamType::Int32, SPAN_STATUS_ERROR)
            .push_sql(&format!(
                ")) AS {window}ErrorSpans, toFloat64(ifNotFinite(quantileIf(0.95)(durationUnixNano / 1000000.0, startTime {comparison} "
            ))
            .push_param(ChParamType::DateTime64, recent.clone())
            .push_sql(&format!("), 0)) AS {window}P95Ms"));
    }
    statement
        .push_sql(" FROM SpanItemV3 WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND assumeNotNull(primaryEntityType) = ")
        .push_param(
            ChParamType::String,
            ou_telemetry::service_resolution::RUM_APPLICATION_ENTITY_TYPE.to_string(),
        )
        .push_sql(" AND primaryEntityId IN ")
        .push_text_array_param(ids, ParamOptions::plain())
        .push_sql(" AND startTime >= ")
        .push_param(
            ChParamType::DateTime64,
            clickhouse_time(windows.baseline_start),
        )
        .push_sql(" AND startTime <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(windows.now))
        .push_sql(" GROUP BY primaryEntityId");
    statement
}

async fn read_rows(
    clickhouse: &ClickHouseClient,
    statement: &Statement,
) -> Result<Vec<Value>, String> {
    clickhouse
        .query_statement_json_values(statement, &interactive_read_settings())
        .await
        .map_err(|error| error.to_string())
}

/// One saved funnel of the project (`RumProductAnalyticsSavedView`).
#[derive(Debug, Clone)]
struct SavedFunnel {
    id: Uuid,
    name: String,
    rum_application_id: Uuid,
    definition: Value,
}

/// The project's saved funnels, the newest first: none when they cannot be read.
async fn load_saved_funnels(pool: &PgPool, project_id: Uuid) -> Vec<SavedFunnel> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "rumApplicationId", "definition" FROM "RumProductAnalyticsSavedView"
            WHERE "projectId" = $1 AND "viewType" = $2 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT $3"#,
    )
    .bind(project_id)
    .bind(SAVED_FUNNEL)
    .bind(PRODUCT_FUNNEL_MAX_SAVED_FUNNELS)
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => rows
            .iter()
            .filter_map(|row| {
                Some(SavedFunnel {
                    id: row.try_get("_id").ok()?,
                    name: row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    rum_application_id: row.try_get("rumApplicationId").ok()?,
                    definition: row
                        .try_get::<Option<Value>, _>("definition")
                        .ok()
                        .flatten()?,
                })
            })
            .collect(),
        Err(error) => {
            tracing::debug!(%project_id, %error, "ProductFunnelDropDetector: could not load the saved funnels");
            Vec::new()
        }
    }
}

/// Node's `ProductFunnelDropDetector`. Reads the project's RUM applications and saved funnels in
/// Postgres, and their product analytics events, sessions, browser spans and changes in
/// ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProductFunnelDropDetector;

impl ProductFunnelDropDetector {
    /// Path A: each saved funnel of an active app, both windows read as its page reads them.
    async fn saved_funnel_drops(
        clickhouse: &ClickHouseClient,
        ctx: &DetectorContext<'_>,
        by_id: &HashMap<String, &ActiveRumApplication>,
        apps_with_saved_funnels: &mut HashSet<String>,
    ) -> Vec<QualifiedFunnelDrop> {
        let mut drops = Vec::new();
        for view in load_saved_funnels(ctx.pool, ctx.project_id).await {
            let Some(app) = by_id.get(&view.rum_application_id.to_string().to_lowercase()) else {
                continue;
            };
            let Some(definition) = FunnelDefinition::read(&view.definition) else {
                continue;
            };
            apps_with_saved_funnels.insert(app.id.to_lowercase());
            let completion_window_ms = definition
                .window_ms
                .min(PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS);
            let recent_end = ctx.now - ChronoDuration::milliseconds(completion_window_ms);
            let recent_start =
                recent_end - ChronoDuration::hours(PRODUCT_FUNNEL_RECENT_WINDOW_HOURS);
            let baseline_start =
                recent_start - ChronoDuration::hours(PRODUCT_FUNNEL_BASELINE_WINDOW_HOURS);
            let read = |start: DateTime<Utc>, end: DateTime<Utc>| FunnelRead {
                project_id: ctx.project_id,
                rum_application_id: app.object_id,
                start,
                end,
                steps: &definition.steps,
                filters: &definition.filters,
                window_ms: completion_window_ms,
                now: ctx.now,
            };
            let recent_read = read(recent_start, recent_end);
            let baseline_read = read(baseline_start, recent_start);
            let (recent, baseline) = tokio::join!(
                read_funnel(clickhouse, &recent_read),
                read_funnel(clickhouse, &baseline_read)
            );
            let (recent, baseline) = match (recent, baseline) {
                (Ok(recent), Ok(baseline)) => (recent, baseline),
                (Err(error), _) | (_, Err(error)) => {
                    tracing::debug!(project_id = %ctx.project_id, saved_view_id = %view.id, %error, "ProductFunnelDropDetector: could not evaluate a saved funnel");
                    continue;
                }
            };
            let Some(decision) =
                evaluate_funnel_comparison(&recent, &baseline, ctx.sensitivity_multiplier)
            else {
                continue;
            };
            let saved_view_id = view.id.to_string();
            let name = view.name.trim_matches(crate::llm::is_js_white_space);
            drops.push(QualifiedFunnelDrop {
                app: (*app).clone(),
                funnel_name: if name.is_empty() {
                    "Saved funnel".to_string()
                } else {
                    name.to_string()
                },
                funnel_source: FunnelSource::SavedFunnel,
                funnel_key: format!("view-{}", saved_view_id.to_lowercase()),
                saved_view_id: Some(saved_view_id),
                decision,
                window_start: recent_start,
                window_end: recent_end,
                baseline_start,
                baseline_end: recent_start,
            });
        }
        drops
    }

    /// Path B: the flows of the apps without a saved funnel.
    async fn inferred_drops(
        clickhouse: &ClickHouseClient,
        project_id: Uuid,
        apps: &[&ActiveRumApplication],
        by_id: &HashMap<String, &ActiveRumApplication>,
        windows: FunnelWindows,
        sensitivity_multiplier: f64,
    ) -> Vec<QualifiedFunnelDrop> {
        let ids: Vec<String> = apps.iter().map(|app| app.object_id.to_string()).collect();
        let entry_rows = match read_rows(
            clickhouse,
            &inferred_step_entries_statement(project_id, &ids, windows),
        )
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::debug!(%project_id, %error, "ProductFunnelDropDetector: could not read the inferred step entries");
                return Vec::new();
            }
        };
        let entries: Vec<InferredStepEntry> = entry_rows
            .iter()
            .map(|row| InferredStepEntry {
                rum_application_id: read_trimmed_string(row, "rumApplicationId"),
                step_key: read_trimmed_string(row, "stepKey"),
                recent_entered: read_non_negative_int(row, "recentEntered"),
                baseline_entered: read_non_negative_int(row, "baselineEntered"),
            })
            .filter(|entry| !entry.rum_application_id.is_empty() && !entry.step_key.is_empty())
            .collect();
        if entries.is_empty() {
            return Vec::new();
        }
        let transition_rows = match read_rows(
            clickhouse,
            &inferred_transitions_statement(project_id, &ids, windows),
        )
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::debug!(%project_id, %error, "ProductFunnelDropDetector: could not read the inferred transitions");
                return Vec::new();
            }
        };
        let transitions: Vec<InferredTransition> = transition_rows
            .iter()
            .map(|row| InferredTransition {
                rum_application_id: read_trimmed_string(row, "rumApplicationId"),
                from_step_key: read_trimmed_string(row, "fromStepKey"),
                to_step_key: read_trimmed_string(row, "toStepKey"),
                recent_converted: read_non_negative_int(row, "recentConverted"),
                baseline_converted: read_non_negative_int(row, "baselineConverted"),
            })
            .filter(|row| {
                !row.rum_application_id.is_empty()
                    && !row.from_step_key.is_empty()
                    && !row.to_step_key.is_empty()
            })
            .collect();
        evaluate_inferred_transitions(&entries, &transitions, sensitivity_multiplier)
            .into_iter()
            .filter_map(|(rum_application_id, decision)| {
                let app = by_id.get(&rum_application_id.to_lowercase())?;
                let from = format_step_label(&decision.from_kind, &decision.from_name);
                let to = format_step_label(&decision.to_kind, &decision.to_name);
                Some(QualifiedFunnelDrop {
                    app: (*app).clone(),
                    saved_view_id: None,
                    funnel_name: format!("{from} -> {to}"),
                    funnel_source: FunnelSource::InferredTransition,
                    funnel_key: format!(
                        "{}->{}",
                        normalize_step_token(&decision.from_kind, &decision.from_name),
                        normalize_step_token(&decision.to_kind, &decision.to_name)
                    ),
                    decision,
                    window_start: windows.recent_start,
                    window_end: windows.now,
                    baseline_start: windows.baseline_start,
                    baseline_end: windows.recent_start,
                })
            })
            .collect()
    }

    /// `readSessionErrors`, by app id in lower case: none when they cannot be read.
    async fn session_errors(
        clickhouse: &ClickHouseClient,
        project_id: Uuid,
        ids: &[String],
        windows: FunnelWindows,
    ) -> HashMap<String, SessionErrorSummary> {
        if ids.is_empty() {
            return HashMap::new();
        }
        match read_rows(
            clickhouse,
            &session_errors_statement(project_id, ids, windows),
        )
        .await
        {
            Ok(rows) => rows
                .iter()
                .filter_map(|row| {
                    let app_id = read_trimmed_string(row, "rumApplicationId");
                    if app_id.is_empty() {
                        return None;
                    }
                    let some = |text: String| Some(text).filter(|text| !text.is_empty());
                    Some((
                        app_id.to_lowercase(),
                        SessionErrorSummary {
                            recent_sessions: read_non_negative_int(row, "recentSessions"),
                            recent_error_sessions: read_non_negative_int(
                                row,
                                "recentErrorSessions",
                            ),
                            baseline_sessions: read_non_negative_int(row, "baselineSessions"),
                            baseline_error_sessions: read_non_negative_int(
                                row,
                                "baselineErrorSessions",
                            ),
                            recent_app_version: some(read_trimmed_string(row, "recentAppVersion")),
                            baseline_app_version: some(read_trimmed_string(
                                row,
                                "baselineAppVersion",
                            )),
                        },
                    ))
                })
                .collect(),
            Err(error) => {
                tracing::debug!(%project_id, %error, "ProductFunnelDropDetector: could not read the session errors for correlation");
                HashMap::new()
            }
        }
    }

    /// `readNetworkSpans`, by app id in lower case: none when they cannot be read.
    async fn network_spans(
        clickhouse: &ClickHouseClient,
        project_id: Uuid,
        ids: &[String],
        windows: FunnelWindows,
    ) -> HashMap<String, NetworkSpanSummary> {
        if ids.is_empty() {
            return HashMap::new();
        }
        match read_rows(
            clickhouse,
            &network_spans_statement(project_id, ids, windows),
        )
        .await
        {
            Ok(rows) => rows
                .iter()
                .filter_map(|row| {
                    let app_id = read_trimmed_string(row, "rumApplicationId");
                    if app_id.is_empty() {
                        return None;
                    }
                    Some((
                        app_id.to_lowercase(),
                        NetworkSpanSummary {
                            recent_spans: read_non_negative_int(row, "recentSpans"),
                            recent_error_spans: read_non_negative_int(row, "recentErrorSpans"),
                            recent_p95_ms: read_optional_finite_number(row, "recentP95Ms")
                                .unwrap_or(0.0),
                            baseline_spans: read_non_negative_int(row, "baselineSpans"),
                            baseline_error_spans: read_non_negative_int(row, "baselineErrorSpans"),
                            baseline_p95_ms: read_optional_finite_number(row, "baselineP95Ms")
                                .unwrap_or(0.0),
                        },
                    ))
                })
                .collect(),
            Err(error) => {
                tracing::debug!(%project_id, %error, "ProductFunnelDropDetector: could not read the browser network spans for correlation");
                HashMap::new()
            }
        }
    }
}

/// The drops worth filing: the biggest fall in points first, then relative, then by app and
/// funnel; one per app, funnel and step, at most [`PRODUCT_FUNNEL_MAX_INSIGHTS`].
pub fn rank_drops(mut drops: Vec<QualifiedFunnelDrop>) -> Vec<QualifiedFunnelDrop> {
    drops.sort_by(|a, b| {
        b.decision
            .percentage_point_drop
            .total_cmp(&a.decision.percentage_point_drop)
            .then_with(|| {
                b.decision
                    .relative_drop_percent
                    .total_cmp(&a.decision.relative_drop_percent)
            })
            .then_with(|| {
                format!("{}:{}", a.app.id, a.funnel_key)
                    .cmp(&format!("{}:{}", b.app.id, b.funnel_key))
            })
    });
    let mut seen: HashSet<String> = HashSet::new();
    let mut top = Vec::new();
    for drop in drops {
        if !seen.insert(product_funnel_fingerprint(
            &drop.app.id,
            &drop.funnel_key,
            drop.decision.step_index,
        )) {
            continue;
        }
        top.push(drop);
        if top.len() >= PRODUCT_FUNNEL_MAX_INSIGHTS {
            break;
        }
    }
    top
}

#[async_trait]
impl InsightDetector for ProductFunnelDropDetector {
    fn insight_type(&self) -> &'static str {
        PRODUCT_FUNNEL_DROP
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        let apps = load_active_rum_applications(ctx.pool, ctx.project_id).await;
        if apps.is_empty() {
            return Ok(Vec::new());
        }
        let by_id: HashMap<String, &ActiveRumApplication> = apps
            .iter()
            .map(|app| (app.id.to_lowercase(), app))
            .collect();

        let mut apps_with_saved_funnels: HashSet<String> = HashSet::new();
        let mut drops =
            Self::saved_funnel_drops(clickhouse, ctx, &by_id, &mut apps_with_saved_funnels).await;

        let inferred_apps: Vec<&ActiveRumApplication> = apps
            .iter()
            .filter(|app| !apps_with_saved_funnels.contains(&app.id.to_lowercase()))
            .collect();
        let recent_start = ctx.now - ChronoDuration::hours(PRODUCT_FUNNEL_RECENT_WINDOW_HOURS);
        let windows = FunnelWindows {
            baseline_start: recent_start
                - ChronoDuration::hours(PRODUCT_FUNNEL_BASELINE_WINDOW_HOURS),
            recent_start,
            now: ctx.now,
        };
        if !inferred_apps.is_empty() {
            drops.extend(
                Self::inferred_drops(
                    clickhouse,
                    ctx.project_id,
                    &inferred_apps,
                    &by_id,
                    windows,
                    ctx.sensitivity_multiplier,
                )
                .await,
            );
        }
        if drops.is_empty() {
            return Ok(Vec::new());
        }
        let top = rank_drops(drops);

        // Only once there is a drop: what it came with, over the widest of the drops' windows.
        let mut correlated: Vec<String> = Vec::new();
        for drop in &top {
            let id = drop.app.object_id.to_string();
            if !correlated.contains(&id) {
                correlated.push(id);
            }
        }
        let earliest_window_start = top
            .iter()
            .map(|drop| drop.window_start)
            .min()
            .unwrap_or(windows.recent_start);
        let earliest_baseline_start = top
            .iter()
            .map(|drop| drop.baseline_start)
            .min()
            .unwrap_or(windows.baseline_start);
        let correlation_windows = FunnelWindows {
            baseline_start: earliest_baseline_start,
            recent_start: earliest_window_start,
            now: ctx.now,
        };
        let (session_errors, network_spans, changes) = tokio::join!(
            Self::session_errors(clickhouse, ctx.project_id, &correlated, correlation_windows),
            Self::network_spans(clickhouse, ctx.project_id, &correlated, correlation_windows),
            load_recent_change_events(
                clickhouse,
                ctx.project_id,
                earliest_window_start - ChronoDuration::hours(2),
                ctx.now,
            ),
        );

        Ok(top
            .iter()
            .map(|drop| {
                let key = drop.app.id.to_lowercase();
                let errors = session_errors.get(&key);
                let release = match_release_correlation(
                    &drop.app.id,
                    &drop.app.name,
                    &drop.app.app_identifier,
                    errors.and_then(|errors| errors.recent_app_version.as_deref()),
                    errors.and_then(|errors| errors.baseline_app_version.as_deref()),
                    &changes,
                );
                let correlation = evaluate_correlation(errors, network_spans.get(&key), release);
                product_funnel_candidate(drop, correlation.as_ref())
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    //! Node's `ProductFunnelDropDetector.test.ts`, its numbers as they are.

    use super::*;

    const APP: &str = "22222222-2222-4222-8222-222222222222";

    fn comparison(
        recent_entered: u64,
        recent_converted: u64,
        baseline_entered: u64,
        baseline_converted: u64,
    ) -> StepComparison {
        StepComparison {
            step_index: 1,
            from_kind: "page".to_string(),
            from_name: "/cart".to_string(),
            to_kind: "page".to_string(),
            to_name: "/checkout".to_string(),
            recent_entered,
            recent_converted,
            baseline_entered,
            baseline_converted,
        }
    }

    fn close(actual: f64, expected: f64) -> bool {
        (actual - expected).abs() < 1e-4
    }

    fn step(kind: &str, name: &str, people: u64) -> FunnelStepCount {
        FunnelStepCount {
            kind: kind.to_string(),
            name: name.to_string(),
            people,
        }
    }

    fn app() -> ActiveRumApplication {
        ActiveRumApplication {
            id: APP.to_string(),
            object_id: Uuid::parse_str(APP).unwrap_or_default(),
            name: "storefront-web".to_string(),
            app_identifier: "storefront-web".to_string(),
        }
    }

    #[test]
    fn a_fall_of_fifteen_points_is_a_drop() {
        // 80% -> 64%: -16pp, -20% relative.
        let decision = evaluate_step_drop(&comparison(100, 64, 400, 320), 1.0);
        assert!(decision.is_drop);
        assert!(close(decision.percentage_point_drop, 16.0));
        assert!(close(decision.relative_drop_percent, 20.0));
        assert_eq!(decision.severity, SEVERITY_MEDIUM);
    }

    #[test]
    fn a_fall_of_a_quarter_and_five_points_is_a_drop() {
        // 25% -> 17%: -8pp, -32% relative.
        let decision = evaluate_step_drop(&comparison(100, 17, 400, 100), 1.0);
        assert!(decision.is_drop);
        assert!(close(decision.percentage_point_drop, 8.0));
        assert!(close(decision.relative_drop_percent, 32.0));
    }

    #[test]
    fn a_fall_of_25_points_or_40_percent_is_high() {
        // 60% -> 30%: -30pp, -50% relative.
        let decision = evaluate_step_drop(&comparison(100, 30, 500, 300), 1.0);
        assert!(decision.is_drop);
        assert_eq!(decision.severity, SEVERITY_HIGH);
    }

    #[test]
    fn too_few_people_noise_and_a_rise_are_no_drop() {
        let floor = PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS;
        for input in [
            comparison(floor - 1, 5, 200, 160),
            comparison(100, 10, floor - 1, 20),
            comparison(100, 0, 100, PRODUCT_FUNNEL_MIN_BASELINE_CONVERTED - 1),
            // 3% -> 1%: -2pp, under the 5pp floor of a relative fall.
            comparison(300, 3, 300, 9),
            // 40% -> 70%.
            comparison(100, 70, 400, 160),
        ] {
            assert!(!evaluate_step_drop(&input, 1.0).is_drop, "{input:?}");
        }
        // More converted than entered counts as all of them.
        let decision = evaluate_step_drop(&comparison(100, 120, 100, 50), 1.0);
        assert_eq!(decision.recent_converted, 100);
        assert!(!decision.is_drop);
    }

    #[test]
    fn a_less_sensitive_project_needs_a_bigger_fall() {
        // 60% -> 42%: -18pp, -30% relative; at 1.5 it needs 22.5pp or 37.5%.
        let input = comparison(100, 42, 400, 240);
        assert!(evaluate_step_drop(&input, 1.0).is_drop);
        assert!(!evaluate_step_drop(&input, 1.5).is_drop);
    }

    #[test]
    fn a_funnel_drop_is_its_worst_step() {
        let baseline = [
            step("page", "/cart", 400),
            step("page", "/checkout", 320),
            step("custom", "purchase", 160),
        ];
        // /cart -> /checkout 80% -> 64% (-16pp); /checkout -> purchase 50% -> 20% (-30pp).
        let recent = [
            step("page", "/cart", 100),
            step("page", "/checkout", 64),
            step("custom", "purchase", 13),
        ];
        let worst = evaluate_funnel_comparison(&recent, &baseline, 1.0);
        let worst = worst.as_ref();
        assert_eq!(worst.map(|worst| worst.step_index), Some(2));
        assert_eq!(worst.map(|worst| worst.to_name.as_str()), Some("purchase"));
        assert_eq!(worst.map(|worst| worst.severity), Some(SEVERITY_HIGH));
        // A funnel of one step, or one that held, has no drop.
        assert_eq!(
            evaluate_funnel_comparison(&recent[..1], &baseline[..1], 1.0),
            None
        );
        assert_eq!(evaluate_funnel_comparison(&baseline, &baseline, 1.0), None);
    }

    #[test]
    fn a_flow_is_a_drop_only_when_one_in_ten_took_it_before() {
        let entries = [
            InferredStepEntry {
                rum_application_id: APP.to_uppercase(),
                step_key: "page:/docs".to_string(),
                recent_entered: 40,
                baseline_entered: 40,
            },
            InferredStepEntry {
                rum_application_id: APP.to_string(),
                step_key: "custom:search".to_string(),
                recent_entered: 400,
                baseline_entered: 400,
            },
        ];
        let transitions = [
            // 75% -> 20%.
            InferredTransition {
                rum_application_id: APP.to_string(),
                from_step_key: "page:/docs".to_string(),
                to_step_key: "page:/docs/install".to_string(),
                recent_converted: 8,
                baseline_converted: 30,
            },
            // 9% before: too rare a flow to say.
            InferredTransition {
                rum_application_id: APP.to_string(),
                from_step_key: "custom:search".to_string(),
                to_step_key: "page:/pricing".to_string(),
                recent_converted: 0,
                baseline_converted: 36,
            },
            // A step to itself is no flow.
            InferredTransition {
                rum_application_id: APP.to_string(),
                from_step_key: "page:/docs".to_string(),
                to_step_key: "page:/docs".to_string(),
                recent_converted: 0,
                baseline_converted: 30,
            },
        ];
        let drops = evaluate_inferred_transitions(&entries, &transitions, 1.0);
        assert_eq!(drops.len(), 1);
        let (app_id, decision) = &drops[0];
        assert_eq!(app_id, APP);
        assert_eq!(
            (decision.from_kind.as_str(), decision.from_name.as_str()),
            ("page", "/docs")
        );
        assert_eq!(decision.to_name, "/docs/install");
        assert!(close(decision.percentage_point_drop, 55.0));
        assert_eq!(
            parse_step_key("checkout"),
            ("custom".to_string(), "checkout".to_string())
        );
    }

    #[test]
    fn errors_slow_and_failing_requests_and_a_release_are_what_a_drop_came_with() {
        let correlation = evaluate_correlation(
            Some(&SessionErrorSummary {
                recent_sessions: 120,
                recent_error_sessions: 24,
                baseline_sessions: 500,
                baseline_error_sessions: 10,
                ..SessionErrorSummary::default()
            }),
            Some(&NetworkSpanSummary {
                recent_spans: 300,
                recent_error_spans: 30,
                recent_p95_ms: 2400.0,
                baseline_spans: 1500,
                baseline_error_spans: 15,
                baseline_p95_ms: 400.0,
            }),
            Some(ReleaseCorrelation {
                change_title: Some("Deploy checkout v4.2.0".to_string()),
                app_version: Some("4.2.0".to_string()),
                previous_app_version: Some("4.1.9".to_string()),
                ..ReleaseCorrelation::default()
            }),
        );
        // None would have no reasons: the last assertion says so.
        let correlation = correlation.unwrap_or_default();
        assert_eq!(correlation.recent_error_session_rate_percent, Some(20.0));
        assert_eq!(correlation.baseline_error_session_rate_percent, Some(2.0));
        assert_eq!(correlation.error_rate_delta_percentage_points, Some(18.0));
        assert_eq!(correlation.recent_network_p95_ms, Some(2400.0));
        assert_eq!(correlation.recent_network_error_rate_percent, Some(10.0));
        assert_eq!(
            correlation
                .release
                .as_ref()
                .and_then(|release| release.app_version.as_deref()),
            Some("4.2.0")
        );
        assert_eq!(
            correlation.reasons,
            [
                "client error session rate rose from 2.0% to 20.0% (+18.0pp)",
                "browser network p95 latency rose from 400\u{a0}ms to 2400\u{a0}ms",
                "browser network error rate rose from 1.0% to 10.0% (+9.0pp)",
                "coincided with recent release (Deploy checkout v4.2.0, v4.1.9 -> v4.2.0)",
            ]
        );
    }

    #[test]
    fn normal_signals_or_too_few_samples_are_nothing_a_drop_came_with() {
        assert_eq!(
            evaluate_correlation(
                Some(&SessionErrorSummary {
                    recent_sessions: 100,
                    recent_error_sessions: 2,
                    baseline_sessions: 400,
                    baseline_error_sessions: 8,
                    ..SessionErrorSummary::default()
                }),
                Some(&NetworkSpanSummary {
                    recent_spans: 200,
                    recent_error_spans: 2,
                    recent_p95_ms: 350.0,
                    baseline_spans: 800,
                    baseline_error_spans: 8,
                    baseline_p95_ms: 320.0,
                }),
                None,
            ),
            None
        );
        // Every error, in too few sessions to say.
        assert_eq!(
            evaluate_correlation(
                Some(&SessionErrorSummary {
                    recent_sessions: PRODUCT_FUNNEL_CORRELATION_MIN_SESSIONS - 1,
                    recent_error_sessions: PRODUCT_FUNNEL_CORRELATION_MIN_SESSIONS - 1,
                    baseline_sessions: 400,
                    ..SessionErrorSummary::default()
                }),
                None,
                None,
            ),
            None
        );
    }

    #[test]
    fn a_step_is_keyed_and_named_as_node_keys_and_names_it() {
        assert_eq!(
            normalize_step_token("page", "/Users/123/orders"),
            "page:/users/:id/orders"
        );
        assert_eq!(
            normalize_step_token("custom", "  Order  Placed "),
            "custom:order_placed"
        );
        assert_eq!(normalize_step_token("", ""), "event:unnamed");
        assert_eq!(format_step_label("session", ""), "Session start");
        assert_eq!(format_step_label("custom", ""), "custom");
        assert_eq!(format_step_label("custom", "order_placed"), "order_placed");
        assert_eq!(
            product_funnel_fingerprint(&format!(" {} ", APP.to_uppercase()), "view-1", 2),
            format!("product-funnel:{APP}:view-1:step-2")
        );
    }

    #[test]
    fn a_drop_becomes_its_insight_high_when_it_came_with_something() {
        let at = |hours: i64| {
            DateTime::from_timestamp(1_796_000_000 + hours * 3600, 0).unwrap_or_default()
        };
        let drop = QualifiedFunnelDrop {
            app: app(),
            saved_view_id: Some("44444444-4444-4444-8444-444444444444".to_string()),
            funnel_name: "Checkout".to_string(),
            funnel_source: FunnelSource::SavedFunnel,
            funnel_key: "view-44444444-4444-4444-8444-444444444444".to_string(),
            decision: evaluate_step_drop(&comparison(100, 64, 400, 320), 1.0),
            window_start: at(-6),
            window_end: at(-1),
            baseline_start: at(-30),
            baseline_end: at(-6),
        };
        let quiet = product_funnel_candidate(&drop, None);
        assert_eq!(quiet.severity, SEVERITY_MEDIUM);
        assert_eq!(quiet.resource_id, Uuid::parse_str(APP).ok());
        assert_eq!(
            quiet.title,
            "Funnel conversion drop: Checkout (/cart -> /checkout) fell -16.0pp in storefront-web"
        );
        assert_eq!(
            quiet.fingerprint,
            format!("product-funnel:{APP}:view-44444444-4444-4444-8444-444444444444:step-1")
        );
        assert_eq!(quiet.service_name.as_deref(), Some("storefront-web"));
        let evidence = &quiet.evidence["productFunnel"];
        assert_eq!(evidence["funnelSource"], "saved-funnel");
        assert_eq!(
            evidence["savedViewId"],
            "44444444-4444-4444-8444-444444444444"
        );
        assert_eq!(evidence["recentConversionRatePercent"], 64);
        assert_eq!(evidence["baselineConversionRatePercent"], 80);
        assert_eq!(evidence["percentagePointDrop"], 16);
        assert_eq!(evidence["windowEndTime"], iso(at(-1)));
        assert!(evidence.get("correlation").is_none());
        assert_eq!(
            quiet.detail_markdown,
            [
                "**Product funnel conversion drop in `storefront-web`**",
                "",
                "- Funnel: `Checkout` (saved funnel)",
                "- Regressing step: `/cart` -> `/checkout`",
                "- Conversion drop: **80.0% -> 64.0%** (-16.0pp, -20.0% relative)",
                "",
                "| Window | Entered | Converted | Conversion rate |",
                "| --- | --- | --- | --- |",
                "| Recent (6h) | 100 | 64 | 64.0% |",
                "| Baseline (prior 24h) | 400 | 320 | 80.0% |",
            ]
            .join("\n")
        );

        let correlation = FunnelCorrelation {
            recent_error_session_rate_percent: Some(20.0),
            baseline_error_session_rate_percent: Some(2.0),
            error_rate_delta_percentage_points: Some(18.0),
            reasons: vec![
                "client error session rate rose from 2.0% to 20.0% (+18.0pp)".to_string(),
            ],
            ..FunnelCorrelation::default()
        };
        let loud = product_funnel_candidate(&drop, Some(&correlation));
        assert_eq!(loud.severity, SEVERITY_HIGH);
        assert_eq!(
            loud.evidence["productFunnel"]["correlation"],
            json!({
                "recentErrorSessionRatePercent": 20,
                "baselineErrorSessionRatePercent": 2,
                "errorRateDeltaPercentagePoints": 18,
                "reasons": ["client error session rate rose from 2.0% to 20.0% (+18.0pp)"],
            })
        );
        assert!(loud.detail_markdown.contains(
            "**Correlated signals:**\n- client error session rate rose from 2.0% to 20.0% (+18.0pp)\n"
        ));
    }

    #[test]
    fn every_read_is_of_the_project_and_its_apps_with_every_value_bound() {
        let now = DateTime::from_timestamp(1_796_000_000, 0).unwrap_or_default();
        let project_id = Uuid::from_u128(7);
        let windows = FunnelWindows {
            baseline_start: now - ChronoDuration::hours(30),
            recent_start: now - ChronoDuration::hours(6),
            now,
        };
        let ids = [APP.to_string()];
        let statements = [
            inferred_step_entries_statement(project_id, &ids, windows),
            inferred_transitions_statement(project_id, &ids, windows),
            session_errors_statement(project_id, &ids, windows),
            network_spans_statement(project_id, &ids, windows),
        ];
        for statement in &statements {
            let sql = &statement.sql;
            assert!(sql.contains("WHERE projectId = {p"), "{sql}");
            assert!(
                !sql.contains(APP) && !sql.contains(&project_id.to_string()),
                "{sql}"
            );
            assert!(statement
                .params
                .values()
                .any(|value| value == &project_id.to_string()));
            assert!(statement.params.values().any(|value| value.contains(APP)));
        }
        assert!(statements[0]
            .sql
            .contains("FROM RumProductAnalyticsEventV1"));
        assert!(statements[2]
            .sql
            .contains("FROM RumProductAnalyticsSessionV1"));
        assert!(statements[3].sql.contains("FROM SpanItemV3"));
        assert!(statements[3]
            .params
            .values()
            .any(|value| value == ou_telemetry::service_resolution::RUM_APPLICATION_ENTITY_TYPE));
    }

    #[test]
    fn the_worst_drops_are_filed_first_and_five_at_most() {
        let drops: Vec<QualifiedFunnelDrop> = (0..7_u64)
            .map(|index| {
                let at = DateTime::from_timestamp(1_796_000_000, 0).unwrap_or_default();
                QualifiedFunnelDrop {
                    app: app(),
                    saved_view_id: None,
                    funnel_name: format!("flow {index}"),
                    funnel_source: FunnelSource::InferredTransition,
                    funnel_key: format!("flow-{index}"),
                    // 80% -> 64%, 60%, ... 40%: the later, the worse.
                    decision: evaluate_step_drop(&comparison(100, 64 - index * 4, 400, 320), 1.0),
                    window_start: at,
                    window_end: at,
                    baseline_start: at,
                    baseline_end: at,
                }
            })
            .collect();
        let top = rank_drops(drops);
        assert_eq!(top.len(), PRODUCT_FUNNEL_MAX_INSIGHTS);
        assert_eq!(
            top.iter()
                .map(|drop| drop.funnel_key.as_str())
                .collect::<Vec<_>>(),
            ["flow-6", "flow-5", "flow-4", "flow-3", "flow-2"]
        );
    }
}

#[cfg(test)]
#[path = "product_funnel_tests.rs"]
mod coverage_tests;
