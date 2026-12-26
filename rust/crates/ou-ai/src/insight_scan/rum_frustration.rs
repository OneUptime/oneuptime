//! AI Insights' user frustration spike (Node's `RumFrustrationSpikeDetector`): a page of a web or
//! mobile app where the people using it rage-click, click what does nothing, click into errors,
//! reload in anger or hit the app's own frustration signals far more often per session over the
//! last hour than over the 24 hours before.
//!
//! One read of the app's sessions (`RumSessionV1`), each folded to its last write and filed under
//! every page it went through, counts each page's sessions and signals in both windows; quiet
//! pages are left out by floors of sessions and events. A spike is matched with the release it
//! came with, when there is one. Deterministic: no LLM.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{ChParamType, ClickHouseClient, ParamOptions, Statement};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::rum_ux::{
    code_span, format_code_span, format_release_correlation_bullet, interactive_read_settings,
    js_number, load_active_rum_applications, load_recent_change_events, match_release_correlation,
    normalize_rum_route_for_fingerprint, normalize_sensitivity_multiplier,
    product_analytics_page_of_url_sql, read_non_negative_int, read_string_array,
    read_trimmed_string, round_to, ActiveRumApplication, ReleaseCorrelation,
    PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL,
};
use super::{
    clickhouse_time, to_fixed, DetectorContext, InsightCandidate, InsightDetector,
    RUM_FRUSTRATION_SPIKE, SEVERITY_HIGH, SEVERITY_MEDIUM,
};

/// The window a spike is looked for in (`RUM_FRUSTRATION_RECENT_WINDOW_MINUTES`).
pub const RUM_FRUSTRATION_RECENT_WINDOW_MINUTES: i64 = 60;
/// The baseline: the 24 hours before it (`RUM_FRUSTRATION_BASELINE_WINDOW_HOURS`).
pub const RUM_FRUSTRATION_BASELINE_WINDOW_HOURS: i64 = 24;
/// The fewest sessions a page needs in the window (`RUM_FRUSTRATION_MIN_RECENT_SESSIONS`).
pub const RUM_FRUSTRATION_MIN_RECENT_SESSIONS: u64 = 20;
/// The fewest sessions a page needs in the baseline (`RUM_FRUSTRATION_MIN_BASELINE_SESSIONS`).
pub const RUM_FRUSTRATION_MIN_BASELINE_SESSIONS: u64 = 20;
/// The fewest frustration events a page needs in the window
/// (`RUM_FRUSTRATION_MIN_RECENT_EVENTS`).
pub const RUM_FRUSTRATION_MIN_RECENT_EVENTS: u64 = 5;
/// Three times the baseline's rate or more is a spike (`RUM_FRUSTRATION_MIN_SPIKE_MULTIPLIER`).
pub const RUM_FRUSTRATION_MIN_SPIKE_MULTIPLIER: f64 = 3.0;
/// Six times or more is High (`RUM_FRUSTRATION_HIGH_SEVERITY_MULTIPLIER`).
pub const RUM_FRUSTRATION_HIGH_SEVERITY_MULTIPLIER: f64 = 6.0;
/// A quarter of the window's sessions frustrated or more is High
/// (`RUM_FRUSTRATION_HIGH_SEVERITY_FRUSTRATED_SESSION_RATE`).
pub const RUM_FRUSTRATION_HIGH_SEVERITY_FRUSTRATED_SESSION_RATE: f64 = 0.25;
/// For error clicks, 15% of the sessions frustrated is High
/// (`RUM_FRUSTRATION_HIGH_SEVERITY_ERROR_CLICK_SESSION_RATE`).
pub const RUM_FRUSTRATION_HIGH_SEVERITY_ERROR_CLICK_SESSION_RATE: f64 = 0.15;
/// The lowest baseline rate a multiplier is taken against: one event in a hundred sessions
/// (`RUM_FRUSTRATION_MIN_BASELINE_RATE_FLOOR`), so a page with none before divides by something
/// and a busy page's background clicks raise nothing.
pub const RUM_FRUSTRATION_MIN_BASELINE_RATE_FLOOR: f64 = 0.01;
/// How far back a release is looked for (`RUM_FRUSTRATION_RELEASE_LOOKBACK_HOURS`).
pub const RUM_FRUSTRATION_RELEASE_LOOKBACK_HOURS: i64 = 6;
/// The most pages read (`RUM_FRUSTRATION_QUERY_ROW_LIMIT`).
pub const RUM_FRUSTRATION_QUERY_ROW_LIMIT: u64 = 100;
/// The most spikes filed a scan (`RUM_FRUSTRATION_MAX_INSIGHTS`).
pub const RUM_FRUSTRATION_MAX_INSIGHTS: usize = 5;
/// The most frustrated sessions named for their replays (`RUM_FRUSTRATION_SAMPLE_SESSIONS_LIMIT`).
pub const RUM_FRUSTRATION_SAMPLE_SESSIONS_LIMIT: usize = 5;

/// What jumped most (`FrustrationDominantSignal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DominantSignal {
    RageClick,
    DeadClick,
    ErrorClick,
    RefreshRage,
    CustomSignal,
    Total,
}

impl DominantSignal {
    /// Its name in the evidence.
    pub fn key(self) -> &'static str {
        match self {
            Self::RageClick => "rageClick",
            Self::DeadClick => "deadClick",
            Self::ErrorClick => "errorClick",
            Self::RefreshRage => "refreshRage",
            Self::CustomSignal => "customSignal",
            Self::Total => "total",
        }
    }

    /// Its name for a person (`SIGNAL_LABELS`).
    pub fn label(self) -> &'static str {
        match self {
            Self::RageClick => "rage clicks",
            Self::DeadClick => "dead clicks",
            Self::ErrorClick => "error clicks",
            Self::RefreshRage => "refresh rage",
            Self::CustomSignal => "custom frustration signals",
            Self::Total => "frustration events",
        }
    }
}

/// A page's frustration events, by signal (`RumFrustrationSignalBreakdown`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SignalBreakdown {
    pub rage_clicks: u64,
    pub dead_clicks: u64,
    pub error_clicks: u64,
    pub refresh_rage: u64,
    pub custom_frustration_signals: u64,
}

impl SignalBreakdown {
    /// `sumSignals`.
    pub fn total(&self) -> u64 {
        self.rage_clicks
            + self.dead_clicks
            + self.error_clicks
            + self.refresh_rage
            + self.custom_frustration_signals
    }

    fn to_json(self) -> Value {
        json!({
            "rageClicks": self.rage_clicks,
            "deadClicks": self.dead_clicks,
            "errorClicks": self.error_clicks,
            "refreshRage": self.refresh_rage,
            "customFrustrationSignals": self.custom_frustration_signals,
        })
    }
}

/// One page of one app over both windows (`RumFrustrationRouteRow`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrustrationRouteRow {
    pub rum_application_id: String,
    pub route: String,
    pub recent_sessions: u64,
    pub recent_frustrated_sessions: u64,
    pub recent_signals: SignalBreakdown,
    pub baseline_sessions: u64,
    pub baseline_frustrated_sessions: u64,
    pub baseline_signals: SignalBreakdown,
    pub element_or_signal: Option<String>,
    pub recent_app_version: Option<String>,
    pub baseline_app_version: Option<String>,
    pub sample_session_ids: Vec<String>,
}

/// Whether a page's frustration spiked (`RumFrustrationSpikeDecision`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrustrationSpikeDecision {
    pub is_spike: bool,
    pub dominant_signal: DominantSignal,
    pub spike_multiplier: f64,
    pub severity: &'static str,
    pub recent_event_count: u64,
    pub baseline_event_count: u64,
    pub recent_total_events: u64,
    pub baseline_total_events: u64,
    pub recent_rate_per_session: f64,
    pub baseline_rate_per_session: f64,
    pub recent_frustrated_session_rate: f64,
}

/// `evaluateRouteSpike`: each signal, and all of them together, per session against its
/// baseline - the one that jumped most, a signal over the total on a tie - once the page has the
/// sessions and events to say so.
pub fn evaluate_route_spike(
    row: &FrustrationRouteRow,
    sensitivity_multiplier: f64,
) -> FrustrationSpikeDecision {
    let min_multiplier = RUM_FRUSTRATION_MIN_SPIKE_MULTIPLIER
        * normalize_sensitivity_multiplier(sensitivity_multiplier);
    let recent_total = row.recent_signals.total();
    let baseline_total = row.baseline_signals.total();
    let per_session = |count: u64, sessions: u64| {
        if sessions > 0 {
            count as f64 / sessions as f64
        } else {
            0.0
        }
    };
    let recent_rate = per_session(recent_total, row.recent_sessions);
    let baseline_rate = per_session(baseline_total, row.baseline_sessions);
    let recent_frustrated_session_rate =
        per_session(row.recent_frustrated_sessions, row.recent_sessions).min(1.0);
    let quiet = |spike_multiplier: f64| FrustrationSpikeDecision {
        is_spike: false,
        dominant_signal: DominantSignal::Total,
        spike_multiplier,
        severity: SEVERITY_MEDIUM,
        recent_event_count: recent_total,
        baseline_event_count: baseline_total,
        recent_total_events: recent_total,
        baseline_total_events: baseline_total,
        recent_rate_per_session: recent_rate,
        baseline_rate_per_session: baseline_rate,
        recent_frustrated_session_rate,
    };

    if row.recent_sessions < RUM_FRUSTRATION_MIN_RECENT_SESSIONS
        || row.baseline_sessions < RUM_FRUSTRATION_MIN_BASELINE_SESSIONS
        || recent_total < RUM_FRUSTRATION_MIN_RECENT_EVENTS
    {
        return quiet(0.0);
    }

    let candidates = [
        (
            DominantSignal::RageClick,
            row.recent_signals.rage_clicks,
            row.baseline_signals.rage_clicks,
        ),
        (
            DominantSignal::DeadClick,
            row.recent_signals.dead_clicks,
            row.baseline_signals.dead_clicks,
        ),
        (
            DominantSignal::ErrorClick,
            row.recent_signals.error_clicks,
            row.baseline_signals.error_clicks,
        ),
        (
            DominantSignal::RefreshRage,
            row.recent_signals.refresh_rage,
            row.baseline_signals.refresh_rage,
        ),
        (
            DominantSignal::CustomSignal,
            row.recent_signals.custom_frustration_signals,
            row.baseline_signals.custom_frustration_signals,
        ),
        (DominantSignal::Total, recent_total, baseline_total),
    ];

    // (signal, multiplier, recent count, baseline count, recent rate, baseline rate)
    let mut best: Option<(DominantSignal, f64, u64, u64, f64, f64)> = None;
    for (signal, recent_count, baseline_count) in candidates {
        if recent_count < RUM_FRUSTRATION_MIN_RECENT_EVENTS {
            continue;
        }
        let recent_signal_rate = recent_count as f64 / row.recent_sessions as f64;
        let baseline_signal_rate = baseline_count as f64 / row.baseline_sessions as f64;
        let multiplier =
            recent_signal_rate / baseline_signal_rate.max(RUM_FRUSTRATION_MIN_BASELINE_RATE_FLOOR);
        if multiplier < min_multiplier {
            continue;
        }
        let is_better = match best {
            None => true,
            Some((best_signal, best_multiplier, ..)) => {
                multiplier > best_multiplier
                    || (multiplier == best_multiplier
                        && best_signal == DominantSignal::Total
                        && signal != DominantSignal::Total)
            }
        };
        if is_better {
            best = Some((
                signal,
                multiplier,
                recent_count,
                baseline_count,
                recent_signal_rate,
                baseline_signal_rate,
            ));
        }
    }

    let Some((
        signal,
        multiplier,
        recent_count,
        baseline_count,
        recent_signal_rate,
        baseline_signal_rate,
    )) = best
    else {
        return quiet(recent_rate / baseline_rate.max(RUM_FRUSTRATION_MIN_BASELINE_RATE_FLOOR));
    };

    let is_high = multiplier >= RUM_FRUSTRATION_HIGH_SEVERITY_MULTIPLIER
        || recent_frustrated_session_rate >= RUM_FRUSTRATION_HIGH_SEVERITY_FRUSTRATED_SESSION_RATE
        || (signal == DominantSignal::ErrorClick
            && recent_frustrated_session_rate
                >= RUM_FRUSTRATION_HIGH_SEVERITY_ERROR_CLICK_SESSION_RATE);
    FrustrationSpikeDecision {
        is_spike: true,
        dominant_signal: signal,
        spike_multiplier: multiplier,
        severity: if is_high {
            SEVERITY_HIGH
        } else {
            SEVERITY_MEDIUM
        },
        recent_event_count: recent_count,
        baseline_event_count: baseline_count,
        recent_total_events: recent_total,
        baseline_total_events: baseline_total,
        recent_rate_per_session: recent_signal_rate,
        baseline_rate_per_session: baseline_signal_rate,
        recent_frustrated_session_rate,
    }
}

/// `buildFingerprint`: one finding per app and page, whatever ids the page's URLs held and
/// whichever signal spiked on it.
pub fn rum_frustration_fingerprint(rum_application_id: &str, route: &str) -> String {
    format!(
        "rum-frustration:{}:{}",
        rum_application_id
            .trim_matches(crate::llm::is_js_white_space)
            .to_lowercase(),
        normalize_rum_route_for_fingerprint(route)
    )
}

/// The windows a scan compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrustrationWindows {
    pub recent_start: DateTime<Utc>,
    pub baseline_start: DateTime<Utc>,
    pub now: DateTime<Utc>,
}

impl FrustrationWindows {
    /// The last hour, and the 24 hours before it.
    pub fn at(now: DateTime<Utc>) -> Self {
        let recent_start = now - ChronoDuration::minutes(RUM_FRUSTRATION_RECENT_WINDOW_MINUTES);
        Self {
            recent_start,
            baseline_start: recent_start
                - ChronoDuration::hours(RUM_FRUSTRATION_BASELINE_WINDOW_HOURS),
            now,
        }
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `buildCandidate`: the insight a page's spike becomes.
pub fn rum_frustration_candidate(
    app: &ActiveRumApplication,
    row: &FrustrationRouteRow,
    decision: &FrustrationSpikeDecision,
    windows: FrustrationWindows,
    release: Option<&ReleaseCorrelation>,
) -> InsightCandidate {
    let label = decision.dominant_signal.label();
    let route = row.route.trim_matches(crate::llm::is_js_white_space);
    let route = if route.is_empty() { "/" } else { route };
    let multiplier = format!("{}x", to_fixed(decision.spike_multiplier, 1));
    let frustrated_percent = to_fixed(decision.recent_frustrated_session_rate * 100.0, 1);

    let mut lines = vec![
        format!(
            "**User frustration spike on {} in {}**",
            code_span(route),
            code_span(&app.name)
        ),
        String::new(),
        format!(
            "- Dominant signal: **{label}** jumped **{multiplier}** vs prior {RUM_FRUSTRATION_BASELINE_WINDOW_HOURS}h baseline"
        ),
        format!(
            "- Recent ({RUM_FRUSTRATION_RECENT_WINDOW_MINUTES}m): {} {label} across {} sessions ({}/session; {} frustrated sessions, {frustrated_percent}%)",
            decision.recent_event_count,
            row.recent_sessions,
            to_fixed(decision.recent_rate_per_session, 2),
            row.recent_frustrated_sessions
        ),
        format!(
            "- Baseline (prior {RUM_FRUSTRATION_BASELINE_WINDOW_HOURS}h): {} {label} across {} sessions ({}/session)",
            decision.baseline_event_count,
            row.baseline_sessions,
            to_fixed(decision.baseline_rate_per_session, 2)
        ),
    ];
    if let Some(element) = &row.element_or_signal {
        lines.push(format!(
            "- Triggered element/custom signal: {}",
            code_span(element)
        ));
    }
    if let Some(bullet) = format_release_correlation_bullet(release) {
        lines.push(bullet);
    }
    let (recent, baseline) = (&row.recent_signals, &row.baseline_signals);
    lines.extend([
        String::new(),
        "| Signal | Last 1h | Prior 24h |".to_string(),
        "| --- | --- | --- |".to_string(),
        format!(
            "| Rage clicks | {} | {} |",
            recent.rage_clicks, baseline.rage_clicks
        ),
        format!(
            "| Dead clicks | {} | {} |",
            recent.dead_clicks, baseline.dead_clicks
        ),
        format!(
            "| Error clicks | {} | {} |",
            recent.error_clicks, baseline.error_clicks
        ),
        format!(
            "| Refresh rage | {} | {} |",
            recent.refresh_rage, baseline.refresh_rage
        ),
        format!(
            "| Custom frustration signals | {} | {} |",
            recent.custom_frustration_signals, baseline.custom_frustration_signals
        ),
        format!(
            "| Sessions | {} | {} |",
            row.recent_sessions, row.baseline_sessions
        ),
    ]);
    if !row.sample_session_ids.is_empty() {
        lines.push(String::new());
        lines.push(format!(
            "Sample frustrated replay sessions: {}",
            row.sample_session_ids
                .iter()
                .map(|session| format_code_span(session, 64))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    let title_target = match &row.element_or_signal {
        Some(element) => format!("{route} ({element})"),
        None => route.to_string(),
    };

    let mut evidence = Map::new();
    let mut put = |key: &str, value: Value| {
        evidence.insert(key.to_string(), value);
    };
    put("rumApplicationId", Value::String(app.id.clone()));
    put("rumApplicationName", Value::String(app.name.clone()));
    put("route", Value::String(route.to_string()));
    if let Some(element) = &row.element_or_signal {
        put("elementOrSignal", Value::String(element.clone()));
    }
    put(
        "dominantSignal",
        Value::String(decision.dominant_signal.key().to_string()),
    );
    put("windowStartTime", Value::String(iso(windows.recent_start)));
    put("windowEndTime", Value::String(iso(windows.now)));
    put(
        "baselineStartTime",
        Value::String(iso(windows.baseline_start)),
    );
    put("baselineEndTime", Value::String(iso(windows.recent_start)));
    put("recentSessionCount", json!(row.recent_sessions));
    put(
        "recentFrustratedSessionCount",
        json!(row.recent_frustrated_sessions),
    );
    put(
        "recentFrustrationEventCount",
        json!(decision.recent_total_events),
    );
    put(
        "recentFrustrationRatePerSession",
        js_number(round_to(decision.recent_rate_per_session, 4)),
    );
    put("recentSignals", row.recent_signals.to_json());
    put("baselineSessionCount", json!(row.baseline_sessions));
    put(
        "baselineFrustratedSessionCount",
        json!(row.baseline_frustrated_sessions),
    );
    put(
        "baselineFrustrationEventCount",
        json!(decision.baseline_total_events),
    );
    put(
        "baselineFrustrationRatePerSession",
        js_number(round_to(decision.baseline_rate_per_session, 4)),
    );
    put("baselineSignals", row.baseline_signals.to_json());
    put(
        "spikeMultiplier",
        js_number(round_to(decision.spike_multiplier, 2)),
    );
    if !row.sample_session_ids.is_empty() {
        put("sampleSessionIds", json!(row.sample_session_ids));
    }
    if let Some(release) = release {
        put("releaseCorrelation", release.to_json());
    }

    InsightCandidate {
        insight_type: RUM_FRUSTRATION_SPIKE,
        fingerprint: rum_frustration_fingerprint(&app.id, route),
        title: format!(
            "RUM frustration spike: {label} {multiplier} on {title_target} in {}",
            app.name
        ),
        detail_markdown: lines.join("\n"),
        severity: decision.severity,
        evidence: json!({ "rumFrustration": Value::Object(evidence) }),
        service_name: Some(app.name.clone()),
        resource_id: Uuid::parse_str(app.id.trim()).ok(),
        telemetry_service_id: None,
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: None,
    }
}

/// `parseRows`: the read's rows, each with an app.
pub fn parse_frustration_rows(rows: &[Value]) -> Vec<FrustrationRouteRow> {
    rows.iter()
        .filter_map(|raw| {
            let rum_application_id = read_trimmed_string(raw, "rumApplicationId");
            if rum_application_id.is_empty() {
                return None;
            }
            let route = read_trimmed_string(raw, "route");
            let some = |text: String| Some(text).filter(|text| !text.is_empty());
            let signals = |prefix: &str| SignalBreakdown {
                rage_clicks: read_non_negative_int(raw, &format!("{prefix}RageClicks")),
                dead_clicks: read_non_negative_int(raw, &format!("{prefix}DeadClicks")),
                error_clicks: read_non_negative_int(raw, &format!("{prefix}ErrorClicks")),
                refresh_rage: read_non_negative_int(raw, &format!("{prefix}RefreshRage")),
                custom_frustration_signals: read_non_negative_int(
                    raw,
                    &format!("{prefix}CustomFrustration"),
                ),
            };
            Some(FrustrationRouteRow {
                rum_application_id,
                route: if route.is_empty() {
                    "/".to_string()
                } else {
                    route
                },
                recent_sessions: read_non_negative_int(raw, "recentSessions"),
                recent_frustrated_sessions: read_non_negative_int(raw, "recentFrustratedSessions"),
                recent_signals: signals("recent"),
                baseline_sessions: read_non_negative_int(raw, "baselineSessions"),
                baseline_frustrated_sessions: read_non_negative_int(
                    raw,
                    "baselineFrustratedSessions",
                ),
                baseline_signals: signals("baseline"),
                element_or_signal: some(read_trimmed_string(raw, "elementOrSignal")),
                recent_app_version: some(read_trimmed_string(raw, "recentAppVersion")),
                baseline_app_version: some(read_trimmed_string(raw, "baselineAppVersion")),
                sample_session_ids: read_string_array(
                    raw,
                    "sampleSessionIds",
                    RUM_FRUSTRATION_SAMPLE_SESSIONS_LIMIT,
                ),
            })
        })
        .collect()
}

/// `buildQueryStatement`: each page of the apps over both windows, from their sessions, each
/// folded to its last write and filed under every page it went through - its entry page when
/// it recorded none, "/" when it has neither.
pub fn frustration_statement(
    project_id: Uuid,
    rum_application_ids: &[String],
    windows: FrustrationWindows,
) -> Statement {
    let recent = clickhouse_time(windows.recent_start);
    let mut statement = Statement::new();
    let at_recent = |statement: &mut Statement, sql_before: &str, sql_after: &str| {
        statement
            .push_sql(sql_before)
            .push_param(ChParamType::DateTime64, recent.clone())
            .push_sql(sql_after);
    };
    statement.push_sql("SELECT rumApplicationId, route");
    at_recent(
        &mut statement,
        ", toFloat64(countIf(sessionStart >= ",
        ")) AS recentSessions",
    );
    at_recent(
        &mut statement,
        ", toFloat64(countIf(sessionStart >= ",
        " AND sessionFrustrationTotal > 0)) AS recentFrustratedSessions",
    );
    for (column, alias) in [
        ("rageClicks", "RageClicks"),
        ("deadClicks", "DeadClicks"),
        ("errorClicks", "ErrorClicks"),
        ("refreshRage", "RefreshRage"),
        ("customFrustration", "CustomFrustration"),
    ] {
        at_recent(
            &mut statement,
            &format!(", toFloat64(sumIf({column}, sessionStart >= "),
            &format!(")) AS recent{alias}"),
        );
    }
    at_recent(
        &mut statement,
        ", toFloat64(countIf(sessionStart < ",
        ")) AS baselineSessions",
    );
    at_recent(
        &mut statement,
        ", toFloat64(countIf(sessionStart < ",
        " AND sessionFrustrationTotal > 0)) AS baselineFrustratedSessions",
    );
    for (column, alias) in [
        ("rageClicks", "RageClicks"),
        ("deadClicks", "DeadClicks"),
        ("errorClicks", "ErrorClicks"),
        ("refreshRage", "RefreshRage"),
        ("customFrustration", "CustomFrustration"),
    ] {
        at_recent(
            &mut statement,
            &format!(", toFloat64(sumIf({column}, sessionStart < "),
            &format!(")) AS baseline{alias}"),
        );
    }
    at_recent(
        &mut statement,
        ", anyIf(topCustomSignal, sessionStart >= ",
        " AND topCustomSignal != '' AND customFrustration > 0) AS elementOrSignal",
    );
    at_recent(
        &mut statement,
        ", arrayElement(topKIf(1)(sessionAppVersion, sessionStart >= ",
        " AND sessionAppVersion != ''), 1) AS recentAppVersion",
    );
    at_recent(
        &mut statement,
        ", arrayElement(topKIf(1)(sessionAppVersion, sessionStart < ",
        " AND sessionAppVersion != ''), 1) AS baselineAppVersion",
    );
    at_recent(
        &mut statement,
        ", arraySlice(groupArrayIf(sessionId, sessionStart >= ",
        " AND sessionFrustrationTotal > 0), 1, ",
    );
    statement
        .push_param(
            ChParamType::UInt64,
            RUM_FRUSTRATION_SAMPLE_SESSIONS_LIMIT.to_string(),
        )
        .push_sql(") AS sampleSessionIds");
    statement.push_sql(&format!(
        " FROM (SELECT rumApplicationId, sessionId, min(startTime) AS sessionStart, \
         toInt64(argMax(rageClickCount, version)) AS rageClicks, \
         toInt64(argMax(deadClickCount, version)) AS deadClicks, \
         toInt64(argMax(errorClickCount, version)) AS errorClicks, \
         toInt64(argMax(refreshRageCount, version)) AS refreshRage, \
         toInt64(argMax(customSignalFrustrationCount, version)) AS customFrustration, \
         toInt64(argMax(rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount, version)) AS sessionFrustrationTotal, \
         arrayElement(argMax(customSignalNames, version), 1) AS topCustomSignal, \
         argMax({PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL}, version) AS sessionAppVersion, \
         argMax(entryUrl, version) AS aggEntryUrl, \
         argMax(routes, version) AS aggRoutes, \
         arrayDistinct(arrayFilter(normalizedRoute -> normalizedRoute != '', if(notEmpty(aggRoutes), arrayMap(rawRoute -> {}, aggRoutes), if(aggEntryUrl != '', [{}], ['/'])))) AS normalizedRoutes \
         FROM RumSessionV1 WHERE projectId = ",
        product_analytics_page_of_url_sql("rawRoute"),
        product_analytics_page_of_url_sql("aggEntryUrl"),
    ));
    statement
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND rumApplicationId IN ")
        .push_text_array_param(rum_application_ids, ParamOptions::plain())
        .push_sql(" AND startTime >= ")
        .push_param(
            ChParamType::DateTime64,
            clickhouse_time(windows.baseline_start),
        )
        .push_sql(" AND startTime <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(windows.now))
        .push_sql(
            " AND retentionDate >= today() GROUP BY rumApplicationId, sessionId) \
             ARRAY JOIN if(notEmpty(normalizedRoutes), normalizedRoutes, ['/']) AS route \
             GROUP BY rumApplicationId, route HAVING recentSessions >= ",
        )
        .push_param(
            ChParamType::UInt64,
            RUM_FRUSTRATION_MIN_RECENT_SESSIONS.to_string(),
        )
        .push_sql(" AND (recentRageClicks + recentDeadClicks + recentErrorClicks + recentRefreshRage + recentCustomFrustration) >= ")
        .push_param(
            ChParamType::UInt64,
            RUM_FRUSTRATION_MIN_RECENT_EVENTS.to_string(),
        )
        .push_sql(" ORDER BY (recentRageClicks + recentDeadClicks + recentErrorClicks + recentRefreshRage + recentCustomFrustration) DESC, recentSessions DESC LIMIT ")
        .push_param(
            ChParamType::UInt64,
            RUM_FRUSTRATION_QUERY_ROW_LIMIT.to_string(),
        );
    statement
}

/// What a scan found, before the release is matched.
#[derive(Debug, Clone)]
struct Qualifying {
    app: ActiveRumApplication,
    row: FrustrationRouteRow,
    decision: FrustrationSpikeDecision,
}

/// The spikes worth filing: the High ones first, then the biggest jump, the most events, and
/// by app and page; one per page, at most [`RUM_FRUSTRATION_MAX_INSIGHTS`].
fn rank_spikes(mut qualifying: Vec<Qualifying>) -> Vec<Qualifying> {
    qualifying.sort_by(|a, b| {
        let high = |item: &Qualifying| u8::from(item.decision.severity == SEVERITY_HIGH);
        high(b)
            .cmp(&high(a))
            .then_with(|| {
                b.decision
                    .spike_multiplier
                    .total_cmp(&a.decision.spike_multiplier)
            })
            .then_with(|| {
                b.decision
                    .recent_event_count
                    .cmp(&a.decision.recent_event_count)
            })
            .then_with(|| {
                format!("{}:{}", a.app.id, a.row.route)
                    .cmp(&format!("{}:{}", b.app.id, b.row.route))
            })
    });
    let mut seen: HashSet<String> = HashSet::new();
    let mut deduped = Vec::new();
    for item in qualifying {
        if !seen.insert(rum_frustration_fingerprint(&item.app.id, &item.row.route)) {
            continue;
        }
        deduped.push(item);
        if deduped.len() >= RUM_FRUSTRATION_MAX_INSIGHTS {
            break;
        }
    }
    deduped
}

/// Reads the pages of the apps, or nothing when they cannot be read.
async fn read_frustration_rows(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    apps: &[ActiveRumApplication],
    windows: FrustrationWindows,
) -> Vec<FrustrationRouteRow> {
    let ids: Vec<String> = apps.iter().map(|app| app.object_id.to_string()).collect();
    let statement = frustration_statement(project_id, &ids, windows);
    match clickhouse
        .query_statement_json_values(&statement, &interactive_read_settings())
        .await
    {
        Ok(rows) => parse_frustration_rows(&rows),
        Err(error) => {
            tracing::debug!(%project_id, %error, "RumFrustrationSpikeDetector: could not read the RUM sessions (missing table or unavailable)");
            Vec::new()
        }
    }
}

/// Node's `RumFrustrationSpikeDetector`. Reads the project's RUM applications in Postgres and
/// their sessions and changes in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct RumFrustrationSpikeDetector;

#[async_trait]
impl InsightDetector for RumFrustrationSpikeDetector {
    fn insight_type(&self) -> &'static str {
        RUM_FRUSTRATION_SPIKE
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
        let windows = FrustrationWindows::at(ctx.now);
        let rows = read_frustration_rows(clickhouse, ctx.project_id, &apps, windows).await;

        let qualifying: Vec<Qualifying> = rows
            .into_iter()
            .filter_map(|row| {
                let app = by_id.get(&row.rum_application_id.to_lowercase())?;
                let decision = evaluate_route_spike(&row, ctx.sensitivity_multiplier);
                decision.is_spike.then(|| Qualifying {
                    app: (*app).clone(),
                    row,
                    decision,
                })
            })
            .collect();
        if qualifying.is_empty() {
            return Ok(Vec::new());
        }
        let spikes = rank_spikes(qualifying);

        // Only once there is a spike: the release it came with.
        let changes = load_recent_change_events(
            clickhouse,
            ctx.project_id,
            ctx.now - ChronoDuration::hours(RUM_FRUSTRATION_RELEASE_LOOKBACK_HOURS),
            ctx.now,
        )
        .await;
        Ok(spikes
            .iter()
            .map(|item| {
                let release = match_release_correlation(
                    &item.app.id,
                    &item.app.name,
                    &item.app.app_identifier,
                    item.row.recent_app_version.as_deref(),
                    item.row.baseline_app_version.as_deref(),
                    &changes,
                );
                rum_frustration_candidate(
                    &item.app,
                    &item.row,
                    &item.decision,
                    windows,
                    release.as_ref(),
                )
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "6b2a1c8e-0000-4000-8000-00000000a11a";

    fn app() -> ActiveRumApplication {
        ActiveRumApplication {
            id: APP.to_string(),
            object_id: Uuid::parse_str(APP).unwrap_or_default(),
            name: "Storefront".to_string(),
            app_identifier: "storefront".to_string(),
        }
    }

    fn row(recent: SignalBreakdown, baseline: SignalBreakdown) -> FrustrationRouteRow {
        FrustrationRouteRow {
            rum_application_id: APP.to_string(),
            route: "/checkout".to_string(),
            recent_sessions: 40,
            recent_frustrated_sessions: 4,
            recent_signals: recent,
            baseline_sessions: 400,
            baseline_frustrated_sessions: 4,
            baseline_signals: baseline,
            ..FrustrationRouteRow::default()
        }
    }

    /// A page whose rates are exact in binary: 32 sessions now, 256 before.
    fn binary_row(recent: SignalBreakdown, baseline: SignalBreakdown) -> FrustrationRouteRow {
        FrustrationRouteRow {
            recent_sessions: 32,
            recent_frustrated_sessions: 4,
            baseline_sessions: 256,
            ..row(recent, baseline)
        }
    }

    fn rage(count: u64) -> SignalBreakdown {
        SignalBreakdown {
            rage_clicks: count,
            ..SignalBreakdown::default()
        }
    }

    #[test]
    fn a_signal_three_times_its_baseline_rate_is_a_spike() {
        // 12 rage clicks over 40 sessions against 4 over 400: 0.3 against 0.01 a session.
        let decision = evaluate_route_spike(&row(rage(12), rage(4)), 1.0);
        assert!(decision.is_spike);
        assert_eq!(decision.dominant_signal, DominantSignal::RageClick);
        assert!((decision.spike_multiplier - 30.0).abs() < 1e-9);
        assert_eq!(decision.severity, "High");
        assert_eq!(decision.recent_event_count, 12);
        assert_eq!(decision.recent_total_events, 12);
        // A signal is named over the total on the same multiplier.
        assert_ne!(decision.dominant_signal, DominantSignal::Total);

        // 8 dead clicks over 32 sessions against 16 over 256: 0.25 against 0.0625, four times.
        let dead = SignalBreakdown {
            dead_clicks: 8,
            ..SignalBreakdown::default()
        };
        let before = SignalBreakdown {
            dead_clicks: 16,
            ..SignalBreakdown::default()
        };
        let decision = evaluate_route_spike(&binary_row(dead, before), 1.0);
        assert!(decision.is_spike, "{decision:?}");
        assert_eq!(decision.dominant_signal, DominantSignal::DeadClick);
        assert_eq!(decision.spike_multiplier, 4.0);
        assert_eq!(decision.severity, "Medium");
        // Tuned down, it takes more.
        assert!(!evaluate_route_spike(&binary_row(dead, before), 1.5).is_spike);
    }

    #[test]
    fn quiet_pages_and_steady_rates_are_no_spike() {
        let mut few_sessions = row(rage(12), rage(4));
        few_sessions.recent_sessions = 19;
        assert!(!evaluate_route_spike(&few_sessions, 1.0).is_spike);
        let mut little_baseline = row(rage(12), rage(4));
        little_baseline.baseline_sessions = 19;
        assert!(!evaluate_route_spike(&little_baseline, 1.0).is_spike);
        assert!(!evaluate_route_spike(&row(rage(4), rage(0)), 1.0).is_spike);
        // The same rate as before: no spike, its multiplier said.
        let steady = evaluate_route_spike(&row(rage(12), rage(120)), 1.0);
        assert!(!steady.is_spike);
        assert!((steady.spike_multiplier - 1.0).abs() < 1e-9);
        // Spread over signals each under the floor: the total spikes.
        let spread = SignalBreakdown {
            rage_clicks: 3,
            dead_clicks: 3,
            ..SignalBreakdown::default()
        };
        let decision = evaluate_route_spike(&row(spread, SignalBreakdown::default()), 1.0);
        assert!(decision.is_spike);
        assert_eq!(decision.dominant_signal, DominantSignal::Total);
    }

    #[test]
    fn error_clicks_on_a_page_where_one_in_seven_sessions_is_frustrated_are_high() {
        let errors = SignalBreakdown {
            error_clicks: 8,
            ..SignalBreakdown::default()
        };
        let before = SignalBreakdown {
            error_clicks: 16,
            ..SignalBreakdown::default()
        };
        // Five frustrated sessions in 32 is over 15%; four is not.
        let mut page = binary_row(errors, before);
        page.recent_frustrated_sessions = 5;
        let decision = evaluate_route_spike(&page, 1.0);
        assert_eq!(decision.dominant_signal, DominantSignal::ErrorClick);
        assert_eq!(decision.severity, "High");
        page.recent_frustrated_sessions = 4;
        assert_eq!(evaluate_route_spike(&page, 1.0).severity, "Medium");
        // Any signal on a page where a quarter of the sessions are frustrated is High.
        let mut page = binary_row(rage(8), rage(16));
        page.recent_frustrated_sessions = 8;
        assert_eq!(evaluate_route_spike(&page, 1.0).severity, "High");
        page.recent_frustrated_sessions = 7;
        assert_eq!(evaluate_route_spike(&page, 1.0).severity, "Medium");
    }

    #[test]
    fn a_spike_is_one_insight_of_its_app_and_page() {
        assert_eq!(
            rum_frustration_fingerprint(APP, "/orders/123"),
            rum_frustration_fingerprint(&APP.to_uppercase(), "/Orders/456/")
        );
        let mut page = row(rage(12), rage(4));
        page.element_or_signal = Some("checkout-button".to_string());
        page.sample_session_ids = vec!["s-1".to_string(), "s-2".to_string()];
        page.recent_app_version = Some("2.0".to_string());
        let decision = evaluate_route_spike(&page, 1.0);
        let now = DateTime::from_timestamp(1_795_000_000, 0).unwrap_or_default();
        let release = ReleaseCorrelation {
            app_version: Some("2.0".to_string()),
            previous_app_version: Some("1.9".to_string()),
            ..ReleaseCorrelation::default()
        };
        let candidate = rum_frustration_candidate(
            &app(),
            &page,
            &decision,
            FrustrationWindows::at(now),
            Some(&release),
        );
        assert_eq!(candidate.insight_type, "RumFrustrationSpike");
        assert_eq!(
            candidate.fingerprint,
            format!("rum-frustration:{APP}:/checkout")
        );
        assert_eq!(candidate.resource_id, Uuid::parse_str(APP).ok());
        assert_eq!(
            candidate.title,
            "RUM frustration spike: rage clicks 30.0x on /checkout (checkout-button) in Storefront"
        );
        assert_eq!(candidate.severity, "High");
        assert_eq!(candidate.service_name.as_deref(), Some("Storefront"));
        assert_eq!(
            candidate.detail_markdown,
            "**User frustration spike on `/checkout` in `Storefront`**\n\n\
             - Dominant signal: **rage clicks** jumped **30.0x** vs prior 24h baseline\n\
             - Recent (60m): 12 rage clicks across 40 sessions (0.30/session; 4 frustrated sessions, 10.0%)\n\
             - Baseline (prior 24h): 4 rage clicks across 400 sessions (0.01/session)\n\
             - Triggered element/custom signal: `checkout-button`\n\
             - Correlated release: version `1.9` -> `2.0`\n\n\
             | Signal | Last 1h | Prior 24h |\n| --- | --- | --- |\n\
             | Rage clicks | 12 | 4 |\n| Dead clicks | 0 | 0 |\n| Error clicks | 0 | 0 |\n\
             | Refresh rage | 0 | 0 |\n| Custom frustration signals | 0 | 0 |\n| Sessions | 40 | 400 |\n\n\
             Sample frustrated replay sessions: `s-1`, `s-2`"
        );
        let evidence = &candidate.evidence["rumFrustration"];
        assert_eq!(evidence["rumApplicationId"], APP);
        assert_eq!(evidence["dominantSignal"], "rageClick");
        assert_eq!(evidence["spikeMultiplier"], 30);
        assert_eq!(evidence["recentFrustrationRatePerSession"], 0.3);
        assert_eq!(evidence["baselineFrustrationRatePerSession"], 0.01);
        assert_eq!(evidence["recentSignals"]["rageClicks"], 12);
        assert_eq!(evidence["windowEndTime"], "2026-11-18T11:06:40.000Z");
        assert_eq!(evidence["baselineEndTime"], "2026-11-18T10:06:40.000Z");
        assert_eq!(evidence["baselineStartTime"], "2026-11-17T10:06:40.000Z");
        assert_eq!(evidence["sampleSessionIds"], json!(["s-1", "s-2"]));
        assert_eq!(
            evidence["releaseCorrelation"],
            json!({"appVersion": "2.0", "previousAppVersion": "1.9"})
        );
    }

    #[test]
    fn the_worst_spikes_are_filed_once_a_page_and_five_at_most() {
        let spike = |route: &str, recent: u64, multiplier: f64, severity: &'static str| {
            let mut page = row(rage(recent), rage(4));
            page.route = route.to_string();
            Qualifying {
                app: app(),
                row: page,
                decision: FrustrationSpikeDecision {
                    is_spike: true,
                    dominant_signal: DominantSignal::RageClick,
                    spike_multiplier: multiplier,
                    severity,
                    recent_event_count: recent,
                    baseline_event_count: 4,
                    recent_total_events: recent,
                    baseline_total_events: 4,
                    recent_rate_per_session: 0.0,
                    baseline_rate_per_session: 0.0,
                    recent_frustrated_session_rate: 0.0,
                },
            }
        };
        let ranked = rank_spikes(vec![
            spike("/a", 10, 4.0, "Medium"),
            spike("/b", 10, 3.5, "High"),
            spike("/orders/1", 10, 9.0, "Medium"),
            spike("/orders/2", 12, 8.0, "Medium"),
            spike("/c", 10, 4.0, "Medium"),
            spike("/d", 11, 4.0, "Medium"),
            spike("/e", 10, 3.1, "Medium"),
        ]);
        let routes: Vec<&str> = ranked.iter().map(|item| item.row.route.as_str()).collect();
        assert_eq!(routes, ["/b", "/orders/1", "/d", "/a", "/c"]);
    }

    #[test]
    fn the_rows_of_the_read_are_parsed_as_node_parses_them() {
        let rows = parse_frustration_rows(&[
            json!({
                "rumApplicationId": APP,
                "route": "",
                "recentSessions": 40.0,
                "recentFrustratedSessions": 4.0,
                "recentRageClicks": 12.0,
                "recentDeadClicks": 1.0,
                "recentErrorClicks": 0.0,
                "recentRefreshRage": 0.0,
                "recentCustomFrustration": 2.0,
                "baselineSessions": 400.0,
                "baselineFrustratedSessions": 4.0,
                "baselineRageClicks": 4.0,
                "baselineDeadClicks": 0.0,
                "baselineErrorClicks": 0.0,
                "baselineRefreshRage": 0.0,
                "baselineCustomFrustration": 0.0,
                "elementOrSignal": "",
                "recentAppVersion": "2.0",
                "baselineAppVersion": "",
                "sampleSessionIds": ["s-1", "s-1", "s-2"],
            }),
            json!({ "rumApplicationId": "", "route": "/x" }),
        ]);
        assert_eq!(rows.len(), 1);
        let page = &rows[0];
        assert_eq!(page.route, "/");
        assert_eq!(page.recent_signals.total(), 15);
        assert_eq!(page.element_or_signal, None);
        assert_eq!(page.recent_app_version.as_deref(), Some("2.0"));
        assert_eq!(page.baseline_app_version, None);
        assert_eq!(page.sample_session_ids, ["s-1", "s-2"]);
    }

    #[test]
    fn the_read_is_of_the_project_and_its_apps_only() {
        let now = DateTime::from_timestamp(1_795_000_000, 0).unwrap_or_default();
        let statement = frustration_statement(
            Uuid::from_u128(7),
            &[APP.to_string()],
            FrustrationWindows::at(now),
        );
        let sql = &statement.sql;
        assert!(
            sql.contains("FROM RumSessionV1 WHERE projectId = {p"),
            "{sql}"
        );
        assert!(sql.contains(" AND rumApplicationId IN {p"), "{sql}");
        assert!(
            sql.contains(
                "ARRAY JOIN if(notEmpty(normalizedRoutes), normalizedRoutes, ['/']) AS route"
            ),
            "{sql}"
        );
        // Every value is bound, none written into the SQL.
        assert!(!sql.contains(APP), "{sql}");
        assert!(statement.params.values().any(|value| value.contains(APP)));
    }
}
