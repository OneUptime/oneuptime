//! `KubernetesClusterAiAccessAPI` and `ResourceAiAccessAPI` handlers for `/logs` and `/insights`
//! matching Dashboard wire contracts (`KubernetesClusterAiLogs`, `ResourceAiLogs`, and
//! `AiActivityInsights`) (`#16545`, `#16548`).

use super::ai_access_status::iso_ms;
use super::ai_access_types::{parse_resource_ai_target, AiResourceKind};
use super::auth_person_request;
use super::rbac::{
    assert_caller_may_read_row, enriched_props, filter_visible_ids_if_permitted,
    holds_unblocked_admin_permission, pg_service_for,
};
use crate::state::CoreDomainState;
use crate::{parse_uuid, DomainError};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_ai::activity_insights::{
    build, is_connection_test, ActivityInsights, Input, ListedInvestigation, PageReader, Resource,
};
use ou_db_pg::metadata::find_table;
use ou_db_pg::table_permission::{check_model_permissions, ModelPermissions};
use ou_db_pg::{DatabaseRequestType, InteractionProps};
use ou_workers::monitor_resources::ResourceKind;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

const AI_LOGS_LIMIT: usize = 25;
const AI_LOGS_RATIONALE_MAX_CHARS: usize = 300;
const AI_LOGS_COMMAND_WINDOW_DAYS: i64 = 30;
const AI_LOGS_MAX_COMMANDS: i64 = 500;

/// The labels that carry a database's name.
const DATABASE_NAME_KEYS: [&str; 2] = [
    "resource.oneuptime.database.server.name",
    "oneuptime.database.server.name",
];

/// The labels that carry a cloud account's own id.
const CLOUD_ACCOUNT_KEYS: [&str; 2] = ["cloud.account.id", "resource.cloud.account.id"];

#[derive(Debug, Clone, Copy)]
enum ScopeTarget {
    K8sCluster(Uuid),
    Resource { kind: AiResourceKind, id: Uuid },
}

impl ScopeTarget {
    const fn id(self) -> Uuid {
        match self {
            Self::K8sCluster(id) | Self::Resource { id, .. } => id,
        }
    }

    /// What names it in the records of OneUptime AI, and in those of incidents and alerts.
    fn resource(self) -> Resource {
        let (column, table, kind) = match self {
            Self::K8sCluster(_) => (
                "kubernetesClusterId",
                "KubernetesCluster",
                Some(ResourceKind::KubernetesCluster),
            ),
            Self::Resource { kind, .. } => ("resourceId", kind.table_name(), linked_as(kind)),
        };
        let label_keys = match kind {
            Some(ResourceKind::DatabaseServer) => {
                [ResourceKind::DatabaseServer.id_keys(), &DATABASE_NAME_KEYS].concat()
            }
            Some(kind) => [kind.id_keys(), kind.name_keys()].concat(),
            None => CLOUD_ACCOUNT_KEYS.to_vec(),
        };
        Resource {
            id: self.id(),
            table,
            column,
            relation: kind.map(ResourceKind::relation),
            label_keys,
        }
    }
}

/// The kind as incidents and alerts are linked to it. A cloud account is linked to none.
const fn linked_as(kind: AiResourceKind) -> Option<ResourceKind> {
    Some(match kind {
        AiResourceKind::DockerHost => ResourceKind::DockerHost,
        AiResourceKind::PodmanHost => ResourceKind::PodmanHost,
        AiResourceKind::DockerSwarmCluster => ResourceKind::DockerSwarmCluster,
        AiResourceKind::ProxmoxCluster => ResourceKind::ProxmoxCluster,
        AiResourceKind::VMwareVCenter => ResourceKind::VMwareVCenter,
        AiResourceKind::CephCluster => ResourceKind::CephCluster,
        AiResourceKind::DatabaseServer => ResourceKind::DatabaseServer,
        AiResourceKind::Host => ResourceKind::Host,
        AiResourceKind::OpenStackCloud => ResourceKind::OpenStackCloud,
        AiResourceKind::XcpNgPool => ResourceKind::XcpNgPool,
        AiResourceKind::AwsAccount
        | AiResourceKind::AzureSubscription
        | AiResourceKind::GoogleCloudProject => return None,
    })
}

fn clip_chars(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    trimmed.chars().take(max).collect()
}

fn caller_can_read_table(table_name: &str, props: &InteractionProps) -> bool {
    let Some(table) = find_table(table_name) else {
        return false;
    };
    let perms = ModelPermissions::for_table(table);
    check_model_permissions(&perms, props, DatabaseRequestType::Read).is_ok()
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

struct ScopeJobRow {
    id: Uuid,
    ai_run_id: Option<Uuid>,
    suggestion_id: Option<Uuid>,
    origin: Option<String>,
    step_id: Option<String>,
    created_at: DateTime<Utc>,
}

async fn load_scope_jobs(
    pool: &PgPool,
    pid: Uuid,
    target: ScopeTarget,
) -> Result<Vec<ScopeJobRow>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "aiRunId", "autoRemediationSuggestionId", "origin", "stepId", "createdAt"
           FROM "RunnerJob"
           WHERE "projectId" = $1
             AND ("kubernetesClusterId" = $2 OR "resourceId" = $2)
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(pid)
    .bind(target.id())
    .bind(AI_LOGS_MAX_COMMANDS)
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
        out.push(ScopeJobRow {
            id,
            ai_run_id: row.try_get("aiRunId").ok().flatten(),
            suggestion_id: row.try_get("autoRemediationSuggestionId").ok().flatten(),
            origin: row.try_get("origin").ok().flatten(),
            step_id: row.try_get("stepId").ok().flatten(),
            created_at,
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
    created_at: DateTime<Utc>,
    approved_at: Option<DateTime<Utc>>,
    first_approved_at: Option<DateTime<Utc>>,
    approved_by_name: Option<String>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
}

async fn load_scope_suggestions(
    pool: &PgPool,
    pid: Uuid,
    target: ScopeTarget,
    extra_ids: &[Uuid],
    limit: i64,
) -> Result<Vec<ScopeSuggestionRow>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT s."_id", s."status", s."executionMode", s."suggestionType",
                  s."rationaleMarkdown", s."createdAt", s."approvedAt", s."firstApprovedAt",
                  s."incidentId", s."alertId",
                  COALESCE(NULLIF(u."name", ''), u."email") AS "approvedByName"
           FROM "AutoRemediationSuggestion" s
           LEFT JOIN "User" u ON u."_id" = s."approvedByUserId" AND u."deletedAt" IS NULL
           WHERE s."projectId" = $1
             AND (s."kubernetesClusterId" = $2 OR s."resourceId" = $2 OR s."_id" = ANY($3))
             AND s."deletedAt" IS NULL
           ORDER BY s."createdAt" DESC
           LIMIT $4"#,
    )
    .bind(pid)
    .bind(target.id())
    .bind(extra_ids)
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
        out.push(ScopeSuggestionRow {
            id,
            status: row.try_get("status").ok().flatten(),
            execution_mode: row.try_get("executionMode").ok().flatten(),
            suggestion_type: row.try_get("suggestionType").ok().flatten(),
            rationale_markdown: row.try_get("rationaleMarkdown").ok().flatten(),
            created_at,
            approved_at: row.try_get("approvedAt").ok().flatten(),
            first_approved_at: row.try_get("firstApprovedAt").ok().flatten(),
            approved_by_name: row.try_get("approvedByName").ok().flatten(),
            incident_id: row.try_get("incidentId").ok().flatten(),
            alert_id: row.try_get("alertId").ok().flatten(),
        });
    }
    Ok(out)
}

/// An investigation as AI Logs answer it. What one found that is about no incident and no alert is
/// told only `with_subjectless_tldr`.
fn logged_investigation(found: ListedInvestigation, with_subjectless_tldr: bool) -> Value {
    let ListedInvestigation {
        run,
        incident,
        alert,
    } = found;
    let mut item = Map::new();
    item.insert("aiRunId".to_string(), json!(run.ai_run_id));
    if let Some(status) = run.status {
        item.insert("status".to_string(), json!(status));
    }
    if run.subject_id.is_some() || with_subjectless_tldr {
        if let Some(tldr) = run.tldr {
            item.insert("analysisTldr".to_string(), json!(tldr));
        }
        if let Some(summary) = run.report_summary {
            item.insert("reportSummary".to_string(), json!(summary));
        }
    }
    item.insert("createdAt".to_string(), json!(iso_ms(run.created_at)));
    if let Some(done) = run.completed_at {
        item.insert("completedAt".to_string(), json!(iso_ms(done)));
    }
    if let Some(incident) = incident {
        let mut about = Map::new();
        about.insert("id".to_string(), json!(incident.id));
        if let Some(title) = incident.title {
            about.insert("title".to_string(), json!(title));
        }
        if let Some(number) = incident.number {
            about.insert("number".to_string(), json!(number));
        }
        item.insert("incident".to_string(), Value::Object(about));
    }
    if let Some(alert) = alert {
        let mut about = Map::new();
        about.insert("id".to_string(), json!(alert.id));
        if let Some(title) = alert.title {
            about.insert("title".to_string(), json!(title));
        }
        item.insert("alert".to_string(), Value::Object(about));
    }
    Value::Object(item)
}

/// Reads what OneUptime AI did as the caller may see it.
async fn page_reader(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    pid: Uuid,
    props: &InteractionProps,
) -> Result<PageReader, DomainError> {
    Ok(PageReader {
        service: pg_service_for(state, pool),
        pool: pool.clone(),
        project_id: pid,
        props: enriched_props(pool, props, project_id).await?,
    })
}

/// The insights of a cluster or a resource, of the last 30 days.
async fn ai_insights(
    state: &CoreDomainState,
    project_id: &str,
    target: ScopeTarget,
    props: &InteractionProps,
) -> Result<Json<ActivityInsights>, DomainError> {
    let now = Utc::now();
    let Some(pool) = state.store.pg_pool() else {
        return Ok(Json(build(&Input::nothing(now))));
    };
    let pid = Uuid::parse_str(project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let reader = page_reader(state, pool, project_id, pid, props).await?;
    let insights = reader.resource_insights(&target.resource(), now).await?;
    Ok(Json(insights))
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
    let window_start = now - Duration::days(AI_LOGS_COMMAND_WINDOW_DAYS);
    let jobs = load_scope_jobs(pool, pid, target).await?;

    let mut inv_cmds: usize = 0;
    let mut rem_cmds: usize = 0;
    let mut window_cmd_ids: Vec<Uuid> = Vec::new();
    let mut run_id_set: HashSet<Uuid> = HashSet::new();
    let mut sug_id_set: HashSet<Uuid> = HashSet::new();

    for job in &jobs {
        if is_connection_test(job.step_id.as_deref()) {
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
    let reader = page_reader(state, pool, project_id, pid, props).await?;
    let listed = reader
        .resource_investigations(&target.resource(), &run_ids, AI_LOGS_LIMIT)
        .await?;
    let can_read_subjectless_tldr = caller_may_read_subjectless_tldr(props, project_id);
    let investigations: Vec<Value> = listed
        .into_iter()
        .map(|found| logged_investigation(found, can_read_subjectless_tldr))
        .collect();

    let sug_extra: Vec<Uuid> = sug_id_set.into_iter().collect();
    let suggestions = load_scope_suggestions(
        pool,
        pid,
        target,
        &sug_extra,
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
) -> Result<Json<ActivityInsights>, DomainError> {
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

    let cid = Uuid::parse_str(&cluster_id)
        .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
    ai_insights(&state, &project_id, ScopeTarget::K8sCluster(cid), &props).await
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
) -> Result<Json<ActivityInsights>, DomainError> {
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

    let id = Uuid::parse_str(&resource_id)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
    let target = ScopeTarget::Resource { kind, id };
    ai_insights(&state, &project_id, target, &props).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{UserPermission, UserTenantAccessPermission};

    /// How many Runner jobs somebody is not shown is told to whoever may read Runner jobs, as the
    /// list of them is: not to somebody whose team blocks them, whatever else they are allowed.
    #[test]
    fn a_block_on_a_table_holds_over_a_grant_of_it() {
        let project = Uuid::new_v4().to_string();
        let member = UserPermission::allow("ProjectMember");
        let block = UserPermission::block("ReadRunbookExecution");
        for (permissions, may_read) in [(vec![member.clone()], true), (vec![member, block], false)]
        {
            let held = UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            };
            let props = InteractionProps {
                user_id: Some(Uuid::new_v4().to_string()),
                tenant_id: Some(project.clone()),
                user_tenant_access_permission: [(project.clone(), held)].into(),
                ..InteractionProps::default()
            };
            assert_eq!(caller_can_read_table("RunnerJob", &props), may_read);
        }
    }

    #[test]
    fn linked_as_maps_every_ai_resource_kind() {
        assert_eq!(
            linked_as(AiResourceKind::DockerHost),
            Some(ResourceKind::DockerHost)
        );
        assert_eq!(
            linked_as(AiResourceKind::PodmanHost),
            Some(ResourceKind::PodmanHost)
        );
        assert_eq!(
            linked_as(AiResourceKind::DockerSwarmCluster),
            Some(ResourceKind::DockerSwarmCluster)
        );
        assert_eq!(
            linked_as(AiResourceKind::ProxmoxCluster),
            Some(ResourceKind::ProxmoxCluster)
        );
        assert_eq!(
            linked_as(AiResourceKind::VMwareVCenter),
            Some(ResourceKind::VMwareVCenter)
        );
        assert_eq!(
            linked_as(AiResourceKind::CephCluster),
            Some(ResourceKind::CephCluster)
        );
        assert_eq!(
            linked_as(AiResourceKind::DatabaseServer),
            Some(ResourceKind::DatabaseServer)
        );
        assert_eq!(linked_as(AiResourceKind::Host), Some(ResourceKind::Host));
        assert_eq!(
            linked_as(AiResourceKind::OpenStackCloud),
            Some(ResourceKind::OpenStackCloud)
        );
        assert_eq!(
            linked_as(AiResourceKind::XcpNgPool),
            Some(ResourceKind::XcpNgPool)
        );
        assert_eq!(linked_as(AiResourceKind::AwsAccount), None);
        assert_eq!(linked_as(AiResourceKind::AzureSubscription), None);
        assert_eq!(linked_as(AiResourceKind::GoogleCloudProject), None);
    }
}
