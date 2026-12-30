//! HTTP route handlers for SLO release checks, monthly reports, and recommended rules/policies.

use super::monitored_time::monitored_time;
use super::recommended_adds::read_slo_id;
use super::recommended_policy::{
    add_recommended_policy_handler, bulk_add_recommended_policy_handler,
};
use super::recommended_rules::{
    add_recommended_rules_handler, bulk_add_recommended_rules_handler,
    bulk_recommended_rules_handler, recommended_rules_handler,
};
use super::report_reading::ReportSource;
use super::setup::{unmeasurable, Span, Unmeasurable};
use super::*;
use crate::canary_gate::{read_body, read_query};
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::pg_slo::measure_live_event_release_check;
use crate::state::{CallerPrincipal, PlatformDomainState, SliType, SloRecord};
use crate::{
    assert_authenticated_project_principal, assert_table_permission, PlatformError, RequestHeaders,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{
    DateTime, Datelike, Duration, Months, NaiveDate, NaiveTime, Offset, SecondsFormat, Utc,
};
use ou_config::js::json_number;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DatabaseRequestType, DbError};
use ou_model_hooks::service_hours::CountedTime;
use ou_tz::Tz;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// HTTP Routes
// ============================================================================

/// Builds all SLO, Burn Rate Rule, and Error Budget Policy Tier routes (relative to `/api`).
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route(
            "/service-level-objective/{id}/release-check",
            get(release_check_handler).post(release_check_handler),
        )
        .route(
            "/service-level-objective/{id}/monthly-report",
            get(monthly_report_handler),
        )
        .route(
            "/service-level-objective-burn-rate-rule/recommended-rules",
            post(recommended_rules_handler),
        )
        .route(
            "/service-level-objective-burn-rate-rule/recommended-rules/add",
            post(add_recommended_rules_handler),
        )
        .route(
            "/service-level-objective-burn-rate-rule/recommended-rules/bulk",
            post(bulk_recommended_rules_handler),
        )
        .route(
            "/service-level-objective-burn-rate-rule/recommended-rules/bulk/add",
            post(bulk_add_recommended_rules_handler),
        )
        .route(
            "/service-level-objective-error-budget-policy-tier/recommended-policy",
            post(recommended_policy_handler),
        )
        .route(
            "/service-level-objective-error-budget-policy-tier/recommended-policy/add",
            post(add_recommended_policy_handler),
        )
        .route(
            "/service-level-objective-error-budget-policy-tier/recommended-policy/bulk",
            post(bulk_recommended_policy_handler),
        )
        .route(
            "/service-level-objective-error-budget-policy-tier/recommended-policy/bulk/add",
            post(bulk_add_recommended_policy_handler),
        )
}

/// `GET` and `POST /service-level-objective/:id/release-check`, with the options in the address
/// or in a body.
pub(super) async fn release_check_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(slo_id): Path<String>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "ServiceLevelObjective",
        DatabaseRequestType::Read,
        "Checking a release against an SLO takes a role that can read SLOs.",
    )?;

    let trimmed_id = slo_id.trim();
    if Uuid::parse_str(trimmed_id).is_err() {
        return Err(PlatformError::BadData(
            "The SLO's ID in the address is not a valid ID. Copy it from the SLO's page or its API.".to_string(),
        ));
    }

    let mut asked = read_query(&query.unwrap_or_default());
    let in_body = read_body(&headers, &body).map_err(|refusal| PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: refusal,
    })?;
    asked.extend(in_body);
    let options = parse_release_check_options(&asked)?;

    let slo = get_slo_as_caller(&state, &headers, &principal, &project_id, trimmed_id)
        .await?
        .ok_or_else(|| {
            PlatformError::NotFound(
                "Service Level Objective not found. Check the SLO's ID, and that the API key belongs to its project.".to_string(),
            )
        })?;

    let now = state.config.now();
    let window_start = now - Duration::minutes(i64::from(options.window_in_minutes));
    let measurement = measure_until_now(
        (state.store.pg_pool(), state.store.clickhouse_client()),
        &slo,
        (window_start, now),
        options.service_version.as_deref(),
    )
    .await?;

    let decision = decide_release_check(
        slo.sli_type,
        slo.target_percentage,
        &options,
        &measurement,
        slo.deployments_allowed,
        slo.active_policy_tier_name.as_deref(),
    );

    let mut payload = json!({
        "isSafeToContinue": decision.is_safe_to_continue,
        "verdict": decision.verdict,
        "reason": decision.reason,
        "sloId": slo.id,
        "sloName": slo.name,
        "sliType": slo.sli_type,
        "targetPercentage": json_number(slo.target_percentage),
        "windowInMinutes": options.window_in_minutes,
        "maxBurnRate": json_number(options.max_burn_rate),
        "burnRate": json_number(measurement.burn_rate),
        "sliPercentage": measurement.sli_percentage.map(json_number),
        "deploymentsAllowed": slo.deployments_allowed,
        "errorBudgetPolicyTier": slo.active_policy_tier_name,
        "sloStatus": slo.status,
        "checkedAt": iso_utc(now),
    });

    // `payload` is an object literal, so indexing it inserts.
    if slo.sli_type.is_event_sli() {
        payload["goodRequestCount"] = json!(measurement.good_request_count.unwrap_or(0));
        payload["totalRequestCount"] = json!(measurement.total_request_count.unwrap_or(0));
        payload["minimumRequestCount"] = json!(options.minimum_request_count);
        payload["serviceVersion"] = json!(options.service_version);
    }

    if options.fail_with_status_code && !decision.is_safe_to_continue {
        return Err(PlatformError::PreconditionFailed(payload));
    }

    Ok((StatusCode::OK, Json(payload)).into_response())
}

/// What `slo` did in a window that ends now (`SloReleaseCheckMeasurement.measure`): its requests
/// as they are counted at this moment, those of `service_version` alone when it names one, or the
/// time its monitors were down. An SLO that cannot be measured is refused with what to fix.
///
/// Its service hours are left out of it: what a release breaks shows in the minutes after it,
/// whatever the hour, and releases are often made while the service is closed.
pub(crate) async fn measure_until_now(
    (pool, clickhouse): (Option<&PgPool>, Option<&ClickHouseClient>),
    slo: &SloRecord,
    (start, now): Span,
    service_version: Option<&str>,
) -> Result<ReleaseCheckMeasurement, PlatformError> {
    let setup = SloSetup::load(pool, slo).await?;
    if let Some(reason) = unmeasurable(setup.as_ref(), slo) {
        let refusal = reason.check_message().to_string();
        return Err(PlatformError::BadData(refusal));
    }
    if !slo.sli_type.is_event_sli() && service_version.is_some() {
        return Err(PlatformError::BadData(
            "serviceVersion picks out one release's requests, and this SLO measures monitor uptime, not requests. Leave serviceVersion out, or check a Request Success, Request Latency or Metric SLO."
                .to_string(),
        ));
    }
    match setup.filter(|_| slo.sli_type.is_event_sli()) {
        Some(setup) => {
            let clickhouse = clickhouse.ok_or_else(analytics_away)?;
            let window = (start, now);
            measure_live_event_release_check(clickhouse, slo, &setup, window, service_version).await
        }
        None => {
            let timelines = monitored_time(pool, slo, (start, now)).await?;
            measure_slo_window(slo, &timelines, (start, now), service_version)
        }
    }
}

fn measure_slo_window(
    slo: &SloRecord,
    timelines: &[MonitorTimelineEntry],
    (window_start, now): Span,
    service_version: Option<&str>,
) -> Result<ReleaseCheckMeasurement, PlatformError> {
    if slo.sli_type.is_event_sli() {
        let ev = compute_event_sli(&slo.event_buckets, window_start, now, service_version);
        let bad = ev.total_count.saturating_sub(ev.good_count) as f64;
        let burn_rate = compute_burn_rate(bad, ev.total_count as f64, slo.target_percentage)?;
        Ok(ReleaseCheckMeasurement {
            burn_rate,
            sli_percentage: ev.sli_percentage,
            good_request_count: Some(ev.good_count),
            total_request_count: Some(ev.total_count),
            measured_seconds: None,
        })
    } else {
        let time_sli = compute_time_sli(TimeSliInput {
            monitor_ids: &slo.monitor_ids,
            timelines,
            downtime_status_ids: &slo.downtime_status_ids,
            window_start,
            window_end: now,
            now,
            mode: slo.multi_monitor_mode,
        });
        let burn_rate = compute_burn_rate(
            time_sli.bad_seconds,
            time_sli.total_seconds,
            slo.target_percentage,
        )?;
        Ok(ReleaseCheckMeasurement {
            burn_rate,
            sli_percentage: (time_sli.total_seconds > 0.0).then_some(time_sli.sli_percentage),
            good_request_count: None,
            total_request_count: None,
            measured_seconds: Some(time_sli.total_seconds),
        })
    }
}

/// The months a monthly report asks for, as `parseSloMonthlyReportPeriod`
/// reads its query: the last `months` (1 to 24, the current one included),
/// or one calendar `year` from 2000 to the year after this one (in UTC); the
/// last 12 months when neither is given.
#[derive(Debug, Clone, Copy)]
pub(super) enum ReportPeriod {
    LastMonths(u32),
    Year(i32),
}

pub(super) const REPORT_MONTHS_MESSAGE: &str = "The months option must be a whole number from 1 to 24: how many months the report covers, ending with the current month.";
pub(super) const REPORT_YEAR_MESSAGE: &str =
    "The year option must be a calendar year from 2000 to this year, such as 2025.";
pub(super) const REPORT_BOTH_MESSAGE: &str = "Ask for either months or year, not both: months covers the last few months, and year one calendar year.";

pub(super) fn parse_report_period(
    query: &HashMap<String, String>,
    now: DateTime<Utc>,
) -> Result<ReportPeriod, PlatformError> {
    // readWholeNumber: digits, with spaces around them allowed.
    let whole_number = |value: &String| value.trim().parse::<u64>().ok();
    let given = |key: &str| query.get(key).filter(|value| !value.is_empty());
    match (given("months"), given("year")) {
        (Some(_), Some(_)) => Err(PlatformError::BadData(REPORT_BOTH_MESSAGE.to_string())),
        (None, Some(year)) => whole_number(year)
            .and_then(|year| i32::try_from(year).ok())
            .filter(|year| (2000..=now.year() + 1).contains(year))
            .map(ReportPeriod::Year)
            .ok_or_else(|| PlatformError::BadData(REPORT_YEAR_MESSAGE.to_string())),
        (Some(months), None) => whole_number(months)
            .and_then(|months| u32::try_from(months).ok())
            .filter(|months| (1..=24).contains(months))
            .map(ReportPeriod::LastMonths)
            .ok_or_else(|| PlatformError::BadData(REPORT_MONTHS_MESSAGE.to_string())),
        (None, None) => Ok(ReportPeriod::LastMonths(12)),
    }
}

/// The zone a report's months are cut in, as `getSloMonthlyReportTimezone`:
/// the SLO's own, trimmed, or UTC when it has none or names one that is not
/// known.
pub(super) fn report_timezone(timezone: Option<&str>) -> Tz {
    find_zone(timezone.unwrap_or("").trim()).unwrap_or(Tz::UTC)
}

/// A report's months, oldest first, as `getSloReportMonths` lists them: from
/// the first month of the period, each a month of wall time after the one
/// before, up to the month `now` is in - a month that has not started is
/// left out.
pub(super) fn report_months(
    period: ReportPeriod,
    tz: Tz,
    now: DateTime<Utc>,
) -> Vec<(DateTime<Tz>, DateTime<Tz>)> {
    let this_month = month_start(tz, now);
    let (first, count) = match period {
        ReportPeriod::LastMonths(months) => {
            let wall = this_month
                .naive_local()
                .checked_sub_months(Months::new(months.saturating_sub(1)))
                .unwrap_or(this_month.naive_local());
            let first = resolve_wall_time(tz, wall, Some(this_month.offset().fix()));
            (first, months)
        }
        ReportPeriod::Year(year) => {
            // A year from 2000 to next year always has a 1 January.
            let january = NaiveDate::from_ymd_opt(year, 1, 1).unwrap_or_default();
            (
                resolve_wall_time(tz, january.and_time(NaiveTime::MIN), None),
                12,
            )
        }
    };
    (0..count)
        .map_while(|index| add_months(first, index).zip(add_months(first, index + 1)))
        .take_while(|(start, _)| start.with_timezone(&Utc) <= now)
        .collect()
}

/// Unrounded figures for one monthly report period (or monitor total).
#[derive(Debug, Clone, Copy)]
struct MonthlyFigures {
    total: f64,
    bad: f64,
    sli_percentage: Option<f64>,
    measured_monitors: usize,
}

/// Judged monthly report figures matching Node's `SloJudgedFigures`.
#[derive(Debug, Clone, Copy)]
struct JudgedMonthlyFigures {
    total: f64,
    bad: f64,
    sli_percentage: Option<f64>,
    error_budget_used_percentage: Option<f64>,
    verdict: &'static str,
}

impl From<EventSliResult> for MonthlyFigures {
    fn from(counted: EventSliResult) -> Self {
        Self {
            total: counted.total_count as f64,
            bad: counted.total_count.saturating_sub(counted.good_count) as f64,
            sli_percentage: counted.sli_percentage,
            measured_monitors: 1,
        }
    }
}

/// How long `monitor_ids`, monitors of `slo` with their `timelines`, were measured and down in a
/// month.
fn uptime_figures(
    slo: &SloRecord,
    timelines: &[MonitorTimelineEntry],
    monitor_ids: &[String],
    (window_start, window_end): Span,
    now: DateTime<Utc>,
) -> MonthlyFigures {
    let measured = compute_time_sli(TimeSliInput {
        monitor_ids,
        timelines,
        downtime_status_ids: &slo.downtime_status_ids,
        window_start,
        window_end,
        now,
        mode: slo.multi_monitor_mode,
    });
    MonthlyFigures {
        total: measured.total_seconds,
        bad: measured.bad_seconds,
        sli_percentage: (measured.total_seconds > 0.0).then_some(measured.sli_percentage),
        measured_monitors: measured.measured_monitors,
    }
}

fn monthly_report_unit(sli_type: SliType) -> &'static str {
    match sli_type {
        SliType::RequestSuccess | SliType::RequestLatency => "Requests",
        SliType::Metric => "Events",
        SliType::MonitorUptime => "Seconds",
    }
}

fn judge_monthly_figures(
    figures: MonthlyFigures,
    target_percentage: f64,
    unit: &str,
    is_month_to_date: bool,
    seconds_left: f64,
) -> JudgedMonthlyFigures {
    let is_seconds = unit == "Seconds";
    let error_budget_used_percentage = match figures.sli_percentage {
        Some(_) if figures.total > 0.0 => {
            let budget_base = if is_month_to_date && is_seconds {
                figures.total + seconds_left
            } else {
                figures.total
            };
            let base = figures.total.max(budget_base);
            let allowed_bad = (1.0 - target_percentage / 100.0) * base;
            (allowed_bad > 0.0).then_some((figures.bad / allowed_bad) * 100.0)
        }
        _ => None,
    };

    let verdict = match figures.sli_percentage {
        None => "NoData",
        Some(sli) => {
            let at_or_above = sli >= target_percentage;
            if !is_month_to_date {
                if at_or_above {
                    "Met"
                } else {
                    "Missed"
                }
            } else if is_seconds && error_budget_used_percentage.is_some_and(|used| used > 100.0) {
                "Missed"
            } else if at_or_above {
                "OnTrack"
            } else {
                "BelowTarget"
            }
        }
    };

    JudgedMonthlyFigures {
        total: figures.total,
        bad: figures.bad,
        sli_percentage: figures.sli_percentage,
        error_budget_used_percentage,
        verdict,
    }
}

fn figures_to_json(figures: JudgedMonthlyFigures) -> Map<String, Value> {
    let mut obj = Map::new();
    obj.insert("total".to_string(), json!(figures.total));
    obj.insert("bad".to_string(), json!(figures.bad));
    obj.insert("verdict".to_string(), json!(figures.verdict));
    if let Some(sli) = figures.sli_percentage {
        obj.insert("sliPercentage".to_string(), json!(sli));
    }
    if let Some(used) = figures.error_budget_used_percentage {
        obj.insert("errorBudgetUsedPercentage".to_string(), json!(used));
    }
    obj
}

fn sum_monthly_figures(items: &[MonthlyFigures]) -> MonthlyFigures {
    let mut total = 0.0;
    let mut bad = 0.0;
    let mut measured_monitors = 0usize;
    for item in items {
        total += item.total;
        bad += item.bad;
        if item.measured_monitors > 0 {
            measured_monitors = item.measured_monitors;
        }
    }
    let sli_percentage = (total > 0.0).then_some(((total - bad) / total) * 100.0);
    MonthlyFigures {
        total,
        bad,
        sli_percentage,
        measured_monitors,
    }
}

fn iso_utc(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Reads the names of attached monitors that the caller is permitted to read (`ServiceLevelObjectiveAPI.readMonitorNames`).
/// A caller who cannot read monitors (or can read only a label-scoped subset) receives only the
/// breakdowns of readable monitors while the SLO's aggregate figures still count all monitors.
async fn read_readable_monitor_names(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    principal: &CallerPrincipal,
    project_id: &str,
    monitor_ids: &[String],
    fallback_names: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, PlatformError> {
    let mut names = BTreeMap::new();
    if monitor_ids.is_empty() || !principal.may("Monitor", DatabaseRequestType::Read) {
        return Ok(names);
    }
    if let Some(pool) = state.store.pg_pool() {
        let Some(monitor_table) = find_table("Monitor") else {
            return Ok(names);
        };
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
        let props = headers.props()?;
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": monitor_ids }),
        );
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        let found = match service
            .find_by(
                monitor_table,
                query,
                Some(&select),
                None,
                0,
                10_000,
                props,
                false,
            )
            .await
        {
            Ok(found) => found,
            Err(DbError::NotAuthorized(_)) => return Ok(names),
            Err(err) => return Err(map_db_error(err)),
        };
        for row in found.rows {
            if let Some(id) = row.get("_id").and_then(Value::as_str) {
                let name = row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                names.insert(id.to_string(), name);
            }
        }
        return Ok(names);
    }
    for mid in monitor_ids {
        let name = fallback_names.get(mid).cloned().unwrap_or_default();
        names.insert(mid.clone(), name);
    }
    Ok(names)
}

pub(super) async fn monthly_report_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(slo_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "ServiceLevelObjective",
        DatabaseRequestType::Read,
        "Reading an SLO's monthly report takes a role that can read SLOs.",
    )?;

    let trimmed_id = slo_id.trim();
    if Uuid::parse_str(trimmed_id).is_err() {
        return Err(PlatformError::BadData(
            "The SLO's ID in the address is not a valid ID. Copy it from the SLO's page or its API.".to_string(),
        ));
    }

    let now = state.config.now();
    let period = parse_report_period(&query, now)?;

    let slo = get_slo_as_caller(&state, &headers, &principal, &project_id, trimmed_id)
        .await?
        .ok_or_else(|| {
            PlatformError::NotFound(
                "Service Level Objective not found. Check the SLO's ID, and that it belongs to the project you are signed in to.".to_string(),
            )
        })?;
    let databases = (state.store.pg_pool(), state.store.clickhouse_client());
    let source = ReportSource::read(databases.0, &slo).await?;

    let tz = report_timezone(slo.timezone.as_deref());
    let unit = monthly_report_unit(slo.sli_type);
    let mut report = json!({
        "sloId": slo.id,
        "sloName": slo.name,
        "sliType": source.sli_type,
        "unit": unit,
        "timezone": tz.name(),
        "period": match period {
            ReportPeriod::LastMonths(m) => json!({ "kind": "LastMonths", "months": m }),
            ReportPeriod::Year(y) => json!({ "kind": "Year", "year": y }),
        },
        "generatedAt": iso_utc(now),
    });
    // `report` is an object literal, so indexing it inserts.
    if validate_target_percentage(slo.target_percentage).is_ok() {
        report["targetPercentage"] = json!(slo.target_percentage);
    }
    if let Some(reason) = &source.no_report {
        return Ok(Json(with_nothing_to_report(report, reason)));
    }
    let months: Vec<Span> = report_months(period, tz, now)
        .into_iter()
        .map(|(start, end)| (start.with_timezone(&Utc), end.with_timezone(&Utc)))
        .collect();
    let reported_from = months.first().map_or(now, |month| month.0);
    let reported_until = months.last().map_or(now, |month| month.1);
    // What of the months counts, what is left of this one included.
    let service_time = CountedTime::in_period(
        source.service_hours.as_ref(),
        (reported_from, reported_until),
    );
    if let Some((report, hours)) = report.as_object_mut().zip(source.service_hours.as_ref()) {
        report.extend(hours.told());
    }

    let month_windows: Vec<(DateTime<Utc>, DateTime<Utc>, bool, f64)> = months
        .iter()
        .map(|&(start_utc, end_utc)| {
            let is_mtd = start_utc <= now && now < end_utc;
            let seconds_left = if is_mtd {
                service_time.of((now, end_utc)).num_milliseconds() as f64 / 1000.0
            } else {
                0.0
            };
            (start_utc, end_utc, is_mtd, seconds_left)
        })
        .collect();

    let includes_mtd = month_windows.iter().any(|(_, _, is_mtd, _)| *is_mtd);
    let seconds_left_in_period = month_windows
        .iter()
        .find(|(_, _, is_mtd, _)| *is_mtd)
        .map_or(0.0, |(_, _, _, left)| *left);

    let timelines = monitored_time(databases.0, &slo, (reported_from, now)).await?;
    let timelines = what_counts(timelines.into_owned(), &service_time);
    let aggregate_figures: Vec<MonthlyFigures> = if slo.sli_type.is_event_sli() {
        let counted = source
            .months(databases, &slo, &months, &service_time)
            .await?;
        counted.into_iter().map(MonthlyFigures::from).collect()
    } else {
        month_windows
            .iter()
            .map(|&(start_utc, end_utc, _, _)| {
                let month = (start_utc, end_utc);
                uptime_figures(&slo, &timelines, &slo.monitor_ids, month, now)
            })
            .collect()
    };
    let is_monitor_seconds_average = !slo.sli_type.is_event_sli()
        && slo.multi_monitor_mode == SloMultiMonitorMode::MonitorSecondsAverage;
    let months_json: Vec<Value> = month_windows
        .iter()
        .zip(&aggregate_figures)
        .map(|(&(start_utc, end_utc, is_mtd, seconds_left), &figures)| {
            let remaining = if is_monitor_seconds_average {
                seconds_left * (figures.measured_monitors.max(1) as f64)
            } else {
                seconds_left
            };
            let judged =
                judge_monthly_figures(figures, slo.target_percentage, unit, is_mtd, remaining);
            let mut row = figures_to_json(judged);
            row.insert("monthStart".to_string(), json!(iso_utc(start_utc)));
            row.insert("monthEnd".to_string(), json!(iso_utc(end_utc)));
            row.insert("isMonthToDate".to_string(), json!(is_mtd));
            Value::Object(row)
        })
        .collect();

    let summed_figures = sum_monthly_figures(&aggregate_figures);
    let mtd_measured_monitors = month_windows
        .iter()
        .zip(&aggregate_figures)
        .find(|((_, _, is_mtd, _), _)| *is_mtd)
        .map(|(_, figs)| figs.measured_monitors)
        .filter(|&count| count > 0)
        .unwrap_or(summed_figures.measured_monitors);
    let total_remaining = if is_monitor_seconds_average {
        seconds_left_in_period * (mtd_measured_monitors.max(1) as f64)
    } else {
        seconds_left_in_period
    };
    let judged_total = judge_monthly_figures(
        summed_figures,
        slo.target_percentage,
        unit,
        includes_mtd,
        total_remaining,
    );
    let mut total_obj = figures_to_json(judged_total);
    total_obj.insert("includesMonthToDate".to_string(), json!(includes_mtd));

    let monitors_json = if slo.sli_type.is_event_sli() {
        Vec::new()
    } else {
        let readable_names = read_readable_monitor_names(
            &state,
            &headers,
            &principal,
            &project_id,
            &slo.monitor_ids,
            &slo.monitor_names,
        )
        .await?;

        let mut monitor_entries: Vec<(Option<f64>, String, Value)> = Vec::new();
        for mid in &slo.monitor_ids {
            let Some(name) = readable_names.get(mid) else {
                continue;
            };
            let single_id = [mid.clone()];
            let mut per_month_figs = Vec::with_capacity(month_windows.len());
            let mut per_month_json = Vec::with_capacity(month_windows.len());
            for &(start_utc, end_utc, is_mtd, seconds_left) in &month_windows {
                let month = (start_utc, end_utc);
                let figs = uptime_figures(&slo, &timelines, &single_id, month, now);
                per_month_figs.push(figs);
                let judged =
                    judge_monthly_figures(figs, slo.target_percentage, unit, is_mtd, seconds_left);
                per_month_json.push(Value::Object(figures_to_json(judged)));
            }
            let mon_total = judge_monthly_figures(
                sum_monthly_figures(&per_month_figs),
                slo.target_percentage,
                unit,
                includes_mtd,
                seconds_left_in_period,
            );
            monitor_entries.push((
                mon_total.sli_percentage,
                name.clone(),
                json!({
                    "monitorId": mid,
                    "name": name,
                    "months": per_month_json,
                    "total": Value::Object(figures_to_json(mon_total)),
                }),
            ));
        }

        // Worst total SLI first; ties broken by name ascending (Node: buildSloMonthlyReport).
        monitor_entries.sort_by(|a, b| {
            let a_sli = a.0.unwrap_or(f64::INFINITY);
            let b_sli = b.0.unwrap_or(f64::INFINITY);
            a_sli.total_cmp(&b_sli).then_with(|| a.1.cmp(&b.1))
        });
        monitor_entries.into_iter().map(|(_, _, val)| val).collect()
    };

    report["months"] = Value::Array(months_json);
    report["total"] = Value::Object(total_obj);
    report["monitors"] = Value::Array(monitors_json);
    Ok(Json(report))
}

/// The report of an SLO that measures nothing to report on, with why
/// (`buildUnavailableSloMonthlyReport`).
fn with_nothing_to_report(mut report: Value, reason: &Unmeasurable) -> Value {
    report["months"] = json!([]);
    report["total"] = json!({
        "includesMonthToDate": false,
        "total": 0,
        "bad": 0,
        "verdict": "NoData",
    });
    report["monitors"] = json!([]);
    report["unavailableReason"] = json!(reason.name());
    report["unavailableMessage"] = json!(reason.report_message());
    report
}

pub(super) const SLO_TABLE: &str = "ServiceLevelObjective";
pub(super) const POLICY_TIER_TABLE: &str = "ServiceLevelObjectiveErrorBudgetPolicyTier";

const SLO_RECOMMENDED_POLICY_READ_REFUSAL: &str =
    "Seeing which recommended error budget policy tiers an SLO is missing takes a role that can read SLO error budget policy tiers.";

/// Loads an SLO strictly within the caller's RBAC, label, and ownership scope: on PostgreSQL it
/// is looked for as the caller first (`PgService::find_by`).
pub(super) async fn get_slo_as_caller(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    principal: &CallerPrincipal,
    project_id: &str,
    slo_id: &str,
) -> Result<Option<SloRecord>, PlatformError> {
    if !principal.may(SLO_TABLE, DatabaseRequestType::Read) {
        return Err(PlatformError::NotAuthorized(
            "You do not have permission to read Service Level Objectives.".to_string(),
        ));
    }
    let trimmed = slo_id.trim();
    if Uuid::parse_str(trimmed).is_err() {
        return Ok(None);
    }
    if let Some(pool) = state.store.pg_pool() {
        let props = headers.props()?;
        let slo_table = find_table(SLO_TABLE).ok_or_else(|| {
            PlatformError::Internal("ServiceLevelObjective schema descriptor missing.".to_string())
        })?;
        let service = dashboard_pg_service(pool, state);
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(trimmed.to_string()));
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let found = service
            .find_by(slo_table, query, Some(&select), None, 0, 1, props, false)
            .await
            .map_err(map_db_error)?;
        if found.rows.is_empty() {
            return Ok(None);
        }
    }
    state.store.get_slo(project_id, trimmed).await
}

pub(super) async fn recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        POLICY_TIER_TABLE,
        DatabaseRequestType::Read,
        SLO_RECOMMENDED_POLICY_READ_REFUSAL,
    )?;
    let slo_id = read_slo_id(&body)?.to_string();
    let slo = get_slo_as_caller(&state, &headers, &principal, &project_id, &slo_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;
    let existing = state.store.list_policy_tiers(&slo.id).await?;
    let standing = slo_recommended_policy_standing(&existing);
    let tiers: Vec<Value> = standing
        .missing_tiers
        .iter()
        .map(|t| recommended_policy_tier_to_json(t, None))
        .collect();

    Ok(Json(json!({ "tiers": tiers })))
}

pub(super) async fn bulk_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        POLICY_TIER_TABLE,
        DatabaseRequestType::Read,
        SLO_RECOMMENDED_POLICY_READ_REFUSAL,
    )?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let slo = match get_slo_as_caller(&state, &headers, &principal, &project_id, &slo_id).await
        {
            Ok(Some(slo)) => slo,
            Ok(None)
            | Err(
                PlatformError::NotAuthorized(_)
                | PlatformError::Refused {
                    code: ExceptionCode::PaymentRequiredException,
                    ..
                },
            ) => {
                results.push(refused_bulk_result(&slo_id, "tiers"));
                continue;
            }
            Err(err) => return Err(err),
        };
        let existing = state.store.list_policy_tiers(&slo.id).await?;
        let standing = slo_recommended_policy_standing(&existing);
        let (status, tiers): (&str, Vec<Value>) = match standing.state {
            SloRecommendedPolicyState::OwnPolicy => ("OwnPolicy", Vec::new()),
            SloRecommendedPolicyState::Complete => ("NothingMissing", Vec::new()),
            SloRecommendedPolicyState::None | SloRecommendedPolicyState::Partial => (
                "Missing",
                standing
                    .missing_tiers
                    .iter()
                    .map(|t| recommended_policy_tier_to_json(t, None))
                    .collect(),
            ),
        };
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "tiers": tiers,
            "message": null,
        }));
    }
    Ok(Json(json!({ "results": results })))
}

/// The most SLOs one bulk request names, as
/// SLO_RECOMMENDED_BURN_RATE_RULES_BULK_MAX_SLOS.
pub(super) const SLO_BULK_MAX_SLOS: usize = 100;
pub(super) const SLO_BULK_NO_IDS_MESSAGE: &str =
    "serviceLevelObjectiveIds must be a list of Service Level Objective IDs.";

/// The SLOs a bulk request names, as `readServiceLevelObjectiveIds` reads
/// them: a list of one to 100 SLO IDs, counted as sent, each named once -
/// trimmed, and in any case - in the order first named. Anything else is a
/// 400.
pub(super) fn read_bulk_slo_ids(body: &Value) -> Result<Vec<String>, PlatformError> {
    let no_ids = || PlatformError::BadData(SLO_BULK_NO_IDS_MESSAGE.to_string());
    let entries = body
        .get("serviceLevelObjectiveIds")
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty())
        .ok_or_else(no_ids)?;
    if entries.len() > SLO_BULK_MAX_SLOS {
        return Err(PlatformError::BadData(format!(
            "serviceLevelObjectiveIds can name at most {SLO_BULK_MAX_SLOS} SLOs. Send the rest in another request."
        )));
    }
    let mut ids: Vec<String> = Vec::with_capacity(entries.len());
    for entry in entries {
        let id = entry
            .as_str()
            .map(str::trim)
            .filter(|id| Uuid::parse_str(id).is_ok())
            .ok_or_else(no_ids)?;
        if !ids.iter().any(|seen| seen.eq_ignore_ascii_case(id)) {
            ids.push(id.to_string());
        }
    }
    Ok(ids)
}

/// A bulk result for an SLO the caller cannot find - another project's
/// included, which says nothing about it: Refused, nothing to add.
pub(super) fn refused_bulk_result(slo_id: &str, items_key: &str) -> Value {
    let mut result = json!({
        "serviceLevelObjectiveId": slo_id,
        "status": "Refused",
        "message": "Service Level Objective not found.",
    });
    result[items_key] = json!([]);
    result
}
