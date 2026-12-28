//! The poll of GitLab's, Forgejo's and Gitea's repositories over live PostgreSQL and a GitLab of
//! the test's own (Node's `ProductionReviewPoller.test.ts`): a merge request of the repository's
//! own branch whose author can write is asked about once per head; a draft, a fork's, a bot's,
//! OneUptime's own and one whose author cannot write are not; where the poll got to is kept.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::production_review::host::ProductionReviewHosts;
use ou_ai::production_review::poller::ProductionReviewPoller;
use ou_ai::production_review::queue::ProductionReviewQueue;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct GitLab {
    answers: Vec<(CodeHostHttpMethod, String, u16, String)>,
    asked: Mutex<Vec<String>>,
}

impl GitLab {
    fn new(answers: Vec<(CodeHostHttpMethod, &str, u16, Value)>) -> Arc<Self> {
        Arc::new(Self {
            answers: answers
                .into_iter()
                .map(|(method, key, status, body)| {
                    (method, key.to_string(), status, body.to_string())
                })
                .collect(),
            asked: Mutex::new(Vec::new()),
        })
    }

    fn asked(&self, key: &str) -> usize {
        self.asked
            .lock()
            .map(|asked| asked.iter().filter(|url| url.contains(key)).count())
            .unwrap_or_default()
    }
}

#[async_trait]
impl CodeHostTransport for GitLab {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push(request.url.clone());
        }
        let (status, body) = self
            .answers
            .iter()
            .find(|(method, key, _, _)| {
                *method == request.method && request.url.contains(key.as_str())
            })
            .map_or((404, "{}".to_string()), |(_, _, status, body)| {
                (*status, body.clone())
            });
        Ok(CodeHostHttpResponse::new(status, body, BTreeMap::new()))
    }
}

fn merge_request(
    iid: u64,
    author_id: u64,
    author: &str,
    branch: &str,
    head: char,
    fields: Value,
) -> Value {
    let mut merge_request = json!({
        "iid": iid, "title": format!("Change {iid}"), "state": "opened",
        "web_url": format!("https://gitlab.example.com/acme/shop/-/merge_requests/{iid}"),
        "author": { "username": author, "id": author_id }, "sha": head.to_string().repeat(40),
        "source_branch": branch, "target_branch": "main",
        "source_project_id": 3, "target_project_id": 3,
        "updated_at": "2026-12-18T10:00:00.000Z"
    });
    if let (Some(merge_request), Some(fields)) = (merge_request.as_object_mut(), fields.as_object())
    {
        merge_request.extend(fields.clone());
    }
    merge_request
}

/// A project with a connection to GitLab.
struct Connected {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    project_id: Uuid,
    connection_id: Uuid,
}

impl Connected {
    async fn new() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Poll Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("poll-{project_id}"))
        .execute(&pool)
        .await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let connection_id = Uuid::new_v4();
        let connection: Map<String, Value> = json!({
            "_id": connection_id.to_string(),
            "projectId": project_id.to_string(),
            "provider": "GitLab",
            "hostUrl": "https://gitlab.example.com",
            "accountLogin": "oneuptime-bot",
            "credentials": json!({ "token": "connection-token-0001", "username": "oneuptime-bot" }).to_string(),
            "isReachableFromServer": true,
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        service
            .create(
                ou_db_pg::metadata::find_table("CodeRepositoryConnection").ok_or("no table")?,
                connection,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        Ok(Some(Self {
            _db: db,
            pool,
            service,
            project_id,
            connection_id,
        }))
    }

    fn poller(
        &self,
        gitlab: &Arc<GitLab>,
        cache: Arc<LocalCacheBackend>,
    ) -> ProductionReviewPoller {
        let hosts = ProductionReviewHosts::new(Arc::clone(&self.service))
            .with_code_hosts(CodeHosts::new(Arc::clone(&self.service), gitlab.clone()));
        let queue = ProductionReviewQueue::new(self.pool.clone(), Semaphore::in_process());
        ProductionReviewPoller::new(self.pool.clone(), hosts, queue, cache)
    }
}

/// 201 repositories that GitLab has no longer, and one with a merge request to review: a
/// minute has time for 200, so the one is read by the second at the latest.
#[tokio::test]
async fn a_repository_that_cannot_be_read_keeps_none_waiting() -> TestResult {
    let Some(connected) = Connected::new().await? else {
        return Ok(());
    };
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("version", "projectId", "name", "slug",
             "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
             "codeRepositoryConnectionId", "isProductionReviewEnabled", "createdAt")
           SELECT 1, $1, name, name, 'GitLab', 'acme', name, 'main', $2, true,
                  now() - n * interval '1 minute'
           FROM generate_series(0, 201) n,
                LATERAL (SELECT CASE n WHEN 0 THEN 'shop' ELSE 'gone-' || n END) of (name)"#,
    )
    .bind(connected.project_id)
    .bind(connected.connection_id)
    .execute(&connected.pool)
    .await?;
    let gitlab = GitLab::new(vec![
        (
            CodeHostHttpMethod::Get,
            "shop/merge_requests?",
            200,
            json!([merge_request(1, 7, "ada", "fix", 'a', json!({}))]),
        ),
        (
            CodeHostHttpMethod::Get,
            "/members/all/7",
            200,
            json!({ "access_level": 30, "state": "active" }),
        ),
    ]);
    let poller = connected.poller(&gitlab, Arc::new(LocalCacheBackend::new(1_000)));

    let (first, second) = (poller.poll_all().await?, poller.poll_all().await?);
    assert_eq!((first.repositories, second.repositories), (200, 200));
    assert_eq!(first.asked + second.asked, 1);
    for gone in 1..=201 {
        assert!(
            gitlab.asked(&format!("gone-{gone}/merge_requests")) > 0,
            "{gone}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_merge_request_whose_author_can_write_is_asked_about_once_per_head() -> TestResult {
    let Some(connected) = Connected::new().await? else {
        return Ok(());
    };
    let (pool, project_id) = (&connected.pool, connected.project_id);
    let repository_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
             "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
             "codeRepositoryConnectionId", "isProductionReviewEnabled")
           VALUES ($1, 1, $2, 'shop', $3, 'GitLab', 'acme', 'shop', 'main', $4, true),
                  ($5, 1, $2, 'quiet', $6, 'GitLab', 'acme', 'quiet', 'main', $4, false)"#,
    )
    .bind(repository_id)
    .bind(project_id)
    .bind(format!("shop-{repository_id}"))
    .bind(connected.connection_id)
    .bind(Uuid::new_v4())
    .bind(format!("quiet-{repository_id}"))
    .execute(pool)
    .await?;

    let gitlab = GitLab::new(vec![
        (
            CodeHostHttpMethod::Get,
            "/merge_requests?",
            200,
            json!([
                merge_request(1, 7, "ada", "fix-checkout", 'a', json!({})),
                merge_request(2, 7, "ada", "wip", 'b', json!({ "draft": true })),
                merge_request(
                    3,
                    8,
                    "eve",
                    "theirs",
                    'c',
                    json!({ "source_project_id": 99 })
                ),
                merge_request(4, 9, "renovate-bot", "deps", 'd', json!({})),
                merge_request(5, 10, "oneuptime-bot", "oneuptime-fix-1", 'e', json!({})),
                merge_request(6, 11, "guest", "guest-change", 'f', json!({}))
            ]),
        ),
        (
            CodeHostHttpMethod::Get,
            "/members/all/7",
            200,
            json!({ "access_level": 30, "state": "active" }),
        ),
        (
            CodeHostHttpMethod::Get,
            "/members/all/11",
            200,
            json!({ "access_level": 10, "state": "active" }),
        ),
    ]);
    let cache = Arc::new(LocalCacheBackend::new(256));
    let poller = connected.poller(&gitlab, cache.clone());

    let polled = poller.poll_all().await?;
    assert_eq!((polled.repositories, polled.asked), (1, 1));
    let asked: Vec<(Value, String)> = sqlx::query(
        r#"SELECT "taskContext", "status" FROM "AIRun" WHERE "projectId" = $1 AND "codeFixTaskType" = 'GitHubPullRequestProductionReview'"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| Ok((row.try_get("taskContext")?, row.try_get("status")?)))
    .collect::<Result<_, sqlx::Error>>()?;
    assert_eq!(asked.len(), 1);
    let (context, status) = &asked[0];
    assert_eq!(status, "Queued");
    assert_eq!(
        context["codeHostPullRequest"]["pullRequestNumber"],
        json!(1)
    );
    assert_eq!(context["codeHostPullRequest"]["provider"], json!("GitLab"));
    assert_eq!(
        context["productionReview"]["trigger"],
        json!("PullRequestChanged")
    );
    assert_eq!(context["productionReview"]["isAuthorTrusted"], json!(true));
    assert_eq!(
        context["productionReview"]["requestedByLogin"],
        json!("ada")
    );
    // Where the poll got to is kept.
    let cursor = cache
        .get(&format!("production-review-poll-{repository_id}"))
        .await?;
    assert!(cursor.is_some());

    // Polled again: the head is the same, so nothing more is asked; the author's write access
    // was kept, so GitLab is not asked again.
    let members = gitlab.asked("/members/all/7");
    let again = poller.poll_all().await?;
    assert_eq!(again.asked, 0);
    assert_eq!(gitlab.asked("/members/all/7"), members);
    let start = poller.read_start(repository_id, Utc::now()).await;
    assert!(start < Utc::now() - chrono::Duration::minutes(4));
    Ok(())
}
