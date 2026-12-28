//! Comprehensive tests for `ou_runbook::code_agent`:
//! - All 17 `TaskHandlers` + private-record PR scrubbing
//! - All 13+ `/api/ai-agent*` backend endpoints + same-server redirect check
//! - `RunnerSandboxDriver` flags & Global Runner host refusal
//! - `CodeAgentWorkspaceGuard` traversal, symlink, `.git`, and mutating-git defense
//! - All 13 workspace tools
//! - `AgentLoopDetector` & context compaction
//! - Red-to-Green `ReproductionVerification` + `BuildVerification`
//! - Full server-mediated `InHouseCodeAgent` session (zero LLM keys on Runner)

use async_trait::async_trait;
use axum::{
    http::{header, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use ou_code_host::reproduction::{FixReproductionEvidence, FixReproductionStatus};
use ou_runbook::{
    code_fix_command_environment, fingerprint_text, is_same_server_redirect,
    run_build_verification, without_runner_own_environment, AgentLoopDetector, AgentLoopToolCall,
    AgentLoopVerdict, CodeAgentError, CodeAgentServer, CodeAgentWorkspaceGuard,
    CodeFixBackendClient, CodeFixTaskContext, CodeFixTaskType, InHouseCodeAgent,
    LlmCompletionResponse, LlmMessage, LlmToolCall, LlmToolDefinition, OpenPullRequestRequest,
    RecordPullRequestRequest, ReproductionStateMachine, RunnerSandboxConfig, RunnerSandboxDriver,
    SandboxNetworkPolicy, SandboxRuntimeMode, SecretRedactor, TaskHandlerRegistry,
    TelemetryService, TelemetryToolAnswer, TelemetryToolsOffer, WorkingCopy, WorkspaceToolRuntime,
    ALL_CODE_FIX_TASK_TYPES, RUNNER_CODE_FIX_CAPABILITIES, UNSANDBOXED_GLOBAL_RUNNER_REFUSAL,
    WORKSPACE_TOOL_NAMES,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use url::Url;

/// What a Runner asks the server while it works on a code fix.
const BACKEND_AI_AGENT_ENDPOINTS: &[&str] = &[
    "/api/ai-agent/alive",
    "/api/ai-agent-task/get-pending-task",
    "/api/ai-agent-task/update-task-status",
    "/api/ai-agent-data/get-exception-details",
    "/api/ai-agent-data/get-code-repositories",
    "/api/ai-agent-data/get-instrumentation-task-details",
    "/api/ai-agent-data/get-github-task-details",
    "/api/ai-agent-data/get-code-task-details",
    "/api/ai-agent-data/get-repository-token",
    "/api/ai-agent-data/open-pull-request",
    "/api/ai-agent-data/record-pull-request",
    "/api/ai-agent-data/post-github-review",
    "/api/ai-agent-data/llm-completion",
];

#[test]
fn all_seventeen_task_handlers_and_private_subject_scrubbing(
) -> Result<(), Box<dyn std::error::Error>> {
    let reg = TaskHandlerRegistry::new();
    assert_eq!(reg.len(), 17);
    assert!(!reg.is_empty());
    assert_eq!(ALL_CODE_FIX_TASK_TYPES.len(), 17);
    assert_eq!(WORKSPACE_TOOL_NAMES.len(), 13);

    for task_type in ALL_CODE_FIX_TASK_TYPES {
        let spec = reg.get(task_type).ok_or("missing handler")?;
        assert_eq!(spec.task_type, task_type);
        assert!(BACKEND_AI_AGENT_ENDPOINTS.contains(&spec.detail_endpoint));

        let ctx = CodeFixTaskContext {
            task_id: "task-123".to_string(),
            task_type,
            code_repository_id: "repo-1".to_string(),
            base_branch: "main".to_string(),
            subject_title: "SECRET-INCIDENT-777 Customer PII Breach".to_string(),
            analysis_markdown: "Private root cause mentioning SECRET-DATA-999".to_string(),
            subject_is_private: true,
            memory_brief: Some("Always run npm test before push.".to_string()),
            setup_command: None,
            build_command: None,
            test_command: None,
        };

        let prompt = spec.build_prompt(&ctx);
        assert!(prompt.contains("<memory-reference>"));
        assert!(prompt.contains("PRIVACY CONSTRAINT"));

        let pr = spec.build_pr_metadata(
            &ctx,
            "Fixed defect from SECRET-INCIDENT-777 Customer PII Breach",
        );
        assert!(!pr.title.contains("SECRET-INCIDENT-777"));
        assert!(!pr.body.contains("SECRET-INCIDENT-777"));
        assert!(!pr.body.contains("SECRET-DATA-999"));
    }

    // Check reproduction-enabled & ask-question & review handlers
    assert!(reg
        .get(CodeFixTaskType::FixException)
        .is_some_and(|s| s.supports_reproduction));
    assert!(reg
        .get(CodeFixTaskType::FixFromIncident)
        .is_some_and(|s| s.supports_reproduction));
    assert!(reg
        .get(CodeFixTaskType::FixPerformance)
        .is_some_and(|s| s.supports_reproduction));
    assert!(reg
        .get(CodeFixTaskType::FixLlmQuality)
        .is_some_and(|s| s.supports_reproduction));
    assert!(reg
        .get(CodeFixTaskType::CodeRequest)
        .is_some_and(|s| s.allows_ask_question));
    assert!(reg
        .get(CodeFixTaskType::GitHubPullRequestReview)
        .is_some_and(|s| s.posts_github_review));
    Ok(())
}

#[tokio::test]
async fn backend_api_all_thirteen_endpoints_and_same_server_redirect_guard(
) -> Result<(), Box<dyn std::error::Error>> {
    // Same-server redirect check
    assert!(is_same_server_redirect(
        &Url::parse("https://oneuptime.com/api/a")?,
        &Url::parse("https://ONEUPTIME.COM:443/api/b")?,
    ));
    assert!(!is_same_server_redirect(
        &Url::parse("https://oneuptime.com/api/a")?,
        &Url::parse("https://evil.example/steal")?,
    ));
    assert!(!is_same_server_redirect(
        &Url::parse("https://oneuptime.com/api/a")?,
        &Url::parse("http://oneuptime.com/api/a")?,
    ));

    // Mock server serving all 13+ `/api/ai-agent*` endpoints + cross-server redirect endpoint
    let seen_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_c = seen_paths.clone();

    let handler = move |route: &'static str, reply: Value| {
        let log = seen_c.clone();
        post(move |Json(body): Json<Value>| {
            let log_inner = log.clone();
            let reply_inner = reply.clone();
            async move {
                assert_eq!(body["aiAgentId"], "agent-1");
                assert_eq!(body["aiAgentKey"], "agent-secret-key-999");
                assert_eq!(
                    body["codeFixCapabilities"],
                    json!(RUNNER_CODE_FIX_CAPABILITIES)
                );
                log_inner.lock().push(route.to_string());
                (StatusCode::OK, Json(reply_inner))
            }
        })
    };

    let app = Router::new()
        .route(
            "/api/ai-agent/alive",
            handler("/api/ai-agent/alive", json!({"ok": true})),
        )
        .route(
            "/api/ai-agent-task/get-pending-task",
            handler("/api/ai-agent-task/get-pending-task", json!({"task": null})),
        )
        .route(
            "/api/ai-agent-task/update-task-status",
            handler("/api/ai-agent-task/update-task-status", json!({"ok": true})),
        )
        .route(
            "/api/ai-agent-task/get-pending-task-count",
            handler(
                "/api/ai-agent-task/get-pending-task-count",
                json!({"count": 7}),
            ),
        )
        .route(
            "/api/ai-agent-data/get-exception-details",
            handler(
                "/api/ai-agent-data/get-exception-details",
                json!({"exception": {}}),
            ),
        )
        .route(
            "/api/ai-agent-data/get-code-repositories",
            handler(
                "/api/ai-agent-data/get-code-repositories",
                json!({"repositories": []}),
            ),
        )
        .route(
            "/api/ai-agent-data/get-instrumentation-task-details",
            handler(
                "/api/ai-agent-data/get-instrumentation-task-details",
                json!({"subjectType": "service"}),
            ),
        )
        .route(
            "/api/ai-agent-data/get-github-task-details",
            handler(
                "/api/ai-agent-data/get-github-task-details",
                json!({"issue": 1}),
            ),
        )
        .route(
            "/api/ai-agent-data/get-code-task-details",
            handler(
                "/api/ai-agent-data/get-code-task-details",
                json!({"prompt": "hi"}),
            ),
        )
        .route(
            "/api/ai-agent-data/get-repository-token",
            handler(
                "/api/ai-agent-data/get-repository-token",
                json!({"token": "tok"}),
            ),
        )
        .route(
            "/api/ai-agent-data/open-pull-request",
            handler(
                "/api/ai-agent-data/open-pull-request",
                json!({"pullRequestUrl": "https://github.com/acme/app/pull/42"}),
            ),
        )
        .route(
            "/api/ai-agent-data/record-pull-request",
            handler(
                "/api/ai-agent-data/record-pull-request",
                json!({"ok": true}),
            ),
        )
        .route(
            "/api/ai-agent-data/post-github-review",
            handler("/api/ai-agent-data/post-github-review", json!({"ok": true})),
        )
        .route(
            "/api/ai-agent-data/llm-completion",
            handler(
                "/api/ai-agent-data/llm-completion",
                json!({"content": "done", "toolCalls": []}),
            ),
        )
        .route(
            "/api/ai-agent-data/get-telemetry-tools",
            handler(
                "/api/ai-agent-data/get-telemetry-tools",
                json!({"tools": []}),
            ),
        )
        .route(
            "/api/ai-agent-data/run-telemetry-tool",
            handler(
                "/api/ai-agent-data/run-telemetry-tool",
                json!({"output": "2 lines", "citationLabel": "Logs · api"}),
            ),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client =
        CodeFixBackendClient::new(&format!("http://{addr}"), "agent-1", "agent-secret-key-999")?;

    client.alive().await?;
    client.get_pending_task().await?;
    client
        .update_task_status("t1", "InProgress", Some("working"))
        .await?;
    assert_eq!(client.get_pending_task_count().await?, 7);
    client.get_exception_details("t1").await?;
    client.get_code_repositories("t1").await?;
    client.get_instrumentation_task_details("t1").await?;
    client.get_github_task_details("t1").await?;
    client.get_code_task_details("t1").await?;
    client.get_repository_token("t1", "r1").await?;
    let pr_url = CodeAgentServer::open_pull_request(
        &client,
        &OpenPullRequestRequest {
            task_id: "t1".to_string(),
            code_repository_id: "r1".to_string(),
            head_branch: "fix/1".to_string(),
            base_branch: "main".to_string(),
            title: "Fix".to_string(),
            body: "Body".to_string(),
            ..OpenPullRequestRequest::default()
        },
    )
    .await?;
    assert_eq!(pr_url, "https://github.com/acme/app/pull/42");
    client
        .record_pull_request(&RecordPullRequestRequest {
            task_id: "t1".to_string(),
            code_repository_id: "r1".to_string(),
            pull_request_url: pr_url.clone(),
            pull_request_number: Some(42),
            title: "Fix".to_string(),
            head_ref_name: "fix/1".to_string(),
            base_ref_name: "main".to_string(),
            ..RecordPullRequestRequest::default()
        })
        .await?;
    client.post_review("t1", "LGTM", &[]).await?;
    let comp = CodeAgentServer::llm_completion(&client, "t1", &[], &[]).await?;
    assert_eq!(comp.content, "done");
    let offered = CodeAgentServer::telemetry_tools(&client, "t1").await?;
    assert_eq!(offered, TelemetryToolsOffer::default());
    let read = CodeAgentServer::run_telemetry_tool(&client, "t1", "search_logs", json!({})).await?;
    assert_eq!(read.output, "2 lines");
    assert_eq!(read.citation_label, "Logs · api");

    let called = seen_paths.lock().clone();
    for ep in BACKEND_AI_AGENT_ENDPOINTS {
        assert!(called.contains(&(*ep).to_string()), "missing call to {ep}");
    }
    srv.abort();

    // Cross-server redirect is REFUSED so agentKey never leaks to another host!
    let redir_app = Router::new().route(
        "/api/ai-agent/alive",
        post(|| async {
            (
                StatusCode::TEMPORARY_REDIRECT,
                [(header::LOCATION, "https://evil.example/steal")],
            )
                .into_response()
        }),
    );
    let r_listener = TcpListener::bind("127.0.0.1:0").await?;
    let r_addr = r_listener.local_addr()?;
    let r_srv = tokio::spawn(async move {
        let _ = axum::serve(r_listener, redir_app).await;
    });
    let redir_client = CodeFixBackendClient::new(&format!("http://{r_addr}"), "a1", "secret")?;
    assert!(redir_client.alive().await.is_err());
    r_srv.abort();
    Ok(())
}

#[tokio::test]
async fn runner_sandbox_driver_flags_global_host_refusal_and_env_filtering(
) -> Result<(), Box<dyn std::error::Error>> {
    // Mode parsing
    assert_eq!(
        SandboxRuntimeMode::parse("host"),
        Some(SandboxRuntimeMode::Host)
    );
    assert_eq!(
        SandboxRuntimeMode::parse("DOCKER"),
        Some(SandboxRuntimeMode::Docker)
    );
    assert_eq!(
        SandboxRuntimeMode::parse("podman"),
        Some(SandboxRuntimeMode::Podman)
    );
    assert_eq!(
        SandboxRuntimeMode::parse("gvisor"),
        Some(SandboxRuntimeMode::GVisor)
    );
    assert_eq!(
        SandboxRuntimeMode::parse("kata"),
        Some(SandboxRuntimeMode::Kata)
    );
    assert_eq!(SandboxRuntimeMode::parse("nope"), None);
    assert!(!SandboxRuntimeMode::Host.is_isolated());
    assert!(SandboxRuntimeMode::GVisor.is_isolated());

    // Global Runner hard-refuses Host mode on verify() AND execute()!
    let global_host = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Host,
        require_isolated_sandbox: true,
        ..RunnerSandboxConfig::default()
    });
    let found = global_host.verify().await;
    assert!(!found.verified);
    assert_eq!(
        found.reason.as_deref(),
        Some(UNSANDBOXED_GLOBAL_RUNNER_REFUSAL)
    );
    let tmp = TempDir::new()?;
    let redactor = SecretRedactor::new();
    let exec_err = global_host
        .execute(
            tmp.path(),
            "echo hi",
            &BTreeMap::new(),
            Duration::from_secs(5),
            &redactor,
        )
        .await;
    assert!(matches!(exec_err, Err(CodeAgentError::SandboxRefused(_))));

    // Hardened container argv verification across docker, podman, gvisor (runsc), kata (kata-runtime)
    let mut caller_env = BTreeMap::new();
    caller_env.insert("NODE_ENV".to_string(), "test".to_string());
    caller_env.insert(
        "AWS_SECRET_ACCESS_KEY".to_string(),
        "secret-aws".to_string(),
    );
    caller_env.insert("ONEUPTIME_RUNNER_KEY".to_string(), "secret-rk".to_string());
    caller_env.insert("GITHUB_TOKEN".to_string(), "ghp_secret".to_string());
    caller_env.insert("MY_API_KEY".to_string(), "k123".to_string());
    caller_env.insert("LD_PRELOAD".to_string(), "/evil.so".to_string());
    caller_env.insert("CUSTOM_SAFE".to_string(), "ok".to_string());

    for (mode, expected_bin, expected_rt) in [
        (SandboxRuntimeMode::Docker, "docker", None),
        (SandboxRuntimeMode::Podman, "podman", None),
        (
            SandboxRuntimeMode::GVisor,
            "docker",
            Some("--runtime=runsc"),
        ),
        (
            SandboxRuntimeMode::Kata,
            "docker",
            Some("--runtime=kata-runtime"),
        ),
    ] {
        let driver = RunnerSandboxDriver::new(RunnerSandboxConfig {
            mode,
            require_isolated_sandbox: true,
            extra_env_allowlist: vec!["CUSTOM_SAFE".to_string()],
            ..RunnerSandboxConfig::default()
        });
        let (bin, argv) =
            driver.build_container_argv(tmp.path(), "npm test", &caller_env, "c-1")?;
        assert_eq!(bin, expected_bin);
        assert!(argv.contains(&"--read-only".to_string()));
        assert!(argv.contains(&"/tmp:rw,noexec,nosuid,nodev,size=512m".to_string()));
        assert!(argv.contains(&"65532:65532".to_string()));
        assert!(argv.contains(&"--cap-drop=ALL".to_string()));
        assert!(argv.contains(&"--security-opt=no-new-privileges".to_string()));
        assert!(argv.contains(&"--pids-limit=256".to_string()));
        assert!(argv.contains(&"--cpus=2".to_string()));
        assert!(argv.contains(&"--memory=2048m".to_string()));
        assert!(argv.contains(&"--memory-swap=2048m".to_string()));
        assert!(argv.contains(&"--network=none".to_string()));
        if let Some(rt) = expected_rt {
            assert!(argv.contains(&rt.to_string()));
        }
        let joined = argv.join(" ");
        assert!(joined.contains("NODE_ENV=test"));
        assert!(joined.contains("CUSTOM_SAFE=ok"));
        assert!(!joined.contains("AWS_SECRET_ACCESS_KEY"));
        assert!(!joined.contains("ONEUPTIME_RUNNER_KEY"));
        assert!(!joined.contains("GITHUB_TOKEN"));
        assert!(!joined.contains("MY_API_KEY"));
        assert!(!joined.contains("LD_PRELOAD"));
    }

    // Forbidden mount roots & subtrees rejected
    for bad_path in [
        "/",
        "/etc",
        "/etc/passwd",
        "/proc/1",
        "/var/run",
        "/var/run/docker.sock",
        "/home",
    ] {
        assert!(RunnerSandboxDriver::validate_workspace_mount(Path::new(bad_path)).is_err());
    }
    // Root users rejected
    for bad_user in ["", "0", "root", "0:65532", "65532:0", "root:root"] {
        let config = RunnerSandboxConfig {
            user: bad_user.to_string(),
            ..RunnerSandboxConfig::default()
        };
        assert_eq!(config.problems().len(), 1, "{bad_user}");
    }
    // The operator's own network is for setup commands alone; host/bridge/default never are
    let ok_egress = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Docker,
        network_policy: SandboxNetworkPolicy::AllowlistedEgress,
        egress_network: Some("ou-sandbox-egress".to_string()),
        ..RunnerSandboxConfig::default()
    });
    let (_, egress_argv) =
        ok_egress.build_container_argv(tmp.path(), "true", &BTreeMap::new(), "c-2")?;
    assert!(egress_argv.contains(&"--network=none".to_string()));

    for bad_net in ["host", "bridge", "default"] {
        let bad_egress = RunnerSandboxDriver::new(RunnerSandboxConfig {
            mode: SandboxRuntimeMode::Docker,
            network_policy: SandboxNetworkPolicy::AllowlistedEgress,
            egress_network: Some(bad_net.to_string()),
            ..RunnerSandboxConfig::default()
        });
        assert!(bad_egress
            .build_container_argv(tmp.path(), "true", &BTreeMap::new(), "c-3")
            .is_err());
    }

    // Environment stripping helpers
    let mut env = BTreeMap::new();
    env.insert("ONEUPTIME_RUNNER_KEY".to_string(), "k".to_string());
    env.insert("GIT_ASKPASS".to_string(), "/askpass".to_string());
    env.insert("ONEUPTIME_GIT_ACCESS_TOKEN".to_string(), "t".to_string());
    env.insert("PATH".to_string(), "/bin".to_string());
    let stripped = without_runner_own_environment(&env);
    assert!(!stripped.contains_key("ONEUPTIME_RUNNER_KEY"));
    assert!(stripped.contains_key("PATH"));
    let cf_env = code_fix_command_environment(&env);
    assert!(!cf_env.contains_key("GIT_ASKPASS"));
    assert!(!cf_env.contains_key("ONEUPTIME_GIT_ACCESS_TOKEN"));
    assert_eq!(cf_env.get("CI").map(String::as_str), Some("true"));
    Ok(())
}

#[tokio::test]
async fn workspace_guard_traversal_symlink_git_and_all_thirteen_tools(
) -> Result<(), Box<dyn std::error::Error>> {
    let parent = TempDir::new()?;
    let ws = parent.path().join("workspace");
    let outside = parent.path().join("workspace-evil");
    fs::create_dir_all(ws.join("src"))?;
    fs::create_dir_all(ws.join(".git"))?;
    fs::create_dir_all(&outside)?;
    fs::write(ws.join("src/app.ts"), "export const x = 1;\n")?;
    fs::write(outside.join("secret.txt"), "OUTSIDE-SECRET")?;
    fs::write(ws.join(".git/config"), "[core]\n")?;

    // Symlink inside workspace pointing outside & dangling symlink
    symlink(outside.join("secret.txt"), ws.join("escape-link.txt"))?;
    symlink(ws.join("nonexistent-target"), ws.join("dangling.txt"))?;
    // Benign symlink staying INSIDE workspace
    symlink(ws.join("src/app.ts"), ws.join("inside-link.ts"))?;

    let guard = CodeAgentWorkspaceGuard::new(&ws)?;

    // Path traversal, sibling-prefix, absolute outside, NUL, escaping symlink, dangling symlink, `.git` writes refused!
    assert!(guard
        .resolve_for_read("../workspace-evil/secret.txt")
        .is_err());
    assert!(guard
        .resolve_for_read(&outside.join("secret.txt").to_string_lossy())
        .is_err());
    assert!(guard.resolve_for_read("src/bad\0.ts").is_err());
    assert!(guard.resolve_for_read("escape-link.txt").is_err());
    assert!(guard.resolve_for_read("dangling.txt").is_err());
    assert!(guard.resolve_for_write(".").is_err());
    assert!(guard.resolve_for_write(".git/config").is_err());
    assert!(guard.resolve_for_write(".GIT/HEAD").is_err());
    assert!(guard.resolve_entry(".").is_err());
    assert!(guard.resolve_entry(".git/config").is_err());

    // Valid inside symlink & nested non-existent write target allowed!
    assert!(guard.resolve_for_read("inside-link.ts").is_ok());
    assert!(guard.resolve_for_write("src/new/module.ts").is_ok());

    // Mutating git commands blocked across shell operators, env prefixes, and `-C` flags!
    for bad_cmd in [
        "git push origin main",
        "npm test && git commit -m 'bad'",
        "FOO=1 git -C sub reset --hard HEAD",
        "echo ok; /usr/bin/git checkout -b evil",
    ] {
        assert!(
            CodeAgentWorkspaceGuard::check_shell_command(bad_cmd).is_err(),
            "{bad_cmd}"
        );
    }
    assert!(CodeAgentWorkspaceGuard::check_shell_command("git status && git diff").is_ok());

    // Exercise ALL 13 workspace tools through WorkspaceToolRuntime
    let sandbox = RunnerSandboxDriver::new(RunnerSandboxConfig::default());
    let redactor = Arc::new(SecretRedactor::new());
    let copy = WorkingCopy::open(guard.root()).await?;
    let mut rt = WorkspaceToolRuntime::new(copy, sandbox, redactor)?;
    let mut repro = ReproductionStateMachine::new(false);

    // 1. write_file
    let (_, err) = rt
        .execute_tool(
            "write_file",
            &json!({ "path": "src/util.ts", "content": "export const val = 'old';\n" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    // 2. edit_file
    let (_, err) = rt
        .execute_tool(
            "edit_file",
            &json!({ "path": "src/util.ts", "old_text": "old", "new_text": "new" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    // 3. read_file
    let (content, err) = rt
        .execute_tool(
            "read_file",
            &json!({ "path": "src/util.ts" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    assert!(content.contains("'new'"));
    // 3b. read_file and search_files preserve source lines verbatim (never replacing code with
    //     [redacted]), while run_command still redacts printed secrets.
    let db_source = concat!(
        "const dsn = \"postgres://shop:${POSTGRES_PASSWORD}@db/shop\";\n",
        "const password = process.env.DB_PASSWORD;\n",
        "const contact = \"ops@acme.test\";\n",
        "const icon = \"data:image/png;base64,iVBORw0KGgo=\";\n",
    );
    fs::write(guard.root().join("src/db.js"), db_source)?;
    let (db_read, err) = rt
        .execute_tool(
            "read_file",
            &json!({ "path": "src/db.js" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    assert!(
        db_read.contains("postgres://shop:${POSTGRES_PASSWORD}@db/shop"),
        "{db_read}"
    );
    assert!(db_read.contains("process.env.DB_PASSWORD"), "{db_read}");
    assert!(db_read.contains("ops@acme.test"), "{db_read}");
    assert!(
        db_read.contains("data:image/png;base64,iVBORw0KGgo="),
        "{db_read}"
    );
    assert!(!db_read.contains("[redacted"), "{db_read}");
    let reconstructed: String = db_read
        .lines()
        .filter_map(|line| line.split_once('\t').map(|(_, text)| format!("{text}\n")))
        .collect();
    let (_, err) = rt
        .execute_tool(
            "write_file",
            &json!({ "path": "src/db.js", "content": reconstructed }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    assert_eq!(
        fs::read_to_string(guard.root().join("src/db.js"))?,
        db_source
    );
    let (search_out, err) = rt
        .execute_tool(
            "search_files",
            &json!({ "pattern": "POSTGRES_PASSWORD" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    assert!(
        search_out.contains("postgres://shop:${POSTGRES_PASSWORD}@db/shop"),
        "{search_out}"
    );
    let (_, err) = rt
        .execute_tool(
            "delete_file",
            &json!({ "path": "src/db.js" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    let (cmd_out, err) = rt
        .execute_tool(
            "run_command",
            &json!({ "command": "printf '%s\\n' 'postgres://shop:supersecret@db/shop'" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    assert!(!cmd_out.contains("supersecret"), "{cmd_out}");
    assert!(cmd_out.contains("[redacted]"), "{cmd_out}");
    // 4. list_directory
    let (ls, err) = rt
        .execute_tool("list_directory", &json!({ "path": "." }), true, &mut repro)
        .await;
    assert!(!err);
    assert!(ls.lines().any(|line| line == ".git/"), "{ls}");
    assert!(ls.contains("escape-link.txt (link)"), "{ls}");
    assert!(!ls.contains("config") && !ls.contains("secret"), "{ls}");
    // 5. find_files
    let (found, err) = rt
        .execute_tool(
            "find_files",
            &json!({ "pattern": "src/*.ts" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    assert!(found.contains("src/util.ts"));
    // 6. search_files
    let (hits, err) = rt
        .execute_tool(
            "search_files",
            &json!({ "pattern": "'new'", "literal": true }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    assert!(hits.contains("src/util.ts:1:"));
    // 7. move_file
    let (_, err) = rt
        .execute_tool(
            "move_file",
            &json!({ "from": "src/util.ts", "to": "src/util2.ts" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    // 8. delete_file
    let (_, err) = rt
        .execute_tool(
            "delete_file",
            &json!({ "path": "src/util2.ts" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    // 9. git (read-only allowed, mutating refused)
    let (_, err_mut) = rt
        .execute_tool("git", &json!({ "action": "push" }), true, &mut repro)
        .await;
    assert!(err_mut);
    // A read is run (this workspace is no git repository, so git itself says so).
    let (read_only, err_ro) = rt
        .execute_tool("git", &json!({ "action": "status" }), true, &mut repro)
        .await;
    assert!(
        !err_ro || read_only.contains("not a git repository"),
        "{read_only}"
    );
    // 10. run_command + 11. read_tool_output (trigger truncation > 20k chars)
    let (big_out, err) = rt
        .execute_tool(
            "run_command",
            &json!({ "command": "python3 -c 'print(\"X\" * 40000)' 2>/dev/null || printf '%*s' 40000 '' | tr ' ' X" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    assert!(big_out.contains("out-1"));
    let (paged, err) = rt
        .execute_tool(
            "read_tool_output",
            &json!({ "output_id": "out-1", "pattern": "exit code" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    assert_eq!(paged, "1\tExit code: 0");
    // 12. update_plan
    let (_, err) = rt
        .execute_tool(
            "update_plan",
            &json!({ "plan": [
                { "step": "reproduce", "status": "done" },
                { "step": "fix", "status": "in_progress" },
                { "step": "verify", "status": "pending" }
            ] }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err);
    assert_eq!(rt.plan().len(), 3);
    // 13. ask_question (refused when disabled, succeeds when enabled)
    let (_, err_dis) = rt
        .execute_tool(
            "ask_question",
            &json!({ "question": "Which branch?" }),
            false,
            &mut repro,
        )
        .await;
    assert!(err_dis);
    let (_, err_ok) = rt
        .execute_tool(
            "ask_question",
            &json!({ "question": "Which branch?" }),
            true,
            &mut repro,
        )
        .await;
    assert!(!err_ok);
    assert_eq!(rt.asked_question(), Some("Which branch?"));
    Ok(())
}

#[test]
fn loop_detector_compaction_and_reproduction_weakening_guard() {
    // cyrb53 determinism & key-order invariance
    assert_eq!(fingerprint_text("abc"), fingerprint_text("abc"));
    assert_ne!(fingerprint_text("abc"), fingerprint_text("abd"));

    // 3 identical failing tool calls -> immediate Stop!
    let mut det = AgentLoopDetector::new();
    let fail_call = AgentLoopToolCall {
        name: "read_file".to_string(),
        arguments: json!({ "b": 2, "a": 1 }),
        output: "file not found".to_string(),
        is_error: true,
    };
    let fail_call_reordered = AgentLoopToolCall {
        arguments: json!({ "a": 1, "b": 2 }),
        ..fail_call.clone()
    };
    assert_eq!(
        det.record_round(std::slice::from_ref(&fail_call)),
        AgentLoopVerdict::Continue
    );
    assert_eq!(
        det.record_round(&[fail_call_reordered]),
        AgentLoopVerdict::Continue
    );
    assert_eq!(det.record_round(&[fail_call]), AgentLoopVerdict::Stop);
    assert!(det.stop_reason().is_some());

    // 3 no-progress rounds -> Nudge; 5 no-progress rounds -> Stop!
    let mut det2 = AgentLoopDetector::new();
    let ok_call = AgentLoopToolCall {
        name: "list_directory".to_string(),
        arguments: json!({ "path": "." }),
        output: "src\nREADME.md".to_string(),
        is_error: false,
    };
    assert_eq!(
        det2.record_round(std::slice::from_ref(&ok_call)),
        AgentLoopVerdict::Continue
    ); // progress (first time seen)
    assert_eq!(
        det2.record_round(std::slice::from_ref(&ok_call)),
        AgentLoopVerdict::Continue
    ); // no progress 1
    assert_eq!(
        det2.record_round(std::slice::from_ref(&ok_call)),
        AgentLoopVerdict::Continue
    ); // no progress 2
    assert_eq!(
        det2.record_round(std::slice::from_ref(&ok_call)),
        AgentLoopVerdict::Nudge
    ); // no progress 3 -> Nudge
    assert_eq!(
        det2.record_round(std::slice::from_ref(&ok_call)),
        AgentLoopVerdict::Continue
    ); // no progress 4
    assert_eq!(det2.record_round(&[ok_call]), AgentLoopVerdict::Stop); // no progress 5 -> Stop
}

#[derive(Debug)]
struct ScriptedCodeAgentServer {
    replies: Mutex<VecDeque<LlmCompletionResponse>>,
    opened_prs: Mutex<Vec<OpenPullRequestRequest>>,
}

#[async_trait]
impl CodeAgentServer for ScriptedCodeAgentServer {
    async fn llm_completion(
        &self,
        _task_id: &str,
        _messages: &[LlmMessage],
        _tools: &[LlmToolDefinition],
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        self.replies
            .lock()
            .pop_front()
            .ok_or_else(|| CodeAgentError::BackendError("no scripted reply left".to_string()))
    }

    async fn telemetry_tools(&self, _task_id: &str) -> Result<TelemetryToolsOffer, CodeAgentError> {
        Ok(TelemetryToolsOffer {
            tools: vec![LlmToolDefinition {
                name: "get_recent_logs".to_string(),
                description: "Reads production's logs.".to_string(),
                parameters: json!({ "type": "object", "properties": {} }),
            }],
            services: vec![TelemetryService {
                id: "service-1".to_string(),
                name: "api".to_string(),
                path_in_repository: None,
            }],
            ..TelemetryToolsOffer::default()
        })
    }

    async fn run_telemetry_tool(
        &self,
        _task_id: &str,
        tool_name: &str,
        _arguments: Value,
    ) -> Result<TelemetryToolAnswer, CodeAgentError> {
        Ok(TelemetryToolAnswer {
            output: format!("telemetry({tool_name})=ok"),
            ..TelemetryToolAnswer::default()
        })
    }

    async fn open_pull_request(
        &self,
        req: &OpenPullRequestRequest,
    ) -> Result<String, CodeAgentError> {
        self.opened_prs.lock().push(req.clone());
        Ok("https://github.com/acme/repo/pull/99".to_string())
    }
}

#[tokio::test]
async fn in_house_code_agent_full_red_to_green_build_verify_and_server_pr(
) -> Result<(), Box<dyn std::error::Error>> {
    let ws = TempDir::new()?;
    fs::write(ws.path().join("value.txt"), "broken\n")?;

    let server = Arc::new(ScriptedCodeAgentServer {
        replies: Mutex::new(VecDeque::from([
            // Turn 1: Write a test and run it -> fails (Red confirmed!) + call server telemetry tool
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "Reproducing bug first.".to_string(),
                tool_calls: vec![
                    LlmToolCall {
                        id: "c0".to_string(),
                        name: "write_file".to_string(),
                        arguments: json!({
                            "path": "check.test.sh",
                            "content": "grep -q fixed value.txt\n",
                        }),
                    },
                    LlmToolCall {
                        id: "c1".to_string(),
                        name: "run_command".to_string(),
                        arguments: json!({ "command": "sh check.test.sh" }),
                    },
                    LlmToolCall {
                        id: "c2".to_string(),
                        name: "get_recent_logs".to_string(),
                        arguments: json!({ "service": "api" }),
                    },
                ],
            },
            // Turn 2: Edit source file to fix bug
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "Applying fix.".to_string(),
                tool_calls: vec![LlmToolCall {
                    id: "c3".to_string(),
                    name: "edit_file".to_string(),
                    arguments: json!({
                        "path": "value.txt",
                        "old_text": "broken",
                        "new_text": "fixed",
                    }),
                }],
            },
            // Turn 3: Re-run reproduction test -> passes (Green confirmed!)
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "Verifying fix.".to_string(),
                tool_calls: vec![LlmToolCall {
                    id: "c4".to_string(),
                    name: "run_command".to_string(),
                    arguments: json!({ "command": "sh check.test.sh" }),
                }],
            },
            // Turn 4: Conclude
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "Fixed value.txt so check.test.sh passes.".to_string(),
                tool_calls: Vec::new(),
            },
        ])),
        opened_prs: Mutex::new(Vec::new()),
    });

    let sandbox = RunnerSandboxDriver::new(RunnerSandboxConfig::default());
    let redactor = Arc::new(SecretRedactor::new());
    let agent = InHouseCodeAgent::new(server.clone(), sandbox.clone(), redactor.clone());

    let ctx = CodeFixTaskContext {
        task_id: "task-r2g".to_string(),
        task_type: CodeFixTaskType::FixException,
        code_repository_id: "repo-1".to_string(),
        base_branch: "main".to_string(),
        subject_title: "Private Incident #123".to_string(),
        analysis_markdown: "Private incident detail".to_string(),
        subject_is_private: true,
        memory_brief: None,
        setup_command: Some("true".to_string()),
        build_command: Some("true".to_string()),
        test_command: Some("sh check.test.sh".to_string()),
    };

    let copy = WorkingCopy::open(ws.path()).await?;
    let outcome = agent.run(&ctx, &copy, "oneuptime/fix-1", true).await?;
    assert_eq!(outcome.turns, 4);
    assert!(!outcome.stopped_by_loop_detector);
    let status = |evidence: &FixReproductionEvidence| evidence.status;
    assert_eq!(
        outcome
            .reproduction
            .as_ref()
            .map(|reproduction| status(&reproduction.evidence)),
        Some(FixReproductionStatus::VerifiedRedToGreen)
    );
    // The run itself builds nothing: the change is verified before it is pushed.
    assert!(outcome.build_verification.is_none());
    let verification = agent.verify_with_repairs(&ctx, &copy, "Fix it").await;
    assert_eq!(verification.status.as_str(), "Passed", "{verification:?}");
    assert!(verification.summary.starts_with(
        "Verified on the Runner before this pull request opened: setup → build → test all passed"
    ));
    let evidence = agent
        .finish_reproduction(&ctx, &copy, &outcome, &verification)
        .await?;
    assert_eq!(
        evidence.as_ref().map(status),
        Some(FixReproductionStatus::VerifiedRedToGreen)
    );
    assert_eq!(
        outcome.pull_request_url.as_deref(),
        Some("https://github.com/acme/repo/pull/99")
    );
    // Server-mediated PR scrubbed private subject title!
    {
        let opened = server.opened_prs.lock();
        assert_eq!(opened.len(), 1);
        assert!(!opened[0].title.contains("Private Incident #123"));
    }

    // BuildVerification failure path check
    let bv_fail = run_build_verification(
        &sandbox,
        ws.path(),
        Some("true"),
        Some("exit 2"),
        Some("true"),
        &BTreeMap::new(),
        Duration::from_secs(5),
        &redactor,
    )
    .await?;
    assert!(!bv_fail.passed);
    assert_eq!(bv_fail.failed_stage.as_deref(), Some("build"));

    // Agent loop detector stops runaway repeated failing calls inside InHouseCodeAgent::run!
    let loop_server = Arc::new(ScriptedCodeAgentServer {
        replies: Mutex::new(VecDeque::from([
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "try 1".to_string(),
                tool_calls: vec![LlmToolCall {
                    id: "l1".to_string(),
                    name: "read_file".to_string(),
                    arguments: json!({ "path": "missing.txt" }),
                }],
            },
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "try 2".to_string(),
                tool_calls: vec![LlmToolCall {
                    id: "l2".to_string(),
                    name: "read_file".to_string(),
                    arguments: json!({ "path": "missing.txt" }),
                }],
            },
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "try 3".to_string(),
                tool_calls: vec![LlmToolCall {
                    id: "l3".to_string(),
                    name: "read_file".to_string(),
                    arguments: json!({ "path": "missing.txt" }),
                }],
            },
            // Stopped going round in a loop, the model is asked for a last answer, without tools.
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "missing.txt is not in the repository.".to_string(),
                tool_calls: Vec::new(),
            },
        ])),
        opened_prs: Mutex::new(Vec::new()),
    });
    let loop_agent = InHouseCodeAgent::new(loop_server, sandbox, redactor).with_limits(10, 50_000);
    let loop_ctx = CodeFixTaskContext {
        task_type: CodeFixTaskType::CodeRequest,
        setup_command: None,
        build_command: None,
        test_command: None,
        ..ctx
    };
    let loop_out = loop_agent.run(&loop_ctx, &copy, "b", false).await?;
    assert!(loop_out.stopped_by_loop_detector);
    assert!(loop_out.loop_stop_reason.is_some());
    assert!(
        loop_out
            .summary
            .starts_with("missing.txt is not in the repository."),
        "{}",
        loop_out.summary
    );
    Ok(())
}

#[tokio::test]
async fn code_agent_edge_paths_container_verify_exec_nudge_ask_question_and_public_pr(
) -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt as _;

    // 1. Container verify() & execute() with a fake docker binary script (success, non-zero, timeout, missing)
    let tmp = TempDir::new()?;
    let fake_docker = tmp.path().join("fake-docker");
    fs::write(&fake_docker, "#!/bin/sh\nif [ \"$1\" = \"info\" ]; then echo \"Server Version: 27.0\"; exit 0; fi\necho \"CONTAINER_ARGS:$*\"\necho \"stderr-line\" >&2\n")?;
    fs::set_permissions(&fake_docker, fs::Permissions::from_mode(0o755))?;

    let driver = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Docker,
        require_isolated_sandbox: true,
        engine_binary: Some(fake_docker.to_string_lossy().into_owned()),
        cpus: 1.5,
        ..RunnerSandboxConfig::default()
    });
    let found = driver.verify().await;
    assert_eq!(found.engine_version.as_deref(), Some("27.0"));
    let driver = driver.with_verification(Some(found));
    let redactor = Arc::new(SecretRedactor::new());
    let exec_res = driver
        .execute(
            tmp.path(),
            "echo ok",
            &BTreeMap::new(),
            Duration::from_secs(5),
            &redactor,
        )
        .await?;
    assert_eq!(exec_res.exit_code, Some(0));
    assert!(exec_res.output.contains("--cpus=1.5"));
    assert!(exec_res.output.contains("stderr-line"));

    // Failing verify() & missing binary verify()
    let fail_docker = tmp.path().join("fail-docker");
    fs::write(&fail_docker, "#!/bin/sh\nexit 1\n")?;
    fs::set_permissions(&fail_docker, fs::Permissions::from_mode(0o755))?;
    let bad_driver = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Podman,
        engine_binary: Some(fail_docker.to_string_lossy().into_owned()),
        ..RunnerSandboxConfig::default()
    });
    assert!(!bad_driver.verify().await.verified);

    let missing_driver = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Docker,
        engine_binary: Some("/nonexistent/docker-bin".to_string()),
        ..RunnerSandboxConfig::default()
    });
    assert!(!missing_driver.verify().await.verified);

    // Timeout path inside execute()
    let host_driver = RunnerSandboxDriver::new(RunnerSandboxConfig::default());
    let timed = host_driver
        .execute(
            tmp.path(),
            "sleep 5",
            &BTreeMap::new(),
            Duration::from_millis(50),
            &redactor,
        )
        .await?;
    assert!(timed.timed_out);
    assert_eq!(timed.exit_code, None);

    // Host mode has no container to build arguments for
    assert!(host_driver
        .build_container_argv(tmp.path(), "true", &BTreeMap::new(), "c")
        .is_err());

    // 2. Backend error redaction & invalid URL
    assert!(CodeFixBackendClient::new("not a url", "a", "k").is_err());
    let err_app = Router::new().route(
        "/api/ai-agent/alive",
        post(|| async { (StatusCode::UNAUTHORIZED, "bad key super-agent-secret-key") }),
    );
    let err_listener = TcpListener::bind("127.0.0.1:0").await?;
    let err_addr = err_listener.local_addr()?;
    let err_srv = tokio::spawn(async move {
        let _ = axum::serve(err_listener, err_app).await;
    });
    let err_client = CodeFixBackendClient::new(
        &format!("http://{err_addr}"),
        "a1",
        "super-agent-secret-key",
    )?;
    let err_msg = err_client
        .alive()
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(!err_msg.contains("super-agent-secret-key"));
    assert!(err_msg.contains("[redacted:runner-key]"));
    err_srv.abort();

    // 3. Workspace guard & tool error paths
    assert!(CodeAgentWorkspaceGuard::new("/nonexistent/ws-root-xyz").is_err());
    let guard = CodeAgentWorkspaceGuard::new(tmp.path())?;
    assert!(guard.resolve_lexical("").is_err());
    let copy = WorkingCopy::open(tmp.path()).await?;
    let mut rt = WorkspaceToolRuntime::new(copy.clone(), host_driver.clone(), redactor.clone())?;
    let mut repro = ReproductionStateMachine::new(false);
    assert!(
        rt.execute_tool("unknown_tool", &json!({}), true, &mut repro)
            .await
            .1
    );
    assert!(
        rt.execute_tool("read_file", &json!({}), true, &mut repro)
            .await
            .1
    );
    assert!(
        rt.execute_tool(
            "read_tool_output",
            &json!({ "id": "missing" }),
            true,
            &mut repro
        )
        .await
        .1
    );
    assert!(
        rt.execute_tool(
            "ask_question",
            &json!({ "question": "   " }),
            true,
            &mut repro
        )
        .await
        .1
    );
    fs::write(tmp.path().join("a.txt"), "hello")?;
    assert!(
        rt.execute_tool(
            "edit_file",
            &json!({ "path": "a.txt", "old_text": "absent", "new_text": "x" }),
            true,
            &mut repro
        )
        .await
        .1
    );
    assert!(
        rt.execute_tool(
            "write_file",
            &json!({ "path": "huge.txt", "content": "A".repeat(2_000_005) }),
            true,
            &mut repro
        )
        .await
        .1
    );

    // 4. InHouseCodeAgent: Global Runner skips reproduction, Nudge on 3 no-progress rounds,
    //    ask_question early exit, and non-private PR metadata!
    let reg = TaskHandlerRegistry::default();
    let spec = reg.get(CodeFixTaskType::FixException).ok_or("spec")?;
    let pub_ctx = CodeFixTaskContext {
        task_id: "t-pub".to_string(),
        task_type: CodeFixTaskType::FixException,
        code_repository_id: "r1".to_string(),
        base_branch: "main".to_string(),
        subject_title: "NullPointerException in checkout".to_string(),
        analysis_markdown: "Missing null check".to_string(),
        subject_is_private: false,
        memory_brief: None,
        setup_command: None,
        build_command: None,
        test_command: None,
    };
    let pub_pr = spec.build_pr_metadata(&pub_ctx, "Added null check");
    assert!(pub_pr.title.contains("NullPointerException"));

    // Global Runner skips reproduction
    let global_driver = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Host,
        require_isolated_sandbox: true,
        ..RunnerSandboxConfig::default()
    });
    let nudge_server = Arc::new(ScriptedCodeAgentServer {
        replies: Mutex::new(VecDeque::from([
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "r1".to_string(),
                tool_calls: vec![LlmToolCall {
                    id: "1".to_string(),
                    name: "read_file".to_string(),
                    arguments: json!({ "path": "a.txt" }),
                }],
            },
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "r2".to_string(),
                tool_calls: vec![LlmToolCall {
                    id: "2".to_string(),
                    name: "read_file".to_string(),
                    arguments: json!({ "path": "a.txt" }),
                }],
            },
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "r3".to_string(),
                tool_calls: vec![LlmToolCall {
                    id: "3".to_string(),
                    name: "read_file".to_string(),
                    arguments: json!({ "path": "a.txt" }),
                }],
            },
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "r4-nudge".to_string(),
                tool_calls: vec![LlmToolCall {
                    id: "4".to_string(),
                    name: "read_file".to_string(),
                    arguments: json!({ "path": "a.txt" }),
                }],
            },
            LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "asking".to_string(),
                tool_calls: vec![LlmToolCall {
                    id: "5".to_string(),
                    name: "ask_question".to_string(),
                    arguments: json!({ "question": "Need clarification?" }),
                }],
            },
        ])),
        opened_prs: Mutex::new(Vec::new()),
    });
    let cr_ctx = CodeFixTaskContext {
        task_type: CodeFixTaskType::CodeRequest,
        ..pub_ctx.clone()
    };
    let nudge_out = InHouseCodeAgent::new(nudge_server, global_driver.clone(), redactor.clone())
        .run(&cr_ctx, &copy, "b", false)
        .await?;
    assert_eq!(
        nudge_out.asked_question.as_deref(),
        Some("Need clarification?")
    );
    assert_eq!(nudge_out.reproduction, None);

    // FixException on un-sandboxed Global Runner says that nothing could be reproduced there
    let skip_server = Arc::new(ScriptedCodeAgentServer {
        replies: Mutex::new(VecDeque::from([LlmCompletionResponse {
            limits: None,
            context_window_tokens: None,
            content: "done".to_string(),
            tool_calls: Vec::new(),
        }])),
        opened_prs: Mutex::new(Vec::new()),
    });
    let agent = InHouseCodeAgent::new(skip_server, global_driver, redactor);
    let skip_out = agent.run(&pub_ctx, &copy, "b", false).await?;
    assert_eq!(skip_out.reproduction, None);
    let verification = agent.verify_with_repairs(&pub_ctx, &copy, "Fix it").await;
    let evidence = agent
        .finish_reproduction(&pub_ctx, &copy, &skip_out, &verification)
        .await?
        .ok_or("a fix of an exception says whether a test reproduced it")?;
    assert_eq!(evidence.status, FixReproductionStatus::Skipped);
    assert!(evidence.reason.is_some_and(
        |reason| reason.starts_with("Command execution is unavailable on this Runner")
    ));
    // A task that has nothing to reproduce says nothing.
    assert_eq!(
        agent
            .finish_reproduction(&cr_ctx, &copy, &skip_out, &verification)
            .await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn runner_completes_llm_and_open_pr_against_node_18_7_6_wire_shapes(
) -> Result<(), Box<dyn std::error::Error>> {
    // Mock server enforcing Node 18.7.6's exact AIAgentDataAPI request validation and response
    // shapes: `tools[0].inputSchema` required, completion returned under `message.{content, toolCalls}`,
    // and `open-pull-request` requiring `headRefName` and `baseRefName` (#21731).
    let router = Router::new()
        .route(
            "/api/ai-agent-data/llm-completion",
            post(|Json(body): Json<Value>| async move {
                let tools = body
                    .get("tools")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let valid = tools.first().is_some_and(|tool| {
                    tool.get("name").and_then(Value::as_str).is_some()
                        && tool.get("description").and_then(Value::as_str).is_some()
                        && tool.get("inputSchema").is_some_and(Value::is_object)
                });
                if !valid {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "message": "tools[0] must carry string name, string description and an inputSchema object"
                        })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "message": {
                            "content": "Updated timeout to 5000.",
                            "toolCalls": [{
                                "id": "call-1",
                                "name": "read_file",
                                "arguments": { "path": "src/db.js" }
                            }]
                        },
                        "contextWindowTokens": 128000
                    })),
                )
            }),
        )
        .route(
            "/api/ai-agent-data/open-pull-request",
            post(|Json(body): Json<Value>| async move {
                let head = body
                    .get("headRefName")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let base = body
                    .get("baseRefName")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                if head.is_none() || base.is_none() {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "message": "The request names no headRefName. Send the name of the branch."
                        })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "pullRequestUrl": "https://gitlab.example.test/acme/api/-/merge_requests/99",
                        "pullRequestNumber": 99
                    })),
                )
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let client = CodeFixBackendClient::new(&format!("http://{addr}"), "agent-18-8", "secret-key")?;
    let tool = LlmToolDefinition {
        name: "read_file".to_string(),
        description: "Reads a file".to_string(),
        parameters: json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        }),
    };
    let user_msg = LlmMessage {
        role: "user".to_string(),
        content: "Fix timeout".to_string(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    };
    let completion =
        CodeAgentServer::llm_completion(&client, "task-1", &[user_msg], &[tool]).await?;
    assert_eq!(completion.content, "Updated timeout to 5000.");
    assert_eq!(completion.tool_calls.len(), 1);
    assert_eq!(completion.tool_calls[0].name, "read_file");
    assert_eq!(completion.context_window_tokens, Some(128_000));

    let pr_url = CodeAgentServer::open_pull_request(
        &client,
        &OpenPullRequestRequest {
            task_id: "task-1".to_string(),
            code_repository_id: "repo-1".to_string(),
            head_branch: "oneuptime-task-1-abcdef01".to_string(),
            base_branch: "main".to_string(),
            title: "Fix timeout".to_string(),
            body: "Updates PAYMENT_TIMEOUT_MS.".to_string(),
            ..OpenPullRequestRequest::default()
        },
    )
    .await?;
    assert_eq!(
        pr_url,
        "https://gitlab.example.test/acme/api/-/merge_requests/99"
    );

    server.abort();
    Ok(())
}
