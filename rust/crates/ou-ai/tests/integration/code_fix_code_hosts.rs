//! A code fix's merge or pull request on GitLab, Forgejo and Gitea, opened by OneUptime
//! through the repository's connection (Node's `CodeFixPullRequestOpener` and
//! `CodeHostRunnerToken`): against a Git server on this machine and the connections over
//! live PostgreSQL - opened, found again when one is open for the branch, refused saying
//! why, and the Runner told whether OneUptime opens it.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::store::{
    AiAgentRecord, AiPipelineStore, AiRunRecord, CodeFixAgentSource, CodeFixRepositoryRecord,
    InMemoryAiPipelinesStore,
};
use ou_ai::*;
use ou_cache::LocalCacheBackend;
use ou_code_host::hosts::http::UnguardedTransportForTests;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const RUNNER_KEY: &str = "project-runner-key-0123456789abcdefgh";

const GLOBAL_RUNNER_KEY: &str = "global-runner-key-0123456789abcdefghij";

/// The token the Git server here takes, built when the test runs.
fn token() -> String {
    ["glpat", "fix", "token", "4321"].join("-")
}

#[derive(Debug, Default)]
struct NoLlm;

#[async_trait]
impl LlmCompletionBackend for NoLlm {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Err(LlmError::InvalidConfig(
            "No model is asked here.".to_string(),
        ))
    }
}

/// A GitLab and a Forgejo on one port: merge and pull requests opened - or one there
/// already for the branch - project access tokens made and revoked, and every write kept.
#[derive(Clone, Default)]
struct FakeHost {
    writes: Arc<Mutex<Vec<(String, Value)>>>,
    revoked: Arc<Mutex<Vec<String>>>,
    is_open_already: Arc<Mutex<bool>>,
    /// Whether GitLab refuses to make project access tokens (a Developer's token, a
    /// GitLab.com project on the Free plan).
    refuses_access_tokens: Arc<Mutex<bool>>,
    /// The repository's CODEOWNERS, as the main branch has it.
    code_owners: Arc<Mutex<Option<&'static str>>>,
}

/// The project access token GitLab makes for a run.
fn minted_token() -> String {
    ["glpat", "run", "token", "8765"].join("-")
}

impl FakeHost {
    async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
        let router = Router::new().fallback(answer).with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(format!("http://{address}"))
    }

    fn writes(&self) -> Vec<(String, Value)> {
        self.writes.lock().clone()
    }

    /// The merge and pull requests it was asked to open.
    fn opened(&self) -> Vec<(String, Value)> {
        self.writes()
            .into_iter()
            .filter(|(path, _)| path.ends_with("/merge_requests") || path.ends_with("/pulls"))
            .collect()
    }
}

fn json_answer(status: StatusCode, body: Value) -> Response {
    (
        status,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

async fn answer(
    State(host): State<FakeHost>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let header_of = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    let base = format!("http://{}", header_of("host"));
    let is_taken = header_of("private-token") == token()
        || header_of("authorization") == format!("token {}", token());
    if !is_taken {
        return json_answer(
            StatusCode::UNAUTHORIZED,
            json!({"message": "401 Unauthorized"}),
        );
    }
    let is_open_already = *host.is_open_already.lock();
    let code_owners = *host.code_owners.lock();
    let file = |text: &str| {
        use base64::Engine as _;
        let content = base64::engine::general_purpose::STANDARD.encode(text);
        json!({"type": "file", "encoding": "base64", "size": text.len(), "content": content})
    };
    if matches!(method, Method::POST | Method::PUT) {
        host.writes.lock().push((
            uri.path().to_string(),
            serde_json::from_slice(&body).unwrap_or(Value::Null),
        ));
    }
    if method == Method::DELETE {
        host.revoked.lock().push(uri.path().to_string());
    }
    match (method.as_str(), uri.path()) {
        ("GET", "/api/v4/user") => json_answer(
            StatusCode::OK,
            json!({"id": 9, "username": "oneuptime-bot", "name": "OneUptime Bot"}),
        ),
        ("GET", "/api/v1/user") => json_answer(
            StatusCode::OK,
            json!({"id": 3, "login": "oneuptime-bot", "full_name": ""}),
        ),
        ("POST", "/api/v4/projects/101/access_tokens") if *host.refuses_access_tokens.lock() => {
            json_answer(StatusCode::FORBIDDEN, json!({"message": "403 Forbidden"}))
        }
        ("POST", "/api/v4/projects/101/access_tokens") => json_answer(
            StatusCode::CREATED,
            json!({"id": 88, "token": minted_token(), "scopes": ["write_repository"]}),
        ),
        ("DELETE", "/api/v4/projects/101/access_tokens/88") => {
            StatusCode::NO_CONTENT.into_response()
        }
        ("POST", "/api/v4/projects/101/merge_requests") if is_open_already => json_answer(
            StatusCode::CONFLICT,
            json!({"message": ["Another open merge request already exists for this source branch: !7"]}),
        ),
        ("POST", "/api/v4/projects/101/merge_requests") => json_answer(
            StatusCode::CREATED,
            json!({"id": 5007, "iid": 7, "state": "opened", "web_url": format!("{base}/acme/api/-/merge_requests/7")}),
        ),
        ("GET", "/api/v4/projects/101/merge_requests") => json_answer(
            StatusCode::OK,
            json!([{
                "id": 5007, "iid": 7, "state": "opened",
                "source_branch": host_branch(&uri), "target_branch": "main",
                "source_project_id": 101, "target_project_id": 101,
                "web_url": "",
            }]),
        ),
        ("POST", "/api/v1/repos/acme/api/pulls") if is_open_already => json_answer(
            StatusCode::CONFLICT,
            json!({"message": "pull request already exists for these targets"}),
        ),
        ("POST", "/api/v1/repos/acme/api/pulls") => json_answer(
            StatusCode::CREATED,
            json!({"id": 4012, "number": 12, "state": "open", "html_url": format!("{base}/acme/api/pulls/12")}),
        ),
        ("GET", "/api/v4/projects/101/merge_requests/7") => json_answer(
            StatusCode::OK,
            json!({
                "iid": 7, "state": "opened", "title": "Guard the cart, ask ada@example.com",
                "web_url": format!("{base}/acme/api/-/merge_requests/7"),
                "author": {"id": 9, "username": "oneuptime-bot"},
                "sha": "0a1b2c3d4e5f60718293a4b5c6d7e8f901234567",
                "source_branch": "oneuptime/fix-1", "target_branch": "main",
                "source_project_id": 101, "target_project_id": 101,
            }),
        ),
        ("GET", "/api/v4/projects/101/merge_requests/7/diffs") => json_answer(
            StatusCode::OK,
            json!([
                {"old_path": "src/cart.rs", "new_path": "src/cart.rs", "diff": "@@ -1 +1,2 @@\n-old\n+new\n+more\n"},
                {"old_path": "logo.png", "new_path": "logo.png", "new_file": true, "diff": ""},
            ]),
        ),
        ("GET", "/api/v1/repos/acme/api/pulls/12") => json_answer(
            StatusCode::OK,
            json!({
                "number": 12, "state": "open", "title": "Guard the cart",
                "html_url": format!("{base}/acme/api/pulls/12"),
                "user": {"id": 3, "login": "oneuptime-bot"},
                "head": {"ref": "oneuptime/fix-1", "sha": "abc", "repo": {"id": 5}},
                "base": {"ref": "main", "repo": {"id": 5}},
            }),
        ),
        ("GET", "/api/v1/repos/acme/api/pulls/12.diff") => (
            StatusCode::OK,
            "diff --git a/src/cart.rs b/src/cart.rs\n--- a/src/cart.rs\n+++ b/src/cart.rs\n@@ -1 +1 @@\n-old\n+new\n",
        )
            .into_response(),
        // GitLab knows Ada and Grace; Grace's account is blocked.
        ("GET", "/api/v4/users") => {
            let known = [(31, "ada", "active"), (32, "grace", "blocked")];
            let users: Vec<Value> = known
                .into_iter()
                .filter(|(_, name, _)| uri.query() == Some(&format!("username={name}")))
                .map(|(id, name, state)| json!({"id": id, "username": name, "state": state}))
                .collect();
            json_answer(StatusCode::OK, json!(users))
        }
        ("PUT", "/api/v4/projects/101/merge_requests/7") => {
            json_answer(StatusCode::OK, json!({"iid": 7}))
        }
        ("POST", "/api/v1/repos/acme/api/pulls/12/requested_reviewers") => {
            json_answer(StatusCode::CREATED, json!([]))
        }
        // The file is where each host looks second.
        (
            "GET",
            "/api/v4/projects/101/repository/files/docs%2FCODEOWNERS"
            | "/api/v1/repos/acme/api/contents/.forgejo/CODEOWNERS",
        ) if uri.query() == Some("ref=main") => match code_owners {
            Some(text) => json_answer(StatusCode::OK, file(text)),
            None => json_answer(
                StatusCode::NOT_FOUND,
                json!({"message": "404 File Not Found"}),
            ),
        },
        _ => json_answer(StatusCode::NOT_FOUND, json!({"message": "404 Not Found"})),
    }
}

/// The branch a merge request list is asked for.
fn host_branch(uri: &Uri) -> String {
    uri.query()
        .unwrap_or_default()
        .split('&')
        .find_map(|pair| pair.strip_prefix("source_branch="))
        .map(|branch| branch.replace("%2F", "/"))
        .unwrap_or_default()
}

/// The branch a run pushes: named after it.
fn branch_of(run_id: &str) -> String {
    format!(
        "oneuptime/fix-{}",
        run_id.chars().take(8).collect::<String>()
    )
}

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    store: Arc<InMemoryAiPipelinesStore>,
    app: Router,
    /// The same server, but with nothing to reach code hosts with.
    bare_app: Router,
    project_id: Uuid,
    runner_id: String,
    global_runner_id: String,
}

async fn harness(with_code_hosts: bool) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    harness_with(with_code_hosts, false).await
}

/// A server where global Runners never hold a connection's own token (OneUptime Cloud), and
/// keeps private addresses out.
async fn cloud_harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    harness_with(true, true).await
}

async fn harness_with(
    with_code_hosts: bool,
    is_cloud: bool,
) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ["code", "fix", "hosts"].join("-"),
            ..PgServiceConfig::default()
        },
    ));
    let provider = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: None,
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: true,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(&provider));
    let runner_id = Uuid::new_v4().to_string();
    store.register_runner(AiAgentRecord {
        id: runner_id.clone(),
        project_id: Some(project_id.to_string()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::Runner,
        key: RUNNER_KEY.to_string(),
    });
    let global_runner_id = Uuid::new_v4().to_string();
    store.register_runner(AiAgentRecord {
        id: global_runner_id.clone(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::Runner,
        key: GLOBAL_RUNNER_KEY.to_string(),
    });
    let billing = Arc::new(AIBillingService::new(
        Arc::new(LocalCacheBackend::new(64)),
        Arc::new(AlwaysSucceedCharger),
    ));
    let bare_state = AiState::with_pipeline_store(
        provider.clone(),
        Arc::clone(&billing),
        Arc::new(NoLlm),
        store.clone(),
    )
    .with_connection_tokens_kept_off_global_runners(is_cloud);
    let mut state = AiState::with_pipeline_store(provider, billing, Arc::new(NoLlm), store.clone())
        .with_connection_tokens_kept_off_global_runners(is_cloud);
    if with_code_hosts {
        state = state.with_code_hosts(
            CodeHosts::new(Arc::clone(&service), Arc::new(UnguardedTransportForTests))
                .with_private_addresses_blocked(is_cloud)
                .with_server_version(Some("18.8.0".to_string())),
        );
    }
    Ok(Some(Harness {
        _db: db,
        pool,
        service,
        store,
        app: build_app_pipelines_router(Arc::new(state)),
        bare_app: build_app_pipelines_router(Arc::new(bare_state)),
        project_id,
        runner_id,
        global_runner_id,
    }))
}

impl Harness {
    /// A repository on `provider` at `host_url`, reached with a connection of its own that
    /// OneUptime's server reaches, or does not.
    async fn repository(
        &self,
        provider: &str,
        host_url: &str,
        is_reachable_from_server: bool,
    ) -> Result<(CodeFixRepositoryRecord, Uuid), Box<dyn std::error::Error>> {
        let connection_id = Uuid::new_v4();
        let credentials = json!({"token": token(), "username": "oneuptime-bot"}).to_string();
        let row: Map<String, Value> = json!({
            "_id": connection_id.to_string(),
            "projectId": self.project_id.to_string(),
            "provider": provider,
            "hostUrl": host_url,
            "accountLogin": "oneuptime-bot",
            "credentials": credentials,
            "isReachableFromServer": is_reachable_from_server,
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
        let record = CodeFixRepositoryRecord {
            id: id.to_string(),
            project_id: self.project_id.to_string(),
            name: "api".to_string(),
            repository_hosted_at: provider.to_string(),
            organization_name: "acme".to_string(),
            repository_name: "api".to_string(),
            repository_url: Some(format!("{host_url}/acme/api")),
            main_branch_name: "main".to_string(),
            setup_command: None,
            build_command: None,
            test_command: None,
            max_open_fix_pull_requests: None,
            github_app_installation_id: None,
            gitlab_project_id: (provider == "GitLab").then(|| "101".to_string()),
            secret_token: None,
            connection_provider: Some(provider.to_string()),
            connection_host_url: Some(host_url.to_string()),
            connection_credentials: Some(credentials),
        };
        self.store.seed_code_repository(record.clone());
        Ok((record, connection_id))
    }

    /// A fix the Runner claimed and is working.
    async fn run(&self) -> Result<String, Box<dyn std::error::Error>> {
        self.run_of(&self.runner_id).await
    }

    /// A fix the worker `worker_id` claimed and is working.
    async fn run_of(&self, worker_id: &str) -> Result<String, Box<dyn std::error::Error>> {
        let run_id = Uuid::new_v4().to_string();
        let mut run = AiRunRecord::new(
            run_id.clone(),
            self.project_id.to_string(),
            "CodeFix",
            "Running",
        );
        run.code_fix_task_type = Some("FixException".to_string());
        run.ai_agent_id = Some(worker_id.to_string());
        // The in-memory store reports on a run through the code fix task it keeps for it,
        // which it makes with a run of its own: the claimed run is written over it.
        self.store
            .create_code_fix_task(CodeFixTaskRecord {
                id: run_id.clone(),
                project_id: self.project_id.to_string(),
                task_type: "FixException".to_string(),
                status: "Running".to_string(),
                source_id: None,
                pull_request_url: None,
            })
            .await?;
        self.store.create_run(run).await?;
        // The run is in the database too, as a token made for it is recorded against it.
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status") VALUES ($1, 1, $2, 'CodeFix', 'Running')"#,
        )
        .bind(Uuid::parse_str(&run_id)?)
        .bind(self.project_id)
        .execute(&self.pool)
        .await?;
        Ok(run_id)
    }

    /// What the global Runner is handed for the repository, saying what `body` adds.
    async fn global_token_answer(
        &self,
        run_id: &str,
        repository: &CodeFixRepositoryRecord,
        capabilities: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.post(
            "/api/ai-agent-data/get-repository-token",
            json!({
                "aiAgentId": self.global_runner_id,
                "aiAgentKey": GLOBAL_RUNNER_KEY,
                "taskId": run_id,
                "codeRepositoryId": repository.id,
                "supportedCodeHosts": ["GitHub", "GitLab", "Forgejo", "Git"],
                "codeFixCapabilities": capabilities,
            }),
        )
        .await
    }

    async fn post(
        &self,
        uri: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    async fn open(
        &self,
        run_id: &str,
        repository: &CodeFixRepositoryRecord,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.post(
            "/api/ai-agent-data/open-pull-request",
            json!({
                "aiAgentId": self.runner_id,
                "aiAgentKey": RUNNER_KEY,
                "taskId": run_id,
                "codeRepositoryId": repository.id,
                "headRefName": branch_of(run_id),
                "baseRefName": "main",
                "title": "Fix the checkout",
                "body": "Guards a null cart.",
                "changedFiles": ["src/cart.rs", "docs/cart.md"],
                "reproductionEvidence": {
                    "status": "VerifiedRedToGreen",
                    "reproductionTestFile": "src/cart_test.rs",
                },
            }),
        )
        .await
    }

    /// What a Runner of this release is handed for the repository: one that supports every
    /// host and has OneUptime open its pull requests.
    async fn token_answer(
        &self,
        run_id: &str,
        repository: &CodeFixRepositoryRecord,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.post(
            "/api/ai-agent-data/get-repository-token",
            json!({
                "aiAgentId": self.runner_id,
                "aiAgentKey": RUNNER_KEY,
                "taskId": run_id,
                "codeRepositoryId": repository.id,
                "supportedCodeHosts": ["GitHub", "GitLab", "Forgejo", "Git"],
                "codeFixCapabilities": ["serverOpensPullRequests", "keepsPrivateRecordsOutOfPullRequests"],
            }),
        )
        .await
    }

    /// The Runner reports the run's end.
    async fn report(
        &self,
        run_id: &str,
        status: &str,
    ) -> Result<StatusCode, Box<dyn std::error::Error>> {
        let (status, _) = self
            .post(
                "/api/ai-agent-task/update-task-status",
                json!({
                    "aiAgentId": self.runner_id,
                    "aiAgentKey": RUNNER_KEY,
                    "taskId": run_id,
                    "status": status,
                }),
            )
            .await?;
        Ok(status)
    }

    /// The tokens made for runs, as stored: GitLab's id for each, and when it was revoked.
    async fn minted_rows(
        &self,
    ) -> Result<Vec<(String, Option<chrono::DateTime<chrono::Utc>>)>, Box<dyn std::error::Error>>
    {
        Ok(sqlx::query_as(
            r#"SELECT "hostTokenId", "revokedAt" FROM "CodeRepositoryMintedToken" ORDER BY "createdAt""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }
}

#[tokio::test]
async fn a_fix_opens_its_merge_request_on_gitlab_through_the_repositorys_connection() -> TestResult
{
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let host = FakeHost::default();
    let base = host.serve().await?;
    let (repository, _) = h.repository("GitLab", &base, true).await?;
    let run_id = h.run().await?;

    // The Runner is told OneUptime opens it.
    let (status, reply) = h.token_answer(&run_id, &repository).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["serverOpensPullRequest"], json!(true));

    let (status, reply) = h.open(&run_id, &repository).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["pullRequestNumber"], json!(7));
    assert_eq!(reply["hostPullRequestId"], json!(5007));
    assert_eq!(
        reply["pullRequestUrl"],
        json!(format!("{base}/acme/api/-/merge_requests/7"))
    );
    assert_eq!(reply["isNew"], json!(true));
    let writes = host.opened();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "/api/v4/projects/101/merge_requests");
    assert_eq!(writes[0].1["source_branch"], json!(branch_of(&run_id)));
    assert_eq!(writes[0].1["target_branch"], json!("main"));
    assert_eq!(writes[0].1["title"], json!("Fix the checkout"));
    let recorded = h.store.recorded_pull_requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].pull_request_number, Some(7));
    // A worker that calls a problem reproduced has to say how it is known.
    assert_eq!(
        recorded[0].reproduction,
        Some(json!({
            "status": "NotReproduced",
            "reproductionTestFile": "src/cart_test.rs",
            "reason": "Both confirmed Red (failing before fix) and Green (passing after fix) phases are required for VerifiedRedToGreen.",
        }))
    );

    // One open for the branch already: it is that one, found again - its address made up
    // from the repository's when GitLab answers none.
    *host.is_open_already.lock() = true;
    let again = h.run().await?;
    let (status, reply) = h.open(&again, &repository).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["isNew"], json!(false));
    assert_eq!(
        reply["pullRequestUrl"],
        json!(format!("{base}/acme/api/-/merge_requests/7"))
    );
    Ok(())
}

#[tokio::test]
async fn a_fix_opens_its_pull_request_on_forgejo_and_a_refused_token_is_said_and_marked(
) -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let host = FakeHost::default();
    let base = host.serve().await?;
    let (repository, connection_id) = h.repository("Forgejo", &base, true).await?;
    let run_id = h.run().await?;
    let (status, reply) = h.open(&run_id, &repository).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["pullRequestNumber"], json!(12));
    assert_eq!(
        reply["pullRequestUrl"],
        json!(format!("{base}/acme/api/pulls/12"))
    );

    // The server refusing the connection's token: nothing opened or recorded, the
    // connection marked refused, and the Runner no longer told OneUptime opens one.
    let stale =
        json!({"token": "forgejo-stale-token-0000", "username": "oneuptime-bot"}).to_string();
    let table = ou_db_pg::metadata::find_table("CodeRepositoryConnection").ok_or("no table")?;
    h.service
        .update_one_by_id(
            table,
            connection_id,
            json!({"credentials": stale})
                .as_object()
                .cloned()
                .unwrap_or_default(),
            None,
            &InteractionProps::root(),
        )
        .await?;
    let refused_run = h.run().await?;
    let (status, reply) = h.open(&refused_run, &repository).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let message = reply["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with(
            "OneUptime could not open the pull request. Forgejo refused the access token."
        ),
        "{message}"
    );
    assert_eq!(h.store.recorded_pull_requests().len(), 1);
    let (refused_at,): (Option<chrono::DateTime<chrono::Utc>>,) =
        sqlx::query_as(r#"SELECT "refusedAt" FROM "CodeRepositoryConnection" WHERE "_id" = $1"#)
            .bind(connection_id)
            .fetch_one(&h.pool)
            .await?;
    assert!(refused_at.is_some());
    let (status, reply) = h.open(&h.run().await?, &repository).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("OneUptime cannot reach this repository's Forgejo server through its connection now, so it cannot open the pull request. Check the repository's connection in Code.")
    );
    // Nor is a Runner handed the token Forgejo refused: it is told what to do instead.
    let (status, reply) = h.token_answer(&h.run().await?, &repository).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(
        reply["message"],
        json!("Forgejo refused this repository's access token, so AI cannot work in it. It may have expired: replace it on the repository's Settings page in Code.")
    );
    assert!(reply.get("token").is_none());
    Ok(())
}

#[tokio::test]
async fn a_runner_is_told_the_merge_request_whose_failing_ci_it_repairs() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let base = FakeHost::default().serve().await?;
    let repair_of = |provider: &str, repository: &CodeFixRepositoryRecord, number: i64| {
        let mut run = AiRunRecord::new(
            Uuid::new_v4().to_string(),
            h.project_id.to_string(),
            "CodeFix",
            "Running",
        );
        run.code_fix_task_type = Some("GitHubPullRequestRevision".to_string());
        run.ai_agent_id = Some(h.runner_id.clone());
        run.task_context = Some(json!({
            "codeHostPullRequest": {
                "provider": provider, "codeRepositoryId": repository.id, "pullRequestNumber": number,
                "isPullRequestFromFork": false,
            },
            "ciFailureAutoRepair": {
                "pullRequestRecordId": "pr-1", "codeRepositoryId": repository.id,
                "pullRequestNumber": number, "headRefName": "oneuptime/fix-1",
                "attemptNumber": 1, "maxAttempts": 2, "triggerSource": "polling",
                "failingCheckNames": ["unit"], "failureSummary": "### GitLab Job: unit",
            },
        }));
        run
    };
    let details = |run_id: &str| json!({ "aiAgentId": h.runner_id, "aiAgentKey": RUNNER_KEY, "taskId": run_id });
    let route = "/api/ai-agent-data/get-github-task-details";

    let (gitlab, connection) = h.repository("GitLab", &base, true).await?;
    let run = repair_of("GitLab", &gitlab, 7);
    let run_id = run.id.clone();
    h.store.create_run(run).await?;
    let (status, told) = h.post(route, details(&run_id)).await?;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(told["commandType"], json!("Revise"));
    assert_eq!(
        told["instruction"],
        json!("Automated CI repair (attempt 1 of 2)")
    );
    let pull_request = &told["pullRequest"];
    assert!(
        pull_request["title"]
            .as_str()
            .is_some_and(|title| title.starts_with("Guard the cart") && !title.contains("ada@")),
        "{pull_request}"
    );
    for (key, value) in [
        ("number", json!(7)),
        ("headRefName", json!("oneuptime/fix-1")),
        ("baseRefName", json!("main")),
        ("isFromFork", json!(false)),
        (
            "htmlUrl",
            json!(format!("{base}/acme/api/-/merge_requests/7")),
        ),
        ("changedFilesCount", json!(2)),
        ("additions", json!(2)),
        ("deletions", json!(1)),
    ] {
        assert_eq!(pull_request[key], value, "{key}: {pull_request}");
    }
    assert_eq!(
        told["files"],
        json!([
            { "filename": "src/cart.rs", "status": "modified", "additions": 2, "deletions": 1,
              "patch": "@@ -1 +1,2 @@\n-old\n+new\n+more" },
            { "filename": "logo.png", "status": "added", "additions": 0, "deletions": 0, "patch": null },
        ])
    );
    assert_eq!(told["filesTruncated"], json!(false));
    assert_eq!(told["repository"]["id"], json!(gitlab.id));
    assert_eq!(told["ciRepair"]["failingCheckNames"], json!(["unit"]));

    let (forgejo, _) = h.repository("Forgejo", &base, true).await?;
    let run = repair_of("Forgejo", &forgejo, 12);
    let on_forgejo = run.id.clone();
    h.store.create_run(run).await?;
    let (status, told) = h.post(route, details(&on_forgejo)).await?;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(told["pullRequest"]["number"], json!(12));
    assert_eq!(
        told["files"],
        json!([{ "filename": "src/cart.rs", "status": "modified", "additions": 1, "deletions": 1,
                 "patch": "@@ -1 +1 @@\n-old\n+new" }])
    );

    // Its connection refused since: the Runner is told so, not that there is nothing to do.
    sqlx::query(r#"UPDATE "CodeRepositoryConnection" SET "refusedAt" = now() WHERE "_id" = $1"#)
        .bind(connection)
        .execute(&h.pool)
        .await?;
    let (status, refused) = h.post(route, details(&run_id)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!("The repository connection for this task is no longer reachable.")
    );
    Ok(())
}

#[tokio::test]
async fn the_code_owners_of_what_a_fix_changes_are_asked_to_review_it() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    const CODE_OWNERS: &str =
        "* @acme/core\n/src/ @ada @grace @oneuptime-bot @acme/backend\n/docs/ @ada docs@acme.com\n";

    // GitLab takes people only, by their ids: one it does not know, or whose account is
    // blocked, is left out, and OneUptime's own account, which opened it, is never asked.
    let host = FakeHost::default();
    *host.code_owners.lock() = Some(CODE_OWNERS);
    let base = host.serve().await?;
    let (repository, _) = h.repository("GitLab", &base, true).await?;
    let (status, reply) = h.open(&h.run().await?, &repository).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["requestedReviewers"], json!(["ada"]), "{reply}");
    assert_eq!(reply["requestedTeamReviewers"], Value::Null);
    let writes = host.writes();
    assert_eq!(
        writes.last(),
        Some(&(
            "/api/v4/projects/101/merge_requests/7".to_string(),
            json!({"reviewer_ids": [31]})
        )),
        "{writes:?}"
    );

    // Forgejo takes people and its organization's teams, those who own the most of it first.
    let host = FakeHost::default();
    *host.code_owners.lock() = Some(CODE_OWNERS);
    let base = host.serve().await?;
    let (repository, _) = h.repository("Forgejo", &base, true).await?;
    let (status, reply) = h.open(&h.run().await?, &repository).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["requestedReviewers"], json!(["ada", "grace"]));
    assert_eq!(reply["requestedTeamReviewers"], json!(["backend"]));
    let writes = host.writes();
    assert_eq!(
        writes.last(),
        Some(&(
            "/api/v1/repos/acme/api/pulls/12/requested_reviewers".to_string(),
            json!({"reviewers": ["ada", "grace"], "team_reviewers": ["backend"]})
        )),
        "{writes:?}"
    );

    // One found open already is not asked about again, and a repository with no such file
    // asks nobody: the pull request is opened all the same.
    *host.is_open_already.lock() = true;
    let asked = host.writes().len();
    h.open(&h.run().await?, &repository).await?;
    *host.is_open_already.lock() = false;
    *host.code_owners.lock() = None;
    let (status, reply) = h.open(&h.run().await?, &repository).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["requestedReviewers"], Value::Null);
    let after: Vec<String> = host
        .writes()
        .split_off(asked)
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(after, vec!["/api/v1/repos/acme/api/pulls"; 2]);
    Ok(())
}

#[tokio::test]
async fn a_server_only_a_runner_reaches_gets_its_merge_request_from_the_runner_never_a_made_up_one(
) -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let host = FakeHost::default();
    let base = host.serve().await?;
    let (private, _) = h.repository("GitLab", &base, false).await?;
    let run_id = h.run().await?;
    // The project's own Runner on that network is handed the connection's token, and what
    // it opens the merge request with itself: OneUptime's server reaches nothing there.
    let (status, reply) = h.token_answer(&run_id, &private).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["serverOpensPullRequest"], json!(false));
    assert_eq!(reply["token"], json!(token()));
    assert_eq!(
        reply["repositoryUrl"],
        json!(format!("{base}/acme/api.git"))
    );
    assert_eq!(
        reply["codeHost"],
        json!({
            "type": "GitLab",
            "hostUrl": base,
            "apiUrl": format!("{base}/api/v4"),
            "webUrl": format!("{base}/acme/api"),
            "username": "oneuptime-bot",
            "projectId": "101",
            "hasPullRequests": true,
            "isPrivateNetworkAllowed": true,
        })
    );
    let (status, reply) = h.open(&run_id, &private).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("OneUptime cannot reach this repository's GitLab server through its connection now, so it cannot open the merge request. Check the repository's connection in Code.")
    );
    assert!(host.writes().is_empty());
    assert!(h.store.recorded_pull_requests().is_empty());

    // The Runner opens it itself, on its network, and records what GitLab answered: the run
    // has the merge request GitLab opened, with how the Runner's build and tests went - once,
    // however often the Runner asks.
    let record = json!({
        "aiAgentId": h.runner_id,
        "aiAgentKey": RUNNER_KEY,
        "taskId": run_id,
        "codeRepositoryId": private.id,
        "pullRequestUrl": format!("{base}/acme/api/-/merge_requests/7"),
        "pullRequestNumber": 7,
        "pullRequestId": 9001,
        "title": "Fix the checkout",
        "description": "Guards a null cart.",
        "headRefName": branch_of(&run_id),
        "baseRefName": "main",
        "runnerVerificationStatus": "Passed",
        "runnerVerificationSummary": "Setup, build and test all passed.",
    });
    let (status, first) = h
        .post("/api/ai-agent-data/record-pull-request", record.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (status, again) = h
        .post("/api/ai-agent-data/record-pull-request", record)
        .await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["pullRequestId"], first["pullRequestId"]);
    let recorded = h.store.recorded_pull_requests();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(
        recorded[0].pull_request_url.as_deref(),
        Some(format!("{base}/acme/api/-/merge_requests/7").as_str())
    );
    assert_eq!(recorded[0].pull_request_number, Some(7));
    assert_eq!(recorded[0].ai_run_id.as_deref(), Some(run_id.as_str()));
    assert_eq!(recorded[0].ai_agent_id, None, "a Runner is no AI agent row");
    assert_eq!(recorded[0].repo_organization_name.as_deref(), Some("acme"));
    assert_eq!(
        recorded[0].runner_verification_status.as_deref(),
        Some("Passed")
    );

    // A server with nothing to reach code hosts with opens none, and says so.
    let mut bare = h;
    bare.app = bare.bare_app.clone();
    let (repository, _) = bare.repository("GitLab", &base, true).await?;
    let run_id = bare.run().await?;
    let (status, reply) = bare.token_answer(&run_id, &repository).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(
        reply["message"],
        json!("This OneUptime server reaches no GitLab server through a repository's connection, so it hands a Runner no token for this repository.")
    );
    let (status, reply) = bare.open(&run_id, &repository).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This OneUptime server cannot open a merge request on GitLab yet, so it opened none and recorded none for this task.")
    );
    Ok(())
}

#[tokio::test]
async fn a_gitlab_fix_pushes_with_a_token_made_for_its_run_which_its_end_revokes() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let host = FakeHost::default();
    let base = host.serve().await?;
    let (repository, _) = h.repository("GitLab", &base, true).await?;
    let run_id = h.run().await?;

    // A token GitLab made for the run, on the one project, pushing and nothing else: the
    // connection's own token stays on the server, which opens the merge request.
    let (status, reply) = h.token_answer(&run_id, &repository).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["token"], json!(minted_token()));
    assert_eq!(reply["codeHost"]["username"], json!("oauth2"));
    assert_eq!(reply["serverOpensPullRequest"], json!(true));
    let expires_at = reply["expiresAt"].as_str().unwrap_or_default();
    assert!(expires_at.ends_with("T00:00:00.000Z"), "{expires_at}");
    let made = host
        .writes()
        .into_iter()
        .find(|(path, _)| path == "/api/v4/projects/101/access_tokens")
        .ok_or("GitLab was asked for a token")?;
    assert_eq!(made.1["scopes"], json!(["write_repository"]));
    assert_eq!(made.1["access_level"], json!(30));
    let rows = h.minted_rows().await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "88");
    assert!(rows[0].1.is_none());

    // The Runner reports the run's end: GitLab revokes the token, and the row says so.
    assert_eq!(h.report(&run_id, "Completed").await?, StatusCode::OK);
    assert_eq!(
        host.revoked.lock().clone(),
        vec!["/api/v4/projects/101/access_tokens/88".to_string()]
    );
    assert!(h.minted_rows().await?[0].1.is_some());

    // GitLab makes none for this repository: its own Runner is handed the connection's
    // token, as before, and the refusal is kept on the repository.
    *host.refuses_access_tokens.lock() = true;
    let again = h.run().await?;
    let (status, reply) = h.token_answer(&again, &repository).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["token"], json!(token()));
    assert_eq!(reply["codeHost"]["username"], json!("oneuptime-bot"));
    let (refused_at,): (Option<chrono::DateTime<chrono::Utc>>,) =
        sqlx::query_as(r#"SELECT "mintedTokenRefusedAt" FROM "CodeRepository" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&repository.id)?)
            .fetch_one(&h.pool)
            .await?;
    assert!(refused_at.is_some());
    assert_eq!(h.minted_rows().await?.len(), 1);

    // A Runner older than GitLab repositories is told to update, and handed nothing.
    let (status, reply) = h
        .post(
            "/api/ai-agent-data/get-repository-token",
            json!({
                "aiAgentId": h.runner_id,
                "aiAgentKey": RUNNER_KEY,
                "taskId": again,
                "codeRepositoryId": repository.id,
                "supportedCodeHosts": ["GitHub"],
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This Runner is older than GitLab repositories in Code. To work in this repository, update it to OneUptime 18.8.0, the release this OneUptime runs.")
    );
    Ok(())
}

#[tokio::test]
async fn a_global_runner_on_cloud_is_handed_only_a_token_made_for_its_run() -> TestResult {
    let Some(h) = cloud_harness().await? else {
        return Ok(());
    };
    let host = FakeHost::default();
    let base = host.serve().await?;
    let (gitlab, _) = h.repository("GitLab", &base, true).await?;
    let run_id = h.run_of(&h.global_runner_id).await?;

    // A global Runner that pushes with a token made for its run gets GitLab's, never the
    // connection's - and reaches no private network.
    let (status, reply) = h
        .global_token_answer(&run_id, &gitlab, json!(["serverOpensPullRequests"]))
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["token"], json!(minted_token()));
    assert_eq!(reply["codeHost"]["isPrivateNetworkAllowed"], json!(false));

    // One too old to push with one is told so.
    let (status, reply) = h.global_token_answer(&run_id, &gitlab, json!([])).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This global Runner is older than the short-lived tokens AI pushes to GitLab with. AI works in this repository on a global Runner of OneUptime 18.8.0, the release this OneUptime runs, or on one of your own Runners.")
    );

    // GitLab refusing to make one: the global Runner is handed nothing, saying why.
    *host.refuses_access_tokens.lock() = true;
    let (status, reply) = h
        .global_token_answer(&run_id, &gitlab, json!(["serverOpensPullRequests"]))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let message = reply["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("GitLab did not let OneUptime make a short-lived token for this repository, so AI works in it on one of your own Runners.")
            && message.contains("GitLab said:"),
        "{message}"
    );
    assert!(reply.get("token").is_none());

    // A Forgejo repository's token is its connection's own: never a global Runner's.
    let (forgejo, _) = h.repository("Forgejo", &base, true).await?;
    let (status, reply) = h
        .global_token_answer(&run_id, &forgejo, json!(["serverOpensPullRequests"]))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("AI works in a Forgejo, Gitea or Git repository on one of your own Runners, never a global one: the repository's access token is its connection's own. Pick one of your Runners in the repository's settings in Code.")
    );
    Ok(())
}

#[tokio::test]
async fn a_global_runner_is_kept_off_a_git_server_only_a_project_runner_reaches() -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let host = FakeHost::default();
    let base = host.serve().await?;
    let (private, _) = h.repository("Forgejo", &base, false).await?;
    let run_id = h.run_of(&h.global_runner_id).await?;
    let (status, reply) = h
        .global_token_answer(&run_id, &private, json!(["serverOpensPullRequests"]))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This repository's Git server is on a network OneUptime does not reach, so a global Runner cannot work in it. Pick one of your own Runners on that network in the repository's settings in Code.")
    );
    // On a server that keeps no private addresses out, a global Runner reaches what the
    // server reaches: a Forgejo token here is the connection's.
    let (reachable, _) = h.repository("Forgejo", &base, true).await?;
    let (status, reply) = h
        .global_token_answer(&run_id, &reachable, json!(["serverOpensPullRequests"]))
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["token"], json!(token()));
    assert_eq!(reply["codeHost"]["isPrivateNetworkAllowed"], json!(true));
    assert_eq!(reply["codeHost"]["apiUrl"], json!(format!("{base}/api/v1")));
    assert_eq!(reply["codeHost"]["projectId"], Value::Null);
    Ok(())
}
