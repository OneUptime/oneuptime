//! SecurityCaseAPI overview, incident declaration, AI triage/response, and evidence handlers.

use super::*;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::file_response::attachment_response;
use crate::security_case_incident_links::{
    declare_incident_for_case, DeclareIncidentError, DeclareIncidentForCase,
};
use crate::security_case_ingest::SOURCE_DETECTION_RULE;
use crate::security_data_hooks::security_case::RUN_PLAYBOOK_JOB_NAME;
use crate::state::{PlatformDomainState, StoredFile};
use crate::{
    assert_authenticated_project_principal, assert_can_write, assert_table_permission,
    caller_reads_in_project, PlatformError, RequestHeaders,
};
use axum::extract::{Path, State};
use axum::response::Response;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_config::EnvSource;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::workspace_messaging::{NotPortedWorkspaceMessaging, WorkspaceMessaging};
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, PgHookRegistry, PgService, PgServiceConfig,
    RbacEngine, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Exact 404 message returned by `GET /security-case-evidence/file/{projectId}/{evidenceId}`
/// (`SecurityCaseEvidenceAPI.EVIDENCE_FILE_NOT_FOUND_MESSAGE`).
const EVIDENCE_FILE_NOT_FOUND_MESSAGE: &str = "Evidence not found";

struct OverviewTaxonomy {
    open_status_ids: HashSet<String>,
    critical_priority_ids: HashSet<String>,
    high_priority_ids: HashSet<String>,
    open_by_status: BTreeMap<String, u64>,
    open_by_priority: BTreeMap<String, u64>,
    statuses_json: Vec<Value>,
    priorities_json: Vec<Value>,
}

async fn load_overview_taxonomy(
    pool: &PgPool,
    project_uuid: Uuid,
) -> Result<OverviewTaxonomy, PlatformError> {
    let status_rows = sqlx::query(
        r#"SELECT "_id", "name", "slug", "color", "order",
                  "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus"
           FROM "SecurityCaseStatus"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = FALSE
           ORDER BY "order" ASC, "_id" ASC"#,
    )
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let priority_rows = sqlx::query(
        r#"SELECT "_id", "name", "slug", "color", "order",
                  "isCriticalPriority", "isHighPriority", "isMediumPriority",
                  "isLowPriority", "isInformationalPriority"
           FROM "SecurityCasePriority"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = FALSE
           ORDER BY "order" ASC, "_id" ASC"#,
    )
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let mut open_status_ids = HashSet::new();
    let mut critical_priority_ids = HashSet::new();
    let mut high_priority_ids = HashSet::new();
    let mut open_by_status: BTreeMap<String, u64> = BTreeMap::new();
    let mut open_by_priority: BTreeMap<String, u64> = BTreeMap::new();
    let mut statuses_json = Vec::with_capacity(status_rows.len());
    let mut priorities_json = Vec::with_capacity(priority_rows.len());

    for r in &status_rows {
        let sid: Uuid = r
            .try_get("_id")
            .map_err(|e| PlatformError::Internal(e.to_string()))?;
        let sid_str = sid.to_string();
        let is_closed: bool = r.try_get("isClosedStatus").unwrap_or(false);
        if !is_closed {
            open_status_ids.insert(sid_str.clone());
            open_by_status.insert(sid_str.clone(), 0);
        }
        statuses_json.push(json!({
            "_id": sid_str,
            "name": r.try_get::<String, _>("name").unwrap_or_default(),
            "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
            "color": r.try_get::<String, _>("color").unwrap_or_else(|_| "#3b82f6".to_string()),
            "order": r.try_get::<i16, _>("order").unwrap_or(0),
            "isNewStatus": r.try_get::<bool, _>("isNewStatus").unwrap_or(false),
            "isAcknowledgedStatus": r.try_get::<bool, _>("isAcknowledgedStatus").unwrap_or(false),
            "isContainedStatus": r.try_get::<bool, _>("isContainedStatus").unwrap_or(false),
            "isClosedStatus": is_closed,
        }));
    }

    for r in &priority_rows {
        let pid: Uuid = r
            .try_get("_id")
            .map_err(|e| PlatformError::Internal(e.to_string()))?;
        let pid_str = pid.to_string();
        let is_crit: bool = r.try_get("isCriticalPriority").unwrap_or(false);
        let is_high: bool = r.try_get("isHighPriority").unwrap_or(false);
        if is_crit {
            critical_priority_ids.insert(pid_str.clone());
        }
        if is_high {
            high_priority_ids.insert(pid_str.clone());
        }
        open_by_priority.insert(pid_str.clone(), 0);
        priorities_json.push(json!({
            "_id": pid_str,
            "name": r.try_get::<String, _>("name").unwrap_or_default(),
            "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
            "color": r.try_get::<String, _>("color").unwrap_or_else(|_| "#f59e0b".to_string()),
            "order": r.try_get::<i16, _>("order").unwrap_or(0),
            "isCriticalPriority": is_crit,
            "isHighPriority": is_high,
            "isMediumPriority": r.try_get::<bool, _>("isMediumPriority").unwrap_or(false),
            "isLowPriority": r.try_get::<bool, _>("isLowPriority").unwrap_or(false),
            "isInformationalPriority": r.try_get::<bool, _>("isInformationalPriority").unwrap_or(false),
        }));
    }

    Ok(OverviewTaxonomy {
        open_status_ids,
        critical_priority_ids,
        high_priority_ids,
        open_by_status,
        open_by_priority,
        statuses_json,
        priorities_json,
    })
}

struct OverviewCaseStats {
    total_cases: usize,
    open_cases_count: u64,
    unassigned_open: u64,
    my_open: u64,
    critical_open: u64,
    high_open: u64,
    cases_opened_in_window: u64,
    cases_closed_in_window: u64,
    verdicts_in_window: BTreeMap<String, u64>,
    ack_mins: Vec<f64>,
    contain_mins: Vec<f64>,
    close_mins: Vec<f64>,
    tactic_counts: BTreeMap<String, u64>,
    cases_per_day: BTreeMap<String, (u64, BTreeMap<String, u64>)>,
    ai_took_count: u64,
    ai_closed_count: u64,
}

async fn load_overview_case_stats(
    pool: &PgPool,
    project_uuid: Uuid,
    caller_user_id: Option<&str>,
    now: DateTime<Utc>,
    case_window_start: DateTime<Utc>,
    case_day_keys: &[String],
    taxonomy: &mut OverviewTaxonomy,
) -> Result<OverviewCaseStats, PlatformError> {
    let case_rows = sqlx::query(
        r#"SELECT "_id", "createdAt", "securityCaseStatusId", "securityCasePriorityId",
                  "verdict", "assignedToUserId", "assignedToTeamId",
                  "acknowledgedAt", "containedAt", "closedAt", "mitreTactics",
                  "aiTookCaseAt", "aiClosedAt"
           FROM "SecurityCase"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 5000"#,
    )
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let mut stats = OverviewCaseStats {
        total_cases: case_rows.len(),
        open_cases_count: 0,
        unassigned_open: 0,
        my_open: 0,
        critical_open: 0,
        high_open: 0,
        cases_opened_in_window: 0,
        cases_closed_in_window: 0,
        verdicts_in_window: BTreeMap::new(),
        ack_mins: Vec::new(),
        contain_mins: Vec::new(),
        close_mins: Vec::new(),
        tactic_counts: BTreeMap::new(),
        cases_per_day: case_day_keys
            .iter()
            .map(|d| (d.clone(), (0u64, BTreeMap::new())))
            .collect(),
        ai_took_count: 0,
        ai_closed_count: 0,
    };

    for r in &case_rows {
        let created_at: DateTime<Utc> = r.try_get("createdAt").unwrap_or(now);
        let st_id: String = r
            .try_get::<Uuid, _>("securityCaseStatusId")
            .map(|u| u.to_string())
            .unwrap_or_default();
        let pr_id: String = r
            .try_get::<Uuid, _>("securityCasePriorityId")
            .map(|u| u.to_string())
            .unwrap_or_default();
        let assigned_user: Option<String> = r
            .try_get::<Option<Uuid>, _>("assignedToUserId")
            .ok()
            .flatten()
            .map(|u| u.to_string());
        let assigned_team: Option<Uuid> = r
            .try_get::<Option<Uuid>, _>("assignedToTeamId")
            .ok()
            .flatten();
        let ack_at: Option<DateTime<Utc>> = r.try_get("acknowledgedAt").ok().flatten();
        let contain_at: Option<DateTime<Utc>> = r.try_get("containedAt").ok().flatten();
        let closed_at: Option<DateTime<Utc>> = r.try_get("closedAt").ok().flatten();
        let verdict: Option<String> = r.try_get("verdict").ok().flatten();
        let ai_took: Option<DateTime<Utc>> = r.try_get("aiTookCaseAt").ok().flatten();
        let ai_closed: Option<DateTime<Utc>> = r.try_get("aiClosedAt").ok().flatten();

        let is_open = closed_at.is_none()
            && (taxonomy.open_status_ids.is_empty() || taxonomy.open_status_ids.contains(&st_id));
        if is_open {
            stats.open_cases_count += 1;
            if assigned_user.is_none() && assigned_team.is_none() {
                stats.unassigned_open += 1;
            }
            if caller_user_id.is_some() && assigned_user.as_deref() == caller_user_id {
                stats.my_open += 1;
            }
            *taxonomy.open_by_status.entry(st_id.clone()).or_insert(0) += 1;
            *taxonomy.open_by_priority.entry(pr_id.clone()).or_insert(0) += 1;
            if taxonomy.critical_priority_ids.contains(&pr_id) {
                stats.critical_open += 1;
            } else if taxonomy.high_priority_ids.contains(&pr_id) {
                stats.high_open += 1;
            }
        }

        if created_at >= case_window_start {
            stats.cases_opened_in_window += 1;
            if closed_at.is_some() {
                stats.cases_closed_in_window += 1;
            }
            if let Some(v) = verdict.filter(|s| !s.trim().is_empty()) {
                *stats.verdicts_in_window.entry(v).or_insert(0) += 1;
            }
            if let Some(a) = ack_at {
                stats
                    .ack_mins
                    .push(((a - created_at).num_milliseconds().max(0) as f64) / 60_000.0);
            }
            if let Some(c) = contain_at {
                stats
                    .contain_mins
                    .push(((c - created_at).num_milliseconds().max(0) as f64) / 60_000.0);
            }
            if let Some(cl) = closed_at {
                stats
                    .close_mins
                    .push(((cl - created_at).num_milliseconds().max(0) as f64) / 60_000.0);
            }
            if ai_took.is_some() {
                stats.ai_took_count += 1;
            }
            if ai_closed.is_some() {
                stats.ai_closed_count += 1;
            }
            let day = created_at.format("%Y-%m-%d").to_string();
            if let Some(entry) = stats.cases_per_day.get_mut(&day) {
                entry.0 += 1;
                *entry.1.entry(pr_id.clone()).or_insert(0) += 1;
            }
            if let Ok(Some(Value::Array(tactics))) = r.try_get::<Option<Value>, _>("mitreTactics") {
                for t in tactics
                    .into_iter()
                    .filter_map(|v| v.as_str().map(String::from))
                {
                    *stats.tactic_counts.entry(t).or_insert(0) += 1;
                }
            }
        }
    }

    Ok(stats)
}

struct PgSecurityCaseOverviewInput<'a> {
    pool: &'a PgPool,
    project_id: &'a str,
    project_uuid: Uuid,
    caller_user_id: Option<&'a str>,
    now: DateTime<Utc>,
    case_window_days: i64,
    detection_window_days: i64,
    case_day_keys: &'a [String],
    detection_day_keys: &'a [String],
}

async fn load_pg_security_case_overview(
    input: &PgSecurityCaseOverviewInput<'_>,
) -> Result<Value, PlatformError> {
    let pool = input.pool;
    let project_id = input.project_id;
    let project_uuid = input.project_uuid;
    let caller_user_id = input.caller_user_id;
    let now = input.now;
    let case_window_days = input.case_window_days;
    let detection_window_days = input.detection_window_days;
    let case_day_keys = input.case_day_keys;
    let detection_day_keys = input.detection_day_keys;
    let case_window_start = now - Duration::days(case_window_days - 1);
    let detection_window_start = now - Duration::days(detection_window_days - 1);

    let mut taxonomy = load_overview_taxonomy(pool, project_uuid).await?;
    let stats = load_overview_case_stats(
        pool,
        project_uuid,
        caller_user_id,
        now,
        case_window_start,
        case_day_keys,
        &mut taxonomy,
    )
    .await?;

    let det_rows = sqlx::query(
        r#"SELECT "firstSeenAt", "createdAt", "source", "ruleName", "detectionRuleId"
           FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND COALESCE("firstSeenAt", "createdAt") >= $2
           ORDER BY COALESCE("firstSeenAt", "createdAt") DESC
           LIMIT 5000"#,
    )
    .bind(project_uuid)
    .bind(detection_window_start)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut det_per_day: BTreeMap<String, (u64, BTreeMap<String, u64>)> = detection_day_keys
        .iter()
        .map(|d| (d.clone(), (0u64, BTreeMap::new())))
        .collect();
    let mut rule_counts: BTreeMap<String, (String, Option<String>, u64)> = BTreeMap::new();
    for d in &det_rows {
        let ts: DateTime<Utc> = d
            .try_get::<Option<DateTime<Utc>>, _>("firstSeenAt")
            .ok()
            .flatten()
            .or_else(|| d.try_get::<DateTime<Utc>, _>("createdAt").ok())
            .unwrap_or(now);
        let src = normalize_overview_detection_source(
            d.try_get::<Option<String>, _>("source").ok().flatten(),
        );
        let day = ts.format("%Y-%m-%d").to_string();
        if let Some(bucket) = det_per_day.get_mut(&day) {
            bucket.0 += 1;
            *bucket.1.entry(src).or_insert(0) += 1;
        }
        if let Ok(Some(rname)) = d.try_get::<Option<String>, _>("ruleName") {
            let trimmed = rname.trim();
            if !trimmed.is_empty() {
                let rid = d
                    .try_get::<Option<Uuid>, _>("detectionRuleId")
                    .ok()
                    .flatten()
                    .map(|u| u.to_string());
                let key = rid.clone().unwrap_or_else(|| format!("name:{trimmed}"));
                let entry = rule_counts
                    .entry(key)
                    .or_insert_with(|| (trimmed.to_string(), rid, 0));
                entry.2 += 1;
            }
        }
    }

    let waiting_runs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityPlaybookRun"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "status" = 'Waiting for Approval'"#,
    )
    .bind(project_uuid)
    .fetch_one(pool)
    .await
    .unwrap_or(0);

    let risk_rows = sqlx::query(
        r#"SELECT "entityType", "entityValue", "riskScore", "contributorCount"
           FROM "SecurityEntityRisk"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "riskScore" > 0
           ORDER BY "riskScore" DESC, "updatedAt" DESC
           LIMIT 10"#,
    )
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let riskiest: Vec<Value> = risk_rows
        .iter()
        .map(|r| {
            json!({
                "entityType": r.try_get::<String, _>("entityType").unwrap_or_default(),
                "entityValue": r.try_get::<String, _>("entityValue").unwrap_or_default(),
                "riskScore": r.try_get::<i32, _>("riskScore").unwrap_or(0),
                "contributorCount": r.try_get::<i32, _>("contributorCount").unwrap_or(0),
            })
        })
        .collect();

    let mean = |vals: &[f64]| -> Option<f64> {
        if vals.is_empty() {
            None
        } else {
            Some(vals.iter().sum::<f64>() / vals.len() as f64)
        }
    };

    let mut top_rules: Vec<Value> = rule_counts
        .into_values()
        .map(|(rule_name, rid, count)| {
            json!({ "ruleName": rule_name, "detectionRuleId": rid, "count": count })
        })
        .collect();
    top_rules.sort_by(|a, b| {
        let cb = b.get("count").and_then(Value::as_u64).unwrap_or(0);
        let ca = a.get("count").and_then(Value::as_u64).unwrap_or(0);
        cb.cmp(&ca)
    });
    top_rules.truncate(10);

    let mut top_tactics: Vec<Value> = stats
        .tactic_counts
        .into_iter()
        .map(|(tactic_id, count)| json!({ "tacticId": tactic_id, "count": count }))
        .collect();
    top_tactics.sort_by(|a, b| {
        let cb = b.get("count").and_then(Value::as_u64).unwrap_or(0);
        let ca = a.get("count").and_then(Value::as_u64).unwrap_or(0);
        cb.cmp(&ca)
    });
    top_tactics.truncate(10);

    let cases_opened_per_day: Vec<Value> = case_day_keys
        .iter()
        .map(|d| {
            let (total, by_key) = stats.cases_per_day.get(d).cloned().unwrap_or_default();
            json!({ "day": d, "total": total, "byKey": by_key })
        })
        .collect();
    let detections_per_day: Vec<Value> = detection_day_keys
        .iter()
        .map(|d| {
            let (total, by_key) = det_per_day.get(d).cloned().unwrap_or_default();
            json!({ "day": d, "total": total, "byKey": by_key })
        })
        .collect();

    Ok(json!({
        "projectId": project_id,
        "generatedAt": now.to_rfc3339(),
        "caseWindowInDays": case_window_days,
        "detectionWindowInDays": detection_window_days,
        "myOpenCases": stats.my_open,
        "runsWaitingForApproval": waiting_runs,
        "isTruncated": stats.total_cases >= 5000 || det_rows.len() >= 5000,
        "totalCases": stats.total_cases,
        "metrics": {
            "openCases": stats.open_cases_count,
            "unassignedOpenCases": stats.unassigned_open,
            "openByPriority": taxonomy.open_by_priority,
            "openByStatus": taxonomy.open_by_status,
            "criticalOpenCases": stats.critical_open,
            "highOpenCases": stats.high_open,
            "casesOpenedInWindow": stats.cases_opened_in_window,
            "casesClosedInWindow": stats.cases_closed_in_window,
            "verdictsInWindow": stats.verdicts_in_window,
            "meanTimeToAcknowledgeInMinutes": mean(&stats.ack_mins),
            "meanTimeToContainInMinutes": mean(&stats.contain_mins),
            "meanTimeToCloseInMinutes": mean(&stats.close_mins),
            "casesOpenedPerDay": cases_opened_per_day,
            "detectionsPerDay": detections_per_day,
            "detectionsInWindow": det_rows.len(),
            "topRules": top_rules,
            "topTactics": top_tactics,
        },
        "aiMeasures": {
            "casesTaken": stats.ai_took_count,
            "casesClosed": stats.ai_closed_count,
            "actionsAsked": 0,
            "actionsDecided": 0,
            "actionsUndone": 0,
        },
        "riskiestEntities": {
            "entities": riskiest,
        },
        "priorities": taxonomy.priorities_json,
        "statuses": taxonomy.statuses_json,
    }))
}

/// Computes Security > Overview metrics matching Node's `SecurityCaseAPI.ts:1586` &
/// `SecurityOverviewMetrics.ts` (`#14475` Finding 8).
pub(super) async fn security_case_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        "Reading security cases takes a Security role, or Project Owner or Project Admin.",
    )?;

    let now = state.config.now();
    const CASE_WINDOW_DAYS: i64 = 30;
    const DETECTION_WINDOW_DAYS: i64 = 14;

    let build_days = |days: i64| -> Vec<String> {
        (0..days)
            .map(|offset| {
                (now - Duration::days(days - 1 - offset))
                    .format("%Y-%m-%d")
                    .to_string()
            })
            .collect()
    };
    let case_day_keys = build_days(CASE_WINDOW_DAYS);
    let detection_day_keys = build_days(DETECTION_WINDOW_DAYS);

    if let (Some(pool), Ok(project_uuid)) =
        (state.store.pg_pool(), Uuid::parse_str(project_id.trim()))
    {
        let payload = load_pg_security_case_overview(&PgSecurityCaseOverviewInput {
            pool,
            project_id: &project_id,
            project_uuid,
            caller_user_id: principal.user_id.as_deref(),
            now,
            case_window_days: CASE_WINDOW_DAYS,
            detection_window_days: DETECTION_WINDOW_DAYS,
            case_day_keys: &case_day_keys,
            detection_day_keys: &detection_day_keys,
        })
        .await?;
        return Ok(Json(payload));
    }

    // In-memory store fallback (unit tests): still return the full Node overview shape.
    let cases = state.store.list_security_cases(&project_id).await?;
    let open_cases = cases
        .iter()
        .filter(|c| !c.status.eq_ignore_ascii_case("closed"))
        .count();
    let cases_opened_per_day: Vec<Value> = case_day_keys
        .iter()
        .map(|d| json!({ "day": d, "total": 0, "byKey": {} }))
        .collect();
    let detections_per_day: Vec<Value> = detection_day_keys
        .iter()
        .map(|d| json!({ "day": d, "total": 0, "byKey": {} }))
        .collect();

    Ok(Json(json!({
        "projectId": project_id,
        "generatedAt": now.to_rfc3339(),
        "caseWindowInDays": CASE_WINDOW_DAYS,
        "detectionWindowInDays": DETECTION_WINDOW_DAYS,
        "myOpenCases": 0,
        "runsWaitingForApproval": 0,
        "isTruncated": false,
        "totalCases": cases.len(),
        "cases": cases,
        "metrics": {
            "openCases": open_cases,
            "unassignedOpenCases": open_cases,
            "openByPriority": {},
            "openByStatus": {},
            "criticalOpenCases": cases.iter().filter(|c| c.severity.eq_ignore_ascii_case("critical")).count(),
            "highOpenCases": cases.iter().filter(|c| c.severity.eq_ignore_ascii_case("high")).count(),
            "casesOpenedInWindow": cases.len(),
            "casesClosedInWindow": cases.len().saturating_sub(open_cases),
            "verdictsInWindow": {},
            "meanTimeToAcknowledgeInMinutes": null,
            "meanTimeToContainInMinutes": null,
            "meanTimeToCloseInMinutes": null,
            "casesOpenedPerDay": cases_opened_per_day,
            "detectionsPerDay": detections_per_day,
            "detectionsInWindow": 0,
            "topRules": [],
            "topTactics": [],
        },
        "aiMeasures": {
            "casesTaken": 0,
            "casesClosed": 0,
            "actionsAsked": 0,
            "actionsDecided": 0,
            "actionsUndone": 0,
        },
        "riskiestEntities": { "entities": [] },
        "priorities": [],
        "statuses": [],
    })))
}

fn incident_hooked_pg_service(
    pool: &PgPool,
    state: &PlatformDomainState,
) -> Result<PgService, PlatformError> {
    let mut hooks = PgHookRegistry::new();
    let deps = IncidentsHookDeps::new(state.config.is_billing_enabled).with_postgres(pool.clone());
    register_incident_hooks(&mut hooks, &deps)
        .map_err(|e| PlatformError::Internal(e.to_string()))?;
    let config = PgServiceConfig {
        encryption_secret: state.config.encryption_secret.clone(),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
        rbac: RbacEngine::new().with_billing_enabled(state.config.is_billing_enabled),
        hooks,
        ..PgServiceConfig::default()
    };
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        config,
    ))
}

fn parse_optional_policy_ids(body: &Value) -> Result<Vec<Uuid>, PlatformError> {
    let Some(raw) = body.get("onCallDutyPolicies").filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let Some(items) = raw.as_array() else {
        return Err(PlatformError::BadData(
            "onCallDutyPolicies must be an array of policy IDs.".to_string(),
        ));
    };
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let Some(id) = item
            .as_str()
            .map(str::trim)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Err(PlatformError::BadData(
                "Each on-call duty policy ID must be a valid UUID.".to_string(),
            ));
        };
        ids.push(id);
    }
    Ok(ids)
}

fn map_declare_incident_error(err: DeclareIncidentError) -> PlatformError {
    match err {
        DeclareIncidentError::BadData(msg) => PlatformError::BadData(msg),
        DeclareIncidentError::NotAuthorized(msg) => PlatformError::NotAuthorized(msg),
        DeclareIncidentError::Internal(msg) => PlatformError::Internal(msg),
    }
}

/// Declares a real `Incident` from a `SecurityCase` (`SecurityCaseAPI.ts:704`, `#14475` Finding 2,
/// `#16354`). Enforces per-case label/team-scoped RBAC via `assert_case_updatable_by_caller`,
/// validates `onCallDutyPolicies` belong to the case's project, and creates the `Incident`
/// through `PgService::create` so all `Incident` model hooks fire.
pub(super) async fn security_case_declare_incident(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        "Declaring an incident for a case takes a role that can work security cases.",
    )?;
    assert_table_permission(
        &principal,
        "Incident",
        DatabaseRequestType::Create,
        "Declaring an incident takes a role that can create incidents in this project.",
    )?;

    let body = body.map(|b| b.0).unwrap_or_else(|| json!({}));
    let parse_severity_uuid = || -> Result<Uuid, PlatformError> {
        body.get("incidentSeverityId")
            .and_then(Value::as_str)
            .map(str::trim)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| PlatformError::BadData("Choose the incident's severity.".to_string()))
    };

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let severity_uuid = parse_severity_uuid()?;
        let policy_ids = parse_optional_policy_ids(&body)?;

        let service = match state.hooked_service.clone() {
            Some(svc) => svc,
            None => Arc::new(incident_hooked_pg_service(pool, &state)?),
        };
        assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;

        let case_row = sqlx::query(
            r#"SELECT "_id", "title", "description", "incidentId", "caseNumberWithPrefix"
               FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?
        .ok_or_else(|| PlatformError::NotFound("This case could not be found.".to_string()))?;

        if case_row
            .try_get::<Option<Uuid>, _>("incidentId")
            .ok()
            .flatten()
            .is_some()
        {
            return Err(PlatformError::BadData(
                "An incident is already declared for this case.".to_string(),
            ));
        }

        let sev_row = sqlx::query(
            r#"SELECT "_id", "name", COALESCE("isArchived", FALSE) AS "isArchived"
               FROM "IncidentSeverity"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(severity_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?
        .ok_or_else(|| {
            PlatformError::BadData("That incident severity does not exist.".to_string())
        })?;

        if sev_row.try_get::<bool, _>("isArchived").unwrap_or(false) {
            return Err(PlatformError::BadData(
                "That incident severity is archived. Choose an active severity.".to_string(),
            ));
        }

        let case_title: String = case_row.try_get("title").unwrap_or_default();
        let case_desc: String = case_row
            .try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .unwrap_or_default();
        let case_num: String = case_row
            .try_get::<Option<String>, _>("caseNumberWithPrefix")
            .ok()
            .flatten()
            .unwrap_or_default();
        let actor_user_id = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let env = EnvSource::from_process_env().unwrap_or_default();
        let messaging: Arc<dyn WorkspaceMessaging> = state
            .workspace_messaging
            .clone()
            .unwrap_or_else(|| Arc::new(NotPortedWorkspaceMessaging));
        let declared = declare_incident_for_case(&DeclareIncidentForCase {
            pool,
            service: service.as_ref(),
            clickhouse: state.store.clickhouse_client(),
            workspace_messaging: messaging,
            dashboard_url: DashboardUrl::from_env(&env),
            project_id: project_uuid,
            case_id: case_uuid,
            case_number: &case_num,
            case_title: &case_title,
            case_description: &case_desc,
            incident_severity_id: severity_uuid,
            on_call_duty_policy_ids: &policy_ids,
            declared_by: Some(headers.props()?),
            actor_user_id,
            timeline_by: None,
        })
        .await
        .map_err(map_declare_incident_error)?;

        return Ok(Json(json!({
            "caseId": case_id,
            "incidentId": declared.incident_id.to_string(),
            "incidentNumber": declared.incident_number,
        })));
    }

    // In-memory store path (unit tests): enforce duplicate refusal & severity requirement.
    let mut case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    if case.declared_incident_id.is_some() {
        return Err(PlatformError::BadData(
            "An incident is already declared for this case.".to_string(),
        ));
    }
    let _severity_uuid = parse_severity_uuid()?;
    let _policy_ids = parse_optional_policy_ids(&body)?;
    let incident_id = Uuid::new_v4().to_string();
    case.declared_incident_id = Some(incident_id.clone());
    state.store.upsert_security_case(case).await?;
    Ok(Json(json!({
        "caseId": case_id,
        "incidentId": incident_id,
        "incidentNumber": "#1",
    })))
}

/// Node's refusal of a case's AI triage, its evidence and its run to somebody who may not read
/// security cases.
const READING_CASE_TRIAGE_REFUSED: &str =
    "Reading a case's AI triage takes a Security role, or Project Owner or Project Admin.";

/// Node's refusal of a case's AI work to somebody who may not change security cases
/// (`SecurityCaseAPI.readCaseToWorkWithAi`).
const WORKING_CASE_WITH_AI_REFUSED: &str =
    "Asking OneUptime AI to work a case takes a role that can work security cases.";

pub(super) async fn security_case_ai_triage(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        READING_CASE_TRIAGE_REFUSED,
    )?;
    let case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Ok(Json(json!({
        "caseId": case.id,
        "status": case.ai_triage_status,
    })))
}

/// Verifies the caller may change `case_uuid` inside `project_uuid`
/// (`SecurityCaseAPI.readCaseToChange`):
/// - Held to `PgService::find_one_updatable_by_id` (update permissions, team blocks, label scopes).
/// - A case the caller cannot read is answered 404 (`"This case could not be found."`).
/// - A case the caller can read but not change is answered 403 (`"You do not have permission to change this security case."`).
async fn assert_case_updatable_by_caller(
    service: &ou_db_pg::PgService,
    headers: &RequestHeaders,
    project_uuid: Uuid,
    case_uuid: Uuid,
) -> Result<(), PlatformError> {
    let table = find_table("SecurityCase")
        .ok_or_else(|| PlatformError::Internal("Unknown table: SecurityCase".to_string()))?;
    let props = headers.props()?;
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
    ]);
    let updatable = service
        .find_one_updatable_by_id(table, case_uuid, &select, props)
        .await
        .map_err(crate::dashboards_integrations::map_db_error)?;
    if let Some(row) = updatable {
        let row_project = row
            .get("projectId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        if row_project != Some(project_uuid) {
            return Err(PlatformError::NotFound(
                "This case could not be found.".to_string(),
            ));
        }
        return Ok(());
    }
    let readable = service
        .find_one_by_id(table, case_uuid, Some(&select), props)
        .await
        .ok()
        .flatten()
        .and_then(|row| {
            row.get("projectId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        == Some(project_uuid);
    if readable {
        return Err(PlatformError::NotAuthorized(
            "You do not have permission to change this security case.".to_string(),
        ));
    }
    Err(PlatformError::NotFound(
        "This case could not be found.".to_string(),
    ))
}

fn map_ai_action_error(err: crate::security_case_ai_response::AiActionError) -> PlatformError {
    match err {
        crate::security_case_ai_response::AiActionError::NotFound(msg) => {
            PlatformError::NotFound(msg)
        }
        crate::security_case_ai_response::AiActionError::BadData(msg) => {
            PlatformError::BadData(msg)
        }
        crate::security_case_ai_response::AiActionError::NotAuthorized(msg) => {
            PlatformError::NotAuthorized(msg)
        }
        crate::security_case_ai_response::AiActionError::Internal(msg) => {
            PlatformError::Internal(msg)
        }
    }
}

/// Starts OneUptime AI triage for a security case (`POST /api/security-case/:caseId/ai-triage/start`).
pub(super) async fn security_case_ai_triage_start(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        "Asking OneUptime AI to triage a case takes a role that can work security cases.",
    )?;

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;

        return match crate::security_case_triage::start_triage(
            pool,
            state.project_llm.as_deref(),
            project_uuid,
            case_uuid,
            false,
        )
        .await
        {
            crate::security_case_triage::TriageStartResult::Started { run_id } => {
                Ok(Json(json!({ "runId": run_id.to_string() })))
            }
            crate::security_case_triage::TriageStartResult::NotStarted { code } => {
                Err(PlatformError::BadData(code.message().to_string()))
            }
        };
    }

    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "OneUptime AI could not start the triage right now. Try again in a few minutes."
            .to_string(),
    ))
}

pub(super) async fn security_case_ai_triage_evidence(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        READING_CASE_TRIAGE_REFUSED,
    )?;
    let case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Ok(Json(json!({
        "caseId": case.id,
        "evidenceCount": case.evidence_files.len(),
        "events": case.attached_events,
    })))
}

pub(super) async fn security_case_ai_response(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        "Reading what OneUptime AI did on a case takes a Security role, or Project Owner or Project Admin.",
    )?;
    let case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Ok(Json(json!({
        "caseId": case.id,
        "status": case.ai_response_status,
        "actions": case.ai_response_actions,
    })))
}

/// Starts OneUptime AI response on a security case (`POST /api/security-case/:caseId/ai-response/start`).
pub(super) async fn security_case_ai_response_start(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        WORKING_CASE_WITH_AI_REFUSED,
    )?;

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;

        let env = ou_config::EnvSource::from_process_env().unwrap_or_default();
        return match crate::security_case_ai_response::start_for_person(
            pool,
            &service,
            &env,
            state.project_llm.as_deref(),
            project_uuid,
            case_uuid,
            "OneUptime AI",
            Utc::now(),
        )
        .await
        {
            crate::security_case_ai_response::ResponseStartResult::Started { run_id } => {
                Ok(Json(json!({ "runId": run_id.to_string() })))
            }
            crate::security_case_ai_response::ResponseStartResult::NotStarted { code } => {
                Err(PlatformError::BadData(code.message().to_string()))
            }
        };
    }

    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "OneUptime AI could not start right now. Try again in a few minutes.".to_string(),
    ))
}

/// Hands a case from AI back to people using a single targeted `UPDATE` (`HandedToPeople`)
/// and releases any active AI hold — NEVER rewrites evidence or AI action logs (`#14475`).
pub(super) async fn security_case_ai_response_take_over(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        WORKING_CASE_WITH_AI_REFUSED,
    )?;

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;

        let actor_user_id = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let res = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiResponseState" = 'HandedToPeople',
                   "aiHandOffReason" = COALESCE("aiHandOffReason", 'TakenOverByPerson'),
                   "aiHoldEndedAt" = CASE WHEN "aiHoldOutcome" = 'Holding' THEN NOW() ELSE "aiHoldEndedAt" END,
                   "aiHoldOutcome" = CASE WHEN "aiHoldOutcome" = 'Holding' THEN 'TakenOver' ELSE "aiHoldOutcome" END,
                   "aiHoldEndedByUserId" = CASE WHEN "aiHoldOutcome" = 'Holding' THEN COALESCE("aiHoldEndedByUserId", $3) ELSE "aiHoldEndedByUserId" END,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .bind(project_uuid)
        .bind(actor_user_id)
        .execute(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        if res.rows_affected() == 0 {
            return Err(PlatformError::NotFound(
                "This case could not be found.".to_string(),
            ));
        }

        write_case_feed_pg(
            pool,
            project_uuid,
            case_uuid,
            "AiHandedToPeople",
            "A team member took over this case from OneUptime AI.",
            actor_user_id,
        )
        .await;

        return Ok(Json(json!({
            "caseId": case_id,
            "status": "HandedToPeople",
        })));
    }

    let mut case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    case.ai_response_status = "HandedToPeople".to_string();
    state.store.upsert_security_case(case).await?;
    Ok(Json(
        json!({ "caseId": case_id, "status": "HandedToPeople" }),
    ))
}

/// Ends any AI hold on the case, hands it to people (`HandedToPeople`), resumes waiting
/// playbook runs, and queues a security case notification (`SecurityCases:SendNotification`)
/// — using targeted SQL only so evidence and AI logs are never touched (`#14475` Findings 2 & 5).
pub(super) async fn security_case_ai_response_page_now(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        "Alerting people about a case OneUptime AI is on takes a role that can work security cases.",
    )?;

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;

        let actor_user_id = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let updated = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiResponseState" = 'HandedToPeople',
                   "aiHandOffReason" = 'TakenOver',
                   "aiHoldEndedAt" = COALESCE("aiHoldEndedAt", NOW()),
                   "aiHoldOutcome" = CASE WHEN "aiHoldOutcome" = 'Holding' THEN 'PageNow' ELSE COALESCE("aiHoldOutcome", 'PageNow') END,
                   "aiHoldEndedByUserId" = COALESCE("aiHoldEndedByUserId", $3),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .bind(project_uuid)
        .bind(actor_user_id)
        .execute(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        if updated.rows_affected() == 0 {
            return Err(PlatformError::NotFound(
                "This case could not be found.".to_string(),
            ));
        }

        // Release any playbook runs waiting on OneUptime AI and enqueue them to run now.
        let resumed_runs: Vec<Uuid> = sqlx::query_scalar(
            r#"UPDATE "SecurityPlaybookRun"
               SET "status" = 'Queued', "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "projectId" = $1
                 AND "securityCaseId" = $2
                 AND "status" = 'Waiting for OneUptime AI'
                 AND "deletedAt" IS NULL
               RETURNING "_id""#,
        )
        .bind(project_uuid)
        .bind(case_uuid)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        for run_id in &resumed_runs {
            enqueue_platform_worker_job(
                pool,
                RUN_PLAYBOOK_JOB_NAME,
                json!({ "projectId": project_id, "runId": run_id.to_string() }),
                Some(format!("security-playbook-run-{run_id}")),
            )
            .await;
        }

        // Enqueue security case notification so responsible team members are actually alerted
        // (`SecurityCaseNotifications.aiHoldEnded` -> kind `PriorityReached`).
        let mut notify_payload = json!({
            "projectId": project_id,
            "securityCaseId": case_id,
            "kind": "PriorityReached",
        });
        if let Some(uid) = actor_user_id {
            notify_payload["actorUserId"] = json!(uid.to_string());
        }
        enqueue_platform_worker_job(
            pool,
            "SecurityCases:SendNotification",
            notify_payload,
            Some(format!("security-case-page-now-{case_id}")),
        )
        .await;

        write_case_feed_pg(
            pool,
            project_uuid,
            case_uuid,
            "AiHoldEnded",
            "AI hold ended and security team paged immediately.",
            actor_user_id,
        )
        .await;

        return Ok(Json(json!({
            "caseId": case_id,
            "status": "HandedToPeople",
            "resumedPlaybookRuns": resumed_runs.len(),
            "notificationQueued": true,
        })));
    }

    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "Paging the security team requires a live database and notification queue.".to_string(),
    ))
}

/// Approves or declines a waiting AI action on a security case
/// (`POST /api/security-case/:caseId/ai-response/actions/:actionId/{approve,decline}`).
async fn security_case_ai_response_decide(
    state: Arc<PlatformDomainState>,
    headers: RequestHeaders,
    case_id: String,
    action_id: String,
    is_approve: bool,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    // A caller who can neither update SecurityCase nor create DetectionRuleException cannot decide
    // any AI action on a case.
    if !principal.may("SecurityCase", DatabaseRequestType::Update)
        && !principal.may("DetectionRuleException", DatabaseRequestType::Create)
    {
        return Err(PlatformError::NotAuthorized(
            WORKING_CASE_WITH_AI_REFUSED.to_string(),
        ));
    }

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let action_uuid = Uuid::parse_str(action_id.trim())
            .map_err(|_| PlatformError::BadData("A valid action ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;

        if !reads_security_case(&state, &headers, &project_id, case_uuid).await? {
            return Err(PlatformError::NotFound(
                "This case could not be found.".to_string(),
            ));
        }

        let action = crate::security_case_ai_response::read_asked_action(
            pool,
            project_uuid,
            case_uuid,
            action_uuid,
        )
        .await
        .map_err(map_ai_action_error)?;

        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        if action.kind == "OfferRuleException" {
            assert_table_permission(
                &principal,
                "DetectionRuleException",
                DatabaseRequestType::Create,
                "Accepting or dismissing a rule's exception takes a role that can edit detection rules.",
            )?;
        } else {
            assert_table_permission(
                &principal,
                "SecurityCase",
                DatabaseRequestType::Update,
                WORKING_CASE_WITH_AI_REFUSED,
            )?;
            assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;
        }

        let decided_by = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let now = Utc::now();
        if is_approve {
            let props = headers.props()?;
            crate::security_case_ai_response::approve_action(
                pool,
                &service,
                project_uuid,
                case_uuid,
                &action,
                props,
                decided_by,
                "OneUptime AI",
                now,
            )
            .await
            .map_err(map_ai_action_error)?;
        } else {
            crate::security_case_ai_response::decline_action(
                pool,
                &service,
                project_uuid,
                case_uuid,
                &action,
                decided_by,
                "OneUptime AI",
                now,
            )
            .await
            .map_err(map_ai_action_error)?;
        }
        return Ok(Json(json!({})));
    }

    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        crate::security_case_ai_response::ACTION_NOT_WAITING_MESSAGE.to_string(),
    ))
}

pub(super) async fn security_case_ai_response_approve(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((case_id, action_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    security_case_ai_response_decide(state, headers, case_id, action_id, true).await
}

pub(super) async fn security_case_ai_response_decline(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((case_id, action_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    security_case_ai_response_decide(state, headers, case_id, action_id, false).await
}

pub(super) async fn security_case_evidence_file(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((project_id, evidence_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    // Read as the person asking: evidence they cannot read is not there.
    if !caller_reads_in_project(&headers, &project_id, "SecurityCaseEvidence")? {
        return Err(PlatformError::NotFound(
            EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
        ));
    }

    if let Some(pool) = state.store.pg_pool() {
        let (Ok(project_uuid), Ok(evidence_uuid)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(evidence_id.trim()),
        ) else {
            return Err(PlatformError::NotFound(
                EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
            ));
        };
        let evidence_table = find_table("SecurityCaseEvidence").ok_or_else(|| {
            PlatformError::Internal("Unknown table: SecurityCaseEvidence".to_string())
        })?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        let props = headers.props()?;
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("securityCaseId".to_string(), Value::Bool(true)),
            ("kind".to_string(), Value::Bool(true)),
            ("fileId".to_string(), Value::Bool(true)),
            ("fileName".to_string(), Value::Bool(true)),
            ("fileType".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
        ]);
        let evidence = match service
            .find_one_by_id(evidence_table, evidence_uuid, Some(&select), props)
            .await
        {
            Ok(Some(row)) => row,
            Ok(None)
            | Err(
                DbError::NotAuthorized(_)
                | DbError::Forbidden(_)
                | DbError::NotFound(_)
                | DbError::TenantNotFound(_),
            ) => {
                return Err(PlatformError::NotFound(
                    EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
                ));
            }
            Err(err) => return Err(map_db_error(err)),
        };

        let row_project = evidence
            .get("projectId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        if row_project != Some(project_uuid) {
            return Err(PlatformError::NotFound(
                EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
            ));
        }

        // Defense-in-depth: verify the parent SecurityCase is readable under caller props.
        if let Some(case_uuid) = evidence
            .get("securityCaseId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
        {
            let case_table = find_table("SecurityCase").ok_or_else(|| {
                PlatformError::Internal("Unknown table: SecurityCase".to_string())
            })?;
            let case_sel = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("projectId".to_string(), Value::Bool(true)),
            ]);
            let case_visible = match service
                .find_one_by_id(case_table, case_uuid, Some(&case_sel), props)
                .await
            {
                Ok(Some(row)) => {
                    row.get("projectId")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s.trim()).ok())
                        == Some(project_uuid)
                }
                Ok(None)
                | Err(
                    DbError::NotAuthorized(_)
                    | DbError::Forbidden(_)
                    | DbError::NotFound(_)
                    | DbError::TenantNotFound(_),
                ) => false,
                Err(err) => return Err(map_db_error(err)),
            };
            if !case_visible {
                return Err(PlatformError::NotFound(
                    EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
                ));
            }
        }

        let kind = evidence
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let file_uuid = evidence
            .get("fileId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let (Some(file_uuid), true) = (file_uuid, kind == "File") else {
            return Err(PlatformError::NotFound(
                EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
            ));
        };

        // FileOwnership.findProjectAttachment: File MUST belong to the evidence's project!
        let file_row = sqlx::query(
            r#"SELECT "name", "fileType", "file"
               FROM "File"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(file_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        let Some(file_row) = file_row else {
            return Err(PlatformError::NotFound(
                EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
            ));
        };
        let Some(bytes) = file_row
            .try_get::<Option<Vec<u8>>, _>("file")
            .map_err(|e| PlatformError::Internal(e.to_string()))?
        else {
            return Err(PlatformError::NotFound(
                EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
            ));
        };
        let stored_name = file_row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                evidence
                    .get("fileName")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                evidence
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "download".to_string());
        let stored_type = file_row
            .try_get::<Option<String>, _>("fileType")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                evidence
                    .get("fileType")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "application/octet-stream".to_string());

        let stored = StoredFile {
            id: file_uuid.to_string(),
            project_id: Some(project_uuid.to_string()),
            name: stored_name,
            file_type: stored_type,
            bytes,
        };
        return Ok(attachment_response(&stored, &headers));
    }

    // In-memory store fallback (unit tests):
    for case in state.store.list_security_cases(&project_id).await? {
        if let Some((file_name, bytes)) = case.evidence_files.get(&evidence_id) {
            let stored = StoredFile {
                id: evidence_id,
                project_id: Some(project_id),
                name: file_name.clone(),
                file_type: "application/octet-stream".to_string(),
                bytes: bytes.clone(),
            };
            return Ok(attachment_response(&stored, &headers));
        }
    }
    Err(PlatformError::NotFound(
        EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
    ))
}

/// Attaches copies of real ClickHouse `SecurityEventItemV1` rows to a `SecurityCase`
/// WITHOUT ever deleting or modifying existing event or file evidence (`#14475` Finding 3).
/// Returns Node's exact `{ added, alreadyOnCase, notFound }` response.
/// What keeping events on a case answers for a case that is not there and for one the person
/// asking cannot read: the same (`SECURITY_CASE_EVENTS_CASE_NOT_FOUND`).
pub const SECURITY_CASE_EVENTS_CASE_NOT_FOUND: &str =
    "This case was not found. It may have been deleted, or be one you cannot see.";

/// Whether the person asking reads the case `case_id` of the project, as any read of a case
/// asks (`SecurityCaseService.findOneBy` with their props): a case the person cannot read is
/// answered as one that is not there.
pub(crate) async fn reads_security_case(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    project_id: &str,
    case_id: Uuid,
) -> Result<bool, PlatformError> {
    match (state.store.pg_pool(), find_table("SecurityCase")) {
        (Some(pool), Some(table)) => {
            // The read is the project's: its props name the project as their tenant.
            let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
            Ok(dashboard_pg_service(pool, state)
                .find_one_by_id(table, case_id, Some(&select), headers.props()?)
                .await
                .map_err(|refused| PlatformError::Thrown {
                    code: refused.exception_code(),
                    message: refused.to_string(),
                })?
                .is_some())
        }
        _ => Ok(headers
            .principal()
            .is_some_and(|caller| caller.may("SecurityCase", DatabaseRequestType::Read))
            && state
                .store
                .get_security_case(project_id, &case_id.to_string())
                .await?
                .is_some()),
    }
}

fn normalize_overview_detection_source(source: Option<String>) -> String {
    source
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| SOURCE_DETECTION_RULE.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_detection_source_falls_back_to_canonical_detection_rule() {
        assert_eq!(normalize_overview_detection_source(None), "Detection Rule");
        assert_eq!(
            normalize_overview_detection_source(Some("   ".to_string())),
            "Detection Rule"
        );
        assert_eq!(
            normalize_overview_detection_source(Some("Connected Product".to_string())),
            "Connected Product"
        );
    }
}
