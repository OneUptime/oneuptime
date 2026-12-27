//! `AIAgent:SyncPullRequestStates` (Node's `SyncPullRequestStates` and `FixPullRequestRead`)
//! against a GitHub, a GitLab and a Forgejo on this machine, over OneUptime's tables on live
//! PostgreSQL. The pull requests are recorded as the code fix's opener records them
//! (`record_opened_pull_request`); each test checks what the sweep asked the hosts and what
//! it wrote to the rows, never a date it stamped.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use base64::Engine as _;
use ou_ai::code_fix::ci_repair::CiRepairs;
use ou_ai::code_fix::github_deliveries::GitHubDeliveries;
use ou_ai::code_fix::lessons::capture::{CaptureOutcome, LessonCapture};
use ou_ai::code_fix::lessons::model::{LessonCategory, LessonSource};
use ou_ai::code_fix::lessons::store::LessonStore;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_fix::pull_request_sync::{PullRequestSync, SyncReport};
use ou_ai::store::{AiPipelineStore, AiRunRecord, PgAiPipelinesStore, PullRequestRecord};
use ou_ai::GitHubApp;
use ou_cache::LocalCacheBackend;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport, UnguardedTransportForTests,
};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::code_webhooks_github::started_by_a_rule;
use super::held_level::{free, hold};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The installation the test project is bound to.
const INSTALLATION: &str = "1001";

/// An installation that has not accepted the App's Checks permission.
const INSTALLATION_WITHOUT_CHECKS: &str = "3003";

/// The App is no longer installed there.
const UNINSTALLED: &str = "gone";

/// The token the GitLab and Forgejo here take, built when the test runs.
fn host_token() -> String {
    ["glpat", "sync", "token", "2468"].join("-")
}

/// A merge commit, as GitHub, GitLab and Forgejo answer it.
const MERGE_COMMIT: &str = "4f2a9c1e8b7d6a5f4e3d2c1b0a9f8e7d6c5b4a39";

/// One request a host was sent.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    query: String,
    authorization: String,
    body: Value,
}

fn answer(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(body),
    )
        .into_response()
}

fn header(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

/// The `page` a request asks for, 1 when it names none.
fn page_of(query: &str) -> usize {
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix("page="))
        .and_then(|page| page.parse().ok())
        .unwrap_or(1)
}

/// A GitHub that answers installation tokens, pull requests and check runs as GitHub's REST
/// API does, and keeps every request.
#[derive(Clone, Default)]
struct FakeGitHub {
    seen: Arc<Mutex<Vec<Seen>>>,
    /// `owner/repo#number` -> what `GET /repos/{owner}/{repo}/pulls/{number}` answers.
    pulls: Arc<Mutex<HashMap<String, Value>>>,
    /// A branch -> the check runs of its newest commit.
    check_runs: Arc<Mutex<HashMap<String, Vec<Value>>>>,
    /// The installations that have not accepted the App's Checks permission.
    without_checks: Arc<Mutex<HashSet<String>>>,
    /// Any other path -> what GitHub answers for it.
    routes: Arc<Mutex<HashMap<String, Value>>>,
}

impl FakeGitHub {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().clone()
    }

    fn forget(&self) {
        self.seen.lock().clear();
    }

    fn pull_request(&self, repository: &str, number: i64, body: Value) {
        self.pulls
            .lock()
            .insert(format!("{repository}#{number}"), body);
    }

    fn checks(&self, branch: &str, runs: Vec<Value>) {
        self.check_runs.lock().insert(branch.to_string(), runs);
    }

    /// GitHub answers `body` for `GET path`.
    fn route(&self, path: &str, body: Value) {
        self.routes.lock().insert(path.to_string(), body);
    }

    /// The token requests, by installation.
    fn token_requests(&self) -> Vec<(String, Value)> {
        self.seen()
            .into_iter()
            .filter(|seen| seen.path.starts_with("/app/installations/"))
            .map(|seen| {
                let installation = seen
                    .path
                    .trim_start_matches("/app/installations/")
                    .trim_end_matches("/access_tokens")
                    .to_string();
                (installation, seen.body)
            })
            .collect()
    }

    /// The reads of the repositories, as `METHOD path`.
    fn reads(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter(|seen| seen.path.starts_with("/repos/"))
            .map(|seen| format!("{} {}", seen.method, seen.path))
            .collect()
    }

    fn answer(
        &self,
        method: &Method,
        path: &str,
        query: &str,
        authorization: &str,
        body: &Value,
    ) -> Response {
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match (method.as_str(), segments.as_slice()) {
            ("POST", ["app", "installations", installation, "access_tokens"]) => {
                if *installation == UNINSTALLED {
                    return answer(404, json!({ "message": "Not Found" }));
                }
                let asks_checks = body["permissions"].get("checks").is_some();
                if asks_checks && self.without_checks.lock().contains(*installation) {
                    return answer(
                        422,
                        json!({ "message": "The permissions requested are not granted to this installation." }),
                    );
                }
                let kind = if asks_checks { "checks" } else { "states" };
                answer(
                    201,
                    json!({ "token": format!("ghs-{installation}-{kind}") }),
                )
            }
            ("GET", ["repos", owner, name, "pulls", number]) => {
                match self.pulls.lock().get(&format!("{owner}/{name}#{number}")) {
                    Some(pull_request) => answer(200, pull_request.clone()),
                    None => answer(404, json!({ "message": "Not Found" })),
                }
            }
            ("GET", ["repos", _, _, "commits", branch, "check-runs"]) => {
                if !authorization.ends_with("-checks") {
                    return answer(
                        403,
                        json!({ "message": "Resource not accessible by integration" }),
                    );
                }
                let branch = branch.replace("%2F", "/");
                let runs = self
                    .check_runs
                    .lock()
                    .get(&branch)
                    .cloned()
                    .unwrap_or_default();
                let page: Vec<Value> = runs
                    .chunks(100)
                    .nth(page_of(query) - 1)
                    .map(<[Value]>::to_vec)
                    .unwrap_or_default();
                answer(
                    200,
                    json!({ "total_count": runs.len(), "check_runs": page }),
                )
            }
            ("GET", _) if self.routes.lock().contains_key(path) => answer(
                200,
                self.routes.lock().get(path).cloned().unwrap_or(Value::Null),
            ),
            _ => answer(404, json!({ "message": "Not Found" })),
        }
    }

    /// Serves this GitHub, and answers the App that asks it.
    async fn serve(&self) -> Result<GitHubApp, Box<dyn std::error::Error>> {
        async fn github(
            State(mock): State<FakeGitHub>,
            method: Method,
            uri: Uri,
            headers: HeaderMap,
            body: Bytes,
        ) -> Response {
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let authorization = header(&headers, "authorization");
            let query = uri.query().unwrap_or_default().to_string();
            mock.seen.lock().push(Seen {
                method: method.to_string(),
                path: uri.path().to_string(),
                query: query.clone(),
                authorization: authorization.clone(),
                body: body.clone(),
            });
            mock.answer(&method, uri.path(), &query, &authorization, &body)
        }

        let router = Router::new().fallback(github).with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
            .map_err(|_| "could not make an RSA key")?;
        let der: aws_lc_rs::encoding::Pkcs8V1Der<'static> =
            aws_lc_rs::encoding::AsDer::as_der(&key).map_err(|_| "could not encode the key")?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::engine::general_purpose::STANDARD.encode(der.as_ref())
        );
        Ok(GitHubApp::new("10001", pem).with_api_base(format!("http://{address}")))
    }
}

/// A GitLab and a Forgejo on one port, answering a merge request and a pull request with
/// their CI, and keeping every request.
#[derive(Clone, Default)]
struct FakeCodeHost {
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl FakeCodeHost {
    fn seen(&self) -> Vec<String> {
        self.seen
            .lock()
            .iter()
            .map(|seen| format!("{} {}", seen.method, seen.path))
            .collect()
    }

    async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
        async fn host(
            State(host): State<FakeCodeHost>,
            method: Method,
            uri: Uri,
            headers: HeaderMap,
        ) -> Response {
            host.seen.lock().push(Seen {
                method: method.to_string(),
                path: uri.path().to_string(),
                query: uri.query().unwrap_or_default().to_string(),
                authorization: header(&headers, "authorization"),
                body: Value::Null,
            });
            let is_taken = header(&headers, "private-token") == host_token()
                || header(&headers, "authorization") == format!("token {}", host_token());
            if !is_taken {
                return answer(401, json!({ "message": "401 Unauthorized" }));
            }
            match (method.as_str(), uri.path()) {
                ("GET", "/api/v4/projects/101/merge_requests/7") => answer(
                    200,
                    json!({
                        "iid": 7,
                        "state": "merged",
                        "merge_commit_sha": MERGE_COMMIT,
                        "merged_at": "2026-12-15T09:30:00.000Z",
                        "head_pipeline": { "status": "success" },
                    }),
                ),
                ("GET", "/api/v4/projects/101/merge_requests/9") => answer(
                    200,
                    json!({
                        "iid": 9,
                        "state": "merged",
                        "merge_commit_sha": MERGE_COMMIT,
                        "merged_at": "2026-12-15T09:30:00.000Z",
                    }),
                ),
                // Newest first, as GitLab lists them.
                ("GET", "/api/v4/projects/101/merge_requests/9/commits") => answer(
                    200,
                    json!([
                        { "id": "bbbb2222bbbb2222bbbb2222bbbb2222bbbb2222", "message": "test: add checkout unit tests", "author_name": "Alice", "author_email": "alice@acme.example" },
                        { "id": "aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111", "message": "fix: guard null cart total", "author_name": "OneUptime AI Agent", "author_email": "ai-agent@oneuptime.com" },
                    ]),
                ),
                ("GET", "/api/v4/projects/101/repository/compare") => answer(
                    200,
                    json!({
                        "diffs": [{
                            "old_path": "src/checkout/total.test.ts",
                            "new_path": "src/checkout/total.test.ts",
                            "new_file": true,
                            "diff": "@@ -0,0 +1,3 @@\n+import { describe, test } from \"@jest/globals\";\n+import CartFixtures from \"../testing/CartFixtures\";\n",
                        }],
                    }),
                ),
                ("GET", "/api/v4/projects/101/merge_requests/9/notes") => answer(
                    200,
                    json!([
                        { "body": "approved this merge request", "system": true, "author": { "username": "dave" } },
                        {
                            "body": "Never read the cart without its projectId here: every tenant query must be scoped.",
                            "author": { "username": "dave" },
                            "position": { "new_path": "src/checkout/total.ts" },
                        },
                    ]),
                ),
                ("GET", "/api/v4/projects/101/merge_requests/8") => answer(
                    200,
                    json!({
                        "iid": 8,
                        "state": "opened",
                        "head_pipeline": { "id": 55, "status": "failed", "sha": MERGE_COMMIT },
                    }),
                ),
                ("GET", "/api/v4/projects/101/pipelines/55/jobs") => answer(
                    200,
                    json!([
                        { "id": 70, "name": "lint", "stage": "check", "status": "success" },
                        { "id": 71, "name": "unit", "stage": "test", "status": "failed", "failure_reason": "script_failure" },
                    ]),
                ),
                ("GET", "/api/v4/projects/101/jobs/71/trace") => (
                    StatusCode::OK,
                    "section_start:1700000000:step_script\r\u{1b}[31mFAIL\u{1b}[0m checkout\nExpected 2, received 3\n",
                )
                    .into_response(),
                ("GET", "/api/v1/repos/acme/api/pulls/12") => answer(
                    200,
                    json!({ "number": 12, "state": "open", "merged": false }),
                ),
                ("GET", path)
                    if path.starts_with("/api/v1/repos/acme/api/commits/")
                        && path.ends_with("/status") =>
                {
                    answer(
                        200,
                        json!({
                            "state": "failure",
                            "statuses": [{ "status": "success" }, { "status": "failure" }],
                        }),
                    )
                }
                _ => answer(404, json!({ "message": "404 Not Found" })),
            }
        }

        let router = Router::new().fallback(host).with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(format!("http://{address}"))
    }
}

/// The branch a run pushes: named after it, ending with the first eight characters of its id.
fn branch_of(run_id: &str) -> String {
    format!(
        "oneuptime/fix-{}",
        run_id.chars().take(8).collect::<String>()
    )
}

/// A pull request's row, as the sweep left it.
#[derive(Debug)]
struct PullRequestRow {
    state: String,
    merge_commit_sha: Option<String>,
    merged_at: Option<chrono::DateTime<chrono::Utc>>,
    ci_status: Option<String>,
    ci_status_at: Option<chrono::DateTime<chrono::Utc>>,
    next_sync_at: Option<chrono::DateTime<chrono::Utc>>,
}

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    store: PgAiPipelinesStore,
    project_id: Uuid,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId") VALUES ($1, 1, 'Acme', $2, $3)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .bind(INSTALLATION)
    .execute(&pool)
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ["pull", "request", "sync"].join("-"),
            ..PgServiceConfig::default()
        },
    ));
    let store = PgAiPipelinesStore::with_service(pool.clone(), Arc::clone(&service));
    Ok(Some(Harness {
        _db: db,
        pool,
        service,
        store,
        project_id,
    }))
}

impl Harness {
    /// The sweep, reading GitHub as `github` and the other hosts through their connections.
    fn sync(&self, github: Option<GitHubApp>) -> PullRequestSync {
        let sync = self.sync_through(Arc::new(UnguardedTransportForTests));
        match github {
            Some(github) => sync.with_github_app(Arc::new(github)),
            None => sync,
        }
    }

    /// The sweep, reaching the other hosts through `transport`.
    fn sync_through(&self, transport: Arc<dyn CodeHostTransport>) -> PullRequestSync {
        self.sync_alone()
            .with_code_hosts(CodeHosts::new(Arc::clone(&self.service), transport))
    }

    /// The sweep, reaching no host yet.
    fn sync_alone(&self) -> PullRequestSync {
        PullRequestSync::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            Arc::new(LocalCacheBackend::new(16)),
        )
    }

    async fn sweep(
        &self,
        sync: &PullRequestSync,
    ) -> Result<SyncReport, Box<dyn std::error::Error>> {
        Ok(sync.run(&JobDeadline::none()).await?)
    }

    /// A GitHub repository of the project, reached through `installation_id`.
    async fn github_repository(
        &self,
        name: &str,
        installation_id: &str,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        self.github_repository_in(self.project_id, name, installation_id)
            .await
    }

    /// Another project, bound to `installation_id`.
    async fn project(&self, installation_id: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId") VALUES ($1, 1, 'Other', $2, $3)"#,
        )
        .bind(project_id)
        .bind(format!("other-{project_id}"))
        .bind(installation_id)
        .execute(&self.pool)
        .await?;
        Ok(project_id)
    }

    /// A GitHub repository of `project_id`, reached through `installation_id`.
    async fn github_repository_in(
        &self,
        project_id: Uuid,
        name: &str,
        installation_id: &str,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "gitHubAppInstallationId", "mainBranchName") VALUES ($1, 1, $2, $3, $4, 'GitHub', 'acme', $3, $5, 'main')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .bind(installation_id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A repository `acme/api` on `provider` at `host_url`, reached with a connection of its
    /// own, as Code connects it.
    async fn connected_repository(
        &self,
        provider: &str,
        host_url: &str,
    ) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
        let connection_id = Uuid::new_v4();
        let row: Map<String, Value> = json!({
            "_id": connection_id.to_string(),
            "projectId": self.project_id.to_string(),
            "provider": provider,
            "hostUrl": host_url,
            "accountLogin": "oneuptime-bot",
            "credentials": json!({"token": host_token(), "username": "oneuptime-bot"}).to_string(),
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
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId") VALUES ($1, 1, $2, 'api', $3, $4, 'acme', 'api', $5, $6, $7)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(format!("api-{id}"))
        .bind(provider)
        .bind(connection_id)
        .bind(format!("{host_url}/acme/api"))
        .bind((provider == "GitLab").then_some("101"))
        .execute(&self.pool)
        .await?;
        Ok((id, connection_id))
    }

    /// A code fix of `task_type` that ended, as the Runner leaves one.
    async fn run(
        &self,
        task_type: &str,
        exception_id: Option<Uuid>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        self.run_in(self.project_id, task_type, exception_id).await
    }

    /// A code fix of `task_type` of `project_id` that ended.
    async fn run_in(
        &self,
        project_id: Uuid,
        task_type: &str,
        exception_id: Option<Uuid>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let run_id = Uuid::new_v4().to_string();
        let mut run = AiRunRecord::new(
            run_id.clone(),
            project_id.to_string(),
            "CodeFix",
            "Completed",
        );
        run.code_fix_task_type = Some(task_type.to_string());
        run.triggered_by_telemetry_exception_id = exception_id.map(|id| id.to_string());
        self.store.create_run(run).await?;
        Ok(run_id)
    }

    /// The pull request `number` the host opened for `run_id` in repository `repository_id`
    /// (`acme/{repository_name}`), recorded as the opener records it.
    async fn opened(
        &self,
        id: Uuid,
        run_id: &str,
        repository_id: Uuid,
        repository_name: &str,
        number: i32,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        self.opened_in(
            self.project_id,
            id,
            run_id,
            repository_id,
            repository_name,
            number,
        )
        .await
    }

    /// As [`Self::opened`], in `project_id`.
    async fn opened_in(
        &self,
        project_id: Uuid,
        id: Uuid,
        run_id: &str,
        repository_id: Uuid,
        repository_name: &str,
        number: i32,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let mut pull_request =
            PullRequestRecord::new_open(id.to_string(), project_id.to_string(), "Fix the checkout");
        pull_request.ai_run_id = Some(run_id.to_string());
        pull_request.code_repository_id = Some(repository_id.to_string());
        pull_request.pull_request_url = Some(format!(
            "https://github.com/acme/{repository_name}/pull/{number}"
        ));
        pull_request.pull_request_number = Some(number);
        pull_request.pull_request_id = Some(9_000_000_000 + i64::from(number));
        pull_request.description = Some("Guards a null cart.".to_string());
        pull_request.head_ref_name = Some(branch_of(run_id));
        pull_request.base_ref_name = Some("main".to_string());
        pull_request.repo_organization_name = Some("acme".to_string());
        pull_request.repo_name = Some(repository_name.to_string());
        let (recorded, created) = self.store.record_opened_pull_request(pull_request).await?;
        assert!(created);
        Ok(Uuid::parse_str(&recorded.id)?)
    }

    async fn row(&self, id: Uuid) -> Result<PullRequestRow, Box<dyn std::error::Error>> {
        let row = sqlx::query(
            r#"SELECT "pullRequestState", "mergeCommitSha", "mergedAt", "ciStatus", "ciStatusAt", "nextSyncAt" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(PullRequestRow {
            state: row.try_get("pullRequestState")?,
            merge_commit_sha: row.try_get("mergeCommitSha")?,
            merged_at: row.try_get("mergedAt")?,
            ci_status: row.try_get("ciStatus")?,
            ci_status_at: row.try_get("ciStatusAt")?,
            next_sync_at: row.try_get("nextSyncAt")?,
        })
    }

    /// The lines the run's activity shows.
    async fn progress_lines(
        &self,
        run_id: &str,
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let rows = sqlx::query(
            r#"SELECT "resultSummary" FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "eventType" = 'ProgressLog' ORDER BY "sequence" ASC"#,
        )
        .bind(Uuid::parse_str(run_id)?)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let summary: Option<Value> = row.try_get("resultSummary")?;
                let summary = summary.unwrap_or(Value::Null);
                assert_eq!(summary["severity"], json!("Information"));
                Ok(summary["message"].as_str().unwrap_or_default().to_string())
            })
            .collect()
    }

    /// Makes the pull requests due again, as the next run half an hour later finds them.
    async fn half_an_hour_later(&self) -> TestResult {
        sqlx::query(
            r#"UPDATE "AIAgentTaskPullRequest" SET "nextSyncAt" = now() - interval '1 minute' WHERE "nextSyncAt" IS NOT NULL"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn completed(conclusion: &str) -> Value {
    json!({ "status": "completed", "conclusion": conclusion })
}

#[tokio::test]
async fn an_open_pull_request_merged_on_github_is_merged_with_its_merge_commit() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let sync = h.sync(Some(github.serve().await?));
    let repository = h.github_repository("web", INSTALLATION).await?;
    let run_id = h.run("FixException", None).await?;
    let id = h
        .opened(Uuid::new_v4(), &run_id, repository, "web", 41)
        .await?;
    github.pull_request(
        "acme/web",
        41,
        json!({
            "number": 41,
            "state": "closed",
            "merged": true,
            "merged_at": "2026-12-16T10:00:00Z",
            "merge_commit_sha": MERGE_COMMIT,
        }),
    );
    github.checks(
        &branch_of(&run_id),
        vec![completed("success"), completed("skipped")],
    );

    // A run whose deadline has passed starts none: GitHub is asked nothing, and the pull
    // request is as it was, still due.
    let passed = JobDeadline::none();
    passed.end(DeadlineReason::Timeout("time is up".to_string()));
    let stopped = sync.run(&passed).await?;
    assert!(stopped.stopped_at_deadline, "{stopped:?}");
    assert_eq!((stopped.due, stopped.read), (1, 0), "{stopped:?}");
    assert!(github.seen().is_empty(), "{:?}", github.seen());
    let row = h.row(id).await?;
    assert_eq!((row.state.as_str(), row.next_sync_at), ("open", None));

    let report = h.sweep(&sync).await?;
    assert_eq!(
        (report.due, report.read, report.failed),
        (1, 1, 0),
        "{report:?}"
    );
    assert!(!report.stopped_at_deadline);
    let row = h.row(id).await?;
    assert_eq!(row.state, "merged");
    assert_eq!(row.merge_commit_sha.as_deref(), Some(MERGE_COMMIT));
    assert_eq!(
        row.merged_at.map(|at| at.to_rfc3339()),
        Some("2026-12-16T10:00:00+00:00".to_string()),
        "the merge time GitHub answered"
    );
    // Its CI on that last read is the conclusion its merged fix is counted with.
    assert_eq!(row.ci_status.as_deref(), Some("Green"));
    assert_eq!(
        h.progress_lines(&run_id).await?,
        ["CI on the fix PR: Green (2/2 checks passed)"]
    );

    // One installation-wide token that reads pull requests, check runs and metadata.
    let tokens = github.token_requests();
    assert_eq!(tokens.len(), 1, "{tokens:?}");
    assert_eq!(tokens[0].0, INSTALLATION);
    assert_eq!(
        tokens[0].1,
        json!({ "permissions": { "pull_requests": "read", "checks": "read", "metadata": "read" } })
    );
    let reads: Vec<Seen> = github
        .seen()
        .into_iter()
        .filter(|seen| seen.path.starts_with("/repos/"))
        .collect();
    assert_eq!(reads.len(), 2, "{reads:?}");
    assert_eq!(reads[0].path, "/repos/acme/web/pulls/41");
    assert_eq!(reads[0].authorization, "Bearer ghs-1001-checks");
    assert_eq!(
        reads[1].path,
        format!(
            "/repos/acme/web/commits/{}/check-runs",
            branch_of(&run_id).replace('/', "%2F")
        )
    );
    assert_eq!(reads[1].query, "per_page=100&page=1");

    // Merged, it is followed no more.
    github.forget();
    let report = h.sweep(&sync).await?;
    assert_eq!(report.due, 0);
    assert!(github.seen().is_empty(), "{:?}", github.seen());
    Ok(())
}

#[tokio::test]
async fn ci_red_green_and_pending_are_written_with_the_line_the_runs_activity_shows() -> TestResult
{
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let sync = h.sync(Some(github.serve().await?));
    let repository = h.github_repository("web", INSTALLATION).await?;
    let open = json!({ "state": "open", "merged": false, "merged_at": null });
    let mut pull_requests = Vec::new();
    for (number, task_type, runs) in [
        (
            1,
            "FixException",
            vec![completed("success"), completed("neutral")],
        ),
        (
            2,
            "FixException",
            vec![completed("success"), completed("failure")],
        ),
        (
            3,
            "FixException",
            vec![
                completed("success"),
                json!({ "status": "in_progress", "conclusion": null }),
            ],
        ),
        // On a regression-test pull request, red is the failing test it exists for.
        (4, "WriteRegressionTest", vec![completed("failure")]),
        // No check runs at all: the repository runs no CI on the branch.
        (5, "FixException", vec![]),
    ] {
        let run_id = h.run(task_type, None).await?;
        let id = h
            .opened(Uuid::new_v4(), &run_id, repository, "web", number)
            .await?;
        github.pull_request("acme/web", i64::from(number), open.clone());
        github.checks(&branch_of(&run_id), runs);
        pull_requests.push((id, run_id));
    }

    let report = h.sweep(&sync).await?;
    assert_eq!(
        (report.due, report.read, report.failed),
        (5, 5, 0),
        "{report:?}"
    );
    let expected = [
        ("Green", "CI on the fix PR: Green (2/2 checks passed)"),
        ("Red", "CI on the fix PR: Red (1/2 checks failed)"),
        ("Pending", "CI on the fix PR: Pending (1/2 checks completed)"),
        (
            "ExpectedFailureObserved",
            "Regression-test PR: expected failure observed (1/1 checks failed \u{2014} a failing check is the desired signal for a should-fail test)",
        ),
        (
            "NoCiConfigured",
            "CI on the fix PR: no check runs found \u{2014} the repository runs no CI on this branch, so the fix is unverified",
        ),
    ];
    for ((id, run_id), (ci_status, line)) in pull_requests.iter().zip(expected) {
        let row = h.row(*id).await?;
        assert_eq!(row.state, "open");
        assert_eq!(row.ci_status.as_deref(), Some(ci_status), "{row:?}");
        assert!(row.ci_status_at.is_some());
        assert_eq!(row.merge_commit_sha, None);
        assert_eq!(h.progress_lines(run_id).await?, [line]);
    }
    // One token for the installation's five pull requests.
    assert_eq!(github.token_requests().len(), 1);

    // Read again right away, none is due: nothing is asked of GitHub.
    github.forget();
    assert_eq!(h.sweep(&sync).await?.due, 0);
    assert!(github.seen().is_empty());

    // Half an hour later, #3's CI finished green: only its CI changed, so only its run is
    // told.
    let (pending_id, pending_run) = &pull_requests[2];
    github.checks(
        &branch_of(pending_run),
        vec![completed("success"), completed("success")],
    );
    h.half_an_hour_later().await?;
    let report = h.sweep(&sync).await?;
    assert_eq!((report.due, report.read), (5, 5), "{report:?}");
    assert_eq!(
        h.row(*pending_id).await?.ci_status.as_deref(),
        Some("Green")
    );
    assert_eq!(
        h.progress_lines(pending_run).await?,
        [
            "CI on the fix PR: Pending (1/2 checks completed)",
            "CI on the fix PR: Green (2/2 checks passed)"
        ]
    );
    for (id, run_id) in pull_requests.iter().filter(|(id, _)| id != pending_id) {
        assert_eq!(h.progress_lines(run_id).await?.len(), 1, "{id}");
    }
    Ok(())
}

#[tokio::test]
async fn where_githubs_webhooks_arrive_a_pull_request_is_read_once_a_day() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let deliveries = GitHubDeliveries::new(Arc::new(LocalCacheBackend::new(100)));
    let sync = h
        .sync(Some(github.serve().await?))
        .with_deliveries(deliveries.clone());
    let repository = h.github_repository("web", INSTALLATION).await?;
    let run_id = h.run("FixException", None).await?;
    let id = h
        .opened(Uuid::new_v4(), &run_id, repository, "web", 41)
        .await?;
    github.pull_request(
        "acme/web",
        41,
        json!({ "state": "open", "merged_at": null }),
    );
    github.checks(&branch_of(&run_id), vec![completed("success")]);

    // None came from the installation: read on every run.
    assert_eq!(h.sweep(&sync).await?.read, 1);
    let next = h.row(id).await?.next_sync_at;
    assert!(next.is_some_and(|at| at < chrono::Utc::now() + chrono::Duration::hours(1)));

    // One did: a day later, as the webhook says when it changes.
    deliveries.mark_pull_request(INSTALLATION).await;
    h.half_an_hour_later().await?;
    assert_eq!(h.sweep(&sync).await?.read, 1);
    let next = h.row(id).await?.next_sync_at;
    assert!(next.is_some_and(|at| at > chrono::Utc::now() + chrono::Duration::hours(23)));
    Ok(())
}

#[tokio::test]
async fn a_pull_request_whose_installation_is_not_its_projects_is_passed_by() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let sync = h.sync(Some(github.serve().await?));
    // A repository row naming an installation the project is not bound to.
    let planted = h.github_repository("web", "2002").await?;
    let run_id = h.run("FixException", None).await?;
    let id = h.opened(Uuid::new_v4(), &run_id, planted, "web", 9).await?;
    github.pull_request(
        "acme/web",
        9,
        json!({ "state": "closed", "merged_at": "2026-12-16T10:00:00Z", "merge_commit_sha": MERGE_COMMIT }),
    );

    let report = h.sweep(&sync).await?;
    assert_eq!(
        (report.due, report.read, report.passed_by),
        (1, 0, 1),
        "{report:?}"
    );
    // Nothing was asked of GitHub with that installation, and the row is as it was: still
    // open, and due.
    assert!(github.seen().is_empty(), "{:?}", github.seen());
    let row = h.row(id).await?;
    assert_eq!(row.state, "open");
    assert_eq!(row.ci_status, None);
    assert_eq!(row.next_sync_at, None);

    // A project bound to no installation at all reads none either.
    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = NULL WHERE "_id" = $1"#)
        .bind(h.project_id)
        .execute(&h.pool)
        .await?;
    sqlx::query(r#"UPDATE "CodeRepository" SET "gitHubAppInstallationId" = $1 WHERE "_id" = $2"#)
        .bind(INSTALLATION)
        .bind(planted)
        .execute(&h.pool)
        .await?;
    let report = h.sweep(&sync).await?;
    assert_eq!(report.passed_by, 1, "{report:?}");
    assert!(github.seen().is_empty(), "{:?}", github.seen());
    assert_eq!(h.row(id).await?.state, "open");
    Ok(())
}

#[tokio::test]
async fn an_installation_without_the_checks_permission_falls_back_and_still_writes_the_state(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = $1 WHERE "_id" = $2"#)
        .bind(INSTALLATION_WITHOUT_CHECKS)
        .bind(h.project_id)
        .execute(&h.pool)
        .await?;
    let github = FakeGitHub::default();
    github
        .without_checks
        .lock()
        .insert(INSTALLATION_WITHOUT_CHECKS.to_string());
    let sync = h.sync(Some(github.serve().await?));
    let repository = h
        .github_repository("web", INSTALLATION_WITHOUT_CHECKS)
        .await?;
    let merged_run = h.run("FixException", None).await?;
    let merged = h
        .opened(Uuid::new_v4(), &merged_run, repository, "web", 5)
        .await?;
    let open_run = h.run("FixException", None).await?;
    let open = h
        .opened(Uuid::new_v4(), &open_run, repository, "web", 6)
        .await?;
    github.pull_request(
        "acme/web",
        5,
        json!({ "state": "closed", "merged_at": "2026-12-16T11:00:00Z", "merge_commit_sha": MERGE_COMMIT }),
    );
    github.pull_request(
        "acme/web",
        6,
        json!({ "state": "closed", "merged_at": null }),
    );
    github.checks(&branch_of(&merged_run), vec![completed("failure")]);

    let report = h.sweep(&sync).await?;
    assert_eq!((report.read, report.failed), (2, 0), "{report:?}");
    // Asked with check runs, refused, then asked without: once for the installation.
    let tokens = github.token_requests();
    assert_eq!(
        tokens,
        [
            (
                INSTALLATION_WITHOUT_CHECKS.to_string(),
                json!({ "permissions": { "pull_requests": "read", "checks": "read", "metadata": "read" } })
            ),
            (
                INSTALLATION_WITHOUT_CHECKS.to_string(),
                json!({ "permissions": { "pull_requests": "read", "metadata": "read" } })
            ),
        ]
    );
    // The states are read; the check runs are not asked for.
    let mut reads = github.reads();
    reads.sort();
    assert_eq!(
        reads,
        ["GET /repos/acme/web/pulls/5", "GET /repos/acme/web/pulls/6"]
    );
    let row = h.row(merged).await?;
    assert_eq!(row.state, "merged");
    assert_eq!(row.merge_commit_sha.as_deref(), Some(MERGE_COMMIT));
    assert_eq!(row.ci_status, None, "its CI is left unread");
    assert!(h.progress_lines(&merged_run).await?.is_empty());
    let row = h.row(open).await?;
    assert_eq!(row.state, "closed");
    assert_eq!(row.merge_commit_sha, None);
    assert_eq!(row.merged_at, None);
    Ok(())
}

#[tokio::test]
async fn one_failing_pull_request_does_not_stop_the_sweep() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let sync = h.sync(Some(github.serve().await?));
    let repository = h.github_repository("web", INSTALLATION).await?;
    // Read first (the ids order the pull requests never read): one GitHub no longer
    // answers, then one whose installation's App was uninstalled.
    let failing_run = h.run("FixException", None).await?;
    let failing = h
        .opened(
            Uuid::parse_str("00000000-0000-4000-8000-000000000001")?,
            &failing_run,
            repository,
            "web",
            404,
        )
        .await?;
    // Another project's installation, bound to it as it was before its App was uninstalled.
    let other_project = h.project(UNINSTALLED).await?;
    let uninstalled_repository = h
        .github_repository_in(other_project, "api", UNINSTALLED)
        .await?;
    let uninstalled_run = h.run_in(other_project, "FixException", None).await?;
    let uninstalled = h
        .opened_in(
            other_project,
            Uuid::parse_str("00000000-0000-4000-8000-000000000002")?,
            &uninstalled_run,
            uninstalled_repository,
            "api",
            3,
        )
        .await?;
    let healthy_run = h.run("FixException", None).await?;
    let healthy = h
        .opened(
            Uuid::parse_str("ffffffff-0000-4000-8000-000000000003")?,
            &healthy_run,
            repository,
            "web",
            42,
        )
        .await?;
    github.pull_request(
        "acme/web",
        42,
        json!({ "state": "open", "merged_at": null }),
    );
    github.checks(&branch_of(&healthy_run), vec![completed("success")]);

    let report = h.sweep(&sync).await?;
    assert_eq!(
        (report.due, report.read, report.passed_by, report.failed),
        (3, 1, 1, 1),
        "{report:?}"
    );
    let row = h.row(healthy).await?;
    assert_eq!(row.ci_status.as_deref(), Some("Green"));
    assert!(row.next_sync_at.is_some());
    // The failing and the uninstalled ones are as they were, and stay due.
    for id in [failing, uninstalled] {
        let row = h.row(id).await?;
        assert_eq!(
            (row.state.as_str(), row.ci_status, row.next_sync_at),
            ("open", None, None)
        );
    }
    assert_eq!(
        github.reads(),
        [
            "GET /repos/acme/web/pulls/404".to_string(),
            "GET /repos/acme/web/pulls/42".to_string(),
            format!(
                "GET /repos/acme/web/commits/{}/check-runs",
                branch_of(&healthy_run).replace('/', "%2F")
            ),
        ]
    );

    // The next run asks for the failing one again, and for the uninstalled installation's
    // token again; the healthy one is not due yet.
    github.forget();
    let report = h.sweep(&sync).await?;
    assert_eq!(
        (report.due, report.failed, report.passed_by),
        (2, 1, 1),
        "{report:?}"
    );
    assert_eq!(github.reads(), ["GET /repos/acme/web/pulls/404"]);
    assert_eq!(
        github
            .token_requests()
            .into_iter()
            .map(|(installation, _)| installation)
            .collect::<Vec<_>>(),
        [INSTALLATION, UNINSTALLED]
    );
    Ok(())
}

/// Git servers that answer every merge request as merged, but for those no answer comes from.
#[derive(Debug, Default)]
struct GitServers {
    /// The servers, or the one merge request of a server, no answer comes from.
    silent: &'static [&'static str],
    /// Each request, as `git.example.com !7`.
    asked: Mutex<Vec<String>>,
    /// The run whose time is up once a request is out.
    ends: Mutex<Option<JobDeadline>>,
}

impl GitServers {
    fn silent(silent: &'static [&'static str]) -> Arc<Self> {
        Arc::new(Self {
            silent,
            ..Self::default()
        })
    }

    /// What was asked since this was last read.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock())
    }
}

#[async_trait]
impl CodeHostTransport for GitServers {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let address = request.url.trim_start_matches("https://");
        let server = address.split('/').next().unwrap_or_default();
        let number = address.rsplit('/').next().unwrap_or_default();
        let asked = format!("{server} !{number}");
        self.asked.lock().push(asked.clone());
        if let Some(run) = self.ends.lock().take() {
            run.end(DeadlineReason::Timeout("time is up".to_string()));
        }
        if self.silent.contains(&server) || self.silent.contains(&asked.as_str()) {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unavailable,
                format!("{server} did not answer in time. Try again in a moment."),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            json!({
                "state": "merged",
                "merge_commit_sha": MERGE_COMMIT,
                "merged_at": "2026-12-15T09:30:00.000Z",
            })
            .to_string(),
            BTreeMap::new(),
        ))
    }
}

impl Harness {
    /// Open merge requests `numbers` in a repository of the GitLab at `server`, never read yet.
    async fn merge_requests(
        &self,
        server: &str,
        numbers: std::ops::RangeInclusive<u8>,
    ) -> Result<Vec<Uuid>, Box<dyn std::error::Error>> {
        let (repository, _) = self
            .connected_repository("GitLab", &format!("https://{server}"))
            .await?;
        let mut opened = Vec::new();
        for number in numbers {
            let run_id = self.run("FixException", None).await?;
            // A run goes through them by their ids.
            let id = Uuid::from_u128(u128::from(number));
            opened.push(
                self.opened(id, &run_id, repository, "api", i32::from(number))
                    .await?,
            );
        }
        Ok(opened)
    }
}

#[tokio::test]
async fn a_git_server_that_is_away_is_asked_once_a_run_and_holds_up_no_other() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let servers = GitServers::silent(&["away.example.com"]);
    let sync = h.sync_through(Arc::clone(&servers) as Arc<dyn CodeHostTransport>);
    h.merge_requests("away.example.com", 1..=12).await?;
    let waiting = h.merge_requests("git.example.com", 40..=40).await?;
    // It is due after them all.
    sqlx::query(
        r#"UPDATE "AIAgentTaskPullRequest" SET "nextSyncAt" = now() - interval '1 minute' WHERE "_id" = $1"#,
    )
    .bind(waiting[0])
    .execute(&h.pool)
    .await?;

    let report = h.sweep(&sync).await?;
    assert_eq!(
        (report.due, report.read, report.failed, report.passed_by),
        (13, 1, 1, 11),
        "{report:?}"
    );
    assert_eq!(h.row(waiting[0]).await?.state, "merged");
    // One read: a request, and two more tries of it.
    assert_eq!(
        servers.asked(),
        [
            "away.example.com !1",
            "away.example.com !1",
            "away.example.com !1",
            "git.example.com !40",
        ]
    );

    // The next run asks it for the next one.
    let report = h.sweep(&sync).await?;
    assert_eq!(
        (report.due, report.failed, report.passed_by),
        (12, 1, 11),
        "{report:?}"
    );
    assert_eq!(servers.asked(), ["away.example.com !2"; 3]);
    Ok(())
}

#[tokio::test]
async fn a_run_its_time_limit_ends_is_carried_on_by_the_next() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let servers = GitServers::silent(&["away.example.com"]);
    let sync = h.sync_through(Arc::clone(&servers) as Arc<dyn CodeHostTransport>);
    h.merge_requests("away.example.com", 1..=1).await?;
    let waiting = h.merge_requests("git.example.com", 40..=40).await?;
    // Each run has time for one: the first one's goes to the server that is away.
    for (state, read) in [("open", 0), ("merged", 1)] {
        let deadline = JobDeadline::none();
        *servers.ends.lock() = Some(deadline.clone());
        let report = sync.run(&deadline).await?;
        assert!(report.stopped_at_deadline, "{report:?}");
        assert_eq!((report.due, report.read), (2, read), "{report:?}");
        assert_eq!(h.row(waiting[0]).await?.state, state);
    }
    Ok(())
}

#[tokio::test]
async fn a_merge_request_its_server_never_answers_for_holds_up_no_other_there() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let servers = GitServers::silent(&["git.example.com !1"]);
    let sync = h.sync_through(Arc::clone(&servers) as Arc<dyn CodeHostTransport>);
    let opened = h.merge_requests("git.example.com", 1..=3).await?;

    let report = h.sweep(&sync).await?;
    assert_eq!(
        (report.read, report.failed, report.passed_by),
        (0, 1, 2),
        "{report:?}"
    );
    let report = h.sweep(&sync).await?;
    assert_eq!(
        (report.read, report.failed, report.passed_by),
        (2, 1, 0),
        "{report:?}"
    );
    for (id, state) in opened.into_iter().zip(["open", "merged", "merged"]) {
        assert_eq!(h.row(id).await?.state, state);
    }
    Ok(())
}

#[tokio::test]
async fn a_gitlab_merge_request_and_a_forgejo_pull_request_are_followed_through_their_connections(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let host = FakeCodeHost::default();
    let base = host.serve().await?;
    // No GitHub App on this server: the other hosts are read all the same.
    let sync = h.sync(None);
    let (gitlab_repository, gitlab_connection) = h.connected_repository("GitLab", &base).await?;
    let merge_request_run = h.run("FixException", None).await?;
    let merge_request = h
        .opened(
            Uuid::new_v4(),
            &merge_request_run,
            gitlab_repository,
            "api",
            7,
        )
        .await?;

    let report = h.sweep(&sync).await?;
    assert_eq!(
        (report.due, report.read, report.failed),
        (1, 1, 0),
        "{report:?}"
    );
    let row = h.row(merge_request).await?;
    assert_eq!(row.state, "merged");
    assert_eq!(row.merge_commit_sha.as_deref(), Some(MERGE_COMMIT));
    assert_eq!(
        row.merged_at.map(|at| at.to_rfc3339()),
        Some("2026-12-15T09:30:00+00:00".to_string())
    );
    assert_eq!(row.ci_status.as_deref(), Some("Green"));
    assert_eq!(
        h.progress_lines(&merge_request_run).await?,
        ["CI on the fix PR: Green (1/1 checks passed)"]
    );
    assert_eq!(host.seen(), ["GET /api/v4/projects/101/merge_requests/7"]);
    // The connection answered: it is not refused.
    let refused_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        r#"SELECT "refusedAt" FROM "CodeRepositoryConnection" WHERE "_id" = $1"#,
    )
    .bind(gitlab_connection)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(refused_at, None);

    let (forgejo_repository, _) = h.connected_repository("Forgejo", &base).await?;
    let pull_request_run = h.run("FixException", None).await?;
    let pull_request = h
        .opened(
            Uuid::new_v4(),
            &pull_request_run,
            forgejo_repository,
            "api",
            12,
        )
        .await?;
    let report = h.sweep(&sync).await?;
    assert_eq!((report.due, report.read), (1, 1), "{report:?}");
    let row = h.row(pull_request).await?;
    assert_eq!(row.state, "open");
    assert_eq!(row.ci_status.as_deref(), Some("Red"));
    assert_eq!(
        host.seen()[1..],
        [
            "GET /api/v1/repos/acme/api/pulls/12".to_string(),
            format!(
                "GET /api/v1/repos/acme/api/commits/{}/status",
                branch_of(&pull_request_run)
            ),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_sweep_repairs_failing_ci_on_the_hosts_whose_webhooks_say_nothing_of_it() -> TestResult
{
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let host = FakeCodeHost::default();
    let base = host.serve().await?;
    let code_hosts = CodeHosts::new(Arc::clone(&h.service), Arc::new(UnguardedTransportForTests));
    let sync = h.sync(None).with_ci_repairs(
        CiRepairs::new(h.pool.clone(), h.store.clone()).with_code_hosts(code_hosts),
    );
    sqlx::query(r#"UPDATE "Project" SET "enableAutomaticExceptionRemediation" = true"#)
        .execute(&h.pool)
        .await?;
    let (gitlab, _) = h.connected_repository("GitLab", &base).await?;
    // An AI rule started the first fix, whose pull request a reply in its task opened, and none
    // the second.
    let fix = h.run("FixException", None).await?;
    let (provider, rule) = started_by_a_rule(&h.pool, &fix).await?;
    let run = h.run("CodeRequest", None).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "codeTaskId" = $2::uuid WHERE "_id" = $1::uuid"#)
        .bind(&run)
        .bind(&fix)
        .execute(&h.pool)
        .await?;
    let merge_request = h.opened(Uuid::new_v4(), &run, gitlab, "api", 8).await?;
    let (forgejo, _) = h.connected_repository("Forgejo", &base).await?;
    let run_on_forgejo = h.run("FixException", None).await?;
    h.opened(Uuid::new_v4(), &run_on_forgejo, forgejo, "api", 12)
        .await?;

    let report = h.sweep(&sync).await?;
    assert_eq!((report.due, report.read), (2, 2), "{report:?}");
    let repairs = |repository: Uuid| {
        sqlx::query_scalar::<_, Value>(
            r#"SELECT "taskContext" FROM "AIRun" WHERE "codeRepositoryId" = $1 AND "codeFixTaskType" = 'GitHubPullRequestRevision' AND "status" = 'Queued'"#,
        )
        .bind(repository)
        .fetch_all(&h.pool)
    };
    let queued = repairs(gitlab).await?;
    assert_eq!(queued.len(), 1);
    let repair = &queued[0]["ciFailureAutoRepair"];
    for (key, value) in [
        ("pullRequestRecordId", json!(merge_request)),
        ("pullRequestNumber", json!(8)),
        ("headRefName", json!(branch_of(&run))),
        ("headSha", json!(MERGE_COMMIT)),
        ("triggerSource", json!("polling")),
        ("failingCheckNames", json!(["unit"])),
        (
            "failureSummary",
            json!("### GitLab Job: unit\nStage: test\nStatus: failed\nFailure reason: script_failure\nLog tail:\n```text\nFAIL checkout\nExpected 2, received 3\n```"),
        ),
    ] {
        assert_eq!(repair[key], value, "{key}: {repair}");
    }
    assert_eq!(
        queued[0]["codeHostPullRequest"],
        json!({
            "codeRepositoryId": gitlab,
            "provider": "GitLab",
            "pullRequestNumber": 8,
            "pullRequestUrl": "https://github.com/acme/api/pull/8",
            "isPullRequestFromFork": false,
        })
    );
    assert!(queued[0].get("github").is_none());
    // The repair's agent reads the notes that the fix's read, on the same LLM provider.
    assert_eq!(queued[0]["aiRuleIds"], json!([rule]));
    let on: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "llmProviderId" FROM "AIRun"
            WHERE "codeRepositoryId" = $1 AND "codeFixTaskType" = 'GitHubPullRequestRevision'"#,
    )
    .bind(gitlab)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(on, Some(provider));
    let queued = repairs(forgejo).await?;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].get("aiRuleIds"), None);
    assert_eq!(
        queued[0]["ciFailureAutoRepair"]["failureSummary"],
        json!("### Status: CI check\nState: failure")
    );

    // Half an hour later both are still red, and each still has its one repair.
    h.half_an_hour_later().await?;
    h.sweep(&sync).await?;
    assert_eq!(
        (repairs(gitlab).await?.len(), repairs(forgejo).await?.len()),
        (1, 1)
    );
    Ok(())
}

/// Failing CI of a kind of fix that people hold at Level 0 or Level 1 is theirs. Once they raise
/// it, OneUptime AI repairs it.
#[tokio::test]
async fn the_sweep_leaves_failing_ci_to_the_people_who_hold_its_kind_below_level_2() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let base = FakeCodeHost::default().serve().await?;
    let code_hosts = CodeHosts::new(Arc::clone(&h.service), Arc::new(UnguardedTransportForTests));
    let sync = h.sync(None).with_ci_repairs(
        CiRepairs::new(h.pool.clone(), h.store.clone()).with_code_hosts(code_hosts),
    );
    sqlx::query(r#"UPDATE "Project" SET "enableAutomaticExceptionRemediation" = true"#)
        .execute(&h.pool)
        .await?;
    let mut repositories = Vec::new();
    for (provider, number) in [("GitLab", 8), ("Forgejo", 12)] {
        let (repository, _) = h.connected_repository(provider, &base).await?;
        let run = h.run("FixException", None).await?;
        h.opened(Uuid::new_v4(), &run, repository, "api", number)
            .await?;
        repositories.push(repository);
    }
    let project = h.project_id.to_string();
    let gitlab = repositories[0].to_string();
    let repairs = || {
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "codeRepositoryId" FROM "AIRun"
               WHERE "codeFixTaskType" = 'GitHubPullRequestRevision'"#,
        )
        .fetch_all(&h.pool)
    };

    for level in [0, 1] {
        hold(&h.pool, &project, Some(&gitlab), "FixException", level).await?;
        h.sweep(&sync).await?;
        assert_eq!(repairs().await?, [repositories[1]], "Level {level}");
        h.half_an_hour_later().await?;
    }
    free(&h.pool, &project, Some(&gitlab), "FixException").await?;
    h.sweep(&sync).await?;
    let repaired = repairs().await?;
    assert_eq!(repaired.len(), 2, "{repaired:?}");
    assert!(repaired.contains(&repositories[0]), "{repaired:?}");
    Ok(())
}

#[tokio::test]
async fn a_github_pull_request_on_a_server_without_a_github_app_is_passed_by() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let repository = h.github_repository("web", INSTALLATION).await?;
    let run_id = h.run("FixException", None).await?;
    let id = h
        .opened(Uuid::new_v4(), &run_id, repository, "web", 41)
        .await?;
    let report = h.sweep(&h.sync(None)).await?;
    assert_eq!(
        (report.due, report.read, report.passed_by),
        (1, 0, 1),
        "{report:?}"
    );
    let row = h.row(id).await?;
    assert_eq!((row.state.as_str(), row.next_sync_at), ("open", None));
    Ok(())
}

#[tokio::test]
async fn a_merged_fix_resolves_its_exception_and_a_closed_one_stops_its_automatic_fixes(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let sync = h.sync(Some(github.serve().await?));
    let repository = h.github_repository("web", INSTALLATION).await?;
    let mut exceptions = Vec::new();
    for _ in 0..3 {
        let id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "isResolved") VALUES ($1, 1, $2, $3, false)"#)
            .bind(id)
            .bind(h.project_id)
            .bind(Uuid::new_v4())
            .execute(&h.pool)
            .await?;
        exceptions.push(id);
    }
    let merged_run = h.run("FixException", Some(exceptions[0])).await?;
    h.opened(Uuid::new_v4(), &merged_run, repository, "web", 61)
        .await?;
    let closed_run = h.run("FixException", Some(exceptions[1])).await?;
    h.opened(Uuid::new_v4(), &closed_run, repository, "web", 62)
        .await?;
    // A regression test merged says nothing of whether the fix was wanted.
    let test_run = h.run("WriteRegressionTest", Some(exceptions[2])).await?;
    h.opened(Uuid::new_v4(), &test_run, repository, "web", 63)
        .await?;
    for number in [61, 63] {
        github.pull_request(
            "acme/web",
            number,
            json!({ "state": "closed", "merged_at": "2026-12-16T10:00:00Z", "merge_commit_sha": MERGE_COMMIT }),
        );
    }
    github.pull_request(
        "acme/web",
        62,
        json!({ "state": "closed", "merged_at": null }),
    );

    let report = h.sweep(&sync).await?;
    assert_eq!(report.read, 3, "{report:?}");
    let exception = |id: Uuid| {
        let pool = h.pool.clone();
        async move {
            sqlx::query(r#"SELECT "isResolved", "markedAsResolvedAt", "aiFixDeclinedAt" FROM "TelemetryException" WHERE "_id" = $1"#)
                .bind(id)
                .fetch_one(&pool)
                .await
        }
    };
    let fixed = exception(exceptions[0]).await?;
    assert!(fixed.try_get::<bool, _>("isResolved")?);
    assert!(fixed
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("markedAsResolvedAt")?
        .is_some());
    assert!(fixed
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("aiFixDeclinedAt")?
        .is_none());
    let declined = exception(exceptions[1]).await?;
    assert!(!declined.try_get::<bool, _>("isResolved")?);
    assert!(declined
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("aiFixDeclinedAt")?
        .is_some());
    let tested = exception(exceptions[2]).await?;
    assert!(!tested.try_get::<bool, _>("isResolved")?);
    assert!(tested
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("aiFixDeclinedAt")?
        .is_none());
    Ok(())
}

#[tokio::test]
async fn a_merged_pull_request_does_the_postmortem_action_items_it_was_asked_for() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let sync = h.sync(Some(github.serve().await?));
    let repository = h.github_repository("web", INSTALLATION).await?;
    let (state_id, severity_id, incident_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState") VALUES ($1, 1, $2, 'Created', $3, '#ef4444', 1, true, false)"#)
        .bind(state_id)
        .bind(h.project_id)
        .bind(format!("created-{state_id}"))
        .execute(&h.pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Sev1', $3, '#ef4444', 1)"#)
        .bind(severity_id)
        .bind(h.project_id)
        .bind(format!("sev1-{severity_id}"))
        .execute(&h.pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber") VALUES ($1, 1, $2, 'Checkout is down', $3, $4, $5, 12)"#)
        .bind(incident_id)
        .bind(h.project_id)
        .bind(format!("checkout-{incident_id}"))
        .bind(state_id)
        .bind(severity_id)
        .execute(&h.pool)
        .await?;
    let run_id = h.run("CodeRequest", None).await?;
    let run = Uuid::parse_str(&run_id)?;
    let (open_item, closed_item, other_item) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (item, title, status, code_task) in [
        (open_item, "Alert on *pool* usage", "Open", Some(run)),
        // A person decided not to do it: that stands.
        (closed_item, "Rewrite the pool", "WontDo", Some(run)),
        // Another task's.
        (other_item, "Add a dashboard", "Open", Some(Uuid::new_v4())),
    ] {
        sqlx::query(r#"INSERT INTO "IncidentPostmortemActionItem" ("_id", "version", "projectId", "incidentId", "title", "status", "codeTaskId") VALUES ($1, 1, $2, $3, $4, $5, $6)"#)
            .bind(item)
            .bind(h.project_id)
            .bind(incident_id)
            .bind(title)
            .bind(status)
            .bind(code_task)
            .execute(&h.pool)
            .await?;
    }
    h.opened(Uuid::new_v4(), &run_id, repository, "web", 41)
        .await?;
    github.pull_request(
        "acme/web",
        41,
        json!({ "state": "closed", "merged_at": "2026-12-16T10:00:00Z", "merge_commit_sha": MERGE_COMMIT }),
    );

    assert_eq!(h.sweep(&sync).await?.read, 1);
    let status_of = |item: Uuid| {
        let pool = h.pool.clone();
        async move {
            sqlx::query(r#"SELECT "status", "closedAt" FROM "IncidentPostmortemActionItem" WHERE "_id" = $1"#)
                .bind(item)
                .fetch_one(&pool)
                .await
        }
    };
    let done = status_of(open_item).await?;
    assert_eq!(done.try_get::<String, _>("status")?, "Done");
    assert!(done
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("closedAt")?
        .is_some());
    assert_eq!(
        status_of(closed_item)
            .await?
            .try_get::<String, _>("status")?,
        "WontDo"
    );
    assert_eq!(
        status_of(other_item)
            .await?
            .try_get::<String, _>("status")?,
        "Open"
    );
    let feed = sqlx::query(r#"SELECT "feedInfoInMarkdown", "incidentFeedEventType", "displayColor" FROM "IncidentFeed" WHERE "incidentId" = $1"#)
        .bind(incident_id)
        .fetch_all(&h.pool)
        .await?;
    assert_eq!(feed.len(), 1);
    assert_eq!(
        feed[0].try_get::<String, _>("feedInfoInMarkdown")?,
        "\u{2705} The action item **Alert on \\*pool\\* usage** is done: its pull request #41 merged."
    );
    assert_eq!(
        feed[0].try_get::<String, _>("incidentFeedEventType")?,
        "PostmortemNote"
    );
    assert_eq!(feed[0].try_get::<String, _>("displayColor")?, "#22c55e");
    Ok(())
}

/// What GitHub answers for a merged pull request a person finished after OneUptime AI: its two
/// commits, the tests the person added, and a reviewer's request on a line.
fn finished_by_a_person(github: &FakeGitHub) {
    github.pull_request(
        "acme/web",
        43,
        json!({ "number": 43, "state": "closed", "merged": true, "merge_commit_sha": MERGE_COMMIT }),
    );
    github.route(
        "/repos/acme/web/pulls/43/commits",
        json!([
            {
                "sha": "aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111",
                "commit": { "message": "fix: guard null cart total", "author": { "name": "OneUptime AI Agent", "email": "ai-agent@oneuptime.com" } },
                "author": { "login": "oneuptime[bot]", "type": "Bot" },
            },
            {
                "sha": "bbbb2222bbbb2222bbbb2222bbbb2222bbbb2222",
                "commit": { "message": "test: add checkout unit tests", "author": { "name": "Alice", "email": "alice@acme.example" } },
                "author": { "login": "alice", "type": "User" },
            },
        ]),
    );
    github.route(
        "/repos/acme/web/compare/aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111...bbbb2222bbbb2222bbbb2222bbbb2222bbbb2222",
        json!({
            "status": "ahead",
            "files": [{
                "filename": "src/checkout/total.test.ts",
                "status": "added",
                "additions": 20,
                "deletions": 0,
                "patch": "@@ -0,0 +1,3 @@\n+import { describe, test } from \"@jest/globals\";\n+import CartFixtures from \"../testing/CartFixtures\";",
            }],
        }),
    );
    github.route(
        "/repos/acme/web/pulls/43/comments",
        json!([{
            "body": "Never read the cart without its projectId here: every tenant query must be scoped.",
            "path": "src/checkout/total.ts",
            "user": { "login": "dave", "type": "User" },
        }]),
    );
    github.route("/repos/acme/web/pulls/43/reviews", json!([]));
    github.route("/repos/acme/web/issues/43/comments", json!([]));
}

#[tokio::test]
async fn a_merged_pull_request_a_person_finished_teaches_its_repository_lessons() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let app = Arc::new(github.serve().await?);
    let lessons = LessonStore::new(Arc::new(LocalCacheBackend::new(64)));
    let sync = h
        .sync_alone()
        .with_lessons(
            LessonCapture::new(lessons.clone(), h.pool.clone(), Arc::clone(&h.service))
                .with_github_app(Some(Arc::clone(&app))),
        )
        .with_github_app(app);
    let repository = h.github_repository("web", INSTALLATION).await?;
    let run_id = h.run("FixException", None).await?;
    h.opened(Uuid::new_v4(), &run_id, repository, "web", 43)
        .await?;
    finished_by_a_person(&github);

    let report = h.sweep(&sync).await?;
    assert_eq!((report.read, report.failed), (1, 0), "{report:?}");

    let kept = lessons
        .list(
            &h.project_id.to_string(),
            &repository.to_string(),
            chrono::Utc::now(),
        )
        .await;
    let categories: Vec<LessonCategory> = kept.iter().map(|lesson| lesson.category).collect();
    assert!(
        categories.contains(&LessonCategory::TestPattern),
        "{kept:#?}"
    );
    assert!(
        categories.contains(&LessonCategory::ForbiddenPattern),
        "{kept:#?}"
    );
    let test_lesson = kept
        .iter()
        .find(|lesson| lesson.category == LessonCategory::TestPattern)
        .ok_or("no test lesson")?;
    assert_eq!(test_lesson.source, LessonSource::HumanMergedEdit);
    assert!(
        test_lesson.summary.contains("CartFixtures"),
        "{}",
        test_lesson.summary
    );
    assert_eq!(test_lesson.pull_request_number, Some(43));
    // The files the person changed after OneUptime AI's last commit, compared on GitHub.
    assert!(
        github.reads().iter().any(|read| read.contains(
            "/compare/aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111...bbbb2222bbbb2222bbbb2222bbbb2222bbbb2222"
        )),
        "{:?}",
        github.reads()
    );
    // Read with a token of the installation that reads contents, pull requests and comments.
    let learning_token = github
        .token_requests()
        .into_iter()
        .find(|(_, body)| body["permissions"].get("contents").is_some())
        .ok_or("no token asked to learn with")?;
    assert_eq!(
        learning_token.1,
        json!({ "permissions": { "contents": "read", "pull_requests": "read", "issues": "read", "metadata": "read" } })
    );
    // What a coding agent is then told of the repository, for the files of its task.
    let candidates = ["src/checkout/total.ts".to_string()];
    let brief = ou_ai::code_fix::lessons::brief::build_for_code_fix_task(
        ou_ai::code_fix::lessons::brief::MemoryStores {
            lessons: &lessons,
            database: None,
        },
        &ou_ai::code_fix::lessons::brief::MemoryBriefInput::new(
            h.project_id,
            repository,
            &candidates,
        ),
    )
    .await;
    assert!(brief.starts_with("### Repository lessons\n"), "{brief}");
    assert!(brief.contains("tenant query"), "{brief}");
    Ok(())
}

#[tokio::test]
async fn a_pull_request_of_a_private_incident_teaches_nothing() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let app = Arc::new(github.serve().await?);
    let lessons = LessonStore::new(Arc::new(LocalCacheBackend::new(64)));
    let capture = LessonCapture::new(lessons.clone(), h.pool.clone(), Arc::clone(&h.service))
        .with_github_app(Some(Arc::clone(&app)));
    let sync = h
        .sync_alone()
        .with_lessons(capture.clone())
        .with_github_app(app);
    let repository = h.github_repository("web", INSTALLATION).await?;
    let run_id = h.run("FixFromIncident", None).await?;
    // The fix of a private incident: what it teaches could tell a reader of the repository
    // what they may not read.
    let (incident_id, state_id, severity_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Created', $3, '#ef4444', 1, true, false)"#,
    )
    .bind(state_id)
    .bind(h.project_id)
    .bind(format!("created-{state_id}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', $3, '#ef4444', 1)"#,
    )
    .bind(severity_id)
    .bind(h.project_id)
    .bind(format!("sev1-{severity_id}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "isPrivate")
           VALUES ($1, 1, $2, 'Checkout down', $3, $4, $5, true)"#,
    )
    .bind(incident_id)
    .bind(h.project_id)
    .bind(format!("checkout-down-{incident_id}"))
    .bind(state_id)
    .bind(severity_id)
    .execute(&h.pool)
    .await?;
    sqlx::query(r#"UPDATE "AIRun" SET "triggeredByIncidentId" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&run_id)?)
        .bind(incident_id)
        .execute(&h.pool)
        .await?;
    let id = h
        .opened(Uuid::new_v4(), &run_id, repository, "web", 43)
        .await?;
    finished_by_a_person(&github);

    let report = h.sweep(&sync).await?;
    assert_eq!((report.read, report.failed), (1, 0), "{report:?}");
    assert_eq!(h.row(id).await?.state, "merged");
    assert!(lessons
        .list(
            &h.project_id.to_string(),
            &repository.to_string(),
            chrono::Utc::now()
        )
        .await
        .is_empty());
    // Skipped for the incident, failing closed - and the same once it is public again.
    assert_eq!(
        capture
            .capture(id, PullRequestState::Merged, chrono::Utc::now())
            .await,
        CaptureOutcome::Skipped("private-or-missing-incident")
    );
    // Nothing of the pull request was read to learn from it.
    assert!(
        !github
            .reads()
            .iter()
            .any(|read| read.contains("/compare/") || read.ends_with("/comments")),
        "{:?}",
        github.reads()
    );
    Ok(())
}

#[tokio::test]
async fn a_merged_gitlab_merge_request_a_person_finished_teaches_its_repository_lessons(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let host = FakeCodeHost::default();
    let base = host.serve().await?;
    let lessons = LessonStore::new(Arc::new(LocalCacheBackend::new(64)));
    let code_hosts =
        || CodeHosts::new(Arc::clone(&h.service), Arc::new(UnguardedTransportForTests));
    let sync = h.sync_alone().with_code_hosts(code_hosts()).with_lessons(
        LessonCapture::new(lessons.clone(), h.pool.clone(), Arc::clone(&h.service))
            .with_code_hosts(Some(code_hosts())),
    );
    let (repository, _) = h.connected_repository("GitLab", &base).await?;
    let run_id = h.run("FixException", None).await?;
    h.opened(Uuid::new_v4(), &run_id, repository, "api", 9)
        .await?;

    let report = h.sweep(&sync).await?;
    assert_eq!((report.read, report.failed), (1, 0), "{report:?}");

    let kept = lessons
        .list(
            &h.project_id.to_string(),
            &repository.to_string(),
            chrono::Utc::now(),
        )
        .await;
    let test_lesson = kept
        .iter()
        .find(|lesson| lesson.category == LessonCategory::TestPattern)
        .ok_or("no test lesson")?;
    assert_eq!(test_lesson.source, LessonSource::HumanMergedEdit);
    assert!(
        test_lesson.summary.contains("CartFixtures"),
        "{}",
        test_lesson.summary
    );
    assert!(
        kept.iter()
            .any(|lesson| lesson.category == LessonCategory::ForbiddenPattern),
        "{kept:#?}"
    );
    // The person's change after OneUptime AI's last commit was compared on GitLab, and the
    // merge request's notes read.
    let seen = host.seen();
    for read in [
        "GET /api/v4/projects/101/merge_requests/9/commits",
        "GET /api/v4/projects/101/repository/compare",
        "GET /api/v4/projects/101/merge_requests/9/notes",
    ] {
        assert!(seen.iter().any(|seen| seen == read), "{seen:?}");
    }
    Ok(())
}
