//! PostgreSQL read tool handlers on [`PgClickHouseToolExecutor`].

use super::*;
use crate::agentic::ToolExecutionOutcome;
use chrono::Utc;
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

impl PgClickHouseToolExecutor {
    /// `lookup_context`: the project's services, its metrics' names or a signal's attribute keys,
    /// as `type` asks ([`crate::lookup_context`]).
    pub(super) async fn tool_lookup_context(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        crate::lookup_context::lookup_context(
            &self.pool,
            self.clickhouse.as_deref(),
            self.caller.project_id,
            args,
        )
        .await
    }

    pub(super) async fn tool_query_incidents(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 20, 100);
        let id = arg_uuid(args, "incidentId").or_else(|| arg_uuid(args, "id"));
        let search = arg_str(args, "searchText")
            .or_else(|| arg_str(args, "query"))
            .map(|s| format!("%{s}%"));
        let state_filter = arg_str(args, "state").map(|s| format!("%{s}%"));

        let rows = sqlx::query(
            r#"SELECT i."_id", i."title", i."description", i."rootCause", i."createdAt",
                      i."incidentNumberWithPrefix",
                      s."name" AS "stateName", COALESCE(s."isResolvedState", FALSE) AS "isResolved",
                      sev."name" AS "severityName"
               FROM "Incident" i
               LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
               WHERE i."projectId" = $1
                 AND i."deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR i."_id" = $2)
                 AND ($3::text IS NULL OR i."title" ILIKE $3 OR COALESCE(i."description", '') ILIKE $3 OR COALESCE(i."rootCause", '') ILIKE $3)
                 AND ($4::text IS NULL OR s."name" ILIKE $4)
                 AND ($6::uuid IS NULL OR COALESCE(i."isPrivate", FALSE) = FALSE OR i."_id" = $6)
               ORDER BY i."createdAt" DESC
               LIMIT $5"#,
        )
        .bind(self.caller.project_id)
        .bind(id)
        .bind(&search)
        .bind(&state_filter)
        .bind(limit)
        .bind(self.caller.shared_report_of)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_incidents failed: {e}"))?;

        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "incidentNumber": r.try_get::<Option<String>, _>("incidentNumberWithPrefix").ok().flatten(),
                    "title": r.try_get::<Option<String>, _>("title").ok().flatten(),
                    "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                    "rootCause": r.try_get::<Option<String>, _>("rootCause").ok().flatten(),
                    "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                    "isResolved": r.try_get::<bool, _>("isResolved").unwrap_or(false),
                    "severity": r.try_get::<Option<String>, _>("severityName").ok().flatten(),
                    "createdAt": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "incidents": items, "count": n }), n))
    }

    /// Refuses a private incident or alert a shared report must not tell of
    /// ([`ToolCallerContext::shared_report_of`]).
    pub(super) async fn leave_out_private(
        &self,
        sql: &'static str,
        id: Uuid,
    ) -> Result<(), String> {
        if self
            .caller
            .shared_report_of
            .is_none_or(|subject| subject == id)
        {
            return Ok(());
        }
        let is_private: Option<bool> = sqlx::query_scalar(sql)
            .bind(id)
            .bind(self.caller.project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| format!("could not read who may see that record: {error}"))?;
        if is_private == Some(true) {
            return Err("That record is private, so it is left out of this report.".to_string());
        }
        Ok(())
    }

    pub(super) async fn tool_incident_timeline(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(inc_id) = arg_uuid(args, "incidentId").or_else(|| arg_uuid(args, "id")) else {
            return Err("incidentId (UUID) is required.".to_string());
        };
        self.leave_out_private(r#"SELECT COALESCE("isPrivate", FALSE) FROM "Incident" WHERE "_id" = $1 AND "projectId" = $2"#, inc_id)
            .await?;
        let limit = arg_limit(args, 50, 200);
        let states = sqlx::query(
            r#"SELECT t."_id", t."createdAt", s."name" AS "stateName", t."rootCause"
               FROM "IncidentStateTimeline" t
               LEFT JOIN "IncidentState" s ON s."_id" = t."incidentStateId"
               WHERE t."projectId" = $1 AND t."incidentId" = $2 AND t."deletedAt" IS NULL
               ORDER BY t."createdAt" ASC
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(inc_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("get_incident_timeline states failed: {e}"))?;

        let feeds = sqlx::query(
            r#"SELECT "_id", "createdAt", "incidentFeedEventType", "feedInfoInMarkdown"
               FROM "IncidentFeed"
               WHERE "projectId" = $1 AND "incidentId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(inc_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("get_incident_timeline feed failed: {e}"))?;

        let mut events = Vec::new();
        for r in &states {
            events.push(json!({
                "kind": "stateChange",
                "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                "at": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                "rootCause": r.try_get::<Option<String>, _>("rootCause").ok().flatten(),
            }));
        }
        for r in &feeds {
            events.push(json!({
                "kind": "feed",
                "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                "at": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                "eventType": r.try_get::<Option<String>, _>("incidentFeedEventType").ok().flatten(),
                "markdown": r.try_get::<Option<String>, _>("feedInfoInMarkdown").ok().flatten(),
            }));
        }
        let n = events.len();
        Ok(json_outcome(
            json!({ "incidentId": inc_id.to_string(), "timeline": events, "count": n }),
            n,
        ))
    }

    pub(super) async fn tool_query_alerts(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 20, 100);
        let id = arg_uuid(args, "alertId").or_else(|| arg_uuid(args, "id"));
        let search = arg_str(args, "searchText")
            .or_else(|| arg_str(args, "query"))
            .map(|s| format!("%{s}%"));
        let state_filter = arg_str(args, "state").map(|s| format!("%{s}%"));

        let rows = sqlx::query(
            r#"SELECT a."_id", a."title", a."description", a."rootCause", a."createdAt",
                      a."alertNumberWithPrefix", a."monitorId",
                      s."name" AS "stateName", COALESCE(s."isResolvedState", FALSE) AS "isResolved",
                      sev."name" AS "severityName"
               FROM "Alert" a
               LEFT JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
               LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
               WHERE a."projectId" = $1
                 AND a."deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR a."_id" = $2)
                 AND ($3::text IS NULL OR a."title" ILIKE $3 OR COALESCE(a."description", '') ILIKE $3 OR COALESCE(a."rootCause", '') ILIKE $3)
                 AND ($4::text IS NULL OR s."name" ILIKE $4)
                 AND ($6::uuid IS NULL OR COALESCE(a."isPrivate", FALSE) = FALSE OR a."_id" = $6)
               ORDER BY a."createdAt" DESC
               LIMIT $5"#,
        )
        .bind(self.caller.project_id)
        .bind(id)
        .bind(&search)
        .bind(&state_filter)
        .bind(limit)
        .bind(self.caller.shared_report_of)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_alerts failed: {e}"))?;

        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "alertNumber": r.try_get::<Option<String>, _>("alertNumberWithPrefix").ok().flatten(),
                    "title": r.try_get::<Option<String>, _>("title").ok().flatten(),
                    "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                    "rootCause": r.try_get::<Option<String>, _>("rootCause").ok().flatten(),
                    "monitorId": r.try_get::<Option<Uuid>, _>("monitorId").ok().flatten().map(|u| u.to_string()),
                    "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                    "isResolved": r.try_get::<bool, _>("isResolved").unwrap_or(false),
                    "severity": r.try_get::<Option<String>, _>("severityName").ok().flatten(),
                    "createdAt": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "alerts": items, "count": n }), n))
    }

    pub(super) async fn tool_alert_timeline(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(alert_id) = arg_uuid(args, "alertId").or_else(|| arg_uuid(args, "id")) else {
            return Err("alertId (UUID) is required.".to_string());
        };
        self.leave_out_private(r#"SELECT COALESCE("isPrivate", FALSE) FROM "Alert" WHERE "_id" = $1 AND "projectId" = $2"#, alert_id)
            .await?;
        let limit = arg_limit(args, 50, 200);
        let states = sqlx::query(
            r#"SELECT t."_id", t."createdAt", s."name" AS "stateName", t."rootCause"
               FROM "AlertStateTimeline" t
               LEFT JOIN "AlertState" s ON s."_id" = t."alertStateId"
               WHERE t."projectId" = $1 AND t."alertId" = $2 AND t."deletedAt" IS NULL
               ORDER BY t."createdAt" ASC
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(alert_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("get_alert_timeline states failed: {e}"))?;

        let feeds = sqlx::query(
            r#"SELECT "_id", "createdAt", "alertFeedEventType", "feedInfoInMarkdown"
               FROM "AlertFeed"
               WHERE "projectId" = $1 AND "alertId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(alert_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("get_alert_timeline feed failed: {e}"))?;

        let mut events = Vec::new();
        for r in &states {
            events.push(json!({
                "kind": "stateChange",
                "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                "at": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                "rootCause": r.try_get::<Option<String>, _>("rootCause").ok().flatten(),
            }));
        }
        for r in &feeds {
            events.push(json!({
                "kind": "feed",
                "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                "at": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                "eventType": r.try_get::<Option<String>, _>("alertFeedEventType").ok().flatten(),
                "markdown": r.try_get::<Option<String>, _>("feedInfoInMarkdown").ok().flatten(),
            }));
        }
        let n = events.len();
        Ok(json_outcome(
            json!({ "alertId": alert_id.to_string(), "timeline": events, "count": n }),
            n,
        ))
    }

    pub(super) async fn tool_query_monitors(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let id = arg_uuid(args, "monitorId").or_else(|| arg_uuid(args, "id"));
        let search = arg_str(args, "nameSearch")
            .or_else(|| arg_str(args, "query"))
            .map(|s| format!("%{s}%"));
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
                 AND ($3::text IS NULL OR m."name" ILIKE $3)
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

    pub(super) async fn tool_query_slos(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "description", "targetPercentage", "sloStatus",
                      "currentCompliancePercentage", "remainingErrorBudgetPercentage"
               FROM "ServiceLevelObjective"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $2"#,
        )
        .bind(self.caller.project_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_slos failed: {e}"))?;
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                    "status": r.try_get::<Option<String>, _>("sloStatus").ok().flatten(),
                    "targetPercentage": r.try_get::<Option<f64>, _>("targetPercentage").ok().flatten(),
                    "currentCompliancePercentage": r.try_get::<Option<f64>, _>("currentCompliancePercentage").ok().flatten(),
                    "remainingErrorBudgetPercentage": r.try_get::<Option<f64>, _>("remainingErrorBudgetPercentage").ok().flatten(),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "slos": items, "count": n }), n))
    }

    pub(super) async fn tool_top_exceptions(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 20, 100);
        let include_resolved = args
            .get("includeResolved")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rows = sqlx::query(
            r#"SELECT "_id", "exceptionType", "message", "occurrenceCount",
                      "firstSeenAt", "lastSeenAt", "isResolved"
               FROM "TelemetryException"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ($2 = TRUE OR COALESCE("isResolved", FALSE) = FALSE)
               ORDER BY "occurrenceCount" DESC NULLS LAST, "lastSeenAt" DESC NULLS LAST
               LIMIT $3"#,
        )
        .bind(self.caller.project_id)
        .bind(include_resolved)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("top_exceptions failed: {e}"))?;

        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "exceptionType": r.try_get::<Option<String>, _>("exceptionType").ok().flatten(),
                    "message": r.try_get::<Option<String>, _>("message").ok().flatten(),
                    "occurrenceCount": r.try_get::<Option<i64>, _>("occurrenceCount").ok().flatten(),
                    "isResolved": r.try_get::<Option<bool>, _>("isResolved").ok().flatten(),
                    "lastSeenAt": r.try_get::<Option<chrono::DateTime<Utc>>, _>("lastSeenAt").ok().flatten().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "exceptions": items, "count": n }), n))
    }

    pub(super) async fn tool_query_telemetry_resources(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let resource_type = arg_str(args, "resourceType").unwrap_or("");
        let tables: &[(&str, &str)] = &[
            ("Host", "Host"),
            ("KubernetesCluster", "KubernetesCluster"),
            ("DockerHost", "DockerHost"),
            ("PodmanHost", "PodmanHost"),
            ("DockerSwarmCluster", "DockerSwarmCluster"),
            ("ProxmoxCluster", "ProxmoxCluster"),
            ("VMwareVCenter", "VMwareVCenter"),
            ("CephCluster", "CephCluster"),
            ("OpenStackCloud", "OpenStackCloud"),
            ("XcpNgPool", "XcpNgPool"),
            ("DatabaseServer", "DatabaseServer"),
            ("CloudResource", "CloudResource"),
            ("NetworkDevice", "NetworkDevice"),
            ("StorageArray", "StorageArray"),
            ("ServerlessFunction", "ServerlessFunction"),
            ("IoTFleet", "IoTFleet"),
        ];
        let mut results = Vec::new();
        for &(kind, table) in tables {
            if !resource_type.is_empty() && !kind.eq_ignore_ascii_case(resource_type) {
                continue;
            }
            let sql = format!(
                r#"SELECT "_id", "name" FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT $2"#
            );
            if let Ok(rows) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(self.caller.project_id)
                .bind(limit)
                .fetch_all(&self.pool)
                .await
            {
                for r in rows {
                    results.push(json!({
                        "resourceType": kind,
                        "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                        "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    }));
                }
            }
        }
        let n = results.len();
        Ok(json_outcome(json!({ "resources": results, "count": n }), n))
    }

    pub(super) async fn tool_query_ai_insights(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 20, 100);
        let rows = sqlx::query(
            r#"SELECT "_id", "title", "insightType", "status", "severity", "summary", "createdAt"
               FROM "AIInsight"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $2"#,
        )
        .bind(self.caller.project_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("query_ai_insights failed: {e}"))?;
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "title": r.try_get::<Option<String>, _>("title").ok().flatten(),
                    "insightType": r.try_get::<Option<String>, _>("insightType").ok().flatten(),
                    "status": r.try_get::<Option<String>, _>("status").ok().flatten(),
                    "severity": r.try_get::<Option<String>, _>("severity").ok().flatten(),
                    "summary": r.try_get::<Option<String>, _>("summary").ok().flatten(),
                    "createdAt": r.try_get::<chrono::DateTime<Utc>, _>("createdAt").ok().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "insights": items, "count": n }), n))
    }

    pub(super) async fn tool_get_ai_investigation(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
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
        .unwrap_or_default();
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

    pub(super) async fn tool_simple_table_query(
        &self,
        table: &str,
        columns: &[&str],
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let col_sql: Vec<String> = columns
            .iter()
            .map(|c| format!(r#""{c}"::text AS "{c}""#))
            .collect();
        let sql = format!(
            r#"SELECT {} FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT $2"#,
            col_sql.join(", ")
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.caller.project_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("query on {table} failed: {e}"))?;

        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                let mut obj = Map::new();
                for &c in columns {
                    let val = r.try_get::<Option<String>, _>(c).ok().flatten();
                    let key = if c == "_id" { "id" } else { c };
                    obj.insert(
                        key.to_string(),
                        val.map(Value::String).unwrap_or(Value::Null),
                    );
                }
                Value::Object(obj)
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "rows": items, "count": n }), n))
    }

    pub(super) async fn tool_query_probes(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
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
    /// project's Setup Health, as OneUptime reads them for the run
    /// ([`crate::incidents_tool_reads`]).
    pub(super) async fn tool_incidents_read(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let props = crate::incidents_tool_reads::props_of_oneuptime(self.caller.project_id);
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

    pub(super) async fn tool_data_observability(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let table_query = arg_str(args, "table").unwrap_or("");
        let pattern = format!("%{table_query}%");
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "qualifiedName", "assetType", "lastUpdatedAt"
               FROM "DataAsset"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ("name" ILIKE $2 OR COALESCE("qualifiedName", '') ILIKE $2)
               LIMIT 20"#,
        )
        .bind(self.caller.project_id)
        .bind(&pattern)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let assets: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").ok().flatten(),
                    "qualifiedName": r.try_get::<Option<String>, _>("qualifiedName").ok().flatten(),
                    "assetType": r.try_get::<Option<String>, _>("assetType").ok().flatten(),
                    "lastUpdatedAt": r.try_get::<Option<chrono::DateTime<Utc>>, _>("lastUpdatedAt").ok().flatten().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
        let n = assets.len();
        Ok(json_outcome(
            json!({ "tool": tool_name, "table": table_query, "assets": assets, "count": n }),
            n,
        ))
    }

    /// `find_code_for_exception`, `search_code`, and `read_code_file`, reading connected code
    /// repositories as OneUptime for the run ([`crate::code_reads`]).
    pub(super) async fn tool_code_read(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let props = crate::incidents_tool_reads::props_of_oneuptime(self.caller.project_id);
        let map = args.as_object().cloned().unwrap_or_default();
        crate::code_reads::run(
            self.code_readers.clone(),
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
        }
    }

    pub(super) fn tool_draft_data_security_rule(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let sentence = arg_str(args, "sentence").unwrap_or("");
        let kind = if sentence.to_ascii_lowercase().contains("region")
            || sentence.to_ascii_lowercase().contains("eu")
        {
            "residency"
        } else if sentence.to_ascii_lowercase().contains("owner") {
            "owner"
        } else {
            "label"
        };
        Ok(json_outcome(
            json!({
                "draft": {
                    "kind": kind,
                    "sentence": sentence,
                    "name": format!("Draft {kind} rule"),
                }
            }),
            1,
        ))
    }

    pub(super) fn tool_help_navigation(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let query = arg_str(args, "query")
            .or_else(|| arg_str(args, "page"))
            .or_else(|| arg_str(args, "place"))
            .unwrap_or("");
        let pages = [
            ("incidents", "/dashboard/{projectId}/incidents", "Incidents"),
            ("alerts", "/dashboard/{projectId}/alerts", "Alerts"),
            ("monitors", "/dashboard/{projectId}/monitors", "Monitors"),
            ("logs", "/dashboard/{projectId}/logs", "Logs"),
            ("traces", "/dashboard/{projectId}/traces", "Traces"),
            ("metrics", "/dashboard/{projectId}/metrics", "Metrics"),
            (
                "on-call",
                "/dashboard/{projectId}/on-call-duty",
                "On-Call Duty",
            ),
            (
                "status-pages",
                "/dashboard/{projectId}/status-pages",
                "Status Pages",
            ),
            ("runbooks", "/dashboard/{projectId}/runbooks", "Runbooks"),
            ("workflows", "/dashboard/{projectId}/workflows", "Workflows"),
            ("ai", "/dashboard/{projectId}/settings/ai", "AI Settings"),
        ];
        let lower = query.to_ascii_lowercase();
        let pid = self.caller.project_id.to_string();
        let matches: Vec<Value> = pages
            .iter()
            .filter(|(k, _, title)| {
                lower.is_empty()
                    || k.contains(&lower)
                    || title.to_ascii_lowercase().contains(&lower)
            })
            .map(|(k, path, title)| {
                json!({
                    "key": k,
                    "title": title,
                    "path": path.replace("{projectId}", &pid),
                })
            })
            .collect();
        let n = matches.len();
        Ok(json_outcome(
            json!({ "tool": tool_name, "query": query, "results": matches }),
            n,
        ))
    }

    // --- ClickHouse Query Tools ---
}
