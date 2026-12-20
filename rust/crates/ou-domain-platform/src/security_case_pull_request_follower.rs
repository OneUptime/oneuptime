//! `SecurityCases:FollowLinkedPullRequests` for the pull requests people link to security cases
//! and Data Security issues as their fix (Node's `SecurityCasePullRequestFollower` and
//! `DataSecurityLinkedFixes` on `LinkedPullRequestFollower`, #10604, #10831).
//!
//! Every fifteen minutes each link still open is read through its repository's reader
//! (`LinkedPullRequestReader`): merged, with the commit it merged as and when, or closed. Once
//! merged:
//! - a security case's link has the deploys recorded since searched for one that contains its
//!   merge commit (`FixProductionVerifier.findDeployContainingFix`), written on the link's row
//!   and on the case's timeline, told to pages open on it, and its case's steps checked at once;
//! - a Data Security issue's link has its production check started immediately and followed by
//!   `FixProductionVerifier` from there (`DataSecurityLinkedFixes`).
//!
//! Each kind is followed in isolation: one that cannot be read never stops the other.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_fix::fix_production::verdict::{describe_deploy, FIX_PRODUCTION_THRESHOLDS};
use ou_ai::code_fix::fix_production::verifier::{
    FixDeploy, FixProductionVerifier, FixRepository, FollowedFix, VerifierRun,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::linked_pull_requests::{LinkedPullRequestStates, LinkedRepository};
use ou_code_host::pull_request_link::pull_request_link_name;
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{DatabaseRequestType, PgService, RealtimeEvent, RealtimeEventEmitter};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use serde_json::Map;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::data_security::linked_fixes::DataSecurityLinkedFixes;
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use crate::security_data_hooks::security_case_lines as lines;
use crate::security_data_hooks::security_case_step_checks::request_check;

/// The job that follows the links.
pub const FOLLOW_LINKED_PULL_REQUESTS_JOB: &str = "SecurityCases:FollowLinkedPullRequests";

/// The most links one run follows of each kind - open ones, merged ones waiting for a deploy -
/// the longest-waiting first (`SECURITY_CASE_PULL_REQUEST_FOLLOW_BATCH`).
pub const SECURITY_CASE_PULL_REQUEST_FOLLOW_BATCH: i64 = 100;

/// The table the links are kept in, whose rooms the case's pages listen in.
const LINK_TABLE: &str = "SecurityCasePullRequest";

/// The color of a link's deploy on the case's timeline (`Green500`).
const GREEN_500: &str = "#22c55e";

/// What a link is read with (`FOLLOW_SELECT` with `CODE_HOST_REPOSITORY_SELECT`): the link, and
/// its repository while it is there.
const FOLLOW_SELECT: &str = r#"SELECT link."_id", link."projectId", link."securityCaseId",
       link."pullRequestUrl", link."pullRequestNumber", link."pullRequestState",
       link."repoOrganizationName", link."repoName", link."mergeCommitSha", link."mergedAt",
       link."deployedAt",
       repository."_id" AS "repositoryId",
       repository."projectId" AS "repositoryProjectId",
       repository."repositoryHostedAt", repository."organizationName",
       repository."repositoryName", repository."gitHubAppInstallationId"
FROM "SecurityCasePullRequest" link
LEFT JOIN "CodeRepository" repository
  ON repository."_id" = link."codeRepositoryId"
 AND repository."deletedAt" IS NULL
WHERE link."deletedAt" IS NULL"#;

/// What finds the deploy that shipped a merged link: the first deploy of the link's project
/// recorded since its merge that contains its merge commit (`FixProductionVerifier
/// .findDeployContainingFix`, with no service named: every change of the project).
#[async_trait]
pub trait ShippedLinkDeploys: Send + Sync + fmt::Debug {
    /// The deploy that shipped `fix`, merged at `merged_at`, if one was recorded; `run` keeps
    /// what one run reads once.
    async fn find_deploy(
        &self,
        fix: &FollowedFix,
        merged_at: DateTime<Utc>,
        run: &mut VerifierRun,
    ) -> Result<Option<FixDeploy>, String>;
}

#[async_trait]
impl ShippedLinkDeploys for FixProductionVerifier {
    async fn find_deploy(
        &self,
        fix: &FollowedFix,
        merged_at: DateTime<Utc>,
        run: &mut VerifierRun,
    ) -> Result<Option<FixDeploy>, String> {
        self.find_deploy_containing_fix(fix, None, merged_at, run)
            .await
            .map_err(|error| error.to_string())
    }
}

/// The finder the model hooks are handed before the database service it reads exists: the
/// server fills it once it has built the service. Until then every search fails saying so, and
/// the job looks for the link's deploy next time; a clone shares what fills it.
#[derive(Debug, Clone, Default)]
pub struct ShippedLinkDeploysRelay {
    finder: Arc<OnceLock<Arc<dyn ShippedLinkDeploys>>>,
}

impl ShippedLinkDeploysRelay {
    /// A relay not filled yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fills the relay with `finder`, for every clone of it: `false`, and nothing changes, when
    /// it was filled already.
    pub fn fill(&self, finder: Arc<dyn ShippedLinkDeploys>) -> bool {
        self.finder.set(finder).is_ok()
    }
}

#[async_trait]
impl ShippedLinkDeploys for ShippedLinkDeploysRelay {
    async fn find_deploy(
        &self,
        fix: &FollowedFix,
        merged_at: DateTime<Utc>,
        run: &mut VerifierRun,
    ) -> Result<Option<FixDeploy>, String> {
        match self.finder.get() {
            Some(finder) => finder.find_deploy(fix, merged_at, run).await,
            None => Err("no finder of deploys is set up in this process".to_string()),
        }
    }
}

/// A link to follow, with its repository as its reader reads it: none when the repository is
/// gone.
#[derive(Debug, Clone)]
struct FollowedLink {
    id: Uuid,
    project_id: Uuid,
    security_case_id: Uuid,
    url: Option<String>,
    number: Option<i64>,
    state: Option<String>,
    owner: Option<String>,
    name: Option<String>,
    merge_commit_sha: Option<String>,
    merged_at: Option<DateTime<Utc>>,
    deployed_at: Option<DateTime<Utc>>,
    /// The repository's host as its row names it, for a commit's compare.
    repository_hosted_at: Option<String>,
    repository: Option<LinkedRepository>,
}

impl FollowedLink {
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        let repository_hosted_at: Option<String> = row.try_get("repositoryHostedAt")?;
        let repository = match row.try_get::<Option<Uuid>, _>("repositoryId")? {
            Some(id) => Some(LinkedRepository {
                id,
                project_id: row.try_get("repositoryProjectId")?,
                kind: CodeRepositoryType::read(repository_hosted_at.as_deref()),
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
            url: row.try_get("pullRequestUrl")?,
            number: row
                .try_get::<Option<i32>, _>("pullRequestNumber")?
                .map(i64::from),
            state: row.try_get("pullRequestState")?,
            owner: row.try_get("repoOrganizationName")?,
            name: row.try_get("repoName")?,
            merge_commit_sha: row.try_get("mergeCommitSha")?,
            merged_at: row.try_get("mergedAt")?,
            deployed_at: row.try_get("deployedAt")?,
            repository_hosted_at,
            repository,
        })
    }

    /// The link as a merged fix the production checks follow (`FixCommitSource`): its project,
    /// merge commit and repository, which a deploy is matched by.
    fn as_fix(&self, merge_commit_sha: &str, merged_at: Option<DateTime<Utc>>) -> FollowedFix {
        FollowedFix {
            id: self.id,
            project_id: self.project_id,
            ai_run_id: None,
            data_security_issue_id: None,
            created_by_user_id: None,
            code_repository_id: self.repository.as_ref().map(|repository| repository.id),
            created_at: None,
            merge_commit_sha: Some(merge_commit_sha.to_string()),
            merged_at,
            production_status: None,
            production_status_at: None,
            production_summary: None,
            production_check: None,
            production_baseline: Map::new(),
            pull_request_number: self.number,
            pull_request_url: self.url.clone(),
            deployed_at: None,
            deployed_version: None,
            deployed_commit_sha: None,
            repo_organization_name: self.owner.clone(),
            repo_name: self.name.clone(),
            repository: self.repository.as_ref().map(|repository| FixRepository {
                id: repository.id,
                project_id: Some(repository.project_id),
                hosted_at: self.repository_hosted_at.clone(),
                organization_name: repository.organization_name.clone(),
                repository_name: repository.repository_name.clone(),
                github_app_installation_id: repository.github_app_installation_id.clone(),
            }),
            linked_fix_shown_written: false,
        }
    }

    /// The pull request as a person names it: `acme/search#482` (`getPullRequestLinkName`).
    fn link_name(&self) -> String {
        pull_request_link_name(
            self.owner.as_deref().unwrap_or_default(),
            self.name.as_deref().unwrap_or_default(),
            self.number.unwrap_or_default(),
        )
    }
}

/// What following one link changed (`PullRequestFollowed`): read merged, or closed without
/// merging, or its deploy found, this time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PullRequestFollowed {
    /// Anything was written beside when it was followed.
    pub is_changed: bool,
    /// It was read merged.
    pub is_merged: bool,
    /// It was read closed without merging.
    pub is_closed: bool,
    /// The deploy that shipped it was found.
    pub is_shipped: bool,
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
    /// Those whose deploy was found.
    pub shipped: u64,
}

/// Follows the pull requests linked to security cases: reads them with `reader`, finds the
/// deploys of merged ones with `deploys`, writes on `pool`, says a deploy on the case's timeline
/// through `service`, and tells the pages open on a link through `realtime` when it changed.
#[derive(Clone)]
pub struct SecurityCasePullRequestFollower {
    pool: PgPool,
    reader: Arc<dyn LinkedPullRequestStates>,
    deploys: Option<Arc<dyn ShippedLinkDeploys>>,
    service: Option<Arc<PgService>>,
    realtime: Option<Arc<dyn RealtimeEventEmitter>>,
    data_security_linked_fixes: Option<Arc<DataSecurityLinkedFixes>>,
}

impl fmt::Debug for SecurityCasePullRequestFollower {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecurityCasePullRequestFollower")
            .field("reader", &self.reader)
            .field("deploys", &self.deploys)
            .field("writes_timelines", &self.service.is_some())
            .field("tells_pages", &self.realtime.is_some())
            .field(
                "follows_data_security_fixes",
                &self.data_security_linked_fixes.is_some(),
            )
            .finish_non_exhaustive()
    }
}

impl SecurityCasePullRequestFollower {
    /// Follows the links kept on `pool`, reading their hosts with `reader`.
    pub fn new(pool: PgPool, reader: Arc<dyn LinkedPullRequestStates>) -> Self {
        Self {
            pool,
            reader,
            deploys: None,
            service: None,
            realtime: None,
            data_security_linked_fixes: None,
        }
    }

    /// The same, also following pull requests linked to Data Security issues in isolation.
    pub fn with_data_security_linked_fixes(
        mut self,
        follower: Arc<DataSecurityLinkedFixes>,
    ) -> Self {
        self.data_security_linked_fixes = Some(follower);
        self
    }

    /// The same, finding the deploy of each merged link with `deploys`; without it a merged link
    /// is not followed further.
    pub fn with_deploys(mut self, deploys: Arc<dyn ShippedLinkDeploys>) -> Self {
        self.deploys = Some(deploys);
        self
    }

    /// The same, saying on a case's timeline through `service` which deploy shipped its link.
    pub fn with_service(mut self, service: Arc<PgService>) -> Self {
        self.service = Some(service);
        self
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
        let links = self.read_to_follow(now).await.map_err(|error| {
            format!("could not read the security case pull requests to follow: {error}")
        })?;
        let mut run = FollowRun::default();
        let mut checks = VerifierRun::new(now);
        for link in &links {
            if has_passed() {
                break;
            }
            let followed = self
                .follow_one(self.service.as_deref(), link, &mut checks)
                .await;
            run.followed += 1;
            run.merged += u64::from(followed.is_merged);
            run.closed += u64::from(followed.is_closed);
            run.shipped += u64::from(followed.is_shipped);
        }
        Ok(run)
    }

    /// One link of `project_id`, now (`followById`): one just linked that merged already, its
    /// deploy said on its case's timeline through `service`. Never fails.
    pub async fn follow_by_id(
        &self,
        service: &PgService,
        project_id: Uuid,
        id: Uuid,
        now: DateTime<Utc>,
    ) -> PullRequestFollowed {
        let read = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{FOLLOW_SELECT} AND link."_id" = $1 AND link."projectId" = $2"#
        )))
        .bind(id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await;
        let link = match read.map(|row| row.as_ref().map(FollowedLink::of_row)) {
            Ok(Some(Ok(link))) => link,
            Ok(None) => return PullRequestFollowed::default(),
            Ok(Some(Err(error))) | Err(error) => {
                tracing::error!(
                    "SecurityCasePullRequestFollower: could not read linked pull request {id} to follow it: {error}"
                );
                return PullRequestFollowed::default();
            }
        };
        self.follow_one(Some(service), &link, &mut VerifierRun::new(now))
            .await
    }

    /// The links to follow (`readToFollow`): those still open, then - while deploys are found -
    /// the merged ones whose deploy is not seen yet, for as long as an AI fix's is waited for;
    /// each kind the longest-waiting first.
    async fn read_to_follow(&self, now: DateTime<Utc>) -> Result<Vec<FollowedLink>, sqlx::Error> {
        let mut rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{FOLLOW_SELECT} AND link."pullRequestState" = $1
               ORDER BY link."followedAt" ASC LIMIT $2"#
        )))
        .bind(PullRequestState::Open.as_str())
        .bind(SECURITY_CASE_PULL_REQUEST_FOLLOW_BATCH)
        .fetch_all(&self.pool)
        .await?;
        if self.deploys.is_some() {
            // Merged, and no deploy of it seen yet: looked for as long as an AI fix's is.
            let waited_since = now - Duration::days(FIX_PRODUCTION_THRESHOLDS.max_deploy_wait_days);
            rows.extend(
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"{FOLLOW_SELECT} AND link."pullRequestState" = $1
                         AND link."deployedAt" IS NULL AND link."mergedAt" > $2
                       ORDER BY link."followedAt" ASC LIMIT $3"#
                )))
                .bind(PullRequestState::Merged.as_str())
                .bind(waited_since)
                .bind(SECURITY_CASE_PULL_REQUEST_FOLLOW_BATCH)
                .fetch_all(&self.pool)
                .await?,
            );
        }
        rows.iter().map(FollowedLink::of_row).collect()
    }

    /// One link (`followOne`): its state, read through its repository while it is open; its
    /// deploy once merged. What changed is written, told and checked; a host that could not be
    /// read is read again next time. Never fails.
    async fn follow_one(
        &self,
        service: Option<&PgService>,
        link: &FollowedLink,
        run: &mut VerifierRun,
    ) -> PullRequestFollowed {
        let now = run.now;
        let mut followed = PullRequestFollowed::default();
        let mut state = link.state.as_deref().and_then(PullRequestState::from_known);
        let mut merged_at = link.merged_at;
        let mut merge_commit_sha = link.merge_commit_sha.clone().filter(|sha| !sha.is_empty());
        // What this follow writes beside when it was followed.
        let mut read_state = None;
        let mut read_merged_at = None;
        let mut read_merge_commit_sha = None;
        let number = link.number.filter(|number| *number != 0);
        if let (Some(PullRequestState::Open), Some(repository), Some(number)) =
            (state, &link.repository, number)
        {
            match self.reader.read_state(repository, number).await {
                Ok(read) => {
                    if read.state != PullRequestState::Open {
                        followed.is_changed = true;
                        followed.is_merged = read.state == PullRequestState::Merged;
                        followed.is_closed = read.state == PullRequestState::Closed;
                        read_state = Some(read.state);
                        state = Some(read.state);
                    }
                    if read.state == PullRequestState::Merged {
                        let at = read.merged_at.unwrap_or(now);
                        read_merged_at = Some(at);
                        merged_at = Some(at);
                        if let Some(sha) = read.merge_commit_sha.filter(|sha| !sha.is_empty()) {
                            merge_commit_sha = Some(sha.clone());
                            read_merge_commit_sha = Some(sha);
                        }
                    }
                }
                Err(problem) => tracing::debug!(
                    "LinkedPullRequestFollower: could not follow security case pull request {}; it is followed again next time: {problem:?}",
                    link.id
                ),
            }
        }

        // Merged, its deploy not seen yet: the deploys recorded since are searched.
        let mut deploy = None;
        if let (Some(deploys), Some(PullRequestState::Merged), None, Some(sha)) = (
            &self.deploys,
            state,
            link.deployed_at,
            merge_commit_sha.as_deref(),
        ) {
            let fix = link.as_fix(sha, merged_at);
            match deploys
                .find_deploy(&fix, merged_at.unwrap_or(now), run)
                .await
            {
                Ok(Some(found)) => {
                    followed.is_changed = true;
                    followed.is_shipped = true;
                    say_shipped(service, link, &found).await;
                    deploy = Some(found);
                }
                Ok(None) => {}
                Err(problem) => tracing::debug!(
                    "LinkedPullRequestFollower: could not follow security case pull request {}; it is followed again next time: {problem}",
                    link.id
                ),
            }
        }

        // `updateColumnsByIdWithoutHooks`: when it was followed, and what changed with
        // `updatedAt`; with nothing changed `updatedAt` stays as it was.
        let written = sqlx::query(
            r#"UPDATE "SecurityCasePullRequest"
               SET "pullRequestState" = COALESCE($2, "pullRequestState"),
                   "mergedAt" = COALESCE($3, "mergedAt"),
                   "mergeCommitSha" = COALESCE($4, "mergeCommitSha"),
                   "deployedAt" = COALESCE($5, "deployedAt"),
                   "deployedVersion" = COALESCE($6, "deployedVersion"),
                   "deployedCommitSha" = COALESCE($7, "deployedCommitSha"),
                   "followedAt" = $8,
                   "updatedAt" = CASE WHEN $9 THEN $8 ELSE "updatedAt" END
               WHERE "_id" = $1"#,
        )
        .bind(link.id)
        .bind(read_state.map(PullRequestState::as_str))
        .bind(read_merged_at)
        .bind(read_merge_commit_sha)
        .bind(deploy.as_ref().map(|deploy| deploy.time))
        .bind(deploy.as_ref().and_then(|deploy| deploy.version.clone()))
        .bind(deploy.as_ref().map(|deploy| deploy.commit_sha.clone()))
        .bind(now)
        .bind(followed.is_changed)
        .execute(&self.pool)
        .await;
        if let Err(error) = written {
            tracing::error!(
                "LinkedPullRequestFollower: could not write what it found of security case pull request {}: {error}",
                link.id
            );
            return followed;
        }

        if followed.is_changed {
            // The merge, the close or the deploy shows on the case's Response Plan at once,
            // before the steps are checked.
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

/// The deploy that shipped `link`, on its case's timeline at the deploy's time (`sayShipped`).
/// Never fails: what could not be said is logged.
async fn say_shipped(service: Option<&PgService>, link: &FollowedLink, deploy: &FixDeploy) {
    let Some(service) = service else {
        tracing::error!(
            "SecurityCasePullRequestFollower: could not say on its case that linked pull request {} shipped: no database service in this process",
            link.id
        );
        return;
    };
    let line = lines::pull_request_shipped(
        &link.link_name(),
        link.url.as_deref().unwrap_or_default(),
        &describe_deploy(deploy.version.as_deref(), Some(&deploy.commit_sha)),
    );
    create_security_case_feed_item(
        service,
        &SecurityCaseFeedItem {
            project_id: &link.project_id.to_string(),
            security_case_id: &link.security_case_id.to_string(),
            feed_info_in_markdown: &line,
            event_type: EVENT_RESPONSE_ACTION,
            more_information_in_markdown: None,
            display_color: Some(GREEN_500),
            user_id: None,
            posted_at: Some(deploy.time),
        },
    )
    .await;
}

#[async_trait]
impl DomainJobExecutor for SecurityCasePullRequestFollower {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        let has_passed = || ctx.deadline.has_passed();
        let case_result = self.follow_all(now, has_passed).await;
        let ds_result = match &self.data_security_linked_fixes {
            Some(ds_links) => Some(ds_links.follow_all(now, &has_passed).await),
            None => None,
        };

        let (case_run, case_err) = match case_result {
            Ok(run) => (run, None),
            Err(err) => {
                tracing::error!(
                    "SecurityCases:FollowLinkedPullRequests: security case linked PRs failed: {err}"
                );
                (FollowRun::default(), Some(err))
            }
        };

        let Some(ds_result) = ds_result else {
            if let Some(err) = case_err {
                return Err(HandlerError::Failed(err));
            }
            return Ok(JobExecutionResult {
                records_processed: case_run.followed,
                summary: format!(
                    "Followed {} pull request(s) linked to security cases: {} merged, {} closed without merging, {} shipped",
                    case_run.followed, case_run.merged, case_run.closed, case_run.shipped
                ),
            });
        };

        let (ds_run, ds_err) = match ds_result {
            Ok(run) => (run, None),
            Err(err) => {
                tracing::error!(
                    "SecurityCases:FollowLinkedPullRequests: Data Security linked fixes failed: {err}"
                );
                (Default::default(), Some(err))
            }
        };

        if let (Some(c_err), Some(d_err)) = (case_err, ds_err) {
            return Err(HandlerError::Failed(format!(
                "security cases: {c_err}; Data Security: {d_err}"
            )));
        }

        Ok(JobExecutionResult {
            records_processed: case_run.followed + ds_run.followed,
            summary: format!(
                "Followed {} pull request(s) linked to security cases: {} merged, {} closed without merging, {} shipped; followed {} pull request(s) linked to Data Security issues: {} merged, {} closed without merging",
                case_run.followed,
                case_run.merged,
                case_run.closed,
                case_run.shipped,
                ds_run.followed,
                ds_run.merged,
                ds_run.closed
            ),
        })
    }
}
