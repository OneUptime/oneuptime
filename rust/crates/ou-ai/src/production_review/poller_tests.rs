use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_code_host::hosts::types::{
    CodeHostChangedFiles, CodeHostComment, CodeHostPullRequestDetails,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::{
    PolledRepository, ProductionReviewPollOutcome, ProductionReviewPoller,
    POLLED_REPOSITORIES_PER_TICK,
};
use crate::production_review::host::{
    AuthorWriteAccess, PolledReviewHost, ProductionReviewHost, ProductionReviewHosts,
    ReviewHostError, ReviewHostErrorKind, UpdatedPullRequests,
};
use crate::production_review::queue::ProductionReviewQueue;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct FakePolledHost {
    own: bool,
    access: Result<AuthorWriteAccess, String>,
}

#[async_trait]
impl ProductionReviewHost for FakePolledHost {
    fn provider(&self) -> CodeRepositoryType {
        CodeRepositoryType::GitLab
    }
    async fn get_pull_request(
        &self,
        _n: u64,
    ) -> Result<CodeHostPullRequestDetails, ReviewHostError> {
        Err(ReviewHostError {
            kind: ReviewHostErrorKind::Other,
            message: "unused".to_string(),
        })
    }
    async fn list_files(
        &self,
        _pr: &CodeHostPullRequestDetails,
        _max: usize,
    ) -> Result<CodeHostChangedFiles, ReviewHostError> {
        Err(ReviewHostError {
            kind: ReviewHostErrorKind::Other,
            message: "unused".to_string(),
        })
    }
    async fn is_repository_public(&self) -> Option<bool> {
        Some(false)
    }
    async fn write_comment(
        &self,
        _n: u64,
        _u: &str,
        _id: Option<i64>,
        _b: &str,
    ) -> Result<CodeHostComment, ReviewHostError> {
        Err(ReviewHostError {
            kind: ReviewHostErrorKind::Other,
            message: "unused".to_string(),
        })
    }
}

#[async_trait]
impl PolledReviewHost for FakePolledHost {
    async fn list_updated_pull_requests(
        &self,
        _since: DateTime<Utc>,
    ) -> Result<UpdatedPullRequests, ReviewHostError> {
        Ok(UpdatedPullRequests {
            pull_requests: Vec::new(),
            continue_from: None,
        })
    }
    async fn author_write_access(
        &self,
        _pr: &CodeHostPullRequestDetails,
    ) -> Result<AuthorWriteAccess, ReviewHostError> {
        self.access.clone().map_err(|message| ReviewHostError {
            kind: ReviewHostErrorKind::Other,
            message,
        })
    }
    fn is_own_pull_request(&self, _pr: &CodeHostPullRequestDetails) -> bool {
        self.own
    }
}

fn sample_pr(number: i64, author: &str, sha: &str) -> CodeHostPullRequestDetails {
    CodeHostPullRequestDetails {
        number,
        title: "Change".to_string(),
        is_open: true,
        is_merged: false,
        is_draft: false,
        html_url: "https://gitlab.example/acme/app/-/merge_requests/1".to_string(),
        author_login: author.to_string(),
        author_id: String::new(),
        head_sha: sha.to_string(),
        head_ref_name: "feat".to_string(),
        base_ref_name: "main".to_string(),
        is_from_fork: false,
        changed_files_count: 1,
        changed_line_count: 10,
        updated_at: Utc::now().to_rfc3339(),
        labels: Vec::new(),
        body: None,
        diff_refs: None,
    }
}

#[tokio::test]
async fn poller_covers_all_consider_outcomes_author_cache_cursors_and_poll_all() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Poll', $2)"#,
    )
    .bind(project_id)
    .bind(format!("poll-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
             ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
              "organizationName", "repositoryName", "isProductionReviewEnabled")
           VALUES ($1, 1, $2, 'app', $3, 'GitLab', 'acme', 'app', true)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("pollapp-{suffix}"))
    .execute(&pool)
    .await?;

    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(64));
    let hosts = ProductionReviewHosts::new(db.clone());
    let queue = ProductionReviewQueue::new(pool.clone(), Semaphore::in_process());
    let poller =
        ProductionReviewPoller::new(pool.clone(), hosts.clone(), queue.clone(), cache.clone());
    assert!(format!("{poller:?}").contains("ProductionReviewPoller"));

    let repo = PolledRepository {
        id: repo_id,
        project_id,
        provider: CodeRepositoryType::GitLab,
        is_production_review_enabled: true,
    };

    // Every single consider() outcome
    let host_ok = FakePolledHost {
        own: false,
        access: Ok(AuthorWriteAccess::CanWrite),
    };
    let mut closed = sample_pr(1, "alice", "sha1");
    closed.is_open = false;
    assert_eq!(
        poller.consider(&repo, &host_ok, &closed).await?,
        ProductionReviewPollOutcome::NotOpen
    );

    let mut draft = sample_pr(2, "alice", "sha2");
    draft.is_draft = true;
    assert_eq!(
        poller.consider(&repo, &host_ok, &draft).await?,
        ProductionReviewPollOutcome::Draft
    );

    let host_own = FakePolledHost {
        own: true,
        access: Ok(AuthorWriteAccess::CanWrite),
    };
    assert_eq!(
        poller
            .consider(&repo, &host_own, &sample_pr(3, "alice", "sha3"))
            .await?,
        ProductionReviewPollOutcome::OwnPullRequest
    );

    assert_eq!(
        poller
            .consider(&repo, &host_ok, &sample_pr(4, "renovate[bot]", "sha4"))
            .await?,
        ProductionReviewPollOutcome::Bot
    );

    let mut fork = sample_pr(5, "alice", "sha5");
    fork.is_from_fork = true;
    assert_eq!(
        poller.consider(&repo, &host_ok, &fork).await?,
        ProductionReviewPollOutcome::Fork
    );

    let host_no_write = FakePolledHost {
        own: false,
        access: Ok(AuthorWriteAccess::CannotWrite),
    };
    assert_eq!(
        poller
            .consider(&repo, &host_no_write, &sample_pr(6, "bob", "sha6"))
            .await?,
        ProductionReviewPollOutcome::AuthorCannotWrite
    );

    // Author with empty login & host error both yield CannotWrite
    assert_eq!(
        poller
            .author_write_access(repo_id, &host_ok, &sample_pr(7, "", "sha7"))
            .await,
        AuthorWriteAccess::CannotWrite
    );
    let host_err = FakePolledHost {
        own: false,
        access: Err("500".to_string()),
    };
    assert_eq!(
        poller
            .author_write_access(repo_id, &host_err, &sample_pr(8, "carol", "sha8"))
            .await,
        AuthorWriteAccess::CannotWrite
    );

    // First valid PR -> Asked; second time same sha -> AlreadyAsked (and cache hit on author_write_access!)
    let good = sample_pr(9, "alice", "sha9");
    assert_eq!(
        poller.consider(&repo, &host_ok, &good).await?,
        ProductionReviewPollOutcome::Asked
    );
    assert_eq!(
        poller.consider(&repo, &host_ok, &good).await?,
        ProductionReviewPollOutcome::AlreadyAsked
    );

    // read_start & write_cursor
    let now = Utc::now();
    let start1 = poller.read_start(repo_id, now).await;
    assert!(start1 < now);
    poller
        .write_cursor(repo_id, now - Duration::minutes(1))
        .await;
    let start2 = poller.read_start(repo_id, now).await;
    assert!(start2 < now);

    // poll_repository disabled -> 0; unconnected -> 0
    let disabled = PolledRepository {
        is_production_review_enabled: false,
        ..repo.clone()
    };
    assert_eq!(
        poller.poll_repository(&disabled, now).await.unwrap_or(99),
        0
    );
    assert_eq!(poller.poll_repository(&repo, now).await.unwrap_or(99), 0);

    // poll_all with Code product switched off vs on
    let poller_off =
        poller
            .clone()
            .with_server_products(ServerProducts::new(db, "status-pages", false));
    assert_eq!(poller_off.poll_all().await?.repositories, 0);
    let report = poller.poll_all().await?;
    assert_eq!(report.repositories, 1);

    // least_recently_polled_first with > POLLED_REPOSITORIES_PER_TICK repos sorts never-polled and oldest cursors first
    let mut many = Vec::new();
    let recent_repo = Uuid::new_v4();
    let older_repo = Uuid::new_v4();
    poller
        .write_cursor(recent_repo, now - Duration::minutes(1))
        .await;
    poller
        .write_cursor(older_repo, now - Duration::minutes(30))
        .await;
    many.push(PolledRepository {
        id: recent_repo,
        ..repo.clone()
    });
    many.push(PolledRepository {
        id: older_repo,
        ..repo.clone()
    });
    for _ in 0..POLLED_REPOSITORIES_PER_TICK {
        many.push(PolledRepository {
            id: Uuid::new_v4(),
            ..repo.clone()
        });
    }
    let ordered = poller.least_recently_polled_first(many).await;
    assert_eq!(ordered.len(), POLLED_REPOSITORIES_PER_TICK + 2);
    assert_eq!(ordered.last().map(|r| r.id), Some(recent_repo));
    assert_eq!(ordered[ordered.len() - 2].id, older_repo);

    Ok(())
}
