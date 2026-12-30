//! What Code does with GitHub's webhooks (`ou_ai::code_webhooks`, Node's
//! `GitHubWebhookHandler`) against a GitHub on this machine, over OneUptime's tables on live
//! PostgreSQL. Each test checks what GitHub was asked - the comments and reactions a person
//! sees - and the rows written.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_fix::ci_repair::CiRepairs;
use ou_ai::code_webhooks::{CodeWebhooks, WebhookOutcome};
use ou_ai::production_review::queue::ProductionReviewQueue;
use ou_ai::store::{AiPipelineStore, AiRunRecord, PgAiPipelinesStore, PullRequestRecord};
use ou_ai::{ClosedLoopEventNotification, ClosedLoopEventPublisher, GitHubApp};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The installation the test project is bound to.
const INSTALLATION: i64 = 1001;

/// The slug GitHub says the App has: not its display name's.
const SLUG: &str = "oneuptime-ai";

/// Where the Dashboard is.
const DASHBOARD: &str = "https://oneuptime.test/dashboard";

/// The head commit of the pull requests here.
const HEAD_SHA: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f901234567";

/// A merge commit.
const MERGE_COMMIT: &str = "4f2a9c1e8b7d6a5f4e3d2c1b0a9f8e7d6c5b4a39";

/// One request GitHub was sent.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    /// Whether it carried a token.
    is_authorized: bool,
    body: Value,
}

fn answer(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(body),
    )
        .into_response()
}

/// A GitHub that answers the App's name, installation tokens, collaborators' permissions, pull
/// requests and check runs, takes comments and reactions, and keeps every request.
#[derive(Clone, Default)]
struct FakeGitHub {
    seen: Arc<Mutex<Vec<Seen>>>,
    /// `number` -> what `GET /repos/acme/web/pulls/{number}` answers.
    pulls: Arc<Mutex<HashMap<i64, Value>>>,
    /// A login -> its permission; anyone else is no collaborator.
    permissions: Arc<Mutex<HashMap<String, Value>>>,
    /// Whether what a login may do is answered with a failure just now.
    fails_permissions: Arc<Mutex<bool>>,
    /// The check runs of `HEAD_SHA`, or none when GitHub may not be asked for them.
    check_runs: Arc<Mutex<Option<Vec<Value>>>>,
    /// Whether comments are refused.
    refuses_comments: Arc<Mutex<bool>>,
    /// A workflow run -> its jobs.
    jobs: Arc<Mutex<HashMap<String, Vec<Value>>>>,
    /// A job -> its log, which GitHub keeps on another path and redirects to.
    logs: Arc<Mutex<HashMap<String, String>>>,
    /// A check run -> the lines it points at.
    annotations: Arc<Mutex<HashMap<String, Value>>>,
}

impl FakeGitHub {
    fn new() -> Self {
        let github = Self::default();
        for (login, answer) in [
            ("octo", json!({ "permission": "write" })),
            (
                "maintainer",
                json!({ "permission": "write", "role_name": "maintain" }),
            ),
            (
                "reader",
                json!({ "permission": "read", "role_name": "triage" }),
            ),
        ] {
            github.permissions.lock().insert(login.to_string(), answer);
        }
        github
    }

    /// The pull request `number`, open, from branch `head` of `head_repository`.
    fn pull_request(&self, number: i64, state: &str, head: &str, head_repository: &str) {
        self.pulls.lock().insert(
            number,
            json!({
                "number": number,
                "title": "Fix the race",
                "state": state,
                "user": { "login": "octo" },
                "head": {
                    "ref": head,
                    "sha": HEAD_SHA,
                    "repo": { "full_name": head_repository },
                },
                "base": { "ref": "main" },
            }),
        );
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().clone()
    }

    fn forget(&self) {
        self.seen.lock().clear();
    }

    /// The comments posted, as `(number, body)`, oldest first.
    fn comments(&self) -> Vec<(i64, String)> {
        self.seen()
            .into_iter()
            .filter(|seen| seen.method == "POST" && seen.path.ends_with("/comments"))
            .map(|seen| {
                let number = seen
                    .path
                    .trim_start_matches("/repos/acme/web/issues/")
                    .trim_end_matches("/comments")
                    .parse()
                    .unwrap_or_default();
                (
                    number,
                    seen.body["body"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    /// The reactions added, as `path content`.
    fn reactions(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter(|seen| seen.method == "POST" && seen.path.ends_with("/reactions"))
            .map(|seen| {
                format!(
                    "{} {}",
                    seen.path,
                    seen.body["content"].as_str().unwrap_or_default()
                )
            })
            .collect()
    }

    fn answer(&self, method: &Method, path: &str, host: &str, body: &Value) -> Response {
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match (method.as_str(), segments.as_slice()) {
            ("GET", ["app"]) => answer(200, json!({ "slug": SLUG })),
            ("GET", ["repos", "acme", "web", "actions", "runs", run, "jobs"]) => {
                let jobs = self.jobs.lock().get(*run).cloned().unwrap_or_default();
                answer(200, json!({ "jobs": jobs }))
            }
            ("GET", ["repos", "acme", "web", "actions", "jobs", job, "logs"]) => {
                if !self.logs.lock().contains_key(*job) {
                    return answer(404, json!({ "message": "Not Found" }));
                }
                (
                    StatusCode::FOUND,
                    [("location", format!("http://{host}/signed-logs/{job}"))],
                )
                    .into_response()
            }
            ("GET", ["signed-logs", job]) => {
                let log = self.logs.lock().get(*job).cloned().unwrap_or_default();
                (StatusCode::OK, log).into_response()
            }
            ("GET", ["repos", "acme", "web", "check-runs", check, "annotations"]) => {
                let lines = self.annotations.lock().get(*check).cloned();
                answer(200, lines.unwrap_or_else(|| json!([])))
            }
            ("POST", ["app", "installations", _, "access_tokens"]) => {
                let asks_checks = body["permissions"].get("checks").is_some();
                if asks_checks && self.check_runs.lock().is_none() {
                    return answer(
                        422,
                        json!({ "message": "Not granted to this installation." }),
                    );
                }
                answer(201, json!({ "token": "ghs-conversation" }))
            }
            ("GET", ["repos", "acme", "web"]) => answer(200, json!({ "id": 77 })),
            ("GET", ["repos", "acme", "web", "collaborators", login, "permission"]) => {
                if *self.fails_permissions.lock() {
                    return answer(502, json!({ "message": "Server Error" }));
                }
                match self.permissions.lock().get(*login) {
                    Some(permission) => answer(200, permission.clone()),
                    None => answer(404, json!({ "message": "Not Found" })),
                }
            }
            ("GET", ["repos", "acme", "web", "pulls", number]) => {
                match number
                    .parse()
                    .ok()
                    .and_then(|number: i64| self.pulls.lock().get(&number).cloned())
                {
                    Some(pull_request) => answer(200, pull_request),
                    None => answer(404, json!({ "message": "Not Found" })),
                }
            }
            ("GET", ["repos", "acme", "web", "commits", HEAD_SHA, "check-runs"]) => {
                let runs = self.check_runs.lock().clone().unwrap_or_default();
                answer(
                    200,
                    json!({ "total_count": runs.len(), "check_runs": runs }),
                )
            }
            ("POST", ["repos", "acme", "web", "issues", _, "comments"]) => {
                if *self.refuses_comments.lock() {
                    return answer(403, json!({ "message": "Resource not accessible" }));
                }
                answer(201, json!({ "id": 9_000 + self.comments().len() }))
            }
            ("POST", [.., "reactions"]) => answer(201, json!({ "id": 1 })),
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
            mock.seen.lock().push(Seen {
                method: method.to_string(),
                path: uri.path().to_string(),
                is_authorized: headers.contains_key("authorization"),
                body: body.clone(),
            });
            let host = headers
                .get("host")
                .and_then(|host| host.to_str().ok())
                .unwrap_or_default();
            mock.answer(&method, uri.path(), host, &body)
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

/// What the coding agents that listen were told.
#[derive(Debug, Clone, Default)]
struct Told(Arc<Mutex<Vec<ClosedLoopEventNotification>>>);

#[async_trait::async_trait]
impl ClosedLoopEventPublisher for Told {
    async fn publish(&self, event: ClosedLoopEventNotification) {
        self.0.lock().push(event);
    }
}

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    store: PgAiPipelinesStore,
    cache: Arc<LocalCacheBackend>,
    github: FakeGitHub,
    told: Told,
    webhooks: CodeWebhooks,
    project_id: Uuid,
    repository_id: Uuid,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ["code", "webhooks"].join("-"),
            ..PgServiceConfig::default()
        },
    ));
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let github = FakeGitHub::new();
    let app = Arc::new(github.serve().await?);
    let told = Told::default();
    let store = PgAiPipelinesStore::with_service(pool.clone(), Arc::clone(&service));
    let webhooks = CodeWebhooks::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::clone(&cache) as Arc<dyn CacheBackend>,
        DASHBOARD,
    )
    .with_github_app(Arc::clone(&app), Some("OneUptime AI (Acme)".to_string()))
    .with_ci_repairs(
        CiRepairs::new(pool.clone(), store.clone())
            .with_github_app(app, None)
            .with_locks(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>)
            .with_events(Arc::new(told.clone())),
    );
    let project_id = project(&pool, "Shop", &INSTALLATION.to_string()).await?;
    let repository_id = repository(&pool, project_id, &INSTALLATION.to_string()).await?;
    Ok(Some(Harness {
        _db: db,
        store,
        pool,
        service,
        cache,
        github,
        told,
        webhooks,
        project_id,
        repository_id,
    }))
}

/// A project bound to `installation_id`.
async fn project(pool: &PgPool, name: &str, installation_id: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId") VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("project-{id}"))
    .bind(installation_id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The GitHub repository `acme/web` of `project_id`, reached through `installation_id`.
async fn repository(
    pool: &PgPool,
    project_id: Uuid,
    installation_id: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "gitHubAppInstallationId", "mainBranchName") VALUES ($1, 1, $2, 'web', $3, 'GitHub', 'acme', 'web', $4, 'main')"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("web-{id}"))
    .bind(installation_id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A delivery of `event` about `acme/web` through the project's installation, from `login`.
fn delivered(login: &str, rest: Value) -> Value {
    let mut payload = json!({
        "installation": { "id": INSTALLATION },
        "repository": { "full_name": "acme/web" },
        "sender": { "login": login, "type": "User" },
    });
    if let (Some(payload), Some(rest)) = (payload.as_object_mut(), rest.as_object()) {
        payload.extend(rest.clone());
    }
    payload
}

/// A comment `body` by `login` on issue `number`.
fn issue_comment(login: &str, number: i64, body: &str) -> Value {
    delivered(
        login,
        json!({
            "action": "created",
            "issue": { "number": number },
            "comment": { "id": 777, "body": body },
        }),
    )
}

/// A comment `body` by `login` on pull request `number`.
fn pull_request_comment(login: &str, number: i64, body: &str) -> Value {
    let mut payload = issue_comment(login, number, body);
    payload["issue"]["pull_request"] = json!({ "url": "https://api.github.com/x" });
    payload
}

/// A run, as its row has it.
#[derive(Debug)]
struct RunRow {
    id: Uuid,
    status: String,
    task_type: Option<String>,
    repository_id: Option<Uuid>,
    task_number: Option<i32>,
    error_message: Option<String>,
    completed_at: Option<DateTime<Utc>>,
    github: Value,
}

impl Harness {
    async fn event(&self, event: &str, payload: &Value) -> Result<WebhookOutcome, ou_ai::AiError> {
        self.webhooks
            .handle_github_event(event, Some("delivery-1"), payload)
            .await
    }

    /// The project's runs, oldest first.
    async fn runs(&self) -> Result<Vec<RunRow>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "status", "codeFixTaskType", "codeRepositoryId", "taskNumber", "errorMessage", "completedAt", "taskContext" FROM "AIRun" WHERE "projectId" = $1 AND "runType" = 'CodeFix' ORDER BY "createdAt" ASC"#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(RunRow {
                    id: row.try_get("_id")?,
                    status: row.try_get("status")?,
                    task_type: row.try_get("codeFixTaskType")?,
                    repository_id: row.try_get("codeRepositoryId")?,
                    task_number: row.try_get("taskNumber")?,
                    error_message: row.try_get("errorMessage")?,
                    completed_at: row.try_get("completedAt")?,
                    github: row
                        .try_get::<Option<Value>, _>("taskContext")?
                        .and_then(|context| context.get("github").cloned())
                        .unwrap_or(Value::Null),
                })
            })
            .collect()
    }

    /// A code fix of `task_type` for exception `exception_id` that ended, with its pull
    /// request `number` open.
    async fn fix_with_pull_request(
        &self,
        task_type: &str,
        exception_id: Option<Uuid>,
        number: i32,
    ) -> Result<(String, Uuid), Box<dyn std::error::Error>> {
        let run_id = Uuid::new_v4().to_string();
        let mut run = AiRunRecord::new(
            run_id.clone(),
            self.project_id.to_string(),
            "CodeFix",
            "Completed",
        );
        run.code_fix_task_type = Some(task_type.to_string());
        run.triggered_by_telemetry_exception_id = exception_id.map(|id| id.to_string());
        self.store.create_run(run).await?;
        let mut pull_request = PullRequestRecord::new_open(
            Uuid::new_v4().to_string(),
            self.project_id.to_string(),
            "Fix the checkout",
        );
        pull_request.ai_run_id = Some(run_id.clone());
        pull_request.code_repository_id = Some(self.repository_id.to_string());
        pull_request.pull_request_url = Some(format!("https://github.com/acme/web/pull/{number}"));
        pull_request.pull_request_number = Some(number);
        pull_request.head_ref_name = Some("oneuptime/fix-1".to_string());
        pull_request.base_ref_name = Some("main".to_string());
        pull_request.repo_organization_name = Some("acme".to_string());
        pull_request.repo_name = Some("web".to_string());
        let (recorded, created) = self.store.record_opened_pull_request(pull_request).await?;
        assert!(created);
        Ok((run_id, Uuid::parse_str(&recorded.id)?))
    }

    /// A pull request's row: its state, merge commit, CI and next read.
    async fn pull_request_row(
        &self,
        id: Uuid,
    ) -> Result<
        (
            String,
            Option<String>,
            Option<String>,
            Option<DateTime<Utc>>,
        ),
        sqlx::Error,
    > {
        sqlx::query_as(
            r#"SELECT "pullRequestState", "mergeCommitSha", "ciStatus", "nextSyncAt" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// An incident of the project's.
    async fn incident(&self) -> Result<Uuid, sqlx::Error> {
        let (state, severity, incident) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState") VALUES ($1, 1, $2, 'Created', $3, '#ef4444', 1, true, false)"#)
            .bind(state)
            .bind(self.project_id)
            .bind(format!("created-{state}"))
            .execute(&self.pool)
            .await?;
        sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Sev1', $3, '#ef4444', 1)"#)
            .bind(severity)
            .bind(self.project_id)
            .bind(format!("sev1-{severity}"))
            .execute(&self.pool)
            .await?;
        sqlx::query(r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber") VALUES ($1, 1, $2, 'Checkout is down', $3, $4, $5, 12)"#)
            .bind(incident)
            .bind(self.project_id)
            .bind(format!("checkout-{incident}"))
            .bind(state)
            .bind(severity)
            .execute(&self.pool)
            .await?;
        Ok(incident)
    }

    /// An exception group of the project's.
    async fn exception(&self) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "isResolved") VALUES ($1, 1, $2, $3, false)"#)
            .bind(id)
            .bind(self.project_id)
            .bind(Uuid::new_v4())
            .execute(&self.pool)
            .await?;
        Ok(id)
    }
}

#[tokio::test]
async fn a_mention_starts_one_run_acknowledged_in_its_thread() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let asked = "@oneuptime-ai fix the race in the retry loop";
    let outcome = h
        .event("issue_comment", &issue_comment("octo", 42, asked))
        .await?;
    assert!(outcome.handled);
    assert_eq!(outcome.outcome, "queued");

    let runs = h.runs().await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = &runs[0];
    assert_eq!(Some(run.id), outcome.ai_run_id);
    assert_eq!(run.status, "Queued");
    assert_eq!(run.task_type.as_deref(), Some("GitHubIssueFix"));
    assert_eq!(run.repository_id, Some(h.repository_id));
    assert_eq!(run.task_number, Some(1), "cited as every task is");
    assert_eq!(
        run.github,
        json!({
            "codeRepositoryId": h.repository_id.to_string(),
            "installationId": INSTALLATION.to_string(),
            "organizationName": "acme",
            "repositoryName": "web",
            "commandType": "Implement",
            "instruction": "fix the race in the retry loop",
            "issueNumber": 42,
            "triggerCommentId": 777,
            "triggerCommentKind": "IssueComment",
            "triggeredByLogin": "octo",
            "webhookDeliveryId": "delivery-1",
            // The App's acknowledgement, which the outcome will edit.
            "acknowledgementCommentId": 9001,
        })
    );

    // Seen at once, and told where to follow it and whose budget it spends.
    assert_eq!(
        h.github.reactions(),
        ["/repos/acme/web/issues/comments/777/reactions eyes"]
    );
    let comments = h.github.comments();
    assert_eq!(comments.len(), 1, "{comments:?}");
    assert_eq!(comments[0].0, 42);
    assert_eq!(
        comments[0].1,
        format!(
            "\u{1f916} **On it** \u{2014} working on this issue.\n\nYou asked:\n> fix the race in the retry loop\n\nI will update this comment when I am done. [Follow along in OneUptime]({DASHBOARD}/{}/code/tasks/{}) (project **Shop**).\n\n<sub>Posted by OneUptime. Reply in this thread to ask for changes.</sub>",
            h.project_id, run.id
        )
    );

    // Asked again while it works: told so, and no second run.
    h.github.forget();
    let outcome = h
        .event("issue_comment", &issue_comment("maintainer", 42, asked))
        .await?;
    assert_eq!(outcome.outcome, "refused");
    assert_eq!(h.runs().await?.len(), 1);
    assert!(h.github.reactions().is_empty());
    let comments = h.github.comments();
    assert!(
        comments[0].1.contains(
            "> I am already working on this \u{2014} I will comment here when I am done."
        ),
        "{comments:?}"
    );
    // Another conversation is another piece of work.
    let outcome = h
        .event("issue_comment", &issue_comment("octo", 43, asked))
        .await?;
    assert_eq!(outcome.outcome, "queued");
    assert_eq!(h.runs().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn two_commands_at_once_start_one_run() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let payload = issue_comment("octo", 7, "@oneuptime-ai implement this");
    let (first, second) = tokio::join!(
        h.event("issue_comment", &payload),
        h.event("issue_comment", &payload)
    );
    let mut outcomes = [first?.outcome, second?.outcome];
    outcomes.sort();
    assert_eq!(outcomes, ["queued", "refused"]);
    assert_eq!(h.runs().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn status_and_cancel_are_answered_in_the_thread() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.github.pull_request(5, "open", "fix-race", "acme/web");
    for body in ["@oneuptime-ai review this", "@oneuptime-ai revise this"] {
        let outcome = h
            .event("issue_comment", &pull_request_comment("octo", 5, body))
            .await?;
        assert_eq!(outcome.outcome, "queued", "{body}");
    }
    // One is taken by a Runner.
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Running' WHERE "codeFixTaskType" = 'GitHubPullRequestReview'"#)
        .execute(&h.pool)
        .await?;
    // A run of another conversation is neither said nor stopped here.
    h.event(
        "issue_comment",
        &issue_comment("octo", 6, "@oneuptime-ai implement this"),
    )
    .await?;

    h.github.forget();
    let outcome = h
        .event(
            "issue_comment",
            &pull_request_comment("octo", 5, "@oneuptime-ai status"),
        )
        .await?;
    assert_eq!(
        (outcome.handled, outcome.outcome.as_str()),
        (true, "status")
    );
    let comments = h.github.comments();
    assert_eq!(
        comments,
        [(
            5,
            format!(
                "\u{23f3} **Currently working on this thread:**\n\n- Reviewing this pull request \u{2014} in progress\n- Revising this pull request \u{2014} queued, waiting for an agent\n\n[All runs for this project]({DASHBOARD}/{}/code).\n\n<sub>Posted by OneUptime. Reply in this thread to ask for changes.</sub>",
                h.project_id
            )
        )]
    );

    h.github.forget();
    let outcome = h
        .event(
            "issue_comment",
            &pull_request_comment("octo", 5, "@oneuptime-ai cancel"),
        )
        .await?;
    assert_eq!(outcome.outcome, "cancel");
    assert!(h.github.comments()[0]
        .1
        .starts_with("\u{1f6d1} **Cancelled** 2 runs on this thread."));
    let runs = h.runs().await?;
    for run in &runs {
        if run.github["issueNumber"] == json!(6) {
            assert_eq!(run.status, "Queued");
            continue;
        }
        assert_eq!(run.status, "Cancelled");
        assert_eq!(run.error_message.as_deref(), Some("Cancelled from GitHub."));
        assert!(run.completed_at.is_some());
    }

    h.github.forget();
    h.event(
        "issue_comment",
        &pull_request_comment("octo", 5, "@oneuptime-ai stop"),
    )
    .await?;
    assert!(h.github.comments()[0]
        .1
        .starts_with("\u{1f6d1} Nothing of mine is running on this thread right now."));
    Ok(())
}

#[tokio::test]
async fn a_pull_request_is_read_before_its_run_is_queued() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.github.pull_request(5, "open", "fix-race", "Acme/Web");
    h.github.pull_request(6, "open", "patch-1", "someone/web");
    h.github.pull_request(7, "closed", "old", "acme/web");

    // A comment on a line of the diff asks for a revision, on the pull request's own branch.
    let outcome = h
        .event(
            "pull_request_review_comment",
            &delivered(
                "octo",
                json!({
                    "action": "created",
                    "pull_request": { "number": 5 },
                    "comment": { "id": 88, "body": "@oneuptime-ai the retry loop leaks handles" },
                }),
            ),
        )
        .await?;
    assert_eq!(outcome.outcome, "queued");
    let run = h.runs().await?.remove(0);
    assert_eq!(run.task_type.as_deref(), Some("GitHubPullRequestRevision"));
    assert_eq!(run.github["pullRequestNumber"], json!(5));
    assert_eq!(run.github["pullRequestHeadRefName"], json!("fix-race"));
    assert_eq!(run.github["isPullRequestFromFork"], json!(false));
    assert_eq!(run.github["triggerCommentKind"], json!("ReviewComment"));
    assert_eq!(
        h.github.reactions(),
        ["/repos/acme/web/pulls/comments/88/reactions eyes"]
    );

    // A fork's branch cannot be pushed to: said so, and nothing started.
    h.github.forget();
    let outcome = h
        .event(
            "issue_comment",
            &pull_request_comment("octo", 6, "@oneuptime-ai revise this"),
        )
        .await?;
    assert_eq!(outcome.outcome, "pull-request-from-fork");
    assert!(h.github.comments()[0]
        .1
        .contains("> This pull request comes from a fork, so I cannot push to its branch."));
    assert_eq!(h.runs().await?.len(), 1);

    // It can be reviewed, from the base branch and the diff: no branch is pinned. A submitted
    // review has no reactions of its own, so the pull request gets it.
    h.github.forget();
    let outcome = h
        .event(
            "pull_request_review",
            &delivered(
                "octo",
                json!({
                    "action": "submitted",
                    "pull_request": { "number": 6 },
                    "review": { "id": 99, "body": "@oneuptime-ai please review" },
                }),
            ),
        )
        .await?;
    assert_eq!(outcome.outcome, "queued");
    let run = h.runs().await?.remove(1);
    assert_eq!(run.task_type.as_deref(), Some("GitHubPullRequestReview"));
    assert_eq!(run.github["isPullRequestFromFork"], json!(true));
    assert!(run.github.get("pullRequestHeadRefName").is_none());
    assert_eq!(
        h.github.reactions(),
        ["/repos/acme/web/issues/6/reactions eyes"]
    );

    // A closed pull request has nothing left to review.
    h.github.forget();
    let outcome = h
        .event(
            "issue_comment",
            &pull_request_comment("octo", 7, "@oneuptime-ai review"),
        )
        .await?;
    assert_eq!(outcome.outcome, "pull-request-not-open");
    assert!(h.github.comments()[0]
        .1
        .contains("> This pull request is already closed"));
    assert_eq!(h.runs().await?.len(), 2);

    // A review requested from the App's bot user asks for one, with no words.
    h.github.pull_request(8, "open", "feature", "acme/web");
    let requested = |reviewer: &str| {
        delivered(
            "octo",
            json!({
                "action": "review_requested",
                "pull_request": { "number": 8 },
                "requested_reviewer": { "login": reviewer },
            }),
        )
    };
    let outcome = h.event("pull_request", &requested("someone-else")).await?;
    assert_eq!(outcome.outcome, "reviewer-is-not-this-app");
    let outcome = h
        .event("pull_request", &requested("OneUptime-AI[bot]"))
        .await?;
    assert_eq!(outcome.outcome, "queued");
    let run = h.runs().await?.remove(2);
    assert_eq!(run.github["instruction"], json!(""));
    assert!(run.github.get("triggerCommentId").is_none());
    Ok(())
}

/// Makes `run` one that an AI rule started: the LLM provider the rule picks, and the rule.
pub(super) async fn started_by_a_rule(
    pool: &PgPool,
    run: &str,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    let (provider, rule) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType",
               "modelName", "isDefault")
           SELECT $1, 1, "projectId", 'In house', $2, 'Ollama', 'llama', false
             FROM "AIRun" WHERE "_id" = $3::uuid"#,
    )
    .bind(provider)
    .bind(format!("in-house-{provider}"))
    .bind(run)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "AIRun" SET "llmProviderId" = $2, "taskContext" = $3 WHERE "_id" = $1::uuid"#,
    )
    .bind(run)
    .bind(provider)
    .bind(json!({ "aiRuleIds": [rule] }))
    .execute(pool)
    .await?;
    Ok((provider, rule))
}

/// The LLM provider that `run` picks, and the AI rules it names.
pub(super) async fn provider_and_rules(
    pool: &PgPool,
    run: Option<Uuid>,
) -> Result<(Option<Uuid>, Option<Value>), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "llmProviderId", "taskContext"->'aiRuleIds' FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(run)
    .fetch_one(pool)
    .await
}

/// A revision of the pull request that an AI rule had opened, or a reply in its task, runs on the
/// LLM provider the rule picked and reads the rule's notes.
#[tokio::test]
async fn a_revision_goes_on_with_the_ai_rule_behind_the_pull_request() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let (fix, _) = h.fix_with_pull_request("FixException", None, 5).await?;
    let (provider, rule) = started_by_a_rule(&h.pool, &fix).await?;
    let (reply, _) = h.fix_with_pull_request("CodeRequest", None, 6).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "codeTaskId" = $2::uuid WHERE "_id" = $1::uuid"#)
        .bind(&reply)
        .bind(&fix)
        .execute(&h.pool)
        .await?;

    let rules = (Some(provider), Some(json!([rule])));
    for (number, words, expected) in [
        (5, "revise this", rules.clone()),
        (6, "revise this", rules),
        // A review looks at the pull request anew, and nobody's rule opened the last one.
        (5, "review", (None, None)),
        (7, "revise this", (None, None)),
    ] {
        h.github
            .pull_request(number, "open", "fix-race", "acme/web");
        let comment = pull_request_comment("octo", number, &format!("@oneuptime-ai {words}"));
        let outcome = h.event("issue_comment", &comment).await?;
        assert_eq!(outcome.outcome, "queued", "{words} on {number}");
        let started = provider_and_rules(&h.pool, outcome.ai_run_id).await?;
        assert_eq!(started, expected, "{words} on {number}");
    }
    Ok(())
}

#[tokio::test]
async fn people_who_cannot_write_get_one_reaction_and_bots_nothing() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let asked = "@oneuptime-ai implement this";
    for login in ["reader", "stranger"] {
        h.github.forget();
        let outcome = h
            .event("issue_comment", &issue_comment(login, 42, asked))
            .await?;
        assert_eq!(
            (outcome.handled, outcome.outcome.as_str()),
            (false, "unresolvable-context")
        );
        assert_eq!(
            h.github.reactions(),
            ["/repos/acme/web/issues/comments/777/reactions confused"],
            "{login}"
        );
        assert!(h.github.comments().is_empty(), "{login}");
    }

    // A bot, the App itself among them, is never answered; GitHub is not even asked what it
    // may do.
    let mut by_bot = issue_comment("helper", 42, asked);
    by_bot["sender"]["type"] = json!("Bot");
    for payload in [
        issue_comment("oneuptime-ai[bot]", 42, asked),
        issue_comment("renovate[bot]", 42, asked),
        by_bot,
    ] {
        h.github.forget();
        let outcome = h.event("issue_comment", &payload).await?;
        assert_eq!(outcome.outcome, "unresolvable-context");
        assert!(h.github.seen().is_empty(), "{:?}", h.github.seen());
    }
    assert!(h.runs().await?.is_empty());
    Ok(())
}

/// GitHub not saying just now who may write fails the event: nobody is answered as somebody who
/// may not, and it is handled when it is sent again.
#[tokio::test]
async fn an_event_is_handled_once_github_says_who_may_write() -> TestResult {
    let Some(mut h) = harness().await? else {
        return Ok(());
    };
    h.webhooks = h
        .webhooks
        .clone()
        .with_production_reviews(ProductionReviewQueue::new(
            h.pool.clone(),
            Semaphore::in_process(),
        ));
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "isProductionReviewEnabled" = true WHERE "_id" = $1"#,
    )
    .bind(h.repository_id)
    .execute(&h.pool)
    .await?;
    let opened = json!({
        "action": "opened",
        "pull_request": {
            "number": 7,
            "state": "open",
            "title": "Faster checkout",
            "user": { "login": "octo", "type": "User" },
            "head": { "ref": "faster", "sha": HEAD_SHA, "repo": { "full_name": "acme/web" } },
        },
    });
    let events = [
        (
            "issue_comment",
            issue_comment("octo", 42, "@oneuptime-ai implement this"),
        ),
        ("pull_request", delivered("octo", opened)),
    ];

    *h.github.fails_permissions.lock() = true;
    for (event, payload) in &events {
        let failed = h.event(event, payload).await;
        assert!(failed.is_err(), "{event}: {failed:?}");
    }
    assert!(h.github.reactions().is_empty());
    assert!(h.runs().await?.is_empty());

    *h.github.fails_permissions.lock() = false;
    for (event, payload) in &events {
        assert_eq!(h.event(event, payload).await?.outcome, "queued", "{event}");
    }
    Ok(())
}

#[tokio::test]
async fn only_a_repository_of_the_installations_own_project_is_answered() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    // Another tenant's row naming this installation, which its project does not own: older,
    // and still never acted for.
    let other = project(&h.pool, "Other", "2002").await?;
    let planted = repository(&h.pool, other, &INSTALLATION.to_string()).await?;
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "createdAt" = now() - interval '1 year' WHERE "_id" = $1"#,
    )
    .bind(planted)
    .execute(&h.pool)
    .await?;
    let outcome = h
        .event(
            "issue_comment",
            &issue_comment("octo", 1, "@oneuptime-ai implement this"),
        )
        .await?;
    assert_eq!(outcome.outcome, "queued");
    let foreign: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1"#)
        .bind(other)
        .fetch_one(&h.pool)
        .await?;
    assert_eq!(foreign, 0);
    assert_eq!(h.runs().await?.len(), 1);

    // A repository this server has not connected: no standing to comment in it.
    h.github.forget();
    let mut elsewhere = issue_comment("octo", 1, "@oneuptime-ai implement this");
    elsewhere["repository"]["full_name"] = json!("acme/other");
    let outcome = h.event("issue_comment", &elsewhere).await?;
    assert_eq!(outcome.outcome, "unresolvable-context");
    assert!(h.github.seen().is_empty(), "{:?}", h.github.seen());
    Ok(())
}

#[tokio::test]
async fn a_command_that_starts_no_run_says_why() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.github.pull_request(5, "open", "fix-race", "acme/web");
    for (payload, outcome, said) in [
        (
            issue_comment("octo", 42, "@oneuptime-ai"),
            "help",
            "@oneuptime-ai implement this",
        ),
        (
            issue_comment("octo", 42, "@oneuptime-ai review"),
            "unsupported-on-surface",
            "> I can only review pull requests, and this is an issue.",
        ),
        (
            pull_request_comment("octo", 5, "@oneuptime-ai implement this"),
            "unsupported-on-surface",
            "> I can only implement issues, and this is a pull request.",
        ),
        (
            pull_request_comment("octo", 5, "@oneuptime-ai production review"),
            "production-review-not-served",
            "> This OneUptime server cannot review a pull request against production yet.",
        ),
    ] {
        h.github.forget();
        let answered = h.event("issue_comment", &payload).await?;
        assert_eq!(
            (answered.handled, answered.outcome.as_str()),
            (true, outcome)
        );
        let comments = h.github.comments();
        assert_eq!(comments.len(), 1, "{outcome}: {comments:?}");
        assert!(comments[0].1.contains(said), "{comments:?}");
    }

    // Its commands switched off: said once the App was addressed, with the switch linked.
    sqlx::query(r#"UPDATE "CodeRepository" SET "isGitHubCommandsEnabled" = false"#)
        .execute(&h.pool)
        .await?;
    h.github.forget();
    let answered = h
        .event(
            "issue_comment",
            &issue_comment("octo", 42, "@oneuptime-ai implement this"),
        )
        .await?;
    assert_eq!(answered.outcome, "commands-disabled");
    assert!(
        h.github.comments()[0].1.contains(&format!(
            "A Project Admin can turn them back on in OneUptime, with this repository's [Respond to GitHub Commands]({DASHBOARD}/{}/code/repositories/{}/settings#github-commands) switch.",
            h.project_id, h.repository_id
        )),
        "{:?}",
        h.github.comments()
    );
    h.github.forget();
    h.event(
        "issue_comment",
        &issue_comment("octo", 42, "an ordinary comment"),
    )
    .await?;
    assert!(h.github.comments().is_empty());
    sqlx::query(r#"UPDATE "CodeRepository" SET "isGitHubCommandsEnabled" = NULL"#)
        .execute(&h.pool)
        .await?;

    // Code switched off on this server: nothing is started on it.
    let without_code = h.webhooks.clone().with_server_products(ServerProducts::new(
        Arc::clone(&h.service),
        "Monitors",
        false,
    ));
    h.github.forget();
    let answered = without_code
        .handle_github_event(
            "issue_comment",
            None,
            &issue_comment("octo", 42, "@oneuptime-ai implement this"),
        )
        .await?;
    assert_eq!(answered.outcome, "refused");
    assert!(
        h.github.comments()[0].1.contains("Code"),
        "{:?}",
        h.github.comments()
    );
    assert!(h.runs().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_issue_is_handed_over_by_its_label_or_by_assignment() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "CodeRepository" SET "gitHubTriggerLabel" = 'AI-Fix'"#)
        .execute(&h.pool)
        .await?;
    let labeled = |number: i64, label: &str| {
        delivered(
            "octo",
            json!({
                "action": "labeled",
                "issue": { "number": number },
                "label": { "name": label },
            }),
        )
    };
    // Any other label costs GitHub nothing.
    let outcome = h.event("issues", &labeled(3, "oneuptime")).await?;
    assert_eq!(outcome.outcome, "label-is-not-the-trigger-label");
    assert!(h.github.seen().is_empty(), "{:?}", h.github.seen());

    let outcome = h.event("issues", &labeled(3, "ai-fix")).await?;
    assert_eq!(outcome.outcome, "queued");
    // With no comment to react on, the issue gets the reaction.
    assert_eq!(
        h.github.reactions(),
        ["/repos/acme/web/issues/3/reactions eyes"]
    );

    let assigned = |assignee: &str| {
        delivered(
            "octo",
            json!({
                "action": "assigned",
                "issue": { "number": 4 },
                "assignee": { "login": assignee },
            }),
        )
    };
    let outcome = h.event("issues", &assigned("octo")).await?;
    assert_eq!(outcome.outcome, "assignee-is-not-this-app");
    let outcome = h.event("issues", &assigned("oneuptime-ai[bot]")).await?;
    assert_eq!(outcome.outcome, "queued");

    for (payload, outcome) in [
        (
            delivered(
                "octo",
                json!({ "action": "opened", "issue": { "number": 9 } }),
            ),
            "action-not-actionable",
        ),
        (
            delivered(
                "octo",
                json!({
                    "action": "labeled",
                    "issue": { "number": 9, "pull_request": {} },
                    "label": { "name": "ai-fix" },
                }),
            ),
            "issue-is-pull-request",
        ),
        (
            delivered("octo", json!({ "action": "labeled" })),
            "no-issue-number",
        ),
    ] {
        assert_eq!(h.event("issues", &payload).await?.outcome, outcome);
    }
    assert_eq!(h.runs().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_edit_asks_only_when_it_adds_the_mention() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let edited = |number: i64, before: &str| {
        let mut payload = issue_comment("octo", number, "@oneuptime-ai implement this, please");
        payload["action"] = json!("edited");
        payload["changes"] = json!({ "body": { "from": before } });
        payload
    };
    let outcome = h
        .event("issue_comment", &edited(1, "@oneuptime-ai implement this"))
        .await?;
    assert_eq!(outcome.outcome, "mention-already-there-before-edit");
    let outcome = h
        .event("issue_comment", &edited(2, "implement this"))
        .await?;
    assert_eq!(outcome.outcome, "queued");

    let mut deleted = issue_comment("octo", 3, "@oneuptime-ai implement this");
    deleted["action"] = json!("deleted");
    assert_eq!(
        h.event("issue_comment", &deleted).await?.outcome,
        "action-not-actionable"
    );
    // Quoting the App's words back is no request.
    assert_eq!(
        h.event(
            "issue_comment",
            &issue_comment("octo", 3, "> @oneuptime-ai implement this\n\nagreed"),
        )
        .await?
        .outcome,
        "no-mention"
    );
    assert_eq!(h.runs().await?.len(), 1);
    // The App's name was asked of GitHub once, and kept.
    let named: Vec<Seen> = h
        .github
        .seen()
        .into_iter()
        .filter(|seen| seen.path == "/app")
        .collect();
    assert_eq!(named.len(), 1);
    assert_eq!(h.cache.get("github-app-slug").await?.as_deref(), Some(SLUG));
    Ok(())
}

#[tokio::test]
async fn a_run_is_queued_though_github_took_no_acknowledgement() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    *h.github.refuses_comments.lock() = true;
    let outcome = h
        .event(
            "issue_comment",
            &issue_comment("octo", 42, "@oneuptime-ai implement this"),
        )
        .await?;
    assert_eq!(outcome.outcome, "queued");
    let run = h.runs().await?.remove(0);
    assert_eq!(run.status, "Queued");
    assert!(run.github.get("acknowledgementCommentId").is_none());
    Ok(())
}

#[tokio::test]
async fn a_merged_or_closed_pull_request_is_recorded_with_what_follows() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    *h.github.check_runs.lock() = Some(vec![
        json!({ "status": "completed", "conclusion": "success" }),
    ]);
    let (fixed, declined) = (h.exception().await?, h.exception().await?);
    let (merged_run, merged) = h
        .fix_with_pull_request("FixException", Some(fixed), 41)
        .await?;
    let (_, closed) = h
        .fix_with_pull_request("FixException", Some(declined), 42)
        .await?;
    // The postmortem action item the merged pull request was opened for.
    let incident = h.incident().await?;
    let item = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "IncidentPostmortemActionItem" ("_id", "version", "projectId", "incidentId", "title", "status", "codeTaskId") VALUES ($1, 1, $2, $3, 'Alert on pool usage', 'Open', $4)"#)
        .bind(item)
        .bind(h.project_id)
        .bind(incident)
        .bind(Uuid::parse_str(&merged_run)?)
        .execute(&h.pool)
        .await?;

    let closed_event = |number: i64, merged: bool| {
        delivered(
            "octo",
            json!({
                "action": "closed",
                "pull_request": {
                    "number": number,
                    "state": "closed",
                    "merged": merged,
                    "merged_at": merged.then_some("2026-12-16T10:00:00Z"),
                    "merge_commit_sha": MERGE_COMMIT,
                    "head": { "sha": HEAD_SHA },
                },
            }),
        )
    };
    for (number, merged) in [(41, true), (42, false)] {
        let outcome = h
            .event("pull_request", &closed_event(number, merged))
            .await?;
        assert_eq!(
            (outcome.handled, outcome.outcome.as_str()),
            (true, "fix-pull-request-closed")
        );
    }

    let (state, merge_commit, ci, _) = h.pull_request_row(merged).await?;
    assert_eq!(state, "merged");
    assert_eq!(merge_commit.as_deref(), Some(MERGE_COMMIT));
    assert_eq!(ci.as_deref(), Some("Green"), "read by the head commit");
    let (state, merge_commit, _, _) = h.pull_request_row(closed).await?;
    assert_eq!((state.as_str(), merge_commit), ("closed", None));

    // Merged, the exception is resolved; closed unmerged, its automatic fixes stop.
    for (exception, resolved, declined) in [(fixed, true, false), (declined, false, true)] {
        let (is_resolved, declined_at): (Option<bool>, Option<DateTime<Utc>>) = sqlx::query_as(
            r#"SELECT "isResolved", "aiFixDeclinedAt" FROM "TelemetryException" WHERE "_id" = $1"#,
        )
        .bind(exception)
        .fetch_one(&h.pool)
        .await?;
        assert_eq!(is_resolved, Some(resolved));
        assert_eq!(declined_at.is_some(), declined);
    }
    let item_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "IncidentPostmortemActionItem" WHERE "_id" = $1"#,
    )
    .bind(item)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(item_status, "Done");
    let feed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(
        feed,
        ["\u{2705} The action item **Alert on pool usage** is done: its pull request #41 merged."]
    );

    // Closed already, a redelivery finds nothing open to record.
    let outcome = h.event("pull_request", &closed_event(41, true)).await?;
    assert_eq!(
        (outcome.handled, outcome.outcome.as_str()),
        (false, "no-fix-pull-request")
    );
    Ok(())
}

#[tokio::test]
async fn new_commits_and_finished_ci_are_recorded_as_github_says_them() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let (run_id, id) = h.fix_with_pull_request("FixException", None, 41).await?;
    sqlx::query(r#"UPDATE "AIAgentTaskPullRequest" SET "nextSyncAt" = now() + interval '1 day' WHERE "_id" = $1"#)
        .bind(id)
        .execute(&h.pool)
        .await?;
    let before = Utc::now();
    let synchronized = delivered(
        "octo",
        json!({ "action": "synchronize", "pull_request": { "number": 41 } }),
    );
    let outcome = h.event("pull_request", &synchronized).await?;
    assert_eq!(
        (outcome.handled, outcome.outcome.as_str()),
        (true, "fix-pull-request-due-for-read")
    );
    let (state, _, _, next_read_at) = h.pull_request_row(id).await?;
    assert_eq!(state, "open");
    assert!(next_read_at.is_some_and(|at| at < before + Duration::hours(1)));
    // Somebody else's pull request is none of OneUptime's to follow.
    let mut another = synchronized.clone();
    another["pull_request"]["number"] = json!(99);
    assert_eq!(
        h.event("pull_request", &another).await?.outcome,
        "no-fix-pull-request"
    );

    let suite = |sha: &str| {
        delivered(
            "octo",
            json!({
                "action": "completed",
                "check_suite": {
                    "head_sha": sha,
                    "pull_requests": [{ "number": 41, "head": { "sha": HEAD_SHA } }],
                },
            }),
        )
    };
    // GitHub may not be asked for its check runs: the next sweep reads its CI.
    let outcome = h.event("check_suite", &suite(HEAD_SHA)).await?;
    assert_eq!(outcome.outcome, "fix-pull-request-due-for-read");

    *h.github.check_runs.lock() = Some(vec![
        json!({ "status": "completed", "conclusion": "success" }),
        json!({ "status": "completed", "conclusion": "failure" }),
    ]);
    let outcome = h.event("check_suite", &suite(HEAD_SHA)).await?;
    assert_eq!(
        (outcome.handled, outcome.outcome.as_str()),
        (true, "fix-pull-request-ci-read")
    );
    let (state, _, ci, next_read_at) = h.pull_request_row(id).await?;
    assert_eq!((state.as_str(), ci.as_deref()), ("open", Some("Red")));
    // The installation's pull request webhooks arrive (the first event said so), so it is
    // read again a day later.
    assert!(next_read_at.is_some_and(|at| at > Utc::now() + Duration::hours(23)));
    let line: Option<Value> = sqlx::query_scalar(
        r#"SELECT "resultSummary" FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "eventType" = 'ProgressLog'"#,
    )
    .bind(Uuid::parse_str(&run_id)?)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(
        line.unwrap_or_default()["message"],
        json!("CI on the fix PR: Red (1/2 checks failed)")
    );

    // A suite on another commit than the pull request's head says nothing of it.
    let outcome = h.event("check_suite", &suite(MERGE_COMMIT)).await?;
    assert_eq!(outcome.outcome, "not-tracked");
    let mut requested = suite(HEAD_SHA);
    requested["action"] = json!("requested");
    assert_eq!(
        h.event("check_suite", &requested).await?.outcome,
        "not-tracked"
    );
    Ok(())
}

/// A workflow run `id` that failed on the commit `sha` of the fix's branch: GitHub lists no
/// pull request of one a push started.
fn failed_workflow(id: i64, sha: &str) -> Value {
    delivered(
        "octo",
        json!({
            "action": "completed",
            "workflow_run": {
                "id": id,
                "name": "CI",
                "status": "completed",
                "conclusion": "failure",
                "head_sha": sha,
                "head_branch": "oneuptime/fix-1",
                "pull_requests": [],
            },
        }),
    )
}

/// A check run `id` of the App `app` that failed on pull request 41.
fn failed_check(id: i64, app: &str) -> Value {
    delivered(
        "octo",
        json!({
            "action": "completed",
            "check_run": {
                "id": id,
                "name": "lint",
                "status": "completed",
                "conclusion": "failure",
                "head_sha": HEAD_SHA,
                "app": { "slug": app },
                "output": { "title": "2 problems", "summary": "src/checkout.ts" },
                "check_suite": { "head_branch": "oneuptime/fix-1" },
                "pull_requests": [{ "number": 41, "head": { "sha": HEAD_SHA } }],
            },
        }),
    )
}

#[tokio::test]
async fn a_failed_workflow_on_an_ai_pull_request_is_repaired_on_its_branch() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "Project" SET "enableInsightFixTasks" = true WHERE "_id" = $1"#)
        .bind(h.project_id)
        .execute(&h.pool)
        .await?;
    let (fix_run, pull_request) = h.fix_with_pull_request("FixException", None, 41).await?;
    let incident = h.incident().await?;
    sqlx::query(
        r#"UPDATE "AIAgentTaskPullRequest" SET "carriedIncidentIds" = $2 WHERE "_id" = $1"#,
    )
    .bind(pull_request)
    .bind(json!([incident]))
    .execute(&h.pool)
    .await?;
    let failing = |id: i64, name: &str, app: &str| {
        json!({ "id": id, "name": name, "status": "completed", "conclusion": "failure",
                "head_sha": HEAD_SHA, "app": { "slug": app },
                "output": { "title": "Types", "summary": "1 error" } })
    };
    *h.github.check_runs.lock() = Some(vec![
        failing(501, "unit", "github-actions"),
        failing(502, "types", "github-actions"),
        failing(503, "OneUptime review", SLUG),
        json!({ "id": 504, "name": "lint", "status": "completed", "conclusion": "success" }),
    ]);
    h.github.jobs.lock().insert(
        "900".to_string(),
        vec![json!({
            "id": 501, "name": "unit", "status": "completed", "conclusion": "failure",
            "steps": [{ "name": "Checkout", "conclusion": "success" },
                      { "name": "Run npm test", "conclusion": "failure" }],
        })],
    );
    let token = ["npm", "abcdefghijklmnopqrstuvwxyz"].join("_");
    h.github.logs.lock().insert(
        "501".to_string(),
        format!("\u{1b}[31mFAIL\u{1b}[0m src/checkout.test.ts\nusing ({token})\nExpected: 2\nReceived: 3\n"),
    );
    h.github.annotations.lock().insert(
        "502".to_string(),
        json!([{ "path": "src/checkout.ts", "start_line": 12, "annotation_level": "failure",
                 "title": "TS2322", "message": "Type 'string' is not assignable." }]),
    );

    let outcome = h
        .event("workflow_run", &failed_workflow(900, HEAD_SHA))
        .await?;
    assert_eq!(
        (outcome.handled, outcome.outcome.as_str()),
        (true, "ci-repair-enqueued")
    );
    let repair = outcome.ai_run_id.ok_or("no run")?;
    let row: Value =
        sqlx::query_scalar(r#"SELECT to_jsonb(run) FROM "AIRun" run WHERE "_id" = $1"#)
            .bind(repair)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(row["status"], json!("Queued"));
    assert_eq!(row["codeFixTaskType"], json!("GitHubPullRequestRevision"));
    assert_eq!(row["codeRepositoryId"], json!(h.repository_id));
    // Read by no one the pull request is hidden from.
    assert_eq!(row["carriedIncidentIds"], json!([incident]));
    let github = &row["taskContext"]["github"];
    for (key, value) in [
        ("commandType", json!("Revise")),
        ("pullRequestNumber", json!(41)),
        ("pullRequestHeadRefName", json!("oneuptime/fix-1")),
        ("isPullRequestFromFork", json!(false)),
        ("installationId", json!(INSTALLATION.to_string())),
        ("webhookDeliveryId", json!("delivery-1")),
        (
            "instruction",
            json!("Automated CI repair (attempt 1 of 2): fix the failing CI check(s): unit, types, CI."),
        ),
    ] {
        assert_eq!(github[key], value, "{key}: {github}");
    }
    let told = &row["taskContext"]["ciFailureAutoRepair"];
    for (key, value) in [
        ("pullRequestRecordId", json!(pull_request)),
        ("originatingAiRunId", json!(fix_run)),
        ("headSha", json!(HEAD_SHA)),
        ("attemptNumber", json!(1)),
        ("maxAttempts", json!(2)),
        ("triggerSource", json!("github_workflow_run")),
        ("failingCheckNames", json!(["unit", "types", "CI"])),
    ] {
        assert_eq!(told[key], value, "{key}: {told}");
    }
    let summary = told["failureSummary"].as_str().unwrap_or_default();
    for said in [
        "### Job: unit\nConclusion: failure\nFailed step(s): Run npm test\nLog tail:\n```text\nFAIL src/checkout.test.ts\n",
        "Expected: 2\nReceived: 3",
        "### Check: types\nConclusion: failure\nTitle: Types\nSummary:\n1 error\nAnnotations:\n- [failure] src/checkout.ts:12 (TS2322): Type 'string' is not assignable.",
    ] {
        assert!(summary.contains(said), "{said:?} in {summary}");
    }
    // What the log printed of a secret is not kept, nor is OneUptime's own check.
    assert!(!summary.contains(&token), "{summary}");
    assert!(!summary.contains("OneUptime review"), "{summary}");
    // The log is fetched from where GitHub keeps it without the App's token, and once.
    let fetched: Vec<bool> = h
        .github
        .seen()
        .into_iter()
        .filter(|seen| seen.path == "/signed-logs/501")
        .map(|seen| seen.is_authorized)
        .collect();
    assert_eq!(fetched, vec![false]);
    let lines: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "resultSummary" FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "eventType" = 'ProgressLog'"#,
    )
    .bind(Uuid::parse_str(&fix_run)?)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(
        lines,
        vec![json!({
            "message": "CI check(s) failed (unit, types, CI). Queued automatic CI repair attempt 1 of 2.",
            "severity": "Warning",
        })]
    );
    let events = h.told.0.lock().clone();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, "pr.ci_failed");
    assert_eq!(events[0].pull_request_number, Some(41));
    assert_eq!(events[0].details["aiRunId"], json!(repair));
    assert_eq!(events[0].details["attemptNumber"], json!(1));

    // The same commit's other webhooks start nothing more: not while it is repaired, nor after.
    let again = h.event("check_run", &failed_check(502, "ci")).await?;
    assert_eq!(again.outcome, "ci-repair-active-run-exists");
    let end = r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "codeFixTaskType" = 'GitHubPullRequestRevision'"#;
    sqlx::query(end).execute(&h.pool).await?;
    let again = h.event("check_run", &failed_check(502, "ci")).await?;
    assert_eq!(again.outcome, "ci-repair-already-attempted-commit");
    // The repair's own commit failing too gets the second and last one.
    let second = h
        .event("workflow_run", &failed_workflow(901, MERGE_COMMIT))
        .await?;
    assert_eq!(second.outcome, "ci-repair-enqueued");
    sqlx::query(end).execute(&h.pool).await?;
    let third = h
        .event("workflow_run", &failed_workflow(902, &"9".repeat(40)))
        .await?;
    assert_eq!(
        (third.handled, third.outcome.as_str()),
        (false, "ci-repair-max-attempts-reached")
    );
    let events = h.told.0.lock().clone();
    assert_eq!(events.len(), 3);
    assert!(events[2].details.get("aiRunId").is_none());
    assert_eq!(events[2].details["attemptNumber"], json!(2));
    Ok(())
}

#[tokio::test]
async fn a_failing_check_starts_no_repair_nobody_asked_for() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let check = failed_check(502, "ci");
    let outcome = h.event("check_run", &check).await?;
    assert_eq!(
        (outcome.handled, outcome.outcome.as_str()),
        (false, "ci-repair-no-matching-pr")
    );
    let (run_id, _) = h.fix_with_pull_request("FixException", None, 41).await?;
    let set = |sql: &'static str| sqlx::query(sql).execute(&h.pool);
    // The project asked for no automatic fixes; a regression test fails by design; a project
    // or a repository with AI's fixes off has them off.
    for (change, said) in [
        (r#"SELECT 1"#, "ci-repair-not-opted-in"),
        (
            r#"UPDATE "AIRun" SET "codeFixTaskType" = 'WriteRegressionTest'"#,
            "ci-repair-not-opted-in",
        ),
        (
            r#"UPDATE "Project" SET "enableAutomaticIncidentRemediation" = true"#,
            "ci-repair-expected-failure-task-type",
        ),
        (
            r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 0"#,
            "ci-repair-repository-disabled",
        ),
        (
            r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = NULL, "isGitHubCommandsEnabled" = false"#,
            "ci-repair-repository-disabled",
        ),
        (
            r#"UPDATE "Project" SET "enableAi" = false"#,
            "ci-repair-project-ai-disabled",
        ),
    ] {
        set(change).await?;
        assert_eq!(
            h.event("check_run", &check).await?.outcome,
            said,
            "{change}"
        );
    }
    set(r#"UPDATE "Project" SET "enableAi" = true"#).await?;
    set(r#"UPDATE "CodeRepository" SET "isGitHubCommandsEnabled" = true"#).await?;
    // OneUptime's own check, and one that passed, are no failure to repair.
    assert_eq!(
        h.event("check_run", &failed_check(503, SLUG))
            .await?
            .outcome,
        "ci-repair-self-check-ignored"
    );
    let mut passed = check.clone();
    passed["check_run"]["conclusion"] = json!("cancelled");
    assert_eq!(
        h.event("check_run", &passed).await?.outcome,
        "ci-repair-not-failing"
    );
    let told = h.told.0.lock().len();
    assert_eq!((h.runs().await?.len(), told), (1, 0));

    // One asked for on GitHub is repaired though the project asked for none - told what the
    // webhook said, as GitHub may not be asked for its checks here.
    set(r#"UPDATE "Project" SET "enableAutomaticIncidentRemediation" = false"#).await?;
    set(r#"UPDATE "AIRun" SET "codeFixTaskType" = 'GitHubIssueFix'"#).await?;
    let outcome = h.event("check_run", &check).await?;
    assert_eq!(outcome.outcome, "ci-repair-enqueued");
    let context: Value =
        sqlx::query_scalar(r#"SELECT "taskContext" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(outcome.ai_run_id)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(
        context["ciFailureAutoRepair"]["failureSummary"],
        json!("### Check: lint\nConclusion: failure\nTitle: 2 problems\nSummary:\nsrc/checkout.ts")
    );
    assert_eq!(
        context["ciFailureAutoRepair"]["originatingAiRunId"],
        json!(run_id)
    );
    Ok(())
}

#[tokio::test]
async fn a_server_without_a_github_app_answers_nothing() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let without = CodeWebhooks::new(
        h.pool.clone(),
        Arc::clone(&h.service),
        Arc::clone(&h.cache) as Arc<dyn CacheBackend>,
        DASHBOARD,
    );
    let outcome = without
        .handle_github_event(
            "issue_comment",
            None,
            &issue_comment("octo", 42, "@oneuptime-ai implement this"),
        )
        .await?;
    assert_eq!(
        (outcome.handled, outcome.outcome.as_str()),
        (false, "no-app-slug")
    );
    assert_eq!(without.app_slug().await, None);
    assert!(h.github.seen().is_empty());
    assert!(h.runs().await?.is_empty());
    Ok(())
}

/// The production review a run's task keeps, `taskContext.productionReview`.
async fn production_review_of(pool: &PgPool, run_id: Uuid) -> Result<Value, sqlx::Error> {
    let context: Option<Value> =
        sqlx::query_scalar(r#"SELECT "taskContext" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    Ok(context
        .and_then(|context| context.get("productionReview").cloned())
        .unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_production_review_is_asked_in_the_thread_and_by_a_pull_request_that_changed(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let webhooks = h
        .webhooks
        .clone()
        .with_production_reviews(ProductionReviewQueue::new(
            h.pool.clone(),
            Semaphore::in_process(),
        ));
    h.github.pull_request(5, "open", "fix-race", "acme/web");
    h.github.pull_request(6, "closed", "old-branch", "acme/web");

    // Asked in a pull request's thread by someone who can write: queued now, its review the
    // answer, and the ask seen with eyes alone.
    let asked = webhooks
        .handle_github_event(
            "issue_comment",
            Some("delivery-1"),
            &pull_request_comment("octo", 5, "@oneuptime-ai production review"),
        )
        .await?;
    assert_eq!(
        (asked.handled, asked.outcome.as_str()),
        (true, "production-review-queued")
    );
    let runs = h.runs().await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let review = &runs[0];
    assert_eq!(Some(review.id), asked.ai_run_id);
    assert_eq!(
        (review.status.as_str(), review.task_type.as_deref()),
        ("Queued", Some("GitHubPullRequestProductionReview"))
    );
    assert_eq!(review.repository_id, Some(h.repository_id));
    assert_eq!(review.github["pullRequestNumber"], json!(5));
    assert_eq!(
        review.github["installationId"],
        json!(INSTALLATION.to_string())
    );
    let kept = production_review_of(&h.pool, review.id).await?;
    assert_eq!(
        (
            &kept["trigger"],
            &kept["headSha"],
            &kept["isAuthorTrusted"],
            &kept["requestedByLogin"],
            &kept["requestNumber"],
        ),
        (
            &json!("GitHubCommand"),
            &json!(HEAD_SHA),
            &json!(true),
            &json!("octo"),
            &json!(1),
        )
    );
    assert!(h.github.comments().is_empty(), "{:?}", h.github.comments());
    assert_eq!(
        h.github.reactions(),
        ["/repos/acme/web/issues/comments/777/reactions eyes"]
    );

    // A closed one: said so, and nothing asked.
    h.github.forget();
    let closed = webhooks
        .handle_github_event(
            "issue_comment",
            Some("delivery-1"),
            &pull_request_comment("octo", 6, "@oneuptime-ai production review"),
        )
        .await?;
    assert_eq!(
        (closed.handled, closed.outcome.as_str()),
        (true, "pull-request-not-open")
    );
    let comments = h.github.comments();
    assert_eq!(comments.len(), 1, "{comments:?}");
    assert!(
        comments[0].1.contains(
            "> This pull request is already closed, so there is nothing for me to review."
        ),
        "{comments:?}"
    );
    assert_eq!(h.runs().await?.len(), 1);

    // A pull request that opened in a repository with Production Review off is not reviewed
    // on its own; with it on, it is - its author and whoever pushed can write - and a push asks
    // again for the same task.
    let opened = |action: &str, number: i64, sender: &str| {
        delivered(
            sender,
            json!({
                "action": action,
                "pull_request": {
                    "number": number,
                    "state": "open",
                    "draft": false,
                    "title": "Faster checkout",
                    "user": { "login": "octo", "type": "User" },
                    "head": { "ref": "faster", "sha": HEAD_SHA, "repo": { "full_name": "acme/web" } },
                    "base": { "ref": "main" },
                },
            }),
        )
    };
    let off = webhooks
        .handle_github_event(
            "pull_request",
            Some("delivery-1"),
            &opened("opened", 7, "octo"),
        )
        .await?;
    assert_eq!(
        (off.handled, off.outcome.as_str()),
        (false, "production-review-off")
    );
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "isProductionReviewEnabled" = true WHERE "_id" = $1"#,
    )
    .bind(h.repository_id)
    .execute(&h.pool)
    .await?;
    let on = webhooks
        .handle_github_event(
            "pull_request",
            Some("delivery-1"),
            &opened("opened", 7, "octo"),
        )
        .await?;
    assert_eq!((on.handled, on.outcome.as_str()), (true, "queued"));
    let pushed = webhooks
        .handle_github_event(
            "pull_request",
            Some("delivery-1"),
            &opened("synchronize", 7, "maintainer"),
        )
        .await?;
    assert_eq!((pushed.handled, pushed.ai_run_id), (true, on.ai_run_id));
    let runs = h.runs().await?;
    assert_eq!(runs.len(), 2, "{runs:?}");
    let kept = production_review_of(&h.pool, on.ai_run_id.ok_or("no review")?).await?;
    assert_eq!(
        (
            &kept["trigger"],
            &kept["requestNumber"],
            &kept["requestedByLogin"]
        ),
        (
            &json!("PullRequestChanged"),
            &json!(2),
            &json!("maintainer")
        )
    );
    // Pushed by someone who cannot write: not reviewed on its own.
    let by_reader = webhooks
        .handle_github_event(
            "pull_request",
            Some("delivery-1"),
            &opened("synchronize", 7, "reader"),
        )
        .await?;
    assert_eq!(
        (by_reader.handled, by_reader.outcome.as_str()),
        (false, "sender-cannot-write")
    );
    // Nothing was said in any thread for any of it.
    assert_eq!(h.github.comments().len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_ai_pull_request_s_close_is_recorded_and_it_is_not_reviewed() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let webhooks = h
        .webhooks
        .clone()
        .with_production_reviews(ProductionReviewQueue::new(
            h.pool.clone(),
            Semaphore::in_process(),
        ));
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "isProductionReviewEnabled" = true WHERE "_id" = $1"#,
    )
    .bind(h.repository_id)
    .execute(&h.pool)
    .await?;
    let exception = h.exception().await?;
    let (_, pull_request) = h
        .fix_with_pull_request("FixException", Some(exception), 31)
        .await?;
    let closed = webhooks
        .handle_github_event(
            "pull_request",
            Some("delivery-1"),
            &delivered(
                "octo",
                json!({
                    "action": "closed",
                    "pull_request": {
                        "number": 31,
                        "state": "closed",
                        "merged": false,
                        "user": { "login": "octo", "type": "User" },
                        "head": { "ref": "oneuptime/fix-1", "sha": HEAD_SHA, "repo": { "full_name": "acme/web" } },
                    },
                }),
            ),
        )
        .await?;
    // The review does nothing with a closed pull request, so what the delivery recorded is
    // what it says.
    assert_eq!(
        (closed.handled, closed.outcome.as_str()),
        (true, "fix-pull-request-closed")
    );
    assert_eq!(h.pull_request_row(pull_request).await?.0, "closed");
    let reviews: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "codeFixTaskType" = 'GitHubPullRequestProductionReview'"#,
    )
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(reviews, 0);
    Ok(())
}
