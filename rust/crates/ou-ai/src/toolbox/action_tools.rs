//! Agent command, cloud live read, mutation, and setup action handlers on [`PgClickHouseToolExecutor`].

use super::*;
use crate::agent_command::{NoEvidence, Place, ReadCommand};
use crate::agentic::ToolExecutionOutcome;
use crate::command_switches;
use crate::evidence_for_viewer::resource_table;
use crate::judged_command::JudgedCommand;
use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, Row};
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
    resource_table(resource_type)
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
            let (targets, count) = reach.targets(&self.run_shared);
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
                let id = r.try_get::<Uuid, _>("clusterId").unwrap_or_default();
                let name = r.try_get::<Option<String>, _>("name").ok().flatten();
                let mut target = json!({
                    "kind": "Kubectl",
                    "clusterId": id.to_string(),
                    "name": name,
                    "agentId": r.try_get::<Uuid, _>("agentId").map(|u| u.to_string()).unwrap_or_default(),
                    "agentVersion": r.try_get::<Option<String>, _>("agentVersion").ok().flatten(),
                });
                if self.run_shared.waited_in_vain_ms(id).is_some() {
                    target["access"] = json!(Place::cluster(id, name).unreachable_note());
                }
                target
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
                let id = r.try_get::<Uuid, _>("resourceId").unwrap_or_default();
                let resource_type = r.try_get::<Option<String>, _>("resourceType").ok().flatten();
                let mut target = json!({
                    "kind": "ResourceCommand",
                    "resourceType": resource_type,
                    "resourceId": id.to_string(),
                    "resourceIdentifier": r.try_get::<Option<String>, _>("resourceIdentifier").ok().flatten(),
                    "agentId": r.try_get::<Uuid, _>("agentId").map(|u| u.to_string()).unwrap_or_default(),
                });
                let kind = resource_type
                    .as_deref()
                    .and_then(ou_resource_policy::AiResourceType::parse);
                if let Some(kind) = kind {
                    target["programs"] = json!(kind.info().programs);
                    if self.run_shared.waited_in_vain_ms(id).is_some() {
                        let place = Place::resource(kind, id, None);
                        target["access"] = json!(place.unreachable_note());
                    }
                }
                target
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
        if let Some(reach) = &self.command_reach {
            reach.check_cluster(cluster_id)?;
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
        let name = self.name_in("KubernetesCluster", cluster_id).await?;
        let name = name.ok_or("clusterId is not one of the clusters OneUptime AI may inspect. Use list_command_targets.")?;
        let place = Place::cluster(cluster_id, name);
        let ran = match place.judge(command) {
            Ok(judged) => self.run_there(&place, command, args, &judged).await,
            Err(refused) => Err(refused),
        };
        Ok(ran.unwrap_or_else(ToolExecutionOutcome::from))
    }

    pub(super) async fn tool_run_infrastructure_command(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        const NOT_THERE: &str =
            "Infrastructure resource not found or you do not have access to it.";
        let Some(resource_id) = arg_uuid(args, "resourceId") else {
            return Err("resourceId (UUID) is required.".to_string());
        };
        let Some(command) = arg_str(args, "command") else {
            return Err("command is required.".to_string());
        };
        let kind = match (&self.command_reach, arg_str(args, "resourceType")) {
            // It is of the type it is of, whatever the model said.
            (Some(reach), _) => {
                ou_resource_policy::AiResourceType::parse(reach.type_of_resource(resource_id)?)
            }
            (None, Some(kind)) => ou_resource_policy::AiResourceType::parse(kind),
            (None, None) => self.kind_its_agent_serves(resource_id).await?,
        };
        let Some((kind, table)) =
            kind.and_then(|kind| Some((kind, ai_resource_type_table(kind.info().wire_name)?)))
        else {
            return Err(NOT_THERE.to_string());
        };
        if let Some((service, props)) = &self.viewer_resource_access {
            let readable = self
                .viewer_filter_readable_ids(service, props, table, &[resource_id])
                .await?;
            if !readable.contains(&resource_id) {
                return Err(NOT_THERE.to_string());
            }
        }
        let name = self.name_in(table, resource_id).await?;
        let place = Place::resource(kind, resource_id, name.ok_or(NOT_THERE)?);
        let ran = match place.judge(command) {
            // A cloud account's reads run here, on the server, through its read-only connection.
            Ok(_) if crate::cloud_live_read::is_cloud_server_read(kind, command) => {
                self.cloud_live_read(kind, resource_id, &place, command)
                    .await
            }
            Ok(judged) => self.run_there(&place, command, args, &judged).await,
            Err(refused) => Err(refused),
        };
        Ok(ran.unwrap_or_else(ToolExecutionOutcome::from))
    }

    /// Has the agent of `place` run `command`, which `judged` reads.
    async fn run_there(
        &self,
        place: &Place,
        command: &str,
        args: &Value,
        judged: &JudgedCommand,
    ) -> Result<ToolExecutionOutcome, NoEvidence> {
        let command = ReadCommand {
            pool: &self.pool,
            run: &self.run_shared,
            project_id: self.caller.project_id,
            ai_run_id: self.caller.ai_run_id,
            place,
            command,
            // A model may write a whole number as 30000.0.
            timeout_ms: args
                .get("timeoutInMs")
                .and_then(Value::as_f64)
                .map(|ms| ms as i64),
        };
        command.run(judged).await
    }

    /// The name of the row `id` of `table` in the project, which may have none; none when the
    /// project has no such row.
    async fn name_in(
        &self,
        table: &'static str,
        id: Uuid,
    ) -> Result<Option<Option<String>>, String> {
        sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "name" FROM "{table}" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
        )))
        .bind(id)
        .bind(self.caller.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("failed to read where the command runs: {e}"))
    }

    /// The kind of the resource `id`, as its AI agent says it; none without an agent.
    async fn kind_its_agent_serves(
        &self,
        id: Uuid,
    ) -> Result<Option<ou_resource_policy::AiResourceType>, String> {
        let kind: Option<String> = sqlx::query_scalar(
            r#"SELECT "resourceType" FROM "ResourceAiAgent"
               WHERE "projectId" = $1 AND "resourceId" = $2 AND "deletedAt" IS NULL
               ORDER BY ("connectionStatus" = 'connected') DESC, "lastAliveAt" DESC NULLS LAST
               LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("failed to look up Resource AI agent: {e}"))?;
        Ok(kind
            .as_deref()
            .and_then(ou_resource_policy::AiResourceType::parse))
    }

    /// One live read of the cloud account `place`, run on the server through its read-only
    /// connection (Node's `runCloudLiveRead`), its answer framed as the cloud's data.
    async fn cloud_live_read(
        &self,
        kind: ou_resource_policy::AiResourceType,
        cloud_account_id: Uuid,
        place: &Place,
        command: &str,
    ) -> Result<ToolExecutionOutcome, NoEvidence> {
        let project_id = self.caller.project_id;
        let refused = |reason: String| place.no_live_read(Some(&reason));
        assert_project_ai_enabled(&self.pool, project_id)
            .await
            .map_err(refused)?;
        let run = self.caller.ai_run_id;
        let switch = command_switches::needed(&self.pool, project_id, INVESTIGATION_ORIGIN, run)
            .await
            .map_err(refused)?;
        let wire_name = kind.info().wire_name;
        command_switches::check_resource(
            &self.pool,
            project_id,
            wire_name,
            cloud_account_id,
            switch,
        )
        .await
        .map_err(refused)?;
        let reader = self.cloud_live_reader.clone();
        let Some(reader) = reader.or_else(crate::cloud_live_read::installed_cloud_live_reader)
        else {
            return Err(refused(
                "this server does not read cloud accounts live".to_string(),
            ));
        };
        let read = reader
            .read(crate::cloud_live_read::CloudLiveReadRequest {
                project_id,
                resource_type: kind,
                cloud_account_id,
                command: command.to_string(),
            })
            .await;
        place.live_read(&self.run_shared, read)
    }

    /// Reads on in a long output the model was shown the first page of (Node's
    /// `ToolOutputPager.buildReadTool`).
    pub(super) fn tool_read_tool_output(&self, args: &Value) -> ToolExecutionOutcome {
        let nothing = Map::new();
        self.run_shared
            .read_output(args.as_object().unwrap_or(&nothing))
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
            enterprise_features: self.enterprise_features.clone(),
            page: None,
            project_llm: None,
            records_seen: None,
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
                details: None,
            });
        }
        let outcome = crate::setup_actions::execute(action, &prepared.arguments, &ctx).await;
        Ok(match outcome.result {
            Some(result) => ToolExecutionOutcome {
                success: true,
                text: result.text_for_llm,
                row_count: Some(result.row_count),
                error_message: None,
                details: None,
            },
            None => ToolExecutionOutcome {
                success: false,
                text: outcome.text_for_llm,
                row_count: None,
                error_message: outcome.error_message,
                details: None,
            },
        })
    }
}

#[cfg(test)]
#[path = "action_tools_tests.rs"]
mod coverage_tests;
