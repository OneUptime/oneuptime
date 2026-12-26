//! `KubernetesClusterAiAccessAPI` and `ResourceAiAccessAPI` handlers for `/logs` and `/insights`
//! matching Dashboard wire contracts (`KubernetesClusterAiLogs`, `ResourceAiLogs`, and
//! `AiActivityInsights`) (`#16545`, `#16548`).

use super::ai_access_status::iso_ms;
use super::ai_access_types::{parse_resource_ai_target, AiResourceKind};
use super::auth_person_request;
use super::rbac::{
    assert_caller_may_read_row, filter_visible_ids_if_permitted, holds_unblocked_admin_permission,
};
use crate::state::CoreDomainState;
use crate::{parse_uuid, DomainError};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::table_permission::{
    check_table_level_permissions, may_read_columns, ModelPermissions,
};
use ou_db_pg::{DatabaseRequestType, InteractionProps};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

const AI_LOGS_LIMIT: usize = 25;
const AI_LOGS_RATIONALE_MAX_CHARS: usize = 300;
const AI_INSIGHTS_WINDOW_DAYS: i64 = 30;
const AI_INSIGHTS_RECENT_DAYS: i64 = 7;
const AI_INSIGHTS_MAX_ROWS: i64 = 500;
const AI_INSIGHTS_MAX_PROBLEMS: usize = 10;
const AI_INSIGHTS_MAX_INSIGHTS: usize = 8;
const AI_INSIGHTS_MAX_FAILED_COMMANDS: usize = 50;
const AI_INSIGHTS_COMMAND_MAX_CHARS: usize = 200;

#[derive(Debug, Clone, Copy)]
enum ScopeTarget {
    K8sCluster(Uuid),
    Resource { kind: AiResourceKind, id: Uuid },
}

fn clip_chars(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    trimmed.chars().take(max).collect()
}

fn is_access_test_step_id(step_id: Option<&str>) -> bool {
    let Some(sid) = step_id else {
        return false;
    };
    sid.starts_with("ai-access-test-") || sid.starts_with("resource-ai-access-test-")
}

fn caller_can_read_table(table_name: &str, props: &InteractionProps) -> bool {
    let Some(table) = find_table(table_name) else {
        return false;
    };
    let perms = ModelPermissions::for_table(table);
    check_table_level_permissions(&perms, props, DatabaseRequestType::Read).is_ok()
}

fn caller_may_read_subjectless_tldr(props: &InteractionProps, project_id: &str) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    holds_unblocked_admin_permission(
        props,
        project_id,
        &["ProjectOwner", "ProjectAdmin", "ProjectMember", "ReadAIRun"],
    ) && caller_can_read_table("AIRun", props)
}

#[derive(Clone)]
struct ReadableSubjectInfo {
    kind: &'static str,
    id: Uuid,
    title: Option<String>,
    number: Option<i32>,
    number_with_prefix: Option<String>,
}

async fn load_readable_incidents(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    pid: Uuid,
    ids: &[Uuid],
    props: &InteractionProps,
) -> Result<HashMap<Uuid, ReadableSubjectInfo>, DomainError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let allowed =
        filter_visible_ids_if_permitted(state, "Incident", project_id, props, ids).await?;
    if allowed.is_empty() {
        return Ok(HashMap::new());
    }
    let allowed_vec: Vec<Uuid> = allowed.into_iter().collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "title", "incidentNumber", "incidentNumberWithPrefix"
           FROM "Incident"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(&allowed_vec)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut out = HashMap::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        out.insert(
            id,
            ReadableSubjectInfo {
                kind: "incident",
                id,
                title: row.try_get("title").ok().flatten(),
                number: row.try_get("incidentNumber").ok().flatten(),
                number_with_prefix: row.try_get("incidentNumberWithPrefix").ok().flatten(),
            },
        );
    }
    Ok(out)
}

async fn load_readable_alerts(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    pid: Uuid,
    ids: &[Uuid],
    props: &InteractionProps,
) -> Result<HashMap<Uuid, ReadableSubjectInfo>, DomainError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let allowed = filter_visible_ids_if_permitted(state, "Alert", project_id, props, ids).await?;
    if allowed.is_empty() {
        return Ok(HashMap::new());
    }
    let allowed_vec: Vec<Uuid> = allowed.into_iter().collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "title", "alertNumber", "alertNumberWithPrefix"
           FROM "Alert"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(&allowed_vec)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut out = HashMap::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        out.insert(
            id,
            ReadableSubjectInfo {
                kind: "alert",
                id,
                title: row.try_get("title").ok().flatten(),
                number: row.try_get("alertNumber").ok().flatten(),
                number_with_prefix: row.try_get("alertNumberWithPrefix").ok().flatten(),
            },
        );
    }
    Ok(out)
}

struct ScopeJobRow {
    id: Uuid,
    ai_run_id: Option<Uuid>,
    suggestion_id: Option<Uuid>,
    origin: Option<String>,
    status: String,
    step_id: Option<String>,
    exit_code: Option<i32>,
    error_message: Option<String>,
    payload: Option<Value>,
    script: Option<String>,
    created_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
}

/// The columns of a Runner job that say what it ran, which fewer people read than the job (not a
/// Viewer).
const COMMAND_TEXT_COLUMNS: [&str; 2] = ["payload", "script"];

impl ScopeJobRow {
    /// What the job ran, the way its runner shows it (`getJobCommand`).
    fn command(&self) -> Option<&str> {
        let instructions = self.payload.as_ref();
        let named = |key: &str| instructions.and_then(|payload| payload.get(key)?.as_str());
        [
            named("displayCommand"),
            named("command"),
            self.script.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find(|text| !text.trim().is_empty())
    }

    /// The job as one of the failed commands a page lists (`AiActivityFailedCommand`): what it
    /// ran only `with_text`, for whoever may read it.
    fn to_failed_command(&self, with_text: bool) -> Value {
        let mut row = Map::new();
        row.insert("id".to_string(), json!(self.id.to_string()));
        row.insert(
            "at".to_string(),
            json!(iso_ms(self.completed_at.unwrap_or(self.created_at))),
        );
        if let Some(command) = with_text.then(|| self.command()).flatten() {
            row.insert(
                "command".to_string(),
                json!(clip_chars(command, AI_INSIGHTS_COMMAND_MAX_CHARS)),
            );
        }
        if let Some(code) = self.exit_code {
            row.insert("exitCode".to_string(), json!(code));
        }
        if let Some(error) = self
            .error_message
            .as_deref()
            .filter(|text| !text.trim().is_empty())
        {
            row.insert(
                "errorMessage".to_string(),
                json!(clip_chars(error, AI_LOGS_RATIONALE_MAX_CHARS)),
            );
        }
        if let Some(origin) = &self.origin {
            row.insert("origin".to_string(), json!(origin));
        }
        Value::Object(row)
    }
}

async fn load_scope_jobs(
    pool: &PgPool,
    pid: Uuid,
    target: ScopeTarget,
    since: Option<DateTime<Utc>>,
    limit: i64,
) -> Result<Vec<ScopeJobRow>, DomainError> {
    let rows = match target {
        ScopeTarget::K8sCluster(cid) => {
            sqlx::query(
                r#"SELECT "_id", "aiRunId", "autoRemediationSuggestionId", "origin", "status",
                          "stepId", "exitCode", "errorMessage", "payload", "script",
                          "createdAt", "completedAt"
                   FROM "RunnerJob"
                   WHERE "projectId" = $1
                     AND "kubernetesClusterId" = $2
                     AND ($3::timestamptz IS NULL OR "createdAt" >= $3)
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT $4"#,
            )
            .bind(pid)
            .bind(cid)
            .bind(since)
            .bind(limit)
            .fetch_all(pool)
            .await
        }
        ScopeTarget::Resource { kind, id } => {
            let norm = kind.as_str().to_ascii_lowercase();
            sqlx::query(
                r#"SELECT "_id", "aiRunId", "autoRemediationSuggestionId", "origin", "status",
                          "stepId", "exitCode", "errorMessage", "payload", "script",
                          "createdAt", "completedAt"
                   FROM "RunnerJob"
                   WHERE "projectId" = $1
                     AND "resourceId" = $2
                     AND LOWER(REPLACE(REPLACE(COALESCE("resourceType", ''), '-', ''), '_', '')) = $3
                     AND ($4::timestamptz IS NULL OR "createdAt" >= $4)
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT $5"#,
            )
            .bind(pid)
            .bind(id)
            .bind(norm)
            .bind(since)
            .bind(limit)
            .fetch_all(pool)
            .await
        }
    }
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let created_at = row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten()
            .unwrap_or_else(Utc::now);
        out.push(ScopeJobRow {
            id,
            ai_run_id: row.try_get("aiRunId").ok().flatten(),
            suggestion_id: row.try_get("autoRemediationSuggestionId").ok().flatten(),
            origin: row.try_get("origin").ok().flatten(),
            status: row.try_get("status").unwrap_or_default(),
            step_id: row.try_get("stepId").ok().flatten(),
            exit_code: row.try_get("exitCode").ok().flatten(),
            error_message: row.try_get("errorMessage").ok().flatten(),
            payload: row.try_get("payload").ok().flatten(),
            script: row.try_get("script").ok().flatten(),
            created_at,
            completed_at: row.try_get("completedAt").ok().flatten(),
        });
    }
    Ok(out)
}

struct ScopeSuggestionRow {
    id: Uuid,
    status: Option<String>,
    execution_mode: Option<String>,
    suggestion_type: Option<String>,
    rationale_markdown: Option<String>,
    verification_status: Option<String>,
    approved_from: Option<String>,
    created_at: DateTime<Utc>,
    approved_at: Option<DateTime<Utc>>,
    first_approved_at: Option<DateTime<Utc>>,
    first_approved_by_user_id: Option<Uuid>,
    approved_by_name: Option<String>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
}

async fn load_scope_suggestions(
    pool: &PgPool,
    pid: Uuid,
    target: ScopeTarget,
    extra_ids: &[Uuid],
    since: Option<DateTime<Utc>>,
    limit: i64,
) -> Result<Vec<ScopeSuggestionRow>, DomainError> {
    let rows = match target {
        ScopeTarget::K8sCluster(cid) => {
            sqlx::query(
                r#"SELECT s."_id", s."status", s."executionMode", s."suggestionType",
                          s."rationaleMarkdown", s."verificationStatus", s."approvedFrom",
                          s."createdAt", s."approvedAt", s."firstApprovedAt",
                          s."firstApprovedByUserId", s."incidentId", s."alertId",
                          COALESCE(NULLIF(u."name", ''), u."email") AS "approvedByName"
                   FROM "AutoRemediationSuggestion" s
                   LEFT JOIN "User" u ON u."_id" = s."approvedByUserId" AND u."deletedAt" IS NULL
                   WHERE s."projectId" = $1
                     AND (s."kubernetesClusterId" = $2 OR s."_id" = ANY($3))
                     AND ($4::timestamptz IS NULL OR s."createdAt" >= $4)
                     AND s."deletedAt" IS NULL
                   ORDER BY s."createdAt" DESC
                   LIMIT $5"#,
            )
            .bind(pid)
            .bind(cid)
            .bind(extra_ids)
            .bind(since)
            .bind(limit)
            .fetch_all(pool)
            .await
        }
        ScopeTarget::Resource { kind, id } => {
            let norm = kind.as_str().to_ascii_lowercase();
            sqlx::query(
                r#"SELECT s."_id", s."status", s."executionMode", s."suggestionType",
                          s."rationaleMarkdown", s."verificationStatus", s."approvedFrom",
                          s."createdAt", s."approvedAt", s."firstApprovedAt",
                          s."firstApprovedByUserId", s."incidentId", s."alertId",
                          COALESCE(NULLIF(u."name", ''), u."email") AS "approvedByName"
                   FROM "AutoRemediationSuggestion" s
                   LEFT JOIN "User" u ON u."_id" = s."approvedByUserId" AND u."deletedAt" IS NULL
                   WHERE s."projectId" = $1
                     AND (
                         (s."resourceId" = $2
                          AND LOWER(REPLACE(REPLACE(COALESCE(s."resourceType", ''), '-', ''), '_', '')) = $3)
                         OR s."_id" = ANY($4)
                     )
                     AND ($5::timestamptz IS NULL OR s."createdAt" >= $5)
                     AND s."deletedAt" IS NULL
                   ORDER BY s."createdAt" DESC
                   LIMIT $6"#,
            )
            .bind(pid)
            .bind(id)
            .bind(norm)
            .bind(extra_ids)
            .bind(since)
            .bind(limit)
            .fetch_all(pool)
            .await
        }
    }
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let created_at = row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten()
            .unwrap_or_else(Utc::now);
        out.push(ScopeSuggestionRow {
            id,
            status: row.try_get("status").ok().flatten(),
            execution_mode: row.try_get("executionMode").ok().flatten(),
            suggestion_type: row.try_get("suggestionType").ok().flatten(),
            rationale_markdown: row.try_get("rationaleMarkdown").ok().flatten(),
            verification_status: row.try_get("verificationStatus").ok().flatten(),
            approved_from: row.try_get("approvedFrom").ok().flatten(),
            created_at,
            approved_at: row.try_get("approvedAt").ok().flatten(),
            first_approved_at: row.try_get("firstApprovedAt").ok().flatten(),
            first_approved_by_user_id: row.try_get("firstApprovedByUserId").ok().flatten(),
            approved_by_name: row.try_get("approvedByName").ok().flatten(),
            incident_id: row.try_get("incidentId").ok().flatten(),
            alert_id: row.try_get("alertId").ok().flatten(),
        });
    }
    Ok(out)
}

struct ScopeRunRow {
    id: Uuid,
    status: Option<String>,
    analysis_tldr: Option<String>,
    human_verdict: Option<String>,
    auto_grade: Option<String>,
    created_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
}

fn linked_incident_ids_sql(target: ScopeTarget) -> Option<&'static str> {
    match target {
        ScopeTarget::K8sCluster(_) => Some(
            r#"SELECT j."incidentId" FROM "IncidentKubernetesCluster" j
               INNER JOIN "Incident" i ON i."_id" = j."incidentId"
               WHERE j."kubernetesClusterId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
               ORDER BY i."createdAt" DESC LIMIT 200"#,
        ),
        ScopeTarget::Resource { kind, .. } => match kind {
            AiResourceKind::DockerHost => Some(
                r#"SELECT j."incidentId" FROM "IncidentDockerHost" j
                   INNER JOIN "Incident" i ON i."_id" = j."incidentId"
                   WHERE j."dockerHostId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                   ORDER BY i."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::PodmanHost => Some(
                r#"SELECT j."incidentId" FROM "IncidentPodmanHost" j
                   INNER JOIN "Incident" i ON i."_id" = j."incidentId"
                   WHERE j."podmanHostId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                   ORDER BY i."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::DockerSwarmCluster => Some(
                r#"SELECT j."incidentId" FROM "IncidentDockerSwarmCluster" j
                   INNER JOIN "Incident" i ON i."_id" = j."incidentId"
                   WHERE j."dockerSwarmClusterId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                   ORDER BY i."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::ProxmoxCluster => Some(
                r#"SELECT j."incidentId" FROM "IncidentProxmoxCluster" j
                   INNER JOIN "Incident" i ON i."_id" = j."incidentId"
                   WHERE j."proxmoxClusterId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                   ORDER BY i."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::VMwareVCenter => Some(
                r#"SELECT j."incidentId" FROM "IncidentVMwareVCenter" j
                   INNER JOIN "Incident" i ON i."_id" = j."incidentId"
                   WHERE j."vmwareVCenterId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                   ORDER BY i."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::CephCluster => Some(
                r#"SELECT j."incidentId" FROM "IncidentCephCluster" j
                   INNER JOIN "Incident" i ON i."_id" = j."incidentId"
                   WHERE j."cephClusterId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                   ORDER BY i."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::DatabaseServer => Some(
                r#"SELECT j."incidentId" FROM "IncidentDatabaseServer" j
                   INNER JOIN "Incident" i ON i."_id" = j."incidentId"
                   WHERE j."databaseServerId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                   ORDER BY i."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::Host => Some(
                r#"SELECT j."incidentId" FROM "IncidentHost" j
                   INNER JOIN "Incident" i ON i."_id" = j."incidentId"
                   WHERE j."hostId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                   ORDER BY i."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::OpenStackCloud => Some(
                r#"SELECT j."incidentId" FROM "IncidentOpenStackCloud" j
                   INNER JOIN "Incident" i ON i."_id" = j."incidentId"
                   WHERE j."openStackCloudId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                   ORDER BY i."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::XcpNgPool => Some(
                r#"SELECT j."incidentId" FROM "IncidentXcpNgPool" j
                   INNER JOIN "Incident" i ON i."_id" = j."incidentId"
                   WHERE j."xcpNgPoolId" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
                   ORDER BY i."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::AwsAccount
            | AiResourceKind::AzureSubscription
            | AiResourceKind::GoogleCloudProject => None,
        },
    }
}

fn linked_alert_ids_sql(target: ScopeTarget) -> Option<&'static str> {
    match target {
        ScopeTarget::K8sCluster(_) => Some(
            r#"SELECT j."alertId" FROM "AlertKubernetesCluster" j
               INNER JOIN "Alert" a ON a."_id" = j."alertId"
               WHERE j."kubernetesClusterId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
               ORDER BY a."createdAt" DESC LIMIT 200"#,
        ),
        ScopeTarget::Resource { kind, .. } => match kind {
            AiResourceKind::DockerHost => Some(
                r#"SELECT j."alertId" FROM "AlertDockerHost" j
                   INNER JOIN "Alert" a ON a."_id" = j."alertId"
                   WHERE j."dockerHostId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                   ORDER BY a."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::PodmanHost => Some(
                r#"SELECT j."alertId" FROM "AlertPodmanHost" j
                   INNER JOIN "Alert" a ON a."_id" = j."alertId"
                   WHERE j."podmanHostId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                   ORDER BY a."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::DockerSwarmCluster => Some(
                r#"SELECT j."alertId" FROM "AlertDockerSwarmCluster" j
                   INNER JOIN "Alert" a ON a."_id" = j."alertId"
                   WHERE j."dockerSwarmClusterId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                   ORDER BY a."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::ProxmoxCluster => Some(
                r#"SELECT j."alertId" FROM "AlertProxmoxCluster" j
                   INNER JOIN "Alert" a ON a."_id" = j."alertId"
                   WHERE j."proxmoxClusterId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                   ORDER BY a."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::VMwareVCenter => Some(
                r#"SELECT j."alertId" FROM "AlertVMwareVCenter" j
                   INNER JOIN "Alert" a ON a."_id" = j."alertId"
                   WHERE j."vmwareVCenterId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                   ORDER BY a."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::CephCluster => Some(
                r#"SELECT j."alertId" FROM "AlertCephCluster" j
                   INNER JOIN "Alert" a ON a."_id" = j."alertId"
                   WHERE j."cephClusterId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                   ORDER BY a."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::DatabaseServer => Some(
                r#"SELECT j."alertId" FROM "AlertDatabaseServer" j
                   INNER JOIN "Alert" a ON a."_id" = j."alertId"
                   WHERE j."databaseServerId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                   ORDER BY a."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::Host => Some(
                r#"SELECT j."alertId" FROM "AlertHost" j
                   INNER JOIN "Alert" a ON a."_id" = j."alertId"
                   WHERE j."hostId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                   ORDER BY a."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::OpenStackCloud => Some(
                r#"SELECT j."alertId" FROM "AlertOpenStackCloud" j
                   INNER JOIN "Alert" a ON a."_id" = j."alertId"
                   WHERE j."openStackCloudId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                   ORDER BY a."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::XcpNgPool => Some(
                r#"SELECT j."alertId" FROM "AlertXcpNgPool" j
                   INNER JOIN "Alert" a ON a."_id" = j."alertId"
                   WHERE j."xcpNgPoolId" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                   ORDER BY a."createdAt" DESC LIMIT 200"#,
            ),
            AiResourceKind::AwsAccount
            | AiResourceKind::AzureSubscription
            | AiResourceKind::GoogleCloudProject => None,
        },
    }
}

async fn load_linked_subject_ids(
    pool: &PgPool,
    pid: Uuid,
    target: ScopeTarget,
) -> Result<(Vec<Uuid>, Vec<Uuid>), DomainError> {
    let target_id = match target {
        ScopeTarget::K8sCluster(cid) => cid,
        ScopeTarget::Resource { id, .. } => id,
    };
    let inc_ids = if let Some(sql) = linked_incident_ids_sql(target) {
        sqlx::query_scalar::<_, Uuid>(sql)
            .bind(target_id)
            .bind(pid)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?
    } else {
        Vec::new()
    };
    let alert_ids = if let Some(sql) = linked_alert_ids_sql(target) {
        sqlx::query_scalar::<_, Uuid>(sql)
            .bind(target_id)
            .bind(pid)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?
    } else {
        Vec::new()
    };
    Ok((inc_ids, alert_ids))
}

async fn load_scope_investigation_runs(
    pool: &PgPool,
    pid: Uuid,
    run_ids: &[Uuid],
    linked_incidents: &[Uuid],
    linked_alerts: &[Uuid],
    since: Option<DateTime<Utc>>,
    limit: i64,
) -> Result<Vec<ScopeRunRow>, DomainError> {
    if run_ids.is_empty() && linked_incidents.is_empty() && linked_alerts.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "status", "analysisTldr", "humanVerdict", "autoGrade",
                  "createdAt", "completedAt", "triggeredByIncidentId", "triggeredByAlertId"
           FROM "AIRun"
           WHERE "projectId" = $1
             AND (
               "_id" = ANY($2)
               OR "triggeredByIncidentId" = ANY($3)
               OR "triggeredByAlertId" = ANY($4)
             )
             AND ("runType" IS NULL OR LOWER("runType") = 'investigation')
             AND ($5::timestamptz IS NULL OR "createdAt" >= $5)
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $6"#,
    )
    .bind(pid)
    .bind(run_ids)
    .bind(linked_incidents)
    .bind(linked_alerts)
    .bind(since)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let created_at = row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten()
            .unwrap_or_else(Utc::now);
        out.push(ScopeRunRow {
            id,
            status: row.try_get("status").ok().flatten(),
            analysis_tldr: row.try_get("analysisTldr").ok().flatten(),
            human_verdict: row.try_get("humanVerdict").ok().flatten(),
            auto_grade: row.try_get("autoGrade").ok().flatten(),
            created_at,
            completed_at: row.try_get("completedAt").ok().flatten(),
            incident_id: row.try_get("triggeredByIncidentId").ok().flatten(),
            alert_id: row.try_get("triggeredByAlertId").ok().flatten(),
        });
    }
    Ok(out)
}

async fn build_ai_logs_pg(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    pid: Uuid,
    target: ScopeTarget,
    props: &InteractionProps,
) -> Result<Value, DomainError> {
    let now = Utc::now();
    let window_start = now - Duration::days(AI_INSIGHTS_WINDOW_DAYS);
    let jobs = load_scope_jobs(pool, pid, target, None, AI_INSIGHTS_MAX_ROWS).await?;

    let mut inv_cmds: usize = 0;
    let mut rem_cmds: usize = 0;
    let mut window_cmd_ids: Vec<Uuid> = Vec::new();
    let mut run_id_set: HashSet<Uuid> = HashSet::new();
    let mut sug_id_set: HashSet<Uuid> = HashSet::new();

    for job in &jobs {
        if is_access_test_step_id(job.step_id.as_deref()) {
            continue;
        }
        if let Some(rid) = job.ai_run_id {
            run_id_set.insert(rid);
        }
        if let Some(sid) = job.suggestion_id {
            sug_id_set.insert(sid);
        }
        if job.created_at >= window_start {
            let origin = job.origin.as_deref().unwrap_or("");
            if origin.eq_ignore_ascii_case("AiRemediation") {
                rem_cmds += 1;
                window_cmd_ids.push(job.id);
            } else if origin.eq_ignore_ascii_case("AiInvestigation") {
                inv_cmds += 1;
                window_cmd_ids.push(job.id);
            }
        }
    }

    let run_ids: Vec<Uuid> = run_id_set.into_iter().collect();
    let (linked_inc_ids, linked_alert_ids) = load_linked_subject_ids(pool, pid, target).await?;
    let runs = load_scope_investigation_runs(
        pool,
        pid,
        &run_ids,
        &linked_inc_ids,
        &linked_alert_ids,
        None,
        100,
    )
    .await?;

    let inc_ids: Vec<Uuid> = runs.iter().filter_map(|r| r.incident_id).collect();
    let alert_ids: Vec<Uuid> = runs.iter().filter_map(|r| r.alert_id).collect();
    let readable_incidents =
        load_readable_incidents(state, pool, project_id, pid, &inc_ids, props).await?;
    let readable_alerts =
        load_readable_alerts(state, pool, project_id, pid, &alert_ids, props).await?;
    let can_read_subjectless_tldr = caller_may_read_subjectless_tldr(props, project_id);

    let mut investigations = Vec::new();
    for run in runs {
        if let Some(iid) = run.incident_id {
            if !readable_incidents.contains_key(&iid) {
                continue;
            }
        }
        if let Some(aid) = run.alert_id {
            if !readable_alerts.contains_key(&aid) {
                continue;
            }
        }
        let has_subject = run.incident_id.is_some() || run.alert_id.is_some();
        let may_read_tldr = has_subject || can_read_subjectless_tldr;

        let mut item = Map::new();
        item.insert("aiRunId".to_string(), json!(run.id.to_string()));
        if let Some(st) = run.status {
            item.insert("status".to_string(), json!(st));
        }
        if may_read_tldr {
            if let Some(tldr) = run.analysis_tldr.filter(|s| !s.trim().is_empty()) {
                item.insert("analysisTldr".to_string(), json!(tldr));
            }
        }
        item.insert("createdAt".to_string(), json!(iso_ms(run.created_at)));
        if let Some(done) = run.completed_at {
            item.insert("completedAt".to_string(), json!(iso_ms(done)));
        }
        if let Some(iid) = run.incident_id {
            if let Some(inc) = readable_incidents.get(&iid) {
                let mut inc_obj = Map::new();
                inc_obj.insert("id".to_string(), json!(iid.to_string()));
                if let Some(t) = &inc.title {
                    inc_obj.insert("title".to_string(), json!(t));
                }
                if let Some(n) = inc.number {
                    inc_obj.insert("number".to_string(), json!(n));
                }
                item.insert("incident".to_string(), Value::Object(inc_obj));
            }
        }
        if let Some(aid) = run.alert_id {
            if let Some(al) = readable_alerts.get(&aid) {
                let mut al_obj = Map::new();
                al_obj.insert("id".to_string(), json!(aid.to_string()));
                if let Some(t) = &al.title {
                    al_obj.insert("title".to_string(), json!(t));
                }
                item.insert("alert".to_string(), Value::Object(al_obj));
            }
        }
        investigations.push(Value::Object(item));
        if investigations.len() >= AI_LOGS_LIMIT {
            break;
        }
    }

    let sug_extra: Vec<Uuid> = sug_id_set.into_iter().collect();
    let suggestions = load_scope_suggestions(
        pool,
        pid,
        target,
        &sug_extra,
        None,
        i64::try_from(AI_LOGS_LIMIT).unwrap_or(25),
    )
    .await?;
    let all_sug_ids: Vec<Uuid> = suggestions.iter().map(|s| s.id).collect();
    let readable_sug_ids = filter_visible_ids_if_permitted(
        state,
        "AutoRemediationSuggestion",
        project_id,
        props,
        &all_sug_ids,
    )
    .await?;

    let is_resource = matches!(target, ScopeTarget::Resource { .. });
    let mut fixes = Vec::with_capacity(suggestions.len());
    for s in suggestions {
        let can_read_rationale = readable_sug_ids.contains(&s.id);
        let mut item = Map::new();
        item.insert("id".to_string(), json!(s.id.to_string()));
        if let Some(st) = &s.status {
            item.insert("status".to_string(), json!(st));
        }
        if let Some(mode) = &s.execution_mode {
            item.insert("executionMode".to_string(), json!(mode));
        }
        if let Some(kind) = &s.suggestion_type {
            item.insert("suggestionType".to_string(), json!(kind));
        }
        if can_read_rationale {
            if let Some(rat) = s
                .rationale_markdown
                .as_deref()
                .filter(|t| !t.trim().is_empty())
            {
                item.insert(
                    "rationale".to_string(),
                    json!(clip_chars(rat, AI_LOGS_RATIONALE_MAX_CHARS)),
                );
            }
        }
        item.insert("createdAt".to_string(), json!(iso_ms(s.created_at)));
        if let Some(ap) = s.approved_at {
            item.insert("approvedAt".to_string(), json!(iso_ms(ap)));
        }
        if is_resource {
            if let Some(name) = s.approved_by_name.filter(|n| !n.trim().is_empty()) {
                item.insert("approvedByName".to_string(), json!(name));
            }
        }
        if s.status.as_deref() == Some("Suggested") {
            if let Some(first) = s.first_approved_at {
                item.insert("firstApprovedAt".to_string(), json!(iso_ms(first)));
            }
        }
        if let Some(iid) = s.incident_id {
            item.insert("incidentId".to_string(), json!(iid.to_string()));
        }
        if let Some(aid) = s.alert_id {
            item.insert("alertId".to_string(), json!(aid.to_string()));
        }
        fixes.push(Value::Object(item));
    }

    let hidden_command_count = if caller_can_read_table("RunnerJob", props) {
        if window_cmd_ids.is_empty() {
            Some(0usize)
        } else {
            let visible = filter_visible_ids_if_permitted(
                state,
                "RunnerJob",
                project_id,
                props,
                &window_cmd_ids,
            )
            .await?
            .len();
            Some(window_cmd_ids.len().saturating_sub(visible))
        }
    } else {
        None
    };

    let mut resp = Map::new();
    match target {
        ScopeTarget::K8sCluster(cid) => {
            resp.insert("clusterId".to_string(), json!(cid.to_string()));
        }
        ScopeTarget::Resource { kind, id } => {
            resp.insert("resourceType".to_string(), json!(kind.as_str()));
            resp.insert("resourceId".to_string(), json!(id.to_string()));
        }
    }
    resp.insert("investigations".to_string(), Value::Array(investigations));
    resp.insert("fixes".to_string(), Value::Array(fixes));
    resp.insert(
        "commandCounts".to_string(),
        json!({
            "investigation": inv_cmds,
            "remediation": rem_cmds,
        }),
    );
    if let Some(hidden) = hidden_command_count {
        resp.insert("hiddenCommandCount".to_string(), json!(hidden));
    }
    Ok(Value::Object(resp))
}

fn empty_ai_insights(now: DateTime<Utc>) -> Value {
    let window_start = now - Duration::days(AI_INSIGHTS_WINDOW_DAYS);
    let trend = build_empty_trend(now);
    json!({
        "windowInDays": AI_INSIGHTS_WINDOW_DAYS,
        "windowStart": iso_ms(window_start),
        "generatedAt": iso_ms(now),
        "totals": {
            "occurrences": 0,
            "investigations": 0,
            "completedInvestigations": 0,
            "failedInvestigations": 0,
            "activeInvestigations": 0,
            "confirmedFindings": 0,
            "rejectedFindings": 0,
            "problems": 0,
            "recurringProblems": 0,
            "fixes": 0,
            "commands": 0,
            "failedCommands": 0,
            "timedOutCommands": 0,
        },
        "insights": [],
        "problems": [],
        "hotspots": [],
        "fixOutcomes": {
            "total": 0,
            "planning": 0,
            "awaitingApproval": 0,
            "appliedAutomatically": 0,
            "appliedAfterApproval": 0,
            "dismissed": 0,
            "noFixFound": 0,
            "verified": 0,
            "failed": 0,
            "verifying": 0,
            "approvedFrom": {
                "dashboard": 0,
                "slack": 0,
                "microsoftTeams": 0,
            },
        },
        "trend": trend,
        "preventiveInsights": [],
        "isPartial": false,
    })
}

fn build_empty_trend(now: DateTime<Utc>) -> Vec<Value> {
    let mut days = Vec::with_capacity(usize::try_from(AI_INSIGHTS_WINDOW_DAYS).unwrap_or(30));
    for offset in (0..AI_INSIGHTS_WINDOW_DAYS).rev() {
        let day = (now - Duration::days(offset))
            .format("%Y-%m-%d")
            .to_string();
        days.push(json!({
            "date": day,
            "investigations": 0,
            "failedInvestigations": 0,
            "fixes": 0,
        }));
    }
    days
}

fn subject_json(info: &ReadableSubjectInfo) -> Value {
    let mut obj = Map::new();
    obj.insert("kind".to_string(), json!(info.kind));
    obj.insert("id".to_string(), json!(info.id.to_string()));
    if let Some(t) = &info.title {
        obj.insert("title".to_string(), json!(t));
    }
    if let Some(n) = info.number {
        obj.insert("number".to_string(), json!(n));
    }
    if let Some(np) = &info.number_with_prefix {
        obj.insert("numberWithPrefix".to_string(), json!(np));
    }
    Value::Object(obj)
}

struct ProblemGroup {
    key: String,
    title: String,
    occurrences: usize,
    recent: usize,
    previous: usize,
    investigations: usize,
    subjects: HashSet<(String, Uuid)>,
    first_seen: Option<DateTime<Utc>>,
    last_seen: Option<DateTime<Utc>>,
    latest_subject: ReadableSubjectInfo,
    latest_finding: Option<(DateTime<Utc>, Value)>,
    verdicts: [usize; 5],
    fixes: [usize; 5],
}

#[derive(Default)]
struct RunInsightsSummary {
    occurrences: usize,
    completed: usize,
    failed: usize,
    active: usize,
    confirmed: usize,
    rejected: usize,
}

#[derive(Default)]
struct FixInsightsSummary {
    planning: usize,
    awaiting: usize,
    applied_auto: usize,
    applied_approved: usize,
    dismissed: usize,
    no_fix: usize,
    verified: usize,
    failed: usize,
    verifying: usize,
    approved_dashboard: usize,
    approved_slack: usize,
    approved_teams: usize,
    approved_first_by_reader: usize,
}

fn tally_insights_runs(
    visible_runs: &[&ScopeRunRow],
    readable_incidents: &HashMap<Uuid, ReadableSubjectInfo>,
    readable_alerts: &HashMap<Uuid, ReadableSubjectInfo>,
    recent_cutoff: DateTime<Utc>,
    previous_cutoff: DateTime<Utc>,
    trend_map: &mut BTreeMap<String, (usize, usize, usize)>,
    problems_map: &mut HashMap<String, ProblemGroup>,
) -> RunInsightsSummary {
    let mut out = RunInsightsSummary::default();
    let mut seen_occurrences: HashSet<(&'static str, Uuid)> = HashSet::new();

    for run in visible_runs {
        let st = run.status.as_deref().unwrap_or("Completed");
        let st_lower = st.to_ascii_lowercase();
        let is_active = matches!(
            st_lower.as_str(),
            "queued" | "pending" | "running" | "inprogress" | "waitingforapproval"
        );
        let is_failed = matches!(st_lower.as_str(), "error" | "failed" | "timedout");
        if is_active {
            out.active += 1;
        } else if is_failed {
            out.failed += 1;
        } else if st_lower == "completed" {
            out.completed += 1;
        }
        let day = run.created_at.format("%Y-%m-%d").to_string();
        if let Some(bucket) = trend_map.get_mut(&day) {
            bucket.0 += 1;
            if is_failed {
                bucket.1 += 1;
            }
        }
        let hv = run
            .human_verdict
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        let ag = run.auto_grade.as_deref().unwrap_or("").to_ascii_lowercase();
        if hv == "confirmed" || ag == "matched" {
            out.confirmed += 1;
        } else if hv == "wrong" || hv == "rejected" || ag == "mismatched" {
            out.rejected += 1;
        }
        let subject_opt = run
            .incident_id
            .and_then(|id| readable_incidents.get(&id))
            .or_else(|| run.alert_id.and_then(|id| readable_alerts.get(&id)));
        let Some(subj) = subject_opt else {
            continue;
        };
        let is_new_occ = seen_occurrences.insert((subj.kind, subj.id));
        let title = subj
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled issue")
            .to_string();
        let key = format!("{}:{}", subj.kind, title.to_ascii_lowercase());
        let entry = problems_map
            .entry(key.clone())
            .or_insert_with(|| ProblemGroup {
                key,
                title: title.clone(),
                occurrences: 0,
                recent: 0,
                previous: 0,
                investigations: 0,
                subjects: HashSet::new(),
                first_seen: None,
                last_seen: None,
                latest_subject: subj.clone(),
                latest_finding: None,
                verdicts: [0; 5],
                fixes: [0; 5],
            });
        entry.investigations += 1;
        entry.subjects.insert((subj.kind.to_string(), subj.id));
        if is_new_occ {
            entry.occurrences += 1;
            if run.created_at >= recent_cutoff {
                entry.recent += 1;
            } else if run.created_at >= previous_cutoff {
                entry.previous += 1;
            }
        }
        if entry.first_seen.is_none_or(|t| run.created_at < t) {
            entry.first_seen = Some(run.created_at);
        }
        if entry.last_seen.is_none_or(|t| run.created_at > t) {
            entry.last_seen = Some(run.created_at);
            entry.latest_subject = subj.clone();
        }
        if let Some(tldr) = run
            .analysis_tldr
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let at = run.completed_at.unwrap_or(run.created_at);
            if entry
                .latest_finding
                .as_ref()
                .is_none_or(|(prev, _)| at > *prev)
            {
                entry.latest_finding = Some((
                    at,
                    json!({
                        "aiRunId": run.id.to_string(),
                        "text": clip_chars(tldr, AI_LOGS_RATIONALE_MAX_CHARS),
                        "source": "tldr",
                        "at": iso_ms(at),
                    }),
                ));
            }
        }
        if hv == "confirmed" {
            entry.verdicts[0] += 1;
        } else if hv == "wrong" || hv == "rejected" {
            entry.verdicts[1] += 1;
        }
        match ag.as_str() {
            "matched" => entry.verdicts[2] += 1,
            "partlymatched" => entry.verdicts[3] += 1,
            "mismatched" => entry.verdicts[4] += 1,
            _ => {}
        }
    }
    out.occurrences = seen_occurrences.len();
    out
}

fn tally_insights_suggestions(
    suggestions: &[ScopeSuggestionRow],
    readable_incidents: &HashMap<Uuid, ReadableSubjectInfo>,
    readable_alerts: &HashMap<Uuid, ReadableSubjectInfo>,
    caller_uid: Option<Uuid>,
    trend_map: &mut BTreeMap<String, (usize, usize, usize)>,
    problems_map: &mut HashMap<String, ProblemGroup>,
) -> FixInsightsSummary {
    let mut out = FixInsightsSummary::default();
    for s in suggestions {
        let day = s.created_at.format("%Y-%m-%d").to_string();
        if let Some(bucket) = trend_map.get_mut(&day) {
            bucket.2 += 1;
        }
        let st = s
            .status
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match st.as_str() {
            "planning" => out.planning += 1,
            "suggested" => {
                out.awaiting += 1;
                if caller_uid.is_some() && s.first_approved_by_user_id == caller_uid {
                    out.approved_first_by_reader += 1;
                }
            }
            "autoexecuted" => out.applied_auto += 1,
            "approved" => {
                out.applied_approved += 1;
                match s
                    .approved_from
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "dashboard" => out.approved_dashboard += 1,
                    "slack" => out.approved_slack += 1,
                    "microsoftteams" => out.approved_teams += 1,
                    _ => {}
                }
            }
            "dismissed" => out.dismissed += 1,
            "noneapplicable" => out.no_fix += 1,
            _ => {}
        }
        let vs = s
            .verification_status
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match vs.as_str() {
            "verified" | "recovered" | "passed" => out.verified += 1,
            "failed" | "notrecovered" => out.failed += 1,
            "pending" | "verifying" => out.verifying += 1,
            _ => {}
        }
        let subj_opt = s
            .incident_id
            .and_then(|id| readable_incidents.get(&id))
            .or_else(|| s.alert_id.and_then(|id| readable_alerts.get(&id)));
        if let Some(subj) = subj_opt {
            let title = subj
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or("Untitled issue");
            let key = format!("{}:{}", subj.kind, title.to_ascii_lowercase());
            if let Some(prob) = problems_map.get_mut(&key) {
                prob.fixes[0] += 1;
                if matches!(st.as_str(), "autoexecuted" | "approved") {
                    prob.fixes[1] += 1;
                }
                if matches!(vs.as_str(), "verified" | "recovered" | "passed") {
                    prob.fixes[2] += 1;
                } else if matches!(vs.as_str(), "failed" | "notrecovered") {
                    prob.fixes[3] += 1;
                }
                if st == "suggested" {
                    prob.fixes[4] += 1;
                }
            }
        }
    }
    out
}

fn serialize_insights_and_problems(
    problems_map: HashMap<String, ProblemGroup>,
    fixes: &FixInsightsSummary,
) -> (usize, usize, Vec<Value>, Vec<Value>) {
    let mut sorted_problems: Vec<ProblemGroup> = problems_map.into_values().collect();
    sorted_problems.sort_by(|a, b| {
        b.occurrences
            .cmp(&a.occurrences)
            .then_with(|| b.last_seen.cmp(&a.last_seen))
            .then_with(|| a.title.cmp(&b.title))
    });
    let total_problems = sorted_problems.len();
    let recurring_problems = sorted_problems
        .iter()
        .filter(|p| p.occurrences >= 2)
        .count();

    let mut insights_out: Vec<Value> = Vec::new();
    for prob in sorted_problems
        .iter()
        .filter(|p| p.occurrences >= 3)
        .take(2)
    {
        let mut item = Map::new();
        item.insert("kind".to_string(), json!("RecurringProblem"));
        item.insert(
            "tone".to_string(),
            json!(if prob.recent > prob.previous {
                "Critical"
            } else {
                "Warning"
            }),
        );
        item.insert("count".to_string(), json!(prob.occurrences));
        item.insert("recentCount".to_string(), json!(prob.recent));
        item.insert("previousCount".to_string(), json!(prob.previous));
        item.insert("problemKey".to_string(), json!(prob.key));
        item.insert("title".to_string(), json!(prob.title));
        if let Some(fs) = prob.first_seen {
            item.insert("firstSeenAt".to_string(), json!(iso_ms(fs)));
        }
        if let Some(ls) = prob.last_seen {
            item.insert("lastSeenAt".to_string(), json!(iso_ms(ls)));
        }
        if let Some((_, finding)) = &prob.latest_finding {
            item.insert("finding".to_string(), finding.clone());
        }
        item.insert("subject".to_string(), subject_json(&prob.latest_subject));
        insights_out.push(Value::Object(item));
    }
    if fixes.awaiting > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
        let mut item = Map::new();
        item.insert("kind".to_string(), json!("FixesAwaitingApproval"));
        item.insert("tone".to_string(), json!("Warning"));
        item.insert("count".to_string(), json!(fixes.awaiting));
        if fixes.approved_first_by_reader > 0 {
            item.insert(
                "approvedFirstByReaderCount".to_string(),
                json!(fixes.approved_first_by_reader),
            );
        }
        insights_out.push(Value::Object(item));
    }
    if fixes.failed > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
        insights_out.push(json!({
            "kind": "FixesDidNotHelp",
            "tone": "Warning",
            "count": fixes.failed,
            "total": fixes.applied_auto + fixes.applied_approved,
        }));
    }
    if fixes.applied_auto > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
        insights_out.push(json!({
            "kind": "FixedAutomatically",
            "tone": "Positive",
            "count": fixes.applied_auto,
            "verifiedCount": fixes.verified,
        }));
    }

    let problems_out: Vec<Value> = sorted_problems
        .into_iter()
        .take(AI_INSIGHTS_MAX_PROBLEMS)
        .map(|p| {
            let mut obj = Map::new();
            obj.insert("key".to_string(), json!(p.key));
            obj.insert("title".to_string(), json!(p.title));
            obj.insert("occurrenceCount".to_string(), json!(p.occurrences));
            obj.insert("recentOccurrenceCount".to_string(), json!(p.recent));
            obj.insert("previousOccurrenceCount".to_string(), json!(p.previous));
            obj.insert("investigationCount".to_string(), json!(p.investigations));
            obj.insert("subjectCount".to_string(), json!(p.subjects.len()));
            obj.insert("isRecurring".to_string(), json!(p.occurrences >= 2));
            if let Some(fs) = p.first_seen {
                obj.insert("firstSeenAt".to_string(), json!(iso_ms(fs)));
            }
            if let Some(ls) = p.last_seen {
                obj.insert("lastSeenAt".to_string(), json!(iso_ms(ls)));
            }
            obj.insert("latestSubject".to_string(), subject_json(&p.latest_subject));
            obj.insert("objects".to_string(), json!([]));
            if let Some((_, finding)) = p.latest_finding {
                obj.insert("latestFinding".to_string(), finding);
            }
            obj.insert(
                "verdicts".to_string(),
                json!({
                    "confirmed": p.verdicts[0],
                    "rejected": p.verdicts[1],
                    "matched": p.verdicts[2],
                    "partlyMatched": p.verdicts[3],
                    "mismatched": p.verdicts[4],
                }),
            );
            obj.insert(
                "fixes".to_string(),
                json!({
                    "proposed": p.fixes[0],
                    "applied": p.fixes[1],
                    "verified": p.fixes[2],
                    "failed": p.fixes[3],
                    "awaitingApproval": p.fixes[4],
                }),
            );
            Value::Object(obj)
        })
        .collect();

    (
        total_problems,
        recurring_problems,
        insights_out,
        problems_out,
    )
}

async fn build_ai_insights_pg(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    pid: Uuid,
    target: ScopeTarget,
    props: &InteractionProps,
) -> Result<Value, DomainError> {
    let now = Utc::now();
    let window_start = now - Duration::days(AI_INSIGHTS_WINDOW_DAYS);
    let recent_cutoff = now - Duration::days(AI_INSIGHTS_RECENT_DAYS);
    let previous_cutoff = now - Duration::days(AI_INSIGHTS_RECENT_DAYS * 2);

    let jobs = load_scope_jobs(pool, pid, target, Some(window_start), AI_INSIGHTS_MAX_ROWS).await?;
    let non_test_jobs: Vec<&ScopeJobRow> = jobs
        .iter()
        .filter(|j| !is_access_test_step_id(j.step_id.as_deref()))
        .collect();

    let run_id_set: HashSet<Uuid> = non_test_jobs.iter().filter_map(|j| j.ai_run_id).collect();
    let sug_id_set: HashSet<Uuid> = non_test_jobs
        .iter()
        .filter_map(|j| j.suggestion_id)
        .collect();
    let run_ids: Vec<Uuid> = run_id_set.into_iter().collect();
    let sug_extra: Vec<Uuid> = sug_id_set.into_iter().collect();

    let (linked_inc_ids, linked_alert_ids) = load_linked_subject_ids(pool, pid, target).await?;
    let runs = load_scope_investigation_runs(
        pool,
        pid,
        &run_ids,
        &linked_inc_ids,
        &linked_alert_ids,
        Some(window_start),
        AI_INSIGHTS_MAX_ROWS,
    )
    .await?;
    let suggestions = load_scope_suggestions(
        pool,
        pid,
        target,
        &sug_extra,
        Some(window_start),
        AI_INSIGHTS_MAX_ROWS,
    )
    .await?;

    let mut all_inc_ids: Vec<Uuid> = runs.iter().filter_map(|r| r.incident_id).collect();
    all_inc_ids.extend(suggestions.iter().filter_map(|s| s.incident_id));
    all_inc_ids.sort();
    all_inc_ids.dedup();

    let mut all_alert_ids: Vec<Uuid> = runs.iter().filter_map(|r| r.alert_id).collect();
    all_alert_ids.extend(suggestions.iter().filter_map(|s| s.alert_id));
    all_alert_ids.sort();
    all_alert_ids.dedup();

    let readable_incidents =
        load_readable_incidents(state, pool, project_id, pid, &all_inc_ids, props).await?;
    let readable_alerts =
        load_readable_alerts(state, pool, project_id, pid, &all_alert_ids, props).await?;

    let visible_runs: Vec<&ScopeRunRow> = runs
        .iter()
        .filter(|r| {
            r.incident_id
                .is_none_or(|id| readable_incidents.contains_key(&id))
                && r.alert_id
                    .is_none_or(|id| readable_alerts.contains_key(&id))
        })
        .collect();

    let mut trend_map: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    for offset in (0..AI_INSIGHTS_WINDOW_DAYS).rev() {
        let day = (now - Duration::days(offset))
            .format("%Y-%m-%d")
            .to_string();
        trend_map.insert(day, (0, 0, 0));
    }

    let mut problems_map: HashMap<String, ProblemGroup> = HashMap::new();
    let run_summary = tally_insights_runs(
        &visible_runs,
        &readable_incidents,
        &readable_alerts,
        recent_cutoff,
        previous_cutoff,
        &mut trend_map,
        &mut problems_map,
    );

    let caller_uid = props
        .user_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());
    let fix_summary = tally_insights_suggestions(
        &suggestions,
        &readable_incidents,
        &readable_alerts,
        caller_uid,
        &mut trend_map,
        &mut problems_map,
    );

    let can_read_jobs = caller_can_read_table("RunnerJob", props);
    let can_read_text = find_table("RunnerJob")
        .is_some_and(|jobs| may_read_columns(jobs, &COMMAND_TEXT_COLUMNS, props));
    let failed_job_ids: Vec<Uuid> = non_test_jobs
        .iter()
        .filter(|j| {
            j.status.eq_ignore_ascii_case("Failed") || j.exit_code.is_some_and(|code| code != 0)
        })
        .map(|j| j.id)
        .collect();
    let readable_failed_jobs = if can_read_jobs && !failed_job_ids.is_empty() {
        filter_visible_ids_if_permitted(state, "RunnerJob", project_id, props, &failed_job_ids)
            .await?
    } else {
        HashSet::new()
    };

    let mut failed_commands = 0usize;
    let mut timed_out_commands = 0usize;
    let mut failed_command_list = Vec::new();
    for job in &non_test_jobs {
        if job.status.eq_ignore_ascii_case("TimedOut") {
            timed_out_commands += 1;
            continue;
        }
        let is_failed = job.status.eq_ignore_ascii_case("Failed")
            || job.exit_code.is_some_and(|code| code != 0);
        if !is_failed {
            continue;
        }
        let job_visible = readable_failed_jobs.contains(&job.id);
        if !job_visible {
            continue;
        }
        failed_commands += 1;
        if failed_command_list.len() < AI_INSIGHTS_MAX_FAILED_COMMANDS {
            failed_command_list.push(job.to_failed_command(can_read_text));
        }
    }

    let (total_problems, recurring_problems, insights_out, problems_out) =
        serialize_insights_and_problems(problems_map, &fix_summary);

    let trend_out: Vec<Value> = trend_map
        .into_iter()
        .map(|(date, (inv, fail, fix))| {
            json!({
                "date": date,
                "investigations": inv,
                "failedInvestigations": fail,
                "fixes": fix,
            })
        })
        .collect();

    let max_rows_usize = usize::try_from(AI_INSIGHTS_MAX_ROWS).unwrap_or(500);
    let is_partial = jobs.len() >= max_rows_usize
        || runs.len() >= max_rows_usize
        || suggestions.len() >= max_rows_usize;

    let mut out = Map::new();
    out.insert("windowInDays".to_string(), json!(AI_INSIGHTS_WINDOW_DAYS));
    out.insert("windowStart".to_string(), json!(iso_ms(window_start)));
    out.insert("generatedAt".to_string(), json!(iso_ms(now)));
    out.insert(
        "totals".to_string(),
        json!({
            "occurrences": run_summary.occurrences,
            "investigations": visible_runs.len(),
            "completedInvestigations": run_summary.completed,
            "failedInvestigations": run_summary.failed,
            "activeInvestigations": run_summary.active,
            "confirmedFindings": run_summary.confirmed,
            "rejectedFindings": run_summary.rejected,
            "problems": total_problems,
            "recurringProblems": recurring_problems,
            "fixes": suggestions.len(),
            "commands": non_test_jobs.len(),
            "failedCommands": failed_commands,
            "timedOutCommands": timed_out_commands,
        }),
    );
    out.insert("insights".to_string(), Value::Array(insights_out));
    out.insert("problems".to_string(), Value::Array(problems_out));
    out.insert("hotspots".to_string(), json!([]));
    out.insert(
        "fixOutcomes".to_string(),
        json!({
            "total": suggestions.len(),
            "planning": fix_summary.planning,
            "awaitingApproval": fix_summary.awaiting,
            "appliedAutomatically": fix_summary.applied_auto,
            "appliedAfterApproval": fix_summary.applied_approved,
            "dismissed": fix_summary.dismissed,
            "noFixFound": fix_summary.no_fix,
            "verified": fix_summary.verified,
            "failed": fix_summary.failed,
            "verifying": fix_summary.verifying,
            "approvedFrom": {
                "dashboard": fix_summary.approved_dashboard,
                "slack": fix_summary.approved_slack,
                "microsoftTeams": fix_summary.approved_teams,
            },
        }),
    );
    out.insert("trend".to_string(), Value::Array(trend_out));
    out.insert("preventiveInsights".to_string(), json!([]));
    if !failed_command_list.is_empty() {
        out.insert(
            "failedCommandList".to_string(),
            Value::Array(failed_command_list),
        );
    }
    out.insert("isPartial".to_string(), json!(is_partial));
    Ok(Value::Object(out))
}

/// `POST /kubernetes-cluster/ai-access/logs`
pub(super) async fn k8s_ai_access_logs(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "clusterId is required.",
    )?;
    assert_caller_may_read_row(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found (or you do not have access to it).",
    )
    .await?;

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(&cluster_id)
            .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
        return Ok(Json(
            build_ai_logs_pg(
                &state,
                pool,
                &project_id,
                pid,
                ScopeTarget::K8sCluster(cid),
                &props,
            )
            .await?,
        ));
    }

    Ok(Json(json!({
        "clusterId": cluster_id,
        "investigations": [],
        "fixes": [],
        "commandCounts": { "investigation": 0, "remediation": 0 },
    })))
}

/// `POST /kubernetes-cluster/ai-access/insights`
pub(super) async fn k8s_ai_access_insights(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "clusterId is required.",
    )?;
    assert_caller_may_read_row(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found (or you do not have access to it).",
    )
    .await?;

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(&cluster_id)
            .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
        return Ok(Json(
            build_ai_insights_pg(
                &state,
                pool,
                &project_id,
                pid,
                ScopeTarget::K8sCluster(cid),
                &props,
            )
            .await?,
        ));
    }

    Ok(Json(empty_ai_insights(Utc::now())))
}

/// `POST /resource-ai-access/logs`
pub(super) async fn resource_ai_logs(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    let (kind, resource_id) = parse_resource_ai_target(&payload)?;
    assert_caller_may_read_row(
        &state,
        kind.table_name(),
        &resource_id,
        &project_id,
        &props,
        &format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ),
    )
    .await?;

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let rid = Uuid::parse_str(&resource_id)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        return Ok(Json(
            build_ai_logs_pg(
                &state,
                pool,
                &project_id,
                pid,
                ScopeTarget::Resource { kind, id: rid },
                &props,
            )
            .await?,
        ));
    }

    Ok(Json(json!({
        "resourceType": kind.as_str(),
        "resourceId": resource_id,
        "investigations": [],
        "fixes": [],
        "commandCounts": { "investigation": 0, "remediation": 0 },
    })))
}

/// `POST /resource-ai-access/insights`
pub(super) async fn resource_ai_insights(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    let (kind, resource_id) = parse_resource_ai_target(&payload)?;
    assert_caller_may_read_row(
        &state,
        kind.table_name(),
        &resource_id,
        &project_id,
        &props,
        &format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ),
    )
    .await?;

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let rid = Uuid::parse_str(&resource_id)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        return Ok(Json(
            build_ai_insights_pg(
                &state,
                pool,
                &project_id,
                pid,
                ScopeTarget::Resource { kind, id: rid },
                &props,
            )
            .await?,
        ));
    }

    Ok(Json(empty_ai_insights(Utc::now())))
}
