//! What a framework's audit evidence is worked out from, by plain code (Node's
//! `Server/Utils/DataSecurity/AuditEvidenceReader.ts`, #10375, at `9d77202ce4e`).
//!
//! For each of the framework's requirements, over the period a person picked: the stores in its
//! scope, the checks that are evidence for it and which fail, its issues opened and fixed in the
//! period and how fast, its accepted risks with their reasons and expiry, and the resources that
//! turned it off, with theirs (named as the reader may read them). Then the issue history the
//! evidence cites.

use super::checks::{check_of, DataSecurityCheck};
use super::compliance::{
    checks_for_requirement, is_store_in_framework_scope, scope_exclusions, ScopeStore,
};
use super::kinds::is_declared_kind;
use super::resource_compliance::{ResourceCompliance, ScopedStore, StoreRow};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most of a project's stores audit evidence reads (`MAX_STORES`).
const MAX_STORES: i64 = 10_000;
/// The most of a project's issues audit evidence reads (`MAX_ISSUES`).
const MAX_ISSUES: i64 = 20_000;
/// The most issues of the history an export lists, the latest first (`MAX_EVIDENCE_HISTORY`).
pub const MAX_EVIDENCE_HISTORY: usize = 500;

const HOUR_IN_MS: f64 = 60.0 * 60.0 * 1000.0;

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// The middle value of a list, or `None` for none (`median`).
pub fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        Some(sorted[middle])
    } else {
        Some((sorted[middle - 1] + sorted[middle]) / 2.0)
    }
}

/// One issue input for building requirement evidence (`EvidenceIssueInput`).
#[derive(Debug, Clone)]
pub struct EvidenceIssueInput {
    /// Issue id.
    pub id: String,
    /// Issue title.
    pub title: String,
    /// Check id.
    pub check_id: String,
    /// Severity string.
    pub severity: String,
    /// Status string (`Open`, `Resolved`, `Accepted`, ...).
    pub status: String,
    /// Store id.
    pub store_id: String,
    /// First detected timestamp.
    pub first_detected_at: Option<DateTime<Utc>>,
    /// Resolved timestamp.
    pub resolved_at: Option<DateTime<Utc>>,
    /// Accepted reason.
    pub accepted_reason: Option<String>,
    /// Accepted until timestamp.
    pub accepted_until: Option<DateTime<Utc>>,
}

/// One issue in the audit evidence issue history (`DataSecurityEvidenceIssue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceIssueHistoryRow {
    /// Issue id.
    pub issue_id: String,
    /// Issue title.
    pub title: String,
    /// Store name.
    pub store_name: String,
    /// Check id.
    pub check_id: String,
    /// Severity.
    pub severity: String,
    /// Status.
    pub status: String,
    /// Opened ISO timestamp.
    pub opened_at: String,
    /// Resolved ISO timestamp when resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    /// Whole hours to fix when resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hours_to_fix: Option<i64>,
}

/// One accepted risk under a requirement (`AiEvidenceRequirement.acceptedRisks[i]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceAcceptedRisk {
    /// Issue id.
    pub issue_id: String,
    /// Issue title.
    pub issue_title: String,
    /// Accepted reason.
    pub accepted_reason: String,
    /// Accepted until timestamp.
    pub accepted_until: Option<DateTime<Utc>>,
    /// Store name.
    pub store_name: String,
}

/// One turned-off compliance setting under a requirement (`AiEvidenceRequirement.turnedOff[i]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceTurnedOff {
    /// Setting id.
    pub id: String,
    /// Resource name.
    pub resource_name: String,
    /// Resource kind.
    pub resource_kind: String,
    /// Note / reason.
    pub reason: String,
    /// True if the whole framework was turned off on the resource.
    pub is_whole_framework: bool,
}

/// One requirement's worked-out evidence (`AiEvidenceRequirement`).
#[derive(Debug, Clone, PartialEq)]
pub struct EvidenceRequirement {
    /// Requirement identifier (`"Art. 32"`).
    pub requirement: String,
    /// Requirement title.
    pub title: String,
    /// Requirement status (`"Passing"`, `"Failing"`, `"Not evaluated"`, `"Turned off"`).
    pub status: String,
    /// Readable stores in scope `(id, name)`.
    pub stores: Vec<(String, String)>,
    /// Number of checks mapped to this requirement.
    pub checks: usize,
    /// Titles of checks failing on at least one store in scope.
    pub failing_checks: Vec<String>,
    /// Number of distinct stores with an open issue of this requirement.
    pub failing_stores: usize,
    /// Number of open issues.
    pub open_issues: usize,
    /// Number of issues opened in the period.
    pub opened: usize,
    /// Number of issues resolved in the period.
    pub fixed: usize,
    /// Number of issues still open.
    pub still_open: usize,
    /// Median hours to fix across issues resolved in the period.
    pub median_hours_to_fix: Option<f64>,
    /// Accepted risks readable by the caller.
    pub accepted_risks: Vec<EvidenceAcceptedRisk>,
    /// Turned-off settings covering this requirement (or the whole framework).
    pub turned_off: Vec<EvidenceTurnedOff>,
}

/// One scored framework requirement as read from `ResourceCompliance::project_compliance`.
#[derive(Debug, Clone)]
pub struct ScoredRequirement {
    /// Requirement identifier.
    pub requirement: String,
    /// Requirement title.
    pub title: String,
    /// Requirement status.
    pub status: String,
    /// Mapped check ids.
    pub check_ids: Vec<String>,
}

/// One scored framework summary as read from `ResourceCompliance::project_compliance`.
#[derive(Debug, Clone)]
pub struct ScoredFramework {
    /// Framework identifier.
    pub framework: String,
    /// Full name.
    pub full_name: String,
    /// Scope description.
    pub scope: String,
    /// Score (`0..=100`, or `None` when not evaluated).
    pub score: Option<i64>,
    /// Number of stores in scope.
    pub stores_in_scope: i64,
    /// Scored requirements.
    pub requirements: Vec<ScoredRequirement>,
    /// Turned-off entries returned by `project_compliance`.
    pub turned_off: Vec<TurnedOffEntry>,
}

/// One turned-off entry from `project_compliance`.
#[derive(Debug, Clone)]
pub struct TurnedOffEntry {
    /// Setting id.
    pub id: String,
    /// Resource name.
    pub resource_name: String,
    /// Resource kind.
    pub resource_kind: String,
    /// Requirement name, or `None` for the whole framework.
    pub requirement: Option<String>,
    /// Reason / note.
    pub note: String,
}

/// Result of [`read_audit_evidence`] (`AuditEvidenceRead`).
#[derive(Debug, Clone)]
pub struct AuditEvidenceRead {
    /// Scored framework summary.
    pub framework: ScoredFramework,
    /// Per-requirement worked-out evidence.
    pub requirements: Vec<EvidenceRequirement>,
    /// Issue history in the period (newest first, up to [`MAX_EVIDENCE_HISTORY`]).
    pub issue_history: Vec<EvidenceIssueHistoryRow>,
    /// Lowercased ids of stores in the framework's scope that the caller may read.
    pub readable_store_ids: Vec<String>,
    /// Whether that is every store in the framework's scope.
    pub reads_every_store: bool,
}

fn time_ms(at: Option<DateTime<Utc>>) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)]
    at.map(|ts| ts.timestamp_millis() as f64)
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `buildRequirementEvidence`: one requirement's evidence, pure.
pub fn build_requirement_evidence(
    requirement: &ScoredRequirement,
    checks: &[&'static DataSecurityCheck],
    stores: &[(String, String)],
    readable: &HashSet<String>,
    issues: &[EvidenceIssueInput],
    turned_off: &[TurnedOffEntry],
    since: DateTime<Utc>,
) -> EvidenceRequirement {
    let covered: HashSet<String> = stores.iter().map(|(id, _)| id.to_lowercase()).collect();
    let check_ids: HashSet<&str> = checks.iter().map(|check| check.id).collect();
    let names: HashMap<String, &str> = stores
        .iter()
        .map(|(id, name)| (id.to_lowercase(), name.as_str()))
        .collect();
    let relevant: Vec<&EvidenceIssueInput> = issues
        .iter()
        .filter(|issue| {
            covered.contains(&issue.store_id.to_lowercase())
                && check_ids.contains(issue.check_id.as_str())
        })
        .collect();
    let open: Vec<&&EvidenceIssueInput> = relevant
        .iter()
        .filter(|issue| issue.status == "Open")
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let since_ms = since.timestamp_millis() as f64;
    let opened = relevant
        .iter()
        .filter(|issue| time_ms(issue.first_detected_at).is_some_and(|t| t >= since_ms))
        .count();
    let fixed: Vec<&&EvidenceIssueInput> = relevant
        .iter()
        .filter(|issue| {
            issue.status == "Resolved" && time_ms(issue.resolved_at).is_some_and(|t| t >= since_ms)
        })
        .collect();
    let hours_to_fix: Vec<f64> = fixed
        .iter()
        .filter_map(|issue| {
            let start = time_ms(issue.first_detected_at)?;
            let end = time_ms(issue.resolved_at)?;
            let hours = (end - start) / HOUR_IN_MS;
            (hours.is_finite() && hours >= 0.0).then_some(hours)
        })
        .collect();
    let failing: HashSet<&str> = open.iter().map(|issue| issue.check_id.as_str()).collect();
    let failing_stores: HashSet<String> = open
        .iter()
        .map(|issue| issue.store_id.to_lowercase())
        .collect();
    let readable_stores: Vec<(String, String)> = stores
        .iter()
        .filter(|(id, _)| readable.contains(&id.to_lowercase()))
        .cloned()
        .collect();
    let accepted_risks: Vec<EvidenceAcceptedRisk> = relevant
        .iter()
        .filter(|issue| {
            issue.status == "Accepted" && readable.contains(&issue.store_id.to_lowercase())
        })
        .map(|issue| EvidenceAcceptedRisk {
            issue_id: issue.id.clone(),
            issue_title: issue.title.clone(),
            accepted_reason: issue.accepted_reason.clone().unwrap_or_default(),
            accepted_until: issue.accepted_until,
            store_name: names
                .get(&issue.store_id.to_lowercase())
                .copied()
                .unwrap_or_default()
                .to_string(),
        })
        .collect();
    let req_turned_off: Vec<EvidenceTurnedOff> = turned_off
        .iter()
        .filter(|entry| {
            entry.requirement.is_none()
                || entry.requirement.as_deref() == Some(requirement.requirement.as_str())
        })
        .map(|entry| EvidenceTurnedOff {
            id: entry.id.clone(),
            resource_name: entry.resource_name.clone(),
            resource_kind: entry.resource_kind.clone(),
            reason: entry.note.clone(),
            is_whole_framework: entry.requirement.is_none(),
        })
        .collect();
    EvidenceRequirement {
        requirement: requirement.requirement.clone(),
        title: requirement.title.clone(),
        status: requirement.status.clone(),
        stores: readable_stores,
        checks: checks.len(),
        failing_checks: checks
            .iter()
            .filter(|check| failing.contains(check.id))
            .map(|check| check.title.to_string())
            .collect(),
        failing_stores: failing_stores.len(),
        open_issues: open.len(),
        opened,
        fixed: fixed.len(),
        still_open: open.len(),
        median_hours_to_fix: median(&hours_to_fix),
        accepted_risks,
        turned_off: req_turned_off,
    }
}

/// `buildEvidenceIssueHistory`: issues opened or fixed in the period, latest first, up to
/// [`MAX_EVIDENCE_HISTORY`].
pub fn build_evidence_issue_history(
    issues: &[EvidenceIssueInput],
    store_names: &HashMap<String, String>,
    readable: &HashSet<String>,
    since: DateTime<Utc>,
) -> Vec<EvidenceIssueHistoryRow> {
    #[allow(clippy::cast_precision_loss)]
    let since_ms = since.timestamp_millis() as f64;
    let mut matching: Vec<&EvidenceIssueInput> = issues
        .iter()
        .filter(|issue| {
            readable.contains(&issue.store_id.to_lowercase())
                && (time_ms(issue.first_detected_at).is_some_and(|t| t >= since_ms)
                    || (issue.status == "Resolved"
                        && time_ms(issue.resolved_at).is_some_and(|t| t >= since_ms)))
        })
        .collect();
    matching.sort_by(|a, b| {
        let ta = time_ms(a.first_detected_at).unwrap_or(0.0);
        let tb = time_ms(b.first_detected_at).unwrap_or(0.0);
        tb.total_cmp(&ta)
    });
    matching
        .into_iter()
        .take(MAX_EVIDENCE_HISTORY)
        .map(|issue| {
            let resolved_at = (issue.status == "Resolved")
                .then_some(issue.resolved_at)
                .flatten();
            let hours_to_fix = match (issue.first_detected_at, resolved_at) {
                (Some(opened), Some(resolved)) => {
                    #[allow(clippy::cast_precision_loss)]
                    let hours = (resolved.timestamp_millis() - opened.timestamp_millis()) as f64
                        / HOUR_IN_MS;
                    (hours.is_finite() && hours >= 0.0).then_some(hours.round() as i64)
                }
                _ => None,
            };
            EvidenceIssueHistoryRow {
                issue_id: issue.id.clone(),
                title: issue.title.clone(),
                store_name: store_names
                    .get(&issue.store_id.to_lowercase())
                    .cloned()
                    .unwrap_or_default(),
                check_id: issue.check_id.clone(),
                severity: issue.severity.clone(),
                status: issue.status.clone(),
                opened_at: issue.first_detected_at.map(iso).unwrap_or_default(),
                resolved_at: resolved_at.map(iso),
                hours_to_fix,
            }
        })
        .collect()
}

fn parse_scored_framework(value: &Value) -> Option<ScoredFramework> {
    let obj = value.as_object()?;
    let framework = obj.get("framework")?.as_str()?.to_string();
    let full_name = obj
        .get("fullName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let scope = obj
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let score = obj.get("score").and_then(Value::as_i64);
    let stores_in_scope = obj
        .get("storesInScope")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let requirements = obj
        .get("requirements")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let req = item.as_object()?;
                    Some(ScoredRequirement {
                        requirement: req.get("requirement")?.as_str()?.to_string(),
                        title: req
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        status: req
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        check_ids: req
                            .get("checkIds")
                            .and_then(Value::as_array)
                            .map(|ids| {
                                ids.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let turned_off = obj
        .get("turnedOff")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let entry = item.as_object()?;
                    let resource = entry.get("resource")?.as_object()?;
                    Some(TurnedOffEntry {
                        id: entry
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        resource_name: resource
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        resource_kind: resource
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        requirement: entry
                            .get("requirement")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        note: entry
                            .get("note")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(ScoredFramework {
        framework,
        full_name,
        scope,
        score,
        stores_in_scope,
        requirements,
        turned_off,
    })
}

fn texts_of(value: Option<Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// `AuditEvidenceReader.read`: reads all stores, exclusions, issues, and turned-off settings for
/// `framework` over the last `period_in_days` days.
pub async fn read_audit_evidence(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    framework_name: &str,
    period_in_days: i64,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<AuditEvidenceRead, DbError> {
    let rc = ResourceCompliance { service, pool };
    let compliance_value = rc.project_compliance(project_id, props).await?;
    let framework = compliance_value
        .get("frameworks")
        .and_then(Value::as_array)
        .and_then(|frameworks| {
            frameworks.iter().find(|entry| {
                entry.get("framework").and_then(Value::as_str) == Some(framework_name)
            })
        })
        .and_then(parse_scored_framework)
        .ok_or_else(|| DbError::BadData("This framework could not be found.".to_string()))?;

    type RawStoreRow = (
        Uuid,
        Option<String>,
        String,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Value>,
        Option<Value>,
        bool,
        bool,
    );
    let raw_stores: Vec<RawStoreRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "kind", "cloudResourceId", "serviceId", "databaseServerId",
                  "dataTypeIds", "subjectCountries",
                  ("configurationReadAt" IS NOT NULL OR "contentScannedAt" IS NOT NULL) AS "isEvaluated",
                  ("lastActivityAt" IS NOT NULL) AS "isLastUseKnown"
           FROM "DataStore"
           WHERE "projectId" = $1 AND COALESCE("isArchived", false) = false AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_STORES)
    .fetch_all(pool)
    .await
    .map_err(db)?;

    let mut store_rows: Vec<StoreRow> = Vec::new();
    let mut store_names: HashMap<String, String> = HashMap::new();
    for (
        id,
        name,
        kind,
        cloud_id,
        svc_id,
        db_id,
        dt_ids,
        countries,
        is_evaluated,
        is_last_use_known,
    ) in raw_stores
    {
        if is_declared_kind(&kind) {
            continue;
        }
        store_names.insert(id.to_string().to_lowercase(), name.unwrap_or_default());
        store_rows.push(StoreRow {
            id,
            cloud_resource_id: cloud_id,
            service_id: svc_id,
            database_server_id: db_id,
            data_type_ids: texts_of(dt_ids),
            subject_countries: texts_of(countries),
            is_evaluated,
            is_last_use_known,
        });
    }

    // Stores readable by the caller (label-scoped roles only see their stores named).
    let store_table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("DataStore is not in the schema.".to_string()))?;
    let mut readable_query = Map::new();
    readable_query.insert("projectId".to_string(), json!(project_id.to_string()));
    readable_query.insert("isArchived".to_string(), json!(false));
    let readable_select = Map::from_iter([("_id".to_string(), json!(true))]);
    let readable_found = service
        .find_by(
            store_table,
            readable_query,
            Some(&readable_select),
            None,
            0,
            u32::try_from(MAX_STORES).unwrap_or(10_000),
            props,
            false,
        )
        .await?;
    let readable: HashSet<String> = readable_found
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str))
        .map(str::to_lowercase)
        .collect();

    let settings = rc.project_settings(project_id).await?;
    let scoped: Vec<ScopedStore> = rc.scoped_stores(&store_rows).await?;
    let scope_stores: Vec<ScopeStore> = scoped
        .iter()
        .map(|s| ScopeStore {
            id: s.input.id.clone(),
            owner: s.owner.clone(),
        })
        .collect();
    let exclusions = scope_exclusions(framework_name, &scope_stores, &settings);
    let in_scope: Vec<&ScopedStore> = scoped
        .iter()
        .filter(|store| {
            is_store_in_framework_scope(framework_name, &store.input)
                && !exclusions.store_ids.contains(&store.input.id)
        })
        .collect();

    let mut check_id_set: HashSet<String> = HashSet::new();
    for req in &framework.requirements {
        for cid in &req.check_ids {
            check_id_set.insert(cid.clone());
        }
    }
    let check_ids: Vec<String> = check_id_set.into_iter().collect();
    let in_scope_uuids: Vec<Uuid> = in_scope
        .iter()
        .filter_map(|store| Uuid::parse_str(&store.input.id).ok())
        .collect();

    let issues: Vec<EvidenceIssueInput> = if !in_scope_uuids.is_empty() && !check_ids.is_empty() {
        let rows = sqlx::query(
            r#"SELECT "_id", "title", "checkId", "severity", "status", "dataStoreId",
                      "firstDetectedAt", "resolvedAt", "acceptedReason", "acceptedUntil"
               FROM "DataSecurityIssue"
               WHERE "projectId" = $1
                 AND "dataStoreId" = ANY($2)
                 AND "checkId" = ANY($3)
                 AND "deletedAt" IS NULL
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(&in_scope_uuids)
        .bind(&check_ids)
        .bind(MAX_ISSUES)
        .fetch_all(pool)
        .await
        .map_err(db)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(db)?;
            let store_id: Uuid = row.try_get("dataStoreId").map_err(db)?;
            out.push(EvidenceIssueInput {
                id: id.to_string(),
                title: row
                    .try_get::<Option<String>, _>("title")
                    .map_err(db)?
                    .unwrap_or_default(),
                check_id: row
                    .try_get::<Option<String>, _>("checkId")
                    .map_err(db)?
                    .unwrap_or_default(),
                severity: row
                    .try_get::<Option<String>, _>("severity")
                    .map_err(db)?
                    .unwrap_or_default(),
                status: row
                    .try_get::<Option<String>, _>("status")
                    .map_err(db)?
                    .unwrap_or_default(),
                store_id: store_id.to_string(),
                first_detected_at: row.try_get("firstDetectedAt").map_err(db)?,
                resolved_at: row.try_get("resolvedAt").map_err(db)?,
                accepted_reason: row.try_get("acceptedReason").map_err(db)?,
                accepted_until: row.try_get("acceptedUntil").map_err(db)?,
            });
        }
        out
    } else {
        Vec::new()
    };

    let since = now - Duration::days(period_in_days);
    let requirements: Vec<EvidenceRequirement> = framework
        .requirements
        .iter()
        .map(|req| {
            let req_excluded = exclusions.requirement_store_ids.get(&req.requirement);
            let stores: Vec<(String, String)> = in_scope
                .iter()
                .filter(|store| !req_excluded.is_some_and(|set| set.contains(&store.input.id)))
                .map(|store| {
                    let name = store_names
                        .get(&store.input.id.to_lowercase())
                        .cloned()
                        .unwrap_or_default();
                    (store.input.id.clone(), name)
                })
                .collect();
            let checks: Vec<&'static DataSecurityCheck> =
                checks_for_requirement(framework_name, &req.requirement)
                    .into_iter()
                    .filter_map(check_of)
                    .collect();
            build_requirement_evidence(
                req,
                &checks,
                &stores,
                &readable,
                &issues,
                &framework.turned_off,
                since,
            )
        })
        .collect();

    let issue_history = build_evidence_issue_history(&issues, &store_names, &readable, since);
    let readable_store_ids: Vec<String> = in_scope
        .iter()
        .map(|store| store.input.id.to_lowercase())
        .filter(|id| readable.contains(id))
        .collect();
    let reads_every_store = service.reads_every_record(store_table, props)?
        || readable_store_ids.len() == in_scope.len();

    Ok(AuditEvidenceRead {
        framework,
        requirements,
        issue_history,
        readable_store_ids,
        reads_every_store,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_handles_empty_odd_and_even() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[5.0, 1.0, 3.0]), Some(3.0));
        assert_eq!(median(&[10.0, 2.0, 4.0, 6.0]), Some(5.0));
    }
}
