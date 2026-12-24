//! Agent command, cloud live read, mutation, and setup action handlers on [`PgClickHouseToolExecutor`].

use super::*;
use crate::agent_command::{self, AgentKind};
use crate::agentic::ToolExecutionOutcome;
use crate::command_switches;
use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_pg::on_call_run_feed::OnCallRunFeedNews;
use ou_db_pg::{
    find_table, CreateBy, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService,
    RbacEngine,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Maps an `AiResourceType` (or `ResourceKind`) wire name to its PostgreSQL table for viewer RBAC.
pub(crate) fn ai_resource_type_table(resource_type: &str) -> Option<&'static str> {
    if let Some(kind) = ou_resource_policy::AiResourceType::parse(resource_type) {
        return Some(match kind {
            ou_resource_policy::AiResourceType::DockerHost => "DockerHost",
            ou_resource_policy::AiResourceType::PodmanHost => "PodmanHost",
            ou_resource_policy::AiResourceType::DockerSwarmCluster => "DockerSwarmCluster",
            ou_resource_policy::AiResourceType::ProxmoxCluster => "ProxmoxCluster",
            ou_resource_policy::AiResourceType::VMwareVCenter => "VMwareVCenter",
            ou_resource_policy::AiResourceType::CephCluster => "CephCluster",
            ou_resource_policy::AiResourceType::DatabaseServer => "DatabaseServer",
            ou_resource_policy::AiResourceType::Host => "Host",
            ou_resource_policy::AiResourceType::AwsAccount
            | ou_resource_policy::AiResourceType::AzureSubscription
            | ou_resource_policy::AiResourceType::GoogleCloudProject => "CloudAccount",
            ou_resource_policy::AiResourceType::OpenStackCloud => "OpenStackCloud",
            ou_resource_policy::AiResourceType::XcpNgPool => "XcpNgPool",
        });
    }
    crate::resource_telemetry::find_resource_kind(resource_type).map(|k| k.table)
}

/// Active investigation dedupe/reuse window matching Node's `RECENT_INVESTIGATION_REUSE_WINDOW_MINUTES`.
const RECENT_INVESTIGATION_REUSE_WINDOW_MINUTES: i64 = 30;

/// Looks up a PostgreSQL table descriptor from the generated schema IR.
pub(super) fn pg_table(name: &'static str) -> Result<&'static PgTableDescriptor, String> {
    find_table(name).ok_or_else(|| format!("Unknown database table '{name}'."))
}

/// Builds a `PgService` projection selecting only the given column names.
pub(super) fn pg_select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|col| ((*col).to_string(), Value::Bool(true)))
        .collect()
}

/// Builds a single-column sort map for `PgService::find_by`.
pub(super) fn pg_sort(column: &str, direction: &str) -> Map<String, Value> {
    let mut sort = Map::new();
    sort.insert(column.to_string(), Value::String(direction.to_string()));
    sort
}

/// Checks that `props` holds an unblocked table-level permission for `op` on `table_name`.
pub(super) fn assert_table_permission(
    props: &InteractionProps,
    project_id: Uuid,
    table_name: &'static str,
    op: DatabaseRequestType,
    action: &str,
) -> Result<(), String> {
    if props.is_root {
        return Ok(());
    }
    let table = pg_table(table_name)?;
    let tenant = project_id.to_string();
    let held = RbacEngine::held_permissions_for(props, Some(tenant.as_str()));
    let required = RbacEngine::table_permissions(table, op);
    if let Some((blocked, _)) = held.find_table_wide_block(required) {
        return Err(format!(
            "Permission '{blocked}' is blocked for {action} on {table_name}."
        ));
    }
    if !held.is_granted_any(required, None) {
        return Err(format!(
            "You do not have permission to perform {action} on {table_name}."
        ));
    }
    Ok(())
}

/// Formats a `DbError` cleanly without losing authorization or validation reasons.
pub(super) fn format_db_error(action: &str, err: DbError) -> String {
    match err {
        DbError::BadData(msg)
        | DbError::NotAuthorized(msg)
        | DbError::NotFound(msg)
        | DbError::PaymentRequired(msg) => msg,
        other => format!("{action} failed: {other}"),
    }
}

/// Parses an optional UUID tool argument, failing closed when a non-empty value is malformed.
pub(super) fn opt_arg_uuid(args: &Value, key: &str) -> Result<Option<Uuid>, String> {
    let Some(raw) = arg_str(args, key) else {
        return Ok(None);
    };
    Uuid::parse_str(raw)
        .map(Some)
        .map_err(|_| format!("{key} must be a valid UUID."))
}

/// Reads a UUID column or relation ID from a `PgService` row.
pub(super) fn row_uuid(row: &PgRow, column: &str) -> Option<Uuid> {
    row.get(column)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
}

/// Reads a string column from a `PgService` row.
pub(super) fn row_str<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column).and_then(Value::as_str)
}

/// Reads a boolean column from a `PgService` row.
pub(super) fn row_bool(row: &PgRow, column: &str) -> Option<bool> {
    row.get(column).and_then(Value::as_bool)
}

/// Whether a state-timeline refusal means the record is already in the requested state.
fn is_same_state_refusal(message: &str) -> bool {
    matches!(
        message,
        "Incident state cannot be same as previous state."
            | "Alert state cannot be same as previous state."
    )
}

/// Picks the starting `IncidentState` / `AlertState` row matching `initialState` (if given).
fn pick_initial_state(
    states: &[PgRow],
    initial_state: Option<&str>,
    entity_label: &str,
) -> Result<Uuid, String> {
    let requested = initial_state.map(|s| s.trim().to_ascii_lowercase());
    let chosen = match requested.as_deref() {
        None | Some("created") => states
            .iter()
            .find(|r| row_bool(r, "isCreatedState") == Some(true))
            .or_else(|| states.first()),
        Some("acknowledged") => states
            .iter()
            .find(|r| row_bool(r, "isAcknowledgedState") == Some(true)),
        Some("resolved") => states
            .iter()
            .find(|r| row_bool(r, "isResolvedState") == Some(true)),
        Some(other) => {
            return Err(format!(
                "Invalid initialState '{other}'. Allowed values: created, acknowledged, resolved."
            ));
        }
    };
    chosen
        .and_then(|r| row_uuid(r, "_id"))
        .ok_or_else(|| match requested.as_deref() {
            Some("acknowledged") => {
                format!("Project has no acknowledged {entity_label} state configured.")
            }
            Some("resolved") => {
                format!("Project has no resolved {entity_label} state configured.")
            }
            _ => format!("Project has no {entity_label} state configured."),
        })
}

/// Picks a non-archived severity row matching `severityName` (case-insensitive) or the first row.
fn pick_severity(
    severities: &[PgRow],
    severity_name: Option<&str>,
    entity_label: &str,
) -> Result<(Uuid, String), String> {
    if let Some(wanted) = severity_name {
        let matched = severities.iter().find(|r| {
            row_str(r, "name")
                .map(str::trim)
                .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
        });
        let Some(row) = matched else {
            let available = severities
                .iter()
                .filter_map(|r| row_str(r, "name"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "No {entity_label} severity named '{wanted}'. Available severities: {}.",
                if available.is_empty() {
                    "none configured"
                } else {
                    available.as_str()
                }
            ));
        };
        let id = row_uuid(row, "_id")
            .ok_or_else(|| format!("{entity_label} severity row missing _id."))?;
        let name = row_str(row, "name").unwrap_or(wanted).to_string();
        return Ok((id, name));
    }
    let first = severities
        .first()
        .ok_or_else(|| format!("Project has no {entity_label} severity configured."))?;
    let id = row_uuid(first, "_id")
        .ok_or_else(|| format!("{entity_label} severity row missing _id."))?;
    let name = row_str(first, "name").unwrap_or("").to_string();
    Ok((id, name))
}

impl PgClickHouseToolExecutor {
    pub(super) async fn tool_list_command_targets(&self) -> Result<ToolExecutionOutcome, String> {
        let alive_cutoff = Utc::now() - ChronoDuration::minutes(5);
        let k8s_rows = sqlx::query(
            r#"SELECT c."_id" AS "clusterId", c."name", a."_id" AS "agentId", a."agentVersion"
               FROM "KubernetesAiAgent" a
               INNER JOIN "KubernetesCluster" c ON c."_id" = a."kubernetesClusterId" AND c."deletedAt" IS NULL
               WHERE a."projectId" = $1 AND a."deletedAt" IS NULL
                 AND a."connectionStatus" = 'connected'
                 AND (a."lastAliveAt" IS NULL OR a."lastAliveAt" >= $2)"#,
        )
        .bind(self.caller.project_id)
        .bind(alive_cutoff)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("list_command_targets kubernetes agents failed: {e}"))?;

        let res_rows = sqlx::query(
            r#"SELECT "_id" AS "agentId", "resourceType", "resourceId", "resourceIdentifier", "agentVersion"
               FROM "ResourceAiAgent"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "connectionStatus" = 'connected'
                 AND ("lastAliveAt" IS NULL OR "lastAliveAt" >= $2)"#,
        )
        .bind(self.caller.project_id)
        .bind(alive_cutoff)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("list_command_targets resource agents failed: {e}"))?;

        let runners = sqlx::query(
            r#"SELECT "_id", "name", "connectionStatus"
               FROM "Runner"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "connectionStatus" = 'connected'"#,
        )
        .bind(self.caller.project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("list_command_targets runners failed: {e}"))?;

        let allowed_clusters: Option<HashSet<Uuid>> =
            if let Some((service, props)) = &self.viewer_resource_access {
                let ids: Vec<Uuid> = k8s_rows
                    .iter()
                    .filter_map(|r| r.try_get::<Uuid, _>("clusterId").ok())
                    .collect();
                Some(
                    self.viewer_filter_readable_ids(service, props, "KubernetesCluster", &ids)
                        .await?,
                )
            } else {
                None
            };

        let allowed_resources: Option<HashSet<(String, Uuid)>> =
            if let Some((service, props)) = &self.viewer_resource_access {
                let mut by_table: HashMap<&'static str, Vec<(String, Uuid)>> = HashMap::new();
                for r in &res_rows {
                    let Some(rt) = r
                        .try_get::<Option<String>, _>("resourceType")
                        .ok()
                        .flatten()
                    else {
                        continue;
                    };
                    let Ok(rid) = r.try_get::<Uuid, _>("resourceId") else {
                        continue;
                    };
                    if let Some(table) = ai_resource_type_table(&rt) {
                        by_table.entry(table).or_default().push((rt, rid));
                    }
                }
                let mut kept = HashSet::new();
                for (table, items) in by_table {
                    let ids: Vec<Uuid> = items.iter().map(|(_, id)| *id).collect();
                    let readable = self
                        .viewer_filter_readable_ids(service, props, table, &ids)
                        .await?;
                    for (rt, rid) in items {
                        if readable.contains(&rid) {
                            kept.insert((rt, rid));
                        }
                    }
                }
                Some(kept)
            } else {
                None
            };

        let allowed_runners: Option<HashSet<Uuid>> =
            if let Some((service, props)) = &self.viewer_resource_access {
                let ids: Vec<Uuid> = runners
                    .iter()
                    .filter_map(|r| r.try_get::<Uuid, _>("_id").ok())
                    .collect();
                Some(
                    self.viewer_filter_readable_ids(service, props, "Runner", &ids)
                        .await?,
                )
            } else {
                None
            };

        let k8s: Vec<Value> = k8s_rows
            .iter()
            .filter(|r| {
                let Ok(cid) = r.try_get::<Uuid, _>("clusterId") else {
                    return false;
                };
                allowed_clusters
                    .as_ref()
                    .is_none_or(|allowed| allowed.contains(&cid))
            })
            .map(|r| {
                json!({
                    "kind": "Kubectl",
                    "clusterId": r.try_get::<Uuid, _>("clusterId").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "agentId": r.try_get::<Uuid, _>("agentId").map(|u| u.to_string()).unwrap_or_default(),
                    "agentVersion": r.try_get::<Option<String>, _>("agentVersion").ok().flatten(),
                })
            })
            .collect();
        let infra: Vec<Value> = res_rows
            .iter()
            .filter(|r| {
                let Some(rt) = r.try_get::<Option<String>, _>("resourceType").ok().flatten()
                else {
                    return false;
                };
                let Ok(rid) = r.try_get::<Uuid, _>("resourceId") else {
                    return false;
                };
                allowed_resources
                    .as_ref()
                    .is_none_or(|allowed| allowed.contains(&(rt, rid)))
            })
            .map(|r| {
                json!({
                    "kind": "ResourceCommand",
                    "resourceType": r.try_get::<Option<String>, _>("resourceType").ok().flatten(),
                    "resourceId": r.try_get::<Uuid, _>("resourceId").map(|u| u.to_string()).unwrap_or_default(),
                    "resourceIdentifier": r.try_get::<Option<String>, _>("resourceIdentifier").ok().flatten(),
                    "agentId": r.try_get::<Uuid, _>("agentId").map(|u| u.to_string()).unwrap_or_default(),
                })
            })
            .collect();
        let runner_list: Vec<Value> = runners
            .iter()
            .filter(|r| {
                let Ok(rid) = r.try_get::<Uuid, _>("_id") else {
                    return false;
                };
                allowed_runners
                    .as_ref()
                    .is_none_or(|allowed| allowed.contains(&rid))
            })
            .map(|r| {
                json!({
                    "kind": "Bash",
                    "runnerId": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                })
            })
            .collect();
        let total = k8s.len() + infra.len() + runner_list.len();
        Ok(json_outcome(
            json!({
                "kubernetesClusters": k8s,
                "infrastructureResources": infra,
                "runners": runner_list,
                "count": total,
            }),
            total,
        ))
    }

    pub(super) async fn tool_run_kubectl(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(cluster_id) = arg_uuid(args, "clusterId") else {
            return Err("clusterId (UUID) is required.".to_string());
        };
        let Some(command) = arg_str(args, "command") else {
            return Err("command is required.".to_string());
        };
        if let Some((service, props)) = &self.viewer_resource_access {
            let readable = self
                .viewer_filter_readable_ids(service, props, "KubernetesCluster", &[cluster_id])
                .await?;
            if !readable.contains(&cluster_id) {
                return Err(
                    "Kubernetes cluster not found or you do not have access to it.".to_string(),
                );
            }
        }
        let enqueued = enqueue_kubectl_job(
            &self.pool,
            EnqueueKubectlJobRequest {
                project_id: self.caller.project_id,
                cluster_id,
                command: command.to_string(),
                origin: "AiInvestigation".to_string(),
                tier: "Read".to_string(),
                ai_run_id: self.caller.ai_run_id,
                suggestion_id: None,
                timeout_in_ms: args.get("timeoutInMs").and_then(Value::as_i64),
                allow_writes: false,
            },
        )
        .await?;
        agent_command::finished(&self.pool, &enqueued, AgentKind::Kubernetes, command).await
    }

    pub(super) async fn tool_run_infrastructure_command(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(resource_id) = arg_uuid(args, "resourceId") else {
            return Err("resourceId (UUID) is required.".to_string());
        };
        let Some(command) = arg_str(args, "command") else {
            return Err("command is required.".to_string());
        };
        let resource_type = arg_str(args, "resourceType").unwrap_or("").to_string();
        if let Some((service, props)) = &self.viewer_resource_access {
            let table = ai_resource_type_table(&resource_type).ok_or_else(|| {
                "Infrastructure resource not found or you do not have access to it.".to_string()
            })?;
            let readable = self
                .viewer_filter_readable_ids(service, props, table, &[resource_id])
                .await?;
            if !readable.contains(&resource_id) {
                return Err(
                    "Infrastructure resource not found or you do not have access to it."
                        .to_string(),
                );
            }
        }
        // A cloud account's reads run here, on the server, through its read-only connection.
        if let Some(cloud) =
            ou_resource_policy::AiResourceType::parse(&resource_type).filter(|kind| kind.is_cloud())
        {
            if crate::cloud_live_read::is_cloud_server_read(cloud, command) {
                return self.tool_cloud_live_read(cloud, resource_id, command).await;
            }
        }
        let enqueued = enqueue_resource_command_job(
            &self.pool,
            EnqueueResourceCommandJobRequest {
                project_id: self.caller.project_id,
                resource_type,
                resource_id,
                command: command.to_string(),
                origin: "AiInvestigation".to_string(),
                tier: "Read".to_string(),
                ai_run_id: self.caller.ai_run_id,
                suggestion_id: None,
                timeout_in_ms: args.get("timeoutInMs").and_then(Value::as_i64),
                allow_writes: false,
            },
        )
        .await?;
        agent_command::finished(&self.pool, &enqueued, AgentKind::Resource, command).await
    }

    /// One live read of a cloud account, run on the server through its read-only connection
    /// (Node's `runCloudLiveRead`): counted against the run's quota like any command, its answer
    /// framed as the cloud's data.
    pub(super) async fn tool_cloud_live_read(
        &self,
        resource_type: ou_resource_policy::AiResourceType,
        cloud_account_id: Uuid,
        command: &str,
    ) -> Result<ToolExecutionOutcome, String> {
        let project_id = self.caller.project_id;
        let live_reads = self.live_reads.load(std::sync::atomic::Ordering::SeqCst);
        assert_project_ai_enabled_and_quota_counting(
            &self.pool,
            project_id,
            self.caller.ai_run_id,
            live_reads,
        )
        .await?;
        let switch = command_switches::needed(
            &self.pool,
            project_id,
            "AiInvestigation",
            self.caller.ai_run_id,
        )
        .await?;
        command_switches::check_resource(
            &self.pool,
            project_id,
            resource_type.info().wire_name,
            cloud_account_id,
            switch,
        )
        .await?;
        let name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "CloudAccount" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cloud_account_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("failed to read the cloud account: {e}"))?
        .flatten();
        let label = format!(
            "{} \"{}\"",
            resource_type.info().sentence_name,
            name.unwrap_or_else(|| cloud_account_id.to_string())
        );
        let Some(reader) = self
            .cloud_live_reader
            .clone()
            .or_else(crate::cloud_live_read::installed_cloud_live_reader)
        else {
            return Err(crate::cloud_live_read::live_read_failure(
                &label,
                Some("this server does not read cloud accounts live"),
            ));
        };
        self.live_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let outcome = reader
            .read(crate::cloud_live_read::CloudLiveReadRequest {
                project_id,
                resource_type,
                cloud_account_id,
                command: command.to_string(),
            })
            .await;
        if !outcome.ok {
            return Err(crate::cloud_live_read::live_read_failure(
                &label,
                outcome.error_message.as_deref(),
            ));
        }
        Ok(ToolExecutionOutcome {
            success: true,
            text: crate::cloud_live_read::live_read_text(
                &label,
                &outcome.display_command,
                &outcome.output,
            ),
            row_count: Some(1),
            error_message: None,
        })
    }

    // --- PG Write Helpers & Tools ---

    /// Returns the configured [`PgService`] and caller [`InteractionProps`] pinned to
    /// `self.caller.project_id`, or fails closed with [`TOOL_CREATES_NOT_WIRED_MESSAGE`]
    /// when no record writer was wired (never falling back to raw SQL).
    pub(super) fn require_writer(&self) -> Result<(Arc<PgService>, InteractionProps), String> {
        let writer = self
            .writer
            .as_ref()
            .ok_or_else(|| TOOL_CREATES_NOT_WIRED_MESSAGE.to_string())?;
        let mut props = writer.props.clone();
        props.tenant_id = Some(self.caller.project_id.to_string());
        if props.user_id.is_none() {
            props.user_id = self.caller.user_id.map(|u| u.to_string());
        }
        Ok((Arc::clone(&writer.service), props))
    }

    /// Reads one parent record through `PgService` under the caller's `InteractionProps`,
    /// enforcing project isolation, table/label RBAC, and private-record visibility.
    pub(super) async fn require_accessible_record(
        service: &PgService,
        props: &InteractionProps,
        table_name: &'static str,
        id: Uuid,
        columns: &[&str],
        label: &str,
    ) -> Result<PgRow, String> {
        let table = pg_table(table_name)?;
        let select = pg_select(columns);
        let found = service
            .find_one_by_id(table, id, Some(&select), props)
            .await
            .map_err(|e| format_db_error(label, e))?;
        found.ok_or_else(|| format!("{label} not found (or you do not have access to it)."))
    }

    /// Lists non-archived project rows ordered ascending by `"order"` through `PgService`.
    async fn list_project_ordered(
        &self,
        service: &PgService,
        props: &InteractionProps,
        table_name: &'static str,
        columns: &[&str],
        action: &str,
    ) -> Result<Vec<PgRow>, String> {
        let table = pg_table(table_name)?;
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        query.insert("isArchived".to_string(), Value::Bool(false));
        let select = pg_select(columns);
        let sort = pg_sort("order", "ASC");
        let found = service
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
            .map_err(|e| format_db_error(action, e))?;
        Ok(found.rows)
    }

    pub(super) async fn tool_create_incident(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let title = arg_str(args, "title").ok_or_else(|| "title is required.".to_string())?;
        let desc = arg_str(args, "description").unwrap_or("");
        let states = self
            .list_project_ordered(
                &service,
                &props,
                "IncidentState",
                &[
                    "_id",
                    "name",
                    "order",
                    "isCreatedState",
                    "isAcknowledgedState",
                    "isResolvedState",
                ],
                "create_incident",
            )
            .await?;
        let state_id = pick_initial_state(&states, arg_str(args, "initialState"), "incident")?;
        let severities = self
            .list_project_ordered(
                &service,
                &props,
                "IncidentSeverity",
                &["_id", "name", "order"],
                "create_incident",
            )
            .await?;
        let (sev_id, sev_name) =
            pick_severity(&severities, arg_str(args, "severityName"), "incident")?;

        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        data.insert("title".to_string(), Value::String(title.to_string()));
        data.insert("description".to_string(), Value::String(desc.to_string()));
        data.insert(
            "currentIncidentStateId".to_string(),
            Value::String(state_id.to_string()),
        );
        data.insert(
            "incidentSeverityId".to_string(),
            Value::String(sev_id.to_string()),
        );
        data.insert(
            "declaredAt".to_string(),
            Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        if let Some(user_id) = props.user_id.as_deref() {
            data.insert(
                "createdByUserId".to_string(),
                Value::String(user_id.to_string()),
            );
        }

        let created = service
            .create(pg_table("Incident")?, data, &props, Vec::new())
            .await
            .map_err(|e| format_db_error("create_incident", e))?;
        let inc_id = row_uuid(&created.record, "_id")
            .ok_or_else(|| "create_incident did not return an incident ID.".to_string())?;
        Ok(json_outcome(
            json!({
                "incidentId": inc_id.to_string(),
                "title": title,
                "severity": sev_name,
                "stateId": state_id.to_string(),
            }),
            1,
        ))
    }

    pub(super) async fn tool_transition_incident(
        &self,
        args: &Value,
        acknowledge: bool,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let action = if acknowledge {
            "acknowledge_incident"
        } else {
            "resolve_incident"
        };
        let inc_id = arg_uuid(args, "incidentId")
            .ok_or_else(|| "incidentId (UUID) is required.".to_string())?;
        let incident = Self::require_accessible_record(
            &service,
            &props,
            "Incident",
            inc_id,
            &["_id", "currentIncidentStateId", "title"],
            "Incident",
        )
        .await?;
        let col = if acknowledge {
            "isAcknowledgedState"
        } else {
            "isResolvedState"
        };
        let states = self
            .list_project_ordered(
                &service,
                &props,
                "IncidentState",
                &["_id", "name", "order", col],
                action,
            )
            .await?;
        let state_id = states
            .iter()
            .find(|r| row_bool(r, col) == Some(true))
            .and_then(|r| row_uuid(r, "_id"))
            .ok_or_else(|| format!("No target IncidentState ({col}) configured."))?;

        let mut timeline_data = Map::new();
        timeline_data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        timeline_data.insert("incidentId".to_string(), Value::String(inc_id.to_string()));
        timeline_data.insert(
            "incidentStateId".to_string(),
            Value::String(state_id.to_string()),
        );
        timeline_data.insert(
            "startsAt".to_string(),
            Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        if let Some(user_id) = props.user_id.as_deref() {
            timeline_data.insert(
                "createdByUserId".to_string(),
                Value::String(user_id.to_string()),
            );
        }

        let created = service
            .create(
                pg_table("IncidentStateTimeline")?,
                timeline_data,
                &props,
                Vec::new(),
            )
            .await;
        match created {
            Ok(_) => {}
            Err(DbError::BadData(msg)) if is_same_state_refusal(&msg) => {}
            Err(err) => return Err(format_db_error(action, err)),
        }

        // Full `ou-app` hooks update `Incident.currentIncidentStateId` on timeline creation;
        // when `PgService` runs without `IncidentStateTimeline` hooks, update the incident row
        // through `PgService` under the caller's `props` too.
        if !service
            .hooks()
            .tables_with_own_hooks()
            .contains(&"IncidentStateTimeline")
            && row_uuid(&incident, "currentIncidentStateId") != Some(state_id)
        {
            let mut patch = Map::new();
            patch.insert(
                "currentIncidentStateId".to_string(),
                Value::String(state_id.to_string()),
            );
            let updated = service
                .update_one_by_id(pg_table("Incident")?, inc_id, patch, None, &props)
                .await
                .map_err(|e| format_db_error(action, e))?;
            if updated == 0 {
                return Err(
                    "Incident not found (or you do not have permission to edit it).".to_string(),
                );
            }
        }

        Ok(json_outcome(
            json!({
                "incidentId": inc_id.to_string(),
                "action": if acknowledge { "acknowledged" } else { "resolved" },
                "stateId": state_id.to_string(),
            }),
            1,
        ))
    }

    pub(super) async fn tool_create_alert(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let title = arg_str(args, "title").ok_or_else(|| "title is required.".to_string())?;
        let desc = arg_str(args, "description").unwrap_or("");
        let states = self
            .list_project_ordered(
                &service,
                &props,
                "AlertState",
                &[
                    "_id",
                    "name",
                    "order",
                    "isCreatedState",
                    "isAcknowledgedState",
                    "isResolvedState",
                ],
                "create_alert",
            )
            .await?;
        let state_id = pick_initial_state(&states, arg_str(args, "initialState"), "alert")?;
        let severities = self
            .list_project_ordered(
                &service,
                &props,
                "AlertSeverity",
                &["_id", "name", "order"],
                "create_alert",
            )
            .await?;
        let (sev_id, sev_name) =
            pick_severity(&severities, arg_str(args, "severityName"), "alert")?;

        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        data.insert("title".to_string(), Value::String(title.to_string()));
        data.insert("description".to_string(), Value::String(desc.to_string()));
        data.insert(
            "currentAlertStateId".to_string(),
            Value::String(state_id.to_string()),
        );
        data.insert(
            "alertSeverityId".to_string(),
            Value::String(sev_id.to_string()),
        );
        if let Some(user_id) = props.user_id.as_deref() {
            data.insert(
                "createdByUserId".to_string(),
                Value::String(user_id.to_string()),
            );
        }

        let created = service
            .create(pg_table("Alert")?, data, &props, Vec::new())
            .await
            .map_err(|e| format_db_error("create_alert", e))?;
        let alert_id = row_uuid(&created.record, "_id")
            .ok_or_else(|| "create_alert did not return an alert ID.".to_string())?;
        Ok(json_outcome(
            json!({
                "alertId": alert_id.to_string(),
                "title": title,
                "severity": sev_name,
                "stateId": state_id.to_string(),
            }),
            1,
        ))
    }

    pub(super) async fn tool_transition_alert(
        &self,
        args: &Value,
        acknowledge: bool,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let action = if acknowledge {
            "acknowledge_alert"
        } else {
            "resolve_alert"
        };
        let alert_id =
            arg_uuid(args, "alertId").ok_or_else(|| "alertId (UUID) is required.".to_string())?;
        let alert = Self::require_accessible_record(
            &service,
            &props,
            "Alert",
            alert_id,
            &["_id", "currentAlertStateId", "title"],
            "Alert",
        )
        .await?;
        let col = if acknowledge {
            "isAcknowledgedState"
        } else {
            "isResolvedState"
        };
        let states = self
            .list_project_ordered(
                &service,
                &props,
                "AlertState",
                &["_id", "name", "order", col],
                action,
            )
            .await?;
        let state_id = states
            .iter()
            .find(|r| row_bool(r, col) == Some(true))
            .and_then(|r| row_uuid(r, "_id"))
            .ok_or_else(|| format!("No target AlertState ({col}) configured."))?;

        let mut timeline_data = Map::new();
        timeline_data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        timeline_data.insert("alertId".to_string(), Value::String(alert_id.to_string()));
        timeline_data.insert(
            "alertStateId".to_string(),
            Value::String(state_id.to_string()),
        );
        timeline_data.insert(
            "startsAt".to_string(),
            Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        if let Some(user_id) = props.user_id.as_deref() {
            timeline_data.insert(
                "createdByUserId".to_string(),
                Value::String(user_id.to_string()),
            );
        }

        let created = service
            .create(
                pg_table("AlertStateTimeline")?,
                timeline_data,
                &props,
                Vec::new(),
            )
            .await;
        match created {
            Ok(_) => {}
            Err(DbError::BadData(msg)) if is_same_state_refusal(&msg) => {}
            Err(err) => return Err(format_db_error(action, err)),
        }

        if !service
            .hooks()
            .tables_with_own_hooks()
            .contains(&"AlertStateTimeline")
            && row_uuid(&alert, "currentAlertStateId") != Some(state_id)
        {
            let mut patch = Map::new();
            patch.insert(
                "currentAlertStateId".to_string(),
                Value::String(state_id.to_string()),
            );
            let updated = service
                .update_one_by_id(pg_table("Alert")?, alert_id, patch, None, &props)
                .await
                .map_err(|e| format_db_error(action, e))?;
            if updated == 0 {
                return Err(
                    "Alert not found (or you do not have permission to edit it).".to_string(),
                );
            }
        }

        Ok(json_outcome(
            json!({
                "alertId": alert_id.to_string(),
                "action": if acknowledge { "acknowledged" } else { "resolved" },
                "stateId": state_id.to_string(),
            }),
            1,
        ))
    }

    pub(super) async fn tool_create_incident_note(
        &self,
        args: &Value,
        public_note: bool,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let action = if public_note {
            "post_incident_status_update"
        } else {
            "create_incident_note"
        };
        let inc_id = arg_uuid(args, "incidentId")
            .ok_or_else(|| "incidentId (UUID) is required.".to_string())?;
        let note = arg_str(args, "note").ok_or_else(|| "note is required.".to_string())?;
        let incident = Self::require_accessible_record(
            &service,
            &props,
            "Incident",
            inc_id,
            &[
                "_id",
                "isPrivate",
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
            ],
            "Incident",
        )
        .await?;
        if public_note && row_bool(&incident, "isPrivate") == Some(true) {
            return Err(
                "Private incidents cannot have public notes. Use create_incident_note to add an internal note instead."
                    .to_string(),
            );
        }

        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        data.insert("incidentId".to_string(), Value::String(inc_id.to_string()));
        data.insert("note".to_string(), Value::String(note.to_string()));
        data.insert(
            "postedAt".to_string(),
            Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        if let Some(user_id) = props.user_id.as_deref() {
            data.insert(
                "createdByUserId".to_string(),
                Value::String(user_id.to_string()),
            );
        }
        if public_note {
            let notify_default = row_bool(
                &incident,
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
            )
            .unwrap_or(true);
            let notify = args
                .get("notifySubscribers")
                .and_then(Value::as_bool)
                .unwrap_or(notify_default);
            data.insert(
                "shouldStatusPageSubscribersBeNotifiedOnNoteCreated".to_string(),
                Value::Bool(notify),
            );
        }

        let table_name = if public_note {
            "IncidentPublicNote"
        } else {
            "IncidentInternalNote"
        };
        let created = service
            .create(pg_table(table_name)?, data, &props, Vec::new())
            .await
            .map_err(|e| format_db_error(action, e))?;
        let note_id = row_uuid(&created.record, "_id")
            .ok_or_else(|| format!("{action} did not return a note ID."))?;
        Ok(json_outcome(
            json!({ "noteId": note_id.to_string(), "public": public_note }),
            1,
        ))
    }

    pub(super) async fn tool_create_alert_note(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let alert_id =
            arg_uuid(args, "alertId").ok_or_else(|| "alertId (UUID) is required.".to_string())?;
        let note = arg_str(args, "note").ok_or_else(|| "note is required.".to_string())?;
        Self::require_accessible_record(&service, &props, "Alert", alert_id, &["_id"], "Alert")
            .await?;

        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        data.insert("alertId".to_string(), Value::String(alert_id.to_string()));
        data.insert("note".to_string(), Value::String(note.to_string()));
        data.insert(
            "postedAt".to_string(),
            Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        if let Some(user_id) = props.user_id.as_deref() {
            data.insert(
                "createdByUserId".to_string(),
                Value::String(user_id.to_string()),
            );
        }

        let created = service
            .create(pg_table("AlertInternalNote")?, data, &props, Vec::new())
            .await
            .map_err(|e| format_db_error("create_alert_note", e))?;
        let note_id = row_uuid(&created.record, "_id")
            .ok_or_else(|| "create_alert_note did not return a note ID.".to_string())?;
        Ok(json_outcome(json!({ "noteId": note_id.to_string() }), 1))
    }

    pub(super) async fn tool_change_incident_severity(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let inc_id = arg_uuid(args, "incidentId")
            .ok_or_else(|| "incidentId (UUID) is required.".to_string())?;
        let sev_name =
            arg_str(args, "severityName").ok_or_else(|| "severityName is required.".to_string())?;
        Self::require_accessible_record(&service, &props, "Incident", inc_id, &["_id"], "Incident")
            .await?;
        let severities = self
            .list_project_ordered(
                &service,
                &props,
                "IncidentSeverity",
                &["_id", "name", "order"],
                "change_incident_severity",
            )
            .await?;
        let (sev_id, resolved_name) = pick_severity(&severities, Some(sev_name), "incident")?;

        let mut patch = Map::new();
        patch.insert(
            "incidentSeverityId".to_string(),
            Value::String(sev_id.to_string()),
        );
        let updated = service
            .update_one_by_id(pg_table("Incident")?, inc_id, patch, None, &props)
            .await
            .map_err(|e| format_db_error("change_incident_severity", e))?;
        if updated == 0 {
            return Err(
                "Incident not found (or you do not have permission to edit it).".to_string(),
            );
        }
        Ok(json_outcome(
            json!({
                "incidentId": inc_id.to_string(),
                "severityId": sev_id.to_string(),
                "severityName": resolved_name,
            }),
            1,
        ))
    }

    pub(super) async fn tool_start_investigation(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let inc_id = opt_arg_uuid(args, "incidentId")?;
        let alert_id = opt_arg_uuid(args, "alertId")?;
        let (subject_table, subject_id, subject_col, subject_label) = match (inc_id, alert_id) {
            (Some(id), None) => ("Incident", id, "triggeredByIncidentId", "Incident"),
            (None, Some(id)) => ("Alert", id, "triggeredByAlertId", "Alert"),
            _ => {
                return Err(
                    "Pass exactly one of incidentId or alertId — an investigation belongs to a single incident OR a single alert."
                        .to_string(),
                );
            }
        };

        // Verify caller can read AND update the subject under their own RBAC + label + privacy rules.
        Self::require_accessible_record(
            &service,
            &props,
            subject_table,
            subject_id,
            &["_id"],
            subject_label,
        )
        .await?;
        let updatable_select = pg_select(&["_id"]);
        let updatable = service
            .find_one_updatable_by_id(
                pg_table(subject_table)?,
                subject_id,
                &updatable_select,
                &props,
            )
            .await
            .map_err(|e| format_db_error("start_investigation", e))?;
        if updatable.is_none() {
            return Err(format!(
                "{subject_label} not found (or you do not have permission to edit it)."
            ));
        }

        // Per-subject active-run and recent-run dedupe (scoped to projectId).
        let active_count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "AIRun"
               WHERE "projectId" = $1 AND "{subject_col}" = $2 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL
                 AND status NOT IN ('Completed', 'Error', 'Cancelled', 'Stale')"#
        )))
        .bind(self.caller.project_id)
        .bind(subject_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("start_investigation active run check failed: {e}"))?;
        if active_count > 0 {
            return Ok(json_outcome(
                json!({
                    "status": "AlreadyRunning",
                    "message": format!("An AI investigation is already queued or running for this {subject_label}."),
                }),
                0,
            ));
        }

        let cooldown_cutoff =
            Utc::now() - ChronoDuration::minutes(RECENT_INVESTIGATION_REUSE_WINDOW_MINUTES);
        let recent_count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "AIRun"
               WHERE "projectId" = $1 AND "{subject_col}" = $2 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL AND "createdAt" > $3"#
        )))
        .bind(self.caller.project_id)
        .bind(subject_id)
        .bind(cooldown_cutoff)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("start_investigation recent run check failed: {e}"))?;
        if recent_count > 0 {
            return Ok(json_outcome(
                json!({
                    "status": "RecentInvestigationExists",
                    "message": format!("A recent AI investigation already exists for this {subject_label} (within the last {RECENT_INVESTIGATION_REUSE_WINDOW_MINUTES} minutes)."),
                }),
                0,
            ));
        }

        // AIRun is server-authored (empty create ACL): create through PgService as root after
        // enforcing subject update RBAC above, pinned strictly to caller.project_id.
        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        data.insert(
            "runType".to_string(),
            Value::String("Investigation".to_string()),
        );
        data.insert("status".to_string(), Value::String("Queued".to_string()));
        data.insert("attemptCount".to_string(), json!(0));
        data.insert("handedBackCount".to_string(), json!(0));
        data.insert(
            subject_col.to_string(),
            Value::String(subject_id.to_string()),
        );
        if let Some(user_id) = props.user_id.as_deref() {
            data.insert("userId".to_string(), Value::String(user_id.to_string()));
        }
        let mut root_props = InteractionProps::root();
        root_props.tenant_id = Some(self.caller.project_id.to_string());
        let created = service
            .create(pg_table("AIRun")?, data, &root_props, Vec::new())
            .await
            .map_err(|e| format_db_error("start_investigation", e))?;
        let run_id = row_uuid(&created.record, "_id")
            .ok_or_else(|| "start_investigation did not return a run ID.".to_string())?;
        crate::run_queue::send_to_workers(
            &self.pool,
            run_id,
            self.caller.project_id,
            "Investigation",
        )
        .await?;
        Ok(json_outcome(
            json!({ "runId": run_id.to_string(), "status": "Queued" }),
            1,
        ))
    }

    pub(super) async fn tool_run_runbook(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let runbook_id = arg_uuid(args, "runbookId")
            .ok_or_else(|| "runbookId (UUID) is required.".to_string())?;
        let inc_id = opt_arg_uuid(args, "incidentId")?;
        let alert_id = opt_arg_uuid(args, "alertId")?;

        // Verify caller holds an unblocked RunbookExecution create permission in this project.
        assert_table_permission(
            &props,
            self.caller.project_id,
            "RunbookExecution",
            DatabaseRequestType::Create,
            "run_runbook",
        )?;

        // Verify the runbook belongs to this project and is accessible to the caller.
        Self::require_accessible_record(
            &service,
            &props,
            "Runbook",
            runbook_id,
            &["_id", "name"],
            "Runbook",
        )
        .await?;

        // Verify any linked incident or alert belongs to this project and is readable by caller.
        if let Some(id) = inc_id {
            Self::require_accessible_record(&service, &props, "Incident", id, &["_id"], "Incident")
                .await?;
        }
        if let Some(id) = alert_id {
            Self::require_accessible_record(&service, &props, "Alert", id, &["_id"], "Alert")
                .await?;
        }

        let triggered_by = props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
            .or(self.caller.user_id);
        let exec_id = crate::remediation::start_runbook_execution_in_pg(
            &self.pool,
            self.caller.project_id,
            runbook_id,
            inc_id,
            alert_id,
            "AI",
            triggered_by,
        )
        .await?;
        Ok(json_outcome(
            json!({ "runbookExecutionId": exec_id.to_string(), "status": "Scheduled" }),
            1,
        ))
    }

    pub(super) async fn tool_page_on_call_policy(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let policy_id = arg_uuid(args, "onCallDutyPolicyId")
            .ok_or_else(|| "onCallDutyPolicyId (UUID) is required.".to_string())?;
        let inc_id = opt_arg_uuid(args, "incidentId")?;
        let alert_id = opt_arg_uuid(args, "alertId")?;

        let policy = Self::require_accessible_record(
            &service,
            &props,
            "OnCallDutyPolicy",
            policy_id,
            &["_id", "name", "isArchived"],
            "On-call policy",
        )
        .await?;
        if row_bool(&policy, "isArchived") == Some(true) {
            let name = row_str(&policy, "name").unwrap_or("policy");
            return Err(format!(
                "On-call policy \"{name}\" is archived, so it pages no one. Unarchive it first, or page a different policy."
            ));
        }
        if let Some(id) = inc_id {
            Self::require_accessible_record(&service, &props, "Incident", id, &["_id"], "Incident")
                .await?;
        }
        if let Some(id) = alert_id {
            Self::require_accessible_record(&service, &props, "Alert", id, &["_id"], "Alert")
                .await?;
        }

        let event_type = if alert_id.is_some() && inc_id.is_none() {
            "Alert Created"
        } else {
            "Incident Created"
        };
        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        data.insert(
            "onCallDutyPolicyId".to_string(),
            Value::String(policy_id.to_string()),
        );
        if let Some(id) = inc_id {
            data.insert(
                "triggeredByIncidentId".to_string(),
                Value::String(id.to_string()),
            );
        }
        if let Some(id) = alert_id {
            data.insert(
                "triggeredByAlertId".to_string(),
                Value::String(id.to_string()),
            );
        }
        if let Some(user_id) = props.user_id.as_deref() {
            data.insert(
                "triggeredByUserId".to_string(),
                Value::String(user_id.to_string()),
            );
        }
        data.insert(
            "userNotificationEventType".to_string(),
            Value::String(event_type.to_string()),
        );

        let mut create_by = CreateBy::new(data, props.clone());
        // `status` and `statusMessage` are `serverOwned: Always` (`create: []`), so supply
        // their initial server-authored values via `server_set_columns` after caller RBAC checks.
        create_by
            .server_set_columns
            .insert("status".to_string(), Value::String("Scheduled".to_string()));
        create_by.server_set_columns.insert(
            "statusMessage".to_string(),
            Value::String("Paged via OneUptime AI tool.".to_string()),
        );

        let created = service
            .create_with(pg_table("OnCallDutyPolicyExecutionLog")?, create_by)
            .await
            .map_err(|e| format_db_error("page_on_call_policy", e))?;
        let log_id = row_uuid(&created.record, "_id")
            .ok_or_else(|| "page_on_call_policy did not return an execution log ID.".to_string())?;
        // When `OnCallDutyPolicyExecutionLog` hooks are registered on `PgService`,
        // `RunHooks::on_create_success` already tells the paging feed; only fall back to the
        // explicit relay when running without those hooks.
        if !service
            .hooks()
            .tables_with_own_hooks()
            .contains(&"OnCallDutyPolicyExecutionLog")
        {
            self.run_feed
                .tell_run(log_id, OnCallRunFeedNews::Created)
                .await;
        }
        Ok(json_outcome(
            json!({ "executionLogId": log_id.to_string(), "status": "Scheduled" }),
            1,
        ))
    }

    pub(super) async fn tool_add_security_case_note(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let case_id = arg_uuid(args, "securityCaseId")
            .ok_or_else(|| "securityCaseId (UUID) is required.".to_string())?;
        let note = arg_str(args, "note").ok_or_else(|| "note is required.".to_string())?;
        Self::require_accessible_record(
            &service,
            &props,
            "SecurityCase",
            case_id,
            &["_id"],
            "Security case",
        )
        .await?;

        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        data.insert(
            "securityCaseId".to_string(),
            Value::String(case_id.to_string()),
        );
        data.insert("note".to_string(), Value::String(note.to_string()));
        if let Some(user_id) = props.user_id.as_deref() {
            data.insert(
                "createdByUserId".to_string(),
                Value::String(user_id.to_string()),
            );
        }

        let created = service
            .create(pg_table("SecurityCaseNote")?, data, &props, Vec::new())
            .await
            .map_err(|e| format_db_error("add_security_case_note", e))?;
        let note_id = row_uuid(&created.record, "_id")
            .ok_or_else(|| "add_security_case_note did not return a note ID.".to_string())?;
        Ok(json_outcome(json!({ "noteId": note_id.to_string() }), 1))
    }

    /// Where an action runs as the writer's props, pinned to the caller's project; none
    /// without a writer.
    pub(super) fn writer_context(&self) -> Option<crate::setup_actions::SetupActionContext> {
        let writer = self.writer.as_ref()?;
        let mut props = writer.props.clone();
        props.tenant_id = Some(self.caller.project_id.to_string());
        Some(crate::setup_actions::SetupActionContext {
            project_id: self.caller.project_id,
            props,
            service: Arc::clone(&writer.service),
            pool: self.pool.clone(),
            language: None,
            planned: Vec::new(),
            billing_enabled: self.billing_enabled,
            products: self.products.clone(),
            public_origin: self.public_origin.clone(),
            plan_limits: self.plan_limits.clone(),
            // An MCP client's agent draws no card: what a card offers is said in words.
            is_outside_chat: true,
            run_feed: self.run_feed.clone(),
            code_tasks: self.code_tasks.clone(),
            enterprise_features: self.enterprise_features.clone(),
        })
    }

    /// Runs one of OneUptime AI's actions as the writer's props, with the toolbox's gates
    /// (`prepare`, `check_before_approval`, and `crate::setup_actions::execute`).
    pub(super) async fn run_setup_action(
        &self,
        action: &dyn crate::setup_actions::SetupAction,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let ctx = self
            .writer_context()
            .ok_or_else(|| TOOL_CREATES_NOT_WIRED_MESSAGE.to_string())?;
        let arguments = args.as_object().cloned().unwrap_or_default();
        let taken = crate::setup_actions::arguments_the_schema_takes(action, &arguments);
        let prepared = action.prepare(taken, &ctx).await;
        if let Some(refused) =
            crate::setup_actions::check_before_approval(action, &prepared.arguments, &ctx).await
        {
            return Ok(ToolExecutionOutcome {
                success: false,
                text: refused.text_for_llm,
                row_count: None,
                error_message: refused.error_message,
            });
        }
        let outcome = crate::setup_actions::execute(action, &prepared.arguments, &ctx).await;
        Ok(match outcome.result {
            Some(result) => ToolExecutionOutcome {
                success: true,
                text: result.text_for_llm,
                row_count: Some(result.row_count),
                error_message: None,
            },
            None => ToolExecutionOutcome {
                success: false,
                text: outcome.text_for_llm,
                row_count: None,
                error_message: outcome.error_message,
            },
        })
    }
}

#[cfg(test)]
#[path = "action_tools_tests.rs"]
mod coverage_tests;
