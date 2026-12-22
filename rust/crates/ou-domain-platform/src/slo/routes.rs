//! HTTP route handlers for SLO release checks, monthly reports, and recommended rules/policies.

use super::*;
use crate::state::{
    PlatformDomainState, SloBurnRateRuleRecord, SloErrorBudgetPolicyTierRecord, SloRecord,
    SloWindowType,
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
use ou_db_pg::DatabaseRequestType;
use ou_tz::Tz;
use serde_json::{json, Map, Value};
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

pub(super) async fn recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = state
        .store
        .get_slo(&project_id, &slo_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;
    let existing = state.store.list_burn_rate_rules(&slo.id).await?;
    let recommended = recommended_burn_rate_rules(slo.window_type, slo.window_days);
    let missing = missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing);

    Ok(Json(json!({
        "serviceLevelObjectiveId": slo.id,
        "recommended": recommended,
        "missing": missing,
        "existingCount": existing.len(),
    })))
}

pub(super) async fn add_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state.assert_product_is_on(ProductKey::Slos).await?;
    assert_can_write(&principal)?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = state
        .store
        .get_slo(&project_id, &slo_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;

    let existing = state.store.list_burn_rate_rules(&slo.id).await?;
    let missing = missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing);
    let created: Vec<SloBurnRateRuleRecord> = missing
        .into_iter()
        .map(|r| SloBurnRateRuleRecord {
            id: Uuid::new_v4().to_string(),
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
        })
        .collect();
    let added_count = created.len();
    state.store.add_burn_rate_rules(created.clone()).await?;

    Ok(Json(json!({
        "serviceLevelObjectiveId": slo.id,
        "addedCount": added_count,
        "added": created,
    })))
}

pub(super) async fn bulk_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let Some(slo) = state.store.get_slo(&project_id, &slo_id).await? else {
            results.push(refused_bulk_result(&slo_id, "rules"));
            continue;
        };
        let existing = state.store.list_burn_rate_rules(&slo.id).await?;
        let missing =
            missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing);
        let status = if missing.is_empty() {
            "NothingMissing"
        } else {
            "Missing"
        };
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "rules": missing,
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
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let Some(slo) = state.store.get_slo(&project_id, &slo_id).await? else {
            results.push(refused_bulk_result(&slo_id, "rules"));
            continue;
        };
        let existing = state.store.list_burn_rate_rules(&slo.id).await?;
        let created: Vec<SloBurnRateRuleRecord> =
            missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing)
                .into_iter()
                .map(|r| SloBurnRateRuleRecord {
                    id: Uuid::new_v4().to_string(),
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
                })
                .collect();
        let status = if created.is_empty() {
            "NothingMissing"
        } else {
            "Added"
        };
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "rules": created,
            "message": null,
        }));
        state.store.add_burn_rate_rules(created).await?;
    }
    Ok(Json(json!({ "results": results })))
}

pub(super) async fn recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = state
        .store
        .get_slo(&project_id, &slo_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;
    let existing = state.store.list_policy_tiers(&slo.id).await?;
    let recommended = recommended_policy_tiers();
    let missing = missing_recommended_policy_tiers(&existing);

    Ok(Json(json!({
        "serviceLevelObjectiveId": slo.id,
        "recommended": recommended,
        "missing": missing,
        "existingCount": existing.len(),
    })))
}

pub(super) async fn add_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state.assert_product_is_on(ProductKey::Slos).await?;
    assert_can_write(&principal)?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = state
        .store
        .get_slo(&project_id, &slo_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;

    let existing = state.store.list_policy_tiers(&slo.id).await?;
    let missing = missing_recommended_policy_tiers(&existing);
    let created: Vec<SloErrorBudgetPolicyTierRecord> = missing
        .into_iter()
        .map(|t| SloErrorBudgetPolicyTierRecord {
            id: Uuid::new_v4().to_string(),
            slo_id: slo.id.clone(),
            project_id: project_id.clone(),
            name: t.name,
            threshold_percentage: t.threshold_percentage,
            what_we_do: t.what_we_do,
            freezes_deployments: t.freezes_deployments,
        })
        .collect();
    let added_count = created.len();
    state.store.add_policy_tiers(created.clone()).await?;

    Ok(Json(json!({
        "serviceLevelObjectiveId": slo.id,
        "addedCount": added_count,
        "added": created,
    })))
}

pub(super) async fn bulk_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let Some(slo) = state.store.get_slo(&project_id, &slo_id).await? else {
            results.push(refused_bulk_result(&slo_id, "tiers"));
            continue;
        };
        let existing = state.store.list_policy_tiers(&slo.id).await?;
        let missing = missing_recommended_policy_tiers(&existing);
        let status = if missing.is_empty() {
            "NothingMissing"
        } else {
            "Missing"
        };
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "tiers": missing,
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
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let Some(slo) = state.store.get_slo(&project_id, &slo_id).await? else {
            results.push(refused_bulk_result(&slo_id, "tiers"));
            continue;
        };
        let existing = state.store.list_policy_tiers(&slo.id).await?;
        let created: Vec<SloErrorBudgetPolicyTierRecord> =
            missing_recommended_policy_tiers(&existing)
                .into_iter()
                .map(|t| SloErrorBudgetPolicyTierRecord {
                    id: Uuid::new_v4().to_string(),
                    slo_id: slo.id.clone(),
                    project_id: project_id.clone(),
                    name: t.name,
                    threshold_percentage: t.threshold_percentage,
                    what_we_do: t.what_we_do,
                    freezes_deployments: t.freezes_deployments,
                })
                .collect();
        let status = if created.is_empty() {
            "NothingMissing"
        } else {
            "Added"
        };
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "tiers": created,
            "message": null,
        }));
        state.store.add_policy_tiers(created).await?;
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
