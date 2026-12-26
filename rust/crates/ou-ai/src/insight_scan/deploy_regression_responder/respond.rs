//! Deploy regression response orchestration, revert PR creation, and comment posting.

use super::super::change_rollback::{
    propose_kubernetes_rollback, read_change_by_id, read_sibling_changes,
    KubernetesRollbackProposalResult, KubernetesRollbackProposalStatus,
};
use super::super::clickhouse_time;
use super::super::rum_ux::interactive_read_settings;
use super::super::store::{STATUS_ACTION_REQUIRED, STATUS_FIX_OPENED};
use super::compose::*;
use super::*;
use crate::change_code::{is_previous_deploy_of, parse_repository_address, ChangeCodeFields};
use crate::closed_loop::held_levels::held_at_manual;
use crate::code_fix::telemetry_ai_fix::active_task_id_for_insight;
use crate::code_fix::telemetry_ai_routing::open_pull_request_cap_allows;
use crate::code_host_commits::{CodeHostCommitReader, CodeHostCommits};
use crate::code_task::context::MAX_NOTE_LENGTH;
use crate::code_task::present::utf16_prefix;
use crate::code_task::readiness::{resolve_by_name, ResolvableRepository};
use crate::code_task::{assert_can_start, start_task, CodeTaskApiState, StartedTask, TurnLinks};
use crate::governance::untrusted_line;
use crate::production_review::composer::text::format_duration;
use crate::production_review::host::{
    GitHubReviewedRepository, ProductionReviewHost, ProductionReviewHosts, ReviewedRepository,
};
use crate::production_review::report::{
    posting as resolve_review_posting, ProductionReviewPosting, ProductionReviewPullRequestContent,
};
use crate::recent_changes::{ChangeFields, RecordedChange};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::AtomicCacheBackend;
use ou_code_host::github::binding::is_installation_bound_to_project;
use ou_code_host::hosts::types::{
    CodeHostCommitRange, CodeHostCommitSummary, CodeHostPullRequestSummary,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_ch::{ChParamType, ClickHouseClient, Statement};
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Respond automatically to a `DeployRegression` insight during `AIInsight:ScanForInsights`
/// (`DeployRegressionResponder.respond`). Never throws/fails the scanner loop.
#[allow(clippy::too_many_arguments)]
pub async fn respond_to_deploy_regression(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    code_tasks: Option<&CodeTaskApiState>,
    cache: Option<&dyn AtomicCacheBackend>,
    project_id: Uuid,
    insight_id: Uuid,
    project_enable_ai: bool,
    project_enable_insight_fix_tasks: bool,
    now: DateTime<Utc>,
) -> DeployRegressionResponseResult {
    if !project_enable_ai {
        tracing::debug!(
            insight_id = %insight_id,
            "DeployRegressionResponder: skipping insight — AI is disabled for the project"
        );
        return DeployRegressionResponseResult::default();
    }

    let Some(mut insight) = load_insight(pool, project_id, insight_id)
        .await
        .ok()
        .flatten()
    else {
        return DeployRegressionResponseResult::default();
    };
    let Some(evidence) = parse_deploy_regression_evidence(insight.evidence.as_ref()) else {
        return DeployRegressionResponseResult::default();
    };
    if evidence.change_id.trim().is_empty() {
        return DeployRegressionResponseResult::default();
    }

    let existing_response = evidence.response.clone();

    let deploy_context = resolve_deploy_context(clickhouse, project_id, &insight, &evidence).await;
    let repository = resolve_repository(
        pool,
        project_id,
        &deploy_context.fields,
        insight.service_name.as_deref(),
    )
    .await;
    let repository_full_name = repository.as_ref().map(LoadedRepository::full_name);

    // 1. Resolve offending PR(s) via CodeHostCommits.
    let pr_resolution = resolve_offending_pull_requests(
        code_tasks,
        project_id,
        repository.as_ref(),
        &deploy_context,
    )
    .await;

    // 2. Propose K8s rollback when the deploy corresponds to a K8s rollout;
    //    otherwise offer one-click (or opt-in auto) Git revert PR creation.
    let rollback_reason = if !evidence.reasons.is_empty() {
        let joined = evidence
            .reasons
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ");
        format!("Deploy regression detected: {joined}.")
    } else {
        "Deploy regression detected after this rollout.".to_string()
    };

    let rollback_result = match propose_kubernetes_rollback(
        pool,
        clickhouse,
        code_tasks,
        project_id,
        &evidence.change_id,
        Some(insight.id),
        Some(&rollback_reason),
        Some("Deploy regression rollback"),
        true,
        now,
    )
    .await
    {
        Ok(res) => res,
        Err(error) => {
            tracing::error!(
                insight_id = %insight.id,
                error = %error,
                "DeployRegressionResponder: propose_kubernetes_rollback failed"
            );
            KubernetesRollbackProposalResult {
                status: KubernetesRollbackProposalStatus::Refused,
                suggestion_id: None,
                ai_run_id: None,
                target: None,
                cluster_name: None,
                command: None,
                git_ops_warning: None,
                refusal: Some(error),
            }
        }
    };

    let kubernetes_rollback = to_rollback_evidence(&rollback_result);
    let rollback_suggestion_id = if matches!(
        rollback_result.status,
        KubernetesRollbackProposalStatus::Proposed
            | KubernetesRollbackProposalStatus::AlreadyProposed
    ) {
        rollback_result.suggestion_id
    } else {
        None
    };

    let mut git_revert: Option<RevertProposalEvidence> = None;
    let mut fix_ai_run_id: Option<Uuid> = None;

    if rollback_result.status == KubernetesRollbackProposalStatus::NotKubernetesRollout {
        let (proposal, queued_run_id) = handle_non_kubernetes_revert(
            pool,
            code_tasks,
            cache,
            project_id,
            project_enable_insight_fix_tasks,
            &insight,
            &evidence,
            existing_response.as_ref(),
            repository.as_ref(),
            repository_full_name.as_deref(),
            &deploy_context,
            &pr_resolution,
        )
        .await;
        git_revert = Some(proposal);
        fix_ai_run_id = queued_run_id;
    }

    // 3. Post production-regression alert comment(s) on offending PR(s).
    let (commented_pull_requests, comment_skip_reason) = post_offending_pull_request_comments(
        code_tasks,
        cache,
        project_id,
        &insight,
        &evidence,
        existing_response.as_ref(),
        repository.as_ref(),
        deploy_context.commit_sha.as_deref(),
        &pr_resolution.offending_pull_requests,
        Some(&kubernetes_rollback),
        git_revert.as_ref(),
        now,
    )
    .await;

    let response = DeployRegressionResponseEvidence {
        responded_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        commit_sha: deploy_context.commit_sha.clone(),
        previous_commit_sha: deploy_context.previous_commit_sha.clone(),
        compare_status: pr_resolution.compare_status,
        code_repository_id: repository.as_ref().map(|r| r.id.to_string()),
        repository_full_name,
        offending_pull_requests: pr_resolution.offending_pull_requests,
        commented_pull_requests,
        comment_skip_reason,
        kubernetes_rollback: Some(kubernetes_rollback),
        git_revert,
    };

    persist_response_evidence(pool, &mut insight, &evidence, &response).await;

    DeployRegressionResponseResult {
        response: Some(response),
        fix_ai_run_id,
        rollback_suggestion_id,
    }
}

/// Human-triggered one-click Git revert PR creation
/// (`DeployRegressionResponder.createRevertPullRequestForInsight`).
pub async fn create_revert_pull_request_for_insight(
    code_tasks: &CodeTaskApiState,
    clickhouse: Option<&ClickHouseClient>,
    props: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
    user_id: Uuid,
    raw_code_repository_id: Option<&str>,
) -> Result<DeployRegressionRevertTriggerResult, DbError> {
    let explicit_repository_id = match raw_code_repository_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match Uuid::parse_str(raw) {
            Ok(id) => Some(id),
            Err(_) => {
                return Err(DbError::BadData(
                    "The codeRepositoryId must be a valid repository identifier.".to_string(),
                ));
            }
        },
        None => None,
    };

    let pool = code_tasks.pool();
    let Some(mut insight) = load_insight(pool, project_id, insight_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?
    else {
        return Err(DbError::BadData(
            "The deploy regression insight could not be found in this project.".to_string(),
        ));
    };

    let Some(evidence) = (insight.insight_type == super::super::DEPLOY_REGRESSION)
        .then(|| parse_deploy_regression_evidence(insight.evidence.as_ref()))
        .flatten()
    else {
        return Err(DbError::BadData(
            "A Git revert pull request can only be started from a deploy regression insight."
                .to_string(),
        ));
    };

    let existing_response = evidence.response.clone();

    // Idempotent dedupe with hidden-task privacy check (CodeTaskThread.findTasksHiddenFrom).
    let existing_task_id = match insight.fix_ai_run_id {
        Some(id) => Some(id),
        None => active_task_id_for_insight(pool, project_id, insight.id).await?,
    };
    if let Some(existing_id) = existing_task_id {
        let readable = code_tasks
            .runs(project_id)
            .readable_ids(&[existing_id], props)
            .await?;
        if !readable.contains(&existing_id) {
            return Err(DbError::BadData(
                "A Git revert pull request was already asked for this deploy regression."
                    .to_string(),
            ));
        }
        return Ok(DeployRegressionRevertTriggerResult {
            ai_run_id: existing_id,
            already_existed: true,
        });
    }

    let stored_repo_id = existing_response
        .as_ref()
        .and_then(|r| {
            r.git_revert
                .as_ref()
                .and_then(|g| g.code_repository_id.as_deref())
                .or(r.code_repository_id.as_deref())
        })
        .and_then(|raw| Uuid::parse_str(raw).ok());

    let mut repository_id = explicit_repository_id.or(stored_repo_id);
    let mut deploy_context: Option<ResolvedDeployContext> = None;

    if repository_id.is_none() {
        let ctx = resolve_deploy_context(clickhouse, project_id, &insight, &evidence).await;
        let resolved = resolve_repository(
            pool,
            project_id,
            &ctx.fields,
            insight.service_name.as_deref(),
        )
        .await;
        repository_id = resolved.map(|r| r.id);
        deploy_context = Some(ctx);
    }

    let Some(repository_id) = repository_id else {
        return Err(DbError::BadData(
            "No connected code repository could be matched to this deploy regression.".to_string(),
        ));
    };

    // Enforce caller's repository read + edit permission and CodeTaskGate.
    let repository = code_tasks
        .access(props, project_id)
        .get_readable_repository(repository_id)
        .await?;
    assert_can_start(code_tasks, props, project_id, &repository).await?;

    let repo_full_name = match (
        repository
            .organization_name
            .as_deref()
            .filter(|s| !s.is_empty()),
        repository
            .repository_name
            .as_deref()
            .filter(|s| !s.is_empty()),
    ) {
        (Some(org), Some(name)) => format!("{org}/{name}"),
        _ => repository
            .name
            .clone()
            .or_else(|| repository.repository_name.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "repository".to_string()),
    };

    let proposal = match existing_response
        .as_ref()
        .and_then(|r| r.git_revert.as_ref())
        .filter(|g| g.request_message.as_deref().is_some_and(|m| !m.is_empty()))
    {
        Some(existing) => existing.clone(),
        None => {
            let commit_sha = existing_response
                .as_ref()
                .and_then(|r| r.commit_sha.as_deref())
                .or_else(|| {
                    deploy_context
                        .as_ref()
                        .and_then(|c| c.commit_sha.as_deref())
                })
                .or(evidence.commit_sha.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let Some(commit_sha) = commit_sha else {
                return Err(DbError::BadData(
                    "This deploy recorded no commit SHA, so a Git revert pull request cannot be built."
                        .to_string(),
                ));
            };

            let prev_sha = existing_response
                .as_ref()
                .and_then(|r| r.previous_commit_sha.as_deref())
                .or_else(|| {
                    deploy_context
                        .as_ref()
                        .and_then(|c| c.previous_commit_sha.as_deref())
                });
            let shas = existing_response
                .as_ref()
                .and_then(|r| r.git_revert.as_ref())
                .filter(|g| !g.revert_commit_shas.is_empty())
                .map(|g| g.revert_commit_shas.clone())
                .unwrap_or_else(|| vec![commit_sha.to_string()]);
            let offending_prs = existing_response
                .as_ref()
                .map(|r| r.offending_pull_requests.as_slice())
                .unwrap_or(&[]);

            build_git_revert_proposal(
                insight.service_name.as_deref(),
                &evidence,
                repository.id,
                &repo_full_name,
                repository.main_branch_name.as_deref(),
                repository.provider(),
                commit_sha,
                prev_sha,
                &shas,
                offending_prs,
            )
        }
    };

    let request_message = proposal
        .request_message
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DbError::BadData("The Git revert pull request task could not be created.".to_string())
        })?;
    let context = build_revert_task_context(&insight, &evidence, &proposal);

    let created_run_id = start_task(
        code_tasks,
        project_id,
        StartedTask {
            user_id: Some(user_id),
            repository_id: repository.id,
            message: request_message,
            context,
            ai_insight_id: Some(insight.id),
            holds_to: &[],
            base_branch: repository.main_branch_name.as_deref(),
            links: TurnLinks::default(),
        },
    )
    .await?;

    let mut updated_revert = proposal;
    updated_revert.status = "Queued".to_string();
    updated_revert.code_repository_id = Some(repository.id.to_string());
    updated_revert.repository_full_name = Some(repo_full_name.clone());
    updated_revert.ai_run_id = Some(created_run_id.to_string());

    let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let updated_response = DeployRegressionResponseEvidence {
        responded_at: existing_response
            .as_ref()
            .map(|r| r.responded_at.clone())
            .unwrap_or(now_iso),
        commit_sha: existing_response
            .as_ref()
            .and_then(|r| r.commit_sha.clone()),
        previous_commit_sha: existing_response
            .as_ref()
            .and_then(|r| r.previous_commit_sha.clone()),
        compare_status: existing_response
            .as_ref()
            .and_then(|r| r.compare_status.clone()),
        code_repository_id: Some(repository.id.to_string()),
        repository_full_name: Some(repo_full_name),
        offending_pull_requests: existing_response
            .as_ref()
            .map(|r| r.offending_pull_requests.clone())
            .unwrap_or_default(),
        commented_pull_requests: existing_response
            .as_ref()
            .map(|r| r.commented_pull_requests.clone())
            .unwrap_or_default(),
        comment_skip_reason: existing_response
            .as_ref()
            .and_then(|r| r.comment_skip_reason.clone()),
        kubernetes_rollback: existing_response
            .as_ref()
            .and_then(|r| r.kubernetes_rollback.clone()),
        git_revert: Some(updated_revert),
    };

    persist_response_evidence(pool, &mut insight, &evidence, &updated_response).await;

    if let Err(error) = sqlx::query(
        r#"UPDATE "AIInsight"
           SET "status" = $2, "fixAiRunId" = $3, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = $4 AND "deletedAt" IS NULL"#,
    )
    .bind(insight.id)
    .bind(STATUS_FIX_OPENED)
    .bind(created_run_id)
    .bind(STATUS_ACTION_REQUIRED)
    .execute(pool)
    .await
    {
        tracing::error!(
            insight_id = %insight.id,
            ai_run_id = %created_run_id,
            error = %error,
            "DeployRegressionResponder: failed to link revert run onto insight"
        );
    }

    Ok(DeployRegressionRevertTriggerResult {
        ai_run_id: created_run_id,
        already_existed: false,
    })
}

pub(super) fn to_rollback_evidence(
    result: &KubernetesRollbackProposalResult,
) -> RollbackProposalEvidence {
    RollbackProposalEvidence {
        status: result.status.as_str().to_string(),
        suggestion_id: result.suggestion_id.map(|id| id.to_string()),
        ai_run_id: result.ai_run_id.map(|id| id.to_string()),
        kubernetes_cluster_id: result
            .target
            .as_ref()
            .map(|t| t.kubernetes_cluster_id.clone()),
        kubernetes_cluster_name: result.cluster_name.clone(),
        namespace: result.target.as_ref().map(|t| t.namespace.clone()),
        deployment_name: result.target.as_ref().map(|t| t.deployment_name.clone()),
        command: result.command.clone(),
        git_ops_warning: result.git_ops_warning.clone(),
        reason: result.refusal.clone(),
    }
}

pub(super) async fn load_insight(
    pool: &PgPool,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<Option<LoadedInsight>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "insightType", "serviceName",
                  "telemetryServiceId", "fixAiRunId", "evidence"
           FROM "AIInsight"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    Ok(Some(LoadedInsight {
        id: row.try_get("_id")?,
        insight_type: row
            .try_get::<Option<String>, _>("insightType")?
            .unwrap_or_default(),
        service_name: row.try_get("serviceName")?,
        telemetry_service_id: row.try_get("telemetryServiceId")?,
        fix_ai_run_id: row.try_get("fixAiRunId")?,
        evidence: row.try_get("evidence")?,
    }))
}

pub(super) fn parse_deploy_regression_evidence(
    evidence: Option<&Value>,
) -> Option<DeployRegressionEvidence> {
    let raw = evidence?.as_object()?.get("deployRegression")?;
    serde_json::from_value(raw.clone()).ok()
}

pub(super) async fn resolve_deploy_context(
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    insight: &LoadedInsight,
    evidence: &DeployRegressionEvidence,
) -> ResolvedDeployContext {
    let primary: Option<RecordedChange> = if Uuid::parse_str(&evidence.change_id).is_ok() {
        match clickhouse {
            Some(ch) => read_change_by_id(ch, project_id, &evidence.change_id)
                .await
                .ok()
                .flatten(),
            None => None,
        }
    } else {
        None
    };

    let service_id = primary
        .as_ref()
        .and_then(|p| p.service_id)
        .or(insight.telemetry_service_id);
    let change_time = primary.as_ref().map(|p| p.time).or_else(|| {
        DateTime::parse_from_rfc3339(&evidence.change_time)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    });

    let mut fields = primary
        .as_ref()
        .map(|p| p.fields.clone())
        .unwrap_or_default();

    if let (Some(ch), Some(svc_id), Some(ch_time)) = (clickhouse, service_id, change_time) {
        if fields.commit_sha.is_none()
            || fields.repository_url.is_none()
            || fields.pull_request.is_none()
        {
            if let Ok(siblings) = read_sibling_changes(ch, project_id, svc_id, ch_time).await {
                let primary_id = primary.as_ref().map(|p| p.id.as_str());
                let mut others: Vec<RecordedChange> = siblings
                    .into_iter()
                    .filter(|s| Some(s.id.as_str()) != primary_id)
                    .collect();
                others.sort_by_key(|s| (s.time - ch_time).num_milliseconds().abs());

                for sibling in others {
                    if fields.commit_sha.is_none() && sibling.fields.commit_sha.is_some() {
                        fields.commit_sha = sibling.fields.commit_sha;
                    }
                    if fields.repository_url.is_none() && sibling.fields.repository_url.is_some() {
                        fields.repository_url = sibling.fields.repository_url;
                    }
                    if fields.pull_request.is_none() && sibling.fields.pull_request.is_some() {
                        fields.pull_request = sibling.fields.pull_request;
                    }
                    if fields.environment.is_none() && sibling.fields.environment.is_some() {
                        fields.environment = sibling.fields.environment;
                    }
                }
            }
        }
    }

    if fields.commit_sha.is_none() {
        fields.commit_sha = evidence
            .commit_sha
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    if fields.environment.is_none() {
        fields.environment = evidence
            .environment
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }

    let previous_commit_sha = match (
        clickhouse,
        service_id,
        change_time,
        fields.commit_sha.as_deref(),
    ) {
        (Some(ch), Some(svc_id), Some(ch_time), Some(_)) => {
            find_previous_commit(ch, project_id, svc_id, ch_time, &fields).await
        }
        _ => None,
    };

    let commit_sha = fields.commit_sha.clone();
    ResolvedDeployContext {
        fields,
        commit_sha,
        previous_commit_sha,
    }
}

pub(super) fn to_change_code_fields(fields: &ChangeFields) -> ChangeCodeFields {
    ChangeCodeFields {
        commit_sha: fields.commit_sha.clone(),
        repository_url: fields.repository_url.clone(),
        environment: fields.environment.clone(),
    }
}

pub(super) async fn find_previous_commit(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    service_id: Uuid,
    before: DateTime<Utc>,
    current_fields: &ChangeFields,
) -> Option<String> {
    let mut stmt = Statement::from_sql("SELECT attributes FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".ChangeEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND primaryEntityId = ");
    stmt.push_param(ChParamType::String, service_id.to_string());
    stmt.push_sql(" AND time < ");
    stmt.push_param(ChParamType::DateTime64, clickhouse_time(before));
    stmt.push_sql(" ORDER BY time DESC LIMIT ");
    stmt.push_param(ChParamType::UInt64, PREVIOUS_DEPLOYS_SEARCHED.to_string());

    let settings = interactive_read_settings();
    let rows = match clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "DeployRegressionResponder: previous commit lookup failed"
            );
            return None;
        }
    };

    let current_code = to_change_code_fields(current_fields);
    for row in rows {
        let attrs = row
            .get("attributes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let earlier = ChangeFields::read(&attrs);
        let earlier_code = to_change_code_fields(&earlier);
        if is_previous_deploy_of(&current_code, &earlier_code) {
            return earlier.commit_sha;
        }
    }

    None
}

pub(super) async fn resolve_repository(
    pool: &PgPool,
    project_id: Uuid,
    fields: &ChangeFields,
    service_name: Option<&str>,
) -> Option<LoadedRepository> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "organizationName", "repositoryName", "mainBranchName",
                  "repositoryHostedAt", "repositoryUrl", "gitHubAppInstallationId",
                  "isProductionReviewEnabled", "productionReviewPullRequestContent",
                  "maxOpenFixPullRequests"
           FROM "CodeRepository"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .ok()?;

    if rows.is_empty() {
        return None;
    }

    let repositories: Vec<LoadedRepository> = rows
        .into_iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let content_raw: Option<String> = row
                .try_get("productionReviewPullRequestContent")
                .ok()
                .flatten();
            Some(LoadedRepository {
                id,
                name: row.try_get("name").ok().flatten(),
                organization_name: row.try_get("organizationName").ok().flatten(),
                repository_name: row.try_get("repositoryName").ok().flatten(),
                main_branch_name: row.try_get("mainBranchName").ok().flatten(),
                repository_hosted_at: row.try_get("repositoryHostedAt").ok().flatten(),
                repository_url: row.try_get("repositoryUrl").ok().flatten(),
                github_app_installation_id: row.try_get("gitHubAppInstallationId").ok().flatten(),
                is_production_review_enabled: row
                    .try_get::<Option<bool>, _>("isProductionReviewEnabled")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                production_review_pull_request_content: ProductionReviewPullRequestContent::read(
                    content_raw.as_deref(),
                ),
                max_open_fix_pull_requests: row.try_get("maxOpenFixPullRequests").ok().flatten(),
            })
        })
        .collect();

    if let Some(named) = parse_repository_address(fields.repository_url.as_deref()) {
        return repositories
            .into_iter()
            .find(|repo| repo.to_code_tool_repo().is_at(&named));
    }

    let svc = service_name?.trim();
    if svc.is_empty() {
        return None;
    }

    let resolvable: Vec<ResolvableRepository> = repositories
        .iter()
        .map(|repo| ResolvableRepository {
            id: repo.id,
            name: repo.name.clone().unwrap_or_default(),
            organization_name: repo.organization_name.clone().unwrap_or_default(),
            repository_name: repo.repository_name.clone().unwrap_or_default(),
        })
        .collect();

    let matched_id = resolve_by_name(Some(svc), &resolvable)?;
    repositories.into_iter().find(|repo| repo.id == matched_id)
}

pub(super) async fn open_commit_reader(
    code_tasks: &CodeTaskApiState,
    project_id: Uuid,
    repository: &LoadedRepository,
) -> Option<Box<dyn CodeHostCommitReader>> {
    let mut commits = CodeHostCommits::new(code_tasks.db_arc());
    if let Some(app) = code_tasks.readers().github_app() {
        commits = commits.with_github_app(Arc::clone(app));
    }
    if let Some(hosts) = code_tasks.readers().code_hosts() {
        commits = commits.with_code_hosts(hosts.clone());
    }

    match repository.provider() {
        CodeRepositoryType::GitHub => {
            let installation_id = repository
                .github_app_installation_id
                .as_deref()
                .filter(|s| !s.is_empty())?;
            let org = repository
                .organization_name
                .as_deref()
                .filter(|s| !s.is_empty())?;
            let name = repository
                .repository_name
                .as_deref()
                .filter(|s| !s.is_empty())?;
            let bound =
                is_installation_bound_to_project(code_tasks.db(), project_id, installation_id)
                    .await
                    .ok()?;
            if !bound {
                tracing::debug!(
                    repository_id = %repository.id,
                    project_id = %project_id,
                    "DeployRegressionResponder: refusing GitHub commit read — installation is not bound to project"
                );
                return None;
            }
            commits
                .github_reader(installation_id, org, name)
                .map(|r| Box::new(r) as Box<dyn CodeHostCommitReader>)
        }
        CodeRepositoryType::GitLab | CodeRepositoryType::Forgejo => commits
            .open_for_repository(project_id, repository.id)
            .await
            .ok()
            .flatten()
            .map(|r| Box::new(r) as Box<dyn CodeHostCommitReader>),
        CodeRepositoryType::Git => None,
    }
}

pub(super) struct PrResolution {
    pub(super) offending_pull_requests: Vec<OffendingPullRequestEvidence>,
    pub(super) revert_commit_shas: Vec<String>,
    pub(super) is_rollback_or_noop: bool,
    pub(super) compare_status: Option<String>,
}

pub(super) async fn resolve_offending_pull_requests(
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    repository: Option<&LoadedRepository>,
    deploy_context: &ResolvedDeployContext,
) -> PrResolution {
    let explicit_pr =
        parse_pull_request_number_from_field(deploy_context.fields.pull_request.as_deref());
    let commit_sha = deploy_context.commit_sha.as_deref();
    let empty_map = HashMap::new();

    let (Some(commit_sha), Some(repository), Some(code_tasks)) =
        (commit_sha, repository, code_tasks)
    else {
        let extracted =
            extract_offending_pull_requests(None, None, &empty_map, explicit_pr, commit_sha);
        return PrResolution {
            offending_pull_requests: extracted.pull_requests,
            revert_commit_shas: extracted.revert_commit_shas,
            is_rollback_or_noop: extracted.is_rollback_or_noop,
            compare_status: None,
        };
    };

    let Some(reader) = open_commit_reader(code_tasks, project_id, repository).await else {
        let extracted =
            extract_offending_pull_requests(None, None, &empty_map, explicit_pr, Some(commit_sha));
        return PrResolution {
            offending_pull_requests: extracted.pull_requests,
            revert_commit_shas: extracted.revert_commit_shas,
            is_rollback_or_noop: extracted.is_rollback_or_noop,
            compare_status: None,
        };
    };

    let mut range: Option<CodeHostCommitRange> = None;
    let mut single_commit: Option<CodeHostCommitSummary> = None;

    if let Some(prev_sha) = deploy_context.previous_commit_sha.as_deref() {
        match reader.compare_range(prev_sha, commit_sha).await {
            Ok(r) => range = Some(r),
            Err(error) => {
                tracing::debug!(
                    base = prev_sha,
                    head = commit_sha,
                    error = %error,
                    "DeployRegressionResponder: compare failed, falling back to single commit"
                );
            }
        }
    }

    if let Some(ref r) = range {
        if r.status == "behind" || r.status == "identical" {
            return PrResolution {
                offending_pull_requests: Vec::new(),
                revert_commit_shas: Vec::new(),
                is_rollback_or_noop: true,
                compare_status: Some(r.status.clone()),
            };
        }
    }

    if range.is_none() {
        match reader.commit_and_files(commit_sha).await {
            Ok((commit, _)) => single_commit = Some(commit),
            Err(error) => {
                tracing::debug!(
                    sha = commit_sha,
                    error = %error,
                    "DeployRegressionResponder: getCommit failed"
                );
            }
        }
    }

    let mut pull_requests_by_commit: HashMap<String, Vec<CodeHostPullRequestSummary>> =
        HashMap::new();
    let mut shas_to_lookup: Vec<String> = Vec::new();

    if let Some(ref r) = range {
        if !r.commits.is_empty() {
            for commit in r.commits.iter().take(MAX_COMMIT_PR_LOOKUPS) {
                if !commit.sha.is_empty() {
                    shas_to_lookup.push(commit.sha.clone());
                }
            }
        }
    }
    if shas_to_lookup.is_empty() {
        let sha = single_commit
            .as_ref()
            .map(|c| c.sha.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(commit_sha);
        shas_to_lookup.push(sha.to_string());
    }

    for sha in &shas_to_lookup {
        match reader.pull_requests_for_commit(sha).await {
            Ok(prs) if !prs.is_empty() => {
                pull_requests_by_commit.insert(sha.clone(), prs);
            }
            Ok(_) => {}
            Err(error) => {
                tracing::debug!(
                    sha = sha,
                    error = %error,
                    "DeployRegressionResponder: pull_requests_for_commit failed"
                );
            }
        }
    }

    let extracted = extract_offending_pull_requests(
        range.as_ref(),
        single_commit.as_ref(),
        &pull_requests_by_commit,
        explicit_pr,
        Some(commit_sha),
    );

    PrResolution {
        offending_pull_requests: extracted.pull_requests,
        revert_commit_shas: extracted.revert_commit_shas,
        is_rollback_or_noop: extracted.is_rollback_or_noop,
        compare_status: range.map(|r| r.status),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_non_kubernetes_revert(
    pool: &PgPool,
    code_tasks: Option<&CodeTaskApiState>,
    cache: Option<&dyn AtomicCacheBackend>,
    project_id: Uuid,
    project_enable_insight_fix_tasks: bool,
    insight: &LoadedInsight,
    evidence: &DeployRegressionEvidence,
    existing_response: Option<&DeployRegressionResponseEvidence>,
    repository: Option<&LoadedRepository>,
    repository_full_name: Option<&str>,
    deploy_context: &ResolvedDeployContext,
    pr_resolution: &PrResolution,
) -> (RevertProposalEvidence, Option<Uuid>) {
    if pr_resolution.is_rollback_or_noop {
        return (
            RevertProposalEvidence {
                status: "NotApplicable".to_string(),
                code_repository_id: None,
                repository_full_name: None,
                revert_commit_shas: Vec::new(),
                previous_commit_sha: None,
                pull_request_numbers: Vec::new(),
                request_message: None,
                ai_run_id: None,
                reason: Some(
                    "This deploy's commit is behind or identical to the previous deploy, so no Git revert pull request is proposed."
                        .to_string(),
                ),
            },
            None,
        );
    }

    let Some(commit_sha) = deploy_context
        .commit_sha
        .as_deref()
        .filter(|s| !s.is_empty())
    else {
        return (
            RevertProposalEvidence {
                status: "NotApplicable".to_string(),
                code_repository_id: None,
                repository_full_name: None,
                revert_commit_shas: Vec::new(),
                previous_commit_sha: None,
                pull_request_numbers: Vec::new(),
                request_message: None,
                ai_run_id: None,
                reason: Some(
                    "This deploy recorded no commit SHA, so a Git revert pull request cannot be prepared."
                        .to_string(),
                ),
            },
            None,
        );
    };

    let Some(repository) = repository else {
        return (
            RevertProposalEvidence {
                status: "NotApplicable".to_string(),
                code_repository_id: None,
                repository_full_name: None,
                revert_commit_shas: vec![commit_sha.to_string()],
                previous_commit_sha: None,
                pull_request_numbers: pr_resolution
                    .offending_pull_requests
                    .iter()
                    .map(|pr| pr.number)
                    .collect(),
                request_message: None,
                ai_run_id: None,
                reason: Some(
                    "No connected code repository matched this deploy, so a Git revert pull request cannot be prepared."
                        .to_string(),
                ),
            },
            None,
        );
    };

    let repo_full_name = repository_full_name
        .map(str::to_string)
        .unwrap_or_else(|| repository.full_name());
    let mut proposal = build_git_revert_proposal(
        insight.service_name.as_deref(),
        evidence,
        repository.id,
        &repo_full_name,
        repository.main_branch_name.as_deref(),
        repository.provider(),
        commit_sha,
        deploy_context.previous_commit_sha.as_deref(),
        &pr_resolution.revert_commit_shas,
        &pr_resolution.offending_pull_requests,
    );

    // Strict project opt-in for automatic Git revert PR creation.
    if !project_enable_insight_fix_tasks {
        return (proposal, None);
    }

    let Some(code_tasks) = code_tasks else {
        return (proposal, None);
    };

    // Dedupe 1: already linked on insight or response evidence.
    let existing_run_id = insight.fix_ai_run_id.or_else(|| {
        existing_response
            .and_then(|r| r.git_revert.as_ref())
            .and_then(|g| g.ai_run_id.as_deref())
            .and_then(|s| Uuid::parse_str(s).ok())
    });
    if let Some(run_id) = existing_run_id {
        proposal.status = "AlreadyQueued".to_string();
        proposal.ai_run_id = Some(run_id.to_string());
        return (proposal, Some(run_id));
    }

    // Dedupe 2: active Code task already queued/running for this insight.
    if let Ok(Some(active_id)) = active_task_id_for_insight(pool, project_id, insight.id).await {
        proposal.status = "AlreadyQueued".to_string();
        proposal.ai_run_id = Some(active_id.to_string());
        return (proposal, Some(active_id));
    }

    // Guardrail 2: per-repository open AI PR cap (Guardrail 1: subjectless FixRunBudget lane has no limit).
    if let Some(limit) = repository.max_open_fix_pull_requests {
        if limit <= 0 {
            proposal.reason = Some(format!(
                "AI fix pull requests are blocked for repository {repo_full_name} — its \"Max Open Fix Pull Requests\" setting is 0. Raise or unset the setting on the repository's Settings page to allow AI fix pull requests again."
            ));
            return (proposal, None);
        }
        let open_count = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "AIAgentTaskPullRequest"
               WHERE "codeRepositoryId" = $1
                 AND "pullRequestState" = 'open'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(repository.id)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        if !open_pull_request_cap_allows(Some(limit), open_count) {
            proposal.reason = Some(format!(
                "Repository {repo_full_name} is at its open AI fix pull request cap ({open_count} open of a maximum {limit}). Review and merge or close the open AI pull requests to free a slot, or raise the \"Max Open Fix Pull Requests\" setting on the repository's Settings page, or clear it for no cap."
            ));
            return (proposal, None);
        }
    }

    // Guardrail 3: CodeTaskGate (reachability, LLM provider/credits, Runner online).
    let code_repo = repository.to_code_task_repo();
    let root = InteractionProps::root();
    if let Some(blocker) = code_tasks
        .gate()
        .blocker(&root, project_id, Some(&code_repo), true)
        .await
    {
        proposal.reason = Some(blocker.message);
        return (proposal, None);
    }

    // Guardrail 4: people may hold requests in Code at Level 0, which leaves this one to them.
    let kind = CodeFixTaskType::CodeRequest;
    let held = held_at_manual(pool, project_id, kind, Some(repository.id)).await;
    if let Some(held) = held.unwrap_or_else(|error| Some(error.to_string())) {
        proposal.reason = Some(held);
        return (proposal, None);
    }

    // Dedupe 3: distributed atomic fence per (project, repository, changeId).
    let dedupe_key = format!(
        "{REVERT_PR_DEDUPE_NAMESPACE}-{project_id}:{}:{}",
        repository.id, evidence.change_id
    );
    let effective_cache = cache.or_else(|| code_tasks.counters().map(Arc::as_ref));
    if !acquire_dedupe_key(effective_cache, &dedupe_key).await {
        proposal.status = "AlreadyQueued".to_string();
        return (proposal, None);
    }

    let request_message = proposal.request_message.as_deref().unwrap_or_default();
    let context = build_revert_task_context(insight, evidence, &proposal);
    match start_task(
        code_tasks,
        project_id,
        StartedTask {
            user_id: None,
            repository_id: repository.id,
            message: request_message,
            context,
            ai_insight_id: Some(insight.id),
            holds_to: &[],
            base_branch: None,
            links: TurnLinks::default(),
        },
    )
    .await
    {
        Ok(created_run_id) => {
            proposal.status = "Queued".to_string();
            proposal.ai_run_id = Some(created_run_id.to_string());
            (proposal, Some(created_run_id))
        }
        Err(error) => {
            release_dedupe_key(effective_cache, &dedupe_key).await;
            tracing::debug!(
                insight_id = %insight.id,
                error = %error,
                "DeployRegressionResponder: auto Git revert PR creation skipped"
            );
            proposal.reason = Some(error.to_string());
            (proposal, None)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn post_offending_pull_request_comments(
    code_tasks: Option<&CodeTaskApiState>,
    cache: Option<&dyn AtomicCacheBackend>,
    project_id: Uuid,
    insight: &LoadedInsight,
    evidence: &DeployRegressionEvidence,
    existing_response: Option<&DeployRegressionResponseEvidence>,
    repository: Option<&LoadedRepository>,
    commit_sha: Option<&str>,
    offending_pull_requests: &[OffendingPullRequestEvidence],
    rollback_proposal: Option<&RollbackProposalEvidence>,
    revert_proposal: Option<&RevertProposalEvidence>,
    now: DateTime<Utc>,
) -> (Vec<PostedCommentEvidence>, Option<String>) {
    let existing_comments: Vec<PostedCommentEvidence> = existing_response
        .map(|r| r.commented_pull_requests.clone())
        .unwrap_or_default();

    if offending_pull_requests.is_empty() {
        return (
            existing_comments,
            Some("No offending pull requests were resolved for this deploy.".to_string()),
        );
    }

    let Some(repository) = repository else {
        return (
            existing_comments,
            Some("No connected code repository matched this deploy.".to_string()),
        );
    };

    if !repository.is_production_review_enabled {
        return (
            existing_comments,
            Some(
                "Repository has not opted in to OneUptime pull request comments (Production Review is off)."
                    .to_string(),
            ),
        );
    }

    let provider = repository.provider();
    if !provider.has_production_review() {
        return (
            existing_comments,
            Some(format!(
                "Code host {} does not support pull request comments.",
                provider.as_str()
            )),
        );
    }

    let Some(code_tasks) = code_tasks else {
        return (
            existing_comments,
            Some("Code host connection is unavailable or not bound to this project.".to_string()),
        );
    };

    let Some(host) = open_comment_host(code_tasks, project_id, repository, provider).await else {
        return (
            existing_comments,
            Some("Code host connection is unavailable or not bound to this project.".to_string()),
        );
    };

    // Fail-closed visibility check: None is treated as public -> Link-only.
    let is_public = host.is_repository_public().await;
    let posting =
        resolve_review_posting(repository.production_review_pull_request_content, is_public);

    let insight_url =
        build_deploy_regression_insight_url(project_id, insight.id, code_tasks.dashboard_url());
    let product_name = code_tasks.product_name().await;

    let body = compose_deploy_regression_comment(&DeployRegressionCommentInput {
        evidence,
        service_name: insight.service_name.as_deref(),
        insight_url: &insight_url,
        product_name: &product_name,
        posting,
        pull_request_term: host.pull_request_term(),
        commit_sha,
        rollback_proposal,
        revert_proposal,
        is_public_repository: is_public,
    });

    let mut already_commented: HashSet<u64> = existing_comments
        .iter()
        .map(|item| item.pull_request_number)
        .collect();
    let mut posted = existing_comments;
    let effective_cache = cache.or_else(|| code_tasks.counters().map(Arc::as_ref));

    for pr in offending_pull_requests {
        if posted.len() >= MAX_PR_COMMENTS_PER_DEPLOY {
            break;
        }
        if already_commented.contains(&pr.number) {
            continue;
        }

        let dedupe_key = format!(
            "{PR_COMMENT_DEDUPE_NAMESPACE}-{project_id}:{}:{}:{}",
            repository.id, evidence.change_id, pr.number
        );
        if !acquire_dedupe_key(effective_cache, &dedupe_key).await {
            already_commented.insert(pr.number);
            continue;
        }

        match host
            .write_comment(pr.number, pr.url.as_deref().unwrap_or(""), None, &body)
            .await
        {
            Ok(written) => {
                already_commented.insert(pr.number);
                posted.push(PostedCommentEvidence {
                    pull_request_number: pr.number,
                    comment_id: written.comment_id,
                    comment_url: written.html_url,
                    posting: if posting == ProductionReviewPosting::Link {
                        "Link".to_string()
                    } else {
                        "Review".to_string()
                    },
                    posted_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
                });
            }
            Err(error) => {
                release_dedupe_key(effective_cache, &dedupe_key).await;
                tracing::error!(
                    pr_number = pr.number,
                    repository_id = %repository.id,
                    error = %error,
                    "DeployRegressionResponder: failed to post regression comment on PR"
                );
            }
        }
    }

    (posted, None)
}

pub(super) async fn open_comment_host(
    code_tasks: &CodeTaskApiState,
    project_id: Uuid,
    repository: &LoadedRepository,
    provider: CodeRepositoryType,
) -> Option<Box<dyn ProductionReviewHost>> {
    let mut hosts = ProductionReviewHosts::new(code_tasks.db_arc());
    if let Some(app) = code_tasks.readers().github_app() {
        hosts = hosts.with_github_app(Arc::clone(app), None);
    }
    if let Some(ch) = code_tasks.readers().code_hosts() {
        hosts = hosts.with_code_hosts(ch.clone());
    }

    let reviewed_repo = ReviewedRepository {
        id: repository.id,
        provider,
        github_app_installation_id: repository.github_app_installation_id.clone(),
    };
    let github_info = if provider == CodeRepositoryType::GitHub {
        let installation_id = repository
            .github_app_installation_id
            .as_deref()
            .filter(|s| !s.is_empty())?;
        let owner = repository
            .organization_name
            .as_deref()
            .filter(|s| !s.is_empty())?;
        let name = repository
            .repository_name
            .as_deref()
            .filter(|s| !s.is_empty())?;
        Some(GitHubReviewedRepository {
            installation_id: installation_id.to_string(),
            organization_name: owner.to_string(),
            repository_name: name.to_string(),
        })
    } else {
        None
    };

    hosts
        .open(project_id, &reviewed_repo, provider, github_info.as_ref())
        .await
        .ok()
        .flatten()
}

pub(super) fn build_revert_task_context(
    insight: &LoadedInsight,
    evidence: &DeployRegressionEvidence,
    proposal: &RevertProposalEvidence,
) -> Vec<Value> {
    let mut note_lines: Vec<String> = vec![
        format!("Change ID: {}", evidence.change_id),
        format!("Change time: {}", evidence.change_time),
        format!(
            "Change title: {}",
            untrusted_line(&evidence.change_title, 160)
        ),
    ];
    if let Some(service_name) = insight.service_name.as_deref().filter(|s| !s.is_empty()) {
        note_lines.push(format!("Service: {}", untrusted_line(service_name, 120)));
    }
    if let Some(env) = evidence.environment.as_deref().filter(|s| !s.is_empty()) {
        note_lines.push(format!("Environment: {}", untrusted_line(env, 60)));
    }
    if !proposal.revert_commit_shas.is_empty() {
        note_lines.push(format!(
            "Commits to revert: {}",
            proposal.revert_commit_shas.join(", ")
        ));
    }
    if let Some(prev) = proposal
        .previous_commit_sha
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        note_lines.push(format!("Previous deploy commit: {prev}"));
    }
    note_lines.push(format!(
        "Before deploy: {}/{} error spans, p99 {}, {} exceptions ({} min)",
        evidence.before.error_span_count,
        evidence.before.span_count,
        format_duration(evidence.before.p99_ms),
        evidence.before.exception_count,
        evidence.before.duration_minutes,
    ));
    note_lines.push(format!(
        "After deploy: {}/{} error spans, p99 {}, {} exceptions ({} min)",
        evidence.after.error_span_count,
        evidence.after.span_count,
        format_duration(evidence.after.p99_ms),
        evidence.after.exception_count,
        evidence.after.duration_minutes,
    ));

    let joined = note_lines.join("\n");
    let text = utf16_prefix(&joined, MAX_NOTE_LENGTH).to_string();

    vec![json!({
        "type": "Note",
        "label": "Deploy regression evidence",
        "text": text,
    })]
}

pub(super) async fn acquire_dedupe_key(cache: Option<&dyn AtomicCacheBackend>, key: &str) -> bool {
    let Some(cache) = cache else {
        return true;
    };
    match cache.set_if_absent(key, "1".to_string(), DEDUPE_TTL).await {
        Ok(acquired) => acquired,
        Err(error) => {
            tracing::debug!(
                key = key,
                error = %error,
                "DeployRegressionResponder: dedupe cache unavailable (falling back to DB dedupe)"
            );
            true
        }
    }
}

pub(super) async fn release_dedupe_key(cache: Option<&dyn AtomicCacheBackend>, key: &str) {
    let Some(cache) = cache else {
        return;
    };
    if let Err(error) = cache.delete_if_value(key, "1").await {
        tracing::debug!(
            key = key,
            error = %error,
            "DeployRegressionResponder: could not release dedupe key"
        );
    }
}

pub(super) async fn persist_response_evidence(
    pool: &PgPool,
    insight: &mut LoadedInsight,
    evidence: &DeployRegressionEvidence,
    response: &DeployRegressionResponseEvidence,
) {
    let mut updated_deploy = evidence.clone();
    updated_deploy.response = Some(response.clone());
    let Ok(deploy_val) = serde_json::to_value(&updated_deploy) else {
        return;
    };

    let mut root_obj = insight
        .evidence
        .clone()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    root_obj.insert("deployRegression".to_string(), deploy_val);
    let updated_evidence = Value::Object(root_obj);

    if let Err(error) = sqlx::query(
        r#"UPDATE "AIInsight"
           SET "evidence" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(insight.id)
    .bind(&updated_evidence)
    .execute(pool)
    .await
    {
        tracing::error!(
            insight_id = %insight.id,
            error = %error,
            "DeployRegressionResponder: failed to persist response evidence on insight"
        );
        return;
    }

    insight.evidence = Some(updated_evidence);
}

#[cfg(test)]
#[path = "respond_tests.rs"]
mod respond_tests;
