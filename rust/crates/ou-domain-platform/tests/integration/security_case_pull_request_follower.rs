//! `SecurityCases:FollowLinkedPullRequests` for the pull requests linked to security cases
//! (`SecurityCasePullRequestFollower`), on the test PostgreSQL. Each link still open is read from
//! its host - a fake that answers as a repository's reader does - the longest-waiting first. What
//! changed is written on its row, told to the pages open on it, and has its case's steps checked;
//! a link read as still open, or whose host could not be read, only has when it was followed
//! written. Merged links, links taken off and links whose repository is gone are not read from
//! their host; with deploys to search (`FixProductionVerifier` on the test ClickHouse), a merged
//! link is followed to the deploy that shipped it, which goes on its case's timeline.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use ou_ai::code_fix::fix_production::verifier::FixProductionVerifier;
use ou_cache::LocalCacheBackend;
use ou_code_host::linked_pull_requests::{
    LinkedPullRequestReadProblem, LinkedPullRequestState, LinkedPullRequestStates, LinkedRepository,
};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{PgService, PgServiceConfig, RealtimeEvent, RealtimeEventEmitter, SqlxPgExecutor};
use ou_domain_platform::security_case_pull_request_follower::{
    FollowRun, SecurityCasePullRequestFollower, ShippedLinkDeploys,
    FOLLOW_LINKED_PULL_REQUESTS_JOB, SECURITY_CASE_PULL_REQUEST_FOLLOW_BATCH,
};
use ou_jobs::PgJobQueue;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

type Answer = Result<LinkedPullRequestState, LinkedPullRequestReadProblem>;

/// The repositories' hosts: what each pull request is now, by number (open unless said), and
/// what was asked, in order.
#[derive(Debug, Default)]
struct FakeHosts {
    answers: Mutex<HashMap<i64, Answer>>,
    asked: Mutex<Vec<(Uuid, i64)>>,
}

impl FakeHosts {
    fn answer(&self, number: i64, answer: Answer) {
        self.answers.lock().insert(number, answer);
    }

    fn asked(&self) -> Vec<(Uuid, i64)> {
        self.asked.lock().clone()
    }
}

#[async_trait]
impl LinkedPullRequestStates for FakeHosts {
    async fn read_state(&self, repository: &LinkedRepository, number: i64) -> Answer {
        self.asked.lock().push((repository.id, number));
        self.answers
            .lock()
            .get(&number)
            .cloned()
            .unwrap_or(Ok(LinkedPullRequestState {
                state: PullRequestState::Open,
                merge_commit_sha: None,
                merged_at: None,
            }))
    }
}

/// The pages open on the links: what they were told.
#[derive(Debug, Default)]
struct Pages {
    told: Mutex<Vec<RealtimeEvent>>,
}

#[async_trait]
impl RealtimeEventEmitter for Pages {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        self.told.lock().push(event);
    }
}

/// When the links were written, long before any run: a write that changes nothing leaves it.
fn written_at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5)
        .single()
        .unwrap_or_default()
}

/// Now, to the microsecond PostgreSQL keeps.
fn now() -> DateTime<Utc> {
    DateTime::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap_or_default()
}

/// A project with two open cases, its GitHub repository acme/search, its GitLab repository
/// acme/platform/search, and a repository it took off.
struct Project {
    pool: PgPool,
    hosts: Arc<FakeHosts>,
    pages: Arc<Pages>,
    id: Uuid,
    case_a: Uuid,
    case_b: Uuid,
    github: Uuid,
    gitlab: Uuid,
    removed: Uuid,
}

/// A link as its row holds it: state, merged at, merge commit, followed at, updated at.
type LinkRow = (
    Option<String>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<DateTime<Utc>>,
    DateTime<Utc>,
);

impl Project {
    async fn new(pool: PgPool) -> TestResult<Self> {
        let [id, case_a, case_b, github, gitlab, removed] = [(); 6].map(|()| Uuid::new_v4());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt", "gitHubAppInstallationId")
               VALUES ('{id}', 'Follows', 'follows-{s}', 1, 'System', NOW(), NOW(), '77');
               INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{id}', 'New', 'new-{s}', '#ef4444', 1, true, 1, 'System', NOW(), NOW());
               INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isMediumPriority", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{id}', 'Medium', 'medium-{s}', '#eab308', 3, true, 1, 'System', NOW(), NOW());
               INSERT INTO "SecurityCase" ("_id", "projectId", "title", "source", "securityCaseStatusId", "securityCasePriorityId", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT case_id, '{id}', title, 'Manual', status."_id", priority."_id", 1, 'System', NOW(), NOW()
               FROM (VALUES ('{case_a}'::uuid, 'SQL injection on search'), ('{case_b}'::uuid, 'Credential stuffing on login')) AS cases (case_id, title),
                    "SecurityCaseStatus" status, "SecurityCasePriority" priority
               WHERE status."projectId" = '{id}' AND priority."projectId" = '{id}';
               INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "gitHubAppInstallationId")
               VALUES ('{github}', 1, '{id}', 'search', 'search-{s}', 'GitHub', 'acme', 'search', '77');
               INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "repositoryUrl")
               VALUES ('{gitlab}', 1, '{id}', 'platform search', 'platform-search-{s}', 'GitLab', 'acme/platform', 'search', 'https://gitlab.com/acme/platform/search.git');
               INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "gitHubAppInstallationId", "deletedAt")
               VALUES ('{removed}', 1, '{id}', 'old search', 'old-search-{s}', 'GitHub', 'acme', 'old-search', '77', NOW());"#,
            s = id.simple()
        )))
        .execute(&pool)
        .await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        Ok(Self {
            pool,
            hosts: Arc::new(FakeHosts::default()),
            pages: Arc::new(Pages::default()),
            id,
            case_a,
            case_b,
            github,
            gitlab,
            removed,
        })
    }

    fn follower(&self) -> SecurityCasePullRequestFollower {
        SecurityCasePullRequestFollower::new(
            self.pool.clone(),
            Arc::clone(&self.hosts) as Arc<dyn LinkedPullRequestStates>,
        )
        .with_realtime(Arc::clone(&self.pages) as Arc<dyn RealtimeEventEmitter>)
    }

    /// A link to `case` of pull request `number` of `repository`, in `state`, as the link's
    /// hook kept it, followed last at `followed_at`.
    async fn link(
        &self,
        case: Uuid,
        repository: Uuid,
        number: i32,
        state: &str,
        followed_at: DateTime<Utc>,
    ) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "SecurityCasePullRequest"
                   ("version", "projectId", "securityCaseId", "pullRequestUrl", "codeRepositoryId",
                    "pullRequestNumber", "repoOrganizationName", "repoName", "pullRequestState",
                    "followedAt", "createdAt", "updatedAt")
               VALUES (1, $1, $2, 'https://github.com/acme/search/pull/' || $4, $3, $4, 'acme',
                       'search', $5, $6, $7, $7)
               RETURNING "_id""#,
        )
        .bind(self.id)
        .bind(case)
        .bind(repository)
        .bind(number)
        .bind(state)
        .bind(followed_at)
        .bind(written_at())
        .fetch_one(&self.pool)
        .await?)
    }

    async fn row(&self, id: Uuid) -> TestResult<LinkRow> {
        Ok(sqlx::query_as(
            r#"SELECT "pullRequestState", "mergedAt", "mergeCommitSha", "followedAt", "updatedAt"
               FROM "SecurityCasePullRequest" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The cases whose steps were asked to be checked, by the jobs queued, in order.
    async fn step_checks(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "payload"->'data'->>'securityCaseId' FROM "ou_jobs"
               WHERE "payload"->>'jobName' = 'SecurityCases:CheckResponseStepsNow'
                 AND "payload"->'data'->>'projectId' = $1 ORDER BY "id""#,
        )
        .bind(self.id.to_string())
        .fetch_all(&self.pool)
        .await?)
    }

    /// Whether the case is due a check of its steps now.
    async fn is_due_a_step_check(&self, case: Uuid) -> TestResult<bool> {
        Ok(sqlx::query_scalar(
            r#"SELECT "nextStepCheckAt" IS NOT NULL FROM "SecurityCase" WHERE "_id" = $1"#,
        )
        .bind(case)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The links the pages were told changed, as each was told.
    fn told(&self) -> Vec<(String, String, String, Option<String>)> {
        self.pages
            .told
            .lock()
            .iter()
            .map(|event| {
                (
                    event.table_name.clone(),
                    event.event_type.clone(),
                    event.record_id.clone(),
                    event.tenant_id.clone(),
                )
            })
            .collect()
    }
}

#[tokio::test]
async fn an_open_link_is_followed_to_its_merge_or_close_and_its_case_hears_of_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool).await?;
    let now = now();
    let ago = |minutes: i64| now - ChronoDuration::minutes(minutes);
    let merged_at = Utc
        .with_ymd_and_hms(2026, 12, 17, 9, 30, 0)
        .single()
        .ok_or("a time")?;

    let merged_now = project
        .link(project.case_a, project.github, 482, "open", ago(120))
        .await?;
    let closed_now = project
        .link(project.case_b, project.gitlab, 7, "open", ago(90))
        .await?;
    let still_open = project
        .link(project.case_a, project.github, 9, "open", ago(60))
        .await?;
    let unreadable = project
        .link(project.case_a, project.github, 10, "open", ago(45))
        .await?;
    let repository_gone = project
        .link(project.case_a, project.removed, 11, "open", ago(30))
        .await?;
    let merged_before = project
        .link(project.case_a, project.github, 12, "merged", ago(200))
        .await?;
    let taken_off = project
        .link(project.case_a, project.github, 13, "open", ago(300))
        .await?;
    sqlx::query(r#"UPDATE "SecurityCasePullRequest" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(taken_off)
        .execute(&project.pool)
        .await?;

    project.hosts.answer(
        482,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Merged,
            merge_commit_sha: Some("4f2a9c1e".to_string()),
            merged_at: Some(merged_at),
        }),
    );
    project.hosts.answer(
        7,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Closed,
            merge_commit_sha: None,
            merged_at: None,
        }),
    );
    project.hosts.answer(
        10,
        Err(LinkedPullRequestReadProblem::ReadFailed(
            "the host did not answer".to_string(),
        )),
    );

    let run = project.follower().follow_all(now, || false).await?;
    assert_eq!(
        run,
        FollowRun {
            followed: 5,
            merged: 1,
            closed: 1,
            shipped: 0,
        }
    );

    // The open links with a repository are read, the longest-waiting first; a host that did
    // not answer does not stop the others.
    assert_eq!(
        project.hosts.asked(),
        vec![
            (project.github, 482),
            (project.gitlab, 7),
            (project.github, 9),
            (project.github, 10),
        ]
    );

    // What changed is written, with when it was followed and `updatedAt`.
    assert_eq!(
        project.row(merged_now).await?,
        (
            Some("merged".to_string()),
            Some(merged_at),
            Some("4f2a9c1e".to_string()),
            Some(now),
            now
        )
    );
    assert_eq!(
        project.row(closed_now).await?,
        (Some("closed".to_string()), None, None, Some(now), now)
    );
    // A link still open, one whose host did not answer and one whose repository is gone only
    // have when they were followed written.
    for unchanged in [still_open, unreadable, repository_gone] {
        assert_eq!(
            project.row(unchanged).await?,
            (
                Some("open".to_string()),
                None,
                None,
                Some(now),
                written_at()
            ),
            "{unchanged}"
        );
    }
    // A merged link waits for a deploy, which is not matched here; a link taken off is gone.
    assert_eq!(
        project.row(merged_before).await?,
        (
            Some("merged".to_string()),
            None,
            None,
            Some(ago(200)),
            written_at()
        )
    );
    assert_eq!(project.row(taken_off).await?.3, Some(ago(300)));

    // The pages open on the two changed links hear of them, and their cases' steps are checked.
    let told = |id: Uuid| {
        (
            "SecurityCasePullRequest".to_string(),
            "update".to_string(),
            id.to_string(),
            Some(project.id.to_string()),
        )
    };
    assert_eq!(project.told(), vec![told(merged_now), told(closed_now)]);
    assert_eq!(
        project.step_checks().await?,
        vec![project.case_a.to_string(), project.case_b.to_string()]
    );
    assert!(project.is_due_a_step_check(project.case_a).await?);
    assert!(project.is_due_a_step_check(project.case_b).await?);

    // Followed again, nothing has changed: no page is told, no step is checked again.
    let again = now + ChronoDuration::minutes(15);
    let run = project.follower().follow_all(again, || false).await?;
    assert_eq!(
        run,
        FollowRun {
            followed: 3,
            merged: 0,
            closed: 0,
            shipped: 0,
        }
    );
    assert_eq!(project.told().len(), 2);
    assert_eq!(project.step_checks().await?.len(), 2);
    assert_eq!(project.row(still_open).await?.3, Some(again));
    Ok(())
}

#[tokio::test]
async fn a_run_follows_the_hundred_links_waiting_longest() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool).await?;
    let now = now();
    let mut links = Vec::new();
    for number in 1..=101 {
        // The first linked waited longest.
        let followed_at = now - ChronoDuration::minutes(500 - i64::from(number));
        links.push(
            project
                .link(project.case_a, project.github, number, "open", followed_at)
                .await?,
        );
    }

    let run = project.follower().follow_all(now, || false).await?;
    assert_eq!(
        run.followed,
        u64::try_from(SECURITY_CASE_PULL_REQUEST_FOLLOW_BATCH)?
    );
    let asked: Vec<i64> = project
        .hosts
        .asked()
        .into_iter()
        .map(|(_, number)| number)
        .collect();
    assert_eq!(asked, (1..=100).collect::<Vec<i64>>());
    // The one that waited least is followed next time.
    let last = links.last().copied().ok_or("101 links")?;
    assert_eq!(
        project.row(last).await?.3,
        Some(now - ChronoDuration::minutes(399))
    );
    Ok(())
}

#[tokio::test]
async fn the_job_runs_with_the_follower_and_leaves_the_rest_when_its_time_is_up() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool.clone()).await?;
    let first = project
        .link(
            project.case_a,
            project.github,
            1,
            "open",
            now() - ChronoDuration::hours(2),
        )
        .await?;
    let second = project
        .link(
            project.case_a,
            project.github,
            2,
            "open",
            now() - ChronoDuration::hours(1),
        )
        .await?;
    project.hosts.answer(
        1,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Merged,
            merge_commit_sha: None,
            merged_at: None,
        }),
    );

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    );
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, &deps);
    ou_domain_platform::register_executors(&mut registry, &deps);
    let spec = find_job_spec(FOLLOW_LINKED_PULL_REQUESTS_JOB, false).ok_or("in the catalog")?;
    // Without the follower a server composes, the job is neither scheduled nor taken.
    assert!(!registry.runs(spec));
    registry.register_job(
        FOLLOW_LINKED_PULL_REQUESTS_JOB,
        Arc::new(project.follower()),
    );
    assert!(registry.runs(spec));

    // A run whose time is up follows nothing more.
    let ended = JobDeadline::none();
    ended.end(DeadlineReason::Timeout("ten minutes".to_string()));
    let ctx = WorkerJobContext::new(
        FOLLOW_LINKED_PULL_REQUESTS_JOB,
        spec.queue,
        json!({}),
        ended,
    );
    let result = registry.resolve(spec).execute(spec, &ctx).await?;
    assert_eq!(result.records_processed, 0);
    assert!(project.hosts.asked().is_empty());

    let ctx = WorkerJobContext::new(
        FOLLOW_LINKED_PULL_REQUESTS_JOB,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    let result = registry.resolve(spec).execute(spec, &ctx).await?;
    assert_eq!(result.records_processed, 2);
    assert_eq!(
        result.summary,
        "Followed 2 pull request(s) linked to security cases: 1 merged, 0 closed without merging, 0 shipped"
    );
    assert_eq!(project.row(first).await?.0.as_deref(), Some("merged"));
    // Merged with no time said, it merged when it was read.
    assert!(project.row(first).await?.1.is_some());
    assert_eq!(project.row(second).await?.0.as_deref(), Some("open"));
    Ok(())
}

/// The commit a fix merged as.
const FIX_SHA: &str = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";

/// The commit another fix merged as, deployed later.
const LATER_SHA: &str = "ffeeddccbbaa99887766554433221100ffeeddcc";

/// A deploy of `project` recorded at `at`, of `commit` - of the repository at `repository` when
/// it names one - in `version` when it says one, as a CI pipeline records it.
async fn record_deploy(
    clickhouse: &ClickHouseClient,
    project: Uuid,
    at: DateTime<Utc>,
    (commit, version, repository): (&str, Option<&str>, Option<&str>),
) -> TestResult {
    let mut attributes = serde_json::Map::new();
    attributes.insert("git.commit.sha".to_string(), json!(commit));
    if let Some(version) = version {
        attributes.insert("service.version".to_string(), json!(version));
    }
    if let Some(repository) = repository {
        attributes.insert("vcs.repository.url.full".to_string(), json!(repository));
    }
    let row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project.to_string(),
        "primaryEntityId": null,
        "primaryEntityType": null,
        "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "eventType": "deployment",
        "title": "Deploy",
        "attributes": attributes,
        "retentionDate": (at + ChronoDuration::days(365)).format("%Y-%m-%d %H:%M:%S").to_string(),
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1Local", format!("{row}\n").as_bytes())
        .await?;
    Ok(())
}

/// What a link's row says of its deploy: when, its version, its commit.
type DeployRow = (Option<DateTime<Utc>>, Option<String>, Option<String>);

impl Project {
    /// A link to `case` of pull request `number`, merged as `commit` at `merged_at`, followed
    /// last at `followed_at`.
    async fn merged_link(
        &self,
        (case, number): (Uuid, i32),
        commit: &str,
        merged_at: DateTime<Utc>,
        followed_at: DateTime<Utc>,
    ) -> TestResult<Uuid> {
        let id = self
            .link(case, self.github, number, "merged", followed_at)
            .await?;
        sqlx::query(
            r#"UPDATE "SecurityCasePullRequest" SET "mergeCommitSha" = $2, "mergedAt" = $3
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(commit)
        .bind(merged_at)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn deploy_of(&self, id: Uuid) -> TestResult<DeployRow> {
        Ok(sqlx::query_as(
            r#"SELECT "deployedAt", "deployedVersion", "deployedCommitSha"
               FROM "SecurityCasePullRequest" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The response lines on `case`'s timeline: what each says, when, in which color.
    async fn timeline(&self, case: Uuid) -> TestResult<Vec<(String, DateTime<Utc>, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "postedAt", "displayColor" FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'ResponseAction'
               ORDER BY "postedAt", "_id""#,
        )
        .bind(case)
        .fetch_all(&self.pool)
        .await?)
    }
}

#[tokio::test]
async fn a_merged_link_is_followed_to_the_deploy_that_shipped_it_and_its_case_is_told() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let project = Project::new(pool.clone()).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let deploys =
        FixProductionVerifier::new(pool.clone(), Arc::clone(&service), clickhouse.clone());
    let follower = project
        .follower()
        .with_deploys(Arc::new(deploys) as Arc<dyn ShippedLinkDeploys>)
        .with_service(Arc::clone(&service));
    // To the millisecond: a timeline line is posted at its deploy's time as a date keeps it.
    let now = DateTime::from_timestamp_millis(now().timestamp_millis()).ok_or("now")?;
    let ago = |minutes: i64| now - ChronoDuration::minutes(minutes);
    let merged_at = ago(180);

    // An open link its host now says merged, and the deploys recorded around it: of its commit
    // before it merged, of another repository, of another project, then the one that shipped it.
    let shipping = project
        .link(project.case_a, project.github, 7, "open", ago(120))
        .await?;
    project.hosts.answer(
        7,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Merged,
            merge_commit_sha: Some(FIX_SHA.to_string()),
            merged_at: Some(merged_at),
        }),
    );
    let shipped_at = merged_at + ChronoDuration::minutes(60);
    for (project_id, at, deploy) in [
        (
            project.id,
            merged_at - ChronoDuration::minutes(30),
            (FIX_SHA, Some("2.4.0"), None),
        ),
        (
            project.id,
            merged_at + ChronoDuration::minutes(10),
            (
                FIX_SHA,
                Some("7.0.0"),
                Some("https://github.com/acme/billing"),
            ),
        ),
        (
            Uuid::new_v4(),
            merged_at + ChronoDuration::minutes(20),
            (FIX_SHA, Some("9.9.9"), None),
        ),
        (
            project.id,
            shipped_at,
            (
                FIX_SHA,
                Some("2.4.1"),
                Some("https://github.com/acme/search.git"),
            ),
        ),
    ] {
        record_deploy(&clickhouse, project_id, at, deploy).await?;
    }
    // A link merged a day ago whose commit no deploy holds yet, and one merged longer ago than
    // OneUptime waits for a deploy, which is no longer looked for.
    let waiting = project
        .merged_link((project.case_b, 8), LATER_SHA, ago(24 * 60), ago(90))
        .await?;
    let given_up = project
        .merged_link((project.case_b, 9), FIX_SHA, ago(15 * 24 * 60), ago(100))
        .await?;

    let run = follower.follow_all(now, || false).await?;
    assert_eq!(
        run,
        FollowRun {
            followed: 2,
            merged: 1,
            closed: 0,
            shipped: 1,
        }
    );
    // The link merged now is followed to the deploy that shipped it, and its case is told when
    // it shipped, in what, as the deploy names itself.
    assert_eq!(
        project.deploy_of(shipping).await?,
        (
            Some(shipped_at),
            Some("2.4.1".to_string()),
            Some(FIX_SHA.to_string())
        )
    );
    assert_eq!(project.row(shipping).await?.0.as_deref(), Some("merged"));
    assert_eq!(
        project.timeline(project.case_a).await?,
        vec![(
            "🚀 The pull request [acme/search#7](https://github.com/acme/search/pull/7) shipped in version 2.4.1."
                .to_string(),
            shipped_at,
            "#22c55e".to_string(),
        )]
    );
    // The one waiting for its deploy is only followed; the one given up is not.
    assert_eq!(project.deploy_of(waiting).await?, (None, None, None));
    let waiting_row = project.row(waiting).await?;
    assert_eq!((waiting_row.3, waiting_row.4), (Some(now), written_at()));
    assert_eq!(project.row(given_up).await?.3, Some(ago(100)));
    assert_eq!(project.deploy_of(given_up).await?, (None, None, None));
    // The pages open on the shipped link hear of it, and its case's steps are checked.
    assert_eq!(
        project.told(),
        vec![(
            "SecurityCasePullRequest".to_string(),
            "update".to_string(),
            shipping.to_string(),
            Some(project.id.to_string()),
        )]
    );
    assert_eq!(
        project.step_checks().await?,
        vec![project.case_a.to_string()]
    );

    // Its deploy recorded later - named by no version - the waiting link ships in that commit;
    // the shipped one is not looked for again.
    record_deploy(&clickhouse, project.id, ago(5), (LATER_SHA, None, None)).await?;
    let again = now + ChronoDuration::minutes(15);
    let run = follower.follow_all(again, || false).await?;
    assert_eq!(
        run,
        FollowRun {
            followed: 1,
            merged: 0,
            closed: 0,
            shipped: 1,
        }
    );
    assert_eq!(
        project.deploy_of(waiting).await?,
        (Some(ago(5)), None, Some(LATER_SHA.to_string()))
    );
    assert_eq!(
        project.timeline(project.case_b).await?,
        vec![(
            "🚀 The pull request [acme/search#8](https://github.com/acme/search/pull/8) shipped in commit ffeeddc."
                .to_string(),
            ago(5),
            "#22c55e".to_string(),
        )]
    );
    assert_eq!(project.timeline(project.case_a).await?.len(), 1);
    Ok(())
}
