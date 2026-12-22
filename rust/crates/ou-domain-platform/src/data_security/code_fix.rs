//! Issue Code Fix reader (`DataSecurityIssueCodeFix.ts`) and Fix with AI button service
//! (`DataSecurityButtons.ts::fixIssueWithAi` / `readFixOnItsWay` at `9d77202ce4e`).

use super::ai::dossier::read_dossier_with_code_tasks;
use super::ai::engine::read_data_types;
use super::ai::fix_request::data_security_fix_request;
use super::checks::{
    is_telemetry_finding_check, telemetry_check_of_data_type, SECRETS_IN_TELEMETRY,
};
use super::code_task::{request_fix, DataSecurityFixCode};
use super::telemetry::leak_fix::{owner_of_issue, run_for_issue, TelemetryLeakFixDeps};
use super::telemetry::leak_types::telemetry_leak_signal;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Most secret sightings returned for a `secrets-in-telemetry` issue (`MAX_SECRET_SIGHTINGS`).
pub const MAX_SECRET_SIGHTINGS: usize = 10;

/// What Fix with AI answers while the issue's fix is on its way (`ISSUE_FIX_ON_ITS_WAY_MESSAGE`).
pub const ISSUE_FIX_ON_ITS_WAY_MESSAGE: &str = "OneUptime AI is already writing this fix, or its pull request waits for review. Follow it in Code.";

/// Code task states considered "on its way" (`FIX_ON_ITS_WAY_STATES`).
pub const FIX_ON_ITS_WAY_STATES: &[&str] = &["writing", "opened", "waiting"];

fn db_err(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

/// Finds the Code task ID for an issue: its own `codeFixTaskId`, else newest `AIRun` triggered
/// by it, else its group's `codeTaskId` (`DataSecurityIssueCodeFix.findTaskId`).
pub async fn find_issue_code_fix_task_id(
    pool: &PgPool,
    project_id: Uuid,
    issue_id: Uuid,
    code_fix_task_id: Option<Uuid>,
    group_id: Option<Uuid>,
) -> Result<Option<Uuid>, DbError> {
    if let Some(tid) = code_fix_task_id {
        return Ok(Some(tid));
    }
    let asked = sqlx::query(
        r#"SELECT "_id", "codeTaskId" FROM "AIRun"
           WHERE "projectId" = $1
             AND "runType" = 'CodeFix'
             AND "triggeredByDataSecurityIssueId" = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(issue_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    if let Some(row) = asked {
        let code_task_id: Option<Uuid> = row.try_get("codeTaskId").ok().flatten();
        let id: Uuid = row.try_get("_id").map_err(db_err)?;
        return Ok(Some(code_task_id.unwrap_or(id)));
    }
    if let Some(gid) = group_id {
        let task_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "codeTaskId" FROM "DataSecurityIssueGroup"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(gid)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
        .flatten();
        return Ok(task_id);
    }
    Ok(None)
}

/// Reads where a secret issue's store saw secrets, using the caller's own permissions
/// (`DataSecurityIssueCodeFix.readSecretSightings`).
pub async fn read_secret_sightings(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    props: &InteractionProps,
) -> Result<Vec<Value>, DbError> {
    let store_row = sqlx::query(
        r#"SELECT "name", "kind" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let store_name: String = store_row
        .as_ref()
        .and_then(|r| r.try_get::<Option<String>, _>("name").ok().flatten())
        .unwrap_or_default();
    let store_kind: Option<String> = store_row
        .as_ref()
        .and_then(|r| r.try_get::<Option<String>, _>("kind").ok().flatten());
    let signal = telemetry_leak_signal(store_kind.as_deref());

    let table = find_table("DataStoreFinding")
        .ok_or_else(|| DbError::Database("DataStoreFinding table missing".to_string()))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert("dataStoreId".to_string(), json!(data_store_id.to_string()));
    query.insert("isSuppressed".to_string(), Value::Bool(false));
    let select: Map<String, Value> = [
        "_id",
        "dataTypeId",
        "dataTypeName",
        "location",
        "firstSeenAt",
        "lastSeenAt",
    ]
    .iter()
    .map(|col| ((*col).to_string(), Value::Bool(true)))
    .collect();
    let mut sort = Map::new();
    sort.insert("lastSeenAt".to_string(), json!(-1));

    let found = match service
        .find_by(
            table,
            query,
            Some(&select),
            Some(&sort),
            0,
            100,
            props,
            false,
        )
        .await
    {
        Ok(res) => res,
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };

    let (namer, _) = read_data_types(pool, project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

    let mut sightings: Vec<Value> = Vec::new();
    for row in found.rows {
        let Some(data_type_id) = row
            .get("dataTypeId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(location) = row
            .get("location")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if telemetry_check_of_data_type(data_type_id) != SECRETS_IN_TELEMETRY {
            continue;
        }
        let data_type_name = namer.name_of(
            data_type_id,
            row.get("dataTypeName").and_then(Value::as_str),
        );
        let mut obj = Map::new();
        obj.insert("dataTypeName".to_string(), json!(data_type_name));
        obj.insert("location".to_string(), json!(location));
        obj.insert("storeName".to_string(), json!(store_name));
        if let Some(sig) = signal {
            obj.insert("signal".to_string(), json!(sig.as_str()));
        }
        if let Some(first) = format_seen_at(row.get("firstSeenAt")) {
            obj.insert("firstSeenAt".to_string(), json!(first));
        }
        if let Some(last) = format_seen_at(row.get("lastSeenAt")) {
            obj.insert("lastSeenAt".to_string(), json!(last));
        }
        sightings.push(Value::Object(obj));
        if sightings.len() >= MAX_SECRET_SIGHTINGS {
            break;
        }
    }
    Ok(sightings)
}

fn format_seen_at(val: Option<&Value>) -> Option<String> {
    let raw = val?;
    if let Some(s) = raw.as_str() {
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return Some(
                dt.with_timezone(&Utc)
                    .to_rfc3339_opts(SecondsFormat::Millis, true),
            );
        }
        return Some(s.to_string());
    }
    raw.get("value").and_then(Value::as_str).map(str::to_string)
}

/// Reads an issue's Code fix status and (for secret issues) secret sightings
/// (`DataSecurityIssueCodeFix.read`).
pub async fn read_issue_code_fix(
    service: &PgService,
    pool: &PgPool,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    issue_id: Uuid,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let table = find_table("DataSecurityIssue")
        .ok_or_else(|| DbError::Database("DataSecurityIssue table missing".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(issue_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let readable = service
        .find_by(table, query, Some(&select), None, 0, 1, props, false)
        .await?;
    if readable.rows.is_empty() {
        return Err(DbError::NotFound("Issue not found.".to_string()));
    }

    let issue = sqlx::query(
        r#"SELECT "_id", "checkId", "dataStoreId", "codeFixTaskId", "dataSecurityIssueGroupId"
           FROM "DataSecurityIssue"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(issue_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some(issue) = issue else {
        return Err(DbError::NotFound("Issue not found.".to_string()));
    };
    let check_id: String = issue
        .try_get::<Option<String>, _>("checkId")
        .ok()
        .flatten()
        .unwrap_or_default();
    let data_store_id: Option<Uuid> = issue.try_get("dataStoreId").ok().flatten();
    let code_fix_task_id: Option<Uuid> = issue.try_get("codeFixTaskId").ok().flatten();
    let group_id: Option<Uuid> = issue.try_get("dataSecurityIssueGroupId").ok().flatten();

    let task_id =
        find_issue_code_fix_task_id(pool, project_id, issue_id, code_fix_task_id, group_id).await?;
    let fix: Value = match (task_id, code_tasks) {
        (Some(tid), Some(ct)) => ct
            .read_data_security_code_fix_task(props, project_id, tid, None, None)
            .await
            .unwrap_or(Value::Null),
        _ => Value::Null,
    };

    let mut out = Map::new();
    out.insert("fix".to_string(), fix);
    if check_id == SECRETS_IN_TELEMETRY {
        if let Some(store_id) = data_store_id {
            let sightings =
                read_secret_sightings(service, pool, project_id, store_id, props).await?;
            out.insert("secretSightings".to_string(), Value::Array(sightings));
        }
    }
    Ok(Value::Object(out))
}

/// Returns the issue's Code fix if it is currently on its way (`DataSecurityButtons.readFixOnItsWay`).
pub async fn read_fix_on_its_way(
    service: &PgService,
    pool: &PgPool,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    issue_id: Uuid,
    props: &InteractionProps,
) -> Result<Option<Value>, DbError> {
    let res = read_issue_code_fix(service, pool, code_tasks, project_id, issue_id, props).await?;
    let Some(fix) = res.get("fix").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let state = fix.get("state").and_then(Value::as_str).unwrap_or_default();
    Ok(FIX_ON_ITS_WAY_STATES.contains(&state).then(|| fix.clone()))
}

/// Runs `Fix with AI` on any Data Security issue (`DataSecurityButtons.fixIssueWithAi`).
pub async fn fix_issue_with_ai(
    deps: &TelemetryLeakFixDeps<'_>,
    project_id: Uuid,
    issue_id: Uuid,
    props: &InteractionProps,
    code_repository_id: Option<&str>,
    expected_plan_fingerprint: Option<&str>,
) -> Result<Value, DbError> {
    let table = find_table("DataSecurityIssue")
        .ok_or_else(|| DbError::Database("DataSecurityIssue table missing".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(issue_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let readable = deps
        .service
        .find_by(table, query, Some(&select), None, 0, 1, props, false)
        .await?;
    if readable.rows.is_empty() {
        return Err(DbError::BadData(
            "Data security issue not found.".to_string(),
        ));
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
        return Err(DbError::BadData(
            "Data security issue not found.".to_string(),
        ));
    };
    let check_id: String = issue_row
        .try_get::<Option<String>, _>("checkId")
        .ok()
        .flatten()
        .unwrap_or_default();
    let data_store_id: Option<Uuid> = issue_row.try_get("dataStoreId").ok().flatten();

    if owner_of_issue(deps.pool, project_id, &check_id, data_store_id)
        .await?
        .is_some()
    {
        return run_for_issue(
            deps,
            project_id,
            issue_id,
            props,
            code_repository_id,
            expected_plan_fingerprint,
        )
        .await;
    }

    if read_fix_on_its_way(
        deps.service,
        deps.pool,
        deps.code_tasks,
        project_id,
        issue_id,
        props,
    )
    .await?
    .is_some()
    {
        return Ok(json!({ "message": ISSUE_FIX_ON_ITS_WAY_MESSAGE }));
    }

    let Some(code_tasks) = deps.code_tasks else {
        return Err(DbError::BadData(
            "Code is not available on this server.".to_string(),
        ));
    };

    let code = if is_telemetry_finding_check(&check_id) {
        DataSecurityFixCode::Service
    } else {
        DataSecurityFixCode::Infrastructure
    };
    let service = deps.service;
    let pool = deps.pool;
    let now = deps.now;
    let result = request_fix(
        service,
        pool,
        code_tasks,
        props,
        project_id,
        &[issue_id],
        code,
        code_repository_id,
        None,
        move || async move {
            let dossier = read_dossier_with_code_tasks(
                service,
                pool,
                Some(code_tasks),
                project_id,
                issue_id,
                now,
            )
            .await
            .map_err(DbError::BadData)?;
            let (namer, _) = read_data_types(pool, project_id)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            Ok(data_security_fix_request(
                &dossier.issue,
                &dossier.store,
                &dossier.places,
                &namer,
            ))
        },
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
    Ok(Value::Object(out))
}
