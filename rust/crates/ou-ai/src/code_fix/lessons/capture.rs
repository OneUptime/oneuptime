//! The lessons of a pull request of OneUptime AI's once it is merged or closed (Node's
//! `CodeRepositoryLessonStore.captureFromPullRequestTransition` and
//! `checkPullRequestEligibility`): read from its host - its commits, the files people changed
//! after OneUptime AI's last commit, its review comments - and kept for its repository. And the
//! lesson of a merged fix production showed made things worse (`captureFromProductionRegression`),
//! from what it was watched for, what production showed and the files OneUptime AI changed.
//!
//! Never from a pull request whose lessons could carry what not every reader of the repository
//! may see, failing closed: one no code-fix run opened (a person's chat), one of a security case
//! or a Data Security issue, and one whose row, run or the task's first turn carries a private
//! incident or alert - or one since deleted, whose privacy can no longer be told.
//!
//! Read on GitHub, as the OneUptime GitHub App, through the installation the project is bound
//! to; on GitLab, Forgejo and Gitea through the repository's connection, each answer settled on
//! it, OneUptime's own commits and comments told by the connection's account.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_code_host::github::app::pull_request_lessons::{
    LearningComment, LearningCommit, LearningFile,
};
use ou_code_host::github::app::GitHubApp;
use ou_code_host::github::binding::is_repository_installation_bound;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::PgService;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::extractor::{
    extract_from_human_merged_edit, extract_from_production_regression,
    extract_from_review_comments, find_human_follow_up_commits, ChangedFile, CommitSnapshot,
    ProductionRegression, PullRequestMeta, ReviewComment, ReviewOutcome,
};
use super::store::{LessonStore, RecordedLessons};
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_task::context::carried_records;

/// The most of people's commits read one by one, when the base branch was merged in between
/// (`MAX_INDIVIDUAL_COMMIT_FETCHES`).
const MAX_INDIVIDUAL_COMMIT_FETCHES: usize = 5;

/// The recipes that fix a Data Security issue (`DATA_SECURITY_FIX_TASK_TYPES`).
const DATA_SECURITY_FIX_TASK_TYPES: [&str; 2] =
    ["FixInfrastructureCode", "FixSensitiveDataInTelemetry"];

/// What capturing a pull request's lessons did.
#[derive(Debug, Clone, PartialEq)]
pub enum CaptureOutcome {
    /// Its lessons were kept (none, when it taught none).
    Recorded(RecordedLessons),
    /// It was not read, and why (`skippedReason`).
    Skipped(&'static str),
}

/// What reads a pull request's lessons and keeps them: the database, the shared cache, the
/// OneUptime GitHub App, and the connections GitLab, Forgejo and Gitea are reached through.
#[derive(Clone)]
pub struct LessonCapture {
    store: LessonStore,
    pool: PgPool,
    db: Arc<PgService>,
    github_app: Option<Arc<GitHubApp>>,
    code_hosts: Option<CodeHosts>,
}

impl std::fmt::Debug for LessonCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LessonCapture")
            .field("has_github_app", &self.github_app.is_some())
            .field("reads_connections", &self.code_hosts.is_some())
            .finish_non_exhaustive()
    }
}

/// A run, as its lessons' eligibility reads it.
struct RunFacts {
    project_id: Option<Uuid>,
    run_type: Option<String>,
    code_fix_task_type: Option<String>,
    code_task_id: Option<Uuid>,
    task_context: Option<Value>,
    carried_incident_ids: Vec<String>,
    carried_alert_ids: Vec<String>,
    triggered_by_incident_id: Option<Uuid>,
    triggered_by_alert_id: Option<Uuid>,
    triggered_by_security_case_id: Option<Uuid>,
    triggered_by_data_security_issue_id: Option<Uuid>,
    code_changes: Option<Value>,
    task_outcome: Option<Value>,
}

impl RunFacts {
    /// Whether the run is restricted: not a code fix, or a security case's or a Data Security
    /// issue's.
    fn is_restricted(&self) -> bool {
        self.run_type
            .as_deref()
            .is_some_and(|run_type| run_type != "CodeFix")
            || self.triggered_by_security_case_id.is_some()
            || self.triggered_by_data_security_issue_id.is_some()
            || self
                .code_fix_task_type
                .as_deref()
                .is_some_and(|task_type| DATA_SECURITY_FIX_TASK_TYPES.contains(&task_type))
    }

    /// The incidents and alerts it carries: in its lists, its request's context and what
    /// started it (`CarriedRecords.ofRow`, `ofTaskContext`, `of`).
    fn carried(&self, incidents: &mut Vec<String>, alerts: &mut Vec<String>) {
        incidents.extend(self.carried_incident_ids.iter().cloned());
        alerts.extend(self.carried_alert_ids.iter().cloned());
        let context: Vec<Value> = self
            .task_context
            .as_ref()
            .and_then(|context| context.get("request"))
            .and_then(|request| request.get("context"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let (from_incidents, from_alerts) = carried_records(&context);
        incidents.extend(from_incidents);
        alerts.extend(from_alerts);
        incidents.extend(self.triggered_by_incident_id.map(|id| id.to_string()));
        alerts.extend(self.triggered_by_alert_id.map(|id| id.to_string()));
    }

    /// The files the run changed, as the extractor reads OneUptime AI's (`extractAiFilesFromRun`).
    fn ai_files(&self) -> Vec<ChangedFile> {
        let read = |files: Option<&Vec<Value>>, with_patch: bool| -> Vec<ChangedFile> {
            files
                .map(|files| {
                    files
                        .iter()
                        .map(|file| {
                            let text = |key: &str| {
                                file.get(key)
                                    .and_then(Value::as_str)
                                    .filter(|text| !text.is_empty())
                                    .map(ToOwned::to_owned)
                            };
                            ChangedFile {
                                path: text("path").unwrap_or_default(),
                                status: text("status").unwrap_or_default().to_lowercase(),
                                previous_path: text("previousPath"),
                                additions: file.get("additions").and_then(Value::as_i64),
                                deletions: file.get("deletions").and_then(Value::as_i64),
                                patch: if with_patch { text("patch") } else { None },
                            }
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let diffs = self
            .code_changes
            .as_ref()
            .and_then(|changes| changes.get("files"))
            .and_then(Value::as_array)
            .filter(|files| !files.is_empty());
        if diffs.is_some() {
            return read(diffs, true);
        }
        read(
            self.task_outcome
                .as_ref()
                .and_then(|outcome| outcome.get("filesChanged"))
                .and_then(Value::as_array),
            false,
        )
    }
}

/// A pull request whose lessons every reader of its repository may see.
struct Eligible {
    row: sqlx::postgres::PgRow,
    project_id: Uuid,
    repository_id: Uuid,
    /// The run that opened it.
    run: RunFacts,
}

/// A uuid column of `row`. A column that cannot be read is an error, never "none": what decides
/// a pull request's privacy fails closed.
fn uuid_at(row: &sqlx::postgres::PgRow, column: &str) -> Result<Option<Uuid>, sqlx::Error> {
    row.try_get::<Option<Uuid>, _>(column)
}

/// A list of ids a row keeps as JSON, lower-case.
fn ids_at(row: &sqlx::postgres::PgRow, column: &str) -> Result<Vec<String>, sqlx::Error> {
    Ok(row
        .try_get::<Option<Value>, _>(column)?
        .and_then(|value| value.as_array().cloned())
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .map(|id| id.trim().to_lowercase())
                .filter(|id| !id.is_empty())
                .collect()
        })
        .unwrap_or_default())
}

impl LessonCapture {
    /// Lessons kept in `store`, read with what the database at `pool` says, as the OneUptime
    /// GitHub App when one is given.
    pub fn new(store: LessonStore, pool: PgPool, db: Arc<PgService>) -> Self {
        Self {
            store,
            pool,
            db,
            github_app: None,
            code_hosts: None,
        }
    }

    /// Reads GitLab's, Forgejo's and Gitea's pull requests through their repositories'
    /// connections, with `code_hosts`.
    #[must_use]
    pub fn with_code_hosts(mut self, code_hosts: Option<CodeHosts>) -> Self {
        self.code_hosts = code_hosts;
        self
    }

    /// Reads GitHub's pull requests as `github_app`.
    pub fn with_github_app(mut self, github_app: Option<Arc<GitHubApp>>) -> Self {
        self.github_app = github_app;
        self
    }

    /// The run `run_id` of `project_id` as eligibility reads it; none when it is not there.
    async fn read_run(
        &self,
        run_id: Uuid,
        project_id: Option<Uuid>,
    ) -> Result<Option<RunFacts>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "projectId", "runType", "codeFixTaskType", "codeTaskId", "taskContext",
                      "carriedIncidentIds", "carriedAlertIds", "triggeredByIncidentId",
                      "triggeredByAlertId", "triggeredBySecurityCaseId",
                      "triggeredByDataSecurityIssueId", "codeChanges", "taskOutcome"
                 FROM "AIRun"
                WHERE "_id" = $1 AND "deletedAt" IS NULL
                  AND ($2::uuid IS NULL OR "projectId" = $2)"#,
        )
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(RunFacts {
            project_id: uuid_at(&row, "projectId")?,
            run_type: row.try_get("runType")?,
            code_fix_task_type: row.try_get("codeFixTaskType")?,
            code_task_id: uuid_at(&row, "codeTaskId")?,
            task_context: row.try_get("taskContext")?,
            carried_incident_ids: ids_at(&row, "carriedIncidentIds")?,
            carried_alert_ids: ids_at(&row, "carriedAlertIds")?,
            triggered_by_incident_id: uuid_at(&row, "triggeredByIncidentId")?,
            triggered_by_alert_id: uuid_at(&row, "triggeredByAlertId")?,
            triggered_by_security_case_id: uuid_at(&row, "triggeredBySecurityCaseId")?,
            triggered_by_data_security_issue_id: uuid_at(&row, "triggeredByDataSecurityIssueId")?,
            code_changes: row.try_get("codeChanges")?,
            task_outcome: row.try_get("taskOutcome")?,
        }))
    }

    /// Whether every one of `ids` of the incidents (or the alerts) in the project is there and
    /// not private: a private one, or one gone, fails it.
    async fn all_there_and_not_private(
        &self,
        are_incidents: bool,
        project_id: Uuid,
        ids: &[String],
    ) -> Result<bool, sqlx::Error> {
        let ids: Vec<Uuid> = ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(true);
        }
        let sql = if are_incidents {
            r#"SELECT COUNT(*) FILTER (WHERE COALESCE("isPrivate", false) = false)
                 FROM "Incident"
                WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#
        } else {
            r#"SELECT COUNT(*) FILTER (WHERE COALESCE("isPrivate", false) = false)
                 FROM "Alert"
                WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#
        };
        let readable: i64 = sqlx::query_scalar(sql)
            .bind(&ids)
            .bind(project_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(usize::try_from(readable).unwrap_or(0) == ids.len())
    }

    /// Reads and keeps the lessons of pull request `pull_request_id`, now `new_state` - merged or
    /// closed (`captureFromPullRequestTransition`). Never fails: what cannot be read is a reason
    /// it was skipped.
    pub async fn capture(
        &self,
        pull_request_id: Uuid,
        new_state: PullRequestState,
        now: DateTime<Utc>,
    ) -> CaptureOutcome {
        match self.capture_inner(pull_request_id, new_state, now).await {
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::warn!(
                    %pull_request_id,
                    "Code repository lessons: could not capture the lessons of a pull request: {error}"
                );
                CaptureOutcome::Skipped("capture-error")
            }
        }
    }

    /// Keeps the lesson of the merged fix `pull_request_id` that production showed made things
    /// worse (`captureFromProductionRegression`): `production_summary` is what it showed, and
    /// `deployed_version` the version the fix shipped in - each the pull request's own when not
    /// given. Never from a pull request whose lessons could carry what not every reader of the
    /// repository may see. Never fails: what cannot be read is a reason it was skipped.
    pub async fn capture_production_regression(
        &self,
        pull_request_id: Uuid,
        production_summary: &str,
        deployed_version: Option<&str>,
        now: DateTime<Utc>,
    ) -> CaptureOutcome {
        match self
            .capture_regression_inner(pull_request_id, production_summary, deployed_version, now)
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::warn!(
                    %pull_request_id,
                    "Code repository lessons: could not capture the lesson of a regressed fix: {error}"
                );
                CaptureOutcome::Skipped("capture-error")
            }
        }
    }

    async fn capture_regression_inner(
        &self,
        pull_request_id: Uuid,
        production_summary: &str,
        deployed_version: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<CaptureOutcome, sqlx::Error> {
        let Eligible {
            row,
            project_id,
            repository_id,
            run,
        } = match self.eligibility(pull_request_id).await? {
            Ok(eligible) => eligible,
            Err(reason) => return Ok(CaptureOutcome::Skipped(reason)),
        };
        let text = |column: &str| -> Result<Option<String>, sqlx::Error> {
            Ok(row
                .try_get::<Option<String>, _>(column)?
                .filter(|text| !text.is_empty()))
        };
        let summary = match production_summary {
            "" => text("productionSummary")?.unwrap_or_default(),
            given => given.to_string(),
        };
        let version = match deployed_version.filter(|version| !version.is_empty()) {
            Some(version) => Some(version.to_string()),
            None => text("deployedVersion")?,
        };
        let (url, title, check) = (
            text("pullRequestUrl")?,
            text("title")?,
            text("productionCheck")?,
        );
        let changed: Vec<String> = run.ai_files().into_iter().map(|file| file.path).collect();
        let candidates = extract_from_production_regression(&ProductionRegression {
            pull_request_number: row
                .try_get::<Option<i32>, _>("pullRequestNumber")?
                .map(i64::from),
            pull_request_url: url.as_deref(),
            pull_request_title: title.as_deref(),
            production_check: check.as_deref(),
            production_summary: &summary,
            changed_file_paths: &changed,
            deployed_version: version.as_deref(),
            exception_type: None,
            exception_message: None,
        });
        if candidates.is_empty() {
            return Ok(CaptureOutcome::Recorded(RecordedLessons::default()));
        }
        Ok(CaptureOutcome::Recorded(
            self.store
                .record(
                    &project_id.to_string(),
                    &repository_id.to_string(),
                    &candidates,
                    now,
                )
                .await,
        ))
    }

    /// Whether the pull request `pull_request_id` may teach its repository anything
    /// (`checkPullRequestEligibility`), failing closed - and if so its row, its project and
    /// repository, and the run that opened it; if not, why.
    async fn eligibility(
        &self,
        pull_request_id: Uuid,
    ) -> Result<Result<Eligible, &'static str>, sqlx::Error> {
        let Some(row) = sqlx::query(
            r#"SELECT pr."projectId", pr."codeRepositoryId", pr."aiRunId", pr."securityCaseId",
                      pr."carriedIncidentIds", pr."carriedAlertIds", pr."pullRequestNumber",
                      pr."pullRequestUrl", pr."repoOrganizationName", pr."repoName", pr."title",
                      pr."productionCheck", pr."productionSummary", pr."deployedVersion",
                      repo."repositoryHostedAt", repo."gitHubAppInstallationId",
                      repo."organizationName", repo."repositoryName"
                 FROM "AIAgentTaskPullRequest" pr
                 LEFT JOIN "CodeRepository" repo
                   ON repo."_id" = pr."codeRepositoryId" AND repo."projectId" = pr."projectId"
                  AND repo."deletedAt" IS NULL
                WHERE pr."_id" = $1 AND pr."deletedAt" IS NULL"#,
        )
        .bind(pull_request_id)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(Err("pull-request-not-found"));
        };

        // Eligibility (`checkPullRequestEligibility`), failing closed.
        let Some(project_id) = uuid_at(&row, "projectId")? else {
            return Ok(Err("missing-project-id"));
        };
        let Some(repository_id) = uuid_at(&row, "codeRepositoryId")? else {
            return Ok(Err("missing-repository-id"));
        };
        if uuid_at(&row, "securityCaseId")?.is_some() {
            return Ok(Err("security-case-pull-request"));
        }
        // A person's chat opened no code-fix run: never the repository's shared memory.
        let Some(ai_run_id) = uuid_at(&row, "aiRunId")? else {
            return Ok(Err("no-codefix-run"));
        };
        let Ok(run) = self.read_run(ai_run_id, None).await else {
            return Ok(Err("originating-run-read-failed"));
        };
        let Some(run) = run else {
            return Ok(Err("originating-run-not-found"));
        };
        if run
            .project_id
            .is_some_and(|run_project| run_project != project_id)
        {
            return Ok(Err("project-mismatch"));
        }
        if run
            .run_type
            .as_deref()
            .is_some_and(|run_type| run_type != "CodeFix")
        {
            return Ok(Err("non-codefix-run"));
        }
        if run.is_restricted() {
            return Ok(Err("restricted-security-run"));
        }
        // A reply turn takes its privacy from the task's first turn.
        let first_turn = match run.code_task_id.filter(|task_id| *task_id != ai_run_id) {
            Some(task_id) => {
                let Ok(found) = self.read_run(task_id, Some(project_id)).await else {
                    return Ok(Err("first-turn-read-failed"));
                };
                let Some(found) = found else {
                    return Ok(Err("first-turn-not-found"));
                };
                if found.is_restricted() {
                    return Ok(Err("restricted-first-turn"));
                }
                Some(found)
            }
            None => None,
        };
        let mut incidents = ids_at(&row, "carriedIncidentIds")?;
        let mut alerts = ids_at(&row, "carriedAlertIds")?;
        run.carried(&mut incidents, &mut alerts);
        if let Some(first_turn) = &first_turn {
            first_turn.carried(&mut incidents, &mut alerts);
        }
        incidents.sort();
        incidents.dedup();
        alerts.sort();
        alerts.dedup();
        match self
            .all_there_and_not_private(true, project_id, &incidents)
            .await
        {
            Ok(true) => {}
            Ok(false) => return Ok(Err("private-or-missing-incident")),
            Err(_) => return Ok(Err("incident-privacy-check-failed")),
        }
        match self
            .all_there_and_not_private(false, project_id, &alerts)
            .await
        {
            Ok(true) => {}
            Ok(false) => return Ok(Err("private-or-missing-alert")),
            Err(_) => return Ok(Err("alert-privacy-check-failed")),
        }
        Ok(Ok(Eligible {
            row,
            project_id,
            repository_id,
            run,
        }))
    }

    async fn capture_inner(
        &self,
        pull_request_id: Uuid,
        new_state: PullRequestState,
        now: DateTime<Utc>,
    ) -> Result<CaptureOutcome, sqlx::Error> {
        if new_state == PullRequestState::Open {
            return Ok(CaptureOutcome::Skipped("still-open"));
        }
        let Eligible {
            row,
            project_id,
            repository_id,
            run,
        } = match self.eligibility(pull_request_id).await? {
            Ok(eligible) => eligible,
            Err(reason) => return Ok(CaptureOutcome::Skipped(reason)),
        };

        let Some(number) = row
            .try_get::<Option<i32>, _>("pullRequestNumber")?
            .map(i64::from)
            .filter(|number| *number > 0)
        else {
            return Ok(CaptureOutcome::Skipped("missing-pull-request-metadata"));
        };
        let text = |column: &str| -> Option<String> {
            row.try_get::<Option<String>, _>(column)
                .ok()
                .flatten()
                .filter(|text| !text.trim().is_empty())
        };
        // GitHub's, through the installation the project is bound to; GitLab's, Forgejo's and
        // Gitea's through the repository's connection.
        let hosted_at = CodeRepositoryType::read(text("repositoryHostedAt").as_deref());
        let mut reader = match hosted_at {
            CodeRepositoryType::GitHub => {
                let installation_id = text("gitHubAppInstallationId");
                let organization_name =
                    text("repoOrganizationName").or_else(|| text("organizationName"));
                let repository_name = text("repoName").or_else(|| text("repositoryName"));
                let (
                    Some(github_app),
                    Some(installation_id),
                    Some(organization_name),
                    Some(repository_name),
                ) = (
                    self.github_app.as_deref(),
                    installation_id,
                    organization_name,
                    repository_name,
                )
                else {
                    return Ok(CaptureOutcome::Skipped("code-host-reader-unavailable"));
                };
                let is_bound = is_repository_installation_bound(
                    &self.db,
                    Some(project_id),
                    Some(&installation_id),
                )
                .await
                .unwrap_or(false);
                if !is_bound {
                    return Ok(CaptureOutcome::Skipped("code-host-reader-unavailable"));
                }
                let Some(token) = github_app
                    .pull_request_learning_token(&installation_id)
                    .await
                else {
                    return Ok(CaptureOutcome::Skipped("code-host-reader-unavailable"));
                };
                LearningReader::GitHub {
                    app: github_app,
                    token,
                    organization_name,
                    repository_name,
                }
            }
            CodeRepositoryType::GitLab | CodeRepositoryType::Forgejo => {
                let Some(code_hosts) = &self.code_hosts else {
                    return Ok(CaptureOutcome::Skipped("code-host-reader-unavailable"));
                };
                let api = code_hosts
                    .connection_api(&repository_id.to_string())
                    .await
                    .ok()
                    .flatten()
                    .filter(|api| api.gitlab.is_some() || api.forgejo.is_some());
                let Some(api) = api else {
                    return Ok(CaptureOutcome::Skipped("code-host-reader-unavailable"));
                };
                LearningReader::Connection(Box::new(api))
            }
            CodeRepositoryType::Git => {
                return Ok(CaptureOutcome::Skipped("code-host-reader-unavailable"));
            }
        };
        let bot_logins = reader.bot_logins();

        let ai_files = run.ai_files();
        let ai_paths: Vec<String> = ai_files.iter().map(|file| file.path.clone()).collect();
        let url = text("pullRequestUrl");
        let meta = PullRequestMeta {
            number: Some(number),
            url: url.as_deref(),
        };
        let mut candidates = Vec::new();
        if new_state == PullRequestState::Merged {
            match reader.commits(number).await {
                Ok(commits) => {
                    let commits: Vec<CommitSnapshot> = commits.into_iter().map(commit_snapshot).collect();
                    let follow_up = find_human_follow_up_commits(&commits, &bot_logins);
                    if let (Some(ai_last), false) = (&follow_up.ai_last_commit_sha, follow_up.human_commits.is_empty()) {
                        let human_files = self
                            .human_edit_files(
                                &mut reader,
                                ai_last,
                                &follow_up.human_commits,
                                follow_up.has_intermediate_branch_merge,
                            )
                            .await;
                        if !human_files.is_empty() {
                            candidates.extend(extract_from_human_merged_edit(
                                &ai_files,
                                &human_files,
                                &follow_up.human_commits,
                                meta,
                                &bot_logins,
                            ));
                        }
                    }
                }
                Err(error) => tracing::debug!(
                    "Code repository lessons: could not read the commits of pull request #{number}: {error}"
                ),
            }
        }
        let comments: Vec<ReviewComment> = reader
            .review_comments(number)
            .await
            .into_iter()
            .map(review_comment)
            .collect();
        if !comments.is_empty() {
            let outcome = if new_state == PullRequestState::Merged {
                ReviewOutcome::Merged
            } else {
                ReviewOutcome::ClosedUnmerged
            };
            candidates.extend(extract_from_review_comments(
                &comments,
                outcome,
                meta,
                &ai_paths,
                &bot_logins,
            ));
        }
        if candidates.is_empty() {
            return Ok(CaptureOutcome::Recorded(RecordedLessons::default()));
        }
        Ok(CaptureOutcome::Recorded(
            self.store
                .record(
                    &project_id.to_string(),
                    &repository_id.to_string(),
                    &candidates,
                    now,
                )
                .await,
        ))
    }

    /// The files people changed after OneUptime AI's last commit (`readHumanEditFiles`): the
    /// comparison from it to their last, or - when the base branch was merged in between, whose
    /// files are not theirs - each of their commits read on its own, at most five.
    async fn human_edit_files(
        &self,
        reader: &mut LearningReader<'_>,
        ai_last_commit_sha: &str,
        human_commits: &[CommitSnapshot],
        has_intermediate_branch_merge: bool,
    ) -> Vec<ChangedFile> {
        if !has_intermediate_branch_merge {
            let Some(last) = human_commits.last() else {
                return Vec::new();
            };
            return reader
                .compare_with_patches(ai_last_commit_sha, &last.sha)
                .await
                .map(|files| files.into_iter().map(changed_file).collect())
                .unwrap_or_default();
        }
        let mut by_path: Vec<ChangedFile> = Vec::new();
        for commit in human_commits.iter().take(MAX_INDIVIDUAL_COMMIT_FETCHES) {
            let Ok(files) = reader.commit_files_with_patches(&commit.sha).await else {
                continue;
            };
            for file in files.into_iter().map(changed_file) {
                match by_path
                    .iter_mut()
                    .find(|known| known.path.to_lowercase() == file.path.to_lowercase())
                {
                    Some(known) => {
                        known.status = file.status;
                        known.additions =
                            Some(known.additions.unwrap_or(0) + file.additions.unwrap_or(0));
                        known.deletions =
                            Some(known.deletions.unwrap_or(0) + file.deletions.unwrap_or(0));
                        let joined: Vec<String> = [known.patch.take(), file.patch]
                            .into_iter()
                            .flatten()
                            .collect();
                        known.patch = (!joined.is_empty()).then(|| joined.join("\n"));
                    }
                    None => by_path.push(file),
                }
            }
        }
        by_path
    }
}

/// Where a pull request's commits, changes and comments are read from to learn from it (Node's
/// `PullRequestLearningReader`): GitHub's through the OneUptime GitHub App, GitLab's, Forgejo's
/// and Gitea's through the repository's connection, each answer settled on it.
enum LearningReader<'a> {
    GitHub {
        app: &'a GitHubApp,
        token: ou_code_host::github::app::pull_request_lessons::PullRequestLearningToken,
        organization_name: String,
        repository_name: String,
    },
    Connection(Box<CodeHostConnectionApi>),
}

impl LearningReader<'_> {
    /// Who OneUptime's own commits and comments are by on the host: the connection's account
    /// (`botLogins`); on GitHub, the App's marks tell them.
    fn bot_logins(&self) -> Vec<String> {
        match self {
            Self::GitHub { .. } => Vec::new(),
            Self::Connection(api) => api.account_login.clone().into_iter().collect(),
        }
    }

    /// The pull request's commits (`listCommits`).
    async fn commits(&mut self, number: i64) -> Result<Vec<LearningCommit>, String> {
        match self {
            Self::GitHub {
                app,
                token,
                organization_name,
                repository_name,
            } => app
                .pull_request_commits(token, organization_name, repository_name, number)
                .await
                .map_err(|error| error.to_string()),
            Self::Connection(api) => {
                let read = match (&api.gitlab, &api.forgejo) {
                    (Some(gitlab), _) => {
                        gitlab
                            .list_merge_request_commits(&api.gitlab_project, number)
                            .await
                    }
                    (None, Some(forgejo)) => {
                        forgejo
                            .list_pull_request_commits(&api.owner, &api.name, number)
                            .await
                    }
                    (None, None) => return Ok(Vec::new()),
                };
                api.settle(read).await.map_err(|error| error.to_string())
            }
        }
    }

    /// The files changed from `base` to `head`, with their diffs where the host gives them
    /// (`compareWithPatches`): Forgejo and Gitea compare without them.
    async fn compare_with_patches(
        &mut self,
        base: &str,
        head: &str,
    ) -> Result<Vec<LearningFile>, String> {
        match self {
            Self::GitHub {
                app,
                token,
                organization_name,
                repository_name,
            } => app
                .compare_with_patches(token, organization_name, repository_name, base, head)
                .await
                .map_err(|error| error.to_string()),
            Self::Connection(api) => {
                let read = match &api.gitlab {
                    Some(gitlab) => Some(
                        gitlab
                            .compare_commits_with_patches(&api.gitlab_project, base, head)
                            .await,
                    ),
                    None => None,
                };
                match read {
                    Some(read) => api.settle(read).await.map_err(|error| error.to_string()),
                    None => api
                        .compare_commits(base, head)
                        .await
                        .map(|range| range.files.into_iter().map(learning_file_of).collect())
                        .map_err(|error| error.to_string()),
                }
            }
        }
    }

    /// One commit's files, with their diffs where the host gives them (`getCommitWithPatches`):
    /// Forgejo and Gitea read it without them.
    async fn commit_files_with_patches(&mut self, sha: &str) -> Result<Vec<LearningFile>, String> {
        match self {
            Self::GitHub {
                app,
                token,
                organization_name,
                repository_name,
            } => app
                .commit_files_with_patches(token, organization_name, repository_name, sha)
                .await
                .map_err(|error| error.to_string()),
            Self::Connection(api) => {
                let read = match &api.gitlab {
                    Some(gitlab) => Some(
                        gitlab
                            .commit_files_with_patches(&api.gitlab_project, sha)
                            .await,
                    ),
                    None => None,
                };
                match read {
                    Some(read) => api.settle(read).await.map_err(|error| error.to_string()),
                    None => api
                        .commit(sha)
                        .await
                        .map(|(_, files)| files.into_iter().map(learning_file_of).collect())
                        .map_err(|error| error.to_string()),
                }
            }
        }
    }

    /// The pull request's comments (`listReviewComments`); what cannot be read is none.
    async fn review_comments(&mut self, number: i64) -> Vec<LearningComment> {
        match self {
            Self::GitHub {
                app,
                token,
                organization_name,
                repository_name,
            } => {
                app.pull_request_review_comments(token, organization_name, repository_name, number)
                    .await
            }
            Self::Connection(api) => {
                let read = match (&api.gitlab, &api.forgejo) {
                    (Some(gitlab), _) => Some(
                        gitlab
                            .list_merge_request_notes(&api.gitlab_project, number)
                            .await,
                    ),
                    // Forgejo's and Gitea's two lists answer none for what they cannot read,
                    // so there is nothing to settle on the connection.
                    (None, Some(forgejo)) => {
                        return forgejo
                            .list_pull_request_comments(&api.owner, &api.name, number)
                            .await;
                    }
                    (None, None) => None,
                };
                match read {
                    Some(read) => api.settle(read).await.unwrap_or_default(),
                    None => Vec::new(),
                }
            }
        }
    }
}

/// A file of a Forgejo or Gitea comparison or commit, which carries no diff.
fn learning_file_of(file: ou_code_host::hosts::types::CodeHostCommitFile) -> LearningFile {
    LearningFile {
        path: file.path,
        status: file.status,
        previous_path: None,
        additions: file
            .additions
            .and_then(|additions| i64::try_from(additions).ok())
            .unwrap_or(0),
        deletions: file
            .deletions
            .and_then(|deletions| i64::try_from(deletions).ok())
            .unwrap_or(0),
        patch: None,
    }
}

fn commit_snapshot(commit: LearningCommit) -> CommitSnapshot {
    CommitSnapshot {
        sha: commit.sha,
        message: commit.message,
        author_login: commit.author_login,
        author_name: commit.author_name,
        author_email: commit.author_email,
        is_bot: commit.is_bot,
    }
}

fn changed_file(file: LearningFile) -> ChangedFile {
    ChangedFile {
        path: file.path,
        status: file.status,
        previous_path: file.previous_path,
        additions: Some(file.additions),
        deletions: Some(file.deletions),
        patch: file.patch,
    }
}

fn review_comment(comment: LearningComment) -> ReviewComment {
    ReviewComment {
        body: comment.body,
        author_login: (!comment.author_login.is_empty()).then_some(comment.author_login),
        is_bot: comment.is_bot,
        file_path: comment.file_path,
        review_state: comment.review_state,
    }
}

#[cfg(test)]
#[path = "capture_coverage_tests.rs"]
mod coverage_tests;
