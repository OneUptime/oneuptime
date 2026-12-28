//! HTTP routes for Data Security Issue & Issue Group AI actions (Node's `DataSecurityAPI.ts`
//! at `9d77202ce4e`):
//! - `POST /data-security-issue/:id/analysis`
//! - `POST /data-security-issue/:id/explain`
//! - `POST /data-security-issue/:id/code-fix`
//! - `POST /data-security-issue/:id/fix-plan`
//! - `POST /data-security-issue/:id/fix-with-ai`
//! - `POST /data-security-issue-group/:id/fix-plan`
//! - `POST /data-security-issue-group/:id/fix`

use super::ai::analysis::analyze_for_person;
use super::ai::reader::{read as read_analysis, read_issue, to_markdown, view_for};
use super::code_fix::{fix_issue_with_ai, read_issue_code_fix};
use super::group_fix::{GroupFixDesk, GroupFixPart, RunGroupFixOptions};
use super::issue_groups::{CodeFixState, IssueGroups};
use super::telemetry::leak_fix::{plan_for_issue, TelemetryLeakFixDeps};
use crate::security_data::{
    DS_FIX_WITH_AI, DS_GROUP_FIX, DS_GROUP_FIX_PLAN, DS_READ_ISSUES, DS_READ_ISSUES_BY_KEY,
    DS_WORK_ISSUES,
};
use crate::served_route::route;
use crate::state::PlatformDomainState;
use axum::routing::post;
use axum::Router;
use ou_db_pg::DbError;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const INVALID_ID_MESSAGE: &str = "Invalid ID.";

/// All 7 Issue & Issue Group AI routes, to nest under `/api`.
pub(crate) fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route("/data-security-issue/{id}/analysis", post(issue_analysis))
        .route("/data-security-issue/{id}/explain", post(issue_explain))
        .route("/data-security-issue/{id}/code-fix", post(issue_code_fix))
        .route("/data-security-issue/{id}/fix-plan", post(issue_fix_plan))
        .route(
            "/data-security-issue/{id}/fix-with-ai",
            post(issue_fix_with_ai),
        )
        .route(
            "/data-security-issue-group/{id}/fix-plan",
            post(group_fix_plan),
        )
        .route("/data-security-issue-group/{id}/fix", post(group_fix))
}

route!(
    /// `POST /api/data-security-issue/:id/analysis` (`DataSecurityAPI.issueAnalysis`).
    issue_analysis,
    DS_READ_ISSUES_BY_KEY,
    |call| {
        let issue_id = call.path_id(INVALID_ID_MESSAGE)?;
        let analysis = read_analysis(
            &call.service,
            &call.pool,
            call.project_id,
            issue_id,
            &call.props,
        )
        .await?;
        let group = if analysis.is_some() {
            let fix_state = CodeFixState {
                service: &call.service,
                pool: &call.pool,
            };
            let groups = IssueGroups {
                service: &call.service,
                pool: &call.pool,
                fix_state: &fix_state,
            };
            groups
                .for_issue(call.project_id, issue_id, &call.props, call.now)
                .await?
        } else {
            None
        };
        Ok(json!({
            "analysis": analysis.map(|v| v.to_json()),
            "group": group,
        }))
    }
);

route!(
    /// `POST /api/data-security-issue/:id/explain` (`DataSecurityAPI.explainIssue`).
    issue_explain,
    DS_READ_ISSUES,
    |call| {
        let issue_id = call.path_id(INVALID_ID_MESSAGE)?;
        let data_store_id = read_issue(&call.service, call.project_id, issue_id, &call.props)
            .await
            .ok_or_else(|| DbError::NotFound("Issue not found.".to_string()))?;
        let Some(llm) = call.project_llm.as_deref() else {
            return Err(DbError::BadData(
                "OneUptime AI is not available on this server.".to_string(),
            ));
        };
        let force = call.body.get("force").and_then(Value::as_bool) == Some(true);
        let user_id = call
            .props
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id.trim()).ok());
        let (stored, is_new) = analyze_for_person(
            &call.service,
            &call.pool,
            llm,
            call.code_tasks.as_deref(),
            call.project_id,
            issue_id,
            user_id,
            force,
            call.now,
        )
        .await?;
        let view = view_for(
            &call.service,
            call.project_id,
            data_store_id,
            &stored,
            &call.props,
        )
        .await;
        let markdown = to_markdown(&view);
        let fix_state = CodeFixState {
            service: &call.service,
            pool: &call.pool,
        };
        let groups = IssueGroups {
            service: &call.service,
            pool: &call.pool,
            fix_state: &fix_state,
        };
        let group = groups
            .for_issue(call.project_id, issue_id, &call.props, call.now)
            .await?;
        Ok(json!({
            "markdown": markdown,
            "analysis": view.to_json(),
            "isNew": is_new,
            "group": group,
        }))
    }
);

route!(
    /// `POST /api/data-security-issue/:id/code-fix` (`DataSecurityAPI.issueCodeFix`).
    issue_code_fix,
    DS_READ_ISSUES,
    |call| {
        let issue_id = call.path_id(INVALID_ID_MESSAGE)?;
        read_issue_code_fix(
            &call.service,
            &call.pool,
            call.code_tasks.as_deref(),
            call.project_id,
            issue_id,
            &call.props,
        )
        .await
    }
);

route!(
    /// `POST /api/data-security-issue/:id/fix-plan` (`DataSecurityAPI.issueFixPlan`).
    issue_fix_plan,
    DS_WORK_ISSUES,
    |call| {
        let issue_id = call.path_id(INVALID_ID_MESSAGE)?;
        let deps = TelemetryLeakFixDeps {
            service: &call.service,
            pool: &call.pool,
            clickhouse: call.clickhouse.as_ref(),
            code_tasks: call.code_tasks.as_deref(),
            dashboard: &call.dashboard,
            encryption_secret: &call.secrets.0,
            now: call.now,
        };
        let (result, _) = plan_for_issue(&deps, call.project_id, issue_id, &call.props).await?;
        Ok(result)
    }
);

route!(
    /// `POST /api/data-security-issue/:id/fix-with-ai` (`DataSecurityAPI.fixIssueWithAi`).
    issue_fix_with_ai,
    DS_FIX_WITH_AI,
    |call| {
        let issue_id = call.path_id(INVALID_ID_MESSAGE)?;
        let code_repository_id = call.body.get("codeRepositoryId").and_then(Value::as_str);
        let expected_plan_fingerprint = call
            .body
            .get("expectedPlanFingerprint")
            .and_then(Value::as_str);
        let deps = TelemetryLeakFixDeps {
            service: &call.service,
            pool: &call.pool,
            clickhouse: call.clickhouse.as_ref(),
            code_tasks: call.code_tasks.as_deref(),
            dashboard: &call.dashboard,
            encryption_secret: &call.secrets.0,
            now: call.now,
        };
        fix_issue_with_ai(
            &deps,
            call.project_id,
            issue_id,
            &call.props,
            code_repository_id,
            expected_plan_fingerprint,
        )
        .await
    }
);

route!(
    /// `POST /api/data-security-issue-group/:id/fix-plan` (`DataSecurityAPI.issueGroupFixPlan`).
    group_fix_plan,
    DS_GROUP_FIX_PLAN,
    |call| {
        let desk = GroupFixDesk {
            service: &call.service,
            pool: &call.pool,
            code_tasks: call.code_tasks.as_deref(),
            clouds: call.clouds.as_deref(),
            dashboard: &call.dashboard,
            secrets: (&call.secrets.0, call.secrets.1.as_deref()),
            now: call.now,
        };
        let plan = desk.plan(call.project_id, &call.id, &call.props).await?;
        serde_json::to_value(plan).map_err(|e| DbError::Database(e.to_string()))
    }
);

route!(
    /// `POST /api/data-security-issue-group/:id/fix` (`DataSecurityAPI.fixIssueGroup`).
    group_fix,
    DS_GROUP_FIX,
    |call| {
        let desk = GroupFixDesk {
            service: &call.service,
            pool: &call.pool,
            code_tasks: call.code_tasks.as_deref(),
            clouds: call.clouds.as_deref(),
            dashboard: &call.dashboard,
            secrets: (&call.secrets.0, call.secrets.1.as_deref()),
            now: call.now,
        };
        let include_data_store_ids: Vec<String> = call
            .body
            .get("includeDataStoreIds")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let parts: Option<Vec<GroupFixPart>> =
            call.body.get("parts").and_then(Value::as_array).map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter_map(|p| match p {
                        "PullRequest" => Some(GroupFixPart::PullRequest),
                        "Cloud" => Some(GroupFixPart::Cloud),
                        _ => None,
                    })
                    .collect()
            });
        let options = RunGroupFixOptions {
            code_repository_id: call.body.get("codeRepositoryId").and_then(Value::as_str),
            include_data_store_ids,
            parts,
            expected_plan_fingerprint: call
                .body
                .get("expectedPlanFingerprint")
                .and_then(Value::as_str),
            ..RunGroupFixOptions::default()
        };
        let result = desk
            .run(call.project_id, &call.id, &call.props, &options)
            .await?;
        serde_json::to_value(result).map_err(|e| DbError::Database(e.to_string()))
    }
);
