//! A window of a project's traces (`TraceSecurityScan.ts`): the spans that hold an attack, each
//! as an event - unless the logs already said the same request - with a forged request the app
//! made the call of told apart from one it turned away.

use super::rows;
use super::statements::{
    events_of_traces, settings, spans_of_traces, trace_candidates, Page, TelemetryScanWindow,
    TRACE_SCAN_ORDER_COLUMNS,
};
use super::WindowRead;
use crate::security_arrivals::read_page_end;
use crate::security_request_trace::follow_events;
use crate::security_sensitive_files::SensitiveFileSites;
use crate::security_vault_lookups::{name_hashed_addresses, name_hashed_users, name_scrub_rules};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_security::log_parsers::sensitive_file_answers::keep_sensitive_file_outcomes;
use ou_security::log_parsers::TrustedProxies;
use ou_security::normalized_event::NormalizedEvent;
use ou_security::telemetry_signals::trace::{
    build_trace_security_events, mark_ssrf_fetched, read_metadata_call_of, TraceScanSpan,
};
use ou_security::telemetry_signals::{
    signal_of, SecurityTelemetrySignal, SecurityTelemetrySourceKind,
};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How far either side of a page's requests their traces are read.
const TRACE_FOLLOW_UP_WINDOW_IN_MINUTES: i64 = 60;
/// The most traces looked up for one page.
const MAX_TRACES_CHECKED_PER_PAGE: usize = 500;
/// The most spans of one forged request's trace read.
const MAX_SPANS_READ_PER_FORGERY: usize = 100;

fn span_of(row: &Value) -> TraceScanSpan {
    TraceScanSpan {
        trace_id: rows::text(row, "traceId"),
        span_id: rows::text(row, "spanId"),
        parent_span_id: rows::text(row, "parentSpanId"),
        session_id: rows::text(row, "sessionId"),
        name: rows::text(row, "name"),
        kind: rows::text(row, "kind"),
        duration_ms: rows::number(row, "durationUnixNano") / 1_000_000.0,
        start_time: rows::date(row, "startTime").unwrap_or_default(),
        service_id: rows::text(row, "primaryEntityId"),
        service_type: rows::text(row, "primaryEntityType"),
        is_llm_span: rows::flag(row, "isLlmSpan"),
        llm_user_message_preview: rows::text(row, "llmUserMessagePreview"),
        llm_user_id: rows::text(row, "llmUserId"),
        llm_system: rows::text(row, "llmSystem"),
        llm_request_model: rows::text(row, "llmRequestModel"),
        llm_operation: rows::text(row, "llmOperation"),
        attributes: rows::map(row, "attributes"),
    }
}

/// One page of a window's spans (`TraceSecurityScan.readWindow`).
pub async fn read_window(
    clickhouse: &ClickHouseClient,
    proxies: &TrustedProxies,
    window: &TelemetryScanWindow,
    page: &Page<'_>,
) -> Result<WindowRead, String> {
    let found = clickhouse
        .query_statement_json_values(
            &trace_candidates(clickhouse.database(), window, page),
            &settings(),
        )
        .await
        .map_err(|e| format!("The project's traces could not be read: {e}"))?;
    let has_more = found.len() >= page.limit;
    Ok(WindowRead {
        events: found
            .iter()
            .flat_map(|row| build_trace_security_events(&span_of(row), proxies))
            .collect(),
        records_read: found.len() as u64,
        page_rows: found.len() as u64,
        has_more,
        last: if has_more {
            read_page_end(&found, &TRACE_SCAN_ORDER_COLUMNS, "span")?
        } else {
            None
        },
        ..WindowRead::default()
    })
}

fn trace_of(event: &NormalizedEvent) -> &str {
    event.trace_id.as_deref().map(str::trim).unwrap_or("")
}

/// From when to when the traces of a page's events are read.
type TraceTimes = (DateTime<Utc>, DateTime<Utc>);

/// The traces of the page's events of a signal, and the time around them; `None` when there is
/// none.
fn traces_of(
    events: &[NormalizedEvent],
    signal: SecurityTelemetrySignal,
) -> Option<(Vec<String>, TraceTimes)> {
    let of_signal: Vec<&NormalizedEvent> = events
        .iter()
        .filter(|event| signal_of(event) == signal.as_str() && !trace_of(event).is_empty())
        .collect();
    let margin = Duration::minutes(TRACE_FOLLOW_UP_WINDOW_IN_MINUTES);
    let from = of_signal.iter().map(|event| event.time).min()? - margin;
    let to = of_signal.iter().map(|event| event.time).max()? + margin;
    let mut traces: Vec<String> = Vec::new();
    for event in of_signal {
        let trace = trace_of(event);
        if traces.len() < MAX_TRACES_CHECKED_PER_PAGE && !traces.iter().any(|t| t == trace) {
            traces.push(trace.to_string());
        }
    }
    Some((traces, (from, to)))
}

/// The requests the logs did not already report (`leaveRequestsToTheirLogs`). One whose logs
/// cannot be asked is kept: twice is better than never.
async fn leave_requests_to_their_logs(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    mut events: Vec<NormalizedEvent>,
) -> Vec<NormalizedEvent> {
    let Some((traces, range)) = traces_of(&events, SecurityTelemetrySignal::WebAttack) else {
        return events;
    };
    let statement = events_of_traces(
        clickhouse.database(),
        project_id,
        &traces,
        range,
        SecurityTelemetrySourceKind::Traces.product_name(),
        MAX_TRACES_CHECKED_PER_PAGE * 4,
    );
    let reported: HashSet<String> = match clickhouse
        .query_statement_json_values(&statement, &settings())
        .await
    {
        Ok(found) => found.iter().map(|row| rows::text(row, "traceId")).collect(),
        Err(error) => {
            tracing::warn!(%project_id, error = %error, "TraceSecurityScan: could not check which requests the project's logs already reported; each is stored from its span");
            return events;
        }
    };
    events.retain(|event| {
        signal_of(event) != SecurityTelemetrySignal::WebAttack.as_str()
            || !reported.contains(trace_of(event))
    });
    events
}

/// The forged requests the app made the call of (`markFetchedForgeries`): an error when their
/// traces cannot be read, as nobody knows then whether it did.
async fn mark_fetched_forgeries(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    events: &mut [NormalizedEvent],
) -> Result<(), String> {
    let signal = SecurityTelemetrySignal::ServerSideRequestForgery;
    let Some((traces, range)) = traces_of(events, signal) else {
        return Ok(());
    };
    let statement = spans_of_traces(
        clickhouse.database(),
        project_id,
        &traces,
        range,
        MAX_SPANS_READ_PER_FORGERY,
    );
    let found = clickhouse
        .query_statement_json_values(&statement, &settings())
        .await
        .map_err(|error| format!("The traces of the requests could not be read: {error}"))?;
    let mut calls: HashMap<String, String> = HashMap::new();
    for span in found.iter().map(span_of) {
        let called = read_metadata_call_of(&span);
        if !called.is_empty() {
            calls.entry(span.trace_id).or_insert(called);
        }
    }
    for event in events
        .iter_mut()
        .filter(|event| signal_of(event) == signal.as_str())
    {
        if let Some(called) = calls.get(trace_of(event)) {
            mark_ssrf_fetched(event, called);
        }
    }
    Ok(())
}

/// A page's events as they are stored (`TraceSecurityScan.prepareEvents`):
/// leaves requests already reported by logs, judges sensitive-file answers, marks fetched SSRF
/// calls, follows web attacks into their full request trace, preserves sensitive-file outcomes,
/// resolves address & user vault Hash tokens, and names IP-address scrub rules on remaining
/// hidden addresses. Answers them with what could not be read about them.
pub async fn prepare_events(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    sites: &mut SensitiveFileSites,
    events: Vec<NormalizedEvent>,
) -> (Vec<NormalizedEvent>, Option<String>) {
    let unjudged = leave_requests_to_their_logs(clickhouse, project_id, events).await;
    let mut events = sites.judge(unjudged).await;
    let fetched = mark_fetched_forgeries(clickhouse, project_id, &mut events).await;

    // Follow only WebAttack events into their request trace (matching TraceSecurityScan.ts:245).
    let mut web_attack_indices: Vec<usize> = Vec::new();
    let mut web_attacks: Vec<NormalizedEvent> = Vec::new();
    for (idx, event) in events.iter().enumerate() {
        if signal_of(event) == SecurityTelemetrySignal::WebAttack.as_str() {
            web_attack_indices.push(idx);
            web_attacks.push(event.clone());
        }
    }
    let mut followed = Ok(0);
    if !web_attacks.is_empty() {
        followed = follow_events(deps, clickhouse, project_id, &mut web_attacks).await;
        for (idx, updated) in web_attack_indices.into_iter().zip(web_attacks) {
            events[idx] = updated;
        }
    }

    keep_sensitive_file_outcomes(&mut events);
    let addresses = name_hashed_addresses(deps, clickhouse, project_id, &mut events).await;
    let users = name_hashed_users(&deps.pool, clickhouse, project_id, &mut events).await;
    name_scrub_rules(&deps.pool, project_id, &mut events).await;
    let unread = fetched.and(followed).and(addresses).and(users).err();
    (events, unread)
}
