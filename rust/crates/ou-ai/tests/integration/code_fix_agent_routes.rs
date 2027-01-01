//! End-to-end tests for `#14097` (`/api/ai-agent/*`, `/api/ai-agent-task/*`,
//! `/api/ai-agent-task-log/create-log`, and `/api/ai-agent-data/*`) across
//! both `InMemoryAiPipelinesStore` and live PostgreSQL (`PgAiPipelinesStore`).

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_ai::code_fix::pull_request_record::RUN_ENDED_TOO_LONG_AGO_MESSAGE;
use ou_ai::store::{
    AiAgentRecord, AiPipelineStore, AiRunRecord, AiRunUpdate, CodeFixAgentSource,
    CodeFixExceptionDetails, CodeFixRepositoryRecord, InMemoryAiPipelinesStore, PgAiPipelinesStore,
};
use ou_ai::*;
use ou_cache::LocalCacheBackend;
use ou_crypto::encrypt;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::Row;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
pub(crate) struct RecordingLlm {
    seen_tools: Mutex<Vec<Vec<String>>>,
}

#[async_trait]
impl LlmCompletionBackend for RecordingLlm {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let names = request
            .tools
            .as_ref()
            .map(|defs| defs.iter().map(|d| d.name.clone()).collect())
            .unwrap_or_default();
        self.seen_tools.lock().push(names);
        Ok(LLMCompletionResponse {
            content: "Applied fix in handler.rs".to_string(),
            tool_calls: Some(vec![LLMToolCall {
                id: "call_1".to_string(),
                name: "read_file".to_string(),
                arguments: serde_json::Map::from_iter([(
                    "path".to_string(),
                    json!("src/handler.rs"),
                )]),
                arguments_parse_error: None,
            }]),
            stop_reason: Some(StopReason::ToolUse),
            usage: Some(LLMUsage {
                prompt_tokens: 100,
                completion_tokens: 40,
                total_tokens: 140,
                cached_input_tokens: None,
                cache_creation_tokens: None,
            }),
            model_name: Some("gpt-4o-mini".to_string()),
            reasoning: None,
        })
    }
}

pub(crate) fn default_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: None,
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: true,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

pub(crate) async fn post_json(
    app: &axum::Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

/// A GitHub of the test's own, on a local port, answering as GitHub's REST API does: an
/// installation token for any installation but `"gone"`, a pull request opened (or refused,
/// as `refuse_pull_requests` says), a review posted. Every request it is sent is kept, so a
/// test reads what OneUptime asked GitHub for.
mod mock_github {
    use std::sync::Arc;

    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, Method, StatusCode, Uri};
    use axum::response::{IntoResponse, Response};
    use axum::{Json, Router};
    use base64::Engine as _;
    use ou_ai::GitHubApp;
    use parking_lot::Mutex;
    use serde_json::{json, Value};

    /// One request GitHub was sent.
    #[derive(Debug, Clone)]
    pub struct Seen {
        pub method: String,
        pub path: String,
        pub authorization: String,
        pub body: Value,
    }

    #[derive(Clone, Default)]
    pub struct MockGitHub {
        seen: Arc<Mutex<Vec<Seen>>>,
        refuse_pull_requests: bool,
    }

    fn answer(status: u16, body: Value) -> Response {
        (
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(body),
        )
            .into_response()
    }

    impl MockGitHub {
        /// A GitHub that refuses every pull request it is asked to open.
        pub fn refusing_pull_requests() -> Self {
            Self {
                refuse_pull_requests: true,
                ..Self::default()
            }
        }

        pub fn seen(&self) -> Vec<Seen> {
            self.seen.lock().clone()
        }

        /// The requests to open a pull request or post a review: what makes something on
        /// GitHub.
        pub fn writes(&self) -> Vec<Seen> {
            self.seen()
                .into_iter()
                .filter(|seen| seen.method == "POST" && !seen.path.starts_with("/app/"))
                .collect()
        }

        fn answer(&self, method: &Method, path: &str, body: &Value) -> Response {
            let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            match (method.as_str(), segments.as_slice()) {
                ("POST", ["app", "installations", "gone", "access_tokens"]) => {
                    answer(404, json!({ "message": "Not Found" }))
                }
                ("POST", ["app", "installations", installation, "access_tokens"]) => answer(
                    201,
                    json!({ "token": format!("installation-token-{installation}") }),
                ),
                ("POST", ["repos", owner, name, "pulls"]) => {
                    if self.refuse_pull_requests {
                        return answer(
                            422,
                            json!({
                                "message": "Validation Failed",
                                "errors": [{ "resource": "PullRequest", "code": "custom", "message": "No commits between main and the branch" }],
                            }),
                        );
                    }
                    answer(
                        201,
                        json!({
                            "id": 9_000_000_041_i64,
                            "number": 41,
                            "html_url": format!("https://github.com/{owner}/{name}/pull/41"),
                            "title": body["title"],
                        }),
                    )
                }
                ("POST", ["repos", owner, name, "pulls", number, "reviews"]) => answer(
                    200,
                    json!({
                        "id": 77,
                        "html_url": format!("https://github.com/{owner}/{name}/pull/{number}#pullrequestreview-77"),
                    }),
                ),
                // Pull request #7: two changed files, and a thread of two comments.
                ("GET", ["repos", owner, name, "pulls", "7"]) => answer(
                    200,
                    json!({
                        "number": 7,
                        "title": "Fix the cart total",
                        "body": "The total skips the discount.",
                        "state": "open",
                        "html_url": format!("https://github.com/{owner}/{name}/pull/7"),
                        "user": { "login": "alice", "type": "User" },
                        "head": { "ref": "fix/cart-total", "sha": "abc1234", "repo": { "full_name": format!("{owner}/{name}") } },
                        "base": { "ref": "main" },
                        "draft": false,
                        "merged_at": null,
                        "changed_files": 2,
                        "additions": 3,
                        "deletions": 1,
                        "labels": [{ "name": "bug" }],
                    }),
                ),
                ("GET", ["repos", _, _, "pulls", "7", "files"]) => answer(
                    200,
                    json!([
                        { "filename": "src/cart.ts", "status": "modified", "additions": 2, "deletions": 1, "patch": "@@ -1 +1,2 @@\n-total\n+total - discount\n+// checked" },
                        { "filename": "assets/cart.png", "status": "added", "additions": 1, "deletions": 0 },
                    ]),
                ),
                // Newest first, as GitHub answers `direction=desc`.
                ("GET", ["repos", _, _, "issues", "7", "comments"]) => answer(
                    200,
                    json!([
                        { "id": 2, "body": "On it.", "user": { "login": "oneuptime-app[bot]", "type": "Bot" }, "created_at": "2026-12-16T10:05:00Z" },
                        { "id": 1, "body": "CI fails on the cart.", "user": { "login": "alice", "type": "User" }, "created_at": "2026-12-16T10:00:00Z" },
                    ]),
                ),
                // Issue #9, with no comments.
                ("GET", ["repos", owner, name, "issues", "9"]) => answer(
                    200,
                    json!({
                        "number": 9,
                        "title": "Checkout fails on Safari",
                        "body": null,
                        "state": "open",
                        "html_url": format!("https://github.com/{owner}/{name}/issues/9"),
                        "user": { "login": "bob", "type": "User" },
                        "labels": [{ "name": "bug" }],
                    }),
                ),
                ("GET", ["repos", _, _, "issues", _, "comments"]) => answer(200, json!([])),
                _ => answer(404, json!({ "message": "Not Found" })),
            }
        }

        /// Serves this GitHub, and answers the App that asks it.
        pub async fn serve(&self) -> Result<GitHubApp, Box<dyn std::error::Error>> {
            async fn github(
                State(mock): State<MockGitHub>,
                method: Method,
                uri: Uri,
                headers: HeaderMap,
                body: Bytes,
            ) -> Response {
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                mock.seen.lock().push(Seen {
                    method: method.to_string(),
                    path: uri.path().to_string(),
                    authorization: headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_string(),
                    body: body.clone(),
                });
                mock.answer(&method, uri.path(), &body)
            }

            let router = Router::new().fallback(github).with_state(self.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let address = listener.local_addr()?;
            tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });
            let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
                .map_err(|_| "could not make an RSA key")?;
            let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "could not encode the key")?;
            let pem = format!(
                "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
                base64::engine::general_purpose::STANDARD.encode(der.as_ref())
            );
            Ok(GitHubApp::new("10001", pem).with_api_base(format!("http://{address}")))
        }
    }
}

use mock_github::MockGitHub;

/// The branch a run pushes: named after it, ending with the first eight characters of its id.
fn branch_of(run_id: &str) -> String {
    format!(
        "oneuptime/fix-{}",
        run_id.chars().take(8).collect::<String>()
    )
}

#[tokio::test]
async fn code_fix_routes_enforce_runner_auth_run_ownership_and_global_runner_restrictions(
) -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let llm = Arc::new(RecordingLlm::default());

    let project_id = Uuid::new_v4().to_string();
    let repo_id = Uuid::new_v4().to_string();
    let exc_id = Uuid::new_v4().to_string();

    // Seed: (1) retired global AIAgent (must be rejected!), (2) global Runner, (3) two project Runners.
    let global_agent_id = Uuid::new_v4().to_string();
    let global_agent_key = "retired-global-agent-key-999999999999";
    store.register_ai_agent(AiAgentRecord {
        id: global_agent_id.clone(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::AIAgent,
        key: global_agent_key.to_string(),
    });

    let global_runner_id = Uuid::new_v4().to_string();
    let global_runner_key = "global-runner-key-aaaaaaaaaaaaaaaaaaaa";
    store.register_runner(AiAgentRecord {
        id: global_runner_id.clone(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::Runner,
        key: global_runner_key.to_string(),
    });

    let project_runner_id = Uuid::new_v4().to_string();
    let project_runner_key = "project-runner-key-bbbbbbbbbbbbbbbbbbb";
    store.register_runner(AiAgentRecord {
        id: project_runner_id.clone(),
        project_id: Some(project_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::Runner,
        key: project_runner_key.to_string(),
    });

    let other_runner_id = Uuid::new_v4().to_string();
    let other_runner_key = "other-runner-key-ccccccccccccccccccccc";
    store.register_runner(AiAgentRecord {
        id: other_runner_id.clone(),
        project_id: Some(project_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::Runner,
        key: other_runner_key.to_string(),
    });

    store.seed_exception(CodeFixExceptionDetails {
        id: exc_id.clone(),
        project_id: project_id.clone(),
        message: "NullPointerException in Checkout".to_string(),
        stack_trace: "at checkout.ts:42".to_string(),
        exception_type: "TypeError".to_string(),
        fingerprint: Some("fp-checkout-42".to_string()),
        ai_classification: Some("NullDereference".to_string()),
        service_id: Some(Uuid::new_v4().to_string()),
        service_name: Some("checkout-api".to_string()),
        service_description: Some("Takes payments".to_string()),
        service_language: Some("TypeScript".to_string()),
        service_repository_url: Some("https://github.com/acme/checkout".to_string()),
        ..CodeFixExceptionDetails::default()
    });
    store.seed_code_repository(CodeFixRepositoryRecord {
        id: repo_id.clone(),
        project_id: project_id.clone(),
        name: "checkout".to_string(),
        repository_hosted_at: "GitHub".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "checkout".to_string(),
        repository_url: Some("https://github.com/acme/checkout.git".to_string()),
        main_branch_name: "main".to_string(),
        setup_command: Some("npm ci".to_string()),
        build_command: Some("npm run build".to_string()),
        test_command: Some("npm test".to_string()),
        max_open_fix_pull_requests: Some(5),
        github_app_installation_id: Some("4242".to_string()),
        gitlab_project_id: None,
        secret_token: Some("ghs_live_repo_token_xyz".to_string()),
        connection_provider: Some("GitHub".to_string()),
        connection_host_url: Some("https://github.com".to_string()),
        connection_credentials: None,
    });

    let task_id = Uuid::new_v4().to_string();
    store
        .create_code_fix_task(CodeFixTaskRecord {
            id: task_id.clone(),
            project_id: project_id.clone(),
            task_type: "FixException".to_string(),
            status: "Queued".to_string(),
            source_id: Some(exc_id.clone()),
            pull_request_url: None,
        })
        .await?;

    store.bind_project_github_installation(&project_id, "4242");
    // What OneUptime remembers of the repository: a lesson about the file the stack trace names.
    let lessons =
        ou_ai::code_fix::lessons::store::LessonStore::new(Arc::new(LocalCacheBackend::new(64)));
    lessons
        .record(
            &project_id,
            &repo_id,
            &[ou_ai::code_fix::lessons::model::LessonCandidate {
                source: ou_ai::code_fix::lessons::model::LessonSource::ReviewComment,
                category: ou_ai::code_fix::lessons::model::LessonCategory::ErrorHandling,
                summary: "Check the cart before reading its customer".to_string(),
                guidance: "checkout.ts reads cart.customer before the cart is loaded.".to_string(),
                file_patterns: vec!["checkout.ts".to_string()],
                pull_request_number: Some(12),
                pull_request_url: None,
                confidence: Some(0.8),
                human_confirmed: true,
            }],
            chrono::Utc::now(),
        )
        .await;
    let github = MockGitHub::default();
    let state = Arc::new(
        AiState::over_store(default_provider(), llm.clone(), store.clone())
            .with_github_app(Arc::new(github.serve().await?))
            .with_lesson_store(lessons),
    );
    let app = build_app_pipelines_router(state);

    // 1. Shipped default secret key ("secret") is rejected before DB lookup.
    let (st, _) = post_json(
        &app,
        "/api/ai-agent/alive",
        json!({ "aiAgentId": global_runner_id, "aiAgentKey": "secret" }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2. Retired global AIAgent (projectId = None) is rejected.
    let (st, _) = post_json(
        &app,
        "/api/ai-agent/alive",
        json!({ "aiAgentId": global_agent_id, "aiAgentKey": global_agent_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. Global Runner heartbeats and reads PositiveNumber pending count.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent/alive",
        json!({ "aiAgentId": global_runner_id, "aiAgentKey": global_runner_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["aiAgentId"], json!(global_runner_id));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task-count",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "supportedTaskTypes": ["FixException"]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["count"]["_type"], json!("PositiveNumber"));
    assert_eq!(body["count"]["value"], json!(1));

    // Unmatched supportedTaskTypes returns 0.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task-count",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "supportedTaskTypes": ["GitHubPullRequestReview"]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["count"]["value"], json!(0));

    // 3b. A run nobody has claimed is no worker's: a worker of its project is handed nothing of
    //     it - neither its exception nor its repository's token - before it claims it.
    //     Data routes answer generic "Exception not found" / "Task not found" (400) so probing
    //     keys cannot distinguish missing vs unauthorized runs across tenants.
    for (route, extra, expected_status, expected_msg) in [
        (
            "/api/ai-agent-data/get-exception-details",
            json!({}),
            StatusCode::BAD_REQUEST,
            Some("Exception not found"),
        ),
        (
            "/api/ai-agent-data/get-repository-token",
            json!({ "codeRepositoryId": repo_id }),
            StatusCode::BAD_REQUEST,
            Some("Code repository not found"),
        ),
        (
            "/api/ai-agent-data/get-code-repositories",
            json!({}),
            StatusCode::BAD_REQUEST,
            Some("Task not found"),
        ),
    ] {
        let mut request = json!({
            "aiAgentId": project_runner_id,
            "aiAgentKey": project_runner_key,
            "taskId": task_id,
        });
        if let (Some(request), Some(extra)) = (request.as_object_mut(), extra.as_object()) {
            request.extend(extra.clone());
        }
        let (st, body) = post_json(&app, route, request).await?;
        assert_eq!(st, expected_status, "{route}: {body}");
        if let Some(msg) = expected_msg {
            assert_eq!(body["message"], json!(msg), "{route}: {body}");
        }
    }

    // 4. Global Runner claims the pending task.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "supportedTaskTypes": ["FixException"]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["task"]["id"], json!(task_id));
    assert_eq!(body["task"]["exceptionId"], json!(exc_id));

    // 5. Another Runner in the SAME project CANNOT read or mutate this claimed run (run ownership!).
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({
            "aiAgentId": other_runner_id,
            "aiAgentKey": other_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("Exception not found"));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task-log/create-log",
        json!({
            "aiAgentId": other_runner_id,
            "aiAgentKey": other_runner_key,
            "taskId": task_id,
            "severity": "Information",
            "message": "hijack attempt"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("Task not found"));

    // 6. Claiming Global Runner reads exception details, repositories (with commands ZEROED!),
    //    repository token, instrumentation/github/code task details, logs, LLM (with `run_command` stripped!),
    //    telemetry tools, and posts review + opens PR + updates status.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["exception"]["id"], json!(exc_id));
    assert_eq!(body["exception"]["service"]["name"], json!("checkout-api"));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["repositories"][0]["id"], json!(repo_id));
    // The exception's fix is told what OneUptime remembers of the repository, for the file its
    // stack trace names (Node's `exceptionMemoryBrief`).
    let memory = body["repositories"][0]["memoryBrief"]
        .as_str()
        .unwrap_or_default();
    assert!(memory.starts_with("### Repository lessons\n"), "{body}");
    assert!(
        memory.contains("\"Check the cart before reading its customer\""),
        "{memory}"
    );
    // Global Runner MUST NEVER receive setupCommand / buildCommand / testCommand!
    assert_eq!(body["repositories"][0]["setupCommand"], Value::Null);
    assert_eq!(body["repositories"][0]["buildCommand"], Value::Null);
    assert_eq!(body["repositories"][0]["testCommand"], Value::Null);

    // The token is the GitHub App installation's, minted for the one repository and doing
    // no more than the run needs: a Runner that has OneUptime open its pull request pushes
    // its branch and nothing more - never the token stored on the repository.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "codeRepositoryId": repo_id,
            "codeFixCapabilities": ["serverOpensPullRequests"],
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["token"], json!("installation-token-4242"));
    assert_eq!(body["serverOpensPullRequest"], json!(true));
    assert_eq!(
        body["repositoryUrl"],
        json!("https://github.com/acme/checkout.git")
    );
    let minted = github
        .seen()
        .into_iter()
        .rfind(|seen| seen.path == "/app/installations/4242/access_tokens")
        .ok_or("GitHub was asked for a token")?;
    assert_eq!(minted.body["repositories"], json!(["checkout"]));
    assert_eq!(
        minted.body["permissions"],
        json!({"contents": "write", "metadata": "read"})
    );
    // An older Runner opens its pull request with the token itself, as it always did.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "codeRepositoryId": repo_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["serverOpensPullRequest"], json!(false));
    let minted = github
        .seen()
        .into_iter()
        .rfind(|seen| seen.path == "/app/installations/4242/access_tokens")
        .ok_or("GitHub was asked for a token")?;
    assert_eq!(
        minted.body["permissions"],
        json!({"contents": "write", "pull_requests": "write", "metadata": "read"})
    );

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-instrumentation-task-details",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["taskId"], json!(task_id));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-github-task-details",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    // An exception fix was started from no GitHub conversation, so it is told of none.
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], json!("This task is not a GitHub task."));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-task-details",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    // An exception fix is no request from Code, so it is told none.
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("This task is not a request from Code.")
    );

    // create-log records ProgressLog event on AIRun.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task-log/create-log",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "severity": "Information",
            "message": "Cloning repository"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["severity"], json!("Information"));

    // llm-completion resolves projectId from taskId, strips `run_command` for Global Runner,
    // and returns both Runner top-level `content`/`toolCalls` and Node `message`.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/llm-completion",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "messages": [{ "role": "user", "content": "Fix checkout null deref" }],
            "tools": [
                { "name": "read_file", "description": "Read", "parameters": { "type": "object" } },
                { "name": "run_command", "description": "Shell", "parameters": { "type": "object" } }
            ]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["content"], json!("Applied fix in handler.rs"));
    // The default provider's model, gpt-4o-mini: its window.
    assert_eq!(body["contextWindowTokens"], json!(128_000));
    assert_eq!(body["toolCalls"][0]["name"], json!("read_file"));
    assert_eq!(body["message"]["role"], json!("assistant"));
    assert_eq!(llm.seen_tools.lock()[0], vec!["read_file".to_string()]);

    // get-telemetry-tools and run-telemetry-tool follow Node's CodeAgentTelemetry contract:
    // without PostgreSQL's TelemetryScope, get-telemetry-tools returns 200 with empty tools +
    // refusal reason + limits/budget, and run-telemetry-tool refuses with 400.
    let (st, list_body) = post_json(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{list_body}");
    assert_eq!(list_body["tools"], json!([]));
    assert_eq!(list_body["repository"], Value::Null);
    assert_eq!(list_body["services"], json!([]));
    assert_eq!(
        list_body["reason"],
        json!(
            "This task's repository is no longer connected to the project through the GitHub App, so OneUptime cannot tell which services it serves."
        )
    );
    assert!(list_body["limits"].is_object());
    assert!(list_body["budget"].is_object());

    let (st, run_body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "toolName": "search_logs",
            "arguments": { "bodySearchText": "checkout" }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{run_body}");
    assert_eq!(run_body["message"], list_body["reason"]);

    // post-github-review posts only a GitHub review task's review: an exception fix has no
    // pull request to review, and nothing is posted or claimed.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/post-github-review",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "body": "Looks solid after null guard.",
            "event": "COMMENT"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], json!("This task is not a GitHub task."));
    assert!(github.writes().is_empty(), "{:?}", github.writes());

    // open-pull-request opens only from the branch the run pushed.
    let asked_before = github.seen().len();
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "codeRepositoryId": repo_id,
            "headBranch": "oneuptime/fix-checkout",
            "baseBranch": "main",
            "title": "Fix checkout null dereference",
            "body": "Guards null cart before reading items."
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("OneUptime opens a pull request only from the branch this task pushed, whose name ends with the first eight characters of the task's id, into another branch.")
    );
    assert_eq!(github.seen().len(), asked_before, "{:?}", github.seen());

    // From the run's branch, it is opened on GitHub, as the App, with a token for the
    // repository alone, and what GitHub answered is what is recorded and answered.
    // The Runner's `headBranch`/`baseBranch`/`body` are taken.
    let head = branch_of(&task_id);
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "codeRepositoryId": repo_id,
            "headBranch": head,
            "baseBranch": "main",
            "title": "Fix checkout null dereference",
            "body": "Guards null cart before reading items."
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        body["pullRequestUrl"],
        json!("https://github.com/acme/checkout/pull/41")
    );
    assert_eq!(body["pullRequestNumber"], json!(41));
    assert_eq!(body["hostPullRequestId"], json!(9_000_000_041_i64));
    assert_eq!(body["title"], json!("Fix checkout null dereference"));
    assert_eq!(body["isNew"], json!(true));
    // What opening it asked GitHub, after the tokens the Runner was handed before.
    let seen = github.seen().split_off(asked_before);
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].path, "/app/installations/4242/access_tokens");
    assert_eq!(
        seen[0].body,
        json!({
            "permissions": { "pull_requests": "write", "metadata": "read" },
            "repositories": ["checkout"],
        })
    );
    assert_eq!(seen[1].method, "POST");
    assert_eq!(seen[1].path, "/repos/acme/checkout/pulls");
    assert_eq!(seen[1].authorization, "Bearer installation-token-4242");
    assert_eq!(
        seen[1].body,
        json!({
            "base": "main",
            "head": head,
            "title": "Fix checkout null dereference",
            "body": "Guards null cart before reading items.",
            "draft": false,
        })
    );
    let recorded = store.recorded_pull_requests();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(body["pullRequestId"], json!(recorded[0].id));
    assert_eq!(
        recorded[0].pull_request_url.as_deref(),
        Some("https://github.com/acme/checkout/pull/41")
    );
    assert_eq!(recorded[0].pull_request_number, Some(41));
    assert_eq!(recorded[0].pull_request_id, Some(9_000_000_041));
    assert_eq!(recorded[0].ai_run_id.as_deref(), Some(task_id.as_str()));
    assert_eq!(recorded[0].ai_agent_id, None, "a Runner is no AIAgent row");
    assert_eq!(
        recorded[0].code_repository_id.as_deref(),
        Some(repo_id.as_str())
    );
    assert_eq!(recorded[0].head_ref_name.as_deref(), Some(head.as_str()));
    assert_eq!(recorded[0].base_ref_name.as_deref(), Some("main"));
    assert_eq!(recorded[0].repo_organization_name.as_deref(), Some("acme"));
    assert_eq!(recorded[0].repo_name.as_deref(), Some("checkout"));
    assert_eq!(recorded[0].pull_request_state, "open");
    let pr_url = body["pullRequestUrl"]
        .as_str()
        .ok_or("expected pullRequestUrl")?
        .to_string();

    // Asked again (an answer the Runner did not get), the one it opened is answered, and
    // GitHub is not asked again.
    let (st, again) = post_json(
        &app,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "codeRepositoryId": repo_id,
            "headBranch": head,
            "baseBranch": "main",
            "title": "Fix checkout null dereference",
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{again}");
    assert_eq!(again["pullRequestUrl"], json!(pr_url));
    assert_eq!(again["pullRequestId"], body["pullRequestId"]);
    assert_eq!(again["isNew"], json!(false));
    assert_eq!(
        github.seen().len(),
        asked_before + 2,
        "GitHub is not asked again"
    );
    assert_eq!(store.recorded_pull_requests().len(), 1);

    // update-task-status accepts InProgress (keeps run Running) then Completed.
    let (st, _) = post_json(
        &app,
        "/api/ai-agent-task/update-task-status",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "status": "InProgress",
            "statusMessage": "Running verification"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/update-task-status",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "status": "Completed",
            "statusMessage": "PR opened",
            "pullRequestUrls": [pr_url]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], json!("Completed"));

    // After terminal Completed, Work endpoints reject further data reads on that run!
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("Exception not found"));

    // Verify a Project Runner DOES receive repository setup/build/test commands - of the run it
    // claimed.
    let task2_id = Uuid::new_v4().to_string();
    store
        .create_code_fix_task(CodeFixTaskRecord {
            id: task2_id.clone(),
            project_id: project_id.clone(),
            task_type: "FixException".to_string(),
            status: "Queued".to_string(),
            source_id: Some(exc_id.clone()),
            pull_request_url: None,
        })
        .await?;
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task",
        json!({ "aiAgentId": project_runner_id, "aiAgentKey": project_runner_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["task"]["id"], json!(task2_id), "{body}");
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({
            "aiAgentId": project_runner_id,
            "aiAgentKey": project_runner_key,
            "taskId": task2_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["repositories"][0]["setupCommand"], json!("npm ci"));
    assert_eq!(
        body["repositories"][0]["buildCommand"],
        json!("npm run build")
    );
    assert_eq!(body["repositories"][0]["testCommand"], json!("npm test"));

    let events = store.list_run_events(&task_id).await?;
    let event_types: Vec<&str> = events.iter().map(|e| e.event_type.as_str()).collect();
    assert!(event_types.contains(&"ProgressLog"), "{event_types:?}");
    let opened = events
        .iter()
        .filter(|e| e.event_type == "ActionExecuted")
        .collect::<Vec<_>>();
    assert_eq!(opened.len(), 1, "{event_types:?}");
    assert_eq!(opened[0].tool_name.as_deref(), Some("open_pull_request"));
    assert_eq!(
        opened[0].result_summary,
        Some(json!({
            "message": format!("Opened pull request: Fix checkout null dereference \u{2014} {pr_url}")
        }))
    );
    assert!(event_types.contains(&"RunCompleted"), "{event_types:?}");
    Ok(())
}

#[tokio::test]
async fn pg_a_minified_exception_reaches_the_runner_as_its_source_maps_name_its_lines() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let enc_secret = "unit-test-encryption-secret-source-maps";
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "aiCurrentBalanceInUSDCents")
           VALUES ($1, 1, 'Source maps', $2, true, 10000)"#,
    )
    .bind(project_id)
    .bind(format!("source-maps-{project_id}"))
    .execute(&pool)
    .await?;
    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceLanguage")
           VALUES ($1, 1, $2, 'storefront', $3, 'TypeScript')"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("svc-{service_id}"))
    .execute(&pool)
    .await?;
    // Node's fixture map (`SourceMapResolver.test.ts`) for the release the exception was last
    // seen in.
    let source = [
        "export function greet(user) {",
        "  const name = user.name;",
        "  return `Hello, ${name}!`;",
        "}",
        "",
        "export function onSelect(item) {",
        "  return greet(item.owner);",
        "}",
    ]
    .join("\n");
    let map = json!({
        "version": 3,
        "names": ["greet", "name", "onSelect"],
        "sources": ["webpack://my-app/./src/greet.ts"],
        "sourcesContent": [source],
        "mappings": "AAAgBA,oBACRC,yBAIQC,eACPF",
    })
    .to_string();
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMap" ("_id", "version", "projectId", "serviceId", "serviceVersion", "bundlePath", "content", "sizeInBytes")
           VALUES ($1, 1, $2, $3, '2.0.0', 'assets/main.abc123.js', $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(service_id)
    .bind(&map)
    .bind(i32::try_from(map.len())?)
    .execute(&pool)
    .await?;
    let exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "message", "stackTrace", "exceptionType", "lastSeenInRelease")
           VALUES ($1, 1, $2, $3, 'owner is undefined', $4, 'TypeError', '2.0.0')"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(service_id)
    .bind("TypeError: owner is undefined\n    at e.minified (https://app.example.com/assets/main.abc123.js:1:46)")
    .execute(&pool)
    .await?;
    let runner_id = Uuid::new_v4();
    let runner_key = "source-maps-runner-key-0123456789abcdef";
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes")
           VALUES ($1, 1, $2, 'CI Runner', $3, $4, false, false, true, true)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{runner_id}"))
    .bind(encrypt(runner_key, enc_secret))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "runnerId")
           VALUES ($1, 1, $2, 'storefront', $3, 'GitHub', 'acme', 'storefront', 'main', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("repo-{runner_id}"))
    .bind(runner_id)
    .execute(&pool)
    .await?;

    let store =
        Arc::new(PgAiPipelinesStore::new(pool.clone()).with_encryption_keys(enc_secret, None));
    let task_id = Uuid::new_v4();
    let mut run = AiRunRecord::new(
        task_id.to_string(),
        project_id.to_string(),
        "CodeFix",
        "Queued",
    );
    run.code_fix_task_type = Some("FixException".to_string());
    run.triggered_by_telemetry_exception_id = Some(exc_id.to_string());
    store.create_run(run).await?;
    let state = Arc::new(AiState::over_store(
        default_provider(),
        Arc::new(RecordingLlm::default()),
        store.clone(),
    ));
    let app = build_app_pipelines_router(state);
    let agent = json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key });
    let (st, _) = post_json(&app, "/api/ai-agent/alive", agent.clone()).await?;
    assert_eq!(st, StatusCode::OK);
    let (st, body) = post_json(&app, "/api/ai-agent-task/get-pending-task", agent).await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["task"]["id"], json!(task_id.to_string()));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key, "taskId": task_id }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let exception = &body["exception"];
    // The trace as the release's source map names its line.
    assert_eq!(
        exception["stackTrace"],
        json!("TypeError: owner is undefined\n    at onSelect (src/greet.ts:6:17)")
    );
    let frame = &exception["resolvedFrames"][0];
    assert_eq!(frame["resolved"], json!(true));
    assert_eq!(
        frame["fileName"],
        json!("https://app.example.com/assets/main.abc123.js")
    );
    assert_eq!(frame["originalFileName"], json!("src/greet.ts"));
    assert_eq!(frame["originalLineNumber"], json!(6));
    assert_eq!(frame["originalColumnNumber"], json!(17));
    assert_eq!(frame["originalFunctionName"], json!("onSelect"));
    assert_eq!(frame["sourceCodeSnippet"]["highlightLine"], json!(6));
    assert_eq!(
        exception["resolvedFrames"].as_array().map(Vec::len),
        Some(1)
    );
    let source = exception["sourceCodeContext"].as_str().unwrap_or_default();
    assert!(
        source.starts_with("src/greet.ts:6 (onSelect)\n"),
        "{source}"
    );
    assert!(
        source.contains("> 6 | export function onSelect(item) {"),
        "{source}"
    );
    assert_eq!(exception["service"]["name"], json!("storefront"));

    // A release with no maps: as it was reported, with nothing beside it.
    sqlx::query(
        r#"UPDATE "TelemetryException" SET "lastSeenInRelease" = '2.0.1' WHERE "_id" = $1"#,
    )
    .bind(exc_id)
    .execute(&pool)
    .await?;
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key, "taskId": task_id }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        body["exception"]["stackTrace"],
        json!("TypeError: owner is undefined\n    at e.minified (https://app.example.com/assets/main.abc123.js:1:46)")
    );
    assert!(body["exception"].get("resolvedFrames").is_none(), "{body}");
    assert!(
        body["exception"].get("sourceCodeContext").is_none(),
        "{body}"
    );
    Ok(())
}

#[tokio::test]
async fn pg_code_fix_runner_auth_encrypted_keys_k8s_exclusion_and_fk_safe_prs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let enc_secret = "unit-test-encryption-secret-14097";

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "aiCurrentBalanceInUSDCents", "gitHubAppInstallationId")
           VALUES ($1, 1, 'CodeFix PG', $2, true, 10000, '4242')"#,
    )
    .bind(project_id)
    .bind(format!("codefix-pg-{project_id}"))
    .execute(&pool)
    .await?;

    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceLanguage")
           VALUES ($1, 1, $2, 'billing-svc', $3, 'Rust')"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("svc-{service_id}"))
    .execute(&pool)
    .await?;

    let exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "message", "stackTrace", "exceptionType", "fingerprint")
           VALUES ($1, 1, $2, $3, 'divide by zero', 'billing.rs:88', 'ArithmeticError', 'fp-div-0')"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(service_id)
    .execute(&pool)
    .await?;

    // Seed a Project Runner with an AES-256 encrypted key, a Kubernetes-agent Runner (must be rejected!),
    // and a CodeRepository assigned to the Project Runner with an encrypted secretToken.
    let runner_id = Uuid::new_v4();
    let runner_key_plain = "live-runner-secret-key-0123456789abcdef";
    let runner_key_enc = encrypt(runner_key_plain, enc_secret);
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes")
           VALUES ($1, 1, $2, 'CI Runner', $3, $4, false, false, true, true)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{runner_id}"))
    .bind(&runner_key_enc)
    .execute(&pool)
    .await?;

    // The Kubernetes agent chart's Runner, told by the name it registers with, and one that
    // was given another name, told by the posture it reports. Each has a key of its own.
    let mut k8s_runners = Vec::new();
    for (name, host_info, k8s_runner_key) in [
        (
            "kubernetes-agent/prod",
            json!({}),
            "k8s-agent-ingestion-key-0123456789abcdef",
        ),
        (
            "prod-cluster",
            json!({ "kubernetes": { "inCluster": true, "clusterIdentifier": "prod" } }),
            "k8s-agent-ingestion-key-fedcba9876543210",
        ),
    ] {
        let k8s_runner_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "hostInfo")
               VALUES ($1, 1, $2, $3, $4, $5, false, true, true, $6)"#,
        )
        .bind(k8s_runner_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("k8s-runner-{k8s_runner_id}"))
        .bind(k8s_runner_key)
        .bind(host_info)
        .execute(&pool)
        .await?;
        k8s_runners.push((k8s_runner_id, k8s_runner_key));
    }

    let repo_id = Uuid::new_v4();
    let repo_token_enc = encrypt("ghp_pg_encrypted_repo_token", enc_secret);
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "setupCommand", "runnerId", "secretToken", "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'billing', $3, 'GitHub', 'acme', 'billing', 'main', 'cargo fetch', $4, $5, '4242')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("repo-{repo_id}"))
    .bind(runner_id)
    .bind(&repo_token_enc)
    .execute(&pool)
    .await?;

    let store =
        Arc::new(PgAiPipelinesStore::new(pool.clone()).with_encryption_keys(enc_secret, None));
    let task_id = Uuid::new_v4();
    let mut run = AiRunRecord::new(
        task_id.to_string(),
        project_id.to_string(),
        "CodeFix",
        "Queued",
    );
    run.code_fix_task_type = Some("FixException".to_string());
    run.triggered_by_telemetry_exception_id = Some(exc_id.to_string());
    store.create_run(run).await?;

    let github = MockGitHub::default();
    let state = Arc::new(
        AiState::over_store(
            default_provider(),
            Arc::new(RecordingLlm::default()),
            store.clone(),
        )
        .with_github_app(Arc::new(github.serve().await?)),
    );
    let app = build_app_pipelines_router(state);

    // 1. Kubernetes-agent Runner MUST be rejected even with a matching key!
    for (k8s_runner_id, k8s_runner_key) in k8s_runners {
        let (st, _) = post_json(
            &app,
            "/api/ai-agent/alive",
            json!({ "aiAgentId": k8s_runner_id, "aiAgentKey": k8s_runner_key }),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // 2. Project Runner with encrypted key authenticates, heartbeats Runner table, counts & claims task!
    let (st, _) = post_json(
        &app,
        "/api/ai-agent/alive",
        json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key_plain }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let conn_status: Option<String> =
        sqlx::query_scalar(r#"SELECT "connectionStatus" FROM "Runner" WHERE "_id" = $1"#)
            .bind(runner_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(conn_status.as_deref(), Some("connected"));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task-count",
        json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key_plain }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["count"]["value"], json!(1));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task",
        json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key_plain }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["task"]["id"], json!(task_id.to_string()));

    // 3. Reads joined TelemetryException + Service and decrypted CodeRepository secretToken!
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key_plain,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["exception"]["service"]["name"], json!("billing-svc"));
    assert_eq!(body["exception"]["message"], json!("divide by zero"));

    // The installation's token for the repository, minted from the GitHub App the project
    // is bound to - never the token stored on the repository. An older Runner names no run, and
    // is served for the one it holds.
    for named in [Value::Null, json!(task_id)] {
        let (st, body) = post_json(
            &app,
            "/api/ai-agent-data/get-repository-token",
            json!({
                "aiAgentId": runner_id,
                "aiAgentKey": runner_key_plain,
                "taskId": named,
                "codeRepositoryId": repo_id,
            }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{named}: {body}");
        assert_eq!(body["token"], json!("installation-token-4242"));
        assert_ne!(body["token"], json!("ghp_pg_encrypted_repo_token"));
    }

    // 4. A Runner's pull request is opened on GitHub through the project's installation, and
    //    what GitHub answered is recorded - without the Runner in the AIAgent foreign key.
    let head = branch_of(&task_id.to_string());
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key_plain,
            "taskId": task_id,
            "codeRepositoryId": repo_id,
            "headBranch": head,
            "baseBranch": "main",
            "title": "Guard division by zero",
            "body": "Avoids panic when denominator is zero."
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        body["pullRequestUrl"],
        json!("https://github.com/acme/billing/pull/41")
    );
    let writes = github.writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].path, "/repos/acme/billing/pulls");
    assert_eq!(writes[0].authorization, "Bearer installation-token-4242");
    assert_eq!(writes[0].body["head"], json!(head));
    assert_eq!(writes[0].body["base"], json!("main"));
    let pr_record_id = Uuid::parse_str(
        body["pullRequestId"]
            .as_str()
            .ok_or("missing pullRequestId")?,
    )?;
    let pr_row = sqlx::query(
        r#"SELECT "aiAgentId", "aiRunId", "codeRepositoryId", "headRefName", "baseRefName",
                  "pullRequestUrl", "pullRequestNumber", "pullRequestId", "pullRequestState",
                  "repoOrganizationName", "repoName", "title"
           FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr_record_id)
    .fetch_one(&pool)
    .await?;
    let stored_agent: Option<Uuid> = pr_row.try_get("aiAgentId")?;
    assert_eq!(
        stored_agent, None,
        "Runner ID must not be written into AIAgent FK"
    );
    assert_eq!(pr_row.try_get::<Option<Uuid>, _>("aiRunId")?, Some(task_id));
    assert_eq!(
        pr_row.try_get::<Option<Uuid>, _>("codeRepositoryId")?,
        Some(repo_id)
    );
    assert_eq!(
        pr_row
            .try_get::<Option<String>, _>("headRefName")?
            .as_deref(),
        Some(head.as_str())
    );
    assert_eq!(
        pr_row
            .try_get::<Option<String>, _>("baseRefName")?
            .as_deref(),
        Some("main")
    );
    assert_eq!(
        pr_row
            .try_get::<Option<String>, _>("pullRequestUrl")?
            .as_deref(),
        Some("https://github.com/acme/billing/pull/41")
    );
    assert_eq!(
        pr_row.try_get::<Option<i32>, _>("pullRequestNumber")?,
        Some(41)
    );
    assert_eq!(
        pr_row.try_get::<Option<i64>, _>("pullRequestId")?,
        Some(9_000_000_041)
    );
    assert_eq!(pr_row.try_get::<String, _>("pullRequestState")?, "open");
    assert_eq!(
        pr_row
            .try_get::<Option<String>, _>("repoOrganizationName")?
            .as_deref(),
        Some("acme")
    );
    assert_eq!(
        pr_row.try_get::<Option<String>, _>("repoName")?.as_deref(),
        Some("billing")
    );
    assert_eq!(
        pr_row.try_get::<String, _>("title")?,
        "Guard division by zero"
    );
    let outcome_url: Option<String> = sqlx::query_scalar(
        r#"SELECT "taskOutcome"->>'pullRequestUrl' FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(task_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        outcome_url.as_deref(),
        Some("https://github.com/acme/billing/pull/41")
    );

    // 5. create-log persists ProgressLog into AIRunEvent & touches AIRun.lastHeartbeatAt.
    let (st, _) = post_json(
        &app,
        "/api/ai-agent-task-log/create-log",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key_plain,
            "taskId": task_id,
            "severity": "Information",
            "message": "Opened PR successfully"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let events = store.list_run_events(&task_id.to_string()).await?;
    assert!(events.iter().any(|e| e.event_type == "ProgressLog"));

    // 6. A step that ran a tool keeps it: its name, and on the transcript the arguments as
    //    executed and the output the model saw, cut to their caps. The arguments stay off
    //    `toolArguments`, which every member of the project reads.
    let (st, _) = post_json(
        &app,
        "/api/ai-agent-task-log/create-log",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key_plain,
            "taskId": task_id,
            "severity": "Information",
            "message": "Ran write_file",
            "toolName": "write_file",
            "toolArguments": { "path": "src/billing.rs", "content": "fn total() -> u64 { 0 }" },
            "toolResult": format!("Wrote src/billing.rs\n{}", "x".repeat(20_000)),
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (tool_name, tool_arguments, content_payload, summary): (
        Option<String>,
        Option<Value>,
        Option<Value>,
        Option<Value>,
    ) = sqlx::query_as(
        r#"SELECT "toolName", "toolArguments", "contentPayload", "resultSummary" FROM "AIRunEvent"
           WHERE "aiRunId" = $1 ORDER BY "sequence" DESC LIMIT 1"#,
    )
    .bind(task_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tool_name.as_deref(), Some("write_file"));
    assert_eq!(tool_arguments, None);
    assert_eq!(
        summary,
        Some(json!({ "severity": "Information", "message": "Ran write_file" }))
    );
    let payload = content_payload.ok_or("the step's transcript")?;
    assert_eq!(
        payload["responseToolCalls"],
        json!([{
            "name": "write_file",
            "arguments": { "path": "src/billing.rs", "content": "fn total() -> u64 { 0 }" },
        }])
    );
    let output = payload["toolResult"].as_str().ok_or("the tool's output")?;
    assert!(output.starts_with("Wrote src/billing.rs\n"));
    assert!(output.ends_with("\n… [truncated]"));
    assert_eq!(
        output.chars().count(),
        20_000 + "\n… [truncated]".chars().count()
    );
    assert_eq!(payload["isTruncated"], json!(true));

    // A step without a tool keeps no transcript.
    let (st, _) = post_json(
        &app,
        "/api/ai-agent-task-log/create-log",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key_plain,
            "taskId": task_id,
            "severity": "Information",
            "message": "Thinking",
            "toolResult": "ignored without a tool name",
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (tool_name, content_payload): (Option<String>, Option<Value>) = sqlx::query_as(
        r#"SELECT "toolName", "contentPayload" FROM "AIRunEvent"
           WHERE "aiRunId" = $1 ORDER BY "sequence" DESC LIMIT 1"#,
    )
    .bind(task_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tool_name, None);
    assert_eq!(content_payload, None);
    Ok(())
}

/// A repository of `project_id`, hosted at `hosted_at`, reached through `installation`.
fn repository(
    project_id: &str,
    hosted_at: &str,
    installation: Option<&str>,
) -> CodeFixRepositoryRecord {
    CodeFixRepositoryRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.to_string(),
        name: "web".to_string(),
        repository_hosted_at: hosted_at.to_string(),
        organization_name: "acme".to_string(),
        repository_name: "web".to_string(),
        repository_url: None,
        main_branch_name: "main".to_string(),
        setup_command: None,
        build_command: None,
        test_command: None,
        max_open_fix_pull_requests: None,
        github_app_installation_id: installation.map(ToString::to_string),
        gitlab_project_id: None,
        secret_token: None,
        connection_provider: None,
        connection_host_url: None,
        connection_credentials: None,
    }
}

/// A project Runner and the routes it asks, over `store`, with `github_app` as the server's
/// GitHub App (or none).
fn runner_app(
    store: &Arc<InMemoryAiPipelinesStore>,
    project_id: &str,
    github_app: Option<ou_ai::GitHubApp>,
) -> (axum::Router, String, &'static str) {
    let runner_id = Uuid::new_v4().to_string();
    let runner_key = "project-runner-key-0123456789abcdefgh";
    store.register_runner(AiAgentRecord {
        id: runner_id.clone(),
        project_id: Some(project_id.to_string()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::Runner,
        key: runner_key.to_string(),
    });
    let mut state = AiState::over_store(
        default_provider(),
        Arc::new(RecordingLlm::default()),
        store.clone(),
    );
    if let Some(app) = github_app {
        state = state.with_github_app(Arc::new(app));
    }
    (
        build_app_pipelines_router(Arc::new(state)),
        runner_id,
        runner_key,
    )
}

/// A run of `task_type` the Runner `runner_id` claimed and is working.
async fn running_run(
    store: &Arc<InMemoryAiPipelinesStore>,
    project_id: &str,
    runner_id: &str,
    task_type: &str,
    task_context: Option<Value>,
) -> Result<String, Box<dyn std::error::Error>> {
    let run_id = Uuid::new_v4().to_string();
    let mut run = AiRunRecord::new(run_id.clone(), project_id.to_string(), "CodeFix", "Running");
    run.code_fix_task_type = Some(task_type.to_string());
    run.ai_agent_id = Some(runner_id.to_string());
    run.task_context = task_context;
    store.create_run(run).await?;
    Ok(run_id)
}

#[tokio::test]
async fn no_pull_request_is_made_up_where_this_server_cannot_open_one() -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let project_id = Uuid::new_v4().to_string();
    store.bind_project_github_installation(&project_id, "4242");
    let github = MockGitHub::default();
    let (app, runner_id, runner_key) = runner_app(&store, &project_id, Some(github.serve().await?));

    let ask = |run_id: &str, repository_id: &str| {
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key,
            "taskId": run_id,
            "codeRepositoryId": repository_id,
            "headRefName": branch_of(run_id),
            "baseRefName": "main",
            "title": "Fix the checkout",
            "body": "Guards a null cart.",
        })
    };
    let refused = |reply: &Value| reply["message"].as_str().unwrap_or_default().to_string();

    // A host this server cannot open one on yet: none is opened, none recorded.
    for (hosted_at, message) in [
        ("GitLab", "This OneUptime server cannot open a merge request on GitLab yet, so it opened none and recorded none for this task."),
        ("Forgejo", "This OneUptime server cannot open a pull request on Forgejo yet, so it opened none and recorded none for this task."),
        ("Git", "A Git repository gets a pushed branch, not a pull request: OneUptime has no API to open one on its server."),
    ] {
        let repo = repository(&project_id, hosted_at, None);
        store.seed_code_repository(repo.clone());
        let run_id = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
        let (st, reply) =
            post_json(&app, "/api/ai-agent-data/open-pull-request", ask(&run_id, &repo.id)).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{hosted_at}: {reply}");
        assert_eq!(refused(&reply), message);
        assert!(reply.get("pullRequestUrl").is_none(), "{reply}");
    }

    // A GitHub repository whose installation is not its project's.
    let unbound = repository(&project_id, "GitHub", Some("9999"));
    store.seed_code_repository(unbound.clone());
    let run_id = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/open-pull-request",
        ask(&run_id, &unbound.id),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused(&reply),
        "This repository's GitHub App installation is not connected to its project. Please reconnect the GitHub App from Project Settings."
    );

    // A task that opens no pull request, and a request from Code in another repository.
    let bound = repository(&project_id, "GitHub", Some("4242"));
    store.seed_code_repository(bound.clone());
    let review = running_run(
        &store,
        &project_id,
        &runner_id,
        "GitHubPullRequestReview",
        None,
    )
    .await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/open-pull-request",
        ask(&review, &bound.id),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused(&reply),
        "This task opens no pull request: it works on one that is open already, or changes nothing."
    );
    let request_id = running_run(&store, &project_id, &runner_id, "CodeRequest", None).await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/open-pull-request",
        ask(&request_id, &bound.id),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused(&reply),
        "This task was asked in another repository, and works only there."
    );

    // A repository of another project.
    let elsewhere = repository(&Uuid::new_v4().to_string(), "GitHub", Some("4242"));
    store.seed_code_repository(elsewhere.clone());
    let run_id = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/open-pull-request",
        ask(&run_id, &elsewhere.id),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused(&reply),
        "OneUptime could not find this code repository in the task's project. Send the codeRepositoryId of one of its repositories."
    );

    // Its own branch into itself.
    let mut same_branch = ask(&run_id, &bound.id);
    same_branch["baseRefName"] = same_branch["headRefName"].clone();
    let (st, _) = post_json(&app, "/api/ai-agent-data/open-pull-request", same_branch).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // None of these asked GitHub for anything, and nothing was recorded.
    assert!(github.seen().is_empty(), "{:?}", github.seen());
    assert!(store.recorded_pull_requests().is_empty());

    // GitHub refusing to open it: what GitHub said is answered, and nothing is recorded.
    let refusing = MockGitHub::refusing_pull_requests();
    let (refusing_app, refusing_runner, refusing_key) =
        runner_app(&store, &project_id, Some(refusing.serve().await?));
    let run_id = running_run(&store, &project_id, &refusing_runner, "FixException", None).await?;
    let mut refused_ask = ask(&run_id, &bound.id);
    refused_ask["aiAgentId"] = json!(refusing_runner);
    refused_ask["aiAgentKey"] = json!(refusing_key);
    let (st, reply) = post_json(
        &refusing_app,
        "/api/ai-agent-data/open-pull-request",
        refused_ask,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused(&reply),
        "GitHub did not open the pull request. Validation Failed (No commits between main and the branch)"
    );
    assert_eq!(refusing.writes().len(), 1);
    assert!(store.recorded_pull_requests().is_empty());

    // A server with no GitHub App opens none either - and does not tell the Runner it will.
    let (bare_app, bare_runner, bare_key) = runner_app(&store, &project_id, None);
    let run_id = running_run(&store, &project_id, &bare_runner, "FixException", None).await?;
    let mut bare_ask = ask(&run_id, &bound.id);
    bare_ask["aiAgentId"] = json!(bare_runner);
    bare_ask["aiAgentKey"] = json!(bare_key);
    let (st, reply) =
        post_json(&bare_app, "/api/ai-agent-data/open-pull-request", bare_ask).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused(&reply),
        "This OneUptime server has no GitHub App configured (GITHUB_APP_ID and GITHUB_APP_PRIVATE_KEY are not set), so it cannot open pull requests or post reviews on GitHub."
    );
    assert!(store.recorded_pull_requests().is_empty());
    // Nor does it hand out a token stored on the repository: a GitHub repository's token
    // is minted from the GitHub App, or there is none.
    let mut tokened = bound.clone();
    tokened.id = Uuid::new_v4().to_string();
    tokened.secret_token = Some("ghp_stored_token".to_string());
    store.seed_code_repository(tokened.clone());
    let (st, reply) = post_json(
        &bare_app,
        "/api/ai-agent-data/get-repository-token",
        json!({
            "aiAgentId": bare_runner,
            "aiAgentKey": bare_key,
            "taskId": run_id,
            "codeRepositoryId": tokened.id,
            "codeFixCapabilities": ["serverOpensPullRequests"],
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(
        refused(&reply),
        "This OneUptime server has no GitHub App configured (GITHUB_APP_ID and GITHUB_APP_PRIVATE_KEY are not set), so it cannot open pull requests or post reviews on GitHub."
    );
    assert!(!reply.to_string().contains("ghp_stored_token"));
    Ok(())
}

#[tokio::test]
async fn a_github_token_is_minted_only_for_a_bound_installation_and_as_narrow_as_the_run(
) -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let project_id = Uuid::new_v4().to_string();
    store.bind_project_github_installation(&project_id, "4242");
    let github = MockGitHub::default();
    let (app, runner_id, runner_key) = runner_app(&store, &project_id, Some(github.serve().await?));
    let ask = |run_id: &str, repository_id: &str| {
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key,
            "taskId": run_id,
            "codeRepositoryId": repository_id,
            "codeFixCapabilities": ["serverOpensPullRequests"],
        })
    };
    let message = |reply: &Value| reply["message"].as_str().unwrap_or_default().to_string();

    // No installation on the repository, or one its project is not bound to: no token.
    let uninstalled = repository(&project_id, "GitHub", None);
    store.seed_code_repository(uninstalled.clone());
    let run_id = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        ask(&run_id, &uninstalled.id),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        message(&reply),
        "No GitHub App installation ID found for this repository"
    );
    let unbound = repository(&project_id, "GitHub", Some("9999"));
    store.seed_code_repository(unbound.clone());
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        ask(&run_id, &unbound.id),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        message(&reply),
        "This repository's GitHub App installation is not connected to its project. Please reconnect the GitHub App from Project Settings."
    );
    assert!(github.seen().is_empty(), "{:?}", github.seen());

    // A review reads: its token cannot push, and OneUptime opens nothing for it. It is
    // handed one even where fix pull requests are paused: it adds none to review.
    let mut paused = repository(&project_id, "GitHub", Some("4242"));
    paused.max_open_fix_pull_requests = Some(0);
    store.seed_code_repository(paused.clone());
    let review = running_run(
        &store,
        &project_id,
        &runner_id,
        "GitHubPullRequestReview",
        None,
    )
    .await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        ask(&review, &paused.id),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(reply["token"], json!("installation-token-4242"));
    assert_eq!(reply["serverOpensPullRequest"], json!(false));
    let minted = github.seen().pop().ok_or("GitHub was asked for a token")?;
    assert_eq!(minted.path, "/app/installations/4242/access_tokens");
    assert_eq!(
        minted.body["permissions"],
        json!({"contents": "read", "metadata": "read"})
    );
    assert_eq!(minted.body["repositories"], json!(["web"]));

    // A fix that would open another pull request is stopped there.
    let fix = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
    let asked_before = github.seen().len();
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        ask(&fix, &paused.id),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        message(&reply),
        "AI fix pull requests are blocked for repository acme/web \u{2014} its \"Max Open Fix Pull Requests\" setting is 0. Raise or unset the setting on the repository's Settings page to allow AI fix pull requests again."
    );
    assert_eq!(github.seen().len(), asked_before);
    Ok(())
}

/// A Runner before 13.0.5 names no run when it asks for a repository's token. A project's own is
/// served for the fix it works on there, as if it had named it.
#[tokio::test]
async fn a_projects_runner_that_names_no_run_is_given_the_token_of_the_fix_it_works_on(
) -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let project_id = Uuid::new_v4().to_string();
    store.bind_project_github_installation(&project_id, "4242");
    let github = MockGitHub::default();
    let (app, runner_id, runner_key) = runner_app(&store, &project_id, Some(github.serve().await?));
    let repo = repository(&project_id, "GitHub", Some("4242"));
    let elsewhere = repository(&project_id, "GitHub", Some("4242"));
    let foreign = repository(&Uuid::new_v4().to_string(), "GitHub", Some("4242"));
    for repo in [&repo, &elsewhere, &foreign] {
        store.seed_code_repository(repo.clone());
    }
    let ask = |repository_id: &str| {
        let asked = json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key,
            "codeRepositoryId": repository_id,
        });
        post_json(&app, "/api/ai-agent-data/get-repository-token", asked)
    };
    let not_found = json!("Code repository not found");

    // It works on nothing, and then in another repository.
    let (st, reply) = ask(&repo.id).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(reply["message"], not_found);
    let other = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
    assert!(store.link_run_to_repository(&other, &elsewhere.id).await?);
    let (st, reply) = ask(&repo.id).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(reply["message"], not_found);
    assert!(github.seen().is_empty(), "{:?}", github.seen());

    // A fix that has not found its repository yet: it works in this one from now on.
    let fix = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
    let (st, reply) = ask(&repo.id).await?;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(reply["token"], json!("installation-token-4242"));
    assert_eq!(reply["serverOpensPullRequest"], json!(false));
    let minted = github.seen().pop().ok_or("GitHub was asked for a token")?;
    assert_eq!(
        minted.body["permissions"],
        json!({"contents": "write", "pull_requests": "write", "metadata": "read"})
    );
    let run = store.get_run(&fix).await?.ok_or("the fix")?;
    assert_eq!(run.code_repository_id.as_deref(), Some(repo.id.as_str()));

    // Another project's repository stays missing, and so does this one once the fix is over.
    let (st, reply) = ask(&foreign.id).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(reply["message"], not_found);
    let over = AiRunUpdate {
        status: Some("Completed".to_string()),
        ..AiRunUpdate::default()
    };
    store.update_run(&fix, over).await?.ok_or("the fix")?;
    let (st, reply) = ask(&repo.id).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(reply["message"], not_found);
    Ok(())
}

/// `count` open AI fix pull requests of `repo`.
async fn open_pull_requests(
    store: &Arc<InMemoryAiPipelinesStore>,
    repo: &CodeFixRepositoryRecord,
    count: usize,
) -> TestResult {
    for n in 0..count {
        let mut pr = ou_ai::store::PullRequestRecord::new_open(
            Uuid::new_v4().to_string(),
            repo.project_id.clone(),
            format!("Fix {n}"),
        );
        pr.code_repository_id = Some(repo.id.clone());
        pr.repo_organization_name = Some(repo.organization_name.clone());
        pr.repo_name = Some(repo.repository_name.clone());
        store.record_pull_request(pr).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_repositorys_own_max_open_fix_pull_requests_decides_whether_a_fix_may_open_another(
) -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let project_id = Uuid::new_v4().to_string();
    store.bind_project_github_installation(&project_id, "4242");
    let github = MockGitHub::default();
    let (app, runner_id, runner_key) = runner_app(&store, &project_id, Some(github.serve().await?));
    let ask = |run_id: &str, repository_id: &str| {
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key,
            "taskId": run_id,
            "codeRepositoryId": repository_id,
            "codeFixCapabilities": ["serverOpensPullRequests"],
        })
    };
    let repository_with = |name: &str, cap: Option<i32>| {
        let mut repo = repository(&project_id, "GitHub", Some("4242"));
        repo.repository_name = name.to_string();
        repo.max_open_fix_pull_requests = cap;
        store.seed_code_repository(repo.clone());
        repo
    };

    // No cap set: as every AI limit, none until someone sets it, however many are open.
    let uncapped = repository_with("uncapped", None);
    open_pull_requests(&store, &uncapped, 6).await?;
    let fix = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        ask(&fix, &uncapped.id),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(reply["token"], json!("installation-token-4242"));
    assert_eq!(reply["repositoryName"], json!("uncapped"));

    // 0, or less, pauses them.
    for (name, cap) in [("paused", 0), ("below-zero", -1)] {
        let paused = repository_with(name, Some(cap));
        let fix = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
        let asked_before = github.seen().len();
        let (st, reply) = post_json(
            &app,
            "/api/ai-agent-data/get-repository-token",
            ask(&fix, &paused.id),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{reply}");
        assert_eq!(
            reply["message"],
            json!(format!("AI fix pull requests are blocked for repository acme/{name} \u{2014} its \"Max Open Fix Pull Requests\" setting is 0. Raise or unset the setting on the repository's Settings page to allow AI fix pull requests again."))
        );
        assert_eq!(github.seen().len(), asked_before);
    }

    // A number caps them: a fix opens another while fewer are open.
    let full = repository_with("full", Some(2));
    open_pull_requests(&store, &full, 2).await?;
    let fix = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
    let asked_before = github.seen().len();
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        ask(&fix, &full.id),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(
        reply["message"],
        json!("Repository acme/full is at its open AI fix pull request cap (2 open of a maximum 2). Review and merge or close the open AI pull requests to free a slot, or raise the \"Max Open Fix Pull Requests\" setting on the repository's Settings page, or clear it for no cap.")
    );
    assert_eq!(github.seen().len(), asked_before);

    let room = repository_with("room", Some(3));
    open_pull_requests(&store, &room, 2).await?;
    let fix = running_run(&store, &project_id, &runner_id, "FixException", None).await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        ask(&fix, &room.id),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(reply["repositoryName"], json!("room"));
    Ok(())
}

#[tokio::test]
async fn an_ai_review_is_posted_on_the_runs_own_pull_request_or_refused() -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let project_id = Uuid::new_v4().to_string();
    store.bind_project_github_installation(&project_id, "4242");
    let repo = repository(&project_id, "GitHub", Some("4242"));
    store.seed_code_repository(repo.clone());
    let github = MockGitHub::default();
    let (app, runner_id, runner_key) = runner_app(&store, &project_id, Some(github.serve().await?));
    let conversation = |command: &str, number: Value, installation: &str| {
        json!({
            "github": {
                "codeRepositoryId": repo.id,
                "installationId": installation,
                "organizationName": "acme",
                "repositoryName": "web",
                "commandType": command,
                "instruction": "please review",
                "pullRequestNumber": number,
            }
        })
    };
    let review = |run_id: &str| {
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key,
            "taskId": run_id,
            "body": "One thing to look at.",
            "event": "APPROVE",
            "comments": [
                { "path": "src/cart.ts", "line": 12, "body": "This can be null." },
                { "path": "src/cart.ts", "line": 0, "body": "No line: dropped." }
            ],
        })
    };

    // The run's own pull request gets the review, as a comment - whatever the worker asks.
    let run_id = running_run(
        &store,
        &project_id,
        &runner_id,
        "GitHubPullRequestReview",
        Some(conversation("Review", json!(7), "4242")),
    )
    .await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/post-github-review",
        review(&run_id),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(
        reply,
        json!({
            "success": true,
            "reviewUrl": "https://github.com/acme/web/pull/7#pullrequestreview-77",
            "inlineCommentsRequested": 1,
        })
    );
    let writes = github.writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].path, "/repos/acme/web/pulls/7/reviews");
    assert_eq!(writes[0].authorization, "Bearer installation-token-4242");
    assert_eq!(
        writes[0].body,
        json!({
            "body": "One thing to look at.",
            "event": "COMMENT",
            "comments": [{ "path": "src/cart.ts", "line": 12, "side": "RIGHT", "body": "This can be null." }],
        })
    );

    // Not a review: a revision of the pull request, or an issue's fix.
    let revise = running_run(
        &store,
        &project_id,
        &runner_id,
        "GitHubPullRequestRevision",
        Some(conversation("Revise", json!(7), "4242")),
    )
    .await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/post-github-review",
        review(&revise),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This task is not a pull request review, so it cannot post one.")
    );

    // An installation that is no longer the project's.
    let moved = running_run(
        &store,
        &project_id,
        &runner_id,
        "GitHubPullRequestReview",
        Some(conversation("Review", json!(7), "5555")),
    )
    .await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/post-github-review",
        review(&moved),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This repository's GitHub App installation is not connected to its project. Please reconnect the GitHub App from Project Settings.")
    );

    // A review with nothing to say.
    let mut empty = review(&run_id);
    empty["body"] = json!("   ");
    let (st, reply) = post_json(&app, "/api/ai-agent-data/post-github-review", empty).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(reply["message"], json!("body is required"));
    assert_eq!(github.writes().len(), 1, "nothing more was posted");

    // A server with no GitHub App posts nothing, and says so.
    let (bare_app, bare_runner, bare_key) = runner_app(&store, &project_id, None);
    let bare_run = running_run(
        &store,
        &project_id,
        &bare_runner,
        "GitHubPullRequestReview",
        Some(conversation("Review", json!(7), "4242")),
    )
    .await?;
    let mut bare_review = review(&bare_run);
    bare_review["aiAgentId"] = json!(bare_runner);
    bare_review["aiAgentKey"] = json!(bare_key);
    let (st, reply) = post_json(
        &bare_app,
        "/api/ai-agent-data/post-github-review",
        bare_review,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This OneUptime server has no GitHub App configured (GITHUB_APP_ID and GITHUB_APP_PRIVATE_KEY are not set), so it cannot open pull requests or post reviews on GitHub.")
    );
    Ok(())
}

/// What the coding agent sends for one model call of `run_id`: the conversation so far, and
/// the tools it may call.
#[tokio::test]
async fn a_github_run_is_told_its_conversation_its_changed_files_and_its_ci_repair() -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let project_id = Uuid::new_v4().to_string();
    store.bind_project_github_installation(&project_id, "4242");
    let mut repo = repository(&project_id, "GitHub", Some("4242"));
    repo.setup_command = Some("npm ci".to_string());
    store.seed_code_repository(repo.clone());
    let github = MockGitHub::default();
    let (app, runner_id, runner_key) = runner_app(&store, &project_id, Some(github.serve().await?));
    let token = format!("ghp_{}", "a".repeat(36));
    let ci_repair = |number: i64| {
        json!({
            "pullRequestRecordId": Uuid::new_v4().to_string(),
            "codeRepositoryId": repo.id,
            "pullRequestNumber": number,
            "headRefName": "fix/cart-total",
            "headSha": "abc1234",
            "attemptNumber": 1,
            "maxAttempts": 2,
            "triggerSource": "github_check_run",
            "failingCheckNames": ["build", " "],
            "failureSummary": "error TS2322: Type 'string' is not assignable to type 'number'.",
        })
    };
    let details = |run_id: &str| json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key, "taskId": run_id });

    // A CI repair of pull request #7: the pull request, its files and its thread are read
    // from GitHub now, with the failing CI the run was started for.
    let repair = running_run(
        &store,
        &project_id,
        &runner_id,
        "GitHubPullRequestRevision",
        Some(json!({
            "github": {
                "codeRepositoryId": repo.id,
                "installationId": "4242",
                "organizationName": "acme",
                "repositoryName": "web",
                "commandType": "Revise",
                "instruction": format!("fix the build, the token is {token}"),
                "triggeredByLogin": "alice",
                "pullRequestNumber": 7,
                "pullRequestHeadRefName": "fix/cart-total",
                "isPullRequestFromFork": false,
            },
            "ciFailureAutoRepair": ci_repair(7),
        })),
    )
    .await?;
    let (st, mut reply) = post_json(
        &app,
        "/api/ai-agent-data/get-github-task-details",
        details(&repair),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reply}");
    // What a GitHub user wrote is redacted before it leaves the server.
    let instruction = reply["instruction"].take();
    let instruction = instruction.as_str().unwrap_or_default();
    assert!(
        instruction.starts_with("fix the build, the token is ") && !instruction.contains(&token),
        "{instruction}"
    );
    assert_eq!(
        reply,
        json!({
            "taskType": "GitHubPullRequestRevision",
            "commandType": "Revise",
            "instruction": null,
            "triggeredByLogin": "alice",
            "repository": {
                "id": repo.id,
                "name": "web",
                "organizationName": "acme",
                "repositoryName": "web",
                "mainBranchName": "main",
                "setupCommand": "npm ci",
                "buildCommand": null,
                "testCommand": null,
            },
            "issue": null,
            "pullRequest": {
                "number": 7,
                "title": "Fix the cart total",
                "body": "The total skips the discount.",
                "htmlUrl": "https://github.com/acme/web/pull/7",
                "headRefName": "fix/cart-total",
                "isFromFork": false,
                "headSha": "abc1234",
                "baseRefName": "main",
                "authorLogin": "alice",
                "changedFilesCount": 2,
                "additions": 3,
                "deletions": 1,
            },
            "files": [
                { "filename": "src/cart.ts", "status": "modified", "additions": 2, "deletions": 1, "patch": "@@ -1 +1,2 @@\n-total\n+total - discount\n+// checked" },
                { "filename": "assets/cart.png", "status": "added", "additions": 1, "deletions": 0, "patch": null },
            ],
            "filesTruncated": false,
            "comments": [
                { "authorLogin": "alice", "isBot": false, "body": "CI fails on the cart.", "createdAt": "2026-12-16T10:00:00Z" },
                { "authorLogin": "oneuptime-app[bot]", "isBot": true, "body": "On it.", "createdAt": "2026-12-16T10:05:00Z" },
            ],
            "ciRepair": {
                "attemptNumber": 1,
                "maxAttempts": 2,
                "triggerSource": "github_check_run",
                "headSha": "abc1234",
                "failingCheckNames": ["build"],
                "failureSummary": "error TS2322: Type 'string' is not assignable to type 'number'.",
            },
        })
    );
    // Read as the App, with a token of the run's own installation; nothing is written.
    let reads: Vec<_> = github
        .seen()
        .into_iter()
        .filter(|seen| seen.method == "GET")
        .collect();
    assert_eq!(reads.len(), 3, "{reads:?}");
    assert!(
        reads
            .iter()
            .all(|seen| seen.authorization == "Bearer installation-token-4242"),
        "{reads:?}"
    );
    assert!(github.writes().is_empty());

    // An issue's fix is told the issue, with no files and no CI repair.
    let issue_fix = running_run(
        &store,
        &project_id,
        &runner_id,
        "GitHubIssueFix",
        Some(json!({
            "github": {
                "codeRepositoryId": repo.id,
                "installationId": "4242",
                "organizationName": "acme",
                "repositoryName": "web",
                "commandType": "Fix",
                "instruction": "please fix",
                "issueNumber": 9,
            }
        })),
    )
    .await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/get-github-task-details",
        details(&issue_fix),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(
        reply["issue"],
        json!({
            "number": 9,
            "title": "Checkout fails on Safari",
            "body": "",
            "htmlUrl": "https://github.com/acme/web/issues/9",
            "labels": ["bug"],
            "authorLogin": "bob",
        })
    );
    assert_eq!(reply["pullRequest"], Value::Null);
    assert_eq!(reply["files"], json!([]));
    assert_eq!(reply["filesTruncated"], json!(false));
    assert_eq!(reply["comments"], json!([]));
    assert_eq!(reply["ciRepair"], Value::Null);
    assert_eq!(reply["triggeredByLogin"], Value::Null);

    // A CI repair of a GitLab merge request whose connection cannot be reached is refused, not
    // answered as no pull request.
    let gitlab_repair = running_run(
        &store,
        &project_id,
        &runner_id,
        "GitHubPullRequestRevision",
        Some(json!({
            "codeHostPullRequest": { "provider": "GitLab", "codeRepositoryId": repo.id, "pullRequestNumber": 3 },
            "ciFailureAutoRepair": ci_repair(3),
        })),
    )
    .await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/get-github-task-details",
        details(&gitlab_repair),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("The repository connection for this task is no longer reachable.")
    );

    // A server with no GitHub App says so.
    let (no_app, other_runner, other_key) = runner_app(&store, &project_id, None);
    let issue_fix = running_run(
        &store,
        &project_id,
        &other_runner,
        "GitHubIssueFix",
        Some(json!({
            "github": {
                "codeRepositoryId": repo.id,
                "installationId": "4242",
                "organizationName": "acme",
                "repositoryName": "web",
                "commandType": "Fix",
                "issueNumber": 9,
            }
        })),
    )
    .await?;
    let (st, reply) = post_json(
        &no_app,
        "/api/ai-agent-data/get-github-task-details",
        json!({ "aiAgentId": other_runner, "aiAgentKey": other_key, "taskId": issue_fix }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This OneUptime server has no GitHub App configured (GITHUB_APP_ID and GITHUB_APP_PRIVATE_KEY are not set), so it cannot read this task's issue or pull request from GitHub.")
    );
    Ok(())
}

fn completion_request(runner_id: Uuid, runner_key: &str, run_id: Uuid) -> Value {
    json!({
        "aiAgentId": runner_id,
        "aiAgentKey": runner_key,
        "taskId": run_id,
        "messages": [
            { "role": "system", "content": "You fix code." },
            { "role": "user", "content": "Fix the divide by zero." }
        ],
        "tools": [
            { "name": "read_file", "description": "Reads a file.", "inputSchema": { "type": "object" } }
        ]
    })
}

#[tokio::test]
async fn pg_the_coding_agent_is_held_to_its_runs_limits_and_told_them_with_each_answer(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let secret = "unit-test-encryption-secret-run-limits";

    // A project that allows 2 model calls and 30 minutes per run, and 15 minutes per command.
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "aiCurrentBalanceInUSDCents",
                                  "aiRunMaxModelCalls", "aiRunTimeLimitInMinutes", "aiRunCommandTimeLimitInMinutes")
           VALUES ($1, 1, 'Run limits', $2, true, 10000, 2, 30, 15)"#,
    )
    .bind(project_id)
    .bind(format!("run-limits-{project_id}"))
    .execute(&pool)
    .await?;
    let provider_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "name", "slug", "llmType", "modelName", "isGlobalLlm", "isDefault")
           VALUES ($1, 1, 'Global model', $2, 'OpenAI', 'gpt-4o-mini', true, true)"#,
    )
    .bind(provider_id)
    .bind(format!("global-model-{provider_id}"))
    .execute(&pool)
    .await?;
    let runner_id = Uuid::new_v4();
    let runner_key = "run-limits-runner-key-0123456789abcdef";
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes")
           VALUES ($1, 1, $2, 'CI Runner', $3, $4, false, false, true, true)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{runner_id}"))
    .bind(encrypt(runner_key, secret))
    .execute(&pool)
    .await?;
    // A project's Runner works for the repositories that pick it.
    let repository_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "runnerId")
           VALUES ($1, 1, $2, 'billing', $3, 'GitHub', 'acme', 'billing', 'main', $4)"#,
    )
    .bind(repository_id)
    .bind(project_id)
    .bind(format!("repo-{repository_id}"))
    .bind(runner_id)
    .execute(&pool)
    .await?;

    let pipelines =
        Arc::new(PgAiPipelinesStore::new(pool.clone()).with_encryption_keys(secret, None));
    let run_id = Uuid::new_v4();
    let mut run = AiRunRecord::new(
        run_id.to_string(),
        project_id.to_string(),
        "CodeFix",
        "Running",
    );
    run.code_fix_task_type = Some("FixException".to_string());
    run.ai_agent_id = Some(runner_id.to_string());
    run.started_at = Some(chrono::Utc::now() - chrono::Duration::minutes(1));
    pipelines.create_run(run).await?;

    // Every call through the project's AI service, logged against the run, as the server runs it.
    let crud = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig {
            encryption_secret: secret.to_string(),
            hooks: ou_db_pg::PgHookRegistry::new(),
            ..ou_db_pg::PgServiceConfig::default()
        },
    ));
    let ai_store = Arc::new(ou_ai::store::pg::PgAiStore::new(pool.clone(), crud));
    let usage = ou_ai::usage::AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        ou_ai::daily_usage::AiDailyUsageCounter::without_valkey(),
        false,
    );
    let ai_billing = ou_ai::billing::AiBilling::new(
        ai_store.clone(),
        ou_ai::billing::RechargeGuard::without_valkey(),
        false,
        None,
    );
    let model = Arc::new(RecordingLlm::default());
    let service = Arc::new(AiService::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        usage,
        ai_billing.clone(),
        model.clone(),
    ));
    let state = AiState::over_store(default_provider(), model.clone(), pipelines.clone())
        .with_project_llm(service)
        .with_log_store(ai_store.clone())
        .with_live_billing(ai_billing, ai_store.clone());
    let app = build_app_pipelines_router(Arc::new(state));
    let started_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar(r#"SELECT "startedAt" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_id)
            .fetch_one(&pool)
            .await?;

    // 1. The first call is answered with the run's limits and what it has used: this call.
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/llm-completion",
        completion_request(runner_id, runner_key, run_id),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(reply["toolCalls"][0]["name"], json!("read_file"));
    // The model's window, for the worker to size its conversation to: gpt-4o-mini's.
    assert_eq!(reply["contextWindowTokens"], json!(128_000));
    let limits = &reply["limits"];
    assert_eq!(limits["maxModelCalls"], json!(2));
    assert_eq!(limits["maxToolCalls"], Value::Null);
    assert_eq!(limits["maxTokens"], Value::Null);
    assert_eq!(limits["timeLimitInMinutes"], json!(30));
    assert_eq!(limits["timeLimitSource"], json!("Project"));
    assert_eq!(limits["commandTimeLimitInMinutes"], json!(15));
    assert_eq!(limits["modelCallsUsed"], json!(1));
    assert_eq!(limits["toolCallsUsed"], json!(0));
    assert_eq!(limits["tokensUsed"], json!(140));
    assert_eq!(limits["lastCallTokens"], json!(140));
    let deadline = (started_at + chrono::Duration::minutes(30))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    assert_eq!(limits["deadlineAt"], json!(deadline));
    let time_left = limits["timeLeftMs"].as_i64().ok_or("timeLeftMs")?;
    assert!(
        (27 * 60_000..=29 * 60_000).contains(&time_left),
        "{time_left}"
    );
    // A Runner from before the run limits winds down on its old budget, or the project's cap.
    assert_eq!(
        reply["budget"],
        json!({
            "completionCallsUsed": 1,
            "maxCompletionCalls": 2,
            "outputTokensUsed": 40,
            "maxOutputTokens": 100_000,
            "toolCallsUsed": 0,
            "maxToolCalls": 12,
        })
    );
    let logged: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "LlmLog" WHERE "aiRunId" = $1"#)
        .bind(run_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(logged, 1, "the call is the run's own AI Log");

    // 2. The second is counted from the run's AI Logs, not from what the worker says.
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/llm-completion",
        completion_request(runner_id, runner_key, run_id),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(reply["limits"]["modelCallsUsed"], json!(2));
    assert_eq!(reply["limits"]["tokensUsed"], json!(280));
    assert_eq!(reply["budget"]["outputTokensUsed"], json!(80));

    // 3. A third is past the project's cap: refused, naming the setting, and the model is not asked.
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/llm-completion",
        completion_request(runner_id, runner_key, run_id),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This run has made 2 model calls, this project's limit per run, so it may make no more. Change it in Project Settings → AI → AI Features → More settings → Limits per run.")
    );
    assert_eq!(model.seen_tools.lock().len(), 2);

    // 4. With no cap, a run whose time is up is served its answer: without tools, and the
    //    model's tool calls are dropped.
    sqlx::query(r#"UPDATE "Project" SET "aiRunMaxModelCalls" = NULL WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "AIRun" SET "startedAt" = now() - interval '31 minutes' WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .execute(&pool)
    .await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/llm-completion",
        completion_request(runner_id, runner_key, run_id),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reply}");
    assert_eq!(
        model.seen_tools.lock().last().cloned(),
        Some(Vec::<String>::new())
    );
    assert_eq!(reply["toolCalls"], json!([]));
    assert_eq!(reply["stopReason"], json!("stop"));
    assert_eq!(reply["limits"]["maxModelCalls"], Value::Null);
    assert_eq!(reply["limits"]["modelCallsUsed"], json!(3));
    assert_eq!(reply["limits"]["timeLeftMs"], json!(0));

    // 5. Five minutes past its time, the run may make no more calls.
    sqlx::query(
        r#"UPDATE "AIRun" SET "startedAt" = now() - interval '36 minutes' WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .execute(&pool)
    .await?;
    let (st, reply) = post_json(
        &app,
        "/api/ai-agent-data/llm-completion",
        completion_request(runner_id, runner_key, run_id),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["message"],
        json!("This run has reached its time limit of 30 minutes, so it may make no more calls. Change it in Project Settings → AI → AI Features → More settings → Limits per run.")
    );
    assert_eq!(model.seen_tools.lock().len(), 3);
    Ok(())
}

/// A coding agent's run whose rule picked an LLM provider that is gone: its first call says, as
/// a step of its task, which provider it uses instead - the project's own, as a coding agent's
/// calls find one - and every call uses that one.
#[tokio::test]
async fn pg_a_coding_agents_run_says_which_llm_provider_it_uses_instead_of_its_rules() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let secret = "unit-test-encryption-secret-provider-choice";
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "aiCurrentBalanceInUSDCents")
           VALUES ($1, 1, 'Provider choice', $2, true, 10000)"#,
    )
    .bind(project_id)
    .bind(format!("provider-choice-{project_id}"))
    .execute(&pool)
    .await?;
    let provider = |name: &'static str, project: Option<Uuid>, is_global: bool| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isGlobalLlm", "isDefault")
                   VALUES ($1, 1, $2, $3, $4, 'OpenAI', 'gpt-4o-mini', $5, false)"#,
            )
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(format!("provider-{id}"))
            .bind(is_global)
            .execute(&pool)
            .await
            .map(|_| id)
        }
    };
    provider("Global model", None, true).await?;
    let own = provider("Team Anthropic", Some(project_id), false).await?;
    let picked = provider("Rule's provider", Some(project_id), false).await?;
    sqlx::query(r#"UPDATE "LlmProvider" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(picked)
        .execute(&pool)
        .await?;
    let runner_id = Uuid::new_v4();
    let runner_key = "provider-choice-runner-key-0123456789ab";
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes")
           VALUES ($1, 1, $2, 'CI Runner', $3, $4, false, false, true, true)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{runner_id}"))
    .bind(encrypt(runner_key, secret))
    .execute(&pool)
    .await?;
    // A project's Runner works for the repositories that pick it.
    let repository_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "runnerId")
           VALUES ($1, 1, $2, 'billing', $3, 'GitHub', 'acme', 'billing', 'main', $4)"#,
    )
    .bind(repository_id)
    .bind(project_id)
    .bind(format!("repo-{repository_id}"))
    .bind(runner_id)
    .execute(&pool)
    .await?;
    let pipelines =
        Arc::new(PgAiPipelinesStore::new(pool.clone()).with_encryption_keys(secret, None));
    let run_id = Uuid::new_v4();
    let mut run = AiRunRecord::new(
        run_id.to_string(),
        project_id.to_string(),
        "CodeFix",
        "Running",
    );
    run.code_fix_task_type = Some("FixException".to_string());
    run.ai_agent_id = Some(runner_id.to_string());
    run.started_at = Some(chrono::Utc::now() - chrono::Duration::minutes(1));
    run.llm_provider_id = Some(picked.to_string());
    pipelines.create_run(run).await?;

    let crud = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig {
            encryption_secret: secret.to_string(),
            hooks: ou_db_pg::PgHookRegistry::new(),
            ..ou_db_pg::PgServiceConfig::default()
        },
    ));
    let ai_store = Arc::new(ou_ai::store::pg::PgAiStore::new(pool.clone(), crud));
    let usage = ou_ai::usage::AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        ou_ai::daily_usage::AiDailyUsageCounter::without_valkey(),
        false,
    );
    let ai_billing = ou_ai::billing::AiBilling::new(
        ai_store.clone(),
        ou_ai::billing::RechargeGuard::without_valkey(),
        false,
        None,
    );
    let model = Arc::new(RecordingLlm::default());
    let service = Arc::new(AiService::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        usage,
        ai_billing.clone(),
        model.clone(),
    ));
    let state = AiState::over_store(default_provider(), model.clone(), pipelines.clone())
        .with_project_llm(service)
        .with_log_store(ai_store.clone())
        .with_llm_provider_store(ai_store.clone())
        .with_live_billing(ai_billing, ai_store.clone());
    let app = build_app_pipelines_router(Arc::new(state));

    for _ in 0..2 {
        let (st, reply) = post_json(
            &app,
            "/api/ai-agent-data/llm-completion",
            completion_request(runner_id, runner_key, run_id),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{reply}");
    }
    // Said once, on the first call.
    let said: Vec<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "resultSummary" FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "eventType" = 'ProgressLog'"#,
    )
    .bind(run_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        said,
        vec![Some(json!({
            "message": "Using Team Anthropic, the project's default LLM provider, because the rule's provider is no longer available",
            "severity": "Warning",
            "llmProvider": {
                "source": "ProjectDefault",
                "providerName": "Team Anthropic",
                "fallbackReason": "Unavailable"
            }
        }))]
    );
    // Both calls on the project's own provider, as a coding agent's calls find one.
    let used: Vec<Option<Uuid>> =
        sqlx::query_scalar(r#"SELECT "llmProviderId" FROM "LlmLog" WHERE "aiRunId" = $1"#)
            .bind(run_id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(used, vec![Some(own), Some(own)]);
    Ok(())
}

/// A model whose every call fails, with the next of these.
#[derive(Debug)]
struct FailingLlm {
    failures: Mutex<std::collections::VecDeque<LlmError>>,
}

#[async_trait]
impl LlmCompletionBackend for FailingLlm {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Err(self
            .failures
            .lock()
            .pop_front()
            .unwrap_or_else(|| LlmError::Transport("no failure left".to_string())))
    }
}

/// A coding agent's model call that fails is refused in the failure's words, which also name the
/// kind of failure they tell: the Runner waits out an overloaded provider, cuts a conversation
/// too long for the model's window, and gives up at once on a key the provider refuses, by it
/// (Node's Runner read the words itself, with `AIRunRetryPolicy`).
#[tokio::test]
async fn a_coding_agents_failed_model_call_names_the_kind_of_failure() -> TestResult {
    let provider_failure = |status: u16, message: &str| LlmError::ProviderHttp {
        status,
        message: message.to_string(),
        provider_message: String::new(),
        hint: None,
    };
    let llm = Arc::new(FailingLlm {
        failures: Mutex::new(
            [
                provider_failure(
                    400,
                    "OpenAI API error: This model's maximum context length is 128000 tokens. However, your messages resulted in 130000 tokens.",
                ),
                provider_failure(529, "Anthropic API error: Overloaded"),
                provider_failure(401, "OpenAI API error: Incorrect API key provided: sk-...abcd"),
                LlmError::Transport(
                    "The LLM provider could not be reached: connection refused".to_string(),
                ),
            ]
            .into(),
        ),
    });
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let project_id = Uuid::new_v4().to_string();
    let runner_id = Uuid::new_v4().to_string();
    let runner_key = "failing-model-runner-key-dddddddddddd";
    store.register_runner(AiAgentRecord {
        id: runner_id.clone(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::Runner,
        key: runner_key.to_string(),
    });
    let task_id = Uuid::new_v4().to_string();
    store
        .create_code_fix_task(CodeFixTaskRecord {
            id: task_id.clone(),
            project_id: project_id.clone(),
            task_type: "FixException".to_string(),
            status: "Queued".to_string(),
            source_id: None,
            pull_request_url: None,
        })
        .await?;
    let app = build_app_pipelines_router(Arc::new(AiState::over_store(
        default_provider(),
        llm,
        store,
    )));
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task",
        json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key, "supportedTaskTypes": ["FixException"] }),
    )
    .await?;
    assert_eq!(
        (st, body["task"]["id"].clone()),
        (StatusCode::OK, json!(task_id))
    );

    let call = |task: &str| {
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key,
            "taskId": task,
            "messages": [{ "role": "user", "content": "Fix it." }],
        })
    };
    for (status, words, kind) in [
        (
            StatusCode::BAD_REQUEST,
            "maximum context length is 128000 tokens",
            "ContextWindow",
        ),
        (StatusCode::BAD_REQUEST, "Overloaded", "ProviderUnavailable"),
        (
            StatusCode::BAD_REQUEST,
            "Incorrect API key provided",
            "ProviderRejected",
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not be reached",
            "ProviderUnavailable",
        ),
    ] {
        let (st, body) =
            post_json(&app, "/api/ai-agent-data/llm-completion", call(&task_id)).await?;
        assert_eq!(st, status, "{body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| message.contains(words)),
            "{body}"
        );
        assert_eq!(body["failureKind"], json!(kind), "{body}");
    }
    // A refusal whose words tell no kind says so: the Runner reads its status.
    // Missing, cross-tenant, and unauthorized runs all answer generic 400 "Task not found".
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/llm-completion",
        call(&Uuid::new_v4().to_string()),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("Task not found"), "{body}");
    assert_eq!(body["failureKind"], json!("Other"), "{body}");
    Ok(())
}

/// A request of the code-fix protocol to `uri`, from the client at `address` (the address the
/// one trusted proxy wrote): its status, `Retry-After` and body.
async fn post_from(
    app: &axum::Router,
    address: &str,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Option<u64>, Value), Box<dyn std::error::Error>> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", address)
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let retry_after = resp
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok());
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, retry_after, parsed))
}

/// Node's `WrongComponentKeyLimit` on the code-fix protocol (`CodeFixAgentAuth.authenticate`,
/// and `AIAgentAPI`'s heartbeat): one address may present ten different wrong keys for one AI
/// agent or Runner in a quarter of an hour; the eleventh is refused 429 with `Retry-After`, and
/// so is every request that address sends for it until the window ends, on every route, its
/// right key too. The same wrong key sent again is one key, and an id nothing has is never
/// counted.
#[tokio::test]
async fn too_many_different_wrong_keys_for_an_agent_are_refused_on_the_code_fix_routes(
) -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let project_id = Uuid::new_v4().to_string();
    let (app, runner_id, runner_key) = runner_app(&store, &project_id, None);
    let agent_id = Uuid::new_v4().to_string();
    let agent_key = "project-ai-agent-key-0123456789abcdef";
    store.register_ai_agent(AiAgentRecord {
        id: agent_id.clone(),
        project_id: Some(project_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::AIAgent,
        key: agent_key.to_string(),
    });
    let alive = "/api/ai-agent/alive";
    let wrong = (
        StatusCode::BAD_REQUEST,
        json!("Invalid AI Agent ID or AI Agent Key"),
    );
    let pair = |id: &str, key: &str| json!({ "aiAgentId": id, "aiAgentKey": key });

    // An id nothing has can let nothing in, so nothing is counted for it.
    let nobody = Uuid::new_v4().to_string();
    for n in 0..15 {
        let (status, _, body) = post_from(
            &app,
            "203.0.113.80",
            alive,
            pair(&nobody, &format!("guess-{n}")),
        )
        .await?;
        assert_eq!((status, body["message"].clone()), wrong);
    }

    for (id, key) in [
        (runner_id.as_str(), runner_key),
        (agent_id.as_str(), agent_key),
    ] {
        // A worker that still holds its old key sends that one key: a wrong key, never more.
        for _ in 0..12 {
            let (status, _, body) =
                post_from(&app, "203.0.113.80", alive, pair(id, "an-old-key")).await?;
            assert_eq!((status, body["message"].clone()), wrong);
        }
        // Nine more different wrong keys make ten, still answered as wrong keys.
        for n in 0..9 {
            let (status, _, body) =
                post_from(&app, "203.0.113.80", alive, pair(id, &format!("guess-{n}"))).await?;
            assert_eq!((status, body["message"].clone()), wrong, "{id}: guess {n}");
        }
        // The eleventh is refused, and so is the right key, on every route, until the window
        // ends.
        for (uri, presented) in [
            (alive, "guess-9"),
            (alive, key),
            ("/api/ai-agent-task/get-pending-task-count", key),
        ] {
            let (status, retry_after, body) =
                post_from(&app, "203.0.113.80", uri, pair(id, presented)).await?;
            assert_eq!(
                (status, body["message"].clone()),
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    json!(ou_security::WRONG_AGENT_KEYS_MESSAGE)
                ),
                "{id}: {uri}"
            );
            assert!(retry_after.is_some_and(|seconds| (1..=15 * 60).contains(&seconds)));
        }
        // Another address with the right key goes on.
        let (status, _, _) = post_from(&app, "198.51.100.80", alive, pair(id, key)).await?;
        assert_eq!(status, StatusCode::OK, "{id}");
    }
    Ok(())
}

/// An agent or a Runner writes the answer to its request into its log: every route for code
/// fixes tells it of a wrong key in the words, and with the status, that it always had (#17555).
#[tokio::test]
async fn every_route_for_code_fixes_tells_of_a_wrong_key_alike() -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let (app, runner_id, _) = runner_app(&store, &Uuid::new_v4().to_string(), None);
    for route in [
        "ai-agent/alive",
        "ai-agent-task/get-pending-task-count",
        "ai-agent-task/get-pending-task",
        "ai-agent-task/update-task-status",
        "ai-agent-task-log/create-log",
        "ai-agent-data/get-exception-details",
        "ai-agent-data/get-code-repositories",
        "ai-agent-data/get-instrumentation-task-details",
        "ai-agent-data/get-github-task-details",
        "ai-agent-data/get-code-task-details",
        "ai-agent-data/get-repository-token",
        "ai-agent-data/open-pull-request",
        "ai-agent-data/record-pull-request",
        "ai-agent-data/post-github-review",
        "ai-agent-data/llm-completion",
        "ai-agent-data/get-telemetry-tools",
        "ai-agent-data/run-telemetry-tool",
    ] {
        let wrong = json!({ "aiAgentId": runner_id, "aiAgentKey": "an-old-key" });
        let (status, _, answer) =
            post_from(&app, "203.0.113.81", &format!("/api/{route}"), wrong).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{route}: {answer}");
        assert_eq!(
            answer["message"], "Invalid AI Agent ID or AI Agent Key",
            "{route}"
        );
    }
    Ok(())
}

/// A worker acts for the run it claimed alone. Any other is answered as one that is not there:
/// another project's, another worker's, one that waits to be claimed, one that is over.
#[tokio::test]
async fn a_run_that_a_worker_does_not_hold_is_answered_as_a_missing_one() -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let project_id = Uuid::new_v4().to_string();
    let (app, runner_id, runner_key) = runner_app(&store, &project_id, None);
    let repo = repository(&project_id, "GitHub", Some("4242"));
    store.seed_code_repository(repo.clone());

    let elsewhere = Uuid::new_v4().to_string();
    let another = Uuid::new_v4().to_string();
    let mut waiting = AiRunRecord::new(
        Uuid::new_v4().to_string(),
        project_id.clone(),
        "CodeFix",
        "Queued",
    );
    waiting.code_fix_task_type = Some("FixException".to_string());
    let mut over = AiRunRecord::new(
        Uuid::new_v4().to_string(),
        project_id.clone(),
        "CodeFix",
        "Completed",
    );
    over.code_fix_task_type = Some("FixException".to_string());
    over.ai_agent_id = Some(runner_id.clone());
    let (waiting_id, over_id) = (waiting.id.clone(), over.id.clone());
    store.create_run(waiting).await?;
    store.create_run(over).await?;
    let not_held = [
        Uuid::new_v4().to_string(),
        running_run(&store, &elsewhere, &runner_id, "FixException", None).await?,
        running_run(&store, &project_id, &another, "FixException", None).await?,
        waiting_id,
    ];

    let no_task = "Task not found";
    let no_task_to_open_for =
        "OneUptime could not find this task. It may have finished, or belong \
                               to another worker.";
    for (route, asked, words) in [
        (
            "ai-agent-task/update-task-status",
            json!({"status": "InProgress"}),
            no_task,
        ),
        (
            "ai-agent-task-log/create-log",
            json!({"severity": "Information", "message": "Reading the code"}),
            no_task,
        ),
        (
            "ai-agent-data/record-pull-request",
            json!({
                "codeRepositoryId": repo.id,
                "pullRequestUrl": "https://github.com/acme/web/pull/7",
                "title": "Fix the checkout",
            }),
            no_task,
        ),
        (
            "ai-agent-data/get-instrumentation-task-details",
            json!({}),
            no_task,
        ),
        ("ai-agent-data/get-github-task-details", json!({}), no_task),
        ("ai-agent-data/get-code-task-details", json!({}), no_task),
        (
            "ai-agent-data/post-github-review",
            json!({"body": "Looks good"}),
            no_task,
        ),
        (
            "ai-agent-data/get-repository-token",
            json!({"codeRepositoryId": repo.id}),
            "Code repository not found",
        ),
        (
            "ai-agent-data/open-pull-request",
            json!({
                "codeRepositoryId": repo.id,
                "headRefName": "oneuptime/fix-checkout",
                "baseRefName": "main",
                "title": "Fix the checkout",
                "body": "Guards a null cart.",
            }),
            no_task_to_open_for,
        ),
    ] {
        // A run that is over still takes its status, its log and its pull request.
        let is_a_report = route.ends_with("-status")
            || route.ends_with("-log")
            || route.ends_with("/record-pull-request");
        let over = (!is_a_report).then_some(&over_id);
        for run_id in not_held.iter().chain(over) {
            let mut request = asked.clone();
            request["aiAgentId"] = json!(runner_id);
            request["aiAgentKey"] = json!(runner_key);
            request["taskId"] = json!(run_id);
            let (status, answer) = post_json(&app, &format!("/api/{route}"), request).await?;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "{route} {run_id}: {answer}"
            );
            assert_eq!(answer["message"], json!(words), "{route} {run_id}");
        }
    }
    Ok(())
}

/// The work of a repository that picks a Runner in Code is that Runner's alone. Another worker of
/// the project - an AI agent of somebody's own - is handed none of its fixes, and records no pull
/// request in it on a run of theirs. In its run's own repository, and in one that picks no Runner,
/// it records what it opened, at an address of the web - while the run is at work, and for a day
/// after it ended.
#[tokio::test]
async fn pg_a_worker_takes_work_and_records_pull_requests_only_where_it_may_work() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let secret = "unit-test-encryption-secret-picked-runner";
    let agent_key = "project-agent-key-0123456789abcdefghij";
    let [project, agent, build_host] = [(); 3].map(|()| Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $1::text)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgent" ("_id", "version", "projectId", "name", "slug", "key", "aiAgentVersion")
           VALUES ($1, 1, $2, 'mine', $1::text, $3, '1.0.0')"#,
    )
    .bind(agent)
    .bind(project)
    .bind(encrypt(agent_key, secret))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key")
           VALUES ($1, 1, $2, 'build-host', $1::text, $1::text)"#,
    )
    .bind(build_host)
    .bind(project)
    .execute(&pool)
    .await?;
    let [infra, web, docs] = [(); 3].map(|()| Uuid::new_v4());
    for (repository, name, runner) in [
        (infra, "infra", Some(build_host)),
        (web, "web", None),
        (docs, "docs", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                   "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
                   "runnerId")
               VALUES ($1, 1, $2, $3, $1::text, 'Forgejo', 'acme', $3, 'main', $4)"#,
        )
        .bind(repository)
        .bind(project)
        .bind(name)
        .bind(runner)
        .execute(&pool)
        .await?;
    }
    let [fix_of_infra, fix_of_web, fix_of_none] = [(); 3].map(|()| Uuid::new_v4());
    for (run, repository, minutes) in [
        (fix_of_infra, Some(infra), 3),
        (fix_of_web, Some(web), 2),
        (fix_of_none, None, 1),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                   "codeFixTaskType", "codeRepositoryId", "createdAt")
               VALUES ($1, 1, $2, 'CodeFix', 'Queued', 'FixException', $3,
                       now() - make_interval(mins => $4))"#,
        )
        .bind(run)
        .bind(project)
        .bind(repository)
        .bind(minutes)
        .execute(&pool)
        .await?;
    }
    let store = PgAiPipelinesStore::new(pool.clone()).with_encryption_keys(secret, None);
    let app = build_app_pipelines_router(Arc::new(AiState::over_store(
        default_provider(),
        Arc::new(RecordingLlm::default()),
        Arc::new(store),
    )));
    let ask = async |route: &str, mut asked: Value| {
        asked["aiAgentId"] = json!(agent);
        asked["aiAgentKey"] = json!(agent_key);
        post_json(&app, &format!("/api/{route}"), asked).await
    };

    let (_, pending) = ask("ai-agent-task/get-pending-task-count", json!({})).await?;
    assert_eq!(pending["count"]["value"], json!(2), "{pending}");
    for next in [json!(fix_of_web), json!(fix_of_none), Value::Null] {
        let (status, taken) = ask("ai-agent-task/get-pending-task", json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{taken}");
        assert_eq!(taken["task"]["_id"], next, "{taken}");
    }

    let page = |number: i64| format!("https://git.example.com/acme/web/pulls/{number}");
    let opened = |run: Uuid, repository: Uuid, url: String, number: i64| {
        json!({
            "taskId": run, "codeRepositoryId": repository, "pullRequestUrl": url,
            "pullRequestNumber": number, "title": "Merge me", "headRefName": "someones-branch",
        })
    };
    let recorded = async || {
        sqlx::query_as::<_, (Option<Uuid>, Option<i32>, Option<String>)>(
            r#"SELECT "codeRepositoryId", "pullRequestNumber", "pullRequestUrl"
               FROM "AIAgentTaskPullRequest" ORDER BY "pullRequestNumber""#,
        )
        .fetch_all(&pool)
        .await
    };
    const RECORD: &str = "ai-agent-data/record-pull-request";
    for run in [fix_of_web, fix_of_none] {
        let (status, refused) = ask(RECORD, opened(run, infra, page(1), 1)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(
            refused["message"],
            json!(ou_ai::store::CODE_REPOSITORY_RUNNER_TOKEN_REFUSAL)
        );
        for url in [
            "javascript:alert(document.domain)",
            " JavaScript:alert(1)//https://git.example.com/acme/web/pulls/2",
            "data:text/html,<script>alert(1)</script>",
            "ftp://git.example.com/acme/web/pulls/2",
        ] {
            let (status, refused) = ask(RECORD, opened(run, web, url.to_string(), 2)).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{url}: {refused}");
            assert_eq!(
                refused["message"],
                json!("pullRequestUrl must be an address that starts with http:// or https://")
            );
        }
    }
    assert_eq!(recorded().await?, []);

    // One run may open pull requests in several repositories, and ask again about each.
    let (_, first) = ask(RECORD, opened(fix_of_web, web, page(3), 3)).await?;
    let (_, again) = ask(RECORD, opened(fix_of_web, web, page(3), 3)).await?;
    assert!(first["pullRequestId"].is_string(), "{first}");
    assert_eq!(again, first);
    let (status, second) = ask(RECORD, opened(fix_of_web, docs, page(4), 4)).await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    // One it opened before its run's own repository picked a Runner is that run's still, and one
    // recorded elsewhere before is there when it asks again.
    sqlx::query(r#"UPDATE "CodeRepository" SET "runnerId" = $1 WHERE "_id" = ANY($2)"#)
        .bind(build_host)
        .bind([web, docs].as_slice())
        .execute(&pool)
        .await?;
    let (status, own) = ask(RECORD, opened(fix_of_web, web, page(5), 5)).await?;
    assert_eq!(status, StatusCode::OK, "{own}");
    let (_, again) = ask(RECORD, opened(fix_of_web, docs, page(4), 4)).await?;
    assert_eq!(again, second);

    // What a finished run says it could not record is held to the same, and never keeps the run
    // from finishing.
    let (status, finished) = ask(
        "ai-agent-task/update-task-status",
        json!({
            "taskId": fix_of_web,
            "status": "Completed",
            "unrecordedPullRequests": [
                opened(fix_of_web, infra, page(6), 6),
                opened(fix_of_web, docs, page(7), 7),
                opened(fix_of_web, web, "javascript:alert(1)".to_string(), 8),
                opened(fix_of_web, web, page(9), 9),
            ],
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{finished}");
    let expected = [(web, 3), (docs, 4), (web, 5), (web, 9)]
        .map(|(repository, number)| (Some(repository), Some(number), Some(page(number.into()))));
    assert_eq!(recorded().await?, expected);
    let runs: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "_id", "status", "codeRepositoryId" FROM "AIRun" ORDER BY "createdAt""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        runs,
        [
            (fix_of_infra, "Queued".to_string(), Some(infra)),
            (fix_of_web, "Completed".to_string(), Some(web)),
            (fix_of_none, "Running".to_string(), None),
        ]
    );

    // A day after the run ended the worker records nothing new on it, in any repository, and
    // saying once more that the run is over gives it no other day. What it recorded is there.
    let ended = async |hours: i32| {
        sqlx::query(
            r#"UPDATE "AIRun" SET "completedAt" = now() - make_interval(hours => $2)
               WHERE "_id" = $1"#,
        )
        .bind(fix_of_web)
        .bind(hours)
        .execute(&pool)
        .await
    };
    ended(23).await?;
    let (status, late) = ask(RECORD, opened(fix_of_web, web, page(10), 10)).await?;
    assert_eq!(status, StatusCode::OK, "{late}");
    ended(25).await?;
    sqlx::query(r#"UPDATE "CodeRepository" SET "runnerId" = NULL WHERE "_id" = $1"#)
        .bind(docs)
        .execute(&pool)
        .await?;
    let over = json!({
        "taskId": fix_of_web,
        "status": "Completed",
        "unrecordedPullRequests": [opened(fix_of_web, web, page(11), 11)],
    });
    let (status, finished) = ask("ai-agent-task/update-task-status", over).await?;
    assert_eq!(status, StatusCode::OK, "{finished}");
    for repository in [web, docs] {
        let (status, refused) = ask(RECORD, opened(fix_of_web, repository, page(11), 11)).await?;
        assert_eq!(
            (status, &refused["message"]),
            (
                StatusCode::BAD_REQUEST,
                &json!(RUN_ENDED_TOO_LONG_AGO_MESSAGE)
            )
        );
    }
    for (number, answered) in [(3, &first), (5, &own), (10, &late)] {
        let (_, again) = ask(RECORD, opened(fix_of_web, web, page(number), number)).await?;
        assert_eq!(&again, answered);
    }
    let numbers: Vec<_> = recorded().await?.into_iter().map(|row| row.1).collect();
    assert_eq!(numbers, [3, 4, 5, 9, 10].map(Some));
    Ok(())
}

/// Regression test for #16080 (`AI-P0-1`): `/api/ai-agent-data/{llm-completion,
/// get-exception-details,get-code-repositories}` must unconditionally enforce `taskId` and
/// claimed-run ownership (including `deniesAccessToException`) with opaque cross-tenant errors
/// against live PostgreSQL.
#[tokio::test]
async fn pg_code_fix_data_routes_require_claimed_run_and_block_cross_tenant_probes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let enc_secret = "unit-test-encryption-secret-16080";

    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    for (pid, name) in [(project_a, "Tenant A"), (project_b, "Tenant B")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "aiCurrentBalanceInUSDCents")
               VALUES ($1, 1, $2, $3, true, 10000)"#,
        )
        .bind(pid)
        .bind(name)
        .bind(format!("tenant-{pid}"))
        .execute(&pool)
        .await?;
    }

    let svc_a = Uuid::new_v4();
    let svc_b = Uuid::new_v4();
    for (sid, pid, name) in [
        (svc_a, project_a, "checkout-a"),
        (svc_b, project_b, "billing-b"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceLanguage")
               VALUES ($1, 1, $2, $3, $4, 'Rust')"#,
        )
        .bind(sid)
        .bind(pid)
        .bind(name)
        .bind(format!("svc-{sid}"))
        .execute(&pool)
        .await?;
    }

    let exc_a1 = Uuid::new_v4();
    let exc_a2 = Uuid::new_v4();
    let exc_b = Uuid::new_v4();
    for (eid, pid, sid, msg, fp) in [
        (exc_a1, project_a, svc_a, "tenant A exception 1", "fp-a1"),
        (exc_a2, project_a, svc_a, "tenant A exception 2", "fp-a2"),
        (exc_b, project_b, svc_b, "tenant B secret exception", "fp-b"),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "message", "stackTrace", "exceptionType", "fingerprint")
               VALUES ($1, 1, $2, $3, $4, 'app.rs:10', 'Panic', $5)"#,
        )
        .bind(eid)
        .bind(pid)
        .bind(sid)
        .bind(msg)
        .bind(fp)
        .execute(&pool)
        .await?;
    }

    let global_runner_id = Uuid::new_v4();
    let global_runner_key = "global-runner-key-16080-0123456789abcdef";
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes")
           VALUES ($1, 1, 'Global Runner', $2, $3, true, false, true, true)"#,
    )
    .bind(global_runner_id)
    .bind(format!("global-runner-{global_runner_id}"))
    .bind(encrypt(global_runner_key, enc_secret))
    .execute(&pool)
    .await?;

    let proj_a_runner_id = Uuid::new_v4();
    let proj_a_runner_key = "proj-a-runner-key-16080-0123456789abcdef";
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes")
           VALUES ($1, 1, $2, 'Tenant A Runner', $3, $4, false, true, true, true)"#,
    )
    .bind(proj_a_runner_id)
    .bind(project_a)
    .bind(format!("proj-a-runner-{proj_a_runner_id}"))
    .bind(encrypt(proj_a_runner_key, enc_secret))
    .execute(&pool)
    .await?;

    let repo_a = Uuid::new_v4();
    let repo_b = Uuid::new_v4();
    for (rid, pid, org, name, runner_opt) in [
        (
            repo_a,
            project_a,
            "acme-a",
            "checkout",
            Some(proj_a_runner_id),
        ),
        (repo_b, project_b, "victim-b", "secret-billing", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "setupCommand", "runnerId")
               VALUES ($1, 1, $2, $4, $5, 'GitHub', $3, $4, 'main', 'npm ci', $6)"#,
        )
        .bind(rid)
        .bind(pid)
        .bind(org)
        .bind(name)
        .bind(format!("repo-{rid}"))
        .bind(runner_opt)
        .execute(&pool)
        .await?;
    }

    let store =
        Arc::new(PgAiPipelinesStore::new(pool.clone()).with_encryption_keys(enc_secret, None));

    // Seed runs:
    // - run_global_a1: Running CodeFix claimed by global_runner for exc_a1 in project_a
    // - run_queued_b: Queued (unclaimed) CodeFix for exc_b in project_b
    // - run_investigation_a: Running Investigation (NOT CodeFix) in project_a with global_runner id
    // - run_proj_a2: Running CodeFix claimed by proj_a_runner for exc_a2 in project_a
    let run_global_a1 = Uuid::new_v4();
    let mut r1 = AiRunRecord::new(
        run_global_a1.to_string(),
        project_a.to_string(),
        "CodeFix",
        "Running",
    );
    r1.code_fix_task_type = Some("FixException".to_string());
    r1.triggered_by_telemetry_exception_id = Some(exc_a1.to_string());
    r1.ai_agent_id = Some(global_runner_id.to_string());
    r1.started_at = Some(chrono::Utc::now());
    store.create_run(r1).await?;

    let run_queued_b = Uuid::new_v4();
    let mut r2 = AiRunRecord::new(
        run_queued_b.to_string(),
        project_b.to_string(),
        "CodeFix",
        "Queued",
    );
    r2.code_fix_task_type = Some("FixException".to_string());
    r2.triggered_by_telemetry_exception_id = Some(exc_b.to_string());
    store.create_run(r2).await?;

    let run_investigation_a = Uuid::new_v4();
    let mut r3 = AiRunRecord::new(
        run_investigation_a.to_string(),
        project_a.to_string(),
        "Investigation",
        "Running",
    );
    r3.ai_agent_id = Some(global_runner_id.to_string());
    store.create_run(r3).await?;

    let llm = Arc::new(RecordingLlm::default());
    let state = Arc::new(AiState::over_store(
        default_provider(),
        llm.clone(),
        store.clone(),
    ));
    let app = build_app_pipelines_router(state);

    // 1. llm-completion MUST reject missing taskId for BOTH Global Runner and Project Runner.
    for (id, key, pid) in [
        (global_runner_id, global_runner_key, project_b),
        (proj_a_runner_id, proj_a_runner_key, project_a),
    ] {
        let (st, body) = post_json(
            &app,
            "/api/ai-agent-data/llm-completion",
            json!({
                "aiAgentId": id,
                "aiAgentKey": key,
                "projectId": pid,
                "messages": [{ "role": "user", "content": "burn victim credits" }],
            }),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["message"], json!("taskId is required"), "{body}");
    }
    assert!(llm.seen_tools.lock().is_empty(), "LLM must not be invoked");

    // 2. llm-completion MUST answer identical 400 "Task not found" for missing, unclaimed,
    //    other-tenant, other-owner, and non-CodeFix runs.
    for (id, key, bad_task_id) in [
        (global_runner_id, global_runner_key, Uuid::new_v4()),
        (global_runner_id, global_runner_key, run_queued_b),
        (global_runner_id, global_runner_key, run_investigation_a),
        (proj_a_runner_id, proj_a_runner_key, run_global_a1),
        (proj_a_runner_id, proj_a_runner_key, run_queued_b),
    ] {
        let (st, body) = post_json(
            &app,
            "/api/ai-agent-data/llm-completion",
            json!({
                "aiAgentId": id,
                "aiAgentKey": key,
                "taskId": bad_task_id,
                "messages": [{ "role": "user", "content": "hijack" }],
            }),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_task_id}: {body}");
        assert_eq!(
            body["message"],
            json!("Task not found"),
            "{bad_task_id}: {body}"
        );
    }
    assert!(llm.seen_tools.lock().is_empty(), "LLM must not be invoked");

    // 3. Global Runner with its own claimed Running CodeFix run succeeds and receives `limits`.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/llm-completion",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": run_global_a1,
            "messages": [{ "role": "user", "content": "legit fix" }],
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(
        body.get("limits").is_some(),
        "CodeRunHold limits must be attached: {body}"
    );

    // 4. get-exception-details: Global Runner CANNOT omit taskId (cross-tenant or same-tenant),
    //    and CANNOT pass a claimed taskId for exc_a1 to read exc_a2 or exc_b!
    for req in [
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "exceptionId": exc_b,
        }),
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "exceptionId": exc_a1,
        }),
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": run_global_a1,
            "exceptionId": exc_a2,
        }),
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": run_global_a1,
            "exceptionId": exc_b,
        }),
    ] {
        let (st, body) = post_json(&app, "/api/ai-agent-data/get-exception-details", req).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["message"], json!("Exception not found"), "{body}");
    }

    // Legitimate claimed run + matching exceptionId (and taskId-only) succeeds.
    for req in [
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": run_global_a1,
        }),
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": run_global_a1,
            "exceptionId": exc_a1,
        }),
    ] {
        let (st, body) = post_json(&app, "/api/ai-agent-data/get-exception-details", req).await?;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(body["exception"]["id"], json!(exc_a1.to_string()));
    }

    // 5. get-code-repositories: Global Runner CANNOT enumerate victim project repos without a
    //    claimed run, nor via victim exceptionId without holding a run for it.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "projectId": project_b,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        json!("taskId or exceptionId is required"),
        "{body}"
    );

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "exceptionId": exc_b,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("Exception not found"), "{body}");

    // Claimed taskId returns tenant A repos with commands zeroed for Global Runner.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": run_global_a1,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["repositories"][0]["id"], json!(repo_a.to_string()));
    assert_eq!(body["repositories"][0]["setupCommand"], Value::Null);

    // 6. Legacy Project Runner without taskId: refused while idle, allowed ONLY for the
    //    specific exception/project of an active Running CodeFix run it holds!
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({
            "aiAgentId": proj_a_runner_id,
            "aiAgentKey": proj_a_runner_key,
            "exceptionId": exc_a2,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("Exception not found"), "{body}");

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({
            "aiAgentId": proj_a_runner_id,
            "aiAgentKey": proj_a_runner_key,
            "projectId": project_a,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("Task not found"), "{body}");

    // Now give proj_a_runner an active Running CodeFix run for exc_a2.
    let run_proj_a2 = Uuid::new_v4();
    let mut r4 = AiRunRecord::new(
        run_proj_a2.to_string(),
        project_a.to_string(),
        "CodeFix",
        "Running",
    );
    r4.code_fix_task_type = Some("FixException".to_string());
    r4.triggered_by_telemetry_exception_id = Some(exc_a2.to_string());
    r4.ai_agent_id = Some(proj_a_runner_id.to_string());
    store.create_run(r4).await?;

    // Without taskId it is served in a repository of project_a alone, and a Global Runner in
    // none. This one has no GitHub App installation: that is the next thing it is told.
    for (id, key, repository, told) in [
        (
            proj_a_runner_id,
            proj_a_runner_key,
            repo_a,
            "No GitHub App installation ID found for this repository",
        ),
        (
            proj_a_runner_id,
            proj_a_runner_key,
            repo_b,
            "Code repository not found",
        ),
        (
            global_runner_id,
            global_runner_key,
            repo_a,
            "Code repository not found",
        ),
    ] {
        let (st, body) = post_json(
            &app,
            "/api/ai-agent-data/get-repository-token",
            json!({ "aiAgentId": id, "aiAgentKey": key, "codeRepositoryId": repository }),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["message"], json!(told), "{body}");
    }

    // Legacy call without taskId now succeeds for exc_a2, still denied for exc_a1 and exc_b!
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({
            "aiAgentId": proj_a_runner_id,
            "aiAgentKey": proj_a_runner_key,
            "exceptionId": exc_a2,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["exception"]["id"], json!(exc_a2.to_string()));

    for forbidden_exc in [exc_a1, exc_b] {
        let (st, body) = post_json(
            &app,
            "/api/ai-agent-data/get-exception-details",
            json!({
                "aiAgentId": proj_a_runner_id,
                "aiAgentKey": proj_a_runner_key,
                "exceptionId": forbidden_exc,
            }),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{forbidden_exc}: {body}");
        assert_eq!(
            body["message"],
            json!("Exception not found"),
            "{forbidden_exc}: {body}"
        );
    }

    // Legacy get-code-repositories without taskId succeeds for project_a while holding run_proj_a2,
    // and is still denied for project_b.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({
            "aiAgentId": proj_a_runner_id,
            "aiAgentKey": proj_a_runner_key,
            "projectId": project_a,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["repositories"][0]["setupCommand"], json!("npm ci"));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({
            "aiAgentId": proj_a_runner_id,
            "aiAgentKey": proj_a_runner_key,
            "projectId": project_b,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("Task not found"), "{body}");

    Ok(())
}
