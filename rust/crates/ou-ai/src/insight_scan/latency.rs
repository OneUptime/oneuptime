//! AI Insights' trace latency regression (Node's `TraceLatencyRegressionDetector`): a service
//! whose p99 over the last hour regressed to twice its own over the 24 hours before, or more,
//! with the evidence drilled down to what a representative slow trace's span tree says.
//!
//! Stage one is each service's p99 over the two windows, from the span table's per-service
//! aggregate projection: it runs every scan, so it reads aggregated minutes, not a day of
//! spans. p99 on purpose: it is the only percentile the projection keeps. A read that may be
//! partial is not used: a p99 over part of an hour is wrong, not smaller. Nor is one over fewer
//! than a hundred spans, or one that a handful of slow requests made. Only for a service that
//! regressed, the slowest operation with real traffic, its slowest span's trace and that trace's
//! span-tree findings and code locations are read - and kept on the insight, since spans expire.
//! Of a trace that goes through more services, the spans of those that everybody who reads the
//! insight may read are read, beside its own. Deterministic: no LLM.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::Duration as ChronoDuration;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::about::{places, Place};
use super::trace_insight::{TraceInsightSpan, TraceInsightWindow};
use super::traces::{
    to_trace_insight_spans, ClickHouseTraceReads, OperationRow, OperationSort, ServiceLatency,
    TraceReads,
};
use super::{
    DetectorContext, InsightCandidate, InsightDetector, SetApart, SEVERITY_HIGH, SEVERITY_MEDIUM,
    TRACE_LATENCY_REGRESSION,
};
use crate::code_fix::fix_performance::code_locations;
use crate::code_fix::span_tree::{
    analyze_trace, normalize_span_name, render_findings_markdown, AnalyzableSpan,
};

/// The regression window, against the baseline before it (`LATENCY_RECENT_WINDOW_HOURS`).
pub const LATENCY_RECENT_WINDOW_HOURS: i64 = 1;
/// The baseline: the 24 hours before the regression window (`LATENCY_BASELINE_WINDOW_HOURS`).
pub const LATENCY_BASELINE_WINDOW_HOURS: i64 = 24;
/// A p99 under a second is not worth a person's attention even doubled
/// (`LATENCY_MIN_RECENT_P99_MS`).
pub const LATENCY_MIN_RECENT_P99_MS: f64 = 1000.0;
/// The p99's multiple of its baseline that is a regression (`LATENCY_MIN_REGRESSION_MULTIPLIER`).
pub const LATENCY_MIN_REGRESSION_MULTIPLIER: f64 = 2.0;
/// Four times or more is a step change: High (`LATENCY_HIGH_SEVERITY_MULTIPLIER`).
pub const LATENCY_HIGH_SEVERITY_MULTIPLIER: f64 = 4.0;
/// The fewest spans of a window that have a p99.
pub const LATENCY_MIN_SAMPLE_COUNT: f64 = 100.0;
/// The fewest requests of the last hour that took as long as a regression says: of a hundred
/// spans, one slow request alone makes the p99.
pub const LATENCY_MIN_SLOW_REQUEST_COUNT: f64 = 10.0;
/// The busiest services read in each window (`LATENCY_SERVICE_LIMIT`).
pub const LATENCY_SERVICE_LIMIT: u32 = 25;
/// The spans of the representative trace read at most (`LATENCY_MAX_TRACE_SPANS`).
pub const LATENCY_MAX_TRACE_SPANS: u32 = 500;
/// The slowest operations read, to pick one with real traffic among
/// (`LATENCY_TOP_OPERATION_CANDIDATES`).
pub const LATENCY_TOP_OPERATION_CANDIDATES: u32 = 10;
/// The fewest spans an operation needs in the window before its p99 - and its name in the
/// fingerprint - is believed (`LATENCY_MIN_OPERATION_SAMPLE_COUNT`).
pub const LATENCY_MIN_OPERATION_SAMPLE_COUNT: f64 = 20.0;

/// `LatencyRegressionDecision`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LatencyRegressionDecision {
    pub is_regression: bool,
    /// The recent p99 over the prior one; 0 when the prior one is 0.
    pub multiplier: f64,
    pub severity: &'static str,
}

/// `evaluateRegression`: the recent p99 is a second or more, the window with fewer samples has
/// enough of them, and the recent p99 is twice the baseline's or more.
pub fn evaluate_latency_regression(
    recent_p99_ms: f64,
    prior_p99_ms: f64,
    fewest_samples: f64,
    sensitivity_multiplier: f64,
) -> LatencyRegressionDecision {
    let sensitivity = if sensitivity_multiplier.is_finite() && sensitivity_multiplier > 1.0 {
        sensitivity_multiplier
    } else {
        1.0
    };
    let multiplier = if prior_p99_ms > 0.0 {
        recent_p99_ms / prior_p99_ms
    } else {
        0.0
    };
    LatencyRegressionDecision {
        is_regression: recent_p99_ms >= LATENCY_MIN_RECENT_P99_MS
            && fewest_samples >= LATENCY_MIN_SAMPLE_COUNT
            && prior_p99_ms > 0.0
            && multiplier >= LATENCY_MIN_REGRESSION_MULTIPLIER * sensitivity,
        multiplier,
        severity: if multiplier >= LATENCY_HIGH_SEVERITY_MULTIPLIER {
            SEVERITY_HIGH
        } else {
            SEVERITY_MEDIUM
        },
    }
}

/// One service's two windows (`ServiceLatencyWindows`).
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceLatencyWindows {
    pub primary_entity_id: String,
    pub recent_p99_ms: f64,
    pub recent_sample_count: f64,
    pub prior_p99_ms: f64,
    pub prior_sample_count: f64,
}

/// `joinServiceWindows`: each recent service with its baseline - none is a zero baseline, which
/// the sample gate then refuses.
pub fn join_service_windows(
    recent: &[ServiceLatency],
    prior: &[ServiceLatency],
) -> Vec<ServiceLatencyWindows> {
    let by_entity: HashMap<&str, &ServiceLatency> = prior
        .iter()
        .filter(|row| !row.primary_entity_id.is_empty())
        .map(|row| (row.primary_entity_id.as_str(), row))
        .collect();
    recent
        .iter()
        .filter(|row| !row.primary_entity_id.is_empty())
        .map(|row| {
            let before = by_entity.get(row.primary_entity_id.as_str());
            ServiceLatencyWindows {
                primary_entity_id: row.primary_entity_id.clone(),
                recent_p99_ms: row.p99_ms,
                recent_sample_count: row.count,
                prior_p99_ms: before.map_or(0.0, |before| before.p99_ms),
                prior_sample_count: before.map_or(0.0, |before| before.count),
            }
        })
        .collect()
}

/// How long a request takes that is as slow as a regression from `prior_p99_ms` says.
fn slow_from_ms(prior_p99_ms: f64) -> f64 {
    LATENCY_MIN_RECENT_P99_MS.max(prior_p99_ms * LATENCY_MIN_REGRESSION_MULTIPLIER)
}

/// `pickSlowestOperation`: the slowest operation with real traffic whose p99 is `slow_from_ms` or
/// more - ties to the busier, then by name - none when nothing clears the floor.
pub fn pick_slowest_operation(items: &[OperationRow], slow_from_ms: f64) -> Option<String> {
    let mut credible: Vec<&OperationRow> = items
        .iter()
        .filter(|item| {
            !item.name.is_empty()
                && item.count >= LATENCY_MIN_OPERATION_SAMPLE_COUNT
                && item.p99_ms >= slow_from_ms
        })
        .collect();
    credible.sort_by(|a, b| {
        b.p99_ms
            .total_cmp(&a.p99_ms)
            .then_with(|| b.count.total_cmp(&a.count))
            .then_with(|| a.name.cmp(&b.name))
    });
    credible.first().map(|item| item.name.clone())
}

/// `buildFingerprint`: the service and its operation's normalized name, so the same endpoint
/// refreshes one insight whatever URL its trace hit.
pub fn latency_fingerprint(service_entity_id: &str, operation_name: Option<&str>) -> String {
    format!(
        "latency:{service_entity_id}:{}",
        normalize_span_name(operation_name.unwrap_or_default())
    )
}

/// What a regression's drill found (`drillRegression`'s reads).
#[derive(Debug, Clone, Default)]
pub struct LatencyDrill {
    pub operation_name: Option<String>,
    pub sample_trace_id: Option<String>,
    pub spans: Vec<AnalyzableSpan>,
    /// What the spans came from, when the project still has it.
    pub place: Option<Place>,
}

/// The insight a regression becomes, from what its drill read.
pub fn latency_candidate(
    windows: &ServiceLatencyWindows,
    decision: &LatencyRegressionDecision,
    drill: &LatencyDrill,
) -> InsightCandidate {
    let findings = if drill.spans.is_empty() {
        Vec::new()
    } else {
        analyze_trace(&drill.spans)
    };
    let locations = if drill.spans.is_empty() {
        Vec::new()
    } else {
        code_locations(&drill.spans, &findings)
    };
    let place = drill.place.as_ref();
    let (kind, name) = match place {
        Some(place) => (place.kind_in_words(), &place.name),
        None => ("Service", &windows.primary_entity_id),
    };
    let mut lines = vec![
        "**Trace latency regression detected**".to_string(),
        String::new(),
        format!("- {kind}: {name}"),
        format!(
            "- Recent p99 (last {LATENCY_RECENT_WINDOW_HOURS}h): {} ms over {} spans",
            super::to_fixed(windows.recent_p99_ms, 0),
            ou_telemetry::inventory::js::js_number_to_string(windows.recent_sample_count)
        ),
        format!(
            "- Baseline p99 (prior {LATENCY_BASELINE_WINDOW_HOURS}h): {} ms over {} spans",
            super::to_fixed(windows.prior_p99_ms, 0),
            ou_telemetry::inventory::js::js_number_to_string(windows.prior_sample_count)
        ),
        format!(
            "- Regression multiplier: {}x",
            super::to_fixed(decision.multiplier, 1)
        ),
    ];
    if let Some(operation) = &drill.operation_name {
        lines.push(format!("- Slowest operation: `{operation}`"));
    }
    if let Some(trace_id) = &drill.sample_trace_id {
        lines.push(format!("- Representative trace: `{trace_id}`"));
    }
    if !findings.is_empty() {
        lines.push(String::new());
        lines.push("## Span-tree findings (representative trace)".to_string());
        lines.push(String::new());
        lines.push(render_findings_markdown(&findings));
    }
    let mut latency = Map::new();
    let number = ou_telemetry::inventory::js::js_number_value;
    latency.insert("recentP99Ms".to_string(), number(windows.recent_p99_ms));
    latency.insert("baselineP99Ms".to_string(), number(windows.prior_p99_ms));
    latency.insert(
        "regressionMultiplier".to_string(),
        number(decision.multiplier),
    );
    if let Some(operation) = &drill.operation_name {
        latency.insert(
            "operationName".to_string(),
            Value::String(operation.clone()),
        );
    }
    if let Some(trace_id) = &drill.sample_trace_id {
        latency.insert("sampleTraceId".to_string(), Value::String(trace_id.clone()));
    }
    if !findings.is_empty() {
        latency.insert(
            "performanceFindings".to_string(),
            serde_json::to_value(&findings).unwrap_or(Value::Null),
        );
    }
    if !locations.is_empty() {
        latency.insert("codeLocations".to_string(), Value::Array(locations));
    }
    let title = format!(
        "Latency regression: p99 {}x{}{}",
        super::to_fixed(decision.multiplier, 1),
        drill
            .operation_name
            .as_deref()
            .map(|operation| format!(" on {operation}"))
            .unwrap_or_default(),
        place
            .map(|place| format!(" in {}", place.name))
            .unwrap_or_default()
    );
    InsightCandidate {
        insight_type: TRACE_LATENCY_REGRESSION,
        fingerprint: latency_fingerprint(
            &windows.primary_entity_id,
            drill.operation_name.as_deref(),
        ),
        title,
        detail_markdown: lines.join("\n"),
        severity: decision.severity,
        evidence: serde_json::json!({ "latency": Value::Object(latency) }),
        service_name: place.map(|place| place.name.clone()),
        resource_id: Uuid::parse_str(&windows.primary_entity_id).ok(),
        telemetry_service_id: place.and_then(Place::service_id),
        telemetry_exception_id: None,
        trace_id: drill.sample_trace_id.clone(),
        metric_name: None,
    }
}

/// Of a trace, the spans an insight about `service_id` tells of: its own, and those of services
/// that are neither set apart from somebody nor `restricted`.
fn spans_to_tell_of(
    spans: Vec<TraceInsightSpan>,
    service_id: &str,
    set_apart: &SetApart,
    restricted: &HashSet<String>,
) -> Vec<AnalyzableSpan> {
    spans
        .into_iter()
        .filter(|span| {
            let service = span.service_id.as_deref().unwrap_or_default();
            service == service_id || !(set_apart.has(service) || restricted.contains(service))
        })
        .map(|span| span.span)
        .collect()
}

/// Node's `TraceLatencyRegressionDetector`. Reads the project's spans in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct TraceLatencyRegressionDetector;

#[async_trait]
impl InsightDetector for TraceLatencyRegressionDetector {
    fn insight_type(&self) -> &'static str {
        TRACE_LATENCY_REGRESSION
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        let reads = ClickHouseTraceReads {
            pool: ctx.pool,
            clickhouse,
        };
        let recent_start = ctx.now - ChronoDuration::hours(LATENCY_RECENT_WINDOW_HOURS);
        let prior_start = recent_start - ChronoDuration::hours(LATENCY_BASELINE_WINDOW_HOURS);
        let recent_window = TraceInsightWindow {
            start: recent_start,
            end: ctx.now,
        };
        let recent = reads
            .latency_profile(ctx.project_id, recent_window, LATENCY_SERVICE_LIMIT, None)
            .await?;
        let prior = reads
            .latency_profile(
                ctx.project_id,
                TraceInsightWindow {
                    start: prior_start,
                    end: recent_start,
                },
                LATENCY_SERVICE_LIMIT,
                None,
            )
            .await?;
        // A partial window is wrong data, not less: the next scan decides.
        if recent.is_partial || prior.is_partial {
            tracing::info!(project_id = %ctx.project_id, "TraceLatencyRegressionDetector: the service latency profile may be partial; the project is skipped this scan");
            return Ok(Vec::new());
        }
        let restricted = reads.restricted_service_ids(ctx.project_id).await?;
        let mut candidates = Vec::new();
        for windows in join_service_windows(&recent.rows, &prior.rows) {
            let service_id = windows.primary_entity_id.trim().to_lowercase();
            if restricted.contains(&service_id) {
                continue;
            }
            let decision = evaluate_latency_regression(
                windows.recent_p99_ms,
                windows.prior_p99_ms,
                windows.recent_sample_count.min(windows.prior_sample_count),
                ctx.sensitivity_multiplier,
            );
            if !decision.is_regression {
                continue;
            }
            let slow_from_ms = slow_from_ms(windows.prior_p99_ms);
            let slow_requests = reads
                .slow_request_count(
                    ctx.project_id,
                    &windows.primary_entity_id,
                    recent_window,
                    slow_from_ms,
                )
                .await?;
            if slow_requests < LATENCY_MIN_SLOW_REQUEST_COUNT {
                continue;
            }
            let operations = reads
                .operations(
                    ctx.project_id,
                    &windows.primary_entity_id,
                    recent_window,
                    OperationSort::P99,
                    LATENCY_TOP_OPERATION_CANDIDATES,
                )
                .await?;
            let operation_name = pick_slowest_operation(&operations, slow_from_ms);
            let mut drill = LatencyDrill {
                operation_name,
                ..LatencyDrill::default()
            };
            if let Some(operation) = &drill.operation_name {
                drill.sample_trace_id = reads
                    .slowest_span(
                        ctx.project_id,
                        &windows.primary_entity_id,
                        operation,
                        recent_window,
                    )
                    .await?
                    .map(|span| span.trace_id)
                    .filter(|trace_id| !trace_id.is_empty());
            }
            if let Some(trace_id) = &drill.sample_trace_id {
                let spans = reads
                    .trace_spans(ctx.project_id, trace_id, LATENCY_MAX_TRACE_SPANS)
                    .await?;
                drill.spans = spans_to_tell_of(
                    to_trace_insight_spans(&spans),
                    &service_id,
                    ctx.set_apart,
                    &restricted,
                );
            }
            let id = Uuid::parse_str(&windows.primary_entity_id).ok();
            let named = places(ctx.pool, ctx.project_id, id.as_slice()).await;
            drill.place = named.into_values().next();
            candidates.push(latency_candidate(&windows, &decision, &drill));
        }
        Ok(candidates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECKOUT: &str = "5229aaaa-0000-4000-8000-000000000002";

    /// What has the id [`CHECKOUT`], and is called checkout.
    fn checkout(kind: &str) -> Option<Place> {
        Some(Place {
            id: Uuid::parse_str(CHECKOUT).ok()?,
            kind: kind.to_string(),
            name: "checkout".to_string(),
            known_since: chrono::DateTime::UNIX_EPOCH,
        })
    }

    fn profile(entity: &str, count: f64, p99_ms: f64) -> ServiceLatency {
        ServiceLatency {
            primary_entity_id: entity.to_string(),
            count,
            p99_ms,
        }
    }

    fn operation(name: &str, count: f64, p99_ms: f64) -> OperationRow {
        OperationRow {
            name: name.to_string(),
            count,
            error_count: 0.0,
            p50_ms: 0.0,
            p99_ms,
        }
    }

    #[test]
    fn a_p99_twice_its_own_baseline_and_a_second_or_more_is_a_regression() {
        let decision = evaluate_latency_regression(2400.0, 400.0, 200.0, 1.0);
        assert!(decision.is_regression);
        assert_eq!(decision.multiplier, 6.0);
        assert_eq!(decision.severity, "High");
        let medium = evaluate_latency_regression(3000.0, 1000.0, 200.0, 1.0);
        assert!(medium.is_regression);
        assert_eq!(medium.severity, "Medium");
        assert!(evaluate_latency_regression(2000.0, 1000.0, 100.0, 1.0).is_regression);
        // Under a second, too few samples, short of twice, no baseline.
        for (recent, prior, samples) in [
            (900.0, 100.0, 200.0),
            (2000.0, 1000.0, 99.0),
            (1999.0, 1000.0, 200.0),
            (3000.0, 0.0, 200.0),
        ] {
            assert!(
                !evaluate_latency_regression(recent, prior, samples, 1.0).is_regression,
                "{recent} {prior} {samples}"
            );
        }
        assert_eq!(
            evaluate_latency_regression(3000.0, 0.0, 200.0, 1.0).multiplier,
            0.0
        );
        // A tuned-down detector needs a bigger multiple; a tuning below one is none.
        assert!(!evaluate_latency_regression(3000.0, 1000.0, 200.0, 2.0).is_regression);
        assert!(evaluate_latency_regression(3000.0, 1000.0, 200.0, 0.5).is_regression);
    }

    #[test]
    fn each_recent_service_is_joined_with_its_baseline_or_none() {
        let joined = join_service_windows(
            &[
                profile(CHECKOUT, 60.0, 2400.0),
                profile("new-service", 30.0, 1500.0),
                profile("", 10.0, 9000.0),
            ],
            &[profile(CHECKOUT, 200.0, 400.0)],
        );
        assert_eq!(
            joined,
            [
                ServiceLatencyWindows {
                    primary_entity_id: CHECKOUT.to_string(),
                    recent_p99_ms: 2400.0,
                    recent_sample_count: 60.0,
                    prior_p99_ms: 400.0,
                    prior_sample_count: 200.0,
                },
                ServiceLatencyWindows {
                    primary_entity_id: "new-service".to_string(),
                    recent_p99_ms: 1500.0,
                    recent_sample_count: 30.0,
                    prior_p99_ms: 0.0,
                    prior_sample_count: 0.0,
                },
            ]
        );
    }

    #[test]
    fn the_slowest_operation_is_one_with_real_traffic() {
        assert_eq!(
            pick_slowest_operation(
                &[
                    // One freak request: its p99 is itself.
                    operation("GET /once", 1.0, 9000.0),
                    operation("POST /pay", 60.0, 2400.0),
                    operation("GET /orders", 60.0, 2400.0),
                    operation("GET /cart", 80.0, 1200.0),
                    operation("", 100.0, 9999.0),
                ],
                1000.0
            ),
            Some("GET /orders".to_string())
        );
        assert_eq!(
            pick_slowest_operation(
                &[
                    operation("POST /pay", 40.0, 2400.0),
                    operation("GET /orders", 60.0, 2400.0),
                ],
                2400.0
            ),
            Some("GET /orders".to_string())
        );
        // The slow ones are called too rarely to name one, and a quick one is not to blame.
        assert_eq!(
            pick_slowest_operation(
                &[
                    operation("GET /once", 19.0, 9000.0),
                    operation("GET /health", 200.0, 999.0),
                ],
                1000.0
            ),
            None
        );
    }

    #[test]
    fn a_slow_request_takes_a_second_and_twice_what_was_usual() {
        assert_eq!(slow_from_ms(0.0), 1000.0);
        assert_eq!(slow_from_ms(400.0), 1000.0);
        assert_eq!(slow_from_ms(700.0), 1400.0);
    }

    #[test]
    fn an_insight_tells_of_the_spans_its_readers_read() {
        let span = |name: &str, service_id: Option<&str>| TraceInsightSpan {
            span: AnalyzableSpan {
                name: name.to_string(),
                ..AnalyzableSpan::default()
            },
            service_id: service_id.map(str::to_string),
            ..TraceInsightSpan::default()
        };
        let trace = vec![
            span("POST /pay", Some(CHECKOUT)),
            span("SELECT salaries", Some("payroll")),
            span("GET /stock", Some("stock")),
            span("chat", Some("assistant")),
            span("unnamed", None),
        ];
        let restricted = HashSet::from(["assistant".to_string()]);
        let told = |service_id: &str, set_apart: &SetApart| -> Vec<String> {
            spans_to_tell_of(trace.clone(), service_id, set_apart, &restricted)
                .into_iter()
                .map(|span| span.name)
                .collect()
        };
        assert_eq!(
            told(CHECKOUT, &SetApart::default()),
            ["POST /pay", "SELECT salaries", "GET /stock", "unnamed"]
        );
        let payroll = SetApart::of(["payroll"]);
        assert_eq!(told(CHECKOUT, &payroll), ["POST /pay", "GET /stock"]);
        // Its own insight tells of it.
        assert_eq!(
            told("payroll", &payroll),
            ["POST /pay", "SELECT salaries", "GET /stock"]
        );
        let both = SetApart::of(["payroll", CHECKOUT]);
        assert_eq!(told(CHECKOUT, &both), ["POST /pay", "GET /stock"]);
    }

    #[test]
    fn a_regression_is_one_insight_of_its_service_and_operation() {
        assert_eq!(
            latency_fingerprint(CHECKOUT, Some("GET /orders/8812")),
            latency_fingerprint(CHECKOUT, Some("GET /orders/9123"))
        );
        assert_eq!(
            latency_fingerprint(CHECKOUT, None),
            format!("latency:{CHECKOUT}:")
        );
        let windows = ServiceLatencyWindows {
            primary_entity_id: CHECKOUT.to_string(),
            recent_p99_ms: 2400.4,
            recent_sample_count: 60.0,
            prior_p99_ms: 400.0,
            prior_sample_count: 200.0,
        };
        let decision = evaluate_latency_regression(2400.4, 400.0, 200.0, 1.0);
        let bare = latency_candidate(&windows, &decision, &LatencyDrill::default());
        assert_eq!(bare.insight_type, "TraceLatencyRegression");
        assert_eq!(bare.title, "Latency regression: p99 6.0x");
        assert_eq!(bare.severity, "High");
        assert_eq!(
            bare.detail_markdown,
            format!("**Trace latency regression detected**\n\n- Service: {CHECKOUT}\n- Recent p99 (last 1h): 2400 ms over 60 spans\n- Baseline p99 (prior 24h): 400 ms over 200 spans\n- Regression multiplier: 6.0x")
        );
        let latency = &bare.evidence["latency"];
        assert_eq!(latency["recentP99Ms"], 2400.4);
        assert_eq!(latency["baselineP99Ms"], 400);
        assert!(
            (latency["regressionMultiplier"].as_f64().unwrap_or_default() - 6.001).abs() < 1e-9,
            "{latency}"
        );
        // Nothing drilled, nothing said of it.
        assert_eq!(latency.as_object().map(Map::len), Some(3));
        // A service that is no longer known is named by its id, and linked to nothing.
        assert_eq!(bare.telemetry_service_id, None);
        assert_eq!(bare.resource_id, Uuid::parse_str(CHECKOUT).ok());
        assert_eq!(bare.service_name, None);

        let mut spans = vec![AnalyzableSpan {
            span_id: "root".to_string(),
            parent_span_id: None,
            name: "GET /orders".to_string(),
            start_ms: Some(0.0),
            end_ms: Some(2400.0),
            duration_ms: Some(2400.0),
            attributes: HashMap::new(),
        }];
        for index in 0..6 {
            let start = 10.0 + f64::from(index) * 50.0;
            spans.push(AnalyzableSpan {
                span_id: format!("q{index}"),
                parent_span_id: Some("root".to_string()),
                name: format!("SELECT order {index}"),
                start_ms: Some(start),
                end_ms: Some(start + 40.0),
                duration_ms: Some(40.0),
                attributes: [
                    (
                        "db.statement".to_string(),
                        format!("SELECT * FROM orders WHERE id = {index}"),
                    ),
                    ("db.system".to_string(), "postgresql".to_string()),
                    ("code.function".to_string(), "loadOrder".to_string()),
                    ("code.filepath".to_string(), "src/orders.ts".to_string()),
                ]
                .into_iter()
                .collect(),
            });
        }
        let drilled = latency_candidate(
            &windows,
            &decision,
            &LatencyDrill {
                operation_name: Some("GET /orders".to_string()),
                sample_trace_id: Some("4bf92f3577b34da6a3ce929d0e0e4736".to_string()),
                spans,
                place: checkout("Service"),
            },
        );
        assert_eq!(
            drilled.title,
            "Latency regression: p99 6.0x on GET /orders in checkout"
        );
        assert_eq!(
            drilled.fingerprint,
            latency_fingerprint(CHECKOUT, Some("GET /orders"))
        );
        assert_eq!(drilled.service_name.as_deref(), Some("checkout"));
        assert_eq!(drilled.telemetry_service_id, Uuid::parse_str(CHECKOUT).ok());
        assert_eq!(
            drilled.trace_id.as_deref(),
            Some("4bf92f3577b34da6a3ce929d0e0e4736")
        );
        assert!(drilled
            .detail_markdown
            .contains("- Slowest operation: `GET /orders`\n- Representative trace: `4bf92f3577b34da6a3ce929d0e0e4736`\n\n## Span-tree findings (representative trace)\n\n"));
        let latency = &drilled.evidence["latency"];
        assert_eq!(latency["operationName"], "GET /orders");
        let found: Vec<&str> = latency["performanceFindings"]
            .as_array()
            .map(|findings| {
                findings
                    .iter()
                    .filter_map(|finding| finding["findingType"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert!(found.contains(&"NPlusOneQuery"), "{found:?}");
        assert_eq!(
            latency["codeLocations"],
            serde_json::json!([{ "filePath": "src/orders.ts", "functionName": "loadOrder" }])
        );

        // A function that is called like a service is no service.
        let of_a_function = latency_candidate(
            &windows,
            &decision,
            &LatencyDrill {
                place: checkout("ServerlessFunction"),
                ..LatencyDrill::default()
            },
        );
        assert_eq!(
            of_a_function.title,
            "Latency regression: p99 6.0x in checkout"
        );
        assert!(of_a_function
            .detail_markdown
            .contains("\n- Serverless Function: checkout\n"));
        assert_eq!(of_a_function.service_name.as_deref(), Some("checkout"));
        assert_eq!(of_a_function.telemetry_service_id, None);
    }
}
