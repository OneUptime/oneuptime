//! What follows a fix newly verified or regressed (Node's `FixRegressionFollowUp.onVerdictSettled`
//! and `AutoMergeEligibilityGate.recordRegressionDemotionForFix`, #13180, #13221):
//!
//! - The verdict comment on the merged pull request - GitHub's through the App's installation
//!   bound to the project, GitLab's, Forgejo's and Gitea's through the repository's connection -
//!   written once per verdict, edited in place when the verdict changes, and only what the
//!   repository may show: on a public repository, or one whose visibility is not known, or one
//!   set to links only, a neutral notice and a link into OneUptime
//!   ([`super::super::follow_up::compose_production_verdict_comment`]). Kept as
//!   `productionBaseline.verdictComment`.
//! - A regressed fix's lane loses the autonomy it earned in its repository: the demotion is kept
//!   where the Closed Loop page reads it (`ai-autonomy-regression-demotion`), for 90 days.
//!
//! Each is best effort: what fails is logged, and the verdict stands.

use std::time::Duration as StdDuration;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_code_host::kind::CodeRepositoryType;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use super::{database_error, text_column, FixProductionVerifier, FollowedFix, ShippedFix};
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::follow_up::{
    compose_production_verdict_comment, VerdictCommentInput,
};
use crate::code_fix::fix_production::verdict::FixProductionVerdict;
use crate::code_fix::github_run_reply::build_run_url;
use crate::production_review::host::{
    GitHubReviewedRepository, ProductionReviewHost, ProductionReviewHosts,
};
use crate::production_review::report::{
    posting, ProductionReviewPosting, ProductionReviewPullRequestContent,
};
use crate::AiError;

/// Where a verdict comment's fence is kept (`VERDICT_COMMENT_DEDUPE_NAMESPACE`).
pub const VERDICT_COMMENT_DEDUPE_NAMESPACE: &str = "fix-production-verdict-comment";

/// How long a fence holds (`DEDUPE_TTL_SECONDS`): a week.
const DEDUPE_TTL: StdDuration = StdDuration::from_secs(7 * 24 * 60 * 60);

use crate::closed_loop::AUTONOMY_DEMOTION_NAMESPACE;

/// How long a demotion is kept (`AUTONOMY_DEMOTION_TTL_SECONDS`): 90 days.
const AUTONOMY_DEMOTION_TTL: StdDuration = StdDuration::from_secs(90 * 24 * 60 * 60);

/// What a verdict comment did (`VerdictCommentResult`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VerdictCommentResult {
    pub posted: bool,
    pub skipped_reason: Option<String>,
    pub comment_id: Option<i64>,
}

impl VerdictCommentResult {
    fn skipped(reason: impl Into<String>) -> Self {
        Self {
            posted: false,
            skipped_reason: Some(reason.into()),
            comment_id: None,
        }
    }
}

/// The repository a comment is written to, as the comment reads it.
#[derive(Debug, Clone)]
struct CommentedRepository {
    id: Uuid,
    provider: CodeRepositoryType,
    organization_name: Option<String>,
    repository_name: Option<String>,
    github_app_installation_id: Option<String>,
    content: ProductionReviewPullRequestContent,
}

const REPOSITORY_SQL: &str = r#"SELECT "_id", "repositoryHostedAt", "organizationName", "repositoryName",
       "gitHubAppInstallationId", "productionReviewPullRequestContent"
FROM "CodeRepository" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

/// A fix's verdict comment, kept with the fix (`productionBaseline.verdictComment`).
const PERSIST_VERDICT_COMMENT_SQL: &str = r#"UPDATE "AIAgentTaskPullRequest"
SET "productionBaseline" = CASE WHEN jsonb_typeof("productionBaseline") = 'object'
        THEN "productionBaseline" ELSE CAST('{}' AS jsonb) END
        || jsonb_build_object('verdictComment', CAST($2 AS jsonb)),
    "version" = "version" + 1,
    "updatedAt" = now()
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

const RUN_SQL: &str = r#"SELECT "codeFixTaskType", "codeTaskId", "projectId" FROM "AIRun"
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl FixProductionVerifier {
    /// What follows a fix newly verified or regressed (`onVerdictSettled`, and the demotion
    /// `settle` records): never failing the verdict.
    pub(super) async fn after_verdict(
        &self,
        fix: &mut FollowedFix,
        verdict: &FixProductionVerdict,
        deploy: Option<&ShippedFix>,
        now: DateTime<Utc>,
    ) {
        if !matches!(
            verdict.status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        ) {
            return;
        }
        // A regressed fix's second round, when the project opted in for its lane: started
        // first, so the comment links to it.
        let round_two = match (&self.round_two, verdict.status) {
            (Some((code_tasks, project_llm)), FixProductionStatus::Regressed) => Some(
                code_tasks
                    .start_automatic_round_two(project_llm.as_ref(), fix.project_id, fix.id, now)
                    .await,
            ),
            _ => None,
        };
        if let Some(round_two) = &round_two {
            if round_two.enqueued {
                tracing::info!(
                    "Fix verification: fix pull request {} regressed; its second round {:?} was queued.",
                    fix.id,
                    round_two.ai_run_id
                );
            } else {
                tracing::debug!(
                    "Fix verification: no automatic second round for fix pull request {}: {} ({})",
                    fix.id,
                    round_two.reason,
                    round_two.outcome.as_str()
                );
            }
            if let Some(run_id) = round_two.ai_run_id.filter(|_| round_two.enqueued) {
                fix.production_baseline.insert(
                    "round2FollowUp".to_string(),
                    json!({
                        "aiRunId": run_id.to_string(),
                        "trigger": "automatic",
                        "queuedAt": iso(now),
                    }),
                );
            }
        }
        let round_two_run_id = round_two
            .as_ref()
            .filter(|round_two| round_two.enqueued)
            .and_then(|round_two| round_two.ai_run_id);
        let comment = self
            .post_verdict_comment(fix, verdict, deploy, round_two_run_id, now)
            .await;
        if let Some(reason) = &comment.skipped_reason {
            tracing::debug!(
                "Fix verification: no verdict comment on fix pull request {}: {reason}",
                fix.id
            );
        }
    }

    /// The verdict comment on the merged pull request (`postProductionVerdictComment`): one per
    /// verdict, edited in place when an earlier one is there, posting only what the repository
    /// may show.
    pub(super) async fn post_verdict_comment(
        &self,
        fix: &mut FollowedFix,
        verdict: &FixProductionVerdict,
        deploy: Option<&ShippedFix>,
        round_two_run_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> VerdictCommentResult {
        if !matches!(
            verdict.status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        ) {
            return VerdictCommentResult::skipped("Not a terminal verdict.");
        }
        let Some(number) = fix
            .pull_request_number
            .filter(|number| *number > 0)
            .and_then(|number| u64::try_from(number).ok())
        else {
            return VerdictCommentResult::skipped("Pull request number is missing.");
        };
        let watch = fix.production_baseline.get("externalWatch");
        if watch.and_then(|watch| watch.get("postVerdictComment")) == Some(&Value::Bool(false)) {
            return VerdictCommentResult::skipped(
                "Verdict comments are disabled for this external pull request watch.",
            );
        }
        // Dedupe 1: the fix's own record of a comment for this very verdict.
        let existing = fix.production_baseline.get("verdictComment").cloned();
        let existing_id = existing
            .as_ref()
            .and_then(|existing| existing.get("commentId"))
            .and_then(Value::as_i64);
        if existing
            .as_ref()
            .and_then(|existing| existing.get("status"))
            .and_then(Value::as_str)
            == Some(verdict.status.as_str())
        {
            return VerdictCommentResult {
                posted: false,
                skipped_reason: Some(format!(
                    "Verdict comment already posted for status {}.",
                    verdict.status.as_str()
                )),
                comment_id: existing_id,
            };
        }
        let repository = match self.commented_repository(fix).await {
            Ok(Some(repository)) => repository,
            Ok(None) => {
                return VerdictCommentResult::skipped(
                    "No connected code repository found for this fix.",
                )
            }
            Err(error) => return VerdictCommentResult::skipped(error.to_string()),
        };
        if !repository.provider.has_production_review() {
            return VerdictCommentResult::skipped(format!(
                "Code host {} does not support pull request comments.",
                repository.provider.as_str()
            ));
        }
        let host = match self.comment_host(fix.project_id, &repository).await {
            Ok(Some(host)) => host,
            Ok(None) => {
                return VerdictCommentResult::skipped(
                    "Code host connection is unavailable or not bound to this project.",
                )
            }
            Err(error) => return VerdictCommentResult::skipped(error.to_string()),
        };
        // Dedupe 2: one fence per project, fix and verdict, across every replica.
        let fence = format!(
            "{VERDICT_COMMENT_DEDUPE_NAMESPACE}-{}:{}:{}",
            fix.project_id,
            fix.id,
            verdict.status.as_str()
        );
        if !self.take_fence(&fence).await {
            return VerdictCommentResult::skipped("Verdict comment already in flight or posted.");
        }
        let written = self
            .write_verdict_comment(
                fix,
                verdict,
                deploy,
                round_two_run_id,
                &repository,
                host.as_ref(),
                number,
                existing_id,
                now,
            )
            .await;
        match written {
            Ok(result) => result,
            Err(reason) => {
                self.release_fence(&fence).await;
                tracing::error!(
                    "FixRegressionFollowUp: failed to post verdict comment on PR #{number} in repository {}: {reason}",
                    repository.id
                );
                VerdictCommentResult::skipped(reason)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn write_verdict_comment(
        &self,
        fix: &mut FollowedFix,
        verdict: &FixProductionVerdict,
        deploy: Option<&ShippedFix>,
        round_two_run_id: Option<Uuid>,
        repository: &CommentedRepository,
        host: &dyn ProductionReviewHost,
        number: u64,
        existing_id: Option<i64>,
        now: DateTime<Utc>,
    ) -> Result<VerdictCommentResult, String> {
        // Unknown visibility is taken for public.
        let is_public = host.is_repository_public().await;
        let posting = posting(repository.content, is_public);
        let (carries_private_record, task_id) =
            crate::code_task::revert::fix_privacy(&self.pool, fix.project_id, fix.id)
                .await
                .map_err(|error| error.to_string())?;
        let dashboard = self.dashboard_url.as_deref();
        let task_url = match (dashboard, task_id.or(fix.ai_run_id)) {
            (Some(dashboard), Some(task_id)) => {
                Some(build_run_url(dashboard, fix.project_id, task_id))
            }
            _ => None,
        };
        let round_two_url = match (dashboard, round_two_run_id) {
            (Some(dashboard), Some(run_id)) => {
                Some(build_run_url(dashboard, fix.project_id, run_id))
            }
            _ => None,
        };
        let fix_id = fix.id.to_string();
        let deployed_version = deploy
            .and_then(|deploy| deploy.deployed_version.clone())
            .filter(|version| !version.is_empty())
            .or_else(|| fix.deployed_version.clone());
        let deployed_commit_sha = deploy
            .and_then(|deploy| deploy.deployed_commit_sha.clone())
            .filter(|sha| !sha.is_empty())
            .or_else(|| fix.deployed_commit_sha.clone());
        let summary = Some(verdict.summary.as_str())
            .filter(|summary| !summary.is_empty())
            .or(fix.production_summary.as_deref());
        let body = compose_production_verdict_comment(&VerdictCommentInput {
            fix_id: &fix_id,
            status: verdict.status,
            summary,
            deployed_version: deployed_version.as_deref(),
            deployed_commit_sha: deployed_commit_sha.as_deref(),
            task_url: task_url.as_deref(),
            round_two_task_url: round_two_url.as_deref(),
            product_name: "OneUptime",
            posting,
            is_public_repository: is_public,
            pull_request_term: host.pull_request_term(),
            omit_telemetry_summary: carries_private_record,
        });
        let written = host
            .write_comment(
                number,
                fix.pull_request_url.as_deref().unwrap_or_default(),
                existing_id,
                &body,
            )
            .await
            .map_err(|error| error.to_string())?;
        let posting_kind = if posting == ProductionReviewPosting::Link {
            "Link"
        } else {
            "Review"
        };
        let mut evidence = json!({
            "status": verdict.status.as_str(),
            "commentId": written.comment_id,
            "posting": posting_kind,
            "postedAt": iso(now),
        });
        if !written.html_url.is_empty() {
            if let Some(evidence) = evidence.as_object_mut() {
                evidence.insert("commentUrl".to_string(), json!(written.html_url));
            }
        }
        match sqlx::query(PERSIST_VERDICT_COMMENT_SQL)
            .bind(fix.id)
            .bind(&evidence)
            .execute(&self.pool)
            .await
        {
            Ok(_) => {
                fix.production_baseline
                    .insert("verdictComment".to_string(), evidence);
            }
            Err(error) => tracing::error!(
                "FixRegressionFollowUp: failed to persist baseline metadata on PR {}: {error}",
                fix.id
            ),
        }
        Ok(VerdictCommentResult {
            posted: true,
            skipped_reason: None,
            comment_id: Some(written.comment_id),
        })
    }

    /// The fix's repository, with what its comment is posted by (`resolveRepositoryForFix`).
    async fn commented_repository(
        &self,
        fix: &FollowedFix,
    ) -> Result<Option<CommentedRepository>, AiError> {
        let Some(repository_id) = fix
            .code_repository_id
            .or_else(|| fix.repository.as_ref().map(|repository| repository.id))
        else {
            return Ok(None);
        };
        let row = sqlx::query(REPOSITORY_SQL)
            .bind(repository_id)
            .bind(fix.project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)?;
        Ok(row.map(|row| CommentedRepository {
            id: row.try_get("_id").unwrap_or(repository_id),
            provider: CodeRepositoryType::read(text_column(&row, "repositoryHostedAt").as_deref()),
            organization_name: text_column(&row, "organizationName"),
            repository_name: text_column(&row, "repositoryName"),
            github_app_installation_id: text_column(&row, "gitHubAppInstallationId"),
            content: ProductionReviewPullRequestContent::read(
                text_column(&row, "productionReviewPullRequestContent").as_deref(),
            ),
        }))
    }

    /// The host the comment is written through (`openCommentHost`): GitHub's only through an
    /// installation bound to the fix's project.
    async fn comment_host(
        &self,
        project_id: Uuid,
        repository: &CommentedRepository,
    ) -> Result<Option<Box<dyn ProductionReviewHost>>, AiError> {
        let mut hosts = ProductionReviewHosts::new(std::sync::Arc::clone(&self.db));
        if let Some(app) = &self.github_app {
            hosts = hosts.with_github_app(std::sync::Arc::clone(app), None);
        }
        if let Some(code_hosts) = &self.code_hosts {
            hosts = hosts.with_code_hosts(code_hosts.clone());
        }
        if repository.provider == CodeRepositoryType::GitHub {
            let (Some(installation), Some(owner), Some(name)) = (
                repository.github_app_installation_id.clone(),
                repository.organization_name.clone(),
                repository.repository_name.clone(),
            ) else {
                return Ok(None);
            };
            let bound = ou_code_host::github::binding::is_installation_bound_to_project(
                &self.db,
                project_id,
                &installation,
            )
            .await
            .map_err(database_error)?;
            if !bound {
                tracing::debug!(
                    "FixRegressionFollowUp: refusing GitHub PR comment for repository {} - installation is not bound to project {project_id}.",
                    repository.id
                );
                return Ok(None);
            }
            return Ok(hosts
                .github(GitHubReviewedRepository {
                    installation_id: installation,
                    organization_name: owner,
                    repository_name: name,
                })
                .map(|host| Box::new(host) as Box<dyn ProductionReviewHost>));
        }
        Ok(hosts
            .open_polled(repository.id)
            .await
            .map_err(database_error)?
            .map(|host| Box::new(host) as Box<dyn ProductionReviewHost>))
    }

    /// Takes the fence `key` (`acquireDedupeKey`): taken, or no fence to take - the fix's own
    /// record then dedupes.
    async fn take_fence(&self, key: &str) -> bool {
        let Some(atomic) = &self.atomic_cache else {
            return true;
        };
        match atomic.set_if_absent(key, "1".to_string(), DEDUPE_TTL).await {
            Ok(taken) => taken,
            Err(error) => {
                tracing::debug!(
                    "FixRegressionFollowUp: dedupe cache unavailable for {key} (falling back to DB dedupe): {error}"
                );
                true
            }
        }
    }

    async fn release_fence(&self, key: &str) {
        let Some(cache) = &self.cache else {
            return;
        };
        if let Err(error) = cache.delete(key).await {
            tracing::debug!("FixRegressionFollowUp: could not release dedupe key {key}: {error}");
        }
    }

    /// A regressed fix's lane, in its repository, back to auto pull requests with CI repair
    /// (`recordRegressionDemotionForFix`): kept where the Closed Loop page reads it.
    pub(super) async fn record_regression_demotion(
        &self,
        fix: &FollowedFix,
        production_summary: &str,
        now: DateTime<Utc>,
    ) {
        let Some(cache) = &self.cache else {
            return;
        };
        let Some(repository_id) = fix
            .code_repository_id
            .or_else(|| fix.repository.as_ref().map(|repository| repository.id))
        else {
            return;
        };
        let task_type = match self.demoted_task_type(fix).await {
            Ok(task_type) => task_type,
            Err(error) => {
                tracing::debug!(
                    "AutoMergeEligibilityGate: could not resolve AIRun taskType for regression demotion of PR {}: {error}",
                    fix.id
                );
                "FixException".to_string()
            }
        };
        let record = demotion_record(
            fix.project_id,
            repository_id,
            &task_type,
            fix.id,
            fix.pull_request_number,
            production_summary,
            now,
        );
        let key = format!(
            "{AUTONOMY_DEMOTION_NAMESPACE}-{}:{}:{task_type}",
            fix.project_id, repository_id
        );
        let reason = record
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        match cache
            .set(&key, record.to_string(), AUTONOMY_DEMOTION_TTL)
            .await
        {
            Ok(()) => tracing::warn!(
                project_id = %fix.project_id,
                "AutoMergeEligibilityGate: {reason}"
            ),
            Err(error) => tracing::warn!(
                "AutoMergeEligibilityGate: could not persist regression demotion in cache for {key}: {error}"
            ),
        }
    }

    /// The lane a fix was opened in: its run's recipe, else an exception fix's.
    async fn demoted_task_type(&self, fix: &FollowedFix) -> Result<String, AiError> {
        let Some(run_id) = fix.ai_run_id else {
            return Ok("FixException".to_string());
        };
        let row = sqlx::query(RUN_SQL)
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)?;
        let Some(row) = row else {
            return Ok("FixException".to_string());
        };
        let project: Option<Uuid> = row.try_get("projectId").ok().flatten();
        if project.is_some_and(|project| project != fix.project_id) {
            return Ok("FixException".to_string());
        }
        // `CodeFixTaskTypeHelper.fromDatabaseValue`: a recipe this server knows, else an
        // exception fix's.
        let stored = text_column(&row, "codeFixTaskType").unwrap_or_default();
        Ok(ou_code_host::task_type::CodeFixTaskType::ALL
            .into_iter()
            .find(|task_type| task_type.as_str() == stored)
            .map_or("FixException", |task_type| task_type.as_str())
            .to_string())
    }
}

/// The demotion a regression records (`recordRegressionDemotion`): from Level 3, auto-merge
/// into canary, down to Level 2, auto pull requests with CI repair, saying why.
pub fn demotion_record(
    project_id: Uuid,
    repository_id: Uuid,
    task_type: &str,
    pull_request_id: Uuid,
    pull_request_number: Option<i64>,
    production_summary: &str,
    now: DateTime<Utc>,
) -> Value {
    let reason = format!(
        "Instantly demoted to Level 2: Auto-PR + CI Self-Repair after production regression{}.",
        pull_request_number
            .map(|number| format!(" on PR #{number}"))
            .unwrap_or_default()
    );
    let mut record = json!({
        "projectId": project_id.to_string(),
        "codeRepositoryId": repository_id.to_string(),
        "taskType": task_type,
        "previousLevel": 3,
        "demotedToLevel": 2,
        "demotedAt": iso(now),
        "reason": reason,
        "regressedPullRequestId": pull_request_id.to_string(),
    });
    if let Some(object) = record.as_object_mut() {
        if let Some(number) = pull_request_number {
            object.insert("regressedPullRequestNumber".to_string(), json!(number));
        }
        if !production_summary.is_empty() {
            let units: Vec<u16> = production_summary.encode_utf16().take(500).collect();
            object.insert(
                "productionSummary".to_string(),
                json!(String::from_utf16_lossy(&units)),
            );
        }
    }
    record
}

#[cfg(test)]
#[path = "after_verdict_tests.rs"]
mod coverage_tests;
