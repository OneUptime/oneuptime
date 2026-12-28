//! Where a production review reads its pull request and keeps its comment, over live
//! PostgreSQL and code hosts of the test's own (Node's `ProductionReviewHost.test.ts`): a
//! GitHub repository through the installation its project is bound to, a GitLab and a Forgejo
//! one through their connections - what each host is asked, and what the review is handed.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::production_review::host::{
    AuthorWriteAccess, GitHubReviewedRepository, LineSuggestion, LineSuggestionFormat,
    PolledReviewHost, ProductionReviewHost, ProductionReviewHosts, ReviewedRepository,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_code_host::github::app::check_runs::{
    CheckRunConclusion, CheckRunContent, CHECKS_PERMISSION_MISSING_NAMESPACE,
};
use ou_code_host::github::app::GitHubApp;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_code_host::hosts::types::CodeHostLineComment;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA_C: &str = "cccccccccccccccccccccccccccccccccccccccc";

/// The code hosts of the test's own: each answer goes to the first request whose method and
/// address hold its key; anything else is a 404. What was asked is kept, with its body.
#[derive(Debug, Default)]
struct Hosts {
    answers: Vec<(CodeHostHttpMethod, String, u16, String)>,
    asked: Mutex<Vec<(CodeHostHttpMethod, String, Option<Value>)>>,
}

impl Hosts {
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

    fn asked(&self) -> Vec<(CodeHostHttpMethod, String, Option<Value>)> {
        self.asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default()
    }

    fn asked_for(&self, method: CodeHostHttpMethod, key: &str) -> Vec<Option<Value>> {
        self.asked()
            .into_iter()
            .filter(|(asked, url, _)| *asked == method && url.contains(key))
            .map(|(_, _, body)| body)
            .collect()
    }
}

#[async_trait]
impl CodeHostTransport for Hosts {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push((
                request.method,
                request.url.clone(),
                request
                    .body
                    .as_deref()
                    .and_then(|body| serde_json::from_str(body).ok()),
            ));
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

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    service: Arc<PgService>,
    project_id: Uuid,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
           VALUES ($1, 1, 'Review Hosts Co', $2, '4242')"#,
    )
    .bind(project_id)
    .bind(format!("review-hosts-{project_id}"))
    .execute(&pool)
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));
    Ok(Some(Harness {
        _db: db,
        service,
        project_id,
    }))
}

impl Harness {
    /// A repository on `provider` at `host_url`, reached through a connection of its own.
    async fn connected(
        &self,
        provider: &str,
        host_url: &str,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let connection_id = Uuid::new_v4();
        let row: Map<String, Value> = json!({
            "_id": connection_id.to_string(),
            "projectId": self.project_id.to_string(),
            "provider": provider,
            "hostUrl": host_url,
            "accountLogin": "oneuptime-bot",
            "credentials": json!({ "token": "connection-token-0001", "username": "oneuptime-bot" }).to_string(),
            "isReachableFromServer": true,
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let table = ou_db_pg::metadata::find_table("CodeRepositoryConnection")
            .ok_or("no connection table")?;
        self.service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        let id = Uuid::new_v4();
        self.repository(id, provider, None, Some(connection_id))
            .await?;
        Ok(id)
    }

    async fn repository(
        &self,
        id: Uuid,
        provider: &str,
        installation_id: Option<&str>,
        connection_id: Option<Uuid>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let row: Map<String, Value> = json!({
            "_id": id.to_string(),
            "projectId": self.project_id.to_string(),
            "name": format!("shop {}", &id.to_string()[..8]),
            "slug": format!("shop-{id}"),
            "repositoryHostedAt": provider,
            "organizationName": "acme",
            "repositoryName": "shop",
            "mainBranchName": "main",
            "gitHubAppInstallationId": installation_id,
            "codeRepositoryConnectionId": connection_id.map(|id| id.to_string()),
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let table =
            ou_db_pg::metadata::find_table("CodeRepository").ok_or("no repository table")?;
        self.service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        Ok(())
    }

    fn hosts(&self, transport: Arc<Hosts>) -> ProductionReviewHosts {
        ProductionReviewHosts::new(Arc::clone(&self.service))
            .with_github_app(
                Arc::new(GitHubApp::new("10001", "no key: GitHub is not asked here")),
                Some("oneuptime".to_string()),
            )
            .with_code_hosts(CodeHosts::new(Arc::clone(&self.service), transport))
    }
}

fn github_task() -> GitHubReviewedRepository {
    GitHubReviewedRepository {
        installation_id: "4242".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "shop".to_string(),
    }
}

fn suggestion(key: &str, path: &str, line: u64) -> LineSuggestion {
    LineSuggestion {
        key: key.to_string(),
        comment: CodeHostLineComment {
            path: path.to_string(),
            old_path: None,
            line,
            body: format!("```suggestion:-0+0\nmask({key})\n```"),
        },
    }
}

#[tokio::test]
async fn a_review_is_opened_only_on_the_host_and_the_installation_it_was_asked_on() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let hosts = h.hosts(Hosts::new(Vec::new()));
    let bound = Uuid::new_v4();
    h.repository(bound, "GitHub", Some("4242"), None).await?;
    let repository = ReviewedRepository {
        id: bound,
        provider: CodeRepositoryType::GitHub,
        github_app_installation_id: Some("4242".to_string()),
    };
    let host = hosts
        .open(
            h.project_id,
            &repository,
            CodeRepositoryType::GitHub,
            Some(&github_task()),
        )
        .await?;
    assert_eq!(
        host.as_ref().map(|host| host.provider()),
        Some(CodeRepositoryType::GitHub)
    );
    assert_eq!(
        match host {
            Some(host) => host.review_command().await,
            None => None,
        },
        Some("@oneuptime production review".to_string())
    );
    // Asked on another installation than the repository's, on another host than it is on
    // now, or with no GitHub pull request named: none.
    let elsewhere = GitHubReviewedRepository {
        installation_id: "1111".to_string(),
        ..github_task()
    };
    for (provider, task) in [
        (CodeRepositoryType::GitHub, Some(&elsewhere)),
        (CodeRepositoryType::GitLab, Some(&github_task())),
        (CodeRepositoryType::GitHub, None),
    ] {
        assert!(hosts
            .open(h.project_id, &repository, provider, task)
            .await?
            .is_none());
    }
    // A row naming an installation the project is not bound to is never trusted.
    let other = ReviewedRepository {
        github_app_installation_id: Some("1111".to_string()),
        ..repository.clone()
    };
    assert!(hosts
        .open(
            h.project_id,
            &other,
            CodeRepositoryType::GitHub,
            Some(&elsewhere)
        )
        .await?
        .is_none());
    // A GitLab repository with no connection is reached by no host.
    let unconnected = Uuid::new_v4();
    h.repository(unconnected, "GitLab", None, None).await?;
    assert!(hosts.open_polled(unconnected).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn an_installation_that_refused_checks_a_while_ago_is_not_asked_again() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let cache = Arc::new(LocalCacheBackend::new(64));
    cache
        .set(
            &format!("{CHECKS_PERMISSION_MISSING_NAMESPACE}-4242"),
            "1".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    // GitHub is at no address here: a check asked of it would fail.
    let hosts = ProductionReviewHosts::new(Arc::clone(&h.service))
        .with_github_app(
            Arc::new(GitHubApp::new("10001", "no key").with_api_base("http://127.0.0.1:9")),
            None,
        )
        .with_cache(cache);
    let Some(host) = hosts.github(github_task()) else {
        return Err("no GitHub host".into());
    };
    assert!(host.writes_check_runs() && host.writes_suggestions());
    assert_eq!(host.review_command().await, None);
    let content = CheckRunContent {
        name: "OneUptime production review".to_string(),
        head_sha: SHA_A.to_string(),
        conclusion: CheckRunConclusion::Success,
        title: "Nothing found".to_string(),
        summary: "Nothing in production runs through it.".to_string(),
        details_url: "https://oneuptime.example.com/r".to_string(),
        external_id: "run-1".to_string(),
    };
    assert_eq!(host.write_check_run(None, None, &content).await, Ok(None));
    // Without that memory, GitHub is asked - and here it cannot be reached.
    let unremembered = ProductionReviewHosts::new(Arc::clone(&h.service)).with_github_app(
        Arc::new(GitHubApp::new("10001", "no key").with_api_base("http://127.0.0.1:9")),
        None,
    );
    let Some(host) = unremembered.github(github_task()) else {
        return Err("no GitHub host".into());
    };
    assert!(host.write_check_run(None, None, &content).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_gitlab_merge_request_is_read_commented_and_given_its_suggestions_on_their_lines(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let gitlab = Hosts::new(vec![
        (
            CodeHostHttpMethod::Get,
            "/merge_requests/12/diffs",
            200,
            json!([{ "old_path": "src/a.ts", "new_path": "src/a.ts", "diff": "@@ -1 +1 @@\n-a\n+b\n" }]),
        ),
        (
            CodeHostHttpMethod::Get,
            "/merge_requests/12",
            200,
            json!({
                "iid": 12, "title": "Mask the email", "state": "opened",
                "web_url": "https://gitlab.example.com/acme/shop/-/merge_requests/12",
                "author": { "username": "ada", "id": 7 }, "sha": SHA_C,
                "source_branch": "oneuptime-fix", "target_branch": "main",
                "source_project_id": 3, "target_project_id": 3, "changes_count": "2",
                "updated_at": "2026-12-18T10:00:00.000Z",
                "diff_refs": { "base_sha": SHA_A, "start_sha": SHA_B, "head_sha": SHA_C }
            }),
        ),
        (
            CodeHostHttpMethod::Put,
            "/notes/404",
            404,
            json!({ "message": "404 Not found" }),
        ),
        (
            CodeHostHttpMethod::Post,
            "/merge_requests/12/notes",
            201,
            json!({ "id": 900 }),
        ),
        (
            CodeHostHttpMethod::Post,
            "/statuses/",
            201,
            json!({ "id": 1 }),
        ),
        (
            CodeHostHttpMethod::Post,
            "/merge_requests/12/discussions",
            201,
            json!({ "id": "d1", "notes": [{ "type": "DiffNote", "position": { "new_line": 4 } }] }),
        ),
        (
            CodeHostHttpMethod::Get,
            "/members/all/7",
            200,
            json!({ "access_level": 30, "state": "active" }),
        ),
        (
            CodeHostHttpMethod::Get,
            "/projects/acme%2Fshop?",
            200,
            json!({ "visibility": "internal" }),
        ),
        (
            CodeHostHttpMethod::Get,
            "/projects/acme%2Fshop",
            200,
            json!({ "visibility": "internal" }),
        ),
    ]);
    let repository = h.connected("GitLab", "https://gitlab.example.com").await?;
    let hosts = h.hosts(Arc::clone(&gitlab));
    let Some(host) = hosts.open_polled(repository).await? else {
        return Err("no GitLab host".into());
    };
    assert_eq!(host.provider(), CodeRepositoryType::GitLab);
    assert_eq!(host.pull_request_term(), "merge request");
    let merge_request = host.get_pull_request(12).await?;
    assert!(merge_request.is_open && !merge_request.is_from_fork);
    assert_eq!(merge_request.changed_files_count, 2);
    assert!(merge_request.diff_refs.is_some());
    // One file read, two changed: there are more.
    let files = host.list_files(&merge_request, 300).await?;
    assert_eq!(files.files.len(), 1);
    assert!(files.has_more);
    assert_eq!(host.is_repository_public().await, Some(false));

    // A note someone deleted is written anew.
    let comment = host
        .write_comment(12, &merge_request.html_url, Some(404), "The review")
        .await?;
    assert_eq!(comment.comment_id, 900);
    assert_eq!(
        gitlab
            .asked_for(CodeHostHttpMethod::Put, "/notes/404")
            .len(),
        1
    );
    assert_eq!(
        gitlab.asked_for(CodeHostHttpMethod::Post, "/merge_requests/12/notes"),
        vec![Some(json!({ "body": "The review" }))]
    );

    assert!(host.writes_commit_statuses() && !host.writes_check_runs());
    host.write_commit_status(
        SHA_C,
        true,
        "OneUptime production review",
        "Sensitive data fails the check.",
        "https://oneuptime.example.com/r",
    )
    .await?;
    assert_eq!(
        gitlab.asked_for(CodeHostHttpMethod::Post, "/statuses/")[0]
            .as_ref()
            .map(|status| status["state"].clone()),
        Some(json!("failed"))
    );

    assert_eq!(
        host.line_suggestion_format().await,
        LineSuggestionFormat::GitLabSuggestion
    );
    let posted = host
        .write_suggestions(
            &merge_request,
            "Suggested changes",
            &[
                suggestion("k1", "src/a.ts", 4),
                suggestion("k2", "src/b.ts", 9),
            ],
        )
        .await?;
    assert_eq!(posted, ["k1", "k2"]);
    let discussions = gitlab.asked_for(CodeHostHttpMethod::Post, "/discussions");
    assert_eq!(discussions.len(), 2);
    assert_eq!(
        discussions[0]
            .as_ref()
            .map(|discussion| discussion["position"]["head_sha"].clone()),
        Some(json!(SHA_C))
    );

    // Who may write: Developer and up.
    assert_eq!(
        host.author_write_access(&merge_request).await?,
        AuthorWriteAccess::CanWrite
    );
    // OneUptime's own merge request: its account, on a branch AI pushes.
    let mut own = merge_request.clone();
    own.author_login = "OneUptime-Bot".to_string();
    assert!(host.is_own_pull_request(&own));
    own.head_ref_name = "feature".to_string();
    assert!(!host.is_own_pull_request(&own));
    assert!(host.commit_reader().is_some());
    Ok(())
}

#[tokio::test]
async fn a_gitlab_that_refuses_a_suggestion_keeps_the_rest_and_one_that_refuses_the_token_stops(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let gitlab = Hosts::new(vec![
        (
            CodeHostHttpMethod::Get,
            "/merge_requests/12",
            200,
            json!({
                "iid": 12, "state": "opened", "sha": SHA_C,
                "diff_refs": { "base_sha": SHA_A, "start_sha": SHA_B, "head_sha": SHA_C }
            }),
        ),
        (
            CodeHostHttpMethod::Post,
            "/merge_requests/12/discussions",
            400,
            json!({ "message": "line_code can't be blank" }),
        ),
    ]);
    let repository = h.connected("GitLab", "https://gitlab.example.com").await?;
    let hosts = h.hosts(Arc::clone(&gitlab));
    let Some(host) = hosts.open_polled(repository).await? else {
        return Err("no GitLab host".into());
    };
    let merge_request = host.get_pull_request(12).await?;
    let posted = host
        .write_suggestions(
            &merge_request,
            "Suggested changes",
            &[
                suggestion("k1", "src/a.ts", 4),
                suggestion("k2", "src/b.ts", 9),
            ],
        )
        .await?;
    // Each refused on its own line: both tried, none posted.
    assert!(posted.is_empty());
    assert_eq!(
        gitlab
            .asked_for(CodeHostHttpMethod::Post, "/discussions")
            .len(),
        2
    );

    let forbidden = Hosts::new(vec![(
        CodeHostHttpMethod::Post,
        "/merge_requests/12/discussions",
        403,
        json!({ "message": "403 Forbidden" }),
    )]);
    let repository = h.connected("GitLab", "https://gitlab.example.com").await?;
    let hosts = h.hosts(Arc::clone(&forbidden));
    let Some(host) = hosts.open_polled(repository).await? else {
        return Err("no GitLab host".into());
    };
    let posted = host
        .write_suggestions(
            &merge_request,
            "Suggested changes",
            &[
                suggestion("k1", "src/a.ts", 4),
                suggestion("k2", "src/b.ts", 9),
            ],
        )
        .await?;
    // The token may not comment there: none tried after the first.
    assert!(posted.is_empty());
    assert_eq!(
        forbidden
            .asked_for(CodeHostHttpMethod::Post, "/discussions")
            .len(),
        1
    );

    // A merge request whose diff GitLab did not say gets none on its lines.
    let mut no_diff = merge_request.clone();
    no_diff.diff_refs = None;
    assert!(host
        .write_suggestions(
            &no_diff,
            "Suggested changes",
            &[suggestion("k1", "src/a.ts", 4)]
        )
        .await?
        .is_empty());
    assert_eq!(
        forbidden
            .asked_for(CodeHostHttpMethod::Post, "/discussions")
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_forgejo_pull_request_gets_one_review_of_its_suggestions_and_the_poll_its_changes(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let forgejo = Hosts::new(vec![
        (
            CodeHostHttpMethod::Get,
            "/version",
            200,
            json!({ "version": "11.0.3+gitea-1.22.0" }),
        ),
        (
            CodeHostHttpMethod::Post,
            "/pulls/5/reviews",
            200,
            json!({ "id": 77 }),
        ),
        (
            CodeHostHttpMethod::Get,
            "/collaborators/ada/permission",
            403,
            json!({ "message": "forbidden" }),
        ),
        (
            CodeHostHttpMethod::Get,
            "/pulls?",
            200,
            json!([
                { "number": 6, "state": "open", "updated_at": "2026-12-18T10:05:00Z" },
                { "number": 5, "state": "open", "updated_at": "2026-12-18T09:00:00Z" }
            ]),
        ),
        (
            CodeHostHttpMethod::Post,
            "/issues/5/comments",
            201,
            json!({ "id": 41, "html_url": "https://code.example.com/acme/shop/pulls/5#issuecomment-41" }),
        ),
    ]);
    let repository = h.connected("Forgejo", "https://code.example.com").await?;
    let hosts = h.hosts(Arc::clone(&forgejo));
    let Some(host) = hosts.open_polled(repository).await? else {
        return Err("no Forgejo host".into());
    };
    assert_eq!(host.provider(), CodeRepositoryType::Forgejo);
    // Forgejo before 18 draws a suggestion as code: the change is a diff.
    assert_eq!(
        host.line_suggestion_format().await,
        LineSuggestionFormat::Diff
    );
    let pull_request = ou_code_host::hosts::types::CodeHostPullRequestDetails {
        number: 5,
        head_sha: SHA_C.to_string(),
        author_login: "ada".to_string(),
        ..Default::default()
    };
    let posted = host
        .write_suggestions(
            &pull_request,
            "Suggested changes",
            &[
                suggestion("k1", "src/a.ts", 4),
                suggestion("k2", "src/b.ts", 9),
            ],
        )
        .await?;
    assert_eq!(posted, ["k1", "k2"]);
    let reviews = forgejo.asked_for(CodeHostHttpMethod::Post, "/pulls/5/reviews");
    assert_eq!(reviews.len(), 1);
    assert_eq!(
        reviews[0].as_ref().map(|review| (
            review["commit_id"].clone(),
            review["comments"].as_array().map(Vec::len)
        )),
        Some((json!(SHA_C), Some(2)))
    );
    // A Forgejo that will not say another user's permission: not said.
    assert_eq!(
        host.author_write_access(&pull_request).await?,
        AuthorWriteAccess::NotSaid
    );
    // The changed pull requests, back to the last poll.
    let after = Utc
        .with_ymd_and_hms(2026, 12, 18, 10, 0, 0)
        .single()
        .unwrap_or_default();
    let updated = host.list_updated_pull_requests(after).await?;
    assert_eq!(
        updated
            .pull_requests
            .iter()
            .map(|pull_request| pull_request.number)
            .collect::<Vec<_>>(),
        [6]
    );
    assert_eq!(updated.continue_from, None);
    let comment = host
        .write_comment(
            5,
            "https://code.example.com/acme/shop/pulls/5",
            None,
            "The review",
        )
        .await?;
    assert_eq!(comment.comment_id, 41);
    Ok(())
}
