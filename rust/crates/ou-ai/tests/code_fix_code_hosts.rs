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
/// already for the branch - and every write kept.
#[derive(Clone, Default)]
struct FakeHost {
    writes: Arc<Mutex<Vec<(String, Value)>>>,
    is_open_already: Arc<Mutex<bool>>,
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
    if method == Method::POST {
        host.writes.lock().push((
            uri.path().to_string(),
            serde_json::from_slice(&body).unwrap_or(Value::Null),
        ));
    }
    match (method.as_str(), uri.path()) {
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
    project_id: Uuid,
    runner_id: String,
}

async fn harness(with_code_hosts: bool) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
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
    let billing = Arc::new(AIBillingService::new(
        Arc::new(LocalCacheBackend::new(64)),
        Arc::new(AlwaysSucceedCharger),
    ));
    let mut state = AiState::with_pipeline_store(provider, billing, Arc::new(NoLlm), store.clone());
    if with_code_hosts {
        state = state.with_code_hosts(CodeHosts::new(
            Arc::clone(&service),
            Arc::new(UnguardedTransportForTests),
        ));
    }
    Ok(Some(Harness {
        _db: db,
        pool,
        service,
        store,
        app: build_app_pipelines_router(Arc::new(state)),
        project_id,
        runner_id,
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
        let run_id = Uuid::new_v4().to_string();
        let mut run = AiRunRecord::new(
            run_id.clone(),
            self.project_id.to_string(),
            "CodeFix",
            "Running",
        );
        run.code_fix_task_type = Some("FixException".to_string());
        run.ai_agent_id = Some(self.runner_id.clone());
        self.store.create_run(run).await?;
        Ok(run_id)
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
            }),
        )
        .await
    }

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
            }),
        )
        .await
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
    let writes = host.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "/api/v4/projects/101/merge_requests");
    assert_eq!(writes[0].1["source_branch"], json!(branch_of(&run_id)));
    assert_eq!(writes[0].1["target_branch"], json!("main"));
    assert_eq!(writes[0].1["title"], json!("Fix the checkout"));
    let recorded = h.store.recorded_pull_requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].pull_request_number, Some(7));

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
    let (_, reply) = h.token_answer(&h.run().await?, &repository).await?;
    assert_eq!(reply["serverOpensPullRequest"], json!(false));
    Ok(())
}

#[tokio::test]
async fn a_server_only_a_runner_reaches_gets_a_pushed_branch_and_never_a_made_up_request(
) -> TestResult {
    let Some(h) = harness(true).await? else {
        return Ok(());
    };
    let host = FakeHost::default();
    let base = host.serve().await?;
    let (private, _) = h.repository("GitLab", &base, false).await?;
    let run_id = h.run().await?;
    let (status, reply) = h.token_answer(&run_id, &private).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["serverOpensPullRequest"], json!(false));
    let (status, reply) = h.open(&run_id, &private).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("OneUptime cannot reach this repository's GitLab server through its connection now, so it cannot open the merge request. Check the repository's connection in Code.")
    );
    assert!(host.writes().is_empty());
    assert!(h.store.recorded_pull_requests().is_empty());

    // A server with nothing to reach code hosts with opens none, and says so.
    let Some(bare) = harness(false).await? else {
        return Ok(());
    };
    let (repository, _) = bare.repository("GitLab", &base, true).await?;
    let run_id = bare.run().await?;
    let (_, reply) = bare.token_answer(&run_id, &repository).await?;
    assert_eq!(reply["serverOpensPullRequest"], json!(false));
    let (status, reply) = bare.open(&run_id, &repository).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This OneUptime server cannot open a merge request on GitLab yet, so it opened none and recorded none for this task.")
    );
    Ok(())
}
