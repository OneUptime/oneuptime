//! Agent command, cloud live read, mutation, and setup action handlers on [`PgClickHouseToolExecutor`].

use super::*;
use crate::agent_command::{self, AgentKind};
use crate::agentic::ToolExecutionOutcome;
use crate::command_switches;
use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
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

impl PgClickHouseToolExecutor {
    pub(super) async fn tool_list_command_targets(&self) -> Result<ToolExecutionOutcome, String> {
        if let Some(reach) = &self.command_reach {
            let (targets, count) = reach.targets();
            return Ok(json_outcome(targets, count));
        }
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
        let mut timeout_in_ms = args.get("timeoutInMs").and_then(Value::as_i64);
        if let Some(reach) = &self.command_reach {
            reach.check_cluster(cluster_id)?;
            timeout_in_ms = reach.time_for_command(timeout_in_ms, Utc::now())?;
        } else if let Some((service, props)) = &self.viewer_resource_access {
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
                ai_run_id: self.caller.ai_run_id,
                suggestion_id: None,
                timeout_in_ms,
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
        let mut resource_type = arg_str(args, "resourceType").unwrap_or("").to_string();
        if let Some(reach) = &self.command_reach {
            resource_type = reach.type_of_resource(resource_id)?.to_string();
        } else if let Some((service, props)) = &self.viewer_resource_access {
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
        let mut timeout_in_ms = args.get("timeoutInMs").and_then(Value::as_i64);
        if let Some(reach) = &self.command_reach {
            timeout_in_ms = reach.time_for_command(timeout_in_ms, Utc::now())?;
        }
        let enqueued = enqueue_resource_command_job(
            &self.pool,
            EnqueueResourceCommandJobRequest {
                project_id: self.caller.project_id,
                resource_type,
                resource_id,
                command: command.to_string(),
                origin: "AiInvestigation".to_string(),
                ai_run_id: self.caller.ai_run_id,
                suggestion_id: None,
                timeout_in_ms,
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

    /// Where an action runs as the writer's props, pinned to the caller's project; none
    /// without a writer.
    pub(super) fn writer_context(&self) -> Option<crate::setup_actions::SetupActionContext> {
        let writer = self.writer.as_ref()?;
        let mut props = writer.props.clone();
        props.tenant_id = Some(self.caller.project_id.to_string());
        Some(crate::setup_actions::SetupActionContext {
            project_id: self.caller.project_id,
            conversation: None,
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
            code_tasks: self.code_tasks.clone(),
            enterprise_features: self.enterprise_features.clone(),
            page: None,
            project_llm: None,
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
