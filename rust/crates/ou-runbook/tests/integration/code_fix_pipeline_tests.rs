//! End-to-end integration tests for the Rust Runner AI code-fix pipeline (#14097):
//! - Full `ONEUPTIME_RUNNER_SANDBOX_*` environment variable parsing, clamping, container argv, and posture report.
//! - Real `git clone` (with stale branch fallback), branch creation, agent `edit_file`, `git commit`,
//!   `git push` to a real bare Git repository, `open-pull-request`, background `/api/ai-agent/alive`
//!   lease heartbeat, and secret redaction.
//! - `NoFixFound` reporting and HTTP 400 fallback to `Completed`.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::{Json, Router};
use ou_config::EnvSource;
use ou_runbook::{
    poll_code_fix_work_once, CodeFixBackendClient, CodeFixRepositoryToken, CodeFixTaskType,
    GitCredentialHandle, RunnerCapabilitySet, RunnerConfig, RunnerHeartbeatReply,
    RunnerSandboxConfig, RunnerSandboxDriver, RunnerStanding, SandboxNetworkPolicy,
    SandboxRuntimeMode, ALL_CODE_FIX_TASK_TYPES, MAX_SANDBOX_CPUS, MAX_SANDBOX_MEMORY_MB,
    MAX_SANDBOX_PIDS_LIMIT, MAX_SANDBOX_TMPFS_SIZE_MB, MIN_SANDBOX_CPUS, MIN_SANDBOX_MEMORY_MB,
    MIN_SANDBOX_PIDS_LIMIT, MIN_SANDBOX_TMPFS_SIZE_MB, RUNNER_SANDBOX_HOST_INFO_KEY,
    SUPPORTED_CODE_HOSTS,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn run_git_sync(cwd: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let out = Command::new("git").current_dir(cwd).args(args).output()?;
    if !out.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Creates a local bare Git repository with an initial commit on `default_branch`.
fn create_bare_repo(
    root: &Path,
    default_branch: &str,
) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let bare = root.join("origin.git");
    let seed = root.join("seed");
    fs::create_dir_all(&bare)?;
    fs::create_dir_all(&seed)?;

    run_git_sync(&bare, &["init", "--bare"])?;
    run_git_sync(
        &bare,
        &[
            "symbolic-ref",
            "HEAD",
            &format!("refs/heads/{default_branch}"),
        ],
    )?;

    run_git_sync(&seed, &["init"])?;
    run_git_sync(&seed, &["checkout", "-b", default_branch])?;
    fs::create_dir_all(seed.join("src"))?;
    fs::write(
        seed.join("src/lib.rs"),
        "pub fn divide(a: i32, b: i32) -> i32 {\n    a / b\n}\n",
    )?;
    run_git_sync(&seed, &["add", "-A"])?;
    run_git_sync(
        &seed,
        &[
            "-c",
            "user.name=Test Seed",
            "-c",
            "user.email=seed@example.com",
            "commit",
            "-m",
            "initial commit",
        ],
    )?;
    run_git_sync(&seed, &["remote", "add", "origin", &bare.to_string_lossy()])?;
    run_git_sync(&seed, &["push", "origin", default_branch])?;
    Ok(bare)
}

#[test]
fn all_runner_sandbox_env_vars_are_parsed_clamped_and_applied_to_container_argv() -> TestResult {
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", "https://oneuptime.example.com");
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "runner-secret-key");
    env.set("ONEUPTIME_RUNNER_IS_GLOBAL", "true");
    env.set("ONEUPTIME_RUNNER_SANDBOX_MODE", "gvisor");
    env.set("ONEUPTIME_RUNNER_SANDBOX_ENGINE_BINARY", "/usr/bin/docker");
    env.set("ONEUPTIME_RUNNER_SANDBOX_RUNTIME", "runsc-custom");
    env.set("ONEUPTIME_RUNNER_SANDBOX_IMAGE", "ghcr.io/org/sandbox:1.2");
    env.set("ONEUPTIME_RUNNER_SANDBOX_USER", "10001:10001");
    env.set("ONEUPTIME_RUNNER_SANDBOX_PIDS_LIMIT", "512");
    env.set("ONEUPTIME_RUNNER_SANDBOX_CPUS", "4.5");
    env.set("ONEUPTIME_RUNNER_SANDBOX_MEMORY_MB", "4096");
    env.set("ONEUPTIME_RUNNER_SANDBOX_TMPFS_SIZE_MB", "1024");
    env.set("ONEUPTIME_RUNNER_SANDBOX_TMPFS_NOEXEC", "false");
    env.set(
        "ONEUPTIME_RUNNER_SANDBOX_NETWORK_POLICY",
        "allowlisted-egress",
    );
    env.set("ONEUPTIME_RUNNER_SANDBOX_EGRESS_NETWORK", "ou-egress-net");
    env.set(
        "ONEUPTIME_RUNNER_SANDBOX_ALLOWED_EGRESS_HOSTS",
        "registry.npmjs.org, crates.io, registry.npmjs.org",
    );
    env.set(
        "ONEUPTIME_RUNNER_SANDBOX_EGRESS_PROXY_URL",
        "http://egress-proxy.internal:3128",
    );
    env.set(
        "ONEUPTIME_RUNNER_SANDBOX_SECCOMP_PROFILE",
        "/etc/oneuptime/seccomp.json",
    );
    env.set(
        "ONEUPTIME_RUNNER_SANDBOX_ENV_ALLOWLIST",
        "CUSTOM_TOOL_FLAG, ANOTHER_FLAG, CUSTOM_TOOL_FLAG",
    );

    let cfg = RunnerConfig::from_env(&env)?;
    assert!(cfg.warnings.is_empty());
    let sb = cfg.sandbox_config();
    assert_eq!(sb.mode, SandboxRuntimeMode::GVisor);
    assert!(sb.require_isolated_sandbox);
    assert_eq!(sb.engine_binary.as_deref(), Some("/usr/bin/docker"));
    assert_eq!(sb.oci_runtime.as_deref(), Some("runsc-custom"));
    assert_eq!(sb.image, "ghcr.io/org/sandbox:1.2");
    assert_eq!(sb.user, "10001:10001");
    assert_eq!(sb.pids_limit, 512);
    assert!((sb.cpus - 4.5).abs() < f64::EPSILON);
    assert_eq!(sb.memory_mb, 4096);
    assert_eq!(sb.memory_swap_mb, Some(4096));
    assert_eq!(sb.tmpfs_size_mb, 1024);
    assert!(!sb.tmpfs_noexec);
    assert_eq!(sb.network_policy, SandboxNetworkPolicy::AllowlistedEgress);
    assert_eq!(sb.egress_network.as_deref(), Some("ou-egress-net"));
    assert_eq!(
        sb.allowed_egress_hosts,
        vec!["registry.npmjs.org", "crates.io"]
    );
    assert_eq!(
        sb.egress_proxy_url.as_deref(),
        Some("http://egress-proxy.internal:3128")
    );
    assert_eq!(
        sb.seccomp_profile.as_deref(),
        Some("/etc/oneuptime/seccomp.json")
    );
    assert_eq!(
        sb.extra_env_allowlist,
        vec!["CUSTOM_TOOL_FLAG", "ANOTHER_FLAG"]
    );

    let driver = RunnerSandboxDriver::new(sb);
    let tmp = TempDir::new()?;
    let mut caller_env = BTreeMap::new();
    caller_env.insert("CUSTOM_TOOL_FLAG".to_string(), "on".to_string());
    caller_env.insert(
        "AWS_SECRET_ACCESS_KEY".to_string(),
        "never-leak".to_string(),
    );

    let (bin, args) = driver.build_container_argv(tmp.path(), "cargo test", &caller_env, "sb-1")?;
    assert_eq!(bin, "/usr/bin/docker");
    assert!(args.contains(&"/tmp:rw,nosuid,nodev,size=1024m".to_string()));
    assert!(args.contains(&"--security-opt=seccomp=/etc/oneuptime/seccomp.json".to_string()));
    assert!(args.contains(&"--runtime=runsc-custom".to_string()));
    // A test command: the network and its proxy are for the setup command alone.
    assert!(args.contains(&"--network=none".to_string()));
    assert!(args.contains(&"--pids-limit=512".to_string()));
    assert!(args.contains(&"--memory=4096m".to_string()));
    assert!(args.contains(&"--memory-swap=4096m".to_string()));
    assert!(!args.iter().any(|arg| arg.contains("egress-proxy")));
    assert!(args.contains(&"CUSTOM_TOOL_FLAG=on".to_string()));
    assert!(!args.iter().any(|a| a.contains("never-leak")));

    assert_eq!(driver.config().unused_network(), None);
    let report = driver.capability_report();
    assert_eq!(RUNNER_SANDBOX_HOST_INFO_KEY, "codeAgentSandbox");
    assert_eq!(report["mode"], json!("gvisor"));
    assert_eq!(report["isIsolated"], json!(true));
    // The engine was not asked here.
    assert_eq!(report["verified"], json!(false));
    assert_eq!(report["canRunCodeFixCommandsOnGlobalRunner"], json!(false));
    assert_eq!(
        report["posture"]["allowlistedEgressConfigured"],
        json!(true)
    );
    assert_eq!(report["posture"]["ociRuntime"], json!("runsc-custom"));

    // Verify numeric clamping at both lower and upper bounds.
    let mut low = EnvSource::new();
    low.set("ONEUPTIME_RUNNER_SANDBOX_PIDS_LIMIT", "1");
    low.set("ONEUPTIME_RUNNER_SANDBOX_CPUS", "0.01");
    low.set("ONEUPTIME_RUNNER_SANDBOX_MEMORY_MB", "4");
    low.set("ONEUPTIME_RUNNER_SANDBOX_TMPFS_SIZE_MB", "1");
    let low_sb = RunnerSandboxConfig::from_env(&low, false);
    assert_eq!(low_sb.pids_limit, MIN_SANDBOX_PIDS_LIMIT);
    assert!((low_sb.cpus - MIN_SANDBOX_CPUS).abs() < f64::EPSILON);
    assert_eq!(low_sb.memory_mb, MIN_SANDBOX_MEMORY_MB);
    assert_eq!(low_sb.tmpfs_size_mb, MIN_SANDBOX_TMPFS_SIZE_MB);

    let mut high = EnvSource::new();
    high.set("ONEUPTIME_RUNNER_SANDBOX_PIDS_LIMIT", "999999");
    high.set("ONEUPTIME_RUNNER_SANDBOX_CPUS", "512");
    high.set("ONEUPTIME_RUNNER_SANDBOX_MEMORY_MB", "999999");
    high.set("ONEUPTIME_RUNNER_SANDBOX_TMPFS_SIZE_MB", "999999");
    let high_sb = RunnerSandboxConfig::from_env(&high, false);
    assert_eq!(high_sb.pids_limit, MAX_SANDBOX_PIDS_LIMIT);
    assert!((high_sb.cpus - MAX_SANDBOX_CPUS).abs() < f64::EPSILON);
    assert_eq!(high_sb.memory_mb, MAX_SANDBOX_MEMORY_MB);
    assert_eq!(high_sb.tmpfs_size_mb, MAX_SANDBOX_TMPFS_SIZE_MB);

    Ok(())
}

#[test]
fn git_credentials_redact_secrets_and_cleanup_on_drop() -> TestResult {
    let tmp = TempDir::new()?;
    let secret = format!("ghs_secret_token_{}", Uuid::new_v4());
    let token_info = CodeFixRepositoryToken {
        token: secret.clone(),
        repository_url: Some("https://github.com/acme/api.git".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some("api".to_string()),
        username: "x-access-token".to_string(),
        server_opens_pull_request: true,
        code_host: None,
    };
    assert!(!format!("{token_info:?}").contains(&secret));
    assert!(!format!("{token_info:#?}").contains(&secret));

    let redactor = ou_runbook::SecretRedactor::new();
    let askpass_path = {
        let handle = GitCredentialHandle::create(
            tmp.path(),
            &secret,
            "x-access-token",
            "https://github.com/acme/api.git",
            &redactor,
        )?;
        assert!(!format!("{handle:?}").contains(&secret));
        assert!(!format!("{handle:#?}").contains(&secret));
        assert_eq!(
            handle.env().get("GIT_CONFIG_KEY_0").map(String::as_str),
            Some("http.https://github.com/.extraHeader")
        );
        assert_eq!(
            handle.env().get("GIT_CONFIG_NOSYSTEM").map(String::as_str),
            Some("1")
        );
        // What git is sent is hidden wherever it would be said.
        let header = handle
            .env()
            .get("GIT_CONFIG_VALUE_0")
            .cloned()
            .ok_or("missing the header")?;
        let said = redactor.redact(&format!("sent {header} and {secret}"), &[]);
        assert!(
            !said.contains(header.trim_start_matches("Authorization: Basic ")),
            "{said}"
        );
        assert!(!said.contains(&secret), "{said}");
        let path = handle
            .env()
            .get("GIT_ASKPASS")
            .ok_or("missing GIT_ASKPASS")?
            .clone();
        let script = fs::read_to_string(&path)?;
        assert!(
            !script.contains(&secret),
            "askpass script on disk must never contain the raw token"
        );
        std::path::PathBuf::from(path)
    };
    assert!(
        !askpass_path.exists(),
        "ephemeral askpass directory must be removed on Drop"
    );
    Ok(())
}

#[derive(Clone)]
struct MockCodeFixBackend {
    bare_repo: std::path::PathBuf,
    repo_token: String,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    llm_turn: Arc<AtomicUsize>,
    alive_count: Arc<AtomicUsize>,
    branch_existed_before_pr: Arc<Mutex<Option<bool>>>,
    make_changes: bool,
    reject_no_fix_found_with_400: bool,
}

async fn mock_code_fix_handler(
    State(state): State<MockCodeFixBackend>,
    req: Request,
) -> (StatusCode, Json<Value>) {
    let path = req.uri().path().to_string();
    let bytes = axum::body::to_bytes(req.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    state.calls.lock().push((path.clone(), body.clone()));

    match path.as_str() {
        "/api/ai-agent/alive" => {
            state.alive_count.fetch_add(1, Ordering::SeqCst);
            (StatusCode::OK, Json(json!({ "alive": true })))
        }
        "/api/ai-agent-task/get-pending-task" => (
            StatusCode::OK,
            Json(json!({
                "task": {
                    "id": "task-123456789abc",
                    "projectId": "proj-1",
                    "taskType": "FixException",
                }
            })),
        ),
        "/api/ai-agent-task/update-task-status" => {
            if state.reject_no_fix_found_with_400
                && body.get("status").and_then(Value::as_str) == Some("NoFixFound")
            {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "message": "Invalid status NoFixFound" })),
                );
            }
            (StatusCode::OK, Json(json!({ "success": true })))
        }
        "/api/ai-agent-data/get-exception-details" => (
            StatusCode::OK,
            Json(json!({
                "exception": {
                    "id": "exc-1",
                    "message": "division by zero in divide()",
                    "stackTrace": "at src/lib.rs:2"
                }
            })),
        ),
        "/api/ai-agent-data/get-code-repositories" => (
            StatusCode::OK,
            Json(json!({
                "repositories": [{
                    "id": "repo-1",
                    "organizationName": "acme",
                    "repositoryName": "math-service",
                    // Intentionally stale branch name to exercise default-branch fallback (`trunk`).
                    "mainBranchName": "main"
                }]
            })),
        ),
        "/api/ai-agent-data/get-repository-token" => (
            StatusCode::OK,
            Json(json!({
                "token": state.repo_token,
                "repositoryUrl": format!("file://{}", state.bare_repo.display()),
                "organizationName": "acme",
                "repositoryName": "math-service",
                "serverOpensPullRequest": true
            })),
        ),
        "/api/ai-agent-data/llm-completion" => {
            // Pause briefly so the background task lease heartbeat ticks at least once.
            tokio::time::sleep(Duration::from_millis(80)).await;
            let turn = state.llm_turn.fetch_add(1, Ordering::SeqCst);
            if state.make_changes && turn == 0 {
                (
                    StatusCode::OK,
                    Json(json!({
                        "content": "Guarding against zero divisor in src/lib.rs.",
                        "toolCalls": [{
                            "id": "call-1",
                            "name": "edit_file",
                            "arguments": {
                                "path": "src/lib.rs",
                                "old_text": "    a / b",
                                "new_text": "    if b == 0 { 0 } else { a / b }"
                            }
                        }]
                    })),
                )
            } else if state.make_changes {
                (
                    StatusCode::OK,
                    Json(json!({
                        "content": "Fixed divide-by-zero in src/lib.rs.",
                        "toolCalls": []
                    })),
                )
            } else {
                (
                    StatusCode::OK,
                    Json(json!({
                        "content": "No safe code change identified.",
                        "toolCalls": []
                    })),
                )
            }
        }
        "/api/ai-agent-data/open-pull-request" => {
            // Verify the head branch was ALREADY pushed to the bare repo BEFORE open-pull-request!
            let head_branch = body
                .get("headBranch")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let exists = Command::new("git")
                .current_dir(&state.bare_repo)
                .args([
                    "rev-parse",
                    "--verify",
                    &format!("refs/heads/{head_branch}"),
                ])
                .output()
                .is_ok_and(|o| o.status.success());
            *state.branch_existed_before_pr.lock() = Some(exists);
            (
                StatusCode::OK,
                Json(json!({
                    "success": true,
                    "pullRequestUrl": "https://github.com/acme/math-service/pull/42"
                })),
            )
        }
        _ => (
            StatusCode::NOT_FOUND,
            Json(json!({ "message": "not found" })),
        ),
    }
}

fn build_test_runner(
    base_url: &str,
    temp_dir: &Path,
) -> Result<(CodeFixBackendClient, RunnerConfig, RunnerStanding), Box<dyn std::error::Error>> {
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", base_url);
    let runner_id = Uuid::new_v4().to_string();
    env.set("ONEUPTIME_RUNNER_ID", runner_id.clone());
    env.set("ONEUPTIME_RUNNER_KEY", "test-runner-key");
    env.set("TMPDIR", temp_dir.display().to_string());
    let mut cfg = RunnerConfig::from_env(&env)?;
    // Use a fast lease heartbeat interval so the test observes live heartbeats deterministically.
    cfg.job_heartbeat_interval_ms = 30;
    // The fake OneUptime stands in for GitHub's API too.
    cfg.github_api_url = base_url.to_string();
    let standing = RunnerStanding::new(&cfg);
    standing.note_heartbeat(&RunnerHeartbeatReply {
        capabilities: Some(RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: true,
            can_run_ai_commands: false,
        }),
        is_global_runner: Some(false),
        raised_log_level: None,
    });
    let client = CodeFixBackendClient::new(base_url, runner_id, "test-runner-key")?;
    Ok((client, cfg, standing))
}

#[tokio::test]
async fn poll_code_fix_work_clones_branches_commits_pushes_heartbeats_and_opens_pr() -> TestResult {
    let root = TempDir::new()?;
    let bare_repo = create_bare_repo(root.path(), "trunk")?;
    let work_tmp = TempDir::new()?;
    let repo_token = format!("ghs_ephemeral_repo_token_{}", Uuid::new_v4());

    let mock_state = MockCodeFixBackend {
        bare_repo: bare_repo.clone(),
        repo_token: repo_token.clone(),
        calls: Arc::new(Mutex::new(Vec::new())),
        llm_turn: Arc::new(AtomicUsize::new(0)),
        alive_count: Arc::new(AtomicUsize::new(0)),
        branch_existed_before_pr: Arc::new(Mutex::new(None)),
        make_changes: true,
        reject_no_fix_found_with_400: false,
    };

    let app = Router::new()
        .fallback(mock_code_fix_handler)
        .with_state(mock_state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (client, cfg, standing) = build_test_runner(&base_url, work_tmp.path())?;
    let outcome = poll_code_fix_work_once(&client, &cfg, &standing)
        .await?
        .ok_or("expected a code-fix outcome")?;

    assert_eq!(outcome.task_id, "task-123456789abc");
    assert_eq!(outcome.task_type, CodeFixTaskType::FixException);
    assert_eq!(outcome.reported_status, "Completed");
    assert!(outcome.error_message.is_none());
    let run_outcome = outcome.run_outcome.ok_or("expected run_outcome")?;
    assert_eq!(
        run_outcome.pull_request_url.as_deref(),
        Some("https://github.com/acme/math-service/pull/42")
    );
    assert_eq!(run_outcome.changed_files, vec!["src/lib.rs"]);

    // 1. Background lease heartbeat fired while the agent ran.
    assert!(
        mock_state.alive_count.load(Ordering::SeqCst) >= 1,
        "expected at least one /api/ai-agent/alive lease heartbeat during execution"
    );

    // 2. Branch was pushed to the bare repo BEFORE open-pull-request was called!
    assert_eq!(
        *mock_state.branch_existed_before_pr.lock(),
        Some(true),
        "head branch must be pushed before /api/ai-agent-data/open-pull-request"
    );

    // 3. Inspect the pushed commit in the real bare repository.
    // Node's name for a fix of an exception: the prefix and the task id's first eight
    // characters, which the server requires the branch to end with.
    let head_branch = "oneuptime-fix-exception-task-123";
    let committed_file = run_git_sync(&bare_repo, &["show", &format!("{head_branch}:src/lib.rs")])?;
    assert!(
        committed_file.contains("if b == 0 { 0 } else { a / b }"),
        "pushed commit must contain agent edit: {committed_file}"
    );
    let author = run_git_sync(
        &bare_repo,
        &["log", "-1", "--format=%an <%ae>", head_branch],
    )?;
    assert_eq!(author.trim(), "OneUptime AI Agent <ai-agent@oneuptime.com>");

    // 4. Inspect wire requests sent to the backend.
    let calls = mock_state.calls.lock().clone();
    let pending_req = calls
        .iter()
        .find(|(p, _)| p == "/api/ai-agent-task/get-pending-task")
        .map(|(_, b)| b.clone())
        .ok_or("missing get-pending-task")?;
    assert_eq!(
        pending_req["supportedTaskTypes"].as_array().map(Vec::len),
        Some(ALL_CODE_FIX_TASK_TYPES.len())
    );

    let token_req = calls
        .iter()
        .find(|(p, _)| p == "/api/ai-agent-data/get-repository-token")
        .map(|(_, b)| b.clone())
        .ok_or("missing get-repository-token")?;
    assert_eq!(token_req["codeRepositoryId"], json!("repo-1"));
    assert_eq!(token_req["supportedCodeHosts"], json!(SUPPORTED_CODE_HOSTS));

    let pr_req = calls
        .iter()
        .find(|(p, _)| p == "/api/ai-agent-data/open-pull-request")
        .map(|(_, b)| b.clone())
        .ok_or("missing open-pull-request")?;
    assert_eq!(
        pr_req["baseBranch"],
        json!("trunk"),
        "PR must target actual checked-out default branch after stale-branch fallback"
    );
    assert_eq!(pr_req["headBranch"], json!(head_branch));

    let final_status = calls
        .iter()
        .rev()
        .find(|(p, _)| p == "/api/ai-agent-task/update-task-status")
        .map(|(_, b)| b.clone())
        .ok_or("missing final update-task-status")?;
    assert_eq!(final_status["status"], json!("Completed"));
    assert_eq!(
        final_status["pullRequestUrls"],
        json!(["https://github.com/acme/math-service/pull/42"])
    );

    // 5. Ephemeral token never leaked in any outbound request body or leftover temp files.
    for (path, body) in &calls {
        assert!(
            !body.to_string().contains(&repo_token),
            "outbound request to {path} leaked repository token!"
        );
    }
    // The folder that workspaces are made in stays, with nothing in it.
    let workspaces = work_tmp.path().join("oneuptime-ai-agent");
    let left: Vec<PathBuf> = fs::read_dir(work_tmp.path())?
        .chain(fs::read_dir(&workspaces)?)
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        left,
        [workspaces],
        "ephemeral workspace and git credential directories must be cleaned up"
    );
    Ok(())
}

#[tokio::test]
async fn poll_code_fix_work_reports_no_fix_found_and_falls_back_to_completed_on_400() -> TestResult
{
    let root = TempDir::new()?;
    let bare_repo = create_bare_repo(root.path(), "main")?;
    let work_tmp = TempDir::new()?;

    // Case A: Modern server accepts `NoFixFound`.
    let state_modern = MockCodeFixBackend {
        bare_repo: bare_repo.clone(),
        repo_token: "tok-no-fix".to_string(),
        calls: Arc::new(Mutex::new(Vec::new())),
        llm_turn: Arc::new(AtomicUsize::new(0)),
        alive_count: Arc::new(AtomicUsize::new(0)),
        branch_existed_before_pr: Arc::new(Mutex::new(None)),
        make_changes: false,
        reject_no_fix_found_with_400: false,
    };
    let app = Router::new()
        .fallback(mock_code_fix_handler)
        .with_state(state_modern.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (client, cfg, standing) = build_test_runner(&base_url, work_tmp.path())?;
    let outcome = poll_code_fix_work_once(&client, &cfg, &standing)
        .await?
        .ok_or("expected NoFixFound outcome")?;
    assert_eq!(outcome.reported_status, "NoFixFound");
    assert!(
        !state_modern
            .calls
            .lock()
            .iter()
            .any(|(p, _)| p == "/api/ai-agent-data/open-pull-request"),
        "open-pull-request must not be called when no files changed"
    );

    // Case B: Older server rejects `NoFixFound` with HTTP 400 -> Runner falls back to `Completed`.
    let state_legacy = MockCodeFixBackend {
        bare_repo,
        repo_token: "tok-legacy-400".to_string(),
        calls: Arc::new(Mutex::new(Vec::new())),
        llm_turn: Arc::new(AtomicUsize::new(0)),
        alive_count: Arc::new(AtomicUsize::new(0)),
        branch_existed_before_pr: Arc::new(Mutex::new(None)),
        make_changes: false,
        reject_no_fix_found_with_400: true,
    };
    let app2 = Router::new()
        .fallback(mock_code_fix_handler)
        .with_state(state_legacy.clone());
    let listener2 = TcpListener::bind("127.0.0.1:0").await?;
    let base_url2 = format!("http://{}", listener2.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener2, app2).await;
    });

    let (client2, cfg2, standing2) = build_test_runner(&base_url2, work_tmp.path())?;
    let outcome2 = poll_code_fix_work_once(&client2, &cfg2, &standing2)
        .await?
        .ok_or("expected Completed fallback outcome")?;
    assert_eq!(outcome2.reported_status, "Completed");

    let status_calls: Vec<String> = state_legacy
        .calls
        .lock()
        .iter()
        .filter(|(p, _)| p == "/api/ai-agent-task/update-task-status")
        .filter_map(|(_, b)| {
            b.get("status")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .collect();
    assert_eq!(status_calls, vec!["InProgress", "NoFixFound", "Completed"]);
    Ok(())
}
