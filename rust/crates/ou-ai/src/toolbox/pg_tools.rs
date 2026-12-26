//! PostgreSQL read tool handlers on [`PgClickHouseToolExecutor`].

use super::*;
use crate::agentic::ToolExecutionOutcome;
use ou_db_pg::escape_like_literal;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

impl PgClickHouseToolExecutor {
    /// `lookup_context`: the project's services, its metrics' names or a signal's attribute keys,
    /// as `type` asks ([`crate::lookup_context`]), held to any viewer RBAC, telemetry scopes, and
    /// company AI chat privacy on this executor.
    pub(super) async fn tool_lookup_context(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let viewer = self
            .viewer_resource_access
            .as_ref()
            .map(|(service, props)| (service.as_ref(), props));
        crate::lookup_context::lookup_context(
            &self.pool,
            self.clickhouse.as_deref(),
            self.caller.project_id,
            args,
            crate::lookup_context::LookupContextAccess {
                viewer,
                telemetry_scopes: self.telemetry_scopes.as_ref(),
                reads_company_ai_chats: self.reads_company_ai_chats,
            },
        )
        .await
    }

    pub(super) async fn tool_query_monitors(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        if let Some((service, props)) = &self.viewer_resource_access {
            return self.viewer_query_monitors(service, props, args).await;
        }
        let limit = arg_limit(args, 25, 100);
        let id = arg_uuid(args, "monitorId").or_else(|| arg_uuid(args, "id"));
        let search = arg_str(args, "nameSearch")
            .or_else(|| arg_str(args, "query"))
            .map(|s| format!("%{}%", escape_like_literal(s)));
        let problems_only = args
            .get("problemsOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let rows = sqlx::query(
            r#"SELECT m."_id", m."name", m."monitorType", m."isAllProbesDisconnectedFromThisMonitor",
                      ms."name" AS "statusName", COALESCE(ms."isOperationalState", TRUE) AS "isOperational"
               FROM "Monitor" m
               LEFT JOIN "MonitorStatus" ms ON ms."_id" = m."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               WHERE m."projectId" = $1
                 AND m."deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR m."_id" = $2)
                 AND ($3::text IS NULL OR m."name" ILIKE $3 ESCAPE '\')
                 AND ($4 = FALSE OR COALESCE(ms."isOperationalState", TRUE) = FALSE)
               ORDER BY m."name" ASC
               LIMIT $5"#,
        )
        .bind(self.caller.project_id)
        .bind(id)
        .bind(&search)
        .bind(problems_only)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_monitors failed: {e}"))?;

        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "monitorType": r.try_get::<Option<String>, _>("monitorType").ok().flatten(),
                    "status": r.try_get::<Option<String>, _>("statusName").ok().flatten(),
                    "isOperational": r.try_get::<bool, _>("isOperational").unwrap_or(true),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "monitors": items, "count": n }), n))
    }

    pub(super) async fn tool_get_ai_investigation(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        if let Some((service, props)) = &self.viewer_resource_access {
            return self.viewer_get_ai_investigation(service, props, args).await;
        }
        let inv_id = arg_uuid(args, "investigationId").or_else(|| arg_uuid(args, "id"));
        let inc_id = arg_uuid(args, "incidentId");
        let alert_id = arg_uuid(args, "alertId");
        let row = sqlx::query(
            r#"SELECT "_id", "status", "analysisTldr", "errorMessage", "humanVerdict",
                      "startedAt", "completedAt", "createdAt"
               FROM "AIRun"
               WHERE "projectId" = $1
                 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" = $2)
                 AND ($3::uuid IS NULL OR "triggeredByIncidentId" = $3)
                 AND ($4::uuid IS NULL OR "triggeredByAlertId" = $4)
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .bind(inv_id)
        .bind(inc_id)
        .bind(alert_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("get_ai_investigation failed: {e}"))?;

        let Some(r) = row else {
            return Ok(json_outcome(json!({ "investigation": null }), 0));
        };
        let run_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let events = sqlx::query(
            r#"SELECT "eventType", "toolName", "resultSummary", "contentPayload", "createdAt"
               FROM "AIRunEvent"
               WHERE "aiRunId" = $1 AND "deletedAt" IS NULL
               ORDER BY "sequence" ASC, "createdAt" ASC
               LIMIT 50"#,
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("get_ai_investigation events failed: {e}"))?;
        let ev_json: Vec<Value> = events
            .iter()
            .map(|e| {
                json!({
                    "eventType": e.try_get::<Option<String>, _>("eventType").ok().flatten(),
                    "toolName": e.try_get::<Option<String>, _>("toolName").ok().flatten(),
                    "resultSummary": e.try_get::<Option<Value>, _>("resultSummary").ok().flatten(),
                    "contentPayload": e.try_get::<Option<Value>, _>("contentPayload").ok().flatten(),
                })
            })
            .collect();
        Ok(json_outcome(
            json!({
                "investigation": {
                    "id": run_id.to_string(),
                    "status": r.try_get::<Option<String>, _>("status").ok().flatten(),
                    "analysisTldr": r.try_get::<Option<String>, _>("analysisTldr").ok().flatten(),
                    "errorMessage": r.try_get::<Option<String>, _>("errorMessage").ok().flatten(),
                    "humanVerdict": r.try_get::<Option<String>, _>("humanVerdict").ok().flatten(),
                    "events": ev_json,
                }
            }),
            1,
        ))
    }

    pub(super) async fn tool_query_probes(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        if let Some((service, props)) = &self.viewer_resource_access {
            return self.viewer_query_probes(service, props, args).await;
        }
        let limit = arg_limit(args, 25, 100);
        let include_global = args
            .get("includeGlobalProbes")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "connectionStatus", "probeVersion", "isGlobalProbe", "lastAlive"
               FROM "Probe"
               WHERE "deletedAt" IS NULL
                 AND ("projectId" = $1 OR ($2 = TRUE AND "isGlobalProbe" = TRUE))
               ORDER BY "name" ASC
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(include_global)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_probes failed: {e}"))?;
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "connectionStatus": r.try_get::<Option<String>, _>("connectionStatus").ok().flatten(),
                    "probeVersion": r.try_get::<Option<String>, _>("probeVersion").ok().flatten(),
                    "isGlobalProbe": r.try_get::<Option<bool>, _>("isGlobalProbe").ok().flatten(),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "probes": items, "count": n }), n))
    }

    /// `who_is_told` and `get_setup_health`: who a monitor tells when it goes down, and the
    /// project's Setup Health, read as the viewer when `viewer_resource_access` is set, or as
    /// OneUptime for autonomous runs ([`crate::incidents_tool_reads`]).
    pub(super) async fn tool_incidents_read(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let props = self
            .viewer_resource_access
            .as_ref()
            .map(|(_, p)| p.clone())
            .unwrap_or_else(|| {
                crate::incidents_tool_reads::props_of_oneuptime(self.caller.project_id)
            });
        crate::incidents_tool_reads::run(
            self.incidents_tool_reader.clone(),
            self.caller.project_id,
            &props,
            tool_name,
            args,
        )
        .await
        .unwrap_or_else(|| Err(crate::incidents_tool_reads::NOT_READ_HERE.to_string()))
    }

    /// `find_code_for_exception`, `search_code`, and `read_code_file`, reading connected code
    /// repositories as the viewer when `viewer_resource_access` is set, or as OneUptime for
    /// autonomous runs ([`crate::code_reads`]), of those the run's AI rules name.
    pub(super) async fn tool_code_read(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let props = self
            .viewer_resource_access
            .as_ref()
            .map(|(_, p)| p.clone())
            .unwrap_or_else(|| {
                crate::incidents_tool_reads::props_of_oneuptime(self.caller.project_id)
            });
        let map = args.as_object().cloned().unwrap_or_default();
        crate::code_reads::run(
            self.repository_readers(),
            self.caller.project_id,
            &props,
            tool_name,
            &map,
        )
        .await
        .unwrap_or_else(|| Err(crate::code_reads::NO_CODE_READERS_MESSAGE.to_string()))
    }

    /// What a workflow can be made of (`crate::setup_actions::workflow`): the project's custom
    /// fields are read as the writer's props, and left out with no writer.
    pub(super) async fn tool_find_workflow_components(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let ctx = self.writer_context();
        let arguments = args.as_object().cloned().unwrap_or_default();
        let read =
            crate::setup_actions::workflow::find_workflow_components(&arguments, ctx.as_ref())
                .await?;
        Ok(ToolExecutionOutcome {
            success: true,
            text: read.text,
            row_count: Some(read.row_count),
            error_message: None,
            details: None,
        })
    }

    /// Whether a draft can be saved, and what the Builder would say of it
    /// (`crate::setup_actions::workflow`). It changes nothing.
    pub(super) fn tool_check_workflow_draft(args: &Value) -> ToolExecutionOutcome {
        let arguments = args.as_object().cloned().unwrap_or_default();
        let read = crate::setup_actions::workflow::check_workflow_draft_text(&arguments);
        ToolExecutionOutcome {
            success: true,
            text: read.text,
            row_count: Some(read.row_count),
            error_message: None,
            details: None,
        }
    }
}
