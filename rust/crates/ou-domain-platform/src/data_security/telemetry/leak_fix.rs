//! Service & RUM application telemetry leak fix planner and starter (Node's
//! `Server/Utils/DataSecurity/TelemetryLeakFix.ts` at `9d77202ce4e`, `#10367`, `#10933`).
//!
//! Plans one Code pull request per service (or RUM application) and repository covering every
//! open (or ingest-contained) telemetry finding, locates each leak's call sites from ClickHouse
//! without ever exposing raw values, chooses the repository and folder, decides call-site vs
//! redaction-step strategy, enforces plan fingerprint checks, deduplicates in-flight fixes, and
//! expires waiting AI proposals once a person asks for the fix.

use super::leak_locator::{locate_findings, TelemetryLeakFindingToLocate};
use super::leak_repositories::{choose_telemetry_leak_repositories, TelemetryLeakRepositoryGroup};
use super::leak_types::{
    decide_telemetry_leak_fix, rum_session_key, telemetry_leak_fix_fingerprint,
    telemetry_leak_fix_lane, telemetry_leak_fix_plan_key, telemetry_leak_signal,
    telemetry_leak_signal_of, telemetry_leak_start_files, TelemetryFixRepositoryChoice,
    TelemetryLeakFixDecision, TelemetryLeakFixIssue, TelemetryLeakFixOwnerKind,
    TelemetryLeakSignal, TelemetryLeakToPlace, MAX_TELEMETRY_LEAKS_PER_FIX,
    MAX_TELEMETRY_LEAK_ISSUES, MAX_TELEMETRY_LEAK_PATH_LENGTH, RUM_TELEMETRY_STORE_KINDS,
    SERVICE_TELEMETRY_STORE_KINDS,
};
use super::sample_record::read_finding_sample_records;
use crate::data_security::ai::data::Data;
use crate::data_security::ai::engine::read_data_types;
use crate::data_security::ai::fix_request::FixRequest;
use crate::data_security::ai::plan::ProposalKind;
use crate::data_security::ai::proposals::expire_waiting_in_lane;
use crate::data_security::ai::telemetry_fix_prompt::build_telemetry_leak_fix_request;
use crate::data_security::checks::{
    is_telemetry_finding_check, telemetry_check_of_data_type, CheckedFinding,
    FINDING_FRESHNESS_IN_DAYS, SECRETS_IN_TELEMETRY, SENSITIVE_DATA_IN_TELEMETRY,
};
use crate::data_security::code_task::{request_telemetry_leak_fix, DataSecurityFixResult};
use crate::data_security::content_scan::setup::scan_setup;
use crate::data_security::kinds::{telemetry_store_key, telemetry_store_key_owner};
use crate::data_security::telemetry_scrub_coverage::{
    find_covering_scrub_rule, scrub_coverage, TelemetryFindingReference,
};
use crate::data_security::telemetry_scrub_target::scrub_target;
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_fix::rule_notes::StartedByRules;
use ou_ai::code_task::{CodeTaskApiState, ResolvableRepository};
use ou_database_agent::js::is_js_uuid;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_model_hooks::DashboardUrl;
use ou_telemetry::source_maps::{clean_source_path, StoredSourceMap};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Most source maps read to find a RUM application's files (`MAX_SOURCE_MAPS_READ`).
pub const MAX_SOURCE_MAPS_READ: usize = 3;
/// Total byte budget for reading source map files (`MAX_SOURCE_MAP_BYTES_READ`).
pub const MAX_SOURCE_MAP_BYTES_READ: usize = 16 * 1024 * 1024;
/// Most files collected from source maps (`MAX_SOURCE_MAP_FILES`).
pub const MAX_SOURCE_MAP_FILES: usize = 200;

const MAX_FINDINGS_READ: i64 = 200;
const MAX_ISSUES_READ: i64 = 50;
const MAX_STORES_READ: i64 = 20;

const TERMINAL_AI_RUN_STATUSES: &[&str] =
    &["Completed", "NoFixFound", "Error", "Cancelled", "Stale"];

/// Returned when a service has no open telemetry leaks left to fix.
pub const TELEMETRY_FIX_NOTHING_TO_FIX_MESSAGE: &str = "This service writes no sensitive data to its telemetry that OneUptime still sees, so there is nothing to fix in its code.";
/// Returned when an issue is not on a service's or RUM application's telemetry store.
pub const TELEMETRY_FIX_NOT_A_SERVICE_MESSAGE: &str =
    "This issue is not in a service's telemetry, so there is no service code to fix.";
/// Returned when a RUM application has no open browser leaks left to fix.
pub const TELEMETRY_FIX_NOTHING_TO_FIX_IN_APPLICATION_MESSAGE: &str = "This application sends no sensitive data from the browser that OneUptime still sees, so there is nothing to fix in its code.";
/// Returned when `expectedPlanFingerprint` no longer matches the current plan.
pub const TELEMETRY_FIX_CHANGED_MESSAGE: &str = "What this fix would change has changed since it was shown to you, so nothing was started. Look at it again before you ask.";
/// Returned when a telemetry leak fix is already in flight for the service and repository.
pub const TELEMETRY_FIX_ON_ITS_WAY_MESSAGE: &str =
    "OneUptime AI is already writing this fix. Follow it in Code.";

/// Whose code a telemetry leak fix changes (`TelemetryLeakFixOwner`).
#[derive(Debug, Clone)]
pub struct TelemetryLeakFixOwner {
    pub kind: TelemetryLeakFixOwnerKind,
    pub id: Uuid,
    pub name: String,
    pub code_name: Option<String>,
    pub source_map_service_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
struct StoreRow {
    id: Uuid,
    kind: String,
    service_id: Option<Uuid>,
    store_key: Option<String>,
}

#[derive(Debug, Clone)]
struct IssueRow {
    id: Uuid,
    title: String,
    check_id: String,
    risk_score: i32,
    status: String,
    resolution: Option<String>,
    data_store_id: Uuid,
}

#[derive(Debug, Clone)]
struct FindingRow {
    id: Uuid,
    data_type_id: String,
    data_type_name: Option<String>,
    location: String,
    confidence: String,
    match_count: i32,
    is_confirmed: bool,
    is_ai_suggested: bool,
    is_suppressed: bool,
    is_scrubbed: bool,
    last_seen_at: Option<DateTime<Utc>>,
    sample_records: Option<Value>,
    is_found_by_model: bool,
    is_found_by_context: Option<bool>,
}

#[derive(Debug, Clone)]
struct ServiceLeakFinding {
    finding: FindingRow,
    store: StoreRow,
    issue: IssueRow,
    signal: TelemetryLeakSignal,
    is_masked_by_scrub_rule: bool,
}

/// Complete telemetry leak fix plan for one repository (`TelemetryLeakFixPlan`).
#[derive(Debug, Clone)]
pub struct TelemetryLeakFixPlan {
    pub owner_kind: TelemetryLeakFixOwnerKind,
    pub service_id: String,
    pub service_name: String,
    pub repository: Option<ResolvableRepository>,
    pub choice: Option<TelemetryFixRepositoryChoice>,
    pub folder: Option<String>,
    pub decision: TelemetryLeakFixDecision,
    pub start_files: Vec<String>,
    pub issues: Vec<TelemetryLeakFixIssue>,
    pub has_secrets: bool,
    pub risk_score: i32,
    pub riskiest_issue_id: String,
    pub plan_key: String,
    pub fingerprint: String,
}

/// Dependencies for planning and starting telemetry leak fixes.
#[derive(Debug, Clone, Copy)]
pub struct TelemetryLeakFixDeps<'a> {
    pub service: &'a PgService,
    pub pool: &'a PgPool,
    pub clickhouse: Option<&'a ClickHouseClient>,
    pub code_tasks: Option<&'a CodeTaskApiState>,
    pub dashboard: &'a DashboardUrl,
    pub encryption_secret: &'a str,
    pub now: DateTime<Utc>,
}

fn db_err(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

fn issue_page_url(dashboard: &DashboardUrl, project_id: Uuid, issue_id: &str) -> String {
    format!(
        "{}/{project_id}/data-security/issues/{issue_id}",
        dashboard.as_str().trim_end_matches('/')
    )
}

fn issues_page_url(dashboard: &DashboardUrl, project_id: Uuid) -> String {
    format!(
        "{}/{project_id}/data-security/issues",
        dashboard.as_str().trim_end_matches('/')
    )
}

/// Extracts clean application source paths from a source map JSON string (`readSourceMapSources`).
pub fn read_source_map_sources(content: &str) -> Vec<String> {
    let Ok(parsed) = serde_json::from_str::<Value>(content) else {
        return Vec::new();
    };
    let Some(sources) = parsed.get("sources").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut files: Vec<String> = Vec::new();
    for source in sources {
        let Some(raw) = source.as_str() else {
            continue;
        };
        let file = clean_source_path(raw).trim().to_string();
        if file.is_empty()
            || file.contains("node_modules/")
            || file.starts_with("webpack/")
            || file.contains("(webpack)")
            || file.encode_utf16().count() > MAX_TELEMETRY_LEAK_PATH_LENGTH
            || files.contains(&file)
        {
            continue;
        }
        files.push(file);
    }
    files
}

/// Resolves the service or RUM application owning an issue's telemetry store (`ownerOfIssue`).
pub async fn owner_of_issue(
    pool: &PgPool,
    project_id: Uuid,
    check_id: &str,
    data_store_id: Option<Uuid>,
) -> Result<Option<(TelemetryLeakFixOwnerKind, Uuid)>, DbError> {
    if !is_telemetry_finding_check(check_id) {
        return Ok(None);
    }
    let Some(store_id) = data_store_id else {
        return Ok(None);
    };
    let row = sqlx::query(
        r#"SELECT "kind", "serviceId", "storeKey"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let store_kind: String = row.try_get("kind").unwrap_or_default();
    let service_id: Option<Uuid> = row.try_get("serviceId").ok().flatten();
    if let Some(sid) = service_id {
        if telemetry_leak_signal(Some(&store_kind)).is_some() {
            return Ok(Some((TelemetryLeakFixOwnerKind::Service, sid)));
        }
    }
    if RUM_TELEMETRY_STORE_KINDS.contains(&store_kind.as_str()) {
        let store_key: Option<String> = row.try_get("storeKey").ok().flatten();
        if let Some(app_id) = store_key
            .as_deref()
            .and_then(telemetry_store_key_owner)
            .and_then(|id| Uuid::parse_str(id).ok())
        {
            return Ok(Some((TelemetryLeakFixOwnerKind::RumApplication, app_id)));
        }
    }
    Ok(None)
}

fn issue_of_finding<'a>(
    issues: &'a [IssueRow],
    data_store_id: Uuid,
    check_id: &str,
    is_masked_by_scrub_rule: bool,
) -> Option<&'a IssueRow> {
    let of_store: Vec<&IssueRow> = issues
        .iter()
        .filter(|i| i.data_store_id == data_store_id && i.check_id == check_id)
        .collect();
    if let Some(open) = of_store.iter().find(|i| i.status == "Open") {
        return Some(*open);
    }
    if is_masked_by_scrub_rule {
        return of_store.into_iter().find(|i| {
            i.status == "Resolved" && i.resolution.as_deref() == Some("ContainedAtIngest")
        });
    }
    None
}

/// The issues of these stores that `reader` may read, with the leaks that each of them is about.
async fn read_leaks_of_stores(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    stores: &[StoreRow],
    reader: &InteractionProps,
) -> Result<(Vec<IssueRow>, Vec<ServiceLeakFinding>), DbError> {
    if stores.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let (pool, now) = (deps.pool, deps.now);
    let store_ids: Vec<Uuid> = stores.iter().map(|s| s.id).collect();
    let issue_rows = sqlx::query(
        r#"SELECT "_id", "title", "checkId", "riskScore", "status", "resolution", "dataStoreId"
           FROM "DataSecurityIssue"
           WHERE "projectId" = $1
             AND "dataStoreId" = ANY($2)
             AND "checkId" IN ($3, $4)
             AND "status" IN ('Open', 'Resolved')
             AND "deletedAt" IS NULL
           ORDER BY "riskScore" DESC NULLS LAST, "_id" ASC
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(&store_ids)
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .bind(SECRETS_IN_TELEMETRY)
    .bind(MAX_ISSUES_READ)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut issues: Vec<IssueRow> = issue_rows
        .into_iter()
        .filter_map(|r| {
            Some(IssueRow {
                id: r.try_get("_id").ok()?,
                title: r
                    .try_get::<Option<String>, _>("title")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                check_id: r
                    .try_get::<Option<String>, _>("checkId")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                risk_score: r
                    .try_get::<Option<i32>, _>("riskScore")
                    .ok()
                    .flatten()
                    .unwrap_or(0),
                status: r
                    .try_get::<Option<String>, _>("status")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                resolution: r.try_get("resolution").ok().flatten(),
                data_store_id: r.try_get("dataStoreId").ok()?,
            })
        })
        .collect();
    let table = find_table("DataSecurityIssue")
        .ok_or_else(|| DbError::Database("DataSecurityIssue table missing".to_string()))?;
    let ids: Vec<Uuid> = issues.iter().map(|issue| issue.id).collect();
    let readable = deps.service.ids_read_among(table, &ids, reader).await?;
    issues.retain(|issue| readable.contains(&issue.id));
    if issues.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let fresh_since = now - Duration::days(FINDING_FRESHNESS_IN_DAYS);
    let finding_rows = sqlx::query(
        r#"SELECT "_id", "dataStoreId", "dataTypeId", "dataTypeName", "location", "confidence",
                  "matchCount", "isConfirmed", "isAiSuggested", "isSuppressed", "isScrubbed",
                  "lastSeenAt", "sampleRecords", "isFoundByModel", "isFoundByContext"
           FROM "DataStoreFinding"
           WHERE "projectId" = $1
             AND "dataStoreId" = ANY($2)
             AND COALESCE("isSuppressed", false) = false
             AND "fixedAt" IS NULL
             AND "lastSeenAt" >= $3
             AND "deletedAt" IS NULL
           ORDER BY "matchCount" DESC NULLS LAST, "_id" ASC
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(&store_ids)
    .bind(fresh_since)
    .bind(MAX_FINDINGS_READ)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let coverage = scrub_coverage(pool, project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let store_by_id: HashMap<Uuid, &StoreRow> = stores.iter().map(|s| (s.id, s)).collect();
    let mut findings: Vec<ServiceLeakFinding> = Vec::new();

    for r in finding_rows {
        let Ok(id) = r.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(data_store_id) = r.try_get::<Uuid, _>("dataStoreId") else {
            continue;
        };
        let data_type_id: String = r
            .try_get::<Option<String>, _>("dataTypeId")
            .ok()
            .flatten()
            .unwrap_or_default();
        let location: String = r
            .try_get::<Option<String>, _>("location")
            .ok()
            .flatten()
            .unwrap_or_default();
        if data_type_id.is_empty() || location.is_empty() {
            continue;
        }
        let Some(&store) = store_by_id.get(&data_store_id) else {
            continue;
        };
        let Some(signal) = telemetry_leak_signal_of(Some(&store.kind), Some(&location)) else {
            continue;
        };
        let finding = FindingRow {
            id,
            data_type_id,
            data_type_name: r.try_get("dataTypeName").ok().flatten(),
            location,
            confidence: r
                .try_get::<Option<String>, _>("confidence")
                .ok()
                .flatten()
                .unwrap_or_default(),
            match_count: r
                .try_get::<Option<i32>, _>("matchCount")
                .ok()
                .flatten()
                .unwrap_or(0),
            is_confirmed: r
                .try_get::<Option<bool>, _>("isConfirmed")
                .ok()
                .flatten()
                .unwrap_or(false),
            is_ai_suggested: r
                .try_get::<Option<bool>, _>("isAiSuggested")
                .ok()
                .flatten()
                .unwrap_or(false),
            is_suppressed: r
                .try_get::<Option<bool>, _>("isSuppressed")
                .ok()
                .flatten()
                .unwrap_or(false),
            is_scrubbed: r
                .try_get::<Option<bool>, _>("isScrubbed")
                .ok()
                .flatten()
                .unwrap_or(false),
            last_seen_at: r.try_get("lastSeenAt").ok().flatten(),
            sample_records: r.try_get("sampleRecords").ok().flatten(),
            is_found_by_model: r
                .try_get::<Option<bool>, _>("isFoundByModel")
                .ok()
                .flatten()
                .unwrap_or(false),
            is_found_by_context: r.try_get("isFoundByContext").ok().flatten(),
        };
        let checked = CheckedFinding {
            confidence: Some(&finding.confidence),
            match_count: i64::from(finding.match_count),
            is_confirmed: finding.is_confirmed,
            is_ai_suggested: finding.is_ai_suggested,
            is_scrubbed: finding.is_scrubbed,
            is_fixed: false,
        };
        if finding.is_suppressed || !checked.is_counted() || finding.confidence == "Low" {
            continue;
        }
        let owner_service_id = store.service_id.map(|id| id.to_string()).or_else(|| {
            store
                .store_key
                .as_deref()
                .and_then(telemetry_store_key_owner)
                .map(str::to_string)
        });
        let is_masked_by_scrub_rule = finding.is_scrubbed
            || find_covering_scrub_rule(
                &coverage,
                &TelemetryFindingReference {
                    kind: &store.kind,
                    data_type_id: &finding.data_type_id,
                    location: &finding.location,
                    service_id: owner_service_id.as_deref(),
                    is_found_by_context: finding.is_found_by_context,
                    is_found_by_model: Some(finding.is_found_by_model),
                },
            )
            .is_some();

        let check_id = telemetry_check_of_data_type(&finding.data_type_id);
        if let Some(issue) = issue_of_finding(&issues, store.id, check_id, is_masked_by_scrub_rule)
        {
            findings.push(ServiceLeakFinding {
                finding,
                store: store.clone(),
                issue: issue.clone(),
                signal,
                is_masked_by_scrub_rule,
            });
        }
    }

    Ok((issues, findings))
}

async fn read_source_map_files(pool: &PgPool, project_id: Uuid, service_id: Uuid) -> Vec<String> {
    let Ok(listed) = sqlx::query(
        r#"SELECT "_id", "serviceVersion", "bundlePath", "contentHash", "sizeInBytes"
           FROM "TelemetrySourceMap"
           WHERE "projectId" = $1 AND "serviceId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 50"#,
    )
    .bind(project_id)
    .bind(service_id)
    .fetch_all(pool)
    .await
    else {
        return Vec::new();
    };
    let release: Option<String> = listed
        .first()
        .and_then(|r| r.try_get("serviceVersion").ok().flatten());
    let mut files: Vec<String> = Vec::new();
    let mut bytes = 0usize;
    let mut read = 0usize;

    for row in listed {
        let ver: Option<String> = row.try_get("serviceVersion").ok().flatten();
        if ver != release || read >= MAX_SOURCE_MAPS_READ || files.len() >= MAX_SOURCE_MAP_FILES {
            continue;
        }
        let size = row
            .try_get::<Option<i32>, _>("sizeInBytes")
            .ok()
            .flatten()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0);
        if bytes.saturating_add(size) > MAX_SOURCE_MAP_BYTES_READ {
            continue;
        }
        let Ok(map_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let map = StoredSourceMap {
            id: map_id,
            project_id,
            service_id,
            service_version: ver.unwrap_or_default(),
            bundle_path: row.try_get("bundlePath").unwrap_or_default(),
            content_hash: row.try_get("contentHash").ok().flatten(),
        };

        bytes = bytes.saturating_add(size);
        read += 1;
        if let Some(text) = map.read(pool).await {
            for file in read_source_map_sources(&text) {
                if !files.contains(&file) && files.len() < MAX_SOURCE_MAP_FILES {
                    files.push(file);
                }
            }
        }
    }
    files
}

fn to_plan(
    dashboard: &DashboardUrl,
    project_id: Uuid,
    owner: &TelemetryLeakFixOwner,
    issues_all: &[IssueRow],
    group: TelemetryLeakRepositoryGroup,
) -> TelemetryLeakFixPlan {
    let decision = decide_telemetry_leak_fix(&group.leaks);
    let mut issue_ids: Vec<String> = Vec::new();
    for leak in &decision.leaks {
        if !issue_ids.contains(&leak.issue_id) {
            issue_ids.push(leak.issue_id.clone());
        }
    }
    let risk_of = |issue_id: &str| -> i32 {
        issues_all
            .iter()
            .find(|i| i.id.to_string().eq_ignore_ascii_case(issue_id))
            .map(|i| i.risk_score)
            .unwrap_or(0)
    };
    let mut issues: Vec<TelemetryLeakFixIssue> = issue_ids
        .into_iter()
        .filter_map(|issue_id| {
            let issue = issues_all
                .iter()
                .find(|i| i.id.to_string().eq_ignore_ascii_case(&issue_id))?;
            let leak = decision.leaks.iter().find(|l| l.issue_id == issue_id)?;
            Some(TelemetryLeakFixIssue {
                issue_id: issue_id.clone(),
                title: issue.title.clone(),
                check_id: issue.check_id.clone(),
                signal: leak.signal,
                issue_url: Some(issue_page_url(dashboard, project_id, &issue_id)),
            })
        })
        .collect();
    issues.sort_by_key(|left| std::cmp::Reverse(risk_of(&left.issue_id)));
    issues.truncate(MAX_TELEMETRY_LEAK_ISSUES);

    let service_id = owner.id.to_string().to_lowercase();
    let repo_id_str = group
        .repository
        .as_ref()
        .map(|r| r.id.to_string().to_lowercase());
    let start_files = telemetry_leak_start_files(&decision.leaks);
    let has_secrets = decision.leaks.iter().any(|l| l.is_secret);
    let risk_score = issues.first().map(|i| risk_of(&i.issue_id)).unwrap_or(0);
    let riskiest_issue_id = issues
        .first()
        .map(|i| i.issue_id.clone())
        .or_else(|| decision.leaks.first().map(|l| l.issue_id.clone()))
        .unwrap_or_default();
    let plan_key =
        telemetry_leak_fix_plan_key(&service_id, repo_id_str.as_deref(), &decision.leaks);
    let fingerprint = telemetry_leak_fix_fingerprint(
        &service_id,
        repo_id_str.as_deref(),
        decision.strategy,
        &decision.leaks,
        &start_files,
    );

    TelemetryLeakFixPlan {
        owner_kind: owner.kind,
        service_id,
        service_name: owner.name.clone(),
        repository: group.repository,
        choice: group.choice,
        folder: group.folder,
        decision,
        start_files,
        issues,
        has_secrets,
        risk_score,
        riskiest_issue_id,
        plan_key,
        fingerprint,
    }
}

async fn plan_owner(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    owner: TelemetryLeakFixOwner,
    issues: Vec<IssueRow>,
    mut findings: Vec<ServiceLeakFinding>,
) -> Result<Vec<TelemetryLeakFixPlan>, DbError> {
    if findings.is_empty() {
        return Ok(Vec::new());
    }
    let is_application = owner.kind == TelemetryLeakFixOwnerKind::RumApplication;
    findings.sort_by(|left, right| {
        right
            .issue
            .risk_score
            .cmp(&left.issue.risk_score)
            .then_with(|| right.finding.match_count.cmp(&left.finding.match_count))
    });
    findings.truncate(MAX_TELEMETRY_LEAKS_PER_FIX);

    let (namer, _) = read_data_types(deps.pool, project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let setup = scan_setup(deps.pool, project_id, deps.encryption_secret, deps.now)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

    let to_locate: Vec<TelemetryLeakFindingToLocate> = findings
        .iter()
        .map(|entry| TelemetryLeakFindingToLocate {
            finding_id: entry.finding.id.to_string().to_lowercase(),
            store_kind: entry.store.kind.clone(),
            owner_id: owner.id.to_string().to_lowercase(),
            source_map_service_id: owner
                .source_map_service_id
                .map(|id| id.to_string().to_lowercase()),
            location: entry.finding.location.clone(),
            data_type_id: entry.finding.data_type_id.clone(),
            sample_records: read_finding_sample_records(entry.finding.sample_records.as_ref()),
            last_seen_at: entry.finding.last_seen_at,
            is_found_by_model: entry.finding.is_found_by_model,
        })
        .collect();

    let name_of = |data_type_id: &str| namer.name_of(data_type_id, None);
    let located = locate_findings(
        deps.pool,
        deps.clickhouse,
        project_id,
        &to_locate,
        &setup,
        &name_of,
        deps.now,
    )
    .await;

    let to_place: Vec<TelemetryLeakToPlace> = findings
        .iter()
        .map(|entry| {
            let key = scrub_target(Some(&entry.store.kind), &entry.finding.location)
                .and_then(|t| t.key)
                .or_else(|| rum_session_key(&entry.finding.location));
            let fid = entry.finding.id.to_string().to_lowercase();
            TelemetryLeakToPlace {
                issue_id: entry.issue.id.to_string().to_lowercase(),
                data_store_id: entry.store.id.to_string().to_lowercase(),
                check_id: entry.issue.check_id.clone(),
                finding_id: Some(fid.clone()),
                signal: entry.signal,
                data_type_id: entry.finding.data_type_id.clone(),
                data_type_name: namer.name_of(
                    &entry.finding.data_type_id,
                    entry.finding.data_type_name.as_deref(),
                ),
                is_secret: telemetry_check_of_data_type(&entry.finding.data_type_id)
                    == SECRETS_IN_TELEMETRY,
                location: entry.finding.location.clone(),
                key,
                is_masked_by_scrub_rule: entry.is_masked_by_scrub_rule,
                places: located
                    .get(&fid)
                    .map(|l| l.places.clone())
                    .unwrap_or_default(),
            }
        })
        .collect();

    let repositories: Vec<ResolvableRepository> = match deps.code_tasks {
        Some(ct) => ct
            .resolvable_repositories(project_id)
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };

    let app_files: Option<Vec<String>> = if is_application {
        match owner.source_map_service_id {
            Some(sm_service_id) => {
                Some(read_source_map_files(deps.pool, project_id, sm_service_id).await)
            }
            None => None,
        }
    } else {
        None
    };

    let service_name_for_match = if is_application {
        owner
            .code_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&owner.name)
    } else {
        &owner.name
    };
    let code_tasks = deps.code_tasks;
    let owner_id = owner.id;
    let groups = choose_telemetry_leak_repositories(
        &to_place,
        service_name_for_match,
        &repositories,
        |repo| {
            let repo_id = repo.id;
            async move {
                let ct = code_tasks?;
                ct.read_repository_tree_as_root(project_id, repo_id)
                    .await
                    .ok()
                    .flatten()
            }
        },
        |repo| {
            let repo_id = repo.id;
            async move {
                if is_application {
                    return None;
                }
                let ct = code_tasks?;
                ct.service_folder_in_repository(project_id, repo_id, owner_id)
                    .await
            }
        },
        app_files.as_deref(),
    )
    .await;

    let mut plans: Vec<TelemetryLeakFixPlan> = groups
        .into_iter()
        .map(|group| to_plan(deps.dashboard, project_id, &owner, &issues, group))
        .collect();
    plans.sort_by_key(|left| std::cmp::Reverse(left.risk_score));
    Ok(plans)
}

/// Plans all telemetry leak fixes for one service (`TelemetryLeakFix.planService`).
pub async fn plan_service(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    service_id: Uuid,
) -> Result<Vec<TelemetryLeakFixPlan>, DbError> {
    plan_service_for(deps, project_id, service_id, &InteractionProps::root()).await
}

/// The fixes for one service of the leaks whose issues `reader` may read.
async fn plan_service_for(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    service_id: Uuid,
    reader: &InteractionProps,
) -> Result<Vec<TelemetryLeakFixPlan>, DbError> {
    let row = sqlx::query(
        r#"SELECT "_id", "name" FROM "Service"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(deps.pool)
    .await
    .map_err(db_err)?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    let service_name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_default();

    let kinds: Vec<String> = SERVICE_TELEMETRY_STORE_KINDS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let store_rows = sqlx::query(
        r#"SELECT "_id", "kind", "serviceId", "storeKey"
           FROM "DataStore"
           WHERE "projectId" = $1
             AND "serviceId" = $2
             AND "kind" = ANY($3)
             AND COALESCE("isArchived", false) = false
             AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(service_id)
    .bind(&kinds)
    .bind(MAX_STORES_READ)
    .fetch_all(deps.pool)
    .await
    .map_err(db_err)?;

    let stores: Vec<StoreRow> = store_rows
        .into_iter()
        .filter_map(|r| {
            Some(StoreRow {
                id: r.try_get("_id").ok()?,
                kind: r.try_get("kind").ok()?,
                service_id: r.try_get("serviceId").ok().flatten(),
                store_key: r.try_get("storeKey").ok().flatten(),
            })
        })
        .collect();
    if stores.is_empty() {
        return Ok(Vec::new());
    }

    let (issues, findings) = read_leaks_of_stores(deps, project_id, &stores, reader).await?;
    plan_owner(
        deps,
        project_id,
        TelemetryLeakFixOwner {
            kind: TelemetryLeakFixOwnerKind::Service,
            id: service_id,
            name: service_name,
            code_name: None,
            source_map_service_id: None,
        },
        issues,
        findings,
    )
    .await
}

/// Plans all browser telemetry leak fixes for one RUM application (`TelemetryLeakFix.planRumApplication`).
#[cfg(any(test, feature = "testkit"))]
pub async fn plan_rum_application(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    rum_application_id: Uuid,
) -> Result<Vec<TelemetryLeakFixPlan>, DbError> {
    let root = InteractionProps::root();
    plan_rum_application_for(deps, project_id, rum_application_id, &root).await
}

/// The fixes for one RUM application of the leaks whose issues `reader` may read.
async fn plan_rum_application_for(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    rum_application_id: Uuid,
    reader: &InteractionProps,
) -> Result<Vec<TelemetryLeakFixPlan>, DbError> {
    let row = sqlx::query(
        r#"SELECT "_id", "name", "appIdentifier" FROM "RumApplication"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(rum_application_id)
    .bind(project_id)
    .fetch_optional(deps.pool)
    .await
    .map_err(db_err)?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    let name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_default();
    let app_identifier: String = row
        .try_get::<Option<String>, _>("appIdentifier")
        .ok()
        .flatten()
        .unwrap_or_default();
    let source_map_service_id: Option<Uuid> = if !app_identifier.is_empty() {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "Service"
               WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&app_identifier)
        .fetch_optional(deps.pool)
        .await
        .map_err(db_err)?
    } else {
        None
    };

    let app_id_str = rum_application_id.to_string().to_lowercase();
    let kinds: Vec<String> = RUM_TELEMETRY_STORE_KINDS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let store_keys: Vec<String> = RUM_TELEMETRY_STORE_KINDS
        .iter()
        .map(|k| telemetry_store_key(&app_id_str, k).to_lowercase())
        .collect();
    let store_rows = sqlx::query(
        r#"SELECT "_id", "kind", "serviceId", "storeKey"
           FROM "DataStore"
           WHERE "projectId" = $1
             AND "kind" = ANY($2)
             AND lower("storeKey") = ANY($3)
             AND COALESCE("isArchived", false) = false
             AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(&kinds)
    .bind(&store_keys)
    .bind(MAX_STORES_READ)
    .fetch_all(deps.pool)
    .await
    .map_err(db_err)?;

    let stores: Vec<StoreRow> = store_rows
        .into_iter()
        .filter_map(|r| {
            Some(StoreRow {
                id: r.try_get("_id").ok()?,
                kind: r.try_get("kind").ok()?,
                service_id: r.try_get("serviceId").ok().flatten(),
                store_key: r.try_get("storeKey").ok().flatten(),
            })
        })
        .collect();
    if stores.is_empty() {
        return Ok(Vec::new());
    }

    let (issues, findings) = read_leaks_of_stores(deps, project_id, &stores, reader).await?;
    let owner_name = if name.is_empty() {
        app_identifier.clone()
    } else {
        name
    };
    plan_owner(
        deps,
        project_id,
        TelemetryLeakFixOwner {
            kind: TelemetryLeakFixOwnerKind::RumApplication,
            id: rum_application_id,
            name: owner_name,
            code_name: (!app_identifier.is_empty()).then_some(app_identifier),
            source_map_service_id,
        },
        issues,
        findings,
    )
    .await
}

/// Picks the plan holding the most leaks of `issue_id` (`TelemetryLeakFix.planOfIssue`).
pub fn plan_of_issue<'a>(
    plans: &'a [TelemetryLeakFixPlan],
    issue_id: &str,
) -> Option<&'a TelemetryLeakFixPlan> {
    let target = issue_id.to_lowercase();
    let mut best: Option<&TelemetryLeakFixPlan> = None;
    let mut best_count = 0usize;
    for plan in plans {
        let count = plan
            .decision
            .leaks
            .iter()
            .filter(|l| l.issue_id == target)
            .count();
        if count > best_count {
            best = Some(plan);
            best_count = count;
        }
    }
    best
}

/// Finds an in-flight telemetry leak fix task for `(project_id, service_id, repository_id)`
/// (`TelemetryLeakFix.findFixOnItsWay` / `CodeFixOnItsWay.ofTelemetryLeaks`).
pub async fn find_fix_on_its_way(
    pool: &PgPool,
    project_id: Uuid,
    service_id: &str,
    repository_id: &str,
) -> Result<Option<Uuid>, DbError> {
    let terminal: Vec<String> = TERMINAL_AI_RUN_STATUSES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let needle = json!({
        "telemetryLeakFix": {
            "serviceId": service_id.to_lowercase()
        }
    });
    let repo_lower = repository_id.to_lowercase();
    let row = sqlx::query(
        r#"SELECT "turn"."_id" AS "turnId", "turn"."codeTaskId" AS "codeTaskId"
           FROM "AIRun" AS "turn"
           LEFT JOIN "AIRun" AS "task"
             ON "task"."_id" = "turn"."codeTaskId"
            AND "task"."projectId" = $1
            AND "task"."runType" = 'CodeFix'
            AND "task"."codeTaskId" IS NULL
            AND "task"."deletedAt" IS NULL
           WHERE "turn"."projectId" = $1
             AND "turn"."runType" = 'CodeFix'
             AND "turn"."deletedAt" IS NULL
             AND "turn"."status" <> ALL($2::text[])
             AND (
               ("turn"."taskContext" @> $3::jsonb
                 AND lower(COALESCE("turn"."codeRepositoryId"::text, '')) = $4
                 AND "turn"."codeFixTaskType" = 'FixSensitiveDataInTelemetry')
               OR ("task"."taskContext" @> $3::jsonb
                 AND lower(COALESCE("task"."codeRepositoryId"::text, '')) = $4
                 AND "task"."codeFixTaskType" = 'FixSensitiveDataInTelemetry')
             )
           ORDER BY "turn"."createdAt" DESC, "turn"."_id" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(&terminal)
    .bind(&needle)
    .bind(&repo_lower)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let code_task_id: Option<Uuid> = row.try_get("codeTaskId").map_err(db_err)?;
    let turn_id: Uuid = row.try_get("turnId").map_err(db_err)?;
    Ok(Some(code_task_id.unwrap_or(turn_id)))
}

/// Builds the `taskContext.telemetryLeakFix` object (without `request`) (`TelemetryLeakFix.toTaskContext`).
pub fn to_task_context(
    dashboard: &DashboardUrl,
    project_id: Uuid,
    plan: &TelemetryLeakFixPlan,
) -> Map<String, Value> {
    let is_application = plan.owner_kind == TelemetryLeakFixOwnerKind::RumApplication;
    let mut ctx = Map::new();
    if is_application {
        ctx.insert("ownerKind".to_string(), json!(plan.owner_kind.as_str()));
    }
    ctx.insert("serviceId".to_string(), json!(plan.service_id));
    ctx.insert("serviceName".to_string(), json!(plan.service_name));
    let subject = if plan.service_name.is_empty() {
        if is_application {
            "the application"
        } else {
            "the service"
        }
    } else {
        plan.service_name.as_str()
    };
    let title = if is_application {
        format!("Stop {subject} sending sensitive data from the browser")
    } else {
        format!("Stop {subject} writing sensitive data to its telemetry")
    };
    ctx.insert("title".to_string(), json!(title));
    ctx.insert(
        "strategy".to_string(),
        json!(plan.decision.strategy.as_str()),
    );
    ctx.insert("placeCount".to_string(), json!(plan.decision.place_count));
    ctx.insert("leaks".to_string(), json!(plan.decision.leaks));
    ctx.insert("issues".to_string(), json!(plan.issues));
    ctx.insert(
        "redactionKeys".to_string(),
        json!(plan.decision.redaction_keys),
    );
    ctx.insert(
        "redactionDataTypes".to_string(),
        json!(plan.decision.redaction_data_types),
    );
    ctx.insert("startFiles".to_string(), json!(plan.start_files));
    if let Some(folder) = plan.folder.as_deref().filter(|s| !s.is_empty()) {
        ctx.insert("folder".to_string(), json!(folder));
    }
    ctx.insert("hasSecrets".to_string(), json!(plan.has_secrets));
    ctx.insert(
        "issuesUrl".to_string(),
        json!(issues_page_url(dashboard, project_id)),
    );
    ctx
}

async fn list_askable_repositories(
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    props: &InteractionProps,
) -> Vec<(Uuid, String)> {
    if props.is_root {
        return Vec::new();
    }
    let Some(ct) = code_tasks else {
        return Vec::new();
    };
    let readable = match ct.list_readable_repositories(props, project_id).await {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let ids: Vec<Uuid> = readable.iter().map(|r| r.id).collect();
    let askable_ids: HashSet<Uuid> = match ct.askable_repository_ids(props, project_id, &ids).await
    {
        Ok(set) => set,
        Err(_) => return Vec::new(),
    };
    readable
        .into_iter()
        .filter(|r| askable_ids.contains(&r.id))
        .map(|r| {
            let name = r
                .name
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| r.id.to_string());
            (r.id, name)
        })
        .collect()
}

/// Formats `plan` as JSON for the Dashboard / caller (`TelemetryLeakFix.toPlanJSON`).
pub async fn to_plan_json(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    plan: &TelemetryLeakFixPlan,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let askable = list_askable_repositories(deps.code_tasks, project_id, props).await;
    let decided = plan.repository.as_ref().and_then(|repo| {
        askable
            .iter()
            .find(|(id, _)| *id == repo.id)
            .map(|(id, name)| {
                let display = if name.is_empty() {
                    repo.repository_name.clone()
                } else {
                    name.clone()
                };
                (*id, display)
            })
    });
    let repository = match (&decided, plan.choice) {
        (Some((id, name)), Some(choice)) => Some(json!({
            "id": id.to_string().to_lowercase(),
            "name": name,
            "choice": choice,
        })),
        _ => None,
    };

    let existing = if let Some((repo_id, _)) = &decided {
        let task_id = find_fix_on_its_way(
            deps.pool,
            project_id,
            &plan.service_id,
            &repo_id.to_string(),
        )
        .await?;
        match (task_id, deps.code_tasks) {
            (Some(tid), Some(ct)) => {
                ct.read_data_security_code_fix_task(
                    props,
                    project_id,
                    tid,
                    Some(plan.issues.len()),
                    Some(&plan.service_name),
                )
                .await
            }
            _ => None,
        }
    } else {
        None
    };

    let mut obj = Map::new();
    if plan.owner_kind == TelemetryLeakFixOwnerKind::RumApplication {
        obj.insert("ownerKind".to_string(), json!(plan.owner_kind.as_str()));
    }
    obj.insert("serviceId".to_string(), json!(plan.service_id));
    obj.insert("serviceName".to_string(), json!(plan.service_name));
    obj.insert(
        "strategy".to_string(),
        json!(plan.decision.strategy.as_str()),
    );
    obj.insert("placeCount".to_string(), json!(plan.decision.place_count));
    obj.insert("leaks".to_string(), json!(plan.decision.leaks));
    obj.insert("issues".to_string(), json!(plan.issues));
    obj.insert(
        "redactionKeys".to_string(),
        json!(plan.decision.redaction_keys),
    );
    obj.insert(
        "redactionDataTypes".to_string(),
        json!(plan.decision.redaction_data_types),
    );
    obj.insert("startFiles".to_string(), json!(plan.start_files));
    if let Some(folder) = plan.folder.as_deref().filter(|s| !s.is_empty()) {
        obj.insert("folder".to_string(), json!(folder));
    }
    obj.insert("hasSecrets".to_string(), json!(plan.has_secrets));
    if let Some(repo) = repository {
        obj.insert("repository".to_string(), repo);
    } else {
        let repos: Vec<Value> = askable
            .into_iter()
            .map(|(id, name)| json!({ "id": id.to_string().to_lowercase(), "name": name }))
            .collect();
        obj.insert("repositories".to_string(), Value::Array(repos));
    }
    obj.insert("fingerprint".to_string(), json!(plan.fingerprint));
    if let Some(existing) = existing {
        obj.insert("existing".to_string(), existing);
    }
    Ok(Value::Object(obj))
}

/// Plans Fix with AI for a single telemetry issue (`TelemetryLeakFix.planForIssue`), with the
/// other leaks of its service or application that the caller may read.
pub async fn plan_for_issue(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    issue_id: Uuid,
    props: &InteractionProps,
) -> Result<(Value, Option<TelemetryLeakFixPlan>), DbError> {
    if !props.is_root {
        let table = find_table("DataSecurityIssue")
            .ok_or_else(|| DbError::Database("DataSecurityIssue table missing".to_string()))?;
        let mut q = Map::new();
        q.insert("_id".to_string(), json!(issue_id.to_string()));
        q.insert("projectId".to_string(), json!(project_id.to_string()));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let found = deps
            .service
            .find_by(table, q, Some(&select), None, 0, 1, props, false)
            .await?;
        if found.rows.is_empty() {
            return Err(DbError::NotFound("Issue not found.".to_string()));
        }
    }

    let issue_row = sqlx::query(
        r#"SELECT "_id", "checkId", "dataStoreId"
           FROM "DataSecurityIssue"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(issue_id)
    .bind(project_id)
    .fetch_optional(deps.pool)
    .await
    .map_err(db_err)?;
    let Some(issue_row) = issue_row else {
        return Err(DbError::BadData("Issue not found.".to_string()));
    };
    let check_id: String = issue_row
        .try_get::<Option<String>, _>("checkId")
        .ok()
        .flatten()
        .unwrap_or_default();
    let data_store_id: Option<Uuid> = issue_row.try_get("dataStoreId").ok().flatten();

    let Some((owner_kind, owner_id)) =
        owner_of_issue(deps.pool, project_id, &check_id, data_store_id).await?
    else {
        return Ok((
            json!({ "plan": Value::Null, "message": TELEMETRY_FIX_NOT_A_SERVICE_MESSAGE }),
            None,
        ));
    };

    let is_application = owner_kind == TelemetryLeakFixOwnerKind::RumApplication;
    let plans = if is_application {
        plan_rum_application_for(deps, project_id, owner_id, props).await?
    } else {
        plan_service_for(deps, project_id, owner_id, props).await?
    };

    let issue_id_str = issue_id.to_string().to_lowercase();
    let Some(plan) = plan_of_issue(&plans, &issue_id_str).cloned() else {
        return Ok((
            json!({
                "plan": Value::Null,
                "message": if is_application {
                    TELEMETRY_FIX_NOTHING_TO_FIX_IN_APPLICATION_MESSAGE
                } else {
                    TELEMETRY_FIX_NOTHING_TO_FIX_MESSAGE
                }
            }),
            None,
        ));
    };

    let plan_json = to_plan_json(deps, project_id, &plan, props).await?;
    Ok((json!({ "plan": plan_json }), Some(plan)))
}

/// Starts a telemetry leak fix Code task for `plan` (`TelemetryLeakFix.start`), for the AI `rules`
/// that proposed it.
pub async fn start_telemetry_leak_fix(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    plan: &TelemetryLeakFixPlan,
    props: &InteractionProps,
    requested_repository_id: Option<&str>,
    rules: &StartedByRules,
    triggered_by_security_case_id: Option<Uuid>,
) -> Result<(DataSecurityFixResult, bool), DbError> {
    let requested = requested_repository_id
        .map(str::trim)
        .filter(|id| is_js_uuid(id))
        .map(str::to_lowercase)
        .or_else(|| {
            plan.repository
                .as_ref()
                .map(|r| r.id.to_string().to_lowercase())
        })
        .unwrap_or_default();

    if !requested.is_empty() {
        if let Some(on_its_way) =
            find_fix_on_its_way(deps.pool, project_id, &plan.service_id, &requested).await?
        {
            return Ok((
                DataSecurityFixResult {
                    message: TELEMETRY_FIX_ON_ITS_WAY_MESSAGE.to_string(),
                    ai_run_id: Some(on_its_way.to_string()),
                    repositories: None,
                },
                true,
            ));
        }
    }

    let Some(code_tasks) = deps.code_tasks else {
        return Err(DbError::BadData(
            "Code is not available on this server.".to_string(),
        ));
    };
    let issue_ids: Vec<Uuid> = plan
        .issues
        .iter()
        .filter_map(|i| Uuid::parse_str(&i.issue_id).ok())
        .collect();
    let fix_ctx = to_task_context(deps.dashboard, project_id, plan);
    let is_application = plan.owner_kind == TelemetryLeakFixOwnerKind::RumApplication;
    let prompt_text = build_telemetry_leak_fix_request(
        plan.owner_kind,
        &plan.service_name,
        plan.folder.as_deref(),
        plan.decision.strategy,
        plan.decision.place_count,
        &plan.decision.leaks,
        &plan.decision.redaction_keys,
        &plan.decision.redaction_data_types,
        &plan.start_files,
    );

    let result = request_telemetry_leak_fix(
        deps.service,
        deps.pool,
        code_tasks,
        props,
        project_id,
        &issue_ids,
        (!requested.is_empty()).then_some(requested.as_str()),
        fix_ctx,
        &plan.service_name,
        plan.has_secrets,
        is_application,
        rules,
        triggered_by_security_case_id,
        move || async move {
            Ok(FixRequest {
                text: prompt_text,
                data: Data::Null,
                text_that_reads_like_instructions: Vec::new(),
            })
        },
    )
    .await?;

    if result.ai_run_id.is_some()
        && props
            .user_id
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty())
    {
        let repo_for_lane = if !requested.is_empty() {
            Some(requested.clone())
        } else {
            plan.repository.as_ref().map(|r| r.id.to_string())
        };
        let lane = telemetry_leak_fix_lane(&plan.service_id, repo_for_lane.as_deref());
        let _ = expire_waiting_in_lane(
            deps.pool,
            project_id,
            ProposalKind::FixTelemetryLeaksInCode,
            &lane,
            deps.now,
        )
        .await;
    }

    Ok((result, false))
}

/// Runs Fix with AI on a telemetry issue (`TelemetryLeakFix.runForIssue`).
pub async fn run_for_issue(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    issue_id: Uuid,
    props: &InteractionProps,
    code_repository_id: Option<&str>,
    expected_plan_fingerprint: Option<&str>,
) -> Result<Value, DbError> {
    let (planned_result, plan_opt) = plan_for_issue(deps, project_id, issue_id, props).await?;
    let plan_json = planned_result.get("plan").cloned().unwrap_or(Value::Null);
    let Some(plan) = plan_opt else {
        let message = planned_result
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(TELEMETRY_FIX_NOTHING_TO_FIX_MESSAGE);
        return Ok(json!({ "message": message }));
    };
    if plan_json.is_null() {
        let message = planned_result
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(TELEMETRY_FIX_NOTHING_TO_FIX_MESSAGE);
        return Ok(json!({ "message": message }));
    }

    if let Some(expected) = expected_plan_fingerprint {
        if expected != plan.fingerprint {
            return Ok(json!({
                "message": TELEMETRY_FIX_CHANGED_MESSAGE,
                "plan": plan_json,
            }));
        }
    }

    let picked = code_repository_id
        .map(str::trim)
        .filter(|id| is_js_uuid(id));
    let decided_repo_id = plan_json
        .get("repository")
        .and_then(|r| r.get("id"))
        .and_then(Value::as_str);

    if picked.is_none() && decided_repo_id.is_none() {
        let repositories = plan_json
            .get("repositories")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let is_application = plan.owner_kind == TelemetryLeakFixOwnerKind::RumApplication;
        let message = if !repositories.is_empty() {
            if is_application {
                "Choose the repository that holds this application's front-end code."
            } else {
                "Choose the repository that holds this service's code."
            }
        } else if is_application {
            "Connect the repository that holds this application's front-end code under Code, then ask again. If it is connected already, asking OneUptime AI to change it takes permission to edit it in Code - ask a Project Admin for it."
        } else {
            "Connect the repository that holds this service's code under Code, then ask again. If it is connected already, asking OneUptime AI to change it takes permission to edit it in Code - ask a Project Admin for it."
        };
        return Ok(json!({
            "message": message,
            "repositories": repositories,
            "plan": plan_json,
        }));
    }

    let (result, was_already_asked) = start_telemetry_leak_fix(
        deps,
        project_id,
        &plan,
        props,
        picked.or(decided_repo_id),
        &StartedByRules::default(),
        None,
    )
    .await?;

    let mut out = Map::new();
    out.insert("message".to_string(), json!(result.message));
    if let Some(ai_run_id) = result.ai_run_id {
        out.insert("aiRunId".to_string(), json!(ai_run_id));
    }
    if let Some(repos) = result.repositories {
        out.insert("repositories".to_string(), json!(repos));
    }
    if was_already_asked {
        out.insert("wasAlreadyAsked".to_string(), Value::Bool(true));
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_model_hooks::telemetry_source_map::compress_source_map_brotli;

    #[test]
    fn reads_clean_source_map_sources_ignoring_dependencies_and_webpack() {
        let map = r#"{
            "version": 3,
            "sources": [
                "webpack://web-app/./src/pages/checkout.tsx",
                "webpack://web-app/./node_modules/react/index.js",
                "webpack/runtime/bootstrap",
                "src/pages/checkout.tsx",
                "src/lib/telemetry.ts"
            ]
        }"#;
        let files = read_source_map_sources(map);
        assert_eq!(
            files,
            vec!["src/pages/checkout.tsx", "src/lib/telemetry.ts"]
        );
    }

    /// The files of the newest release, from its newest maps that together are not larger than
    /// [`MAX_SOURCE_MAP_BYTES_READ`].
    #[tokio::test]
    async fn an_applications_files_are_read_from_its_newest_stored_maps(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (project, service) = (Uuid::new_v4(), Uuid::new_v4());
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        let whole_budget = i32::try_from(MAX_SOURCE_MAP_BYTES_READ)?;
        for (minutes_ago, release, file, size) in [
            (1, "2.0.0", "src/pay.ts", None),
            (2, "2.0.0", "src/too-large.ts", Some(whole_budget)),
            (3, "2.0.0", "src/cart.ts", None),
            (4, "1.0.0", "src/old.ts", None),
        ] {
            let map = json!({ "version": 3, "sources": [file], "mappings": "" }).to_string();
            let size_in_bytes = i32::try_from(map.len())?;
            sqlx::query(
                r#"INSERT INTO "TelemetrySourceMapContent" ("_id", "version", "projectId",
                       "serviceId", "contentHash", "sizeInBytes", "compressedContent")
                   VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(service)
            .bind(file)
            .bind(size_in_bytes)
            .bind(compress_source_map_brotli(&map)?)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TelemetrySourceMap" ("_id", "version", "projectId", "serviceId",
                       "serviceVersion", "bundlePath", "contentHash", "sizeInBytes", "createdAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $5, $6, now() - make_interval(mins => $7))"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(service)
            .bind(release)
            .bind(file)
            .bind(size.unwrap_or(size_in_bytes))
            .bind(minutes_ago)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;

        let files = read_source_map_files(&pool, project, service).await;
        assert_eq!(files, ["src/pay.ts", "src/cart.ts"]);
        Ok(())
    }
}
