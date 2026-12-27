//! Code-fix repository tokens, pull request opening/recording, GitHub review, LLM proxy, and runner telemetry tools.

use super::*;
use crate::code_fix::agent_completion::{
    answer_limits, evaluate_run_limits, legacy_budget, CodeAgentLimitDecision, CodeAgentRunUsage,
    CodeRunLimits,
};
use crate::code_fix::agent_telemetry::{
    clip_output, describe_limits, evaluate_tool_call, failed_read_output, not_counted_refusal,
    TELEMETRY_TOOL_TIMEOUT,
};
use crate::code_fix::agent_telemetry_tools::{
    is_known_tool as is_code_agent_telemetry_tool,
    prepare_tool as prepare_code_agent_telemetry_tool,
    tool_definitions as code_agent_telemetry_tool_definitions,
    unknown_tool_message as unknown_code_agent_telemetry_tool_message,
    CodeAgentTelemetryToolOutput, TelemetryToolStores,
};
use crate::code_fix::github_review::{
    parse_review_comments, GitHubTaskContext, BODY_REQUIRED_MESSAGE, MAX_REVIEW_BODY_LENGTH,
    NOT_A_GITHUB_TASK_MESSAGE, NOT_A_REVIEW_MESSAGE, REPOSITORY_NO_LONGER_CONNECTED_MESSAGE,
    REVIEW_COMMAND,
};
use crate::code_fix::pull_request_opener::{
    self, is_branch_of_run, FixPullRequestRequest, OpenedFix, ASKED_IN_ANOTHER_REPOSITORY_MESSAGE,
    GITHUB_APP_NOT_CONFIGURED_MESSAGE, GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE,
    NOT_THE_RUNS_BRANCH_MESSAGE, NO_TASK_MESSAGE, OPENS_NO_PULL_REQUEST_MESSAGE,
    REPOSITORY_NOT_IN_PROJECT_MESSAGE, TASK_NOT_FOUND_MESSAGE,
};
use crate::code_fix::pull_request_record::{self, ReportedPullRequest};
use crate::code_fix::rule_notes;
use crate::code_fix::runner_token::{
    github_token_scope, opens_pull_requests_through_server, read_supported_code_hosts,
    RunnerTokenDecision, RunnerTokenRequest, SUPPORTED_CODE_HOSTS_FIELD,
};
use crate::code_fix::telemetry_scope::{
    CodeAgentTelemetryOffer, CodeAgentTelemetryRun, CODE_AGENT_TELEMETRY_TASK_TYPES,
};
use crate::governance::AI_CODE_FIX_FEATURE;
use crate::llm::{LLMCompletionRequest, LLMMessage, LLMToolCall, LLMToolDefinition, StopReason};
use crate::llm_context_window;
use crate::run_attempts::classify_failure;
use crate::run_transcript::{clamp_payload, new_messages};
use crate::service::{AiLogRequest, ProjectLlm};
use crate::store::{
    provider_for_metered_agent_path, AiAgentRecord, AiRunRecord, AppendRunEventInput,
    CodeFixRepositoryRecord, LlmLogRecord, PullRequestRecord, RunCompletionUsage,
};
use crate::tokens::{count as count_ai_tokens, AiTokenUsageSum};
use crate::AiError;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_code_host::github::app::PullRequestReview;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::reproduction::FixReproductionEvidence;
use ou_code_host::task_type::CodeFixTaskType;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The run that a token for `repo` is for, while the worker holds it: the one it names, or else
/// the one that a project's own worker works on there, as a Runner before 13.0.5 and an AI agent of
/// OneUptime 11 name none. A global Runner always names its run.
async fn run_of_token(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    named: Option<&str>,
    repo: &CodeFixRepositoryRecord,
) -> Result<Option<AiRunRecord>, AiError> {
    let store = &state.pipeline_store;
    let run_id = match (named, agent) {
        (Some(named), _) => Some(named.to_string()),
        (None, Some(agent)) if !agent.is_global_runner() => {
            let (project_id, repository_id) = (&repo.project_id, Some(repo.id.as_str()));
            store
                .active_code_fix_run_of_agent(&agent.id, project_id, None, repository_id)
                .await?
        }
        (None, _) => None,
    };
    let Some(run_id) = run_id else {
        return Ok(None);
    };
    let run = store.get_run(&run_id).await?;
    Ok(run.filter(|run| {
        run.run_type.eq_ignore_ascii_case("CodeFix")
            && run.project_id.eq_ignore_ascii_case(&repo.project_id)
            && authorize_agent_run(agent, run, CodeFixRunAccess::Work).is_ok()
    }))
}

/// `POST /api/ai-agent-data/get-repository-token` (Node's `AIAgentDataAPI`): what a worker
/// pushes a fix's branch with, handed only for a repository of a run it holds
/// ([`run_of_token`]), that it may work in (its Runner setting in Code).
///
/// A GitHub repository's is a token of the GitHub App's installation for that one
/// repository, doing no more than the run needs ([`github_token_scope`]); the installation
/// must be the one the project is bound to. A GitLab, Forgejo, Gitea or Git repository's is
/// decided by [`pull_request_opener::CodeHosts::decide_runner_token`]: a token GitLab makes
/// for the run alone where it may, else the connection's own - checked with the server
/// first - only to a Runner that supports the host and can reach its server.
///
/// The open pull request cap is enforced here, as the token is the worker's only way to
/// push: a repository at its cap cannot receive another AI branch. A run that cannot add to
/// the review queue (a review, a revision of an open pull request, a request from Code that
/// pushes to the pull request it opened) is exempt.
pub(super) async fn code_fix_get_repository_token(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let code_repository_id = opt_str(&body, "codeRepositoryId")
        .ok_or_else(|| AiError::BadData("codeRepositoryId is required".to_string()))?;
    // Without a run of the worker's own the repository reads as missing, as it does when it is
    // another project's.
    let not_found = || AiError::BadData("Code repository not found".to_string());
    let repo = state
        .pipeline_store
        .get_code_repository(code_repository_id)
        .await?
        .ok_or_else(not_found)?;
    let run = run_of_token(&state, agent.as_ref(), opt_str(&body, "taskId"), &repo)
        .await?
        .ok_or_else(not_found)?;
    // Only the worker the repository picks works in it, whatever handed it the run: the
    // token is the only way into the repository.
    ensure_worker_works_in_repository(&state, agent.as_ref(), &repo.id).await?;

    let opens_through_server = opens_pull_requests_through_server(&body);
    let kind = CodeRepositoryType::read(Some(repo.repository_hosted_at.as_str()));

    let installation_id = repo
        .github_app_installation_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if kind == CodeRepositoryType::GitHub {
        let Some(installation_id) = installation_id else {
            return Err(AiError::BadData(
                "No GitHub App installation ID found for this repository".to_string(),
            ));
        };
        // The repository row names an installation; the project must be bound to it, or a
        // number stored on a row would hand out a token of another tenant's installation.
        let bound = state
            .pipeline_store
            .project_github_installation_id(&repo.project_id)
            .await?;
        if bound.as_deref() != Some(installation_id) {
            tracing::error!(
                "Refusing to mint a GitHub token for code repository {}: installation {installation_id} is not bound to project {}.",
                repo.id,
                repo.project_id
            );
            return Err(AiError::BadData(
                GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE.to_string(),
            ));
        }
    }

    // A request from Code was asked in one repository, and works in that one only.
    // Checked BEFORE minting any GitLab/GitHub token (`A4-T6-17`).
    if CodeFixTaskType::is_code_request(run.code_fix_task_type.as_deref())
        && !run
            .code_repository_id
            .as_deref()
            .is_some_and(|asked_in| asked_in.eq_ignore_ascii_case(&repo.id))
    {
        return Err(AiError::BadData(
            ASKED_IN_ANOTHER_REPOSITORY_MESSAGE.to_string(),
        ));
    }

    // Linked before the cap answers, so a run the cap stops still shows on its
    // repository's page, with the cap's reason.
    let _ = state
        .pipeline_store
        .link_run_to_repository(&run.id, &repo.id)
        .await?;

    // The repository's own cap (`OpenPullRequestCap.checkForRepository`): unset is no cap and
    // 0 pauses, neither of which needs the count. Counted by `codeRepositoryId` (`A4-T6-16`)
    // and checked BEFORE minting any GitLab/GitHub token (`A4-T6-17`).
    if !is_cap_exempt(&state, &run, &repo.id).await? {
        let configured_limit = repo.max_open_fix_pull_requests;
        let uncounted = OpenPullRequestCap::evaluate(configured_limit, 0);
        let decision = if uncounted.paused || uncounted.limit.is_none() {
            uncounted
        } else {
            let open_count = state
                .pipeline_store
                .count_open_pull_requests_for_code_repository(&repo.id)
                .await?;
            OpenPullRequestCap::evaluate(configured_limit, open_count)
        };
        if !decision.allowed {
            return Err(AiError::BadData(OpenPullRequestCap::describe_rejection(
                &decision,
                &format!("{}/{}", repo.organization_name, repo.repository_name),
            )));
        }
    }

    // A repository that is not on GitHub is reached with its connection, whose token goes
    // only to a Runner that can work there (`CodeHostRunnerToken`). Checked after repository
    // binding and `OpenPullRequestCap` so a rejected request never mints a GitLab project token.
    if kind != CodeRepositoryType::GitHub {
        let code_hosts = state.code_hosts.as_ref().ok_or_else(|| {
            AiError::BadData(format!(
                "This OneUptime server reaches no {} server through a repository's connection, so it hands a Runner no token for this repository.",
                kind.as_str()
            ))
        })?;
        let repository_id = Uuid::parse_str(&repo.id).map_err(|_| {
            AiError::NotFound(format!(
                "Code repository '{code_repository_id}' not found in this project."
            ))
        })?;
        let worker_id = agent
            .as_ref()
            .map(|agent| agent.id.as_str())
            .or(run.ai_agent_id.as_deref())
            .and_then(|id| Uuid::parse_str(id).ok());
        let request = RunnerTokenRequest {
            repository_id,
            worker_id,
            is_global_runner: agent.as_ref().is_some_and(AiAgentRecord::is_global_runner),
            keeps_connection_tokens_off_global_runners: state
                .keeps_connection_tokens_off_global_runners,
            supported_code_hosts: read_supported_code_hosts(body.get(SUPPORTED_CODE_HOSTS_FIELD)),
            opens_pull_requests_through_server: opens_through_server,
            run_id: Uuid::parse_str(&run.id).ok(),
            now: Utc::now(),
        };
        let grant = match code_hosts.decide_runner_token(&request).await? {
            RunnerTokenDecision::Grant(grant) => grant,
            RunnerTokenDecision::Refusal(refusal) => return Err(AiError::BadData(refusal)),
        };
        tracing::debug!(
            "Handing {} for repository {}/{} to a worker",
            if grant.is_minted_for_run {
                "a GitLab token made for this run"
            } else {
                "the connection's access token"
            },
            grant.organization_name,
            grant.repository_name
        );
        return Ok(Json(grant.to_json()));
    }

    // A GitHub installation token for this one repository, which does no more than the run
    // needs. It lasts an hour at most.
    let scope = github_token_scope(run.code_fix_task_type.as_deref(), opens_through_server);
    let app = state
        .github_app
        .as_ref()
        .ok_or_else(|| AiError::BadData(GITHUB_APP_NOT_CONFIGURED_MESSAGE.to_string()))?;
    let minted = app
        .repository_access_token(
            installation_id.unwrap_or_default(),
            &repo.organization_name,
            &repo.repository_name,
            &scope.permissions,
        )
        .await
        .map_err(|error| AiError::BadData(error.to_string()))?;
    let expires_at = minted.expires_at.clone().unwrap_or_else(|| {
        (Utc::now() + chrono::Duration::hours(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    });
    Ok(Json(json!({
        "token": minted.token,
        "expiresAt": expires_at,
        "repositoryUrl": format!(
            "https://github.com/{}/{}.git",
            repo.organization_name, repo.repository_name
        ),
        "organizationName": repo.organization_name,
        "repositoryName": repo.repository_name,
        "serverOpensPullRequest": scope.server_opens_pull_request,
    })))
}

/// Whether a run's token is handed whatever the open pull request cap says (`isCapExempt`):
/// a run that opens no pull request of its own (a review, a revision of one that is open,
/// a CI repair) cannot add to the review queue, and neither can a request from Code whose
/// task has an open pull request in this repository, which it pushes to.
pub(super) async fn is_cap_exempt(
    state: &AiState,
    run: &AiRunRecord,
    repository_id: &str,
) -> Result<bool, AiError> {
    let task_type = CodeFixTaskType::from_database_value(run.code_fix_task_type.as_deref());
    if !task_type.opens_new_pull_request() {
        return Ok(true);
    }
    if !CodeFixTaskType::is_code_request(run.code_fix_task_type.as_deref())
        || !run
            .code_repository_id
            .as_deref()
            .is_some_and(|asked_in| asked_in.eq_ignore_ascii_case(repository_id))
    {
        return Ok(false);
    }
    let (Some(pool), Ok(project_id), Ok(repository_id), Ok(run_id)) = (
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(&run.project_id),
        Uuid::parse_str(repository_id),
        Uuid::parse_str(&run.id),
    ) else {
        return Ok(false);
    };
    // `CodeTaskThread.findWorkingPullRequest`: a pull request of the task's runs - the
    // task the run is a turn of, or the run itself - that is still open, on a branch, in
    // the task's repository.
    let working = sqlx::query(
        r#"WITH task AS (
             SELECT COALESCE(r."codeTaskId", r."_id") AS id FROM "AIRun" r
             WHERE r."_id" = $3 AND r."projectId" = $1
           )
           SELECT 1 FROM "AIAgentTaskPullRequest" pr
           WHERE pr."projectId" = $1
             AND pr."deletedAt" IS NULL
             AND pr."codeRepositoryId" = $2
             AND COALESCE(NULLIF(pr."pullRequestState", ''), 'open') = 'open'
             AND COALESCE(pr."headRefName", '') <> ''
             AND pr."aiRunId" IN (
               SELECT r."_id" FROM "AIRun" r, task
               WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
                 AND (r."_id" = task.id OR r."codeTaskId" = task.id)
             )
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(repository_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| {
        AiError::Internal(format!("Reading the task's pull requests failed: {error}"))
    })?;
    Ok(working.is_some())
}

/// `POST /api/ai-agent-data/open-pull-request` (Node's `AIAgentDataAPI`): opens the pull
/// request of a fix the worker pushed, as OneUptime, on the repository's host - with the
/// GitHub App's installation, which never leaves the server - and records what the host
/// answered. Nothing is recorded that the host did not open: where this server cannot open
/// one, it says so and writes no row.
///
/// A worker opens one only for the run it claimed and still holds, in a repository of the
/// run's project (a request from Code only in the repository it was asked in), from the
/// branch the run pushed (named after it) into another, and one per repository: asked again,
/// it answers with the one it opened.
pub(super) async fn code_fix_open_pr(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| AiError::BadData(NO_TASK_MESSAGE.to_string()))?;
    let request = FixPullRequestRequest::read(&body)?;
    let run = state
        .pipeline_store
        .get_run(task_id)
        .await?
        .filter(|run| run.run_type == "CodeFix")
        .filter(|run| authorize_agent_run(agent.as_ref(), run, CodeFixRunAccess::Work).is_ok())
        .ok_or_else(|| AiError::BadData(TASK_NOT_FOUND_MESSAGE.to_string()))?;

    let task_type = CodeFixTaskType::from_database_value(run.code_fix_task_type.as_deref());
    if !task_type.opens_new_pull_request() {
        return Err(AiError::BadData(OPENS_NO_PULL_REQUEST_MESSAGE.to_string()));
    }
    let repository = state
        .pipeline_store
        .get_code_repository(&request.code_repository_id)
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
        .ok_or_else(|| AiError::BadData(REPOSITORY_NOT_IN_PROJECT_MESSAGE.to_string()))?;
    if CodeFixTaskType::is_code_request(run.code_fix_task_type.as_deref())
        && !run
            .code_repository_id
            .as_deref()
            .is_some_and(|asked_in| asked_in.eq_ignore_ascii_case(&repository.id))
    {
        return Err(AiError::BadData(
            ASKED_IN_ANOTHER_REPOSITORY_MESSAGE.to_string(),
        ));
    }
    ensure_worker_works_in_repository(&state, agent.as_ref(), &repository.id).await?;
    if request.head_ref_name == request.base_ref_name
        || !is_branch_of_run(&request.head_ref_name, &run.id)
    {
        return Err(AiError::BadData(NOT_THE_RUNS_BRANCH_MESSAGE.to_string()));
    }

    // One per repository: asked again (an answer the worker did not get), it is answered
    // with the one it opened; asked for another branch, it is refused.
    if let Some(recorded) = state
        .pipeline_store
        .find_recorded_pull_request(&run.id, &repository.id)
        .await?
    {
        if recorded.head_ref_name.as_deref() != Some(request.head_ref_name.as_str()) {
            return Err(AiError::BadData(format!(
                "This task opened its pull request in this repository already, from another branch. {}",
                recorded.pull_request_url.as_deref().unwrap_or_default()
            )));
        }
        let title = if recorded.title.is_empty() {
            request.title.clone()
        } else {
            recorded.title
        };
        return Ok(Json(json!({
            "success": true,
            "pullRequestId": recorded.id,
            "pullRequestUrl": recorded.pull_request_url.unwrap_or_default(),
            "pullRequestNumber": recorded.pull_request_number,
            "hostPullRequestId": recorded.pull_request_id,
            "title": title,
            "isNew": false,
        })));
    }

    let OpenedFix {
        pull_request: opened,
        asked,
    } = pull_request_opener::open(
        state.pipeline_store.as_ref(),
        state.github_app.as_deref(),
        state.code_hosts.as_ref(),
        &repository,
        &request,
    )
    .await
    .inspect_err(|error| {
        tracing::warn!(
            run_id = %run.id,
            repository = %format!("{}/{}", repository.organization_name, repository.repository_name),
            error = %error,
            "No pull request was opened for the code fix"
        );
    })?;

    let mut pull_request = PullRequestRecord::new_open(
        Uuid::new_v4().to_string(),
        run.project_id.clone(),
        opened.title.clone(),
    );
    pull_request.ai_run_id = Some(run.id.clone());
    // Only an `"AIAgent"` row is named (the column's foreign key): a Runner is no AI agent.
    pull_request.ai_agent_id = match agent.as_ref() {
        Some(identity) => identity.ai_agent_table_id().map(ToString::to_string),
        None => opt_str(&body, "aiAgentId").map(ToString::to_string),
    };
    pull_request.code_repository_id = Some(repository.id.clone());
    pull_request.pull_request_url = Some(opened.html_url.clone());
    pull_request.pull_request_number = i32::try_from(opened.number).ok();
    pull_request.pull_request_id = Some(opened.id);
    pull_request.description = Some(request.body.chars().take(500).collect());
    pull_request.head_ref_name = Some(request.head_ref_name.clone());
    pull_request.base_ref_name = Some(request.base_ref_name.clone());
    pull_request.repo_organization_name = Some(repository.organization_name.clone());
    pull_request.repo_name = Some(repository.repository_name.clone());
    pull_request.runner_verification_status = request.runner_verification_status.clone();
    pull_request.runner_verification_summary = request
        .runner_verification_summary
        .as_deref()
        .filter(|summary| !summary.is_empty())
        .map(|summary| summary.chars().take(500).collect());
    pull_request.reproduction = request
        .reproduction
        .as_ref()
        .map(FixReproductionEvidence::to_json);
    let (recorded, created) = state
        .pipeline_store
        .record_opened_pull_request(pull_request)
        .await?;
    if created {
        let _ = state
            .pipeline_store
            .append_run_event(AppendRunEventInput {
                id: None,
                project_id: run.project_id.clone(),
                ai_run_id: run.id.clone(),
                event_type: "ActionExecuted".to_string(),
                sequence: None,
                tool_name: Some("open_pull_request".to_string()),
                tool_arguments: None,
                result_summary: Some(json!({
                    "message": format!("Opened pull request: {} \u{2014} {}", opened.title, opened.html_url),
                })),
                content_payload: None,
                citation_id: None,
                user_id: None,
            })
            .await?;
        if let Some(told) = state.pull_request_opened() {
            told.opened(&run.project_id, &run.id, &opened.html_url, &opened.title)
                .await;
        }
    }
    tracing::info!(
        run_id = %run.id,
        pull_request = %opened.html_url,
        is_new = opened.is_new,
        "Opened the code fix's pull request"
    );
    let mut answer = json!({
        "success": true,
        "pullRequestId": recorded.id,
        "pullRequestUrl": opened.html_url,
        "pullRequestNumber": opened.number,
        "hostPullRequestId": opened.id,
        "title": opened.title,
        "isNew": opened.is_new,
    });
    if !asked.reviewers.is_empty() {
        answer["requestedReviewers"] = json!(asked.reviewers);
    }
    if !asked.team_reviewers.is_empty() {
        answer["requestedTeamReviewers"] = json!(asked.team_reviewers);
    }
    Ok(Json(answer))
}

/// `POST /api/ai-agent-data/record-pull-request` (Node's `AIAgentDataAPI`): a pull (or
/// merge) request the worker opened itself - on a Git server only its Runner reaches -
/// recorded on its run, once ([`pull_request_record::record`]). Idempotent: a worker
/// retries a record whose answer it did not get, and a pull request the run recorded
/// already answers with its row. Only for a run the worker may report on, and a repository
/// of the run's project.
pub(super) async fn code_fix_record_pr(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let fields = ReportedPullRequest::read(&body)?;
    // The run gives the project the pull request is recorded in, and is the one the worker
    // must hold.
    let run =
        load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Report).await?;
    let ai_agent_id = match agent.as_ref() {
        Some(identity) => identity.ai_agent_table_id().map(ToString::to_string),
        None => opt_str(&body, "aiAgentId").map(ToString::to_string),
    };
    let (recorded, created) = pull_request_record::record(
        state.pipeline_store.as_ref(),
        &run,
        ai_agent_id,
        &fields,
        state.pull_request_opened(),
    )
    .await?
    .ok_or_else(|| {
        AiError::BadData(pull_request_record::REPOSITORY_NOT_FOUND_MESSAGE.to_string())
    })?;
    tracing::debug!(
        run_id = %run.id,
        pull_request = %fields.pull_request_url,
        created,
        "Recorded the pull request a worker opened"
    );
    Ok(Json(json!({
        "success": true,
        "pullRequestId": recorded.id,
    })))
}

/// `POST /api/ai-agent-data/post-github-review` (Node's `AIAgentGitHubAPI`): posts the
/// agent's review on the run's own pull request, on GitHub, as the OneUptime GitHub App.
/// The repository and the pull request are the run's - the worker sends only words - and
/// the review is a comment: it approves nothing and asks for no change. Where it cannot be
/// posted, nothing claims it was.
pub(super) async fn code_fix_post_github_review(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let run = load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Work).await?;
    let task_type = run
        .code_fix_task_type
        .as_deref()
        .filter(|value| CodeFixTaskType::is_valid_task_type(value))
        .map(|value| CodeFixTaskType::from_database_value(Some(value)));
    let github = GitHubTaskContext::read(run.task_context.as_ref())
        .filter(|_| task_type.is_some_and(CodeFixTaskType::is_github_task_type))
        .ok_or_else(|| AiError::BadData(NOT_A_GITHUB_TASK_MESSAGE.to_string()))?;
    if state
        .pipeline_store
        .get_code_repository(&github.code_repository_id)
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
        .is_none()
    {
        return Err(AiError::BadData(
            REPOSITORY_NO_LONGER_CONNECTED_MESSAGE.to_string(),
        ));
    }
    // The installation the run names must still be its project's: it may have been
    // uninstalled or moved while the run was queued.
    let bound = state
        .pipeline_store
        .project_github_installation_id(&run.project_id)
        .await?;
    if bound.as_deref() != Some(github.installation_id.as_str()) {
        tracing::error!(
            run_id = %run.id,
            installation_id = %github.installation_id,
            "Refusing to post a review: the run's GitHub App installation is not bound to its project"
        );
        return Err(AiError::BadData(
            GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE.to_string(),
        ));
    }
    let pull_request_number = github
        .pull_request_number
        .filter(|_| {
            task_type == Some(CodeFixTaskType::GitHubPullRequestReview)
                && github.command_type == REVIEW_COMMAND
        })
        .ok_or_else(|| AiError::BadData(NOT_A_REVIEW_MESSAGE.to_string()))?;
    let review_body = body
        .get("body")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| AiError::BadData(BODY_REQUIRED_MESSAGE.to_string()))?;
    let comments = parse_review_comments(body.get("comments"));
    let app = state
        .github_app
        .as_deref()
        .ok_or_else(|| AiError::BadData(GITHUB_APP_NOT_CONFIGURED_MESSAGE.to_string()))?;
    let review_text: String = review_body.chars().take(MAX_REVIEW_BODY_LENGTH).collect();
    let review_url = app
        .create_pull_request_review(&PullRequestReview {
            installation_id: &github.installation_id,
            organization_name: &github.organization_name,
            repository_name: &github.repository_name,
            pull_request_number,
            body: &review_text,
            comments: &comments,
        })
        .await
        .map_err(|error| AiError::BadData(error.to_string()))?;
    tracing::info!(
        run_id = %run.id,
        pull_request = %format!(
            "{}/{}#{pull_request_number}",
            github.organization_name, github.repository_name
        ),
        "Posted an AI review"
    );
    Ok(Json(json!({
        "success": true,
        "reviewUrl": review_url,
        "inlineCommentsRequested": comments.len(),
    })))
}

pub(super) fn parse_runner_llm_messages(body: &Map<String, Value>) -> Vec<LLMMessage> {
    if let Some(arr) = body.get("messages").and_then(Value::as_array) {
        let mut parsed = Vec::with_capacity(arr.len());
        for entry in arr {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let role = obj
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("user")
                .trim()
                .to_ascii_lowercase();
            let raw_content = obj.get("content").and_then(Value::as_str).unwrap_or("");
            let content = sanitize_untrusted_code_fix_text(raw_content);
            match role.as_str() {
                "system" => parsed.push(LLMMessage::system(content)),
                "assistant" => {
                    let tool_calls = obj
                        .get("toolCalls")
                        .and_then(Value::as_array)
                        .map(|calls| {
                            calls
                                .iter()
                                .filter_map(|c| {
                                    let map = c.as_object()?;
                                    let id = map.get("id")?.as_str()?.to_string();
                                    let name = map.get("name")?.as_str()?.to_string();
                                    let args = map
                                        .get("arguments")
                                        .and_then(Value::as_object)
                                        .cloned()
                                        .unwrap_or_default();
                                    Some(LLMToolCall {
                                        id,
                                        name,
                                        arguments: args,
                                        arguments_parse_error: None,
                                    })
                                })
                                .collect::<Vec<_>>()
                        })
                        .filter(|v| !v.is_empty());
                    parsed.push(LLMMessage::assistant(content, tool_calls));
                }
                "tool" => {
                    let call_id = obj
                        .get("toolCallId")
                        .and_then(Value::as_str)
                        .unwrap_or("tool-call");
                    parsed.push(LLMMessage::tool(call_id, content));
                }
                _ => parsed.push(LLMMessage::user(content)),
            }
        }
        if !parsed.is_empty() {
            return parsed;
        }
    }
    let prompt = opt_str(body, "prompt").unwrap_or("Continue code fix");
    vec![
        LLMMessage::system("You are OneUptime AI Code-Fix assistant."),
        LLMMessage::user(sanitize_untrusted_code_fix_text(prompt)),
    ]
}

pub(super) fn parse_runner_llm_tools(
    body: &Map<String, Value>,
    agent: Option<&AiAgentRecord>,
) -> Option<Vec<LLMToolDefinition>> {
    let arr = body.get("tools")?.as_array()?;
    let strip_command_tool = agent.is_some_and(AiAgentRecord::is_global_runner);
    let defs: Vec<LLMToolDefinition> = arr
        .iter()
        .filter_map(|entry| {
            let map = entry.as_object()?;
            let name = map.get("name")?.as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            if strip_command_tool && name == CODE_AGENT_COMMAND_TOOL_NAME {
                return None;
            }
            let description = map
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let input_schema = map
                .get("inputSchema")
                .or_else(|| map.get("parameters"))
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            Some(LLMToolDefinition {
                name: name.to_string(),
                description,
                input_schema,
            })
        })
        .collect();
    if defs.is_empty() {
        None
    } else {
        Some(defs)
    }
}

/// `/ai-agent-data/llm-completion`: one model call of a coding agent ([`code_fix_llm_answer`]).
/// A call it does not answer is refused in its words, which also name the kind of failure they
/// tell (`failureKind`, by the classifier the queue of AI runs uses): the Runner makes a failed
/// call again, or cuts its conversation to fit, by it - as Node's Runner did reading the words
/// with `AIRunRetryPolicy`, which a Runner here does not hold.
pub(super) async fn code_fix_llm_completion(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Response {
    match code_fix_llm_answer(state, headers, client, body).await {
        Ok(answer) => answer.into_response(),
        Err(refusal) => model_call_refusal(&refusal),
    }
}

/// The answer to a model call the server refused, or that failed: the error's own envelope and
/// status, with the kind of failure its words tell (`failureKind`), also where the answer does
/// not have them.
pub(super) fn model_call_refusal(refusal: &AiError) -> Response {
    let kind = classify_failure(&refusal.to_string());
    refusal.answer_with(Some(&Map::from_iter([(
        "failureKind".to_string(),
        json!(kind.as_str()),
    )])))
}

pub(super) async fn code_fix_llm_answer(
    state: Arc<AiState>,
    headers: HeaderMap,
    client: AgentClient,
    body: Map<String, Value>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    // Node's `AIAgentDataAPI` `/ai-agent-data/llm-completion`: `taskId` is unconditionally
    // required so every model call is held to a claimed `Running` `CodeFix` run and its
    // `CodeRunHold` caps (never falling back to an arbitrary caller-supplied `projectId`).
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let run =
        load_code_fix_run_opaque(&state, agent.as_ref(), task_id, CodeFixRunAccess::Work).await?;
    let project_id = run.project_id.clone();

    // The run's limits and what it has used (`CodeFixAgentCompletion.execute`): a call past a
    // cap, or long past the run's time, is refused; one past its time is served as its answer,
    // without tools.
    let hold = CodeRunHold::read(&state, &run).await?;
    let answer_only = match hold.decision(Utc::now().timestamp_millis()) {
        CodeAgentLimitDecision::Refused(reason) => return Err(AiError::BadData(reason)),
        CodeAgentLimitDecision::AnswerWithoutTools => true,
        CodeAgentLimitDecision::Allowed => false,
    };

    state
        .gate_ai_call(&project_id, AI_CODE_FIX_FEATURE, None, None)
        .await?;
    let started_at = Utc::now();
    let mut messages = parse_runner_llm_messages(&body);
    let asked = new_messages(&messages);
    let notes_tokens =
        rule_notes::put_before_prompt(state.pipeline_store.as_ref(), &run, &mut messages).await;
    // A run whose time is up gets its answer, not more tools.
    let tools = if answer_only {
        None
    } else {
        parse_runner_llm_tools(&body, agent.as_ref())
    };
    if let Some(project_llm) = &state.project_llm {
        // Node's `CodeFixAgentCompletion.execute`: the project's provider through the AI
        // service, logged against the run and its incident or alert, the prompt kept out of the
        // AI Log, embedded files kept for the coding agent, at most 16,384 output tokens a call.
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| AiError::BadData("Invalid projectId".to_string()))?;
        let mut request = AiLogRequest::new(project_uuid, AI_CODE_FIX_FEATURE, messages);
        request.tools = tools;
        request.max_tokens = Some(
            body.get("maxTokens")
                .and_then(Value::as_u64)
                .filter(|max| *max > 0)
                .map_or(CODE_FIX_MAX_TOKENS_PER_COMPLETION_CALL, |max| {
                    u32::try_from(max)
                        .unwrap_or(CODE_FIX_MAX_TOKENS_PER_COMPLETION_CALL)
                        .min(CODE_FIX_MAX_TOKENS_PER_COMPLETION_CALL)
                }),
        );
        request.store_content_previews = false;
        request.keep_embedded_data = true;
        request.ai_run_id = Uuid::parse_str(run.id.trim()).ok();
        request.llm_provider_id = code_fix_run_provider(
            &state,
            project_llm.as_ref(),
            project_uuid,
            &run,
            Some(&hold),
        )
        .await?;
        request.incident_id = run
            .triggered_by_incident_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id.trim()).ok());
        if request.incident_id.is_none() {
            request.alert_id = run
                .triggered_by_alert_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id.trim()).ok());
        }
        let answer = project_llm.execute_with_logging(request).await?;
        let _ = state
            .pipeline_store
            .touch_run_heartbeat(&run.id, Utc::now())
            .await;
        let log = &answer.llm_log;
        let total_tokens = u64::try_from(log.total_tokens).unwrap_or(0);
        let call_tokens = count_ai_tokens(&AiTokenUsageSum {
            model_name: log.model_name.clone(),
            total_tokens,
            cached_input_tokens: u64::try_from(log.cached_input_tokens).unwrap_or(0),
            cache_creation_tokens: u64::try_from(log.cache_creation_tokens).unwrap_or(0),
        });
        let output_tokens = u64::try_from(log.completion_tokens).unwrap_or(0);
        let tool_calls = if answer_only {
            Vec::new()
        } else {
            answer.tool_calls.unwrap_or_default()
        };
        let call = ModelCall {
            asked,
            content: &answer.content,
            tool_calls: &tool_calls,
            stop_reason: answer.stop_reason,
            model_name: log.model_name.as_deref(),
            duration_ms: log.duration_ms,
            output_tokens,
            total_tokens,
        };
        call.keep(&state, &run, &hold).await;
        let context_window_tokens = code_fix_context_window(&state, &answer.llm_log)
            .await
            .map(|tokens| tokens.saturating_sub(notes_tokens));
        let mut reply =
            code_fix_completion_answer(answer.content, tool_calls, context_window_tokens);
        hold.tell(&mut reply, call_tokens, output_tokens);
        return Ok(Json(reply));
    }
    let req = LLMCompletionRequest {
        messages,
        temperature: body
            .get("temperature")
            .and_then(Value::as_f64)
            .or(Some(0.2)),
        max_tokens: body
            .get("maxTokens")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .or(Some(2_048)),
        additional_params: None,
        tools,
        request_timeout_in_ms: None,
        request_retries: Some(0),
        protect_request_parameters: true,
        include_provider_error_details: false,
        prompt_cache_key: None,
        llm_provider_config: state.default_provider.clone(),
    }
    .into_interactive();
    let resp = state.llm_backend.complete(&req).await?;
    let usage = resp.usage.unwrap_or_default();
    state
        .record_usage_and_log_with_timing(
            &project_id,
            AI_CODE_FIX_FEATURE,
            resp.model_name
                .as_deref()
                .unwrap_or_else(|| state.default_provider.llm_type.default_model()),
            &usage,
            None,
            None,
            started_at,
        )
        .await;
    let _ = state
        .pipeline_store
        .touch_run_heartbeat(&run.id, Utc::now())
        .await;
    let call_tokens = count_ai_tokens(&AiTokenUsageSum {
        model_name: resp.model_name.clone(),
        total_tokens: usage.total_tokens,
        cached_input_tokens: usage.cached_input_tokens.unwrap_or(0),
        cache_creation_tokens: usage.cache_creation_tokens.unwrap_or(0),
    });
    let tool_calls = if answer_only {
        Vec::new()
    } else {
        resp.tool_calls.unwrap_or_default()
    };
    let call = ModelCall {
        asked,
        content: &resp.content,
        tool_calls: &tool_calls,
        stop_reason: resp.stop_reason,
        model_name: resp
            .model_name
            .as_deref()
            .or(state.default_provider.model_name.as_deref()),
        duration_ms: Some((Utc::now() - started_at).num_milliseconds()),
        output_tokens: usage.completion_tokens,
        total_tokens: usage.total_tokens,
    };
    call.keep(&state, &run, &hold).await;
    let context_window_tokens = llm_context_window::context_window_tokens(
        Some(llm_context_window::llm_type_name(
            state.default_provider.llm_type,
        )),
        resp.model_name
            .as_deref()
            .or(state.default_provider.model_name.as_deref()),
        None,
    )
    .map(|tokens| tokens.saturating_sub(notes_tokens));
    let mut reply = code_fix_completion_answer(resp.content, tool_calls, context_window_tokens);
    hold.tell(&mut reply, call_tokens, usage.completion_tokens);
    Ok(Json(reply))
}

/// A model call of a coding agent that was answered, as the Log of its task shows it.
struct ModelCall<'a> {
    /// The messages this call was the first to send.
    asked: Vec<Value>,
    content: &'a str,
    /// The tools the agent is given to run: none for a run whose time is up.
    tool_calls: &'a [LLMToolCall],
    stop_reason: Option<StopReason>,
    model_name: Option<&'a str>,
    duration_ms: Option<i64>,
    output_tokens: u64,
    total_tokens: u64,
}

impl ModelCall<'_> {
    /// Writes the call as a step of `run` (`CodeFixAgentCompletion.execute`), whose `hold` was
    /// read before it. What was asked and answered goes to the step's content only: it holds
    /// source code, and the Log alone reads it, for the project's owners and admins, while the AI
    /// Logs keep none of it. The agent gets its answer all the same when the step cannot be
    /// stored.
    async fn keep(self, state: &AiState, run: &AiRunRecord, hold: &CodeRunHold) {
        let number = hold.usage.completion_calls.saturating_add(1);
        let most = hold
            .limits
            .run
            .max_llm_calls
            .map_or_else(String::new, |most| format!(" of {most}"));
        let outcome = if self.tool_calls.is_empty() {
            "returned a final answer".to_string()
        } else {
            format!("requested {} tool call(s)", self.tool_calls.len())
        };
        let stop_reason = match self.stop_reason {
            Some(StopReason::Length) => StopReason::Length,
            _ if self.tool_calls.is_empty() => StopReason::Stop,
            _ => StopReason::ToolUse,
        };
        let tool_calls: Vec<Value> = self
            .tool_calls
            .iter()
            .map(|call| json!({ "id": call.id, "name": call.name, "arguments": call.arguments }))
            .collect();
        let mut content = Map::from_iter([
            ("requestMessages".to_string(), Value::Array(self.asked)),
            ("responseContent".to_string(), json!(self.content)),
            ("responseToolCalls".to_string(), Value::Array(tool_calls)),
            ("stopReason".to_string(), json!(stop_reason)),
            ("completionTokens".to_string(), json!(self.output_tokens)),
            ("totalTokens".to_string(), json!(self.total_tokens)),
        ]);
        if let Some(model_name) = self.model_name {
            content.insert("modelName".to_string(), json!(model_name));
        }
        let step = AppendRunEventInput {
            project_id: run.project_id.clone(),
            ai_run_id: run.id.clone(),
            event_type: "LlmCallCompleted".to_string(),
            result_summary: Some(json!({
                "durationInMs": self.duration_ms,
                "message": format!("LLM call {number}{most} — {outcome}"),
            })),
            content_payload: Some(Value::Object(clamp_payload(content))),
            ..AppendRunEventInput::default()
        };
        if let Err(error) = state.pipeline_store.append_run_event(step).await {
            tracing::error!(
                "Could not keep model call {number} of code-fix run {} in its log: {error}",
                run.id
            );
        }
    }
}

/// The LLM provider a code-fix run's call uses (`CodeFixAgentCompletion.execute`): the one the
/// rule behind the run picked (`AIRun.llmProviderId`), when it can be used; otherwise the
/// project's own provider, else the global one (`getLlmProviderForMeteredAgentPath`). On the
/// run's first call, a run a rule picked a provider for says which it uses, or why another, as a
/// step of its task. `None` leaves the call to resolve the project's provider itself, as on a
/// server that reads no providers here.
pub(super) async fn code_fix_run_provider(
    state: &AiState,
    project_llm: &dyn ProjectLlm,
    project_id: Uuid,
    run: &AiRunRecord,
    hold: Option<&CodeRunHold>,
) -> Result<Option<Uuid>, AiError> {
    let picked = run
        .llm_provider_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok());
    let choice = project_llm.decide_llm_provider(project_id, picked).await;
    let used = if choice.llm_provider_id.is_some() {
        choice.provider_row.clone()
    } else {
        match &state.llm_provider_store {
            Some(store) => provider_for_metered_agent_path(store.as_ref(), project_id).await?,
            None => None,
        }
    };
    let is_first_call = hold.is_some_and(|hold| hold.usage.completion_calls == 0);
    if let Some(activity) = choice
        .fallback_activity(used.as_ref())
        .filter(|_| is_first_call)
    {
        let noted = AppendRunEventInput {
            id: None,
            project_id: run.project_id.clone(),
            ai_run_id: run.id.clone(),
            user_id: None,
            sequence: None,
            event_type: "ProgressLog".to_string(),
            tool_name: None,
            tool_arguments: None,
            result_summary: Some(activity.event_summary()),
            citation_id: None,
            content_payload: None,
        };
        if let Err(error) = state.pipeline_store.append_run_event(noted).await {
            tracing::error!(
                "Could not note which LLM provider code-fix run {} uses: {error}",
                run.id
            );
        }
    }
    Ok(choice
        .llm_provider_id
        .or_else(|| used.map(|provider| provider.id)))
}

/// A run a model call is about, held to its limits (`CodeFixAgentCompletion.execute`): what its
/// project set, what it had used before the call, and when it was claimed.
#[derive(Debug)]
pub(super) struct CodeRunHold {
    pub(super) limits: CodeRunLimits,
    pub(super) usage: RunCompletionUsage,
    pub(super) started_at: Option<DateTime<Utc>>,
    /// The production telemetry calls the server ran for it (`toolCallCount`).
    pub(super) tool_calls: u64,
}

impl CodeRunHold {
    /// Reads `run`'s limits (`AIRunLimitsReader.read`: a project that cannot be read runs with
    /// the defaults) and its usage, from its own AI Logs (`getRunCompletionUsage`); a server
    /// without an AI Log store (a test's) counts none.
    pub(super) async fn read(state: &AiState, run: &AiRunRecord) -> Result<Self, AiError> {
        let settings = match (&state.project_store, Uuid::parse_str(run.project_id.trim())) {
            (Some(store), Ok(project_id)) => {
                match store.project_run_limit_settings(project_id).await {
                    Ok(settings) => settings,
                    Err(error) => {
                        tracing::error!(
                            %project_id,
                            %error,
                            "AI: could not read the run limits of the project; running with the defaults"
                        );
                        None
                    }
                }
            }
            _ => None,
        };
        let usage = match (&state.log_store, Uuid::parse_str(run.id.trim())) {
            (Some(store), Ok(run_id)) => store.run_completion_usage(run_id).await?,
            _ => RunCompletionUsage::default(),
        };
        Ok(Self {
            limits: CodeRunLimits::from_settings(settings.as_ref()),
            usage,
            started_at: run.started_at,
            tool_calls: u64::try_from(run.tool_call_count).unwrap_or(0),
        })
    }

    /// Whether the run may make one more model call at `now_ms`.
    pub(super) fn decision(&self, now_ms: i64) -> CodeAgentLimitDecision {
        evaluate_run_limits(
            &self.limits.run,
            self.usage.completion_calls,
            self.usage.tokens(),
            now_ms,
            self.limits.deadline_at_ms(self.started_at),
        )
    }

    /// Tells the worker, on `reply`, the run's limits and what it has used with this call, which
    /// counted `call_tokens` and wrote `call_output_tokens` (`limits`), and the same for a Runner
    /// from before the run limits (`budget`).
    pub(super) fn tell(&self, reply: &mut Value, call_tokens: u64, call_output_tokens: u64) {
        let usage = CodeAgentRunUsage::after_call(&self.usage, self.tool_calls, call_tokens);
        let Some(reply) = reply.as_object_mut() else {
            return;
        };
        reply.insert(
            "limits".to_string(),
            answer_limits(
                &self.limits,
                self.started_at,
                &usage,
                Utc::now().timestamp_millis(),
            ),
        );
        reply.insert(
            "budget".to_string(),
            legacy_budget(
                &self.limits.run,
                usage.model_calls_used,
                self.usage.output_tokens.saturating_add(call_output_tokens),
                self.tool_calls,
            ),
        );
    }
}

/// The most output tokens one completion of the coding agent may ask for
/// (`MAX_TOKENS_PER_COMPLETION_CALL`).
pub(super) const CODE_FIX_MAX_TOKENS_PER_COMPLETION_CALL: u32 = 16_384;

/// The answer of `/ai-agent-data/llm-completion`: Node's `stopReason` is `tool_use` when the
/// model asked for tools and `stop` otherwise.
/// The window of the model a code-fix call went to (`CodeFixAgentCompletion.getContextWindowTokens`,
/// `LLMContextWindow`): by the AI Log's provider type and model - an Ollama provider's by the
/// `num_ctx` of its own Additional Parameters, read from it with any type the log lacks. None
/// when OneUptime cannot tell: the worker keeps its default size.
pub(super) async fn code_fix_context_window(state: &AiState, log: &LlmLogRecord) -> Option<u64> {
    let needs_provider = log
        .llm_type
        .as_deref()
        .is_none_or(|llm_type| llm_type == "Ollama");
    let provider = match (&state.llm_provider_store, log.llm_provider_id) {
        (Some(store), Some(id)) if needs_provider => store.provider_by_id(id).await.ok().flatten(),
        _ => None,
    };
    let llm_type = log.llm_type.as_deref().or_else(|| {
        provider
            .as_ref()
            .and_then(|provider| provider.llm_type.as_deref())
    });
    let model_name = log.model_name.as_deref().or_else(|| {
        provider
            .as_ref()
            .and_then(|provider| provider.model_name.as_deref())
    });
    llm_context_window::context_window_tokens(
        llm_type,
        model_name,
        provider
            .as_ref()
            .and_then(|provider| provider.additional_params.as_ref()),
    )
}

/// The answer to a model call as a Runner reads it. `context_window_tokens` is what the model
/// reads of the agent's own conversation: its window, but for the notes put before the prompt.
pub(super) fn code_fix_completion_answer(
    content: String,
    tool_calls: Vec<LLMToolCall>,
    context_window_tokens: Option<u64>,
) -> Value {
    let tool_calls: Vec<Value> = tool_calls
        .into_iter()
        .map(|tc| {
            json!({
                "id": tc.id,
                "name": tc.name,
                "arguments": Value::Object(tc.arguments),
            })
        })
        .collect();
    let stop_reason = if tool_calls.is_empty() {
        "stop"
    } else {
        "tool_use"
    };
    json!({
        "content": content,
        "toolCalls": tool_calls,
        "stopReason": stop_reason,
        "message": {
            "role": "assistant",
            "content": content,
            "toolCalls": tool_calls,
        },
        // How many tokens one request to the model may hold (`LLMContextWindow`): the worker
        // sizes its conversation to it, and keeps its default size when it is null.
        "contextWindowTokens": context_window_tokens,
    })
}

/// Parses `taskId` as Node's `AIAgentTelemetryAPI.readTaskId`: must be a non-empty valid UUID.
pub(super) fn read_telemetry_task_id(body: Option<&Map<String, Value>>) -> Result<Uuid, AiError> {
    let raw = body
        .and_then(|map| map.get("taskId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    Uuid::parse_str(raw).map_err(|_| AiError::BadData("taskId is required".to_string()))
}

/// Validates the run a telemetry request names, matching Node's `CodeAgentTelemetryScope.readRun`:
/// a `Running` `CodeFix` run in a project the agent may serve, claimed by that agent. A missing
/// run and one belonging to another project answer identically (`"Task not found"`).
pub(super) async fn read_telemetry_run(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run_id: Uuid,
) -> Result<CodeAgentTelemetryRun, AiError> {
    let run = state
        .pipeline_store
        .get_run(&run_id.to_string())
        .await?
        .ok_or_else(|| AiError::BadData("Task not found".to_string()))?;
    let project_id = Uuid::parse_str(run.project_id.trim())
        .map_err(|_| AiError::BadData("Task not found".to_string()))?;
    if let Some(identity) = agent {
        if !identity.is_global_runner() {
            let allowed = identity
                .project_id
                .as_deref()
                .is_some_and(|owned| owned.eq_ignore_ascii_case(&run.project_id));
            if !allowed {
                return Err(AiError::BadData("Task not found".to_string()));
            }
        }
    }
    if run.run_type != "CodeFix" {
        return Err(AiError::BadData(
            "Production telemetry is only served for code-fix runs".to_string(),
        ));
    }
    if run.status != "Running" {
        return Err(AiError::BadData(format!(
            "This task is not running (status: {}) — production telemetry is only served for claimed, running tasks",
            run.status
        )));
    }
    if let Some(identity) = agent {
        let claimed_by_caller = run
            .ai_agent_id
            .as_deref()
            .is_some_and(|claimed| claimed.eq_ignore_ascii_case(&identity.id));
        if !claimed_by_caller {
            return Err(AiError::BadData(
                "This task is claimed by a different agent — production telemetry is only served to the agent that claimed the run"
                    .to_string(),
            ));
        }
    }
    let task_type = ou_code_host::task_type::CodeFixTaskType::from_database_value(
        run.code_fix_task_type.as_deref(),
    );
    Ok(CodeAgentTelemetryRun {
        run,
        run_id,
        project_id,
        task_type,
    })
}

/// Resolves what production telemetry `telemetry_run` is offered (`CodeAgentTelemetryScope.getOffer`).
pub(super) async fn get_telemetry_offer(
    state: &AiState,
    telemetry_run: &CodeAgentTelemetryRun,
) -> Result<CodeAgentTelemetryOffer, AiError> {
    if let Some(scope) = &state.telemetry_scope {
        return scope.get_offer(telemetry_run).await.map_err(AiError::from);
    }
    // Without PostgreSQL (in-memory tests), still apply Node's task-type and repository gates.
    if !CODE_AGENT_TELEMETRY_TASK_TYPES.contains(&telemetry_run.task_type) {
        return Ok(CodeAgentTelemetryOffer::Refused(
            "Production telemetry is offered to reviews and to fixes of an exception, a slow trace or an incident, and this task is none of them."
                .to_string(),
        ));
    }
    if telemetry_run
        .run
        .code_repository_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .is_none()
    {
        return Ok(CodeAgentTelemetryOffer::Refused(
            "This task works in no repository OneUptime knows, so there are no services whose telemetry it may read."
                .to_string(),
        ));
    }
    Ok(CodeAgentTelemetryOffer::Refused(
        "This task's repository is no longer connected to the project through the GitHub App, so OneUptime cannot tell which services it serves."
            .to_string(),
    ))
}

pub(super) async fn code_fix_telemetry_tools(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    raw: Bytes,
) -> Result<Json<Value>, AiError> {
    let body_map = match serde_json::from_slice::<Value>(&raw) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    };
    let agent = authenticate_ai_agent(&state, &client, &headers, body_map.as_ref()).await?;
    let task_id = read_telemetry_task_id(body_map.as_ref())?;
    let telemetry_run = read_telemetry_run(&state, agent.as_ref(), task_id).await?;
    let offer = get_telemetry_offer(&state, &telemetry_run).await?;
    let hold = CodeRunHold::read(&state, &telemetry_run.run).await?;
    let (limits, budget) = describe_limits(
        &hold.limits,
        hold.started_at,
        &hold.usage,
        hold.tool_calls,
        Utc::now().timestamp_millis(),
    );
    match offer {
        CodeAgentTelemetryOffer::Refused(reason) => Ok(Json(json!({
            "tools": [],
            "repository": Value::Null,
            "services": [],
            "reason": reason,
            "limits": limits,
            "budget": budget,
        }))),
        CodeAgentTelemetryOffer::Scoped(scope) => {
            let services: Vec<Value> = scope
                .services
                .iter()
                .map(|service| {
                    json!({
                        "id": service.id.to_string(),
                        "name": service.name,
                        "pathInRepository": service.path_in_repository,
                    })
                })
                .collect();
            Ok(Json(json!({
                "tools": code_agent_telemetry_tool_definitions(),
                "repository": scope.repository_full_name,
                "services": services,
                "reason": Value::Null,
                "limits": limits,
                "budget": budget,
            })))
        }
    }
}

pub(super) async fn code_fix_run_telemetry_tool(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    raw: Bytes,
) -> Result<Json<Value>, AiError> {
    let body = match serde_json::from_slice::<Value>(&raw) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = read_telemetry_task_id(Some(&body))?;
    let tool_name = body
        .get("toolName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| AiError::BadData("toolName is required".to_string()))?;

    let telemetry_run = read_telemetry_run(&state, agent.as_ref(), task_id).await?;
    let scope = match get_telemetry_offer(&state, &telemetry_run).await? {
        CodeAgentTelemetryOffer::Scoped(scope) => scope,
        CodeAgentTelemetryOffer::Refused(reason) => return Err(AiError::BadData(reason)),
    };

    if !is_code_agent_telemetry_tool(tool_name) {
        return Err(AiError::BadData(unknown_code_agent_telemetry_tool_message(
            tool_name,
        )));
    }

    let args = match body.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return Err(AiError::BadData(format!(
                "The arguments of {tool_name} must be a JSON object."
            )));
        }
    };

    // Validate arguments against scope BEFORE checking limits or reserving a call.
    let prepared =
        prepare_code_agent_telemetry_tool(tool_name, &args, &scope).map_err(AiError::BadData)?;

    let hold = CodeRunHold::read(&state, &telemetry_run.run).await?;
    let now_ms = Utc::now().timestamp_millis();
    if let Err(reason) = evaluate_tool_call(
        &hold.limits.run,
        hold.usage.completion_calls,
        hold.usage.tokens(),
        hold.tool_calls,
        now_ms,
        hold.limits.deadline_at_ms(hold.started_at),
    ) {
        return Err(AiError::BadData(reason));
    }

    let is_counted = state
        .pipeline_store
        .reserve_code_agent_tool_call(
            &telemetry_run.run.id,
            agent.as_ref().map(|a| a.id.as_str()),
            hold.limits.run.max_tool_calls,
        )
        .await?;
    if !is_counted {
        return Err(AiError::BadData(not_counted_refusal(
            hold.limits.run.max_tool_calls,
        )));
    }

    let stores = TelemetryToolStores {
        pool: state.pipeline_store.pg_pool().cloned(),
        db: state
            .telemetry_scope
            .as_ref()
            .map(|scope| Arc::clone(scope.db()))
            .or_else(|| state.pipeline_store.pg_service()),
        clickhouse: state.clickhouse_client.clone(),
    };
    let output: CodeAgentTelemetryToolOutput =
        match tokio::time::timeout(TELEMETRY_TOOL_TIMEOUT, prepared(stores)).await {
            Ok(Ok(result)) => result,
            Ok(Err(message)) => {
                tracing::error!(
                    tool = tool_name,
                    "Code agent telemetry tool {tool_name} failed: {message}"
                );
                CodeAgentTelemetryToolOutput {
                    text: failed_read_output(tool_name, &message),
                    row_count: 0,
                    citation_label: tool_name.to_string(),
                    is_truncated: false,
                }
            }
            Err(_) => {
                tracing::error!(
                    tool = tool_name,
                    "Code agent telemetry tool {tool_name} failed: the read timed out"
                );
                CodeAgentTelemetryToolOutput {
                    text: failed_read_output(tool_name, "the read timed out"),
                    row_count: 0,
                    citation_label: tool_name.to_string(),
                    is_truncated: false,
                }
            }
        };

    // A call proves the worker is alive, as a completion does.
    let _ = state
        .pipeline_store
        .touch_run_heartbeat(&telemetry_run.run.id, Utc::now())
        .await?;

    let (clipped, is_clipped) = clip_output(output.text);
    let (limits, budget) = describe_limits(
        &hold.limits,
        hold.started_at,
        &hold.usage,
        hold.tool_calls.saturating_add(1),
        Utc::now().timestamp_millis(),
    );

    Ok(Json(json!({
        "output": clipped,
        "rowCount": output.row_count,
        "citationLabel": output.citation_label,
        "isTruncated": output.is_truncated || is_clipped,
        "limits": limits,
        "budget": budget,
    })))
}

#[cfg(test)]
#[path = "code_fix_execution_tests.rs"]
mod code_fix_execution_tests;

// --- Billing, Usage & Provider / External MCP Config handlers ---
