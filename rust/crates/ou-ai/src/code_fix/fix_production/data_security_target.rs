//! The Data Security issues a code task or linked pull request fixes (Node's
//! `DataSecurityFixTarget.ts`, #10368, #10831).
//!
//! A merged pull request of a code task is followed to production as a Data Security fix when its
//! task names the issues it is for:
//! - Fix with AI on an issue (`AIRun.triggeredByDataSecurityIssueId`)
//! - A group's one pull request (`FixInfrastructureCode` with `taskContext.infrastructureFix`)
//! - A service's telemetry leaks fixed in one pull request (`FixSensitiveDataInTelemetry` with
//!   `taskContext.telemetryLeakFix`)
//!
//! A person's own pull request linked to an issue (`DataSecurityIssuePullRequest`) is followed the
//! same way: its issue is its target, its check picked from the issue's store when it was linked,
//! and the person who linked it stands where an AI fix's asker does.

use std::collections::HashSet;

use ou_code_host::task_type::CodeFixTaskType;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::check::FixProductionCheck;
use super::verifier::FollowedFix;

/// The most issues one fix is followed for (`MAX_FIX_TARGET_ISSUES`).
pub const MAX_FIX_TARGET_ISSUES: usize = 500;

/// Data store kinds that hold telemetry (`TELEMETRY_DATA_STORE_KINDS`).
pub const TELEMETRY_DATA_STORE_KINDS: [&str; 6] = [
    "Logs",
    "Traces",
    "Exceptions",
    "AI Conversations",
    "Session Replays",
    "Metrics",
];

/// What a Data Security fix targets (`DataSecurityFixTargetRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataSecurityFixTargetRead {
    pub check: FixProductionCheck,
    pub issue_ids: Vec<Uuid>,
    /// The task's first turn: what Code opens. A person's linked pull request has none.
    pub task_id: Option<Uuid>,
    /// The person who asked for the fix — the pull request's author, to OneUptime.
    pub asked_by_user_id: Option<Uuid>,
}

/// Whether `kind` is a telemetry data store kind (`DataSecurityFixTarget.isTelemetryKind`).
pub fn is_telemetry_store_kind(kind: Option<&str>) -> bool {
    kind.is_some_and(|kind| TELEMETRY_DATA_STORE_KINDS.contains(&kind))
}

fn read_fix_text(value: Option<&Value>, max_len: usize) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let taken: Vec<u16> = text.encode_utf16().take(max_len).collect();
    String::from_utf16_lossy(&taken)
}

fn is_valid_uuid(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text.trim()).ok()
}

/// Extracts issue IDs from `taskContext.infrastructureFix` matching Node's
/// `getInfrastructureFixTaskContext`.
fn infrastructure_fix_issue_ids(value: Option<&Value>) -> Vec<Uuid> {
    let Some(raw) = value.and_then(Value::as_object) else {
        return Vec::new();
    };
    let group_id = read_fix_text(raw.get("groupId"), 100);
    let request = read_fix_text(raw.get("request"), 4000);
    if group_id.is_empty() || request.trim().is_empty() {
        return Vec::new();
    }
    let Some(stores) = raw.get("stores").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for item in stores.iter().take(500) {
        let Some(store) = item.as_object() else {
            continue;
        };
        let name = read_fix_text(store.get("name"), 300);
        let issue_id = read_fix_text(store.get("issueId"), 100);
        if name.is_empty() || issue_id.is_empty() {
            continue;
        }
        if let Some(id) = is_valid_uuid(&issue_id) {
            ids.push(id);
        }
    }
    ids
}

/// Extracts issue IDs from `taskContext.telemetryLeakFix` matching Node's
/// `getTelemetryLeakFixTaskContext` + `getTelemetryLeakFixIssueIds`.
fn telemetry_leak_fix_issue_ids(value: Option<&Value>) -> Vec<Uuid> {
    let Some(raw) = value.and_then(Value::as_object) else {
        return Vec::new();
    };
    let service_id = read_fix_text(raw.get("serviceId"), 100);
    let request = read_fix_text(raw.get("request"), 4000);
    if service_id.is_empty() || request.trim().is_empty() {
        return Vec::new();
    }
    let leaks = raw
        .get("leaks")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let has_valid_leak = leaks.iter().any(|item| {
        item.as_object().is_some_and(|obj| {
            !read_fix_text(obj.get("dataTypeName"), 300).is_empty()
                || !read_fix_text(obj.get("dataTypeId"), 100).is_empty()
                || !read_fix_text(obj.get("location"), 500).is_empty()
                || !read_fix_text(obj.get("issueId"), 100).is_empty()
        })
    });
    if !has_valid_leak {
        return Vec::new();
    }
    let issues = raw
        .get("issues")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut ids = Vec::new();
    for list in [leaks, issues] {
        for item in list {
            if let Some(id) = item
                .get("issueId")
                .and_then(Value::as_str)
                .and_then(is_valid_uuid)
            {
                ids.push(id);
            }
        }
    }
    ids
}

/// The Data Security issue IDs a task row names (`DataSecurityFixTarget.issueIdsOfTask`).
pub fn issue_ids_of_task(
    task_type: CodeFixTaskType,
    triggered_by_data_security_issue_id: Option<Uuid>,
    task_context: Option<&Value>,
) -> Vec<Uuid> {
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut ids: Vec<Uuid> = Vec::new();
    let mut push = |id: Uuid| {
        if ids.len() < MAX_FIX_TARGET_ISSUES && seen.insert(id) {
            ids.push(id);
        }
    };
    if let Some(id) = triggered_by_data_security_issue_id {
        push(id);
    }
    if task_type == CodeFixTaskType::FixInfrastructureCode {
        for id in
            infrastructure_fix_issue_ids(task_context.and_then(|c| c.get("infrastructureFix")))
        {
            push(id);
        }
    }
    if task_type == CodeFixTaskType::FixSensitiveDataInTelemetry {
        for id in telemetry_leak_fix_issue_ids(task_context.and_then(|c| c.get("telemetryLeakFix")))
        {
            push(id);
        }
    }
    ids
}

/// A telemetry store's issue is a leak in code; any other store's, its configuration
/// (`DataSecurityFixTarget.checkOfStore`).
pub async fn check_of_store(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Option<Uuid>,
) -> Result<FixProductionCheck, sqlx::Error> {
    let Some(data_store_id) = data_store_id else {
        return Ok(FixProductionCheck::StoreConfiguration);
    };
    let kind: Option<String> = sqlx::query_scalar(
        r#"SELECT "kind" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    .flatten();
    Ok(if is_telemetry_store_kind(kind.as_deref()) {
        FixProductionCheck::TelemetryLeak
    } else {
        FixProductionCheck::StoreConfiguration
    })
}

/// The Data Security issues a merged pull request's task is for, and the check that follows it
/// (`DataSecurityFixTarget.read`).
pub async fn read_data_security_fix_target(
    pool: &PgPool,
    ai_run_id: Uuid,
) -> Result<Option<DataSecurityFixTargetRead>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "codeFixTaskType", "codeTaskId", "userId",
                  "triggeredByDataSecurityIssueId", "taskContext"
           FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(ai_run_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let Some(project_id) = row.try_get::<Option<Uuid>, _>("projectId")? else {
        return Ok(None);
    };
    let run_id: Uuid = row.try_get("_id")?;
    let code_task_id: Option<Uuid> = row.try_get("codeTaskId")?;
    let task_row = match code_task_id.filter(|id| *id != run_id) {
        Some(first_turn_id) => {
            let Some(first) = sqlx::query(
                r#"SELECT "_id", "projectId", "codeFixTaskType", "codeTaskId", "userId",
                          "triggeredByDataSecurityIssueId", "taskContext"
                   FROM "AIRun"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(first_turn_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?
            else {
                return Ok(None);
            };
            first
        }
        None => row,
    };

    let task_id: Uuid = task_row.try_get("_id")?;
    let task_type_raw: Option<String> = task_row.try_get("codeFixTaskType")?;
    let task_type = CodeFixTaskType::from_database_value(task_type_raw.as_deref());
    let triggered_issue: Option<Uuid> = task_row.try_get("triggeredByDataSecurityIssueId")?;
    let task_context: Option<Value> = task_row.try_get("taskContext")?;
    let asked_by_user_id: Option<Uuid> = task_row.try_get("userId")?;

    let ids = issue_ids_of_task(task_type, triggered_issue, task_context.as_ref());
    if ids.is_empty() {
        return Ok(None);
    }

    let issues: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "_id", "dataStoreId" FROM "DataSecurityIssue"
           WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(&ids)
    .bind(project_id)
    .bind(MAX_FIX_TARGET_ISSUES as i64)
    .fetch_all(pool)
    .await?;
    if issues.is_empty() {
        return Ok(None);
    }

    let check = if task_type == CodeFixTaskType::FixInfrastructureCode {
        FixProductionCheck::StoreConfiguration
    } else {
        check_of_store(pool, project_id, issues[0].1).await?
    };

    Ok(Some(DataSecurityFixTargetRead {
        check,
        issue_ids: issues.into_iter().map(|(id, _)| id).collect(),
        task_id: Some(task_id),
        asked_by_user_id,
    }))
}

/// A person's linked pull request's issue, and the check it was linked with
/// (`DataSecurityFixTarget.readLink`).
pub async fn read_linked_data_security_fix_target(
    pool: &PgPool,
    project_id: Uuid,
    data_security_issue_id: Uuid,
    production_check: Option<FixProductionCheck>,
    created_by_user_id: Option<Uuid>,
) -> Result<Option<DataSecurityFixTargetRead>, sqlx::Error> {
    let issue: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "_id", "dataStoreId" FROM "DataSecurityIssue"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_security_issue_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some((issue_id, data_store_id)) = issue else {
        return Ok(None);
    };
    let check = match production_check {
        Some(check) => check,
        None => check_of_store(pool, project_id, data_store_id).await?,
    };
    Ok(Some(DataSecurityFixTargetRead {
        check,
        issue_ids: vec![issue_id],
        task_id: None,
        asked_by_user_id: created_by_user_id,
    }))
}

/// The issues a followed fix is for: OneUptime AI's from its task, or a person's linked pull
/// request's issue (`DataSecurityFixTarget.readOfFix`).
pub async fn read_data_security_target_of_fix(
    pool: &PgPool,
    fix: &FollowedFix,
) -> Result<Option<DataSecurityFixTargetRead>, sqlx::Error> {
    if let Some(issue_id) = fix.data_security_issue_id {
        let check = fix
            .production_check
            .as_deref()
            .and_then(FixProductionCheck::parse);
        return read_linked_data_security_fix_target(
            pool,
            fix.project_id,
            issue_id,
            check,
            fix.created_by_user_id,
        )
        .await;
    }
    match fix.ai_run_id {
        Some(ai_run_id) => read_data_security_fix_target(pool, ai_run_id).await,
        None => Ok(None),
    }
}

#[cfg(test)]
#[path = "data_security_target_tests.rs"]
mod extra_tests;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn collects_deduplicated_issue_ids_from_all_task_shapes() {
        let i1 = Uuid::new_v4();
        let i2 = Uuid::new_v4();
        let i3 = Uuid::new_v4();

        // Infrastructure fix task context.
        let infra_ctx = json!({
            "infrastructureFix": {
                "groupId": Uuid::new_v4().to_string(),
                "request": "Enable versioning on S3 buckets.",
                "stores": [
                    { "name": "bucket-a", "issueId": i1.to_string() },
                    { "name": "bucket-b", "issueId": i2.to_string() },
                    { "name": "bucket-dup", "issueId": i1.to_string() },
                    { "name": "bad", "issueId": "not-a-uuid" },
                ]
            }
        });
        assert_eq!(
            issue_ids_of_task(
                CodeFixTaskType::FixInfrastructureCode,
                None,
                Some(&infra_ctx),
            ),
            vec![i1, i2]
        );

        // Telemetry leak fix task context.
        let leak_ctx = json!({
            "telemetryLeakFix": {
                "serviceId": Uuid::new_v4().to_string(),
                "request": "Stop logging credit card numbers.",
                "leaks": [
                    { "dataTypeId": "credit-card-number", "location": "body", "issueId": i2.to_string() }
                ],
                "issues": [
                    { "issueId": i3.to_string() },
                    { "issueId": i2.to_string() }
                ]
            }
        });
        assert_eq!(
            issue_ids_of_task(
                CodeFixTaskType::FixSensitiveDataInTelemetry,
                Some(i1),
                Some(&leak_ctx),
            ),
            vec![i1, i2, i3]
        );
    }

    #[test]
    fn telemetry_store_kinds_match_node_list() {
        for kind in TELEMETRY_DATA_STORE_KINDS {
            assert!(is_telemetry_store_kind(Some(kind)));
        }
        assert!(!is_telemetry_store_kind(Some("AWS S3 Bucket")));
        assert!(!is_telemetry_store_kind(Some("PostgreSQL")));
        assert!(!is_telemetry_store_kind(None));
    }
}
