//! HTTP route handlers for SLO release checks, monthly reports, and recommended rules/policies.

use super::*;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::state::{
    CallerPrincipal, PlatformDomainState, SloBurnRateRuleRecord, SloErrorBudgetPolicyTierRecord,
    SloRecord, SloWindowType,
};
use crate::{
    assert_authenticated_project_principal, assert_can_write, assert_table_permission,
    PlatformError, RequestHeaders,
};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Duration, Months, NaiveDate, NaiveTime, Offset, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DatabaseRequestType, PgRow};
use ou_tz::Tz;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::HashMap;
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

pub(super) async fn release_check_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(slo_id): Path<String>,
    Query(query_params): Query<HashMap<String, String>>,
    body: Option<Json<Value>>,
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

    let mut merged = Map::new();
    for (k, v) in query_params {
        merged.insert(k, Value::String(v));
    }
    if let Some(Json(Value::Object(body_map))) = body {
        for (k, v) in body_map {
            merged.insert(k, v);
        }
    }

    let options = parse_release_check_options(&merged)?;
    let slo = state
        .store
        .get_slo(&project_id, trimmed_id)
        .await?
        .ok_or_else(|| {
            PlatformError::NotFound(
                "Service Level Objective not found. Check the SLO's ID, and that it belongs to the project you are signed in to.".to_string(),
            )
        })?;

    validate_target_percentage(slo.target_percentage)?;

    let now = state.config.now();
    let window_start = now - Duration::minutes(i64::from(options.window_in_minutes));
    let measurement = measure_slo_window(
        &slo,
        window_start,
        now,
        now,
        options.service_version.as_deref(),
    )?;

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
        "targetPercentage": slo.target_percentage,
        "windowInMinutes": options.window_in_minutes,
        "maxBurnRate": options.max_burn_rate,
        "burnRate": measurement.burn_rate,
        "sliPercentage": measurement.sli_percentage,
        "deploymentsAllowed": slo.deployments_allowed,
        "errorBudgetPolicyTier": slo.active_policy_tier_name,
        "sloStatus": slo.status,
        "checkedAt": now.to_rfc3339(),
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

pub(super) fn measure_slo_window(
    slo: &SloRecord,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    now: DateTime<Utc>,
    service_version: Option<&str>,
) -> Result<ReleaseCheckMeasurement, PlatformError> {
    if slo.sli_type.is_event_sli() {
        let ev = compute_event_sli(
            &slo.event_buckets,
            window_start,
            window_end,
            service_version,
        );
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
            timelines: &slo.monitor_timelines,
            downtime_status_ids: &slo.downtime_status_ids,
            first_measured_at: &slo.monitor_first_measured_at,
            window_start,
            window_end,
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

    let slo = state
        .store
        .get_slo(&project_id, trimmed_id)
        .await?
        .ok_or_else(|| {
            PlatformError::NotFound(
                "Service Level Objective not found. Check the SLO's ID, and that it belongs to the project you are signed in to.".to_string(),
            )
        })?;
    validate_target_percentage(slo.target_percentage)?;

    let tz = report_timezone(slo.timezone.as_deref());
    let tz_name = tz.name();
    let months = report_months(period, tz, now);
    let mut months_json = Vec::with_capacity(months.len());
    let mut sum_bad = 0.0;
    let mut sum_total = 0.0;

    for (start, end) in months {
        let win = CalendarMonthWindow {
            start_date: start.with_timezone(&Utc),
            end_date: end.with_timezone(&Utc),
            total_seconds_in_full_period: (end - start).num_milliseconds() as f64 / 1000.0,
        };
        let (bad, total, sli_pct) = if slo.sli_type.is_event_sli() {
            let ev = compute_event_sli(&slo.event_buckets, win.start_date, win.end_date, None);
            (
                ev.total_count.saturating_sub(ev.good_count) as f64,
                ev.total_count as f64,
                ev.sli_percentage.unwrap_or(100.0),
            )
        } else {
            let res = compute_time_sli(TimeSliInput {
                monitor_ids: &slo.monitor_ids,
                timelines: &slo.monitor_timelines,
                downtime_status_ids: &slo.downtime_status_ids,
                first_measured_at: &slo.monitor_first_measured_at,
                window_start: win.start_date,
                window_end: win.end_date,
                now,
                mode: slo.multi_monitor_mode,
            });
            (res.bad_seconds, res.total_seconds, res.sli_percentage)
        };
        let denominator =
            if slo.window_type == SloWindowType::CalendarMonth && !slo.sli_type.is_event_sli() {
                win.total_seconds_in_full_period
            } else {
                total
            };
        let budget = compute_error_budget(Some(bad), None, denominator, slo.target_percentage)?;
        sum_bad += bad;
        sum_total += total;
        let local_start = win.start_date.with_timezone(&tz);
        months_json.push(json!({
            "year": local_start.year(),
            "month": local_start.month(),
            "startDate": win.start_date.to_rfc3339(),
            "endDate": win.end_date.to_rfc3339(),
            "totalSecondsInFullPeriod": win.total_seconds_in_full_period,
            "sliPercentage": sli_pct,
            "sliDisplayPercentage": round_for_display(sli_pct, 3),
            "budgetRemainingPercentage": budget.budget_remaining_percentage,
            "met": sli_pct >= slo.target_percentage,
        }));
    }

    let overall_sli = if sum_total > 0.0 {
        ((sum_total - sum_bad) / sum_total) * 100.0
    } else {
        100.0
    };
    let monitors: Vec<Value> = slo
        .monitor_ids
        .iter()
        .map(|mid| {
            json!({
                "monitorId": mid,
                "name": slo.monitor_names.get(mid).map(String::as_str).unwrap_or(""),
            })
        })
        .collect();

    Ok(Json(json!({
        "sloId": slo.id,
        "sloName": slo.name,
        "targetPercentage": slo.target_percentage,
        "timezone": tz_name,
        "months": months_json,
        "total": {
            "bad": sum_bad,
            "total": sum_total,
            "sliPercentage": overall_sli,
            "sliDisplayPercentage": round_for_display(overall_sli, 3),
        },
        "monitors": monitors,
    })))
}

const SLO_TABLE: &str = "ServiceLevelObjective";
const BURN_RATE_RULE_TABLE: &str = "ServiceLevelObjectiveBurnRateRule";
const POLICY_TIER_TABLE: &str = "ServiceLevelObjectiveErrorBudgetPolicyTier";

const SLO_RECOMMENDED_RULES_READ_REFUSAL: &str =
    "Seeing which recommended burn rate rules an SLO is missing takes a role that can read SLO burn rate rules.";
const SLO_RECOMMENDED_RULES_CREATE_REFUSAL: &str =
    "Adding recommended burn rate rules takes a role that can create SLO burn rate rules.";
const SLO_RECOMMENDED_POLICY_READ_REFUSAL: &str =
    "Seeing which recommended error budget policy tiers an SLO is missing takes a role that can read SLO error budget policy tiers.";
const SLO_RECOMMENDED_POLICY_CREATE_REFUSAL: &str =
    "Using the recommended error budget policy takes a role that can create SLO error budget policy tiers.";

/// Loads an SLO strictly within the caller's RBAC, label, and ownership scope.
/// When backed by PostgreSQL, verifies visibility via non-root `PgService::find_by` on
/// `ServiceLevelObjective`, and on write routes (`write_child_table.is_some()`) also enforces
/// `PgService::check_caller_may_create` on the target child table (`@OwnedThrough` + label scope).
async fn get_slo_as_caller(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    principal: &CallerPrincipal,
    project_id: &str,
    slo_id: &str,
    write_child_table: Option<&str>,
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
        if let Some(child_table_name) = write_child_table {
            let child_table = find_table(child_table_name).ok_or_else(|| {
                PlatformError::Internal(format!("{child_table_name} schema descriptor missing."))
            })?;
            let mut probe_row = PgRow::new();
            probe_row.insert(
                "projectId".to_string(),
                Value::String(project_id.to_string()),
            );
            probe_row.insert(
                "serviceLevelObjectiveId".to_string(),
                Value::String(trimmed.to_string()),
            );
            service
                .check_caller_may_create(child_table, probe_row, props)
                .await
                .map_err(map_db_error)?;
        }
    }
    state.store.get_slo(project_id, trimmed).await
}

/// Looks up the project's most-severe and least-severe non-archived `AlertSeverity` names
/// matching Node's `pickSloRecommendedAlertSeverities`.
async fn lookup_recommended_alert_severity_names(
    state: &PlatformDomainState,
    project_id: &str,
) -> Result<(Option<String>, Option<String>), PlatformError> {
    let (Some(pool), Ok(project_uuid)) =
        (state.store.pg_pool(), Uuid::parse_str(project_id.trim()))
    else {
        return Ok((None, None));
    };
    let rows = sqlx::query(
        r#"SELECT "name", "order"
           FROM "AlertSeverity"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY "order" ASC NULLS LAST, "createdAt" ASC"#,
    )
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(|err| {
        PlatformError::Internal(format!("Failed reading project alert severities: {err}"))
    })?;
    let mut most_severe: Option<String> = None;
    let mut least_severe_ordered: Option<String> = None;
    for row in rows {
        let name: Option<String> = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let order: Option<i16> = row.try_get::<Option<i16>, _>("order").ok().flatten();
        if most_severe.is_none() {
            most_severe.clone_from(&name);
        }
        if order.is_some() {
            least_severe_ordered = name;
        }
    }
    let least_severe = least_severe_ordered.or_else(|| most_severe.clone());
    Ok((most_severe, least_severe))
}

fn severity_name_for_rule<'a>(
    rule: &RecommendedBurnRateRule,
    most_severe: Option<&'a str>,
    least_severe: Option<&'a str>,
) -> Option<&'a str> {
    if rule.alert_severity == "LeastSevere" {
        least_severe
    } else {
        most_severe
    }
}

pub(super) async fn recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        BURN_RATE_RULE_TABLE,
        DatabaseRequestType::Read,
        SLO_RECOMMENDED_RULES_READ_REFUSAL,
    )?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = get_slo_as_caller(&state, &headers, &principal, &project_id, &slo_id, None)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;
    let existing = state.store.list_burn_rate_rules(&slo.id).await?;
    let missing = missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing);
    let (most_sev, least_sev) =
        lookup_recommended_alert_severity_names(&state, &project_id).await?;
    let rules: Vec<Value> = missing
        .iter()
        .map(|r| {
            let sev_name = severity_name_for_rule(r, most_sev.as_deref(), least_sev.as_deref());
            recommended_burn_rate_rule_to_json(r, sev_name, None)
        })
        .collect();

    Ok(Json(json!({ "rules": rules })))
}

pub(super) async fn add_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state.assert_product_is_on(ProductKey::Slos).await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        BURN_RATE_RULE_TABLE,
        DatabaseRequestType::Create,
        SLO_RECOMMENDED_RULES_CREATE_REFUSAL,
    )?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = get_slo_as_caller(
        &state,
        &headers,
        &principal,
        &project_id,
        &slo_id,
        Some(BURN_RATE_RULE_TABLE),
    )
    .await?
    .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;

    let existing = state.store.list_burn_rate_rules(&slo.id).await?;
    let missing = missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing);
    let (most_sev, least_sev) =
        lookup_recommended_alert_severity_names(&state, &project_id).await?;
    let mut created_records = Vec::with_capacity(missing.len());
    let mut rules_json = Vec::with_capacity(missing.len());
    for r in missing {
        let id = Uuid::new_v4().to_string();
        let sev_name = severity_name_for_rule(&r, most_sev.as_deref(), least_sev.as_deref());
        rules_json.push(recommended_burn_rate_rule_to_json(&r, sev_name, Some(&id)));
        created_records.push(SloBurnRateRuleRecord {
            id,
            slo_id: slo.id.clone(),
            project_id: project_id.clone(),
            name: r.name,
            budget_percentage: r.budget_percentage,
            burn_rate_threshold: r.burn_rate_threshold,
            long_window_in_minutes: r.long_window_in_minutes,
            short_window_in_minutes: r.short_window_in_minutes,
            refire_suppression_minutes: r.refire_suppression_minutes,
            alert_severity: r.alert_severity,
            is_enabled: true,
        });
    }
    if !created_records.is_empty() {
        state.store.add_burn_rate_rules(created_records).await?;
    }

    Ok(Json(json!({ "rules": rules_json })))
}

pub(super) async fn bulk_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        BURN_RATE_RULE_TABLE,
        DatabaseRequestType::Read,
        SLO_RECOMMENDED_RULES_READ_REFUSAL,
    )?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let (most_sev, least_sev) =
        lookup_recommended_alert_severity_names(&state, &project_id).await?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let slo = match get_slo_as_caller(&state, &headers, &principal, &project_id, &slo_id, None)
            .await
        {
            Ok(Some(slo)) => slo,
            Ok(None) | Err(PlatformError::NotAuthorized(_)) => {
                results.push(refused_bulk_result(&slo_id, "rules"));
                continue;
            }
            Err(err) => return Err(err),
        };
        let existing = state.store.list_burn_rate_rules(&slo.id).await?;
        let missing =
            missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing);
        let status = if missing.is_empty() {
            "NothingMissing"
        } else {
            "Missing"
        };
        let rules: Vec<Value> = missing
            .iter()
            .map(|r| {
                let sev_name = severity_name_for_rule(r, most_sev.as_deref(), least_sev.as_deref());
                recommended_burn_rate_rule_to_json(r, sev_name, None)
            })
            .collect();
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "rules": rules,
            "message": null,
        }));
    }
    Ok(Json(json!({ "results": results })))
}

pub(super) async fn bulk_add_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state.assert_product_is_on(ProductKey::Slos).await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        BURN_RATE_RULE_TABLE,
        DatabaseRequestType::Create,
        SLO_RECOMMENDED_RULES_CREATE_REFUSAL,
    )?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let (most_sev, least_sev) =
        lookup_recommended_alert_severity_names(&state, &project_id).await?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let slo = match get_slo_as_caller(
            &state,
            &headers,
            &principal,
            &project_id,
            &slo_id,
            Some(BURN_RATE_RULE_TABLE),
        )
        .await
        {
            Ok(Some(slo)) => slo,
            Ok(None) | Err(PlatformError::NotAuthorized(_)) => {
                results.push(refused_bulk_result(&slo_id, "rules"));
                continue;
            }
            Err(err) => return Err(err),
        };
        let existing = state.store.list_burn_rate_rules(&slo.id).await?;
        let missing =
            missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing);
        let mut created_records = Vec::with_capacity(missing.len());
        let mut rules_json = Vec::with_capacity(missing.len());
        for r in missing {
            let id = Uuid::new_v4().to_string();
            let sev_name = severity_name_for_rule(&r, most_sev.as_deref(), least_sev.as_deref());
            rules_json.push(recommended_burn_rate_rule_to_json(&r, sev_name, Some(&id)));
            created_records.push(SloBurnRateRuleRecord {
                id,
                slo_id: slo.id.clone(),
                project_id: project_id.clone(),
                name: r.name,
                budget_percentage: r.budget_percentage,
                burn_rate_threshold: r.burn_rate_threshold,
                long_window_in_minutes: r.long_window_in_minutes,
                short_window_in_minutes: r.short_window_in_minutes,
                refire_suppression_minutes: r.refire_suppression_minutes,
                alert_severity: r.alert_severity,
                is_enabled: true,
            });
        }
        let status = if created_records.is_empty() {
            "NothingMissing"
        } else {
            "Added"
        };
        if !created_records.is_empty() {
            state.store.add_burn_rate_rules(created_records).await?;
        }
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "rules": rules_json,
            "message": null,
        }));
    }
    Ok(Json(json!({ "results": results })))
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
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = get_slo_as_caller(&state, &headers, &principal, &project_id, &slo_id, None)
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

pub(super) async fn add_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state.assert_product_is_on(ProductKey::Slos).await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        POLICY_TIER_TABLE,
        DatabaseRequestType::Create,
        SLO_RECOMMENDED_POLICY_CREATE_REFUSAL,
    )?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = get_slo_as_caller(
        &state,
        &headers,
        &principal,
        &project_id,
        &slo_id,
        Some(POLICY_TIER_TABLE),
    )
    .await?
    .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;

    let existing = state.store.list_policy_tiers(&slo.id).await?;
    let standing = slo_recommended_policy_standing(&existing);
    let mut created_records = Vec::with_capacity(standing.missing_tiers.len());
    let mut tiers_json = Vec::with_capacity(standing.missing_tiers.len());
    for t in standing.missing_tiers {
        let id = Uuid::new_v4().to_string();
        tiers_json.push(recommended_policy_tier_to_json(&t, Some(&id)));
        created_records.push(SloErrorBudgetPolicyTierRecord {
            id,
            slo_id: slo.id.clone(),
            project_id: project_id.clone(),
            name: t.name,
            threshold_percentage: t.threshold_percentage,
            what_we_do: t.what_we_do,
            freezes_deployments: t.freezes_deployments,
        });
    }
    if !created_records.is_empty() {
        state.store.add_policy_tiers(created_records).await?;
    }

    Ok(Json(json!({ "tiers": tiers_json })))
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
        let slo = match get_slo_as_caller(&state, &headers, &principal, &project_id, &slo_id, None)
            .await
        {
            Ok(Some(slo)) => slo,
            Ok(None) | Err(PlatformError::NotAuthorized(_)) => {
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

pub(super) async fn bulk_add_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state.assert_product_is_on(ProductKey::Slos).await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        POLICY_TIER_TABLE,
        DatabaseRequestType::Create,
        SLO_RECOMMENDED_POLICY_CREATE_REFUSAL,
    )?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let slo = match get_slo_as_caller(
            &state,
            &headers,
            &principal,
            &project_id,
            &slo_id,
            Some(POLICY_TIER_TABLE),
        )
        .await
        {
            Ok(Some(slo)) => slo,
            Ok(None) | Err(PlatformError::NotAuthorized(_)) => {
                results.push(refused_bulk_result(&slo_id, "tiers"));
                continue;
            }
            Err(err) => return Err(err),
        };
        let existing = state.store.list_policy_tiers(&slo.id).await?;
        let standing = slo_recommended_policy_standing(&existing);
        if !is_slo_recommended_policy_offered(standing.state) {
            let status = if standing.state == SloRecommendedPolicyState::OwnPolicy {
                "OwnPolicy"
            } else {
                "NothingMissing"
            };
            results.push(json!({
                "serviceLevelObjectiveId": slo_id,
                "status": status,
                "tiers": [],
                "message": null,
            }));
            continue;
        }
        let mut created_records = Vec::with_capacity(standing.missing_tiers.len());
        let mut tiers_json = Vec::with_capacity(standing.missing_tiers.len());
        for t in standing.missing_tiers {
            let id = Uuid::new_v4().to_string();
            tiers_json.push(recommended_policy_tier_to_json(&t, Some(&id)));
            created_records.push(SloErrorBudgetPolicyTierRecord {
                id,
                slo_id: slo.id.clone(),
                project_id: project_id.clone(),
                name: t.name,
                threshold_percentage: t.threshold_percentage,
                what_we_do: t.what_we_do,
                freezes_deployments: t.freezes_deployments,
            });
        }
        let status = if created_records.is_empty() {
            "NothingMissing"
        } else {
            "Added"
        };
        if !created_records.is_empty() {
            state.store.add_policy_tiers(created_records).await?;
        }
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "tiers": tiers_json,
            "message": null,
        }));
    }
    Ok(Json(json!({ "results": results })))
}

pub(super) fn required_body_string(body: &Value, key: &str) -> Result<String, PlatformError> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| PlatformError::BadData(format!("{key} is required.")))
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
