//! Agent command, cloud live read, mutation, and setup action handlers on [`PgClickHouseToolExecutor`].

use super::*;
use crate::agent_command::{self, AgentKind};
use crate::agentic::ToolExecutionOutcome;
use crate::command_switches;
use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::on_call_run_feed::OnCallRunFeedNews;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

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
        .unwrap_or_default();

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
        .unwrap_or_default();

        let runners = sqlx::query(
            r#"SELECT "_id", "name", "connectionStatus"
               FROM "Runner"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "connectionStatus" = 'connected'"#,
        )
        .bind(self.caller.project_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let k8s: Vec<Value> = k8s_rows
            .iter()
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

    pub(super) async fn tool_roll_back_change(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(change_id) = arg_str(args, "changeId") else {
            return Err("changeId is required.".to_string());
        };
        let reason = arg_str(args, "reason").unwrap_or("Rollback requested by remediation.");
        Ok(json_outcome(
            json!({
                "status": "planned",
                "changeId": change_id,
                "reason": reason,
                "synthesizedCommand": format!("kubectl rollout undo --change-id={change_id}"),
            }),
            1,
        ))
    }

    // --- PG Write Tools ---

    pub(super) async fn tool_create_incident(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let title = arg_str(args, "title").ok_or_else(|| "title is required.".to_string())?;
        let desc = arg_str(args, "description").unwrap_or("");
        let state_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentState" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("create_incident state lookup failed: {e}"))?
        .ok_or_else(|| "Project has no IncidentState configured.".to_string())?;
        let sev_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentSeverity" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("create_incident severity lookup failed: {e}"))?
        .ok_or_else(|| "Project has no IncidentSeverity configured.".to_string())?;
        let inc_id = Uuid::new_v4();
        let slug = format!("ai-inc-{}", inc_id.simple());
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", version, "projectId", title, description, slug, "currentIncidentStateId", "incidentSeverityId", "createdByUserId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(inc_id)
        .bind(self.caller.project_id)
        .bind(title)
        .bind(desc)
        .bind(slug)
        .bind(state_id)
        .bind(sev_id)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("create_incident insert failed: {e}"))?;
        Ok(json_outcome(
            json!({ "incidentId": inc_id.to_string(), "title": title }),
            1,
        ))
    }

    pub(super) async fn tool_transition_incident(
        &self,
        args: &Value,
        acknowledge: bool,
    ) -> Result<ToolExecutionOutcome, String> {
        let inc_id = arg_uuid(args, "incidentId")
            .ok_or_else(|| "incidentId (UUID) is required.".to_string())?;
        let col = if acknowledge {
            "isAcknowledgedState"
        } else {
            "isResolvedState"
        };
        let sql = format!(
            r#"SELECT "_id" FROM "IncidentState" WHERE "projectId" = $1 AND "{col}" = TRUE AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
        );
        let state_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.caller.project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("transition_incident state lookup failed: {e}"))?
            .ok_or_else(|| format!("No target IncidentState ({col}) configured."))?;
        let res = sqlx::query(
            r#"UPDATE "Incident" SET "currentIncidentStateId" = $1, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(state_id)
        .bind(inc_id)
        .bind(self.caller.project_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("transition_incident update failed: {e}"))?;
        if res.rows_affected() == 0 {
            return Err("Incident not found in project.".to_string());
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
        let title = arg_str(args, "title").ok_or_else(|| "title is required.".to_string())?;
        let desc = arg_str(args, "description").unwrap_or("");
        let state_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertState" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("create_alert state lookup failed: {e}"))?
        .ok_or_else(|| "Project has no AlertState configured.".to_string())?;
        let sev_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertSeverity" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("create_alert severity lookup failed: {e}"))?
        .ok_or_else(|| "Project has no AlertSeverity configured.".to_string())?;
        let alert_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", version, "projectId", title, description, "currentAlertStateId", "alertSeverityId", "createdByUserId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(alert_id)
        .bind(self.caller.project_id)
        .bind(title)
        .bind(desc)
        .bind(state_id)
        .bind(sev_id)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("create_alert insert failed: {e}"))?;
        Ok(json_outcome(
            json!({ "alertId": alert_id.to_string(), "title": title }),
            1,
        ))
    }

    pub(super) async fn tool_transition_alert(
        &self,
        args: &Value,
        acknowledge: bool,
    ) -> Result<ToolExecutionOutcome, String> {
        let alert_id =
            arg_uuid(args, "alertId").ok_or_else(|| "alertId (UUID) is required.".to_string())?;
        let col = if acknowledge {
            "isAcknowledgedState"
        } else {
            "isResolvedState"
        };
        let sql = format!(
            r#"SELECT "_id" FROM "AlertState" WHERE "projectId" = $1 AND "{col}" = TRUE AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#
        );
        let state_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.caller.project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("transition_alert state lookup failed: {e}"))?
            .ok_or_else(|| format!("No target AlertState ({col}) configured."))?;
        let res = sqlx::query(
            r#"UPDATE "Alert" SET "currentAlertStateId" = $1, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(state_id)
        .bind(alert_id)
        .bind(self.caller.project_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("transition_alert update failed: {e}"))?;
        if res.rows_affected() == 0 {
            return Err("Alert not found in project.".to_string());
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
        let inc_id = arg_uuid(args, "incidentId")
            .ok_or_else(|| "incidentId (UUID) is required.".to_string())?;
        let note = arg_str(args, "note").ok_or_else(|| "note is required.".to_string())?;
        let note_id = Uuid::new_v4();
        let table = if public_note {
            "IncidentPublicNote"
        } else {
            "IncidentInternalNote"
        };
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", version, "projectId", "incidentId", note, "createdByUserId", "postedAt")
               VALUES ($1, 1, $2, $3, $4, $5, NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(note_id)
            .bind(self.caller.project_id)
            .bind(inc_id)
            .bind(note)
            .bind(self.caller.user_id)
            .execute(&self.pool)
            .await
            .map_err(|e| format!("create incident note failed: {e}"))?;
        Ok(json_outcome(
            json!({ "noteId": note_id.to_string(), "public": public_note }),
            1,
        ))
    }

    pub(super) async fn tool_create_alert_note(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let alert_id =
            arg_uuid(args, "alertId").ok_or_else(|| "alertId (UUID) is required.".to_string())?;
        let note = arg_str(args, "note").ok_or_else(|| "note is required.".to_string())?;
        let note_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AlertInternalNote" ("_id", version, "projectId", "alertId", note, "createdByUserId", "postedAt")
               VALUES ($1, 1, $2, $3, $4, $5, NOW())"#,
        )
        .bind(note_id)
        .bind(self.caller.project_id)
        .bind(alert_id)
        .bind(note)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("create_alert_note failed: {e}"))?;
        Ok(json_outcome(json!({ "noteId": note_id.to_string() }), 1))
    }

    pub(super) async fn tool_change_incident_severity(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let inc_id = arg_uuid(args, "incidentId")
            .ok_or_else(|| "incidentId (UUID) is required.".to_string())?;
        let sev_name =
            arg_str(args, "severityName").ok_or_else(|| "severityName is required.".to_string())?;
        let sev_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentSeverity" WHERE "projectId" = $1 AND LOWER("name") = LOWER($2) AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .bind(sev_name)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("change_incident_severity lookup failed: {e}"))?
        .ok_or_else(|| format!("Incident severity '{sev_name}' not found."))?;
        sqlx::query(
            r#"UPDATE "Incident" SET "incidentSeverityId" = $1, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(sev_id)
        .bind(inc_id)
        .bind(self.caller.project_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("change_incident_severity update failed: {e}"))?;
        Ok(json_outcome(
            json!({ "incidentId": inc_id.to_string(), "severityId": sev_id.to_string() }),
            1,
        ))
    }

    pub(super) async fn tool_start_investigation(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let inc_id = arg_uuid(args, "incidentId");
        let alert_id = arg_uuid(args, "alertId");
        if inc_id.is_none() && alert_id.is_none() {
            return Err("incidentId or alertId is required.".to_string());
        }
        let run_id = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "runType", "status", "attemptCount", "handedBackCount",
                   "triggeredByIncidentId", "triggeredByAlertId", "userId"
               )
               VALUES ($1, $2, $2, 1, $3, 'Investigation', 'Queued', 0, 0, $4, $5, $6)"#,
        )
        .bind(run_id)
        .bind(now)
        .bind(self.caller.project_id)
        .bind(inc_id)
        .bind(alert_id)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("start_investigation failed: {e}"))?;
        Ok(json_outcome(
            json!({ "runId": run_id.to_string(), "status": "Queued" }),
            1,
        ))
    }

    pub(super) async fn tool_run_runbook(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let runbook_id = arg_uuid(args, "runbookId")
            .ok_or_else(|| "runbookId (UUID) is required.".to_string())?;
        let inc_id = arg_uuid(args, "incidentId");
        let exec_id = crate::remediation::start_runbook_execution_in_pg(
            &self.pool,
            self.caller.project_id,
            runbook_id,
            inc_id,
            None,
            "AI",
            self.caller.user_id,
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
        let policy_id = arg_uuid(args, "onCallDutyPolicyId")
            .ok_or_else(|| "onCallDutyPolicyId (UUID) is required.".to_string())?;
        let inc_id = arg_uuid(args, "incidentId");
        let log_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
                   "_id", version, "projectId", "onCallDutyPolicyId",
                   "triggeredByIncidentId", "triggeredByUserId", status, "statusMessage",
                   "userNotificationEventType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, 'Scheduled', 'Paged via OneUptime AI tool.', 'IncidentCreated')"#,
        )
        .bind(log_id)
        .bind(self.caller.project_id)
        .bind(policy_id)
        .bind(inc_id)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("page_on_call_policy failed: {e}"))?;
        self.run_feed
            .tell_run(log_id, OnCallRunFeedNews::Created)
            .await;
        Ok(json_outcome(
            json!({ "executionLogId": log_id.to_string(), "status": "Scheduled" }),
            1,
        ))
    }

    pub(super) async fn tool_add_security_case_note(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let case_id = arg_uuid(args, "securityCaseId")
            .ok_or_else(|| "securityCaseId (UUID) is required.".to_string())?;
        let note = arg_str(args, "note").ok_or_else(|| "note is required.".to_string())?;
        let note_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCaseNote" ("_id", version, "projectId", "securityCaseId", note, "createdByUserId")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(note_id)
        .bind(self.caller.project_id)
        .bind(case_id)
        .bind(note)
        .bind(self.caller.user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("add_security_case_note failed: {e}"))?;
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
            billing_enabled: false,
            products: None,
            public_origin: None,
            plan_limits: crate::setup_actions::plan_limits::PlanLimits::default(),
            // An MCP client's agent draws no card: what a card offers is said in words.
            is_outside_chat: true,
        })
    }

    /// Runs one of OneUptime AI's actions as the writer's props, with the toolbox's gates
    /// (`prepare`, `check`, and `crate::setup_actions::execute`).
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
        if let Some(refusal) = action.check(&prepared.arguments, &ctx).await {
            return Ok(ToolExecutionOutcome {
                success: false,
                text: refusal.told_model.clone(),
                row_count: None,
                error_message: Some(refusal.told_model),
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
