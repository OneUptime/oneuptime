//! Real Kubernetes deploy rollback (`roll_back_change`), code-host write tools
//! (`open_code_pull_request`, `commit_code_to_branch`), and workflow updates (`update_workflow`)
//! on [`PgClickHouseToolExecutor`] (`#16084`).

use super::action_tools::{format_db_error, pg_select, pg_table, row_str, row_uuid};
use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::ask_ai::records_seen::{merge_graph_with_existing, WORKFLOW_DRAFT_PROPOSED_ON_KEY};
use crate::insight_scan::change_rollback::{
    build_kubernetes_rollback_command_plan, find_later_change_of_deployment,
    read_cluster_remediation_status, read_kubernetes_rollback_target,
    KubernetesRollbackCommandPlanResult, KubernetesRollbackResolution, MAX_LATER_CHANGES_READ,
};
use crate::pipelines::OpenPullRequestCap;
use crate::recent_changes::{ChangeFields, RecordedChange};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDateTime, Utc};
use ou_db_pg::{InteractionProps, UpdateBy, WriteSource};
use ou_workflow::builder::{
    build_graph_from_draft, check_workflow_draft, lint_graph, read_workflow_draft,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// Maximum files changed in a single chat-authored commit (`MAX_FILES_PER_COMMIT`).
const MAX_FILES_PER_COMMIT: usize = 10;
/// Maximum UTF-8 bytes per file written by chat (`MAX_FILE_BYTES`, 256 KB).
const MAX_FILE_BYTES: usize = 256 * 1024;
/// Maximum workflow name length (`MAX_WORKFLOW_NAME_LENGTH`).
const MAX_WORKFLOW_NAME_LENGTH: usize = 100;
/// Maximum workflow description length (`MAX_WORKFLOW_DESCRIPTION_LENGTH`).
const MAX_WORKFLOW_DESCRIPTION_LENGTH: usize = 500;

/// One validated file change for `open_code_pull_request` or `commit_code_to_branch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeFileWrite {
    /// Normalized repository-relative path.
    pub file_path: String,
    /// Full replacement contents of the file.
    pub content: String,
}

/// Request passed to [`CodeWriteBackend::open_pull_request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPullRequestRequest {
    pub project_id: Uuid,
    pub repository_id: Uuid,
    pub organization_name: String,
    pub repository_name: String,
    pub host_kind: String,
    pub main_branch_name: String,
    pub title: String,
    pub description: String,
    pub commit_message: String,
    pub changes: Vec<CodeFileWrite>,
}

/// Result returned by [`CodeWriteBackend::open_pull_request`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedPullRequestResult {
    pub pull_request_number: i64,
    pub pull_request_url: String,
    pub branch_name: String,
    pub commit_sha: String,
}

/// Request passed to [`CodeWriteBackend::commit_to_branch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitToBranchRequest {
    pub project_id: Uuid,
    pub repository_id: Uuid,
    pub organization_name: String,
    pub repository_name: String,
    pub host_kind: String,
    pub branch_name: String,
    pub commit_message: String,
    pub changes: Vec<CodeFileWrite>,
}

/// Result returned by [`CodeWriteBackend::commit_to_branch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchCommitResult {
    pub branch_name: String,
    pub commit_sha: String,
    pub commit_url: Option<String>,
}

/// Abstraction for code-host branch commits and pull request creation used by
/// `open_code_pull_request` and `commit_code_to_branch`.
#[async_trait]
pub trait CodeWriteBackend: Send + Sync + std::fmt::Debug {
    /// Creates a branch, commits `changes`, and opens a pull/merge request.
    async fn open_pull_request(
        &self,
        request: OpenPullRequestRequest,
    ) -> Result<OpenedPullRequestResult, String>;

    /// Commits `changes` to an existing non-protected branch.
    async fn commit_to_branch(
        &self,
        request: CommitToBranchRequest,
    ) -> Result<BranchCommitResult, String>;
}

static INSTALLED_CODE_WRITE_BACKEND: OnceLock<Arc<dyn CodeWriteBackend>> = OnceLock::new();

/// Installs the process-wide [`CodeWriteBackend`] used when an executor has no per-instance writer.
pub fn install_code_write_backend(backend: Arc<dyn CodeWriteBackend>) {
    let _ = INSTALLED_CODE_WRITE_BACKEND.set(backend);
}

/// Returns the installed process-wide [`CodeWriteBackend`], if any.
pub fn installed_code_write_backend() -> Option<Arc<dyn CodeWriteBackend>> {
    INSTALLED_CODE_WRITE_BACKEND.get().cloned()
}

/// Parses a ClickHouse `DateTime64` or ISO 8601 timestamp string into `DateTime<Utc>`.
pub(super) fn parse_ch_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(naive.and_utc());
        }
    }
    None
}

fn parse_recorded_change(row: &Value) -> Option<RecordedChange> {
    let id = row.get("_id").and_then(Value::as_str)?.trim().to_string();
    let time = row
        .get("time")
        .and_then(Value::as_str)
        .and_then(parse_ch_timestamp)?;
    let event_type = row
        .get("eventType")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let service_id = row
        .get("primaryEntityId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let attrs = row
        .get("attributes")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let fields = ChangeFields::read(&attrs);
    Some(RecordedChange {
        id,
        time,
        event_type,
        title,
        service_id,
        fields,
    })
}

fn parse_file_changes(args: &Value) -> Result<Vec<CodeFileWrite>, String> {
    let Some(raw) = args.get("changes").and_then(Value::as_array) else {
        return Err(
            "changes is required: a non-empty array of { filePath, content } objects.".to_string(),
        );
    };
    if raw.is_empty() {
        return Err(
            "changes is required: a non-empty array of { filePath, content } objects.".to_string(),
        );
    }
    if raw.len() > MAX_FILES_PER_COMMIT {
        return Err(format!(
            "A single commit may change at most {MAX_FILES_PER_COMMIT} files (got {}). Make a smaller, focused change.",
            raw.len()
        ));
    }

    let mut out = Vec::with_capacity(raw.len());
    let mut seen = HashSet::new();
    for entry in raw {
        let Some(obj) = entry.as_object() else {
            return Err(
                "Every entry in changes must be an object with filePath and content.".to_string(),
            );
        };
        let Some(raw_path) = obj
            .get("filePath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err("Every entry in changes needs a non-empty filePath.".to_string());
        };
        let Some(content) = obj.get("content").and_then(Value::as_str) else {
            return Err(format!(
                "The change for \"{raw_path}\" needs a content string holding the file's complete new contents."
            ));
        };
        if content.len() > MAX_FILE_BYTES {
            return Err(format!(
                "\"{raw_path}\" is larger than the {}KB per-file limit for chat-authored commits.",
                MAX_FILE_BYTES / 1024
            ));
        }
        if let Some(omitted) = crate::prompt_text::find_note(content) {
            return Err(format!(
                "The new contents of \"{raw_path}\" contain \"{omitted}\". Leave files with omitted embedded data to a person."
            ));
        }
        let normalized = raw_path.trim_start_matches('/');
        if normalized.is_empty()
            || normalized.contains("..")
            || normalized.contains('\0')
            || normalized.contains('\\')
        {
            return Err(format!(
                "\"{raw_path}\" is not a valid repository-relative path."
            ));
        }
        if !seen.insert(normalized.to_string()) {
            return Err(format!(
                "\"{normalized}\" appears twice in changes; each file may be written once per commit."
            ));
        }
        out.push(CodeFileWrite {
            file_path: normalized.to_string(),
            content: content.to_string(),
        });
    }
    Ok(out)
}

fn validate_non_protected_branch(branch: &str, main_branch: &str) -> Result<(), String> {
    let trimmed = branch.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains(char::is_whitespace)
        || trimmed.starts_with('-')
        || trimmed.ends_with('/')
        || trimmed.ends_with(".lock")
    {
        return Err(format!("\"{branch}\" is not a valid Git branch name."));
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered == "head"
        || lowered == "main"
        || lowered == "master"
        || (!main_branch.trim().is_empty() && trimmed.eq_ignore_ascii_case(main_branch.trim()))
    {
        return Err(format!(
            "Cannot commit directly to protected or default branch \"{trimmed}\". Commit to a feature branch or use open_code_pull_request."
        ));
    }
    Ok(())
}

/// Updatable `CodeRepository` metadata resolved under the caller's permissions.
pub(super) struct ResolvedUpdatableRepository {
    pub(super) id: Uuid,
    pub(super) org: String,
    pub(super) name: String,
    pub(super) hosted_at: String,
    pub(super) main_branch: String,
    pub(super) max_open_fix_pull_requests: Option<i32>,
}

fn truncate_column_chars(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}

/// The records a row carries, as its column lists them: null for none.
fn listed(ids: &BTreeSet<Uuid>) -> Option<Value> {
    (!ids.is_empty()).then(|| ids.iter().map(Uuid::to_string).collect())
}

impl PgClickHouseToolExecutor {
    /// Real `roll_back_change` wired to ClickHouse `ChangeEventV1` and
    /// `crate::insight_scan::change_rollback` (`#16084`). Never synthesizes `--change-id=...`.
    pub(super) async fn tool_roll_back_change(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(change_id) = arg_str(args, "changeId") else {
            return Err("changeId is required.".to_string());
        };
        let reason = arg_str(args, "reason");
        let escaped_id = ch_escape(change_id);
        let query = ChSelectQuery::new(
            "_id, time, eventType, title, primaryEntityId, attributes",
            "ChangeEventV1",
            vec![format!("_id = '{escaped_id}'")],
            "LIMIT 1",
        );
        let rows = self.run_ch_select(&query).await?;
        let Some(first_row) = rows.first() else {
            return Err(format!(
                "Nothing was rolled back: change \"{change_id}\" was not found in this project."
            ));
        };
        let Some(change) = parse_recorded_change(first_row) else {
            return Err(format!(
                "Nothing was rolled back: change \"{change_id}\" could not be parsed."
            ));
        };

        let target = match read_kubernetes_rollback_target(&change) {
            KubernetesRollbackResolution::Target(target) => *target,
            KubernetesRollbackResolution::Refusal(refusal) => {
                return Err(format!("Nothing was rolled back: {refusal}"));
            }
        };

        // Refuse if a later non-failed/non-cancelled change touched the same Deployment.
        let since_iso = change.time.to_rfc3339();
        let later_query = ChSelectQuery::new(
            "_id, time, eventType, title, primaryEntityId, attributes",
            "ChangeEventV1",
            vec![
                format!(
                    "time > parseDateTime64BestEffort('{}', 9, 'UTC')",
                    ch_escape(&since_iso)
                ),
                target.changes_of_deployment(),
            ],
            format!("ORDER BY time ASC LIMIT {MAX_LATER_CHANGES_READ}"),
        );
        let later_rows = self.run_ch_select(&later_query).await?;
        let later_changes: Vec<RecordedChange> = later_rows
            .iter()
            .filter_map(parse_recorded_change)
            .collect();
        if let Some(later) = find_later_change_of_deployment(&target, &later_changes) {
            return Err(format!(
                "Nothing was rolled back: Deployment {}/{} had a later change \"{}\" at {}. Rolling back \"{}\" would undo that later change.",
                target.namespace,
                target.deployment_name,
                later.title,
                later.time.to_rfc3339(),
                change_id
            ));
        }

        let cluster_id = Uuid::parse_str(&target.kubernetes_cluster_id).map_err(|_| {
            "Nothing was rolled back: this change does not name a valid cluster ID.".to_string()
        })?;
        let cluster = read_cluster_remediation_status(
            &self.pool,
            None,
            self.caller.project_id,
            cluster_id,
            Utc::now(),
        )
        .await
        .map_err(|e| format!("Could not check cluster remediation readiness: {e}"))?;
        let Some(cluster) = cluster else {
            return Err(format!(
                "Nothing was rolled back: cluster {} is not connected for Kubernetes remediation.",
                target.kubernetes_cluster_id
            ));
        };
        if !cluster.is_remediation_ready {
            return Err(format!(
                "Nothing was rolled back: cluster \"{}\" is not ready for Kubernetes remediation.",
                cluster.cluster_name
            ));
        }

        match build_kubernetes_rollback_command_plan(&target, &cluster, reason, None) {
            KubernetesRollbackCommandPlanResult::Plan {
                plan,
                command,
                rationale,
                expected_effect,
            } => Ok(json_outcome(
                json!({
                    "status": "planned",
                    "changeId": target.change.id,
                    "clusterId": cluster.cluster_id,
                    "clusterName": cluster.cluster_name,
                    "namespace": target.namespace,
                    "deploymentName": target.deployment_name,
                    "command": command,
                    "rationale": rationale,
                    "expectedEffect": expected_effect,
                    "policyVerdict": "RequiresApproval",
                    "commandPlan": plan,
                }),
                1,
            )),
            KubernetesRollbackCommandPlanResult::Refusal(refusal) => {
                Err(format!("Nothing was rolled back: {refusal}"))
            }
        }
    }

    /// Resolves one updatable `CodeRepository` row in `self.caller.project_id` through `PgService`.
    pub(super) async fn resolve_updatable_code_repository(
        &self,
        service: &ou_db_pg::PgService,
        props: &ou_db_pg::InteractionProps,
        repository_id: Option<Uuid>,
    ) -> Result<ResolvedUpdatableRepository, String> {
        let table = pg_table("CodeRepository")?;
        let select = pg_select(&[
            "_id",
            "organizationName",
            "repositoryName",
            "repositoryHostedAt",
            "mainBranchName",
            "maxOpenFixPullRequests",
        ]);
        let row = if let Some(repo_id) = repository_id {
            service
                .find_one_updatable_by_id(table, repo_id, &select, props)
                .await
                .map_err(|e| format_db_error("CodeRepository", e))?
                .ok_or_else(|| {
                    "Code repository not found (or you do not have permission to change it)."
                        .to_string()
                })?
        } else {
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                Value::String(self.caller.project_id.to_string()),
            );
            let found = service
                .find_by(table, query, Some(&select), None, 0, 2, props, false)
                .await
                .map_err(|e| format_db_error("CodeRepository", e))?;
            if found.rows.is_empty() {
                return Err("No connected code repository found in this project.".to_string());
            }
            if found.rows.len() > 1 {
                return Err(
                    "Multiple code repositories are connected to this project. Specify repositoryId (from list_code_repositories)."
                        .to_string(),
                );
            }
            let candidate_id = row_uuid(&found.rows[0], "_id")
                .ok_or_else(|| "Code repository row missing _id.".to_string())?;
            service
                .find_one_updatable_by_id(table, candidate_id, &select, props)
                .await
                .map_err(|e| format_db_error("CodeRepository", e))?
                .ok_or_else(|| {
                    "You do not have permission to change this code repository.".to_string()
                })?
        };

        let id =
            row_uuid(&row, "_id").ok_or_else(|| "Code repository row missing _id.".to_string())?;
        let org = row_str(&row, "organizationName").unwrap_or("").to_string();
        let name = row_str(&row, "repositoryName").unwrap_or("").to_string();
        let hosted_at = row_str(&row, "repositoryHostedAt")
            .unwrap_or("")
            .to_string();
        let main_branch = row_str(&row, "mainBranchName")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("main")
            .to_string();
        let max_open_fix_pull_requests = row
            .get("maxOpenFixPullRequests")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok());

        if hosted_at.eq_ignore_ascii_case("git") {
            return Err(format!(
                "{org}/{name} is on a Git server, which has no pull requests for chat to open. Ask for the change in Code instead."
            ));
        }
        Ok(ResolvedUpdatableRepository {
            id,
            org,
            name,
            hosted_at,
            main_branch,
            max_open_fix_pull_requests,
        })
    }

    /// Enforces `CodeRepository.maxOpenFixPullRequests` (`OpenPullRequestCap.checkForRepository`)
    /// by counting open `"AIAgentTaskPullRequest"` rows for `repo.id`.
    async fn enforce_open_pull_request_cap(
        &self,
        repo: &ResolvedUpdatableRepository,
    ) -> Result<(), String> {
        let uncounted = OpenPullRequestCap::evaluate(repo.max_open_fix_pull_requests, 0);
        let decision = if uncounted.paused || uncounted.limit.is_none() {
            uncounted
        } else {
            let open_count: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)
                   FROM "AIAgentTaskPullRequest"
                   WHERE "codeRepositoryId" = $1
                     AND "pullRequestState" = 'open'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(repo.id)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| format!("Could not check open pull request cap: {e}"))?;
            OpenPullRequestCap::evaluate(
                repo.max_open_fix_pull_requests,
                usize::try_from(open_count).unwrap_or(0),
            )
        };
        if !decision.allowed {
            return Err(OpenPullRequestCap::describe_rejection(
                &decision,
                &format!("{}/{}", repo.org, repo.name),
            ));
        }
        Ok(())
    }

    /// Records a chat-opened pull request in `"AIAgentTaskPullRequest"` so `OpenPullRequestCap`
    /// and the PR state sync worker track it (`CodeWriteTools.ts:1320-1370`), with the incidents
    /// and alerts it carries: only people who may read each of them read the record.
    #[allow(clippy::too_many_arguments)]
    async fn record_chat_pull_request(
        &self,
        repo: &ResolvedUpdatableRepository,
        title: &str,
        description: &str,
        opened: &OpenedPullRequestResult,
        created_by_user_id: Option<Uuid>,
    ) -> Result<Uuid, String> {
        let record_id = Uuid::new_v4();
        let truncated_title = truncate_column_chars(title, 100);
        let truncated_description =
            (!description.trim().is_empty()).then(|| truncate_column_chars(description, 500));
        let truncated_head = truncate_column_chars(&opened.branch_name, 500);
        let truncated_base = truncate_column_chars(&repo.main_branch, 500);
        let truncated_repo = truncate_column_chars(&repo.name, 100);
        let pr_number = i32::try_from(opened.pull_request_number).ok();
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" (
                   "_id", "version", "projectId", "codeRepositoryId",
                   "title", "description", "pullRequestUrl",
                   "pullRequestNumber", "pullRequestState",
                   "headRefName", "baseRefName",
                   "repoOrganizationName", "repoName", "createdByUserId",
                   "carriedIncidentIds", "carriedAlertIds"
               )
               VALUES (
                   $1, 1, $2, $3,
                   $4, $5, $6,
                   $7, 'open',
                   $8, $9,
                   $10, $11, $12,
                   $13, $14
               )"#,
        )
        .bind(record_id)
        .bind(self.caller.project_id)
        .bind(repo.id)
        .bind(truncated_title)
        .bind(truncated_description)
        .bind(&opened.pull_request_url)
        .bind(pr_number)
        .bind(truncated_head)
        .bind(truncated_base)
        .bind(&repo.org)
        .bind(truncated_repo)
        .bind(created_by_user_id)
        .bind(listed(&self.carried_records.incidents))
        .bind(listed(&self.carried_records.alerts))
        .execute(&self.pool)
        .await
        .map_err(|e| format!("Opened pull request could not be recorded: {e}"))?;
        Ok(record_id)
    }

    /// Opens a pull request via the configured [`CodeWriteBackend`] after enforcing
    /// `CodeRepository` update RBAC, host checks, `OpenPullRequestCap`, and file-change
    /// validation, then persists an `"AIAgentTaskPullRequest"` row (`A4-T8-06`).
    pub(super) async fn tool_open_code_pull_request(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let title = arg_str(args, "title").ok_or_else(|| "title is required.".to_string())?;
        let description = arg_str(args, "description").unwrap_or("");
        let commit_message = arg_str(args, "commitMessage").unwrap_or(title);
        let changes = parse_file_changes(args)?;
        let repo_id = super::action_tools::opt_arg_uuid(args, "repositoryId")?;

        let repo = self
            .resolve_updatable_code_repository(&service, &props, repo_id)
            .await?;

        self.enforce_open_pull_request_cap(&repo).await?;

        let backend = self
            .code_writer
            .clone()
            .or_else(installed_code_write_backend)
            .ok_or_else(|| {
                format!(
                    "Cannot open a pull request on {}/{}: no code-host write backend is wired on this server.",
                    repo.org, repo.name
                )
            })?;

        let opened = backend
            .open_pull_request(OpenPullRequestRequest {
                project_id: self.caller.project_id,
                repository_id: repo.id,
                organization_name: repo.org.clone(),
                repository_name: repo.name.clone(),
                host_kind: repo.hosted_at.clone(),
                main_branch_name: repo.main_branch.clone(),
                title: title.to_string(),
                description: description.to_string(),
                commit_message: commit_message.to_string(),
                changes,
            })
            .await?;

        let created_by = props
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id.trim()).ok());
        let record_id = self
            .record_chat_pull_request(&repo, title, description, &opened, created_by)
            .await?;

        Ok(json_outcome(
            json!({
                "repository": format!("{}/{}", repo.org, repo.name),
                "pullRequestRecordId": record_id.to_string(),
                "pullRequestNumber": opened.pull_request_number,
                "pullRequestUrl": opened.pull_request_url,
                "branchName": opened.branch_name,
                "commitSha": opened.commit_sha,
            }),
            1,
        ))
    }

    /// Commits validated file changes to a non-protected branch via [`CodeWriteBackend`].
    pub(super) async fn tool_commit_code_to_branch(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let branch_name =
            arg_str(args, "branchName").ok_or_else(|| "branchName is required.".to_string())?;
        let commit_message =
            arg_str(args, "commitMessage").unwrap_or("Update files via OneUptime AI");
        let changes = parse_file_changes(args)?;
        let repo_id = super::action_tools::opt_arg_uuid(args, "repositoryId")?;

        let repo = self
            .resolve_updatable_code_repository(&service, &props, repo_id)
            .await?;
        validate_non_protected_branch(branch_name, &repo.main_branch)?;

        let backend = self
            .code_writer
            .clone()
            .or_else(installed_code_write_backend)
            .ok_or_else(|| {
                format!(
                    "Cannot commit to {}/{}: no code-host write backend is wired on this server.",
                    repo.org, repo.name
                )
            })?;

        let committed = backend
            .commit_to_branch(CommitToBranchRequest {
                project_id: self.caller.project_id,
                repository_id: repo.id,
                organization_name: repo.org.clone(),
                repository_name: repo.name.clone(),
                host_kind: repo.hosted_at.clone(),
                branch_name: branch_name.to_string(),
                commit_message: commit_message.to_string(),
                changes,
            })
            .await?;

        Ok(json_outcome(
            json!({
                "repository": format!("{}/{}", repo.org, repo.name),
                "branchName": committed.branch_name,
                "commitSha": committed.commit_sha,
                "commitUrl": committed.commit_url,
            }),
            1,
        ))
    }

    /// Updates an existing `Workflow` (name, description, and/or validated draft graph)
    /// through `PgService` under the caller's `InteractionProps`, preserving existing secret
    /// arguments, omitted step arguments, and canvas positions while enforcing optimistic
    /// `graphRevision` concurrency (`A4-T8-07`).
    pub(super) async fn tool_update_workflow(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let workflow_id = arg_uuid(args, "workflowId")
            .ok_or_else(|| "workflowId (UUID) is required.".to_string())?;
        let table = pg_table("Workflow")?;
        let select = pg_select(&[
            "_id",
            "name",
            "description",
            "isEnabled",
            "graph",
            "graphRevision",
        ]);
        let existing = service
            .find_one_updatable_by_id(table, workflow_id, &select, &props)
            .await
            .map_err(|e| format_db_error("update_workflow", e))?
            .ok_or_else(|| {
                "Workflow not found (or you do not have permission to edit it).".to_string()
            })?;
        let existing_revision = existing
            .get("graphRevision")
            .and_then(Value::as_i64)
            .unwrap_or(0);

        let mut patch = Map::new();
        if let Some(name) = arg_str(args, "name") {
            let trimmed: String = name.chars().take(MAX_WORKFLOW_NAME_LENGTH).collect();
            patch.insert("name".to_string(), Value::String(trimmed));
        }
        if let Some(description) = arg_str(args, "description") {
            let trimmed: String = description
                .chars()
                .take(MAX_WORKFLOW_DESCRIPTION_LENGTH)
                .collect();
            patch.insert("description".to_string(), Value::String(trimmed));
        }

        let mut lint_messages = Vec::new();
        let updates_graph = args.get("steps").and_then(Value::as_array).is_some();
        if updates_graph {
            let expected_revision = args
                .get(WORKFLOW_DRAFT_PROPOSED_ON_KEY)
                .and_then(|v| v.get("graphRevision"))
                .and_then(Value::as_i64)
                .or_else(|| args.get("expectedGraphRevision").and_then(Value::as_i64));
            if let Some(expected) = expected_revision {
                if expected != existing_revision {
                    return Err(format!(
                        "This workflow was saved since this change was proposed (expected graphRevision {expected}, found {existing_revision}). Read it again with query_workflows and try again."
                    ));
                }
            }
            let args_map = args.as_object().cloned().unwrap_or_default();
            let draft = read_workflow_draft(&args_map);
            let problems = check_workflow_draft(&draft);
            if !problems.is_empty() {
                return Err(format!(
                    "Nothing was saved. Fix these and try again: {}",
                    problems.join(" ")
                ));
            }
            let mut gen_id = || Uuid::new_v4().to_string();
            let raw_graph = build_graph_from_draft(&draft, &mut gen_id);
            let graph = merge_graph_with_existing(raw_graph, &draft, existing.get("graph"));
            let issues = lint_graph(&graph);
            for issue in issues {
                let target = issue
                    .node_id
                    .as_deref()
                    .or(issue.component_id.as_deref())
                    .unwrap_or("workflow");
                lint_messages.push(format!("{target}: {}", issue.message));
            }
            patch.insert("graph".to_string(), graph);
        }

        if patch.is_empty() {
            return Err(
                "Nothing to change: pass a name, a description, or steps and connections."
                    .to_string(),
            );
        }

        // As the person: what they may not change in the Builder, this does not. Saying the change
        // is Ask AI's, so the version history keeps it as a version of its own, and the version
        // before it is the workflow just as Ask AI found it.
        let ask_ai_props = InteractionProps {
            write_source: Some(WriteSource::AskAi),
            ..props.clone()
        };
        let mut update_by = UpdateBy::by_id(workflow_id, patch.clone(), ask_ai_props);
        if updates_graph {
            update_by
                .misc_data_props
                .insert("graphRevision".to_string(), json!(existing_revision));
        }
        let updated = service
            .update_by(table, update_by)
            .await
            .map_err(|e| format_db_error("update_workflow", e))?;
        if updated == 0 {
            return Err(
                "Workflow not found (or you do not have permission to edit it).".to_string(),
            );
        }

        let mut final_revision = existing_revision;
        if updates_graph {
            let current_rev: Option<i32> = sqlx::query_scalar(
                r#"SELECT "graphRevision" FROM "Workflow" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(workflow_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("Failed to read updated workflow revision: {e}"))?;
            let existing_rev_i32 = i32::try_from(existing_revision).unwrap_or(0);
            if current_rev == Some(existing_rev_i32) {
                let bumped = sqlx::query(
                    r#"UPDATE "Workflow"
                       SET "graphRevision" = $2 + 1
                       WHERE "_id" = $1 AND "graphRevision" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(workflow_id)
                .bind(existing_rev_i32)
                .execute(&self.pool)
                .await
                .map_err(|e| format!("Failed to increment workflow graphRevision: {e}"))?;
                if bumped.rows_affected() == 0 {
                    return Err(
                        "This workflow was saved concurrently while applying your changes. Read it again with query_workflows and try again."
                            .to_string(),
                    );
                }
                final_revision = existing_revision + 1;
            } else if let Some(rev) = current_rev {
                final_revision = i64::from(rev);
            }
        }

        let final_name = patch
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| row_str(&existing, "name"))
            .unwrap_or("");
        Ok(json_outcome(
            json!({
                "workflowId": workflow_id.to_string(),
                "name": final_name,
                "graphRevision": final_revision,
                "updatedFields": patch.keys().collect::<Vec<_>>(),
                "lintNotes": lint_messages,
            }),
            1,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ch_timestamp_and_recorded_change_handle_formats_and_invalid_inputs() {
        assert!(parse_ch_timestamp("").is_none());
        assert!(parse_ch_timestamp("not-a-date").is_none());
        assert!(parse_ch_timestamp("2026-01-15T10:20:30Z").is_some());
        assert!(parse_ch_timestamp("2026-01-15 10:20:30.123").is_some());
        assert!(parse_ch_timestamp("2026-01-15 10:20:30").is_some());
        assert!(parse_ch_timestamp("2026-01-15T10:20:30").is_some());

        let svc_id = Uuid::new_v4();
        let valid = json!({
            "_id": "chg-1",
            "time": "2026-01-15 10:20:30.500",
            "eventType": "deploy",
            "title": "Deploy v2",
            "primaryEntityId": svc_id.to_string(),
            "attributes": { "k8s.deployment.name": "api" }
        });
        let parsed = parse_recorded_change(&valid);
        assert!(parsed.is_some());
        assert!(parse_recorded_change(&json!({ "_id": "chg-2", "time": "bad" })).is_none());
    }

    #[test]
    fn parse_file_changes_and_branch_validation_enforce_limits_and_safety() {
        assert!(parse_file_changes(&json!({})).is_err());
        assert!(parse_file_changes(&json!({ "changes": [] })).is_err());
        let too_many: Vec<Value> = (0..=MAX_FILES_PER_COMMIT)
            .map(|i| json!({ "filePath": format!("f{i}.ts"), "content": "x" }))
            .collect();
        assert!(parse_file_changes(&json!({ "changes": too_many })).is_err());
        assert!(parse_file_changes(&json!({ "changes": ["not-obj"] })).is_err());
        assert!(
            parse_file_changes(&json!({ "changes": [{ "filePath": "  ", "content": "x" }] }))
                .is_err()
        );
        assert!(parse_file_changes(&json!({ "changes": [{ "filePath": "a.ts" }] })).is_err());
        let huge = "a".repeat(MAX_FILE_BYTES + 1);
        assert!(parse_file_changes(
            &json!({ "changes": [{ "filePath": "a.ts", "content": huge }] })
        )
        .is_err());
        assert!(parse_file_changes(&json!({
            "changes": [{ "filePath": "../escape.ts", "content": "x" }]
        }))
        .is_err());
        assert!(parse_file_changes(&json!({
            "changes": [
                { "filePath": "/src/a.ts", "content": "1" },
                { "filePath": "src/a.ts", "content": "2" }
            ]
        }))
        .is_err());
        let ok = parse_file_changes(&json!({
            "changes": [{ "filePath": "/src/ok.ts", "content": "export const ok = 1;\n" }]
        }));
        assert!(ok.is_ok());

        for bad in [
            "",
            "a..b",
            "has space",
            "-flag",
            "dir/",
            "foo.lock",
            "HEAD",
            "main",
            "master",
            "develop",
        ] {
            assert!(
                validate_non_protected_branch(bad, "develop").is_err(),
                "expected {bad:?} to be rejected"
            );
        }
        assert!(validate_non_protected_branch("fix/incident-123", "main").is_ok());
        assert_eq!(truncate_column_chars("abcdef", 3), "abc");
    }
}
