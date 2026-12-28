//! What Code does with GitLab's, Forgejo's and Gitea's webhooks
//! (`ou_ai::code_webhooks::code_host`, Node's `CodeHostWebhookHandler`), and how the runs they
//! start answer their conversations, against a GitLab and a Forgejo on this machine, over
//! OneUptime's tables on live PostgreSQL. Each test checks what the server was asked - the
//! comments a person reads - and the rows written.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::Utc;
use ou_ai::code_fix::code_host_run_reply::CodeHostRunOutcomeSweep;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_webhooks::code_host::{CodeHostDelivery, CodeHostProvider};
use ou_ai::code_webhooks::{CodeWebhooks, WebhookOutcome};
use ou_ai::production_review::queue::ProductionReviewQueue;
use ou_ai::store::{AiPipelineStore, AiRunRecord, PgAiPipelinesStore, PullRequestRecord};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_code_host::hosts::http::UnguardedTransportForTests;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::code_webhooks_github::{provider_and_rules, started_by_a_rule};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Where the Dashboard is.
const DASHBOARD: &str = "https://oneuptime.test/dashboard";

/// The account the connection's token acts as.
const ACCOUNT: &str = "oneuptime-acme";

/// The token the servers here take, built when the test runs.
fn host_token() -> String {
    ["glpat", "webhooks", "token", "1357"].join("-")
}

/// One request the server was sent.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    body: Value,
}

fn answer(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(body),
    )
        .into_response()
}

/// A GitLab and a Forgejo on one port: project 101 and repository `acme/api`, their members,
/// and the comments they are sent.
#[derive(Clone, Default)]
struct FakeCodeHost {
    seen: Arc<Mutex<Vec<Seen>>>,
    /// `number` -> the merge request, as GitLab answers it.
    merge_requests: Arc<Mutex<HashMap<String, Value>>>,
    /// `number` -> the pull request, as Forgejo answers it.
    pull_requests: Arc<Mutex<HashMap<String, Value>>>,
    /// Whether Forgejo says what a user may do (it does to administrators only).
    hides_permissions: Arc<Mutex<bool>>,
    /// Whether what a user may do is answered with a failure just now.
    fails_permissions: Arc<Mutex<bool>>,
    /// Whether the acknowledgements are gone: editing one answers 404.
    lost_comments: Arc<Mutex<bool>>,
}

impl FakeCodeHost {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().clone()
    }

    fn forget(&self) {
        self.seen.lock().clear();
    }

    /// What was written to the server, as `METHOD path` and the words.
    fn written(&self) -> Vec<(String, String)> {
        self.seen()
            .into_iter()
            .filter(|seen| seen.method != "GET")
            .map(|seen| {
                (
                    format!("{} {}", seen.method, seen.path),
                    seen.body["body"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    fn answer(&self, method: &Method, path: &str) -> Response {
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let written = self
            .seen()
            .iter()
            .filter(|seen| seen.method == "POST")
            .count();
        let asks_permission = ["members", "collaborators"]
            .iter()
            .any(|asked| segments.contains(asked));
        if asks_permission && *self.fails_permissions.lock() {
            return answer(502, json!({ "message": "Bad Gateway" }));
        }
        match (method.as_str(), segments.as_slice()) {
            ("GET", ["api", "v4", "projects", "101", "members", "all", id]) => match *id {
                "4" => answer(
                    200,
                    json!({ "id": 4, "username": "octo", "access_level": 30, "state": "active" }),
                ),
                "5" => answer(
                    200,
                    json!({ "id": 5, "username": "guest", "access_level": 20, "state": "active" }),
                ),
                "6" => answer(
                    200,
                    json!({ "id": 6, "username": "blocked", "access_level": 40, "state": "blocked" }),
                ),
                _ => answer(404, json!({ "message": "404 Not found" })),
            },
            ("GET", ["api", "v4", "projects", "101", "merge_requests", iid]) => {
                match self.merge_requests.lock().get(*iid) {
                    Some(merge_request) => answer(200, merge_request.clone()),
                    None => answer(404, json!({ "message": "404 Not found" })),
                }
            }
            ("POST", ["api", "v4", "projects", "101", "merge_requests" | "issues", _, "notes"]) => {
                answer(201, json!({ "id": 9_000 + written }))
            }
            (
                "PUT",
                ["api", "v4", "projects", "101", "merge_requests" | "issues", _, "notes", id],
            ) => {
                if *self.lost_comments.lock() {
                    return answer(404, json!({ "message": "404 Not found" }));
                }
                answer(200, json!({ "id": id.parse::<i64>().unwrap_or_default() }))
            }
            (
                "GET",
                ["api", "v1", "repos", "acme", "api", "collaborators", login, "permission"],
            ) => {
                if *self.hides_permissions.lock() {
                    return answer(403, json!({ "message": "Only admins can query" }));
                }
                match *login {
                    "octo" => answer(200, json!({ "permission": "write" })),
                    "guest" => answer(200, json!({ "permission": "read" })),
                    _ => answer(404, json!({ "message": "user does not exist" })),
                }
            }
            ("GET", ["api", "v1", "repos", "acme", "api", "pulls", number]) => {
                match self.pull_requests.lock().get(*number) {
                    Some(pull_request) => answer(200, pull_request.clone()),
                    None => answer(404, json!({ "message": "404 Not found" })),
                }
            }
            ("GET", ["api", "v1", "repos", "acme", "api", "commits", _, "status"]) => {
                answer(200, json!({ "statuses": [{ "status": "success" }] }))
            }
            ("POST", ["api", "v1", "repos", "acme", "api", "issues", _, "comments"]) => answer(
                201,
                json!({ "id": 9_000 + written, "html_url": "https://code.test/c" }),
            ),
            ("PATCH", ["api", "v1", "repos", "acme", "api", "issues", "comments", id]) => {
                answer(200, json!({ "id": id.parse::<i64>().unwrap_or_default() }))
            }
            _ => answer(404, json!({ "message": "404 Not found" })),
        }
    }

    async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
        async fn host(
            State(host): State<FakeCodeHost>,
            method: Method,
            uri: Uri,
            headers: HeaderMap,
            body: Bytes,
        ) -> Response {
            host.seen.lock().push(Seen {
                method: method.to_string(),
                path: uri.path().to_string(),
                body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            });
            let header = |name: &str| {
                headers
                    .get(name)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string()
            };
            let is_taken = header("private-token") == host_token()
                || header("authorization") == format!("token {}", host_token());
            if !is_taken {
                return answer(401, json!({ "message": "401 Unauthorized" }));
            }
            host.answer(&method, uri.path())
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

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    store: PgAiPipelinesStore,
    host: FakeCodeHost,
    webhooks: CodeWebhooks,
    sweep: CodeHostRunOutcomeSweep,
    project_id: Uuid,
    gitlab: Uuid,
    forgejo: Uuid,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ["code", "host", "webhooks"].join("-"),
            ..PgServiceConfig::default()
        },
    ));
    let host = FakeCodeHost::default();
    let host_url = host.serve().await?;
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
    )
    .bind(project_id)
    .bind(format!("shop-{project_id}"))
    .execute(&pool)
    .await?;
    let mut repositories = Vec::new();
    for provider in ["GitLab", "Forgejo"] {
        repositories.push(repository(&pool, &service, project_id, provider, &host_url).await?);
    }
    let code_hosts = CodeHosts::new(Arc::clone(&service), Arc::new(UnguardedTransportForTests));
    let webhooks = CodeWebhooks::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)) as Arc<dyn CacheBackend>,
        DASHBOARD,
    )
    .with_code_hosts(code_hosts.clone());
    Ok(Some(Harness {
        _db: db,
        store: PgAiPipelinesStore::with_service(pool.clone(), service),
        sweep: CodeHostRunOutcomeSweep::new(pool.clone(), code_hosts, DASHBOARD),
        pool,
        host,
        webhooks,
        project_id,
        gitlab: repositories[0],
        forgejo: repositories[1],
    }))
}

/// The repository `acme/api` on `provider` at `host_url`, reached with a connection of its own.
async fn repository(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    provider: &str,
    host_url: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let connection_id = Uuid::new_v4();
    let row: Map<String, Value> = json!({
        "_id": connection_id.to_string(),
        "projectId": project_id.to_string(),
        "provider": provider,
        "hostUrl": host_url,
        "accountLogin": ACCOUNT,
        "credentials": json!({"token": host_token(), "username": ACCOUNT}).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let table =
        ou_db_pg::metadata::find_table("CodeRepositoryConnection").ok_or("no connection table")?;
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId") VALUES ($1, 1, $2, 'api', $3, $4, 'acme', 'api', $5, $6, $7)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("api-{id}"))
    .bind(provider)
    .bind(connection_id)
    .bind(format!("{host_url}/acme/api"))
    .bind((provider == "GitLab").then_some("101"))
    .execute(pool)
    .await?;
    Ok(id)
}

/// A merge request of GitLab's: open, from a branch of project `source`.
fn merge_request(iid: i64, state: &str, source: i64) -> Value {
    json!({
        "iid": iid,
        "title": "Fix the race",
        "state": state,
        "web_url": format!("https://gitlab.test/acme/api/-/merge_requests/{iid}"),
        "source_project_id": source,
        "target_project_id": 101,
        "source_branch": "fix-race",
        "target_branch": "main",
        "sha": "0a1b2c3d",
        "author": { "id": 4, "username": "octo" },
        "head_pipeline": { "status": "success" },
    })
}

/// A note by user `id` `login` on merge request or issue `iid`.
fn note(id: i64, login: &str, on: &str, iid: i64, words: &str) -> Value {
    let conversation = json!({
        "iid": iid,
        "title": "Fix the race",
        "url": format!("https://gitlab.test/acme/api/-/{on}/{iid}"),
    });
    json!({
        "object_kind": "note",
        "user": { "id": id, "username": login },
        "object_attributes": {
            "id": 77,
            "note": words,
            "noteable_type": if on == "issues" { "Issue" } else { "MergeRequest" },
        },
        "issue": conversation,
        "merge_request": conversation,
    })
}

/// A run, as its row has it.
#[derive(Debug)]
struct RunRow {
    id: Uuid,
    status: String,
    task_type: Option<String>,
    title: Option<String>,
    task_number: Option<i32>,
    context: Value,
}

impl Harness {
    async fn event(
        &self,
        provider: CodeHostProvider,
        event: &str,
        payload: &Value,
    ) -> Result<WebhookOutcome, ou_ai::AiError> {
        self.webhooks
            .handle_code_host_event(CodeHostDelivery {
                provider,
                repository_id: match provider {
                    CodeHostProvider::GitLab => self.gitlab,
                    CodeHostProvider::Forgejo | CodeHostProvider::Gitea => self.forgejo,
                },
                event,
                delivery_id: Some("delivery-1"),
                payload,
            })
            .await
    }

    async fn on_gitlab(&self, payload: &Value) -> Result<WebhookOutcome, ou_ai::AiError> {
        self.event(CodeHostProvider::GitLab, "Note Hook", payload)
            .await
    }

    async fn runs(&self) -> Result<Vec<RunRow>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "status", "codeFixTaskType", "title", "taskNumber", "taskContext" FROM "AIRun" WHERE "projectId" = $1 ORDER BY "createdAt" ASC"#,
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
                    title: row.try_get("title")?,
                    task_number: row.try_get("taskNumber")?,
                    context: row
                        .try_get::<Option<Value>, _>("taskContext")?
                        .unwrap_or_default(),
                })
            })
            .collect()
    }

    /// Ends `run` as a Runner would: `status`, with what the AI said.
    async fn end(&self, run: Uuid, status: &str, words: &str) -> TestResult {
        sqlx::query(
            r#"UPDATE "AIRun" SET "status" = $2, "completedAt" = now(), "taskOutcome" = $3 WHERE "_id" = $1"#,
        )
        .bind(run)
        .bind(status)
        .bind(json!({ "summary": words }))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The pull request `number` `run` opened in `repository`, recorded as its opener does.
    async fn opened(
        &self,
        run: Uuid,
        repository: Uuid,
        number: i32,
        branch: &str,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let mut pull_request = PullRequestRecord::new_open(
            Uuid::new_v4().to_string(),
            self.project_id.to_string(),
            "Fix the checkout",
        );
        pull_request.ai_run_id = Some(run.to_string());
        pull_request.code_repository_id = Some(repository.to_string());
        pull_request.pull_request_url = Some(format!("https://host.test/{number}"));
        pull_request.pull_request_number = Some(number);
        pull_request.head_ref_name = Some(branch.to_string());
        let (recorded, _) = self.store.record_opened_pull_request(pull_request).await?;
        Ok(Uuid::parse_str(&recorded.id)?)
    }

    async fn pull_request_row(
        &self,
        id: Uuid,
    ) -> Result<(String, Option<String>, Option<String>), sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "pullRequestState", "mergeCommitSha", "ciStatus" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }
}

#[tokio::test]
async fn a_merge_request_comment_starts_a_request_in_code_and_is_answered_when_it_ends(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.host
        .merge_requests
        .lock()
        .insert("12".to_string(), merge_request(12, "opened", 101));
    let asked = note(
        4,
        "octo",
        "merge_requests",
        12,
        "@oneuptime revise this: back off",
    );
    let outcome = h.on_gitlab(&asked).await?;
    assert_eq!(
        (outcome.handled, outcome.outcome.as_str()),
        (true, "queued")
    );

    let runs = h.runs().await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = &runs[0];
    assert_eq!(Some(run.id), outcome.ai_run_id);
    assert_eq!(run.status, "Queued");
    assert_eq!(run.task_type.as_deref(), Some("CodeRequest"));
    assert_eq!(run.title.as_deref(), Some("GitLab !12: Fix the race"));
    assert_eq!(run.task_number, Some(1));
    let request = &run.context["request"];
    assert_eq!(
        request["message"],
        json!("Revise GitLab merge request !12: Fix the race.\n\nRequested changes:\nrevise this: back off")
    );
    assert_eq!(request["baseBranch"], json!("fix-race"));
    assert_eq!(
        request["context"][0]["url"],
        json!("https://gitlab.test/acme/api/-/merge_requests/12")
    );
    let command = &run.context["codeHostCommand"];
    assert_eq!(command["pullRequestNumber"], json!(12));
    assert_eq!(command["triggeredByLogin"], json!("octo"));
    assert_eq!(command["acknowledgementCommentId"], json!(9001));

    let written = h.host.written();
    assert_eq!(written.len(), 1, "{written:?}");
    assert_eq!(
        written[0].0,
        "POST /api/v4/projects/101/merge_requests/12/notes"
    );
    assert!(
        written[0].1.starts_with(
            "\u{1f916} **On it** \u{2014} revising this merge request.\n\nYou asked:\n> revise this: back off"
        ),
        "{written:?}"
    );
    assert!(written[0].1.contains(&format!(
        "{DASHBOARD}/{}/code/tasks/{}",
        h.project_id, run.id
    )));

    // Asked again while it works: told so, and no second run. Another command of the same
    // conversation is another piece of work.
    h.host.forget();
    assert_eq!(h.on_gitlab(&asked).await?.outcome, "refused");
    assert!(h.host.written()[0]
        .1
        .contains("> I am already working on this"));
    assert_eq!(
        h.on_gitlab(&note(4, "octo", "merge_requests", 12, "@oneuptime review"))
            .await?
            .outcome,
        "queued"
    );
    assert_eq!(h.runs().await?.len(), 2);

    // The run ends with a merge request: its acknowledgement is edited into how it went,
    // once.
    h.opened(run.id, h.gitlab, 41, "oneuptime/fix-1").await?;
    h.end(run.id, "Completed", "Added a back-off.").await?;
    h.host.forget();
    let report = h.sweep.sweep_once(Utc::now(), &|| true).await?;
    assert_eq!((report.answered, report.deferred, report.failed), (1, 0, 0));
    let written = h.host.written();
    assert_eq!(
        written[0].0,
        "PUT /api/v4/projects/101/merge_requests/12/notes/9001"
    );
    assert!(
        written[0].1.starts_with(
            "\u{2705} **Done** \u{2014} revising this merge request.\n\nOpened !41 \u{2014} https://host.test/41\n\n> Added a back-off.\n"
        ),
        "{written:?}"
    );
    let report = h.sweep.sweep_once(Utc::now(), &|| true).await?;
    assert_eq!(report.handled(), 0);
    Ok(())
}

/// A revision of the merge request that an AI rule had opened runs on the LLM provider the rule
/// picked and reads the rule's notes. The issue of the same number is another matter.
#[tokio::test]
async fn a_revision_goes_on_with_the_ai_rule_behind_the_merge_request() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let fix = Uuid::new_v4();
    let run = AiRunRecord::new(
        fix.to_string(),
        h.project_id.to_string(),
        "CodeFix",
        "Completed",
    );
    h.store.create_run(run).await?;
    let (provider, rule) = started_by_a_rule(&h.pool, &fix.to_string()).await?;
    h.opened(fix, h.gitlab, 12, "fix-race").await?;
    h.host
        .merge_requests
        .lock()
        .insert("12".to_string(), merge_request(12, "opened", 101));

    let rules = (Some(provider), Some(json!([rule])));
    for (on, words, expected) in [
        ("merge_requests", "revise this: back off", rules),
        ("merge_requests", "review", (None, None)),
        ("issues", "implement this", (None, None)),
    ] {
        let asked = note(4, "octo", on, 12, &format!("@oneuptime {words}"));
        let outcome = h.on_gitlab(&asked).await?;
        assert_eq!(outcome.outcome, "queued", "{words}");
        let started = provider_and_rules(&h.pool, outcome.ai_run_id).await?;
        assert_eq!(started, expected, "{words}");
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_the_host_did_not_take_is_tried_again_and_a_lost_comment_is_replaced(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.on_gitlab(&note(4, "octo", "issues", 3, "@oneuptime implement this"))
        .await?;
    let run = h.runs().await?.remove(0);
    h.end(run.id, "NoFixFound", "Nothing is wrong.").await?;

    // Its connection cannot be used now: held back, not lost.
    sqlx::query(r#"UPDATE "CodeRepositoryConnection" SET "refusedAt" = now()"#)
        .execute(&h.pool)
        .await?;
    let report = h.sweep.sweep_once(Utc::now(), &|| true).await?;
    assert_eq!((report.answered, report.deferred), (0, 1));
    assert_eq!(
        h.sweep.sweep_once(Utc::now(), &|| true).await?.handled(),
        0,
        "not due a try yet"
    );
    sqlx::query(r#"UPDATE "CodeRepositoryConnection" SET "refusedAt" = NULL"#)
        .execute(&h.pool)
        .await?;

    // Its acknowledgement was deleted: the answer is a comment of its own.
    *h.host.lost_comments.lock() = true;
    h.host.forget();
    let later = Utc::now() + chrono::Duration::minutes(3);
    let report = h.sweep.sweep_once(later, &|| true).await?;
    assert_eq!((report.answered, report.deferred), (1, 0));
    let written = h.host.written();
    assert_eq!(written.len(), 2, "{written:?}");
    assert_eq!(written[1].0, "POST /api/v4/projects/101/issues/3/notes");
    assert!(written[1].1.contains("> Nothing is wrong."), "{written:?}");
    Ok(())
}

#[tokio::test]
async fn only_people_who_can_write_are_heard() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let words = "@oneuptime implement this";
    for (id, login, outcome) in [
        (5, "guest", "insufficient-permission"),
        (6, "blocked", "insufficient-permission"),
        (99, "stranger", "insufficient-permission"),
        (4, "project_101_bot_ab12", "bot-sender"),
        (4, ACCOUNT, "self-sender"),
    ] {
        h.host.forget();
        let answered = h.on_gitlab(&note(id, login, "issues", 3, words)).await?;
        assert_eq!(
            (answered.handled, answered.outcome.as_str()),
            (false, outcome),
            "{login}"
        );
        // Silence: an outsider cannot make OneUptime write in the repository.
        assert!(h.host.written().is_empty(), "{login}");
    }
    let mut system = note(4, "octo", "issues", 3, words);
    system["object_attributes"]["system"] = json!(true);
    assert_eq!(h.on_gitlab(&system).await?.outcome, "system-note");
    h.host.forget();
    assert_eq!(
        h.on_gitlab(&note(4, "octo", "issues", 3, "thanks!"))
            .await?
            .outcome,
        "no-mention"
    );
    assert!(h.host.seen().is_empty(), "nothing is asked for one");
    assert!(h.runs().await?.is_empty());
    Ok(())
}

/// A server that does not say just now who may write fails the event: nobody is taken for
/// somebody who may not, and it is handled when it is sent again.
#[tokio::test]
async fn an_event_is_handled_once_its_server_says_who_may_write() -> TestResult {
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
    .bind(h.gitlab)
    .execute(&h.pool)
    .await?;
    let words = "@oneuptime implement this";
    let on_forgejo = json!({
        "action": "created",
        "sender": { "id": 4, "login": "octo" },
        "issue": { "number": 8, "title": "Fix the race" },
        "comment": { "id": 55, "body": words, "user": { "login": "octo" } },
    });
    let events = [
        (
            CodeHostProvider::GitLab,
            "Note Hook",
            note(4, "octo", "issues", 3, words),
            "queued",
        ),
        (
            CodeHostProvider::GitLab,
            "Merge Request Hook",
            merge_request_event("open", 14, (4, "octo")),
            "production-review-queued",
        ),
        (
            CodeHostProvider::Forgejo,
            "issue_comment",
            on_forgejo,
            "queued",
        ),
    ];

    *h.host.fails_permissions.lock() = true;
    for (provider, event, payload, _) in &events {
        let failed = h.event(*provider, event, payload).await;
        assert!(
            matches!(failed, Err(ou_ai::AiError::ServiceUnavailable(_))),
            "{event}: {failed:?}"
        );
    }
    assert!(h.host.written().is_empty());
    assert!(h.runs().await?.is_empty());

    *h.host.fails_permissions.lock() = false;
    for (provider, event, payload, outcome) in &events {
        let handled = h.event(*provider, event, payload).await?;
        assert_eq!(handled.outcome, *outcome, "{event}");
    }
    Ok(())
}

#[tokio::test]
async fn a_forgejo_comment_is_answered_as_gitlabs_is() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.host.pull_requests.lock().insert(
        "7".to_string(),
        json!({
            "number": 7,
            "title": "Fix the race",
            "state": "open",
            "html_url": "https://code.test/acme/api/pulls/7",
            "user": { "id": 4, "login": "octo" },
            "head": { "ref": "fix-race", "sha": "0a1b2c3d", "repo": { "id": 9 } },
            "base": { "ref": "main", "repo": { "id": 5 } },
        }),
    );
    let comment = |login: &str, words: &str| {
        json!({
            "action": "created",
            "sender": { "id": 4, "login": login },
            "issue": { "number": 7, "title": "Fix the race", "pull_request": {} },
            "comment": { "id": 55, "body": words, "user": { "login": login } },
        })
    };
    // Its account is addressed by its own name too. The pull request is from a fork, whose
    // branch OneUptime cannot push to.
    let outcome = h
        .event(
            CodeHostProvider::Gitea,
            "issue_comment",
            &comment("octo", &format!("@{ACCOUNT} revise this")),
        )
        .await?;
    assert_eq!(outcome.outcome, "pull-request-from-fork");
    let written = h.host.written();
    assert_eq!(
        written[0].0,
        "POST /api/v1/repos/acme/api/issues/7/comments"
    );
    assert!(written[0]
        .1
        .contains("> This pull request comes from a fork"));

    let outcome = h
        .event(
            CodeHostProvider::Gitea,
            "issue_comment",
            &comment("octo", "@oneuptime review"),
        )
        .await?;
    assert_eq!(outcome.outcome, "queued");
    let run = h.runs().await?.remove(0);
    assert_eq!(run.title.as_deref(), Some("Gitea #7: Fix the race"));
    h.end(run.id, "Completed", "The lock is released twice.")
        .await?;
    h.host.forget();
    h.sweep.sweep_once(Utc::now(), &|| true).await?;
    let written = h.host.written();
    assert!(
        written[0]
            .0
            .starts_with("PATCH /api/v1/repos/acme/api/issues/comments/"),
        "{written:?}"
    );
    assert!(written[0].1.contains("> The lock is released twice."));

    // A server that will not say what a person may do is a no.
    *h.host.hides_permissions.lock() = true;
    h.host.forget();
    let outcome = h
        .event(
            CodeHostProvider::Forgejo,
            "issue_comment",
            &comment("octo", "@oneuptime status"),
        )
        .await?;
    assert_eq!(outcome.outcome, "insufficient-permission");
    assert!(h.host.written().is_empty());
    *h.host.hides_permissions.lock() = false;

    // A review asked of the connection's account starts one.
    let outcome = h
        .event(
            CodeHostProvider::Forgejo,
            "pull_request",
            &json!({
                "action": "review_requested",
                "sender": { "id": 4, "login": "octo" },
                "pull_request": { "number": 7, "state": "open", "title": "Fix the race" },
                "requested_reviewer": { "login": ACCOUNT },
            }),
        )
        .await?;
    assert_eq!(outcome.outcome, "queued");
    assert_eq!(
        h.runs().await?[1].context["codeHostCommand"]["commandType"],
        json!("Review")
    );
    Ok(())
}

#[tokio::test]
async fn status_cancel_and_what_cannot_be_done_are_answered_in_the_hosts_words() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.host
        .merge_requests
        .lock()
        .insert("12".to_string(), merge_request(12, "opened", 101));
    h.host
        .merge_requests
        .lock()
        .insert("13".to_string(), merge_request(13, "merged", 101));
    h.on_gitlab(&note(4, "octo", "merge_requests", 12, "@oneuptime review"))
        .await?;
    for (payload, outcome, said) in [
        (
            note(4, "octo", "merge_requests", 12, "@oneuptime status"),
            "status",
            "- Reviewing this merge request (queued)",
        ),
        (
            note(4, "octo", "merge_requests", 12, "@oneuptime help"),
            "help",
            "On a **merge request**:",
        ),
        (
            note(4, "octo", "issues", 3, "@oneuptime review"),
            "unsupported-on-surface",
            "> I can only review merge requests, and this is an issue.",
        ),
        (
            note(
                4,
                "octo",
                "merge_requests",
                12,
                "@oneuptime production review",
            ),
            "production-review-not-served",
            "> This OneUptime server cannot review a merge request against production yet.",
        ),
        (
            note(4, "octo", "merge_requests", 13, "@oneuptime revise this"),
            "pull-request-not-open",
            "> This merge request is already closed",
        ),
        (
            note(4, "octo", "merge_requests", 12, "@oneuptime cancel"),
            "cancel",
            "**Cancelled** 1 run on this thread.",
        ),
    ] {
        h.host.forget();
        let answered = h.on_gitlab(&payload).await?;
        assert_eq!(
            (answered.handled, answered.outcome.as_str()),
            (true, outcome)
        );
        let written = h.host.written();
        assert_eq!(written.len(), 1, "{outcome}: {written:?}");
        assert!(written[0].1.contains(said), "{written:?}");
    }
    let run = h.runs().await?.remove(0);
    assert_eq!(run.status, "Cancelled");

    sqlx::query(r#"UPDATE "CodeRepository" SET "isGitHubCommandsEnabled" = false"#)
        .execute(&h.pool)
        .await?;
    let answered = h
        .on_gitlab(&note(4, "octo", "issues", 3, "@oneuptime implement this"))
        .await?;
    assert_eq!(answered.outcome, "commands-disabled");
    assert_eq!(h.runs().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn ai_merge_requests_are_followed_as_the_host_says_them() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.host
        .merge_requests
        .lock()
        .insert("12".to_string(), merge_request(12, "opened", 101));
    h.on_gitlab(&note(
        4,
        "octo",
        "merge_requests",
        12,
        "@oneuptime revise this",
    ))
    .await?;
    let run = h.runs().await?.remove(0);
    let on_gitlab = h.opened(run.id, h.gitlab, 41, "oneuptime/fix-1").await?;
    let on_forgejo = h.opened(run.id, h.forgejo, 42, "oneuptime/fix-2").await?;
    h.host
        .merge_requests
        .lock()
        .insert("41".to_string(), merge_request(41, "merged", 101));

    // A pipeline on its branch that failed is its CI; one still running says nothing.
    let pipeline = |status: &str| {
        json!({
            "object_kind": "pipeline",
            "object_attributes": { "ref": "oneuptime/fix-1", "status": status },
        })
    };
    let on = |payload: Value, event: &'static str| {
        let h = &h;
        async move { h.event(CodeHostProvider::GitLab, event, &payload).await }
    };
    assert_eq!(
        on(pipeline("running"), "Pipeline Hook").await?.outcome,
        "pipeline-not-completed"
    );
    assert_eq!(
        on(pipeline("failed"), "Pipeline Hook").await?.outcome,
        "fix-pull-request-ci-read"
    );
    assert_eq!(
        h.pull_request_row(on_gitlab).await?.2.as_deref(),
        Some("Red")
    );

    // Merged: its row says so, with its commit, and its CI as it closed.
    let merged = json!({
        "object_kind": "merge_request",
        "user": { "id": 4, "username": "octo" },
        "object_attributes": {
            "iid": 41, "action": "merge", "state": "merged",
            "merge_commit_sha": "deadbeefcafe",
        },
    });
    let outcome = on(merged.clone(), "Merge Request Hook").await?;
    assert_eq!(
        (outcome.handled, outcome.outcome.as_str()),
        (true, "fix-pull-request-closed")
    );
    assert_eq!(
        h.pull_request_row(on_gitlab).await?,
        (
            "merged".to_string(),
            Some("deadbeefcafe".to_string()),
            Some("Green".to_string())
        )
    );
    // Closed already, a redelivery finds nothing open to record, and a merged merge request
    // is not reviewed: said as the review says it (`handlePullRequestEvent`).
    assert_eq!(
        on(merged, "Merge Request Hook").await?.outcome,
        "action-not-reviewed"
    );

    let closed = json!({
        "action": "closed",
        "pull_request": {
            "number": 42, "state": "closed", "merged": false,
            "head": { "sha": "0a1b2c3d" },
        },
    });
    let outcome = h
        .event(CodeHostProvider::Forgejo, "pull_request", &closed)
        .await?;
    assert_eq!(outcome.outcome, "fix-pull-request-closed");
    assert_eq!(h.pull_request_row(on_forgejo).await?.0, "closed");
    Ok(())
}

/// A merge request event of GitLab's: `action` on merge request `iid`, opened by user 4
/// `octo` and done by `sender`.
fn merge_request_event(action: &str, iid: i64, sender: (i64, &str)) -> Value {
    json!({
        "object_kind": "merge_request",
        "user": { "id": sender.0, "username": sender.1 },
        "object_attributes": {
            "iid": iid,
            "action": action,
            "state": "opened",
            "title": "Faster checkout",
            "url": format!("https://gitlab.test/acme/api/-/merge_requests/{iid}"),
            "source_project_id": 101,
            "target_project_id": 101,
            "source_branch": "faster",
            "target_branch": "main",
            "last_commit": { "id": "0a1b2c3d4e5f60718293a4b5c6d7e8f901234567" },
            "oldrev": (action == "update").then_some("9f8e7d6c5b4a39281706f5e4d3c2b1a098765432"),
            "author_id": 4,
        },
    })
}

#[tokio::test]
async fn a_production_review_is_asked_in_the_conversation_and_by_a_merge_request_that_changed(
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
    let on = |event: &'static str, payload: Value| {
        let webhooks = webhooks.clone();
        let repository_id = h.gitlab;
        async move {
            webhooks
                .handle_code_host_event(CodeHostDelivery {
                    provider: CodeHostProvider::GitLab,
                    repository_id,
                    event,
                    delivery_id: Some("delivery-1"),
                    payload: &payload,
                })
                .await
        }
    };
    h.host
        .merge_requests
        .lock()
        .insert("12".to_string(), merge_request(12, "opened", 101));
    h.host
        .merge_requests
        .lock()
        .insert("13".to_string(), merge_request(13, "merged", 101));

    // Asked by someone who can write: queued now, and the review is the answer.
    let asked = on(
        "Note Hook",
        note(
            4,
            "octo",
            "merge_requests",
            12,
            "@oneuptime production review",
        ),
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
    assert_eq!(
        (
            &review.context["codeHostPullRequest"]["provider"],
            &review.context["codeHostPullRequest"]["pullRequestNumber"],
            &review.context["codeHostPullRequest"]["pullRequestUrl"],
        ),
        (
            &json!("GitLab"),
            &json!(12),
            &json!("https://gitlab.test/acme/api/-/merge_requests/12"),
        )
    );
    let kept = &review.context["productionReview"];
    assert_eq!(
        (
            &kept["trigger"],
            &kept["headSha"],
            &kept["isAuthorTrusted"],
            &kept["requestedByLogin"],
        ),
        (
            &json!("GitHubCommand"),
            &json!("0a1b2c3d"),
            &json!(true),
            &json!("octo"),
        )
    );
    assert!(h.host.written().is_empty(), "{:?}", h.host.written());

    // A merged one: said so in the host's words, and nothing asked.
    let closed = on(
        "Note Hook",
        note(
            4,
            "octo",
            "merge_requests",
            13,
            "@oneuptime production review",
        ),
    )
    .await?;
    assert_eq!(
        (closed.handled, closed.outcome.as_str()),
        (true, "pull-request-not-open")
    );
    let written = h.host.written();
    assert_eq!(written.len(), 1, "{written:?}");
    assert!(
        written[0].1.contains(
            "> This merge request is already closed, so there is nothing for me to review."
        ),
        "{written:?}"
    );
    assert_eq!(h.runs().await?.len(), 1);

    // A merge request that opened: not reviewed on its own while Production Review is off;
    // with it on, it is - its author can push - and a push asks again for the same task.
    let off = on(
        "Merge Request Hook",
        merge_request_event("open", 14, (4, "octo")),
    )
    .await?;
    assert_eq!(
        (off.handled, off.outcome.as_str()),
        (false, "production-review-off")
    );
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "isProductionReviewEnabled" = true WHERE "_id" = $1"#,
    )
    .bind(h.gitlab)
    .execute(&h.pool)
    .await?;
    let opened = on(
        "Merge Request Hook",
        merge_request_event("open", 14, (4, "octo")),
    )
    .await?;
    assert_eq!(
        (opened.handled, opened.outcome.as_str()),
        (true, "production-review-queued")
    );
    let pushed = on(
        "Merge Request Hook",
        merge_request_event("update", 14, (4, "octo")),
    )
    .await?;
    assert_eq!((pushed.handled, pushed.ai_run_id), (true, opened.ai_run_id));
    let runs = h.runs().await?;
    assert_eq!(runs.len(), 2, "{runs:?}");
    let kept = &runs[1].context["productionReview"];
    assert_eq!(
        (
            &kept["trigger"],
            &kept["requestNumber"],
            &kept["isAuthorTrusted"]
        ),
        (&json!("PullRequestChanged"), &json!(2), &json!(true))
    );
    // Pushed by a guest, who cannot push: not reviewed on its own.
    let by_guest = on(
        "Merge Request Hook",
        merge_request_event("update", 14, (5, "guest")),
    )
    .await?;
    assert_eq!(
        (by_guest.handled, by_guest.outcome.as_str()),
        (false, "sender-cannot-write")
    );
    assert_eq!(h.host.written().len(), 1);
    Ok(())
}
