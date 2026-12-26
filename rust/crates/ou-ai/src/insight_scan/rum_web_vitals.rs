//! AI Insights' Core Web Vitals regression (Node's `RumWebVitalsRegressionDetector`): a web app,
//! or one of its routes, whose 75th percentile of Largest Contentful Paint, Interaction to Next
//! Paint or Cumulative Layout Shift over the last hour crossed into Poor, or got clearly worse
//! than over the 24 hours before.
//!
//! One read of the apps' web vital metrics (`MetricItemV3`) gives each app, vital and route -
//! the route pattern the page reported (`app.route`, `url.template`), the whole app without one -
//! its p75 and samples in both windows. An SDK that reports a vital under two names counts once.
//! A regression is matched with the release it came with, when there is one. Deterministic: no
//! LLM.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{
    measured_rows, ChParamType, ClickHouseClient, MeasuredFigure, MeasuredPoints, MeasuredSteps,
    ParamOptions, Statement,
};
use ou_telemetry::inventory::js::js_number_to_string;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::rum_ux::{
    code_span, format_release_correlation_bullet, interactive_read_settings, js_number,
    load_active_rum_applications, load_recent_change_events, match_release_correlation,
    normalize_rum_route_for_fingerprint, normalize_sensitivity_multiplier, read_non_negative_int,
    read_optional_finite_number, read_trimmed_string, round_to, ActiveRumApplication,
    ReleaseCorrelation,
};
use super::{
    clickhouse_time, to_fixed, DetectorContext, InsightCandidate, InsightDetector,
    RUM_WEB_VITALS_REGRESSION, SEVERITY_HIGH, SEVERITY_MEDIUM,
};

/// The window a regression is looked for in (`RUM_WEB_VITALS_RECENT_WINDOW_HOURS`).
pub const RUM_WEB_VITALS_RECENT_WINDOW_HOURS: i64 = 1;
/// The baseline: the 24 hours before it (`RUM_WEB_VITALS_BASELINE_WINDOW_HOURS`).
pub const RUM_WEB_VITALS_BASELINE_WINDOW_HOURS: i64 = 24;
/// The fewest samples in the window: a p75 of fewer is noise
/// (`RUM_WEB_VITALS_MIN_RECENT_SAMPLES`).
pub const RUM_WEB_VITALS_MIN_RECENT_SAMPLES: u64 = 20;
/// The fewest samples in the baseline (`RUM_WEB_VITALS_MIN_BASELINE_SAMPLES`).
pub const RUM_WEB_VITALS_MIN_BASELINE_SAMPLES: u64 = 50;
/// How far back a release is looked for (`RUM_WEB_VITALS_RELEASE_LOOKBACK_HOURS`).
pub const RUM_WEB_VITALS_RELEASE_LOOKBACK_HOURS: i64 = 6;
/// The most rows read (`RUM_WEB_VITALS_QUERY_ROW_LIMIT`).
pub const RUM_WEB_VITALS_QUERY_ROW_LIMIT: u64 = 200;
/// The most regressions filed a scan (`RUM_WEB_VITALS_MAX_INSIGHTS`).
pub const RUM_WEB_VITALS_MAX_INSIGHTS: usize = 5;

/// The attributes a vital's route is read from, in order (`WebVitalRouteAttributeKeys`).
const PRIMARY_ROUTE_ATTRIBUTE: &str = "app.route";
const FALLBACK_ROUTE_ATTRIBUTE: &str = "url.template";

/// One of the three Core Web Vitals (`CoreWebVitalKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoreWebVital {
    Lcp,
    Inp,
    Cls,
}

/// How a vital is judged (`CoreWebVitalRegressionRule`, with `WebVitalDefinitions`' label,
/// thresholds and names).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoreWebVitalRule {
    pub key: CoreWebVital,
    pub label: &'static str,
    /// `ms`, or `score` for a layout shift.
    pub is_score: bool,
    /// At or above it: Needs Improvement.
    pub warn_threshold: f64,
    /// Above it: Poor.
    pub poor_threshold: f64,
    /// The least relative rise that is a regression (0.25 is +25%); 0 for an absolute rule.
    pub min_relative_increase: f64,
    /// The least rise that is a regression, in ms or score.
    pub min_absolute_increase: f64,
    /// The least rise that crosses into Poor, against jitter at the boundary.
    pub poor_crossing_min_delta: f64,
    /// A rise this big, relative or absolute, is High even outside Poor.
    pub high_relative_increase: f64,
    pub high_absolute_increase: f64,
    /// The metric names it is reported under, the preferred first.
    pub aliases: &'static [&'static str],
}

/// The three vitals, in the order they are matched (`CORE_WEB_VITAL_KEYS`).
pub const CORE_WEB_VITALS: [CoreWebVital; 3] =
    [CoreWebVital::Lcp, CoreWebVital::Inp, CoreWebVital::Cls];

const LCP_RULE: CoreWebVitalRule = CoreWebVitalRule {
    key: CoreWebVital::Lcp,
    label: "Largest Contentful Paint",
    is_score: false,
    warn_threshold: 2500.0,
    poor_threshold: 4000.0,
    min_relative_increase: 0.25,
    min_absolute_increase: 500.0,
    poor_crossing_min_delta: 50.0,
    high_relative_increase: 0.5,
    high_absolute_increase: 1500.0,
    aliases: &[
        "web_vital.lcp",
        "browser.largest_contentful_paint",
        "largest_contentful_paint",
        "web.vitals.lcp",
    ],
};

const INP_RULE: CoreWebVitalRule = CoreWebVitalRule {
    key: CoreWebVital::Inp,
    label: "Interaction to Next Paint",
    is_score: false,
    warn_threshold: 200.0,
    poor_threshold: 500.0,
    min_relative_increase: 0.25,
    min_absolute_increase: 100.0,
    poor_crossing_min_delta: 10.0,
    high_relative_increase: 0.5,
    high_absolute_increase: 250.0,
    aliases: &[
        "web_vital.inp",
        "browser.interaction_to_next_paint",
        "interaction_to_next_paint",
        "web.vitals.inp",
    ],
};

const CLS_RULE: CoreWebVitalRule = CoreWebVitalRule {
    key: CoreWebVital::Cls,
    label: "Cumulative Layout Shift",
    is_score: true,
    warn_threshold: 0.1,
    poor_threshold: 0.25,
    min_relative_increase: 0.0,
    min_absolute_increase: 0.1,
    poor_crossing_min_delta: 0.01,
    high_relative_increase: 0.0,
    high_absolute_increase: 0.2,
    aliases: &[
        "web_vital.cls",
        "browser.cumulative_layout_shift",
        "cumulative_layout_shift",
        "web.vitals.cls",
    ],
};

impl CoreWebVital {
    /// Its rule (`CORE_WEB_VITAL_RULES`).
    pub fn rule(self) -> &'static CoreWebVitalRule {
        match self {
            Self::Lcp => &LCP_RULE,
            Self::Inp => &INP_RULE,
            Self::Cls => &CLS_RULE,
        }
    }

    /// `lcp`, `inp` or `cls`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Lcp => "lcp",
            Self::Inp => "inp",
            Self::Cls => "cls",
        }
    }

    /// `LCP`, `INP` or `CLS`.
    pub fn upper(self) -> &'static str {
        match self {
            Self::Lcp => "LCP",
            Self::Inp => "INP",
            Self::Cls => "CLS",
        }
    }
}

/// Every name a Core Web Vital is read under (`ALL_CORE_WEB_VITAL_METRIC_NAMES`).
pub fn all_core_web_vital_metric_names() -> Vec<String> {
    CORE_WEB_VITALS
        .iter()
        .flat_map(|vital| vital.rule().aliases.iter().map(ToString::to_string))
        .collect()
}

/// `resolveVitalKey`: the vital a metric is, and how preferred its name is (0 best).
pub fn resolve_vital_key(metric_name: &str) -> Option<(CoreWebVital, usize)> {
    let trimmed = metric_name.trim_matches(crate::llm::is_js_white_space);
    if trimmed.is_empty() {
        return None;
    }
    CORE_WEB_VITALS.iter().find_map(|vital| {
        vital
            .rule()
            .aliases
            .iter()
            .position(|alias| *alias == trimmed)
            .map(|priority| (*vital, priority))
    })
}

/// A vital's rating (`WebVitalRating`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebVitalRating {
    Good,
    NeedsImprovement,
    Poor,
}

impl WebVitalRating {
    /// Its words.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Good => "Good",
            Self::NeedsImprovement => "Needs Improvement",
            Self::Poor => "Poor",
        }
    }
}

/// `rateVital`: Poor above the poor threshold, Needs Improvement from the warning one.
pub fn rate_vital(vital: CoreWebVital, value: f64) -> WebVitalRating {
    let rule = vital.rule();
    if value > rule.poor_threshold {
        WebVitalRating::Poor
    } else if value >= rule.warn_threshold {
        WebVitalRating::NeedsImprovement
    } else {
        WebVitalRating::Good
    }
}

/// JavaScript's `Math.round`: half up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `formatVitalValue`: a score to three places, a time in whole milliseconds, held to its unit by
/// a no-break space.
pub fn format_vital_value(vital: CoreWebVital, value: f64) -> String {
    if vital.rule().is_score {
        to_fixed(value, 3)
    } else {
        format!("{}\u{a0}ms", js_number_to_string(js_round(value)))
    }
}

/// One app, vital and route over both windows (`RumWebVitalWindowRow`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebVitalWindowRow {
    pub rum_application_id: String,
    pub metric_name: String,
    pub route: Option<String>,
    pub route_attribute: Option<String>,
    pub recent_p75: f64,
    pub recent_sample_count: u64,
    pub baseline_p75: f64,
    pub baseline_sample_count: u64,
    pub recent_app_version: Option<String>,
    pub baseline_app_version: Option<String>,
}

/// Whether a vital regressed (`RumWebVitalRegressionDecision`).
#[derive(Debug, Clone, PartialEq)]
pub struct WebVitalRegressionDecision {
    pub is_regression: bool,
    pub vital: CoreWebVital,
    pub severity: &'static str,
    pub crossed_into_poor: bool,
    pub significant_regression: bool,
    pub absolute_delta: f64,
    pub relative_change_percent: f64,
    pub recent_rating: WebVitalRating,
    pub baseline_rating: WebVitalRating,
    pub reasons: Vec<String>,
}

/// `deduplicateAliases`: one row per app, vital and route - the preferred name's, the busier
/// on the same name - so an SDK that reports a vital twice is one finding.
pub fn deduplicate_aliases(rows: Vec<WebVitalWindowRow>) -> Vec<WebVitalWindowRow> {
    let mut order: Vec<String> = Vec::new();
    let mut best: HashMap<String, (WebVitalWindowRow, usize)> = HashMap::new();
    for row in rows {
        let Some((vital, priority)) = resolve_vital_key(&row.metric_name) else {
            continue;
        };
        let route_key = row
            .route
            .as_deref()
            .map_or_else(|| "app".to_string(), normalize_rum_route_for_fingerprint);
        let cell = format!(
            "{}\u{0}{}\u{0}{route_key}",
            row.rum_application_id.to_lowercase(),
            vital.key()
        );
        let replace = match best.get(&cell) {
            None => {
                order.push(cell.clone());
                true
            }
            Some((existing, existing_priority)) => {
                priority < *existing_priority
                    || (priority == *existing_priority
                        && row.recent_sample_count > existing.recent_sample_count)
            }
        };
        if replace {
            best.insert(cell, (row, priority));
        }
    }
    order
        .into_iter()
        .filter_map(|cell| best.remove(&cell).map(|(row, _)| row))
        .collect()
}

/// `evaluateRegression`: whether the vital crossed into Poor or rose clearly against its
/// baseline, once both windows have the samples to say so; none for a metric that is no Core
/// Web Vital or a p75 that is no number.
pub fn evaluate_web_vital_regression(
    row: &WebVitalWindowRow,
    sensitivity_multiplier: f64,
) -> Option<WebVitalRegressionDecision> {
    let (vital, _) = resolve_vital_key(&row.metric_name)?;
    let rule = vital.rule();
    let sensitivity = normalize_sensitivity_multiplier(sensitivity_multiplier);
    if !row.recent_p75.is_finite()
        || !row.baseline_p75.is_finite()
        || row.recent_p75 < 0.0
        || row.baseline_p75 < 0.0
    {
        return None;
    }
    let recent_rating = rate_vital(vital, row.recent_p75);
    let baseline_rating = rate_vital(vital, row.baseline_p75);
    let absolute_delta = row.recent_p75 - row.baseline_p75;
    let relative_change = if row.baseline_p75 > 0.0 {
        absolute_delta / row.baseline_p75
    } else {
        0.0
    };
    let relative_change_percent = relative_change * 100.0;

    if row.recent_sample_count < RUM_WEB_VITALS_MIN_RECENT_SAMPLES
        || row.baseline_sample_count < RUM_WEB_VITALS_MIN_BASELINE_SAMPLES
        || absolute_delta <= 0.0
    {
        return Some(WebVitalRegressionDecision {
            is_regression: false,
            vital,
            severity: SEVERITY_MEDIUM,
            crossed_into_poor: false,
            significant_regression: false,
            absolute_delta,
            relative_change_percent,
            recent_rating,
            baseline_rating,
            reasons: Vec::new(),
        });
    }

    let crossed_into_poor = row.baseline_p75 <= rule.poor_threshold
        && row.recent_p75 > rule.poor_threshold
        && absolute_delta >= rule.poor_crossing_min_delta * sensitivity;
    let min_absolute_jump = rule.min_absolute_increase * sensitivity;
    let min_relative_jump = rule.min_relative_increase * sensitivity;
    let significant_regression = if rule.min_relative_increase == 0.0 {
        // A layout shift: a rise of the score, which a zero baseline does not break.
        absolute_delta >= min_absolute_jump
    } else if row.baseline_p75 > 0.0 {
        relative_change >= min_relative_jump && absolute_delta >= min_absolute_jump
    } else {
        absolute_delta >= min_absolute_jump && row.recent_p75 >= rule.warn_threshold
    };

    let mut reasons = Vec::new();
    let upper = vital.upper();
    if crossed_into_poor {
        reasons.push(format!(
            "p75 {upper} crossed into Poor ({} -> {}, Poor threshold > {})",
            format_vital_value(vital, row.baseline_p75),
            format_vital_value(vital, row.recent_p75),
            format_vital_value(vital, rule.poor_threshold)
        ));
    }
    if significant_regression {
        let delta = if rule.is_score {
            format!("+{}", to_fixed(absolute_delta, 3))
        } else {
            format!("+{}\u{a0}ms", js_number_to_string(js_round(absolute_delta)))
        };
        let percent = if row.baseline_p75 > 0.0 {
            format!(
                " (+{}%)",
                js_number_to_string(js_round(relative_change_percent))
            )
        } else {
            String::new()
        };
        reasons.push(format!(
            "p75 {upper} regressed by {delta}{percent} vs prior {RUM_WEB_VITALS_BASELINE_WINDOW_HOURS}h baseline"
        ));
    }

    let is_high = row.recent_p75 > rule.poor_threshold
        || absolute_delta >= rule.high_absolute_increase
        || (rule.high_relative_increase > 0.0
            && row.baseline_p75 > 0.0
            && relative_change >= rule.high_relative_increase);
    Some(WebVitalRegressionDecision {
        is_regression: crossed_into_poor || significant_regression,
        vital,
        severity: if is_high {
            SEVERITY_HIGH
        } else {
            SEVERITY_MEDIUM
        },
        crossed_into_poor,
        significant_regression,
        absolute_delta,
        relative_change_percent,
        recent_rating,
        baseline_rating,
        reasons,
    })
}

/// `buildFingerprint`: one finding per app, vital and route (the whole app without one).
pub fn rum_web_vitals_fingerprint(
    rum_application_id: &str,
    vital: CoreWebVital,
    route: Option<&str>,
) -> String {
    let scope = route
        .filter(|route| !route.is_empty())
        .map_or_else(|| "app".to_string(), normalize_rum_route_for_fingerprint);
    format!(
        "rum-web-vitals:{}:{}:{scope}",
        rum_application_id
            .trim_matches(crate::llm::is_js_white_space)
            .to_lowercase(),
        vital.key()
    )
}

/// The windows a scan compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebVitalWindows {
    pub recent_start: DateTime<Utc>,
    pub baseline_start: DateTime<Utc>,
    pub now: DateTime<Utc>,
}

impl WebVitalWindows {
    /// The last hour, and the 24 hours before it.
    pub fn at(now: DateTime<Utc>) -> Self {
        let recent_start = now - ChronoDuration::hours(RUM_WEB_VITALS_RECENT_WINDOW_HOURS);
        Self {
            recent_start,
            baseline_start: recent_start
                - ChronoDuration::hours(RUM_WEB_VITALS_BASELINE_WINDOW_HOURS),
            now,
        }
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `buildCandidate`: the insight a regression becomes.
pub fn rum_web_vitals_candidate(
    app: &ActiveRumApplication,
    row: &WebVitalWindowRow,
    decision: &WebVitalRegressionDecision,
    windows: WebVitalWindows,
    release: Option<&ReleaseCorrelation>,
) -> InsightCandidate {
    let vital = decision.vital;
    let rule = vital.rule();
    let upper = vital.upper();
    let recent = format_vital_value(vital, row.recent_p75);
    let baseline = format_vital_value(vital, row.baseline_p75);
    let route = row.route.as_deref().filter(|route| !route.is_empty());

    let mut lines = vec![
        format!(
            "**Web Vitals p75 regression ({upper}) in {}{}**",
            code_span(&app.name),
            route
                .map(|route| format!(" on {}", code_span(route)))
                .unwrap_or_default()
        ),
        String::new(),
    ];
    lines.extend(decision.reasons.iter().map(|reason| format!("- {reason}")));
    lines.push(format!("- Metric: {}", code_span(&row.metric_name)));
    if let Some(route) = route {
        lines.push(format!(
            "- Route: {}{}",
            code_span(route),
            row.route_attribute
                .as_deref()
                .filter(|attribute| !attribute.is_empty())
                .map(|attribute| format!(" ({attribute})"))
                .unwrap_or_default()
        ));
    }
    if let Some(bullet) = format_release_correlation_bullet(release) {
        lines.push(bullet);
    }
    lines.extend([
        String::new(),
        "| Window | p75 | Rating | Samples |".to_string(),
        "| --- | --- | --- | --- |".to_string(),
        format!(
            "| Last {RUM_WEB_VITALS_RECENT_WINDOW_HOURS}h | {recent} | {} | {} |",
            decision.recent_rating.as_str(),
            row.recent_sample_count
        ),
        format!(
            "| Prior {RUM_WEB_VITALS_BASELINE_WINDOW_HOURS}h | {baseline} | {} | {} |",
            decision.baseline_rating.as_str(),
            row.baseline_sample_count
        ),
    ]);

    let decimals = if rule.is_score { 4 } else { 2 };
    let mut evidence = Map::new();
    let mut put = |key: &str, value: Value| {
        evidence.insert(key.to_string(), value);
    };
    put("rumApplicationId", Value::String(app.id.clone()));
    put("rumApplicationName", Value::String(app.name.clone()));
    put("vitalKey", Value::String(vital.key().to_string()));
    put("vitalLabel", Value::String(rule.label.to_string()));
    put("metricName", Value::String(row.metric_name.clone()));
    put(
        "unit",
        Value::String(if rule.is_score { "score" } else { "ms" }.to_string()),
    );
    if let Some(route) = route {
        put("route", Value::String(route.to_string()));
    }
    if let Some(attribute) = row
        .route_attribute
        .as_deref()
        .filter(|attribute| !attribute.is_empty())
    {
        put("routeAttribute", Value::String(attribute.to_string()));
    }
    put("windowStartTime", Value::String(iso(windows.recent_start)));
    put("windowEndTime", Value::String(iso(windows.now)));
    put(
        "baselineStartTime",
        Value::String(iso(windows.baseline_start)),
    );
    put("baselineEndTime", Value::String(iso(windows.recent_start)));
    put("recentP75", js_number(round_to(row.recent_p75, decimals)));
    put(
        "baselineP75",
        js_number(round_to(row.baseline_p75, decimals)),
    );
    put("recentSampleCount", json!(row.recent_sample_count));
    put("baselineSampleCount", json!(row.baseline_sample_count));
    put(
        "absoluteDelta",
        js_number(round_to(decision.absolute_delta, decimals)),
    );
    put(
        "relativeChangePercent",
        js_number(round_to(decision.relative_change_percent, 2)),
    );
    put(
        "recentRating",
        Value::String(decision.recent_rating.as_str().to_string()),
    );
    put(
        "baselineRating",
        Value::String(decision.baseline_rating.as_str().to_string()),
    );
    put("reasons", json!(decision.reasons));
    if let Some(release) = release {
        put("releaseCorrelation", release.to_json());
    }

    InsightCandidate {
        insight_type: RUM_WEB_VITALS_REGRESSION,
        fingerprint: rum_web_vitals_fingerprint(&app.id, vital, route),
        title: format!(
            "Web Vitals regression: {upper} p75 {baseline} -> {recent} ({}){} in {}",
            decision.recent_rating.as_str(),
            route
                .map(|route| format!(" on {route}"))
                .unwrap_or_default(),
            app.name
        ),
        detail_markdown: lines.join("\n"),
        severity: decision.severity,
        evidence: json!({ "rumWebVitals": Value::Object(evidence) }),
        service_name: Some(app.name.clone()),
        resource_id: Uuid::parse_str(app.id.trim()).ok(),
        telemetry_service_id: None,
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: Some(row.metric_name.clone()),
    }
}

/// `parseRows`: the read's rows that name an app and a metric and hold both p75s.
pub fn parse_web_vital_rows(rows: &[Value]) -> Vec<WebVitalWindowRow> {
    rows.iter()
        .filter_map(|raw| {
            let rum_application_id = read_trimmed_string(raw, "rumApplicationId");
            let metric_name = read_trimmed_string(raw, "metricName");
            let recent_p75 = read_optional_finite_number(raw, "recentP75")?;
            let baseline_p75 = read_optional_finite_number(raw, "baselineP75")?;
            if rum_application_id.is_empty() || metric_name.is_empty() {
                return None;
            }
            let some = |text: String| Some(text).filter(|text| !text.is_empty());
            let route = some(read_trimmed_string(raw, "route"));
            let route_attribute = route
                .as_ref()
                .and_then(|_| some(read_trimmed_string(raw, "routeAttribute")));
            Some(WebVitalWindowRow {
                rum_application_id,
                metric_name,
                route,
                route_attribute,
                recent_p75,
                recent_sample_count: read_non_negative_int(raw, "recentSampleCount"),
                baseline_p75,
                baseline_sample_count: read_non_negative_int(raw, "baselineSampleCount"),
                recent_app_version: some(read_trimmed_string(raw, "recentAppVersion")),
                baseline_app_version: some(read_trimmed_string(raw, "baselineAppVersion")),
            })
        })
        .collect()
}

/// What a point measured: its value, or the mean of all that a histogram holds.
pub(crate) const MEASUREMENT_SQL: &str =
    "if(ifNull(count, 0) > 0, toFloat64(coalesce(sum, value)) / count, toFloat64(value))";
/// How many measurements a point is of.
pub(crate) const MEASUREMENTS_SQL: &str =
    "toUInt64(multiIf(isNotNull(count), assumeNotNull(count), isNotNull(value), 1, 0))";
/// The app's version a point was recorded with.
const POINT_APP_VERSION_SQL: &str = "multiIf(attributes['app.version'] != '', attributes['app.version'], attributes['service.version'] != '', attributes['service.version'], '')";
const HAS_APP_VERSION_SQL: &str =
    "(attributes['app.version'] != '' OR attributes['service.version'] != '')";

/// The points of web vitals that `taken_by` takes from `from` until before `to`, for every five
/// minutes those of a page together. A page sends the histogram of a vital again and again for as
/// long as it is open: each row holds what was measured in its minutes alone, on one side of `cut`.
pub(crate) fn measured_vitals(
    taken_by: &Statement,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
    cut: DateTime<Utc>,
) -> Statement {
    let table = Statement::from_sql("MetricItemV3");
    let points = MeasuredPoints::between(table, taken_by, from, to);
    let start = "toDateTime64(toStartOfFiveMinutes(time), 9)";
    let cut = format!("toDateTime64('{}', 9, 'UTC')", clickhouse_time(cut));
    let step = Statement::from_sql(format!(
        "if(time < {cut}, {start}, greatest({start}, {cut}))"
    ));
    measured_rows(
        &points,
        MeasuredSteps::From(&step),
        MeasuredFigure::Average,
        &["primaryEntityId", "name", "attributes"],
    )
}

/// `buildQueryStatement`: each app, vital name and route over both windows - the p75 and the
/// samples of each, and the app's version most points of each were recorded with.
pub fn web_vitals_statement(
    project_id: Uuid,
    rum_application_ids: &[String],
    windows: WebVitalWindows,
) -> Statement {
    let recent = clickhouse_time(windows.recent_start);
    let mut statement = Statement::new();
    let text = |statement: &mut Statement, value: &str| {
        statement.push_param(ChParamType::String, value.to_string());
    };
    let at_recent = |statement: &mut Statement| {
        statement.push_param(ChParamType::DateTime64, recent.clone());
    };

    statement.push_sql(
        "SELECT primaryEntityId AS rumApplicationId, name AS metricName, multiIf(attributes[",
    );
    text(&mut statement, PRIMARY_ROUTE_ATTRIBUTE);
    statement.push_sql("] != '', attributes[");
    text(&mut statement, PRIMARY_ROUTE_ATTRIBUTE);
    statement.push_sql("], attributes[");
    text(&mut statement, FALLBACK_ROUTE_ATTRIBUTE);
    statement.push_sql("] != '', attributes[");
    text(&mut statement, FALLBACK_ROUTE_ATTRIBUTE);
    statement.push_sql("], '') AS route, multiIf(attributes[");
    text(&mut statement, PRIMARY_ROUTE_ATTRIBUTE);
    statement.push_sql("] != '', ");
    text(&mut statement, PRIMARY_ROUTE_ATTRIBUTE);
    statement.push_sql(", attributes[");
    text(&mut statement, FALLBACK_ROUTE_ATTRIBUTE);
    statement.push_sql("] != '', ");
    text(&mut statement, FALLBACK_ROUTE_ATTRIBUTE);
    statement.push_sql(", '') AS routeAttribute");
    for (comparison, window) in [(">=", "recent"), ("<", "baseline")] {
        statement.push_sql(&format!(
            ", toFloat64(quantileExactWeightedIf(0.75)({MEASUREMENT_SQL}, {MEASUREMENTS_SQL}, \
             {MEASUREMENTS_SQL} > 0 AND time {comparison} "
        ));
        at_recent(&mut statement);
        statement.push_sql(&format!(
            ")) AS {window}P75, toFloat64(sumIf({MEASUREMENTS_SQL}, time {comparison} "
        ));
        at_recent(&mut statement);
        statement.push_sql(&format!(")) AS {window}SampleCount"));
    }
    for (comparison, window) in [(">=", "recent"), ("<", "baseline")] {
        statement.push_sql(&format!(
            ", arrayElement(topKIf(1)({POINT_APP_VERSION_SQL}, time {comparison} "
        ));
        at_recent(&mut statement);
        statement.push_sql(&format!(
            " AND {HAS_APP_VERSION_SQL}), 1) AS {window}AppVersion"
        ));
    }
    let mut of_apps = Statement::from_sql(" AND projectId = ");
    of_apps
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND assumeNotNull(primaryEntityType) = ")
        .push_param(
            ChParamType::String,
            ou_telemetry::service_resolution::RUM_APPLICATION_ENTITY_TYPE.to_string(),
        )
        .push_sql(" AND primaryEntityId IN ")
        .push_text_array_param(rum_application_ids, ParamOptions::plain())
        .push_sql(" AND name IN ")
        .push_text_array_param(&all_core_web_vital_metric_names(), ParamOptions::plain());
    let both_windows = (windows.baseline_start, windows.now);
    statement
        .push_sql(" FROM ")
        .append(&measured_vitals(
            &of_apps,
            both_windows,
            windows.recent_start,
        ))
        .push_sql(
            " GROUP BY primaryEntityId, name, route, routeAttribute HAVING recentSampleCount >= ",
        )
        .push_param(
            ChParamType::UInt64,
            RUM_WEB_VITALS_MIN_RECENT_SAMPLES.to_string(),
        )
        .push_sql(" ORDER BY recentSampleCount DESC LIMIT ")
        .push_param(
            ChParamType::UInt64,
            RUM_WEB_VITALS_QUERY_ROW_LIMIT.to_string(),
        );
    statement
}

/// What a scan found, before the release is matched.
#[derive(Debug, Clone)]
struct Qualifying {
    app: ActiveRumApplication,
    row: WebVitalWindowRow,
    decision: WebVitalRegressionDecision,
}

/// The regressions worth filing: the High ones first, then those that crossed into Poor, the
/// biggest relative rise, and by app, vital and route; at most [`RUM_WEB_VITALS_MAX_INSIGHTS`].
fn rank_regressions(mut qualifying: Vec<Qualifying>) -> Vec<Qualifying> {
    qualifying.sort_by(|a, b| {
        let high = |item: &Qualifying| u8::from(item.decision.severity == SEVERITY_HIGH);
        let poor = |item: &Qualifying| u8::from(item.decision.crossed_into_poor);
        let key = |item: &Qualifying| {
            format!(
                "{}:{}:{}",
                item.app.id,
                item.decision.vital.key(),
                item.row.route.as_deref().unwrap_or_default()
            )
        };
        high(b)
            .cmp(&high(a))
            .then_with(|| poor(b).cmp(&poor(a)))
            .then_with(|| {
                b.decision
                    .relative_change_percent
                    .total_cmp(&a.decision.relative_change_percent)
            })
            .then_with(|| key(a).cmp(&key(b)))
    });
    qualifying.truncate(RUM_WEB_VITALS_MAX_INSIGHTS);
    qualifying
}

/// Reads the apps' vitals, or nothing when they cannot be read.
async fn read_web_vital_rows(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    apps: &[ActiveRumApplication],
    windows: WebVitalWindows,
) -> Vec<WebVitalWindowRow> {
    let ids: Vec<String> = apps.iter().map(|app| app.object_id.to_string()).collect();
    let statement = web_vitals_statement(project_id, &ids, windows);
    match clickhouse
        .query_statement_json_values(&statement, &interactive_read_settings())
        .await
    {
        Ok(rows) => parse_web_vital_rows(&rows),
        Err(error) => {
            tracing::debug!(%project_id, %error, "RumWebVitalsRegressionDetector: could not read the web vital metrics");
            Vec::new()
        }
    }
}

/// Node's `RumWebVitalsRegressionDetector`. Reads the project's RUM applications in Postgres and
/// their metrics and changes in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct RumWebVitalsRegressionDetector;

#[async_trait]
impl InsightDetector for RumWebVitalsRegressionDetector {
    fn insight_type(&self) -> &'static str {
        RUM_WEB_VITALS_REGRESSION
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
        let windows = WebVitalWindows::at(ctx.now);
        let rows = deduplicate_aliases(
            read_web_vital_rows(clickhouse, ctx.project_id, &apps, windows).await,
        );

        let qualifying: Vec<Qualifying> = rows
            .into_iter()
            .filter_map(|row| {
                let app = by_id.get(&row.rum_application_id.to_lowercase())?;
                let decision = evaluate_web_vital_regression(&row, ctx.sensitivity_multiplier)?;
                decision.is_regression.then(|| Qualifying {
                    app: (*app).clone(),
                    row,
                    decision,
                })
            })
            .collect();
        if qualifying.is_empty() {
            return Ok(Vec::new());
        }
        let top = rank_regressions(qualifying);

        // Only once there is a regression: the release it came with.
        let changes = load_recent_change_events(
            clickhouse,
            ctx.project_id,
            ctx.now - ChronoDuration::hours(RUM_WEB_VITALS_RELEASE_LOOKBACK_HOURS),
            ctx.now,
        )
        .await;
        Ok(top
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
                rum_web_vitals_candidate(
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

    fn row(metric: &str, recent_p75: f64, baseline_p75: f64) -> WebVitalWindowRow {
        WebVitalWindowRow {
            rum_application_id: APP.to_string(),
            metric_name: metric.to_string(),
            recent_p75,
            recent_sample_count: 40,
            baseline_p75,
            baseline_sample_count: 400,
            ..WebVitalWindowRow::default()
        }
    }

    #[test]
    fn a_vital_is_read_under_each_of_its_names_and_rated() {
        assert_eq!(
            resolve_vital_key(" browser.largest_contentful_paint "),
            Some((CoreWebVital::Lcp, 1))
        );
        assert_eq!(
            resolve_vital_key("web.vitals.cls"),
            Some((CoreWebVital::Cls, 3))
        );
        assert_eq!(resolve_vital_key("web_vital.fcp"), None);
        assert_eq!(all_core_web_vital_metric_names().len(), 12);
        assert_eq!(rate_vital(CoreWebVital::Lcp, 2499.0), WebVitalRating::Good);
        assert_eq!(
            rate_vital(CoreWebVital::Lcp, 2500.0),
            WebVitalRating::NeedsImprovement
        );
        assert_eq!(
            rate_vital(CoreWebVital::Lcp, 4000.0),
            WebVitalRating::NeedsImprovement
        );
        assert_eq!(rate_vital(CoreWebVital::Lcp, 4000.5), WebVitalRating::Poor);
        assert_eq!(format_vital_value(CoreWebVital::Inp, 512.5), "513\u{a0}ms");
        assert_eq!(format_vital_value(CoreWebVital::Cls, 0.3), "0.300");
    }

    #[test]
    fn a_p75_that_crosses_into_poor_or_rises_clearly_is_a_regression() {
        // 2400 -> 4500 ms: crossed into Poor and rose by 2100 ms (88%).
        let decision = evaluate_web_vital_regression(&row("web_vital.lcp", 4500.0, 2400.0), 1.0)
            .unwrap_or_else(|| unreachable!());
        assert!(decision.is_regression);
        assert!(decision.crossed_into_poor);
        assert!(decision.significant_regression);
        assert_eq!(decision.severity, "High");
        assert_eq!(decision.recent_rating, WebVitalRating::Poor);
        assert_eq!(decision.baseline_rating, WebVitalRating::Good);
        assert_eq!(
            decision.reasons,
            [
                "p75 LCP crossed into Poor (2400\u{a0}ms -> 4500\u{a0}ms, Poor threshold > 4000\u{a0}ms)",
                "p75 LCP regressed by +2100\u{a0}ms (+88%) vs prior 24h baseline"
            ]
        );

        // 1600 -> 2200 ms: +600 ms and +37.5%, Good to Good: Medium.
        let decision = evaluate_web_vital_regression(&row("web_vital.lcp", 2200.0, 1600.0), 1.0)
            .unwrap_or_else(|| unreachable!());
        assert!(decision.is_regression);
        assert!(!decision.crossed_into_poor);
        assert_eq!(decision.severity, "Medium");
        // Tuned down twice, +600 ms is no longer enough.
        assert!(
            !evaluate_web_vital_regression(&row("web_vital.lcp", 2200.0, 1600.0), 2.0)
                .is_some_and(|decision| decision.is_regression)
        );

        // A layout shift: by the score alone, from no shift at all.
        let decision = evaluate_web_vital_regression(&row("web_vital.cls", 0.15, 0.0), 1.0)
            .unwrap_or_else(|| unreachable!());
        assert!(decision.is_regression);
        assert_eq!(
            decision.reasons,
            ["p75 CLS regressed by +0.150 vs prior 24h baseline"]
        );
        assert_eq!(decision.severity, "Medium");

        // An interaction from nothing: it has to be slow, not only slower.
        let decision = evaluate_web_vital_regression(&row("web_vital.inp", 150.0, 0.0), 1.0)
            .unwrap_or_else(|| unreachable!());
        assert!(!decision.is_regression);
        let decision = evaluate_web_vital_regression(&row("web_vital.inp", 250.0, 0.0), 1.0)
            .unwrap_or_else(|| unreachable!());
        assert!(decision.is_regression);
        assert_eq!(
            decision.reasons,
            ["p75 INP regressed by +250\u{a0}ms vs prior 24h baseline"]
        );
        assert_eq!(decision.severity, "High");
    }

    #[test]
    fn too_few_samples_a_better_vital_or_no_number_is_no_regression() {
        let mut few = row("web_vital.lcp", 4500.0, 2400.0);
        few.recent_sample_count = 19;
        assert!(!evaluate_web_vital_regression(&few, 1.0).is_some_and(|d| d.is_regression));
        let mut little_baseline = row("web_vital.lcp", 4500.0, 2400.0);
        little_baseline.baseline_sample_count = 49;
        assert!(
            !evaluate_web_vital_regression(&little_baseline, 1.0).is_some_and(|d| d.is_regression)
        );
        assert!(
            !evaluate_web_vital_regression(&row("web_vital.lcp", 2000.0, 2400.0), 1.0)
                .is_some_and(|d| d.is_regression)
        );
        assert_eq!(
            evaluate_web_vital_regression(&row("web_vital.lcp", f64::NAN, 2400.0), 1.0),
            None
        );
        assert_eq!(
            evaluate_web_vital_regression(&row("web_vital.fcp", 9000.0, 100.0), 1.0),
            None
        );
        // Just over Poor, by less than the boundary's margin: not a crossing.
        let decision = evaluate_web_vital_regression(&row("web_vital.lcp", 4020.0, 3990.0), 1.0)
            .unwrap_or_else(|| unreachable!());
        assert!(!decision.is_regression);
    }

    #[test]
    fn a_vital_reported_under_two_names_is_one_row() {
        let mut preferred = row("browser.largest_contentful_paint", 4500.0, 2400.0);
        preferred.recent_sample_count = 30;
        let mut busier = row("largest_contentful_paint", 4500.0, 2400.0);
        busier.recent_sample_count = 90;
        let mut on_route = row("web_vital.lcp", 4500.0, 2400.0);
        on_route.route = Some("/orders/1".to_string());
        let mut same_route = row("web_vital.lcp", 4500.0, 2400.0);
        same_route.route = Some("/orders/2".to_string());
        same_route.recent_sample_count = 80;
        let rows = deduplicate_aliases(vec![
            busier,
            preferred.clone(),
            on_route,
            same_route.clone(),
            row("web_vital.fcp", 1.0, 1.0),
        ]);
        assert_eq!(rows, [preferred, same_route]);
    }

    #[test]
    fn a_regression_is_one_insight_of_its_app_vital_and_route() {
        assert_eq!(
            rum_web_vitals_fingerprint(APP, CoreWebVital::Lcp, None),
            format!("rum-web-vitals:{APP}:lcp:app")
        );
        assert_eq!(
            rum_web_vitals_fingerprint(&APP.to_uppercase(), CoreWebVital::Inp, Some("/Orders/42")),
            format!("rum-web-vitals:{APP}:inp:/orders/:id")
        );
        let mut page = row("web_vital.lcp", 4500.0, 2400.0);
        page.route = Some("/checkout".to_string());
        page.route_attribute = Some("app.route".to_string());
        let decision = evaluate_web_vital_regression(&page, 1.0).unwrap_or_else(|| unreachable!());
        let now = DateTime::from_timestamp(1_795_000_000, 0).unwrap_or_default();
        let release = ReleaseCorrelation {
            change_title: Some("Deploy storefront".to_string()),
            change_type: Some("deployment".to_string()),
            ..ReleaseCorrelation::default()
        };
        let candidate = rum_web_vitals_candidate(
            &app(),
            &page,
            &decision,
            WebVitalWindows::at(now),
            Some(&release),
        );
        assert_eq!(candidate.insight_type, "RumWebVitalsRegression");
        assert_eq!(
            candidate.fingerprint,
            format!("rum-web-vitals:{APP}:lcp:/checkout")
        );
        assert_eq!(candidate.resource_id, Uuid::parse_str(APP).ok());
        assert_eq!(
            candidate.title,
            "Web Vitals regression: LCP p75 2400\u{a0}ms -> 4500\u{a0}ms (Poor) on /checkout in Storefront"
        );
        assert_eq!(candidate.metric_name.as_deref(), Some("web_vital.lcp"));
        assert_eq!(candidate.service_name.as_deref(), Some("Storefront"));
        assert_eq!(
            candidate.detail_markdown,
            "**Web Vitals p75 regression (LCP) in `Storefront` on `/checkout`**\n\n\
             - p75 LCP crossed into Poor (2400\u{a0}ms -> 4500\u{a0}ms, Poor threshold > 4000\u{a0}ms)\n\
             - p75 LCP regressed by +2100\u{a0}ms (+88%) vs prior 24h baseline\n\
             - Metric: `web_vital.lcp`\n\
             - Route: `/checkout` (app.route)\n\
             - Correlated release: deployment `Deploy storefront`\n\n\
             | Window | p75 | Rating | Samples |\n| --- | --- | --- | --- |\n\
             | Last 1h | 4500\u{a0}ms | Poor | 40 |\n\
             | Prior 24h | 2400\u{a0}ms | Good | 400 |"
        );
        let evidence = &candidate.evidence["rumWebVitals"];
        assert_eq!(evidence["vitalKey"], "lcp");
        assert_eq!(evidence["vitalLabel"], "Largest Contentful Paint");
        assert_eq!(evidence["unit"], "ms");
        assert_eq!(evidence["route"], "/checkout");
        assert_eq!(evidence["routeAttribute"], "app.route");
        assert_eq!(evidence["recentP75"], 4500);
        assert_eq!(evidence["absoluteDelta"], 2100);
        assert_eq!(evidence["relativeChangePercent"], 87.5);
        assert_eq!(evidence["recentRating"], "Poor");
        assert_eq!(evidence["windowStartTime"], "2026-11-18T10:06:40.000Z");
        assert_eq!(
            evidence["releaseCorrelation"],
            json!({"changeTitle": "Deploy storefront", "changeType": "deployment"})
        );
    }

    #[test]
    fn the_worst_regressions_are_filed_and_five_at_most() {
        let item = |route: &str, severity: &'static str, poor: bool, percent: f64| Qualifying {
            app: app(),
            row: WebVitalWindowRow {
                route: Some(route.to_string()),
                ..row("web_vital.lcp", 0.0, 0.0)
            },
            decision: WebVitalRegressionDecision {
                is_regression: true,
                vital: CoreWebVital::Lcp,
                severity,
                crossed_into_poor: poor,
                significant_regression: true,
                absolute_delta: 1.0,
                relative_change_percent: percent,
                recent_rating: WebVitalRating::Poor,
                baseline_rating: WebVitalRating::Good,
                reasons: Vec::new(),
            },
        };
        let ranked = rank_regressions(vec![
            item("/a", "Medium", false, 90.0),
            item("/b", "High", false, 30.0),
            item("/c", "High", true, 10.0),
            item("/d", "Medium", false, 95.0),
            item("/e", "Medium", true, 20.0),
            item("/f", "Medium", false, 90.0),
        ]);
        let routes: Vec<&str> = ranked
            .iter()
            .map(|item| item.row.route.as_deref().unwrap_or_default())
            .collect();
        assert_eq!(routes, ["/c", "/b", "/e", "/d", "/a"]);
    }

    #[test]
    fn the_rows_of_the_read_are_parsed_as_node_parses_them() {
        let rows = parse_web_vital_rows(&[
            json!({
                "rumApplicationId": APP,
                "metricName": "web_vital.lcp",
                "route": "",
                "routeAttribute": "app.route",
                "recentP75": 4500.0,
                "recentSampleCount": 40.0,
                "baselineP75": 2400.0,
                "baselineSampleCount": 400.0,
                "recentAppVersion": "2.0",
                "baselineAppVersion": "",
            }),
            // No baseline at all: ClickHouse's p75 of nothing.
            json!({ "rumApplicationId": APP, "metricName": "web_vital.inp", "recentP75": 300.0, "baselineP75": null }),
        ]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].route, None);
        assert_eq!(rows[0].route_attribute, None);
        assert_eq!(rows[0].recent_app_version.as_deref(), Some("2.0"));
        assert_eq!(rows[0].baseline_sample_count, 400);
    }

    #[test]
    fn the_read_is_of_the_project_and_its_apps_vitals_only() {
        let now = DateTime::from_timestamp(1_795_000_000, 0).unwrap_or_default();
        let statement = web_vitals_statement(
            Uuid::from_u128(7),
            &[APP.to_string()],
            WebVitalWindows::at(now),
        );
        let sql = &statement.sql;
        assert!(
            sql.contains(" FROM MetricItemV3 WHERE TRUE AND projectId = {p"),
            "{sql}"
        );
        assert!(
            sql.contains(" AND assumeNotNull(primaryEntityType) = {p"),
            "{sql}"
        );
        assert!(sql.contains(" AND primaryEntityId IN {p"), "{sql}");
        assert!(sql.contains(" AND name IN {p"), "{sql}");
        assert!(
            !sql.contains(APP) && !sql.contains("web_vital.lcp"),
            "{sql}"
        );
        assert!(statement
            .params
            .values()
            .any(|value| value == "RealUserMonitor"));
    }
}
