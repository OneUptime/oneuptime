//! `SecurityCases:FollowLinkedPullRequests` for the pull requests people link to security cases
//! as their fix (Node's `SecurityCasePullRequestFollower` on `LinkedPullRequestFollower`, #10604).
//!
//! Every fifteen minutes each link still open is read through its repository's reader
//! (`LinkedPullRequestReader`): merged, with the commit it merged as and when, or closed. What
//! changed is written on the link's row without the hooks a person's change runs, told to the
//! pages open on it (the case's Response Plan), and the case's steps are checked at once. A link
//! read as still open only has when it was followed written, `updatedAt` left as it was. Each
//! link is followed on its own: a host that does not answer never stops the others, and is read
//! again next time.
//!
//! Not here yet, as the jobs register says: a merged link is not matched to the deploy that
//! shipped it (`FixProductionVerifier.findDeployContainingFix`), so the merged links waiting for
//! their deploy are not read, and a Data Security issue's linked fixes
//! (`DataSecurityLinkedFixes`) are not followed.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::linked_pull_requests::{LinkedPullRequestStates, LinkedRepository};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{DatabaseRequestType, RealtimeEvent, RealtimeEventEmitter};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::security_data_hooks::security_case_step_checks::request_check;

/// The job that follows the links.
pub const FOLLOW_LINKED_PULL_REQUESTS_JOB: &str = "SecurityCases:FollowLinkedPullRequests";

/// The most links one run follows, the longest-waiting first
/// (`SECURITY_CASE_PULL_REQUEST_FOLLOW_BATCH`).
pub const SECURITY_CASE_PULL_REQUEST_FOLLOW_BATCH: i64 = 100;

/// The table the links are kept in, whose rooms the case's pages listen in.
const LINK_TABLE: &str = "SecurityCasePullRequest";

/// A link still to follow, with its repository as its reader reads it (`FOLLOW_SELECT` with
/// `CODE_HOST_REPOSITORY_SELECT`): none when the repository is gone.
#[derive(Debug, Clone)]
struct FollowedLink {
    id: Uuid,
    project_id: Uuid,
    security_case_id: Uuid,
    number: Option<i64>,
    state: Option<String>,
    repository: Option<LinkedRepository>,
}

impl FollowedLink {
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        let repository = match row.try_get::<Option<Uuid>, _>("repositoryId")? {
            Some(id) => Some(LinkedRepository {
                id,
                project_id: row.try_get("repositoryProjectId")?,
                kind: CodeRepositoryType::read(
                    row.try_get::<Option<String>, _>("repositoryHostedAt")?
                        .as_deref(),
                ),
                organization_name: row.try_get("organizationName")?,
                repository_name: row.try_get("repositoryName")?,
                github_app_installation_id: row.try_get("gitHubAppInstallationId")?,
            }),
            None => None,
        };
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            security_case_id: row.try_get("securityCaseId")?,
            number: row
                .try_get::<Option<i32>, _>("pullRequestNumber")?
                .map(i64::from),
            state: row.try_get("pullRequestState")?,
            repository,
        })
    }
}

/// What following one link changed (`PullRequestFollowed`): read merged, or closed without
/// merging, this time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PullRequestFollowed {
    /// Anything was written beside when it was followed.
    pub is_changed: bool,
    /// It was read merged.
    pub is_merged: bool,
    /// It was read closed without merging.
    pub is_closed: bool,
}

/// What one run followed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FollowRun {
    /// The links read to follow.
    pub followed: u64,
    /// Those read merged.
    pub merged: u64,
    /// Those read closed without merging.
    pub closed: u64,
}

/// Follows the pull requests linked to security cases: reads them with `reader`, writes on
/// `pool`, tells the pages open on a link through `realtime` when it changed.
#[derive(Clone)]
pub struct SecurityCasePullRequestFollower {
    pool: PgPool,
    reader: Arc<dyn LinkedPullRequestStates>,
    realtime: Option<Arc<dyn RealtimeEventEmitter>>,
}

impl fmt::Debug for SecurityCasePullRequestFollower {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecurityCasePullRequestFollower")
            .field("reader", &self.reader)
            .field("tells_pages", &self.realtime.is_some())
            .finish_non_exhaustive()
    }
}

impl SecurityCasePullRequestFollower {
    /// Follows the links kept on `pool`, reading their hosts with `reader`.
    pub fn new(pool: PgPool, reader: Arc<dyn LinkedPullRequestStates>) -> Self {
        Self {
            pool,
            reader,
            realtime: None,
        }
    }

    /// The same, telling the pages open on a changed link through `realtime`.
    pub fn with_realtime(mut self, realtime: Arc<dyn RealtimeEventEmitter>) -> Self {
        self.realtime = Some(realtime);
        self
    }

    /// Every link still to follow, the longest-waiting first (`followAll`), until `has_passed`
    /// says the run's time is up: the rest are followed next time. Fails only when the links
    /// could not be read at all.
    pub async fn follow_all(
        &self,
        now: DateTime<Utc>,
        has_passed: impl Fn() -> bool,
    ) -> Result<FollowRun, String> {
        let links = self.read_to_follow().await.map_err(|error| {
            format!("could not read the security case pull requests to follow: {error}")
        })?;
        let mut run = FollowRun::default();
        for link in &links {
            if has_passed() {
                break;
            }
            let followed = self.follow_one(link, now).await;
            run.followed += 1;
            run.merged += u64::from(followed.is_merged);
            run.closed += u64::from(followed.is_closed);
        }
        Ok(run)
    }

    /// The links still open, the longest-waiting first (`readToFollow`'s open links; the merged
    /// ones it read too wait for a deploy, which is not matched here).
    async fn read_to_follow(&self) -> Result<Vec<FollowedLink>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT link."_id", link."projectId", link."securityCaseId",
                      link."pullRequestNumber", link."pullRequestState",
                      repository."_id" AS "repositoryId",
                      repository."projectId" AS "repositoryProjectId",
                      repository."repositoryHostedAt", repository."organizationName",
                      repository."repositoryName", repository."gitHubAppInstallationId"
               FROM "SecurityCasePullRequest" link
               LEFT JOIN "CodeRepository" repository
                 ON repository."_id" = link."codeRepositoryId"
                AND repository."deletedAt" IS NULL
               WHERE link."deletedAt" IS NULL AND link."pullRequestState" = $1
               ORDER BY link."followedAt" ASC
               LIMIT $2"#,
        )
        .bind(PullRequestState::Open.as_str())
        .bind(SECURITY_CASE_PULL_REQUEST_FOLLOW_BATCH)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(FollowedLink::of_row).collect()
    }

    /// One link (`followOne`): its state, read through its repository while it is open. What
    /// changed is written, told and checked; a host that could not be read is read again next
    /// time. Never fails.
    async fn follow_one(&self, link: &FollowedLink, now: DateTime<Utc>) -> PullRequestFollowed {
        let mut followed = PullRequestFollowed::default();
        let mut read_now = None;
        let number = link.number.filter(|number| *number != 0);
        if let (Some(PullRequestState::Open), Some(repository), Some(number)) = (
            link.state.as_deref().and_then(PullRequestState::from_known),
            &link.repository,
            number,
        ) {
            match self.reader.read_state(repository, number).await {
                Ok(read) if read.state != PullRequestState::Open => {
                    followed.is_changed = true;
                    followed.is_merged = read.state == PullRequestState::Merged;
                    followed.is_closed = read.state == PullRequestState::Closed;
                    read_now = Some(read);
                }
                Ok(_) => {}
                Err(problem) => tracing::debug!(
                    "LinkedPullRequestFollower: could not follow security case pull request {}; it is followed again next time: {problem:?}",
                    link.id
                ),
            }
        }

        // `updateColumnsByIdWithoutHooks`: when it was followed, and what changed with
        // `updatedAt`; with nothing changed `updatedAt` stays as it was.
        let written =
            match &read_now {
                Some(read) => {
                    let merged = read.state == PullRequestState::Merged;
                    let merge_commit = read
                        .merge_commit_sha
                        .as_deref()
                        .filter(|sha| merged && !sha.is_empty());
                    sqlx::query(
                        r#"UPDATE "SecurityCasePullRequest"
                       SET "pullRequestState" = $2,
                           "mergedAt" = CASE WHEN $3 THEN $4 ELSE "mergedAt" END,
                           "mergeCommitSha" = COALESCE($5, "mergeCommitSha"),
                           "followedAt" = $6,
                           "updatedAt" = $6
                       WHERE "_id" = $1"#,
                    )
                    .bind(link.id)
                    .bind(read.state.as_str())
                    .bind(merged)
                    .bind(read.merged_at.unwrap_or(now))
                    .bind(merge_commit)
                    .bind(now)
                    .execute(&self.pool)
                    .await
                }
                None => sqlx::query(
                    r#"UPDATE "SecurityCasePullRequest" SET "followedAt" = $2 WHERE "_id" = $1"#,
                )
                .bind(link.id)
                .bind(now)
                .execute(&self.pool)
                .await,
            };
        if let Err(error) = written {
            tracing::error!(
                "LinkedPullRequestFollower: could not write what it found of security case pull request {}: {error}",
                link.id
            );
            return followed;
        }

        if followed.is_changed {
            // The merge or the close shows on the case's Response Plan at once, before the
            // steps are checked.
            self.announce(link).await;
            request_check(
                Some(&self.pool),
                &link.project_id.to_string(),
                &link.security_case_id.to_string(),
            )
            .await;
        }
        followed
    }

    /// Tells the pages open on `link` that it changed (`onTriggerRealtime`): those who may read
    /// it hear it.
    async fn announce(&self, link: &FollowedLink) {
        if let Some(realtime) = &self.realtime {
            realtime
                .emit_realtime(RealtimeEvent {
                    table_name: LINK_TABLE.to_string(),
                    event_type: DatabaseRequestType::Update.verb().to_string(),
                    record_id: link.id.to_string(),
                    tenant_id: Some(link.project_id.to_string()),
                })
                .await;
        }
    }
}

#[async_trait]
impl DomainJobExecutor for SecurityCasePullRequestFollower {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let run = self
            .follow_all(Utc::now(), || ctx.deadline.has_passed())
            .await
            .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: run.followed,
            summary: format!(
                "Followed {} pull request(s) linked to security cases: {} merged, {} closed without merging",
                run.followed, run.merged, run.closed
            ),
        })
    }
}
