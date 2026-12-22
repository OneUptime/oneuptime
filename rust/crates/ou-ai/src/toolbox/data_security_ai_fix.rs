//! Data Security AI Code-Fix tool handler (`fix_data_security_issue_with_ai`) on
//! [`PgClickHouseToolExecutor`].
//!
//! Delegates to [`crate::code_task::CodeTaskApiState`] starters (`enqueue_telemetry_leak_fix`,
//! `enqueue_infrastructure_fix`, `start_data_security_issue_fix`) when wired, and always
//! creates a Runner-claimable [`CodeFixTaskType`] (`FixSensitiveDataInTelemetry`,
//! `FixInfrastructureCode`, or `CodeRequest`) with populated `taskContext`.

use super::action_tools::{format_db_error, opt_arg_uuid, pg_select, pg_table, row_str, row_uuid};
use super::*;
use crate::agentic::ToolExecutionOutcome;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

const SENSITIVE_DATA_IN_TELEMETRY: &str = "sensitive-data-in-telemetry";
const SECRETS_IN_TELEMETRY: &str = "secrets-in-telemetry";
const TELEMETRY_SESSION_REPLAYS: &str = "Session Replays";

struct StoreTelemetryContext {
    store_name: String,
    store_kind: String,
    telemetry_owner: Option<(&'static str, Uuid, String)>,
}

struct DataSecurityIssueSummary<'a> {
    issue_id: Uuid,
    issue_title: &'a str,
    check_id: &'a str,
    severity: &'a str,
    evidence: &'a str,
    data_store_id: Option<Uuid>,
    is_group_infra_fix: bool,
}

struct EnqueueFixRunRequest<'a> {
    service: &'a ou_db_pg::PgService,
    props: &'a InteractionProps,
    root_props: &'a InteractionProps,
    issue_id: Uuid,
    issue_title: &'a str,
    resolved_repo_id: Uuid,
    spec: FixTaskSpec,
}

struct FixTaskSpec {
    task_type: CodeFixTaskType,
    task_context: Map<String, Value>,
    request_message: String,
}

impl PgClickHouseToolExecutor {
    /// Resolves optional DataStore metadata and telemetry leak owner (`Service` or
    /// `RumApplication`) for a Data Security issue.
    async fn resolve_data_security_store_context(
        &self,
        data_store_id: Option<Uuid>,
        check_id: &str,
    ) -> StoreTelemetryContext {
        let mut ctx = StoreTelemetryContext {
            store_name: String::new(),
            store_kind: String::new(),
            telemetry_owner: None,
        };
        let Some(sid) = data_store_id else {
            return ctx;
        };
        let Ok(Some(store_row)) = sqlx::query(
            r#"SELECT "name", "kind", "serviceId", "storeKey" FROM "DataStore"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(sid)
        .bind(self.caller.project_id)
        .fetch_optional(&self.pool)
        .await
        else {
            return ctx;
        };
        ctx.store_name = store_row.try_get("name").unwrap_or_default();
        ctx.store_kind = store_row.try_get("kind").unwrap_or_default();
        let is_telemetry_check =
            matches!(check_id, SENSITIVE_DATA_IN_TELEMETRY | SECRETS_IN_TELEMETRY);
        if !is_telemetry_check {
            return ctx;
        }
        let is_service_kind = matches!(
            ctx.store_kind.as_str(),
            "Logs" | "Traces" | "Exceptions" | "AI Conversations" | "Metrics"
        );
        if is_service_kind {
            if let Ok(Some(service_id)) = store_row.try_get::<Option<Uuid>, _>("serviceId") {
                let name: String = sqlx::query_scalar(
                    r#"SELECT "name" FROM "Service"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(service_id)
                .bind(self.caller.project_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
                ctx.telemetry_owner = Some(("Service", service_id, name));
            }
        } else if ctx.store_kind == TELEMETRY_SESSION_REPLAYS {
            let store_key: String = store_row.try_get("storeKey").unwrap_or_default();
            if let Some(app_id) = store_key
                .split(':')
                .find_map(|part| Uuid::parse_str(part).ok())
            {
                let name: String = sqlx::query_scalar(
                    r#"SELECT "name" FROM "RumApplication"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(app_id)
                .bind(self.caller.project_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
                ctx.telemetry_owner = Some(("RumApplication", app_id, name));
            }
        }
        ctx
    }

    /// Checks for an active (non-terminal) `CodeFix` `AIRun` already queued for this issue
    /// or its telemetry owner in the target repository.
    async fn find_existing_data_security_fix_run(
        &self,
        issue_id: Uuid,
        resolved_repo_id: Uuid,
        telemetry_owner: Option<&(&'static str, Uuid, String)>,
    ) -> Result<Option<Uuid>, String> {
        let existing_run: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AIRun"
               WHERE "projectId" = $1 AND "triggeredByDataSecurityIssueId" = $2
                 AND "runType" = 'CodeFix' AND "deletedAt" IS NULL
                 AND status NOT IN ('Completed', 'Error', 'Cancelled', 'Stale')
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .bind(issue_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("fix_data_security_issue_with_ai dedupe check failed: {e}"))?;
        if existing_run.is_some() {
            return Ok(existing_run);
        }
        let Some((_, owner_id, _)) = telemetry_owner else {
            return Ok(None);
        };
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "AIRun"
               WHERE "projectId" = $1
                 AND "runType" = 'CodeFix'
                 AND "codeFixTaskType" = 'FixSensitiveDataInTelemetry'
                 AND "codeRepositoryId" = $2
                 AND status NOT IN ('Completed', 'Error', 'Cancelled', 'Stale')
                 AND "deletedAt" IS NULL
                 AND LOWER(COALESCE("taskContext"->'telemetryLeakFix'->>'serviceId', '')) = $3
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(self.caller.project_id)
        .bind(resolved_repo_id)
        .bind(owner_id.to_string().to_lowercase())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("fix_data_security_issue_with_ai telemetry dedupe check failed: {e}"))
    }

    /// Launches a deduplicated `CodeFix` `AIRun` for a `DataSecurityIssue` after checking
    /// issue and repository update permissions through `PgService`.
    pub(super) async fn tool_fix_data_security_issue_with_ai(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let issue_id = arg_uuid(args, "dataSecurityIssueId")
            .ok_or_else(|| "dataSecurityIssueId (UUID) is required.".to_string())?;
        let repo_id = opt_arg_uuid(args, "codeRepositoryId")?;

        let issue_select = pg_select(&[
            "_id",
            "title",
            "status",
            "checkId",
            "checkGroup",
            "evidence",
            "severity",
            "dataStoreId",
            "codeFixTaskId",
        ]);
        let issue = service
            .find_one_updatable_by_id(
                pg_table("DataSecurityIssue")?,
                issue_id,
                &issue_select,
                &props,
            )
            .await
            .map_err(|e| format_db_error("fix_data_security_issue_with_ai", e))?
            .ok_or_else(|| {
                "Data Security issue not found (or you do not have permission to edit it)."
                    .to_string()
            })?;

        let (resolved_repo_id, org, repo_name, _, _) = self
            .resolve_updatable_code_repository(&service, &props, repo_id)
            .await?;

        let issue_title = row_str(&issue, "title")
            .unwrap_or("Data Security issue")
            .to_string();
        let check_id = row_str(&issue, "checkId").unwrap_or("").to_string();
        let evidence = row_str(&issue, "evidence").unwrap_or("").to_string();
        let severity = row_str(&issue, "severity").unwrap_or("").to_string();
        let data_store_id = row_uuid(&issue, "dataStoreId");

        let store_ctx = self
            .resolve_data_security_store_context(data_store_id, &check_id)
            .await;

        if let Some(existing_id) = self
            .find_existing_data_security_fix_run(
                issue_id,
                resolved_repo_id,
                store_ctx.telemetry_owner.as_ref(),
            )
            .await?
        {
            return Ok(json_outcome(
                json!({
                    "runId": existing_id.to_string(),
                    "dataSecurityIssueId": issue_id.to_string(),
                    "codeRepositoryId": resolved_repo_id.to_string(),
                    "status": "AlreadyQueued",
                }),
                1,
            ));
        }

        let spec = build_fix_task_spec(
            &DataSecurityIssueSummary {
                issue_id,
                issue_title: &issue_title,
                check_id: &check_id,
                severity: &severity,
                evidence: &evidence,
                data_store_id,
                is_group_infra_fix: args.get("groupFix").and_then(Value::as_bool) == Some(true),
            },
            &store_ctx,
        );
        let task_type = spec.task_type;

        let mut root_props = InteractionProps::root();
        root_props.tenant_id = Some(self.caller.project_id.to_string());

        let run_id = self
            .enqueue_data_security_fix_run(EnqueueFixRunRequest {
                service: &service,
                props: &props,
                root_props: &root_props,
                issue_id,
                issue_title: &issue_title,
                resolved_repo_id,
                spec,
            })
            .await?;

        let mut issue_patch = Map::new();
        issue_patch.insert(
            "codeFixTaskId".to_string(),
            Value::String(run_id.to_string()),
        );
        service
            .update_one_by_id(
                pg_table("DataSecurityIssue")?,
                issue_id,
                issue_patch,
                None,
                &root_props,
            )
            .await
            .map_err(|e| format_db_error("fix_data_security_issue_with_ai", e))?;

        Ok(json_outcome(
            json!({
                "runId": run_id.to_string(),
                "dataSecurityIssueId": issue_id.to_string(),
                "codeRepositoryId": resolved_repo_id.to_string(),
                "codeFixTaskType": task_type.as_str(),
                "repository": format!("{org}/{repo_name}"),
                "status": "Queued",
            }),
            1,
        ))
    }

    async fn enqueue_data_security_fix_run(
        &self,
        req: EnqueueFixRunRequest<'_>,
    ) -> Result<Uuid, String> {
        let EnqueueFixRunRequest {
            service,
            props,
            root_props,
            issue_id,
            issue_title,
            resolved_repo_id,
            spec,
        } = req;
        let FixTaskSpec {
            task_type,
            task_context,
            request_message,
        } = spec;
        if let Some(code_tasks) = &self.code_tasks {
            if let Some(blocker) = code_tasks
                .gate_blocker(props, self.caller.project_id, Some(resolved_repo_id), true)
                .await
            {
                return Err(blocker.message);
            }
            let (id, _) = match task_type {
                CodeFixTaskType::FixSensitiveDataInTelemetry => code_tasks
                    .enqueue_telemetry_leak_fix(
                        props,
                        self.caller.project_id,
                        resolved_repo_id,
                        task_context,
                    )
                    .await
                    .map_err(|e| format_db_error("fix_data_security_issue_with_ai", e))?,
                CodeFixTaskType::FixInfrastructureCode => code_tasks
                    .enqueue_infrastructure_fix(
                        props,
                        self.caller.project_id,
                        resolved_repo_id,
                        task_context,
                        None,
                    )
                    .await
                    .map_err(|e| format_db_error("fix_data_security_issue_with_ai", e))?,
                _ => code_tasks
                    .start_data_security_issue_fix(
                        props,
                        self.caller.project_id,
                        resolved_repo_id,
                        issue_id,
                        &request_message,
                    )
                    .await
                    .map_err(|e| format_db_error("fix_data_security_issue_with_ai", e))?,
            };
            if task_type != CodeFixTaskType::CodeRequest {
                let mut run_patch = Map::new();
                run_patch.insert(
                    "triggeredByDataSecurityIssueId".to_string(),
                    Value::String(issue_id.to_string()),
                );
                if let Err(error) = service
                    .update_one_by_id(pg_table("AIRun")?, id, run_patch, None, root_props)
                    .await
                {
                    tracing::warn!(
                        %id,
                        %issue_id,
                        %error,
                        "fix_data_security_issue_with_ai: could not stamp triggeredByDataSecurityIssueId"
                    );
                }
            }
            return Ok(id);
        }

        if !crate::code_fix::subject_run::is_ai_enabled(&self.pool, self.caller.project_id)
            .await
            .map_err(|e| format_db_error("fix_data_security_issue_with_ai", e))?
        {
            return Err(
                "OneUptime AI is disabled for this project; enable AI before starting a Code Fix."
                    .to_string(),
            );
        }

        let mut run_data = Map::new();
        run_data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        run_data.insert("runType".to_string(), Value::String("CodeFix".to_string()));
        run_data.insert("status".to_string(), Value::String("Queued".to_string()));
        run_data.insert("attemptCount".to_string(), json!(0));
        run_data.insert("handedBackCount".to_string(), json!(0));
        run_data.insert(
            "codeFixTaskType".to_string(),
            Value::String(task_type.as_str().to_string()),
        );
        run_data.insert("taskContext".to_string(), Value::Object(task_context));
        run_data.insert(
            "codeRepositoryId".to_string(),
            Value::String(resolved_repo_id.to_string()),
        );
        run_data.insert(
            "triggeredByDataSecurityIssueId".to_string(),
            Value::String(issue_id.to_string()),
        );
        run_data.insert(
            "title".to_string(),
            Value::String(format!("Fix Data Security issue: {issue_title}")),
        );
        if let Some(uid) = props.user_id.as_deref() {
            run_data.insert("userId".to_string(), Value::String(uid.to_string()));
        }
        let created = service
            .create(pg_table("AIRun")?, run_data, root_props, Vec::new())
            .await
            .map_err(|e| format_db_error("fix_data_security_issue_with_ai", e))?;
        row_uuid(&created.record, "_id")
            .ok_or_else(|| "fix_data_security_issue_with_ai did not return a run ID.".to_string())
    }
}

fn build_fix_task_spec(
    issue: &DataSecurityIssueSummary<'_>,
    store_ctx: &StoreTelemetryContext,
) -> FixTaskSpec {
    let mut request_parts = vec![format!("Fix Data Security issue: {}", issue.issue_title)];
    if !issue.check_id.is_empty() {
        request_parts.push(format!("Check: {}", issue.check_id));
    }
    if !issue.severity.is_empty() {
        request_parts.push(format!("Severity: {}", issue.severity));
    }
    if !store_ctx.store_name.is_empty() {
        request_parts.push(format!(
            "Data store: {} ({})",
            store_ctx.store_name, store_ctx.store_kind
        ));
    }
    if !issue.evidence.is_empty() {
        request_parts.push(format!("Evidence: {}", issue.evidence));
    }
    let request_message = request_parts.join("\n");

    let (task_type, task_context) =
        if let Some((owner_kind, owner_id, owner_name)) = store_ctx.telemetry_owner.as_ref() {
            let mut ctx = Map::new();
            ctx.insert(
                "telemetryLeakFix".to_string(),
                json!({
                    "ownerKind": owner_kind,
                    "serviceId": owner_id.to_string(),
                    "serviceName": owner_name,
                    "issueIds": [issue.issue_id.to_string()],
                    "hasSecrets": issue.check_id == SECRETS_IN_TELEMETRY,
                    "request": request_message,
                }),
            );
            (CodeFixTaskType::FixSensitiveDataInTelemetry, ctx)
        } else if issue.is_group_infra_fix {
            let mut ctx = Map::new();
            ctx.insert(
                "infrastructureFix".to_string(),
                json!({
                    "issueIds": [issue.issue_id.to_string()],
                    "dataStoreId": issue.data_store_id.map(|id| id.to_string()),
                    "request": request_message,
                }),
            );
            (CodeFixTaskType::FixInfrastructureCode, ctx)
        } else {
            let mut ctx = Map::new();
            ctx.insert(
                "request".to_string(),
                json!({ "message": request_message, "context": [] }),
            );
            (CodeFixTaskType::CodeRequest, ctx)
        };

    FixTaskSpec {
        task_type,
        task_context,
        request_message,
    }
}

#[cfg(test)]
#[path = "data_security_ai_fix_tests.rs"]
mod tests;
