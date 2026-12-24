//! A claimed code-fix task run end to end against a recording OneUptime and real git
//! repositories (Node's `packages/Runner/TaskHandlers` and `Utils/TaskLogger.ts`):
//! failed look-ups end in Error and ask for no pull request; the agent is given the
//! GitHub request, issue, discussion and diff; the change is built and tested before
//! the pull request, which says how that went; a revision lands on the pull request's
//! branch and a review reads its head; every repository is worked; each step reaches the
//! task's log as it happens.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::{Json, Router};
use ou_config::EnvSource;
use ou_runbook::{
    parse_review, poll_code_fix_work_once, CodeFixBackendClient, CodeFixPollOutcome,
    RunnerCapabilitySet, RunnerConfig, RunnerHeartbeatReply, RunnerStanding, NO_REPOSITORY_MESSAGE,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(super) const TASK_ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
pub(super) const REPO_A: &str = "6f1e9a3c-0b7e-4c51-9a55-3f0d2a8b4c11";
const REPO_B: &str = "9b2d4e6f-1a3c-4e5f-8a7b-2c4d6e8f0a12";

pub(super) fn git(cwd: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let out = Command::new("git").current_dir(cwd).args(args).output()?;
    if !out.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A bare repository on `main` holding `src/lib.rs`, and a second branch when asked.
pub(super) fn bare_repo(
    root: &Path,
    name: &str,
    extra_branch: Option<(&str, &str, &str)>,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let bare = root.join(format!("{name}.git"));
    let seed = root.join(format!("{name}-seed"));
    fs::create_dir_all(&bare)?;
    fs::create_dir_all(seed.join("src"))?;
    git(&bare, &["init", "--bare"])?;
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
    git(&seed, &["init"])?;
    git(&seed, &["checkout", "-b", "main"])?;
    fs::write(
        seed.join("src/lib.rs"),
        "pub fn divide(a: i32, b: i32) -> i32 {\n    a / b\n}\n",
    )?;
    let commit = [
        "-c",
        "user.name=Seed",
        "-c",
        "user.email=seed@example.com",
        "commit",
        "-m",
    ];
    git(&seed, &["add", "-A"])?;
    git(&seed, &[&commit[..], &["initial"][..]].concat())?;
    git(&seed, &["remote", "add", "origin", &bare.to_string_lossy()])?;
    git(&seed, &["push", "origin", "main"])?;
    if let Some((branch, file, content)) = extra_branch {
        git(&seed, &["checkout", "-b", branch])?;
        fs::write(seed.join(file), content)?;
        git(&seed, &["add", "-A"])?;
        git(&seed, &[&commit[..], &["pull request work"][..]].concat())?;
        git(&seed, &["push", "origin", branch])?;
    }
    Ok(bare)
}

/// A OneUptime that answers each path as scripted, the model with the next scripted
/// reply, and records every request with when it came.
/// A path OneUptime restarts at, how long that takes, and when it began.
type Restart = (&'static str, Duration, Option<Instant>);

#[derive(Clone, Default)]
pub(super) struct Mock {
    answers: Arc<Mutex<HashMap<String, (u16, Value)>>>,
    pub(super) repo_urls: Arc<Mutex<HashMap<String, String>>>,
    pub(super) llm: Arc<Mutex<VecDeque<Value>>>,
    calls: Arc<Mutex<Vec<(String, Value, u128)>>>,
    started: Arc<Mutex<Option<Instant>>>,
    /// It begins with the first request to the path, but for the one that says a task has
    /// started.
    restart: Arc<Mutex<Option<Restart>>>,
    /// Whether the Git server of a repository that is not on GitHub is a directory.
    serves_local_repositories: bool,
}

impl Mock {
    pub(super) fn answer(&self, path: &str, status: u16, body: Value) -> &Self {
        self.answers.lock().insert(path.to_string(), (status, body));
        self
    }

    pub(super) fn calls_to(&self, path: &str) -> Vec<Value> {
        self.calls
            .lock()
            .iter()
            .filter(|(p, _, _)| p == path)
            .map(|(_, body, _)| body.clone())
            .collect()
    }

    pub(super) fn log_lines(&self) -> Vec<String> {
        self.calls_to("/api/ai-agent-task-log/create-log")
            .iter()
            .filter_map(|body| body["message"].as_str().map(ToOwned::to_owned))
            .collect()
    }

    pub(super) fn timeline(&self) -> String {
        self.calls
            .lock()
            .iter()
            .map(|(path, _, ms)| format!("{ms:>6}ms {path}"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

async fn mock_handler(State(mock): State<Mock>, req: Request) -> (StatusCode, Json<Value>) {
    let path = req.uri().path().to_string();
    // GitHub's own revocation of a token: what it is asked with.
    if path == "/installation/token" {
        let asked = json!({
            "method": req.method().as_str(),
            "authorization": req
                .headers()
                .get("authorization")
                .and_then(|value| value.to_str().ok()),
        });
        mock.calls.lock().push((path, asked, 0));
        return (StatusCode::NO_CONTENT, Json(Value::Null));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let elapsed = mock
        .started
        .lock()
        .get_or_insert_with(Instant::now)
        .elapsed()
        .as_millis();
    mock.calls
        .lock()
        .push((path.clone(), body.clone(), elapsed));
    if let Some((at, how_long, began)) = mock.restart.lock().as_mut() {
        if path == *at
            && body["status"] != "InProgress"
            && began.get_or_insert_with(Instant::now).elapsed() < *how_long
        {
            // What a proxy answers for the server behind it.
            return (StatusCode::BAD_GATEWAY, Json(Value::Null));
        }
    }
    let ok = |value: Value| (StatusCode::OK, Json(value));
    if let Some((status, answer)) = mock.answers.lock().get(&path).cloned() {
        return (
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(answer),
        );
    }
    match path.as_str() {
        "/api/ai-agent-data/llm-completion" => ok(mock
            .llm
            .lock()
            .pop_front()
            .unwrap_or_else(|| json!({ "content": "Done.", "toolCalls": [] }))),
        "/api/ai-agent-data/get-repository-token" => {
            let repo = body["codeRepositoryId"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let url = mock
                .repo_urls
                .lock()
                .get(&repo)
                .cloned()
                .unwrap_or_default();
            ok(json!({
                "token": "ghs_test_token",
                "repositoryUrl": url,
                "organizationName": "acme",
                "repositoryName": repo,
                "serverOpensPullRequest": true
            }))
        }
        "/api/ai-agent-data/open-pull-request" => ok(json!({
            "success": true,
            "isNew": true,
            "pullRequestUrl": format!(
                "https://github.com/acme/{}/pull/7",
                body["codeRepositoryId"].as_str().unwrap_or_default()
            )
        })),
        "/api/ai-agent-data/post-github-review" => {
            ok(json!({ "reviewUrl": "https://github.com/acme/app/pull/5#review-1" }))
        }
        _ => ok(json!({})),
    }
}

async fn serve(mock: &Mock) -> Result<String, Box<dyn std::error::Error>> {
    let app = Router::new()
        .fallback(mock_handler)
        .with_state(mock.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base_url)
}

pub(super) async fn run_once(
    mock: &Mock,
    temp: &Path,
) -> Result<CodeFixPollOutcome, Box<dyn std::error::Error>> {
    let base_url = serve(mock).await?;
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", &base_url);
    let runner_id = Uuid::new_v4().to_string();
    env.set("ONEUPTIME_RUNNER_ID", runner_id.clone());
    env.set("ONEUPTIME_RUNNER_KEY", "test-runner-key");
    env.set("TMPDIR", temp.display().to_string());
    let mut config = RunnerConfig::from_env(&env)?;
    config.github_api_url = base_url.clone();
    config.allows_local_repositories = mock.serves_local_repositories;
    let standing = RunnerStanding::new(&config);
    standing.note_heartbeat(&RunnerHeartbeatReply {
        capabilities: Some(RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: true,
            can_run_ai_commands: false,
        }),
        is_global_runner: Some(false),
        raised_log_level: None,
    });
    let client = CodeFixBackendClient::new(&base_url, runner_id, "test-runner-key")?;
    Ok(poll_code_fix_work_once(&client, &config, &standing)
        .await?
        .ok_or("no task was claimed")?)
}

pub(super) fn pending(mock: &Mock, task_type: &str) {
    mock.answer(
        "/api/ai-agent-task/get-pending-task",
        200,
        json!({ "task": { "id": TASK_ID, "projectId": "p1", "taskType": task_type } }),
    );
}

pub(super) fn repository(id: &str, test_command: Option<&str>) -> Value {
    json!({
        "id": id,
        "organizationName": "acme",
        "repositoryName": id,
        "mainBranchName": "main",
        "testCommand": test_command,
    })
}

pub(super) fn edit_divide() -> Value {
    json!({
        "content": "Guarding the divisor.",
        "toolCalls": [{
            "id": "c1",
            "name": "edit_file",
            "arguments": {
                "path": "src/lib.rs",
                "old_text": "    a / b",
                "new_text": "    if b == 0 { 0 } else { a / b }"
            }
        }]
    })
}

pub(super) fn final_status(mock: &Mock) -> Value {
    mock.calls_to("/api/ai-agent-task/update-task-status")
        .last()
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn a_repository_look_up_that_fails_ends_the_task_in_error_and_asks_for_no_pull_request(
) -> TestResult {
    let temp = TempDir::new()?;
    let mock = Mock::default();
    pending(&mock, "FixException");
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({ "exception": { "message": "division by zero", "stackTrace": "at src/lib.rs:2" } }),
    )
    .answer(
        "/api/ai-agent-data/get-code-repositories",
        500,
        json!({ "message": "database is down" }),
    );
    let outcome = run_once(&mock, temp.path()).await?;

    assert_eq!(outcome.reported_status, "Error", "{}", mock.timeline());
    let status = final_status(&mock);
    assert_eq!(status["status"], json!("Error"));
    let message = status["statusMessage"].as_str().unwrap_or_default();
    assert!(
        message.contains("Could not read the task's code repositories"),
        "{message}"
    );
    assert!(message.contains("database is down"), "{message}");
    assert!(mock
        .calls_to("/api/ai-agent-data/open-pull-request")
        .is_empty());
    assert!(mock
        .calls_to("/api/ai-agent-data/llm-completion")
        .is_empty());
    // The task's page says what happened, before the status that ends it.
    let lines = mock.log_lines();
    assert!(
        lines
            .iter()
            .any(|line| line.contains("Task failed: Could not read the task's code repositories")),
        "{lines:?}"
    );
    let calls = mock.calls.lock().clone();
    let last_log = calls
        .iter()
        .rposition(|(p, _, _)| p == "/api/ai-agent-task-log/create-log");
    let last_status = calls
        .iter()
        .rposition(|(p, _, _)| p == "/api/ai-agent-task/update-task-status");
    assert!(last_log < last_status, "{}", mock.timeline());
    Ok(())
}

/// On a machine that others use too, a link in place of the Runner's folder could lead the clone
/// anywhere.
#[tokio::test]
async fn a_fix_is_not_cloned_where_the_runners_folder_is_a_link() -> TestResult {
    let temp = TempDir::new()?;
    let elsewhere = TempDir::new()?;
    std::os::unix::fs::symlink(elsewhere.path(), temp.path().join("oneuptime-ai-agent"))?;
    let mock = Mock::default();
    pending(&mock, "FixException");
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Error", "{}", mock.timeline());
    let status = final_status(&mock);
    let reason = status["statusMessage"].as_str().unwrap_or_default();
    assert!(
        reason.starts_with("Could not make a workspace for this code fix: ")
            && reason.contains("exists but is not a directory"),
        "{reason}"
    );
    assert_eq!(fs::read_dir(elsewhere.path())?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_task_with_no_repository_ends_in_error_never_completed() -> TestResult {
    let temp = TempDir::new()?;
    let mock = Mock::default();
    pending(&mock, "ImproveLogging");
    mock.answer(
        "/api/ai-agent-data/get-instrumentation-task-details",
        200,
        json!({ "title": "Checkout logs are thin", "taskContext": {}, "repositories": [] }),
    );
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Error");
    assert_eq!(
        final_status(&mock)["statusMessage"],
        json!(NO_REPOSITORY_MESSAGE)
    );
    assert!(mock
        .calls_to("/api/ai-agent-data/get-repository-token")
        .is_empty());
    assert!(mock
        .calls_to("/api/ai-agent-data/open-pull-request")
        .is_empty());

    // A details look-up that fails ends the same way, with the server's reason.
    let temp = TempDir::new()?;
    let mock = Mock::default();
    pending(&mock, "ImproveLogging");
    mock.answer(
        "/api/ai-agent-data/get-instrumentation-task-details",
        404,
        json!({ "message": "Run not found" }),
    );
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Error");
    let message = final_status(&mock)["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        message.contains("Could not read the task's details") && message.contains("Run not found"),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn an_unknown_task_type_is_an_error_not_an_exception_fix() -> TestResult {
    let temp = TempDir::new()?;
    let mock = Mock::default();
    pending(&mock, "PaintTheShed");
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Error");
    assert_eq!(
        final_status(&mock)["statusMessage"],
        json!("No handler registered for task type: PaintTheShed")
    );
    assert!(mock
        .calls_to("/api/ai-agent-data/get-exception-details")
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn every_repository_gets_a_tested_pull_request_from_nodes_branch_and_the_log_follows_each_step(
) -> TestResult {
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare_a = bare_repo(root.path(), "a", None)?;
    let bare_b = bare_repo(root.path(), "b", None)?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare_a.display()));
    mock.repo_urls
        .lock()
        .insert(REPO_B.to_string(), format!("file://{}", bare_b.display()));
    pending(&mock, "FixException");
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({ "exception": { "message": "division by zero", "stackTrace": "at src/lib.rs:2", "exceptionType": "ArithmeticError" } }),
    )
    .answer(
        "/api/ai-agent-data/get-code-repositories",
        200,
        json!({ "repositories": [
            repository(REPO_A, Some("grep -q 'b == 0' src/lib.rs")),
            repository(REPO_B, Some("grep -q 'b == 0' src/lib.rs")),
        ] }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "Fixed divide-by-zero in a.", "toolCalls": [] }));
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "Fixed divide-by-zero in b.", "toolCalls": [] }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());

    let branch = "oneuptime-fix-exception-0f8fad5b";
    let prs = mock.calls_to("/api/ai-agent-data/open-pull-request");
    assert_eq!(prs.len(), 2, "one pull request per repository");
    for (pr, repo) in prs.iter().zip([REPO_A, REPO_B]) {
        assert_eq!(pr["codeRepositoryId"], json!(repo));
        assert_eq!(pr["headBranch"], json!(branch));
        assert_eq!(pr["baseBranch"], json!("main"));
        assert_eq!(pr["runnerVerificationStatus"], json!("Passed"));
        assert_eq!(pr["changedFiles"], json!(["src/lib.rs"]));
        let body = pr["body"].as_str().unwrap_or_default();
        assert!(body.contains("## ✅ Verification"), "{body}");
        assert!(body.contains("test all passed"), "{body}");
    }
    for bare in [&bare_a, &bare_b] {
        let pushed = git(bare, &["show", &format!("{branch}:src/lib.rs")])?;
        assert!(pushed.contains("if b == 0"), "{pushed}");
    }
    assert_eq!(
        final_status(&mock)["pullRequestUrls"],
        json!([
            format!("https://github.com/acme/{REPO_A}/pull/7"),
            format!("https://github.com/acme/{REPO_B}/pull/7")
        ])
    );

    // The agent read everything the server sent about the exception.
    let first_prompt =
        mock.calls_to("/api/ai-agent-data/llm-completion")[0]["messages"].to_string();
    assert!(first_prompt.contains("ArithmeticError"), "{first_prompt}");
    assert!(first_prompt.contains("at src/lib.rs:2"));

    // Each step reached the task's log while the task ran: the first lines before the
    // first model call, the verification before the pull request, the end before the status.
    let calls = mock.calls.lock().clone();
    let position = |path: &str, needle: &str| {
        calls.iter().position(|(p, body, _)| {
            p == path
                && (needle.is_empty()
                    || body["message"].as_str().is_some_and(|m| m.contains(needle)))
        })
    };
    let log = "/api/ai-agent-task-log/create-log";
    let starting = position(log, "Starting Fix Exception for task type: FixException");
    let first_llm = position("/api/ai-agent-data/llm-completion", "");
    let verifying = position(log, "Verifying the fix (test)");
    let first_pr = position("/api/ai-agent-data/open-pull-request", "");
    assert!(
        starting.is_some() && starting < first_llm,
        "{}",
        mock.timeline()
    );
    assert!(
        verifying.is_some() && verifying < first_pr,
        "{}",
        mock.timeline()
    );
    let lines = mock.log_lines();
    assert!(
        lines
            .iter()
            .any(|l| l.contains("[INFORMATION] [Fix Exception] Cloning repository acme/")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.ends_with("edited src/lib.rs (1 replacement)")),
        "{lines:?}"
    );
    let tool_line = mock
        .calls_to(log)
        .into_iter()
        .find(|body| body["toolName"] == json!("edit_file"))
        .ok_or("no tool line")?;
    assert_eq!(tool_line["toolArguments"]["path"], json!("src/lib.rs"));
    assert!(
        lines.iter().all(|l| !l.contains("ghs_test_token")),
        "the token never reaches the log"
    );
    Ok(())
}

/// The agent starts in the folder the service is in, and the pull request says under its heading
/// why it was opened and where the exception is in OneUptime.
#[tokio::test]
async fn an_exceptions_fix_starts_in_its_folder_and_links_the_exception_it_is_about() -> TestResult
{
    let root = TempDir::new()?;
    let dashboard = "https://oneuptime.example.com/dashboard/p1";
    let link = format!("[Open the exception in OneUptime]({dashboard}/exceptions/e1)");
    let found = format!(
        "### Why this pull request\n\nOneUptime found this in your production telemetry and started this task on its own: **New exception in \\*billing\\*** ([see what it found]({dashboard}/exceptions/ai/insights/i1)).\n\n"
    );
    let finding = json!({
        "finding": "New exception in *billing*",
        "findingUrl": format!("{dashboard}/exceptions/ai/insights/i1"),
        "isStartedByOneUptime": true,
    });
    for (name, started_by, why) in [
        ("a", Value::Null, link.clone()),
        ("b", finding, format!("{found}{link}")),
    ] {
        let bare = bare_repo(root.path(), name, None)?;
        let temp = TempDir::new()?;
        let mock = Mock::default();
        mock.repo_urls
            .lock()
            .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
        pending(&mock, "FixException");
        let mut in_folder = repository(REPO_A, None);
        in_folder["servicePathInRepository"] = json!("services/billing");
        mock.answer(
            "/api/ai-agent-data/get-exception-details",
            200,
            json!({
                "exception": {
                    "message": "division by zero",
                    "stackTrace": "at src/lib.rs:2",
                    "url": format!("{dashboard}/exceptions/e1"),
                },
                "startedBy": started_by,
            }),
        )
        .answer(
            "/api/ai-agent-data/get-code-repositories",
            200,
            json!({ "repositories": [in_folder] }),
        );
        {
            let mut llm = mock.llm.lock();
            llm.push_back(edit_divide());
            llm.push_back(json!({ "content": "Fixed divide-by-zero.", "toolCalls": [] }));
        }
        let outcome = run_once(&mock, temp.path()).await?;
        assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
        let prompt = mock.calls_to("/api/ai-agent-data/llm-completion")[0]["messages"].to_string();
        assert!(
            prompt.contains("The service code is located in the `services/billing` directory."),
            "{prompt}"
        );
        let asked = mock.calls_to("/api/ai-agent-data/open-pull-request");
        let body = asked[0]["body"].as_str().unwrap_or_default();
        assert!(
            body.starts_with(&format!(
                "## Exception Fix\n\n{why}\n\nThis pull request was"
            )),
            "{body}"
        );
    }
    Ok(())
}

/// No repository is guessed at: the task ends with why none was found, as the server says it.
#[tokio::test]
async fn an_exception_no_repository_resolves_for_ends_with_the_servers_reason() -> TestResult {
    let temp = TempDir::new()?;
    let mock = Mock::default();
    pending(&mock, "FixException");
    let reason =
        "Could not resolve a repository for this exception: connect the right one in Code.";
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({ "exception": { "message": "division by zero" } }),
    )
    .answer(
        "/api/ai-agent-data/get-code-repositories",
        200,
        json!({ "repositories": [], "resolutionError": reason }),
    );
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Error");
    assert_eq!(final_status(&mock)["statusMessage"], json!(reason));
    Ok(())
}

/// The details of an exception task in `REPO_A` whose fix the agent makes, with the token
/// OneUptime hands for a repository that is not on GitHub.
fn exception_task_on_a_code_host(mock: &Mock, bare: &Path, code_host: Value) {
    pending(mock, "FixException");
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({ "exception": { "message": "division by zero", "stackTrace": "at src/lib.rs:2" } }),
    )
    .answer(
        "/api/ai-agent-data/get-code-repositories",
        200,
        json!({ "repositories": [repository(REPO_A, None)] }),
    )
    .answer(
        "/api/ai-agent-data/get-repository-token",
        200,
        json!({
            "token": "glpat-made-for-this-run",
            "repositoryUrl": format!("file://{}", bare.display()),
            "organizationName": "acme",
            "repositoryName": "app",
            "serverOpensPullRequest": false,
            "codeHost": code_host,
        }),
    );
    let mut llm = mock.llm.lock();
    llm.push_back(edit_divide());
    llm.push_back(json!({ "content": "Fixed divide-by-zero.", "toolCalls": [] }));
}

#[tokio::test]
async fn a_git_repository_gets_its_branch_pushed_and_the_task_says_where_to_open_its_pull_request(
) -> TestResult {
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare = bare_repo(root.path(), "a", None)?;
    let mock = Mock {
        serves_local_repositories: true,
        ..Mock::default()
    };
    exception_task_on_a_code_host(
        &mock,
        &bare,
        json!({
            "type": "Git",
            "hostUrl": "https://gitlab.com",
            "webUrl": "https://gitlab.com/acme/app",
            "hasPullRequests": false,
            "isPrivateNetworkAllowed": true,
        }),
    );
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());

    let branch = "oneuptime-fix-exception-0f8fad5b";
    let pushed = git(&bare, &["show", &format!("{branch}:src/lib.rs")])?;
    assert!(pushed.contains("if b == 0"), "{pushed}");
    // No pull request is claimed: none was asked of OneUptime, none recorded, none named.
    assert!(mock
        .calls_to("/api/ai-agent-data/open-pull-request")
        .is_empty());
    assert!(mock
        .calls_to("/api/ai-agent-data/record-pull-request")
        .is_empty());
    let status = final_status(&mock);
    assert_eq!(status["pullRequestUrls"], Value::Null, "{status}");
    assert_eq!(
        status["statusMessage"],
        json!("Pushed 1 branch(es) for a pull request to be opened on the Git server")
    );
    // What the run came to says where the change is, and shows it.
    let outcome = &status["outcome"];
    assert_eq!(
        outcome["summary"],
        json!(format!("Fixed divide-by-zero.\n\nPushed the branch `{branch}` to acme/app. [Open a pull request](https://gitlab.com/acme/app/-/merge_requests/new?merge_request%5Bsource_branch%5D={branch}&merge_request%5Btarget_branch%5D=main) from it into `main`.")),
        "{status}"
    );
    assert_eq!(outcome["branchName"], json!(branch));
    assert_eq!(
        outcome["filesChanged"],
        json!([{ "path": "src/lib.rs", "status": "Modified", "additions": 1, "deletions": 1 }])
    );
    let patch = outcome["changes"]["files"][0]["patch"]
        .as_str()
        .unwrap_or_default();
    assert!(
        patch.starts_with("@@ ") && patch.contains("+    if b == 0 { 0 } else { a / b }"),
        "{patch}"
    );
    // The token is the connection's own, so nothing asks GitHub to revoke it.
    assert!(mock.calls_to("/installation/token").is_empty());
    Ok(())
}

#[tokio::test]
async fn a_merge_request_the_runner_could_not_open_ends_the_task_in_error_never_completed(
) -> TestResult {
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare = bare_repo(root.path(), "a", None)?;
    let mock = Mock {
        serves_local_repositories: true,
        ..Mock::default()
    };
    // A GitLab server only this Runner reaches, at an address the egress guard refuses on
    // every installation: the Runner opens the merge request itself, and fails to.
    exception_task_on_a_code_host(
        &mock,
        &bare,
        json!({
            "type": "GitLab",
            "hostUrl": "http://127.0.0.1:9",
            "apiUrl": "http://127.0.0.1:9/api/v4",
            "webUrl": "http://127.0.0.1:9/acme/app",
            "username": "oauth2",
            "projectId": "42",
            "hasPullRequests": true,
            "isPrivateNetworkAllowed": true,
        }),
    );
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Error", "{}", mock.timeline());
    // The change is pushed, but OneUptime was never asked to open what it cannot reach, and
    // nothing claims a merge request.
    let branch = "oneuptime-fix-exception-0f8fad5b";
    let pushed = git(&bare, &["show", &format!("{branch}:src/lib.rs")])?;
    assert!(pushed.contains("if b == 0"), "{pushed}");
    assert!(mock
        .calls_to("/api/ai-agent-data/open-pull-request")
        .is_empty());
    assert!(mock
        .calls_to("/api/ai-agent-data/record-pull-request")
        .is_empty());
    let status = final_status(&mock);
    let message = status["statusMessage"].as_str().unwrap_or_default();
    assert!(
        message.contains(&format!(
            "The change is on branch {branch}, but no merge request was opened"
        )),
        "{message}"
    );
    assert!(
        mock.log_lines()
            .iter()
            .any(|line| line.contains("Opening the merge request...")),
        "{:?}",
        mock.log_lines()
    );
    assert!(
        mock.log_lines()
            .iter()
            .all(|line| !line.contains("glpat-made-for-this-run")),
        "the token never reaches the log"
    );
    Ok(())
}

#[tokio::test]
async fn failing_tests_are_repaired_first_and_a_pull_request_that_still_fails_says_so() -> TestResult
{
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare = bare_repo(root.path(), "a", None)?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "FixException");
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({ "exception": { "message": "division by zero" } }),
    )
    .answer(
        "/api/ai-agent-data/get-code-repositories",
        200,
        json!({ "repositories": [repository(REPO_A, Some("echo 'assertion failed: total' && exit 3"))] }),
    );
    mock.llm.lock().push_back(edit_divide());
    let outcome = run_once(&mock, temp.path()).await?;

    // Two repair passes were asked for, each with the failure, before the pull request.
    let completions = mock.calls_to("/api/ai-agent-data/llm-completion");
    let repairs: Vec<&Value> = completions
        .iter()
        .filter(|call| call["messages"].to_string().contains("FAILED verification"))
        .collect();
    assert_eq!(repairs.len(), 2, "{}", mock.timeline());
    assert!(repairs[0]["messages"]
        .to_string()
        .contains("assertion failed: total"));

    // As Node: the pull request opens so the work is not lost, labeled as failed, and the
    // server is told (it keeps such a fix from merging on its own).
    let prs = mock.calls_to("/api/ai-agent-data/open-pull-request");
    assert_eq!(prs.len(), 1);
    assert_eq!(prs[0]["runnerVerificationStatus"], json!("Failed"));
    let summary = prs[0]["runnerVerificationSummary"]
        .as_str()
        .unwrap_or_default();
    assert!(
        summary.starts_with("Verification FAILED: the test command"),
        "{summary}"
    );
    let body = prs[0]["body"].as_str().unwrap_or_default();
    assert!(body.contains("## ⚠️ Verification failed"), "{body}");
    assert!(body.contains("exited with code 3"), "{body}");
    assert_eq!(outcome.reported_status, "Completed");
    Ok(())
}

/// A request someone made in Code, for `REPO_A`, whose agent answers `replies` in turn.
fn code_request(mock: &Mock, bare: &Path, details: Value, replies: &[Value]) {
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(mock, "CodeRequest");
    let mut answer = json!({
        "taskId": TASK_ID,
        "taskNumber": 12,
        "taskTitle": "Guard divide() against zero",
        "taskUrl": "https://oneuptime.example.com/dashboard/p1/code/tasks/t1",
        "requestedBy": "Ada Lovelace",
        "repository": repository(REPO_A, None),
        "newBranchName": "oneuptime/guard-divide-0f8fad5b",
        "request": { "message": "Guard divide() against zero.\nKeep its signature.", "context": [] },
        "conversation": [],
        "omittedTurns": 0,
    });
    if let (Some(answer), Some(details)) = (answer.as_object_mut(), details.as_object()) {
        answer.extend(details.clone());
    }
    mock.answer("/api/ai-agent-data/get-code-task-details", 200, answer);
    mock.llm.lock().extend(replies.iter().cloned());
}

#[tokio::test]
async fn a_code_request_reports_its_reply_and_changes_and_commits_nothing_a_command_left(
) -> TestResult {
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare = bare_repo(root.path(), "a", None)?;
    let mock = Mock::default();
    // The model runs a command that leaves build output behind, makes its change, and the
    // repository's own tests leave more.
    let command = json!({
        "content": "Building first.",
        "toolCalls": [{ "id": "c0", "name": "run_command", "arguments": { "command": "mkdir -p out && echo built > out/built.txt" } }]
    });
    let mut repository = repository(REPO_A, Some("echo tested > tested.log"));
    repository["mainBranchName"] = json!("main");
    code_request(
        &mock,
        &bare,
        json!({ "repository": repository }),
        &[
            command,
            edit_divide(),
            json!({ "content": "divide() answers 0 for a zero divisor, in src/lib.rs.", "toolCalls": [] }),
        ],
    );
    mock.answer(
        "/api/ai-agent-data/open-pull-request",
        200,
        json!({ "success": true, "isNew": true, "pullRequestNumber": 7, "pullRequestUrl": "https://github.com/acme/app/pull/7" }),
    );
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());

    let branch = "oneuptime/guard-divide-0f8fad5b";
    let files = git(&bare, &["show", "--name-only", "--format=", branch])?;
    assert_eq!(files.trim(), "src/lib.rs");
    let message = git(&bare, &["log", "-1", "--format=%an <%ae>%n%B", branch])?;
    assert_eq!(
        message.trim(),
        "OneUptime AI Agent <ai-agent@oneuptime.com>\nGuard divide() against zero.\n\nRequested in OneUptime (task #12) by Ada Lovelace.\n\nAutomatically generated by OneUptime AI Agent."
    );
    let asked = mock.calls_to("/api/ai-agent-data/open-pull-request");
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["title"], json!("Guard divide() against zero"));
    assert_eq!(asked[0]["changedFiles"], json!(["src/lib.rs"]));
    let body = asked[0]["body"].as_str().unwrap_or_default();
    for said in [
        "Requested by Ada Lovelace in OneUptime (task #12): [open the task](https://oneuptime.example.com/dashboard/p1/code/tasks/t1). Reply there to ask for changes",
        "> Guard divide() against zero.\n> Keep its signature.",
        "divide() answers 0 for a zero divisor, in src/lib.rs.",
        "Verified on the Runner before this pull request opened: test all passed",
    ] {
        assert!(body.contains(said), "missing {said:?} in {body}");
    }

    let status = final_status(&mock);
    assert_eq!(
        status["statusMessage"],
        json!("Opened pull request #7 (1 file(s) changed).")
    );
    let report = &status["outcome"];
    assert_eq!(
        report["summary"],
        json!("divide() answers 0 for a zero divisor, in src/lib.rs."),
        "{status}"
    );
    assert_eq!(report["needsInput"], json!(false));
    assert_eq!(report["branchName"], json!(branch));
    assert_eq!(report["pullRequestNumber"], json!(7));
    assert_eq!(
        report["pullRequestUrl"],
        json!("https://github.com/acme/app/pull/7")
    );
    assert_eq!(report["openedPullRequest"], json!(true));
    assert_eq!(
        report["filesChanged"],
        json!([{ "path": "src/lib.rs", "status": "Modified", "additions": 1, "deletions": 1 }])
    );
    assert_eq!(report["changes"]["isTruncated"], json!(false));
    assert!(
        mock.log_lines()
            .iter()
            .any(|line| line.contains("Excluded 1 path(s) produced by run_command")),
        "{:?}",
        mock.log_lines()
    );
    // GitHub's token for the run ends with it.
    assert_eq!(
        mock.calls_to("/installation/token"),
        vec![json!({ "method": "DELETE", "authorization": "Bearer ghs_test_token" })]
    );
    Ok(())
}

#[tokio::test]
async fn a_code_request_that_changes_nothing_is_answered_or_asks_and_is_completed() -> TestResult {
    let root = TempDir::new()?;
    let bare = bare_repo(
        root.path(),
        "a",
        Some(("feature/cart", "src/cart.rs", "x\n")),
    )?;
    // An answer.
    let temp = TempDir::new()?;
    let mock = Mock::default();
    code_request(
        &mock,
        &bare,
        json!({
            "workingBranch": "feature/cart",
            "pullRequest": { "number": 5, "url": "https://github.com/acme/app/pull/5" },
        }),
        &[json!({ "content": "divide() lives in src/lib.rs.", "toolCalls": [] })],
    );
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    let status = final_status(&mock);
    assert_eq!(
        status["statusMessage"],
        json!("Replied without changing any files.")
    );
    assert_eq!(
        status["outcome"],
        json!({
            "summary": "divide() lives in src/lib.rs.",
            "needsInput": false,
            "filesChanged": [],
            "branchName": "feature/cart",
            "pullRequestNumber": 5,
            "pullRequestUrl": "https://github.com/acme/app/pull/5",
        })
    );

    // A question: the turn ends there, and nothing asked for alongside it is run.
    let temp = TempDir::new()?;
    let mock = Mock::default();
    let mut question = edit_divide();
    question["content"] = json!("Two readings are possible.");
    question["toolCalls"]
        .as_array_mut()
        .ok_or("the calls are a list")?
        .insert(
            0,
            json!({ "id": "q", "name": "ask_question", "arguments": { "question": " Should it answer 0, or fail? " } }),
        );
    code_request(&mock, &bare, json!({}), &[question]);
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    let status = final_status(&mock);
    assert_eq!(status["statusMessage"], json!("Asked a question."));
    assert_eq!(status["outcome"]["needsInput"], json!(true), "{status}");
    assert_eq!(
        status["outcome"]["summary"],
        json!("Two readings are possible.\n\nShould it answer 0, or fail?")
    );
    assert_eq!(mock.calls_to("/api/ai-agent-data/llm-completion").len(), 1);
    let branches = git(&bare, &["branch", "--list"])?;
    assert!(
        !branches.contains("oneuptime"),
        "nothing pushed: {branches}"
    );
    Ok(())
}

#[tokio::test]
async fn a_git_server_the_runner_may_not_reach_is_never_cloned_from() -> TestResult {
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare = bare_repo(root.path(), "a", None)?;
    let git_server = json!({
        "type": "Git",
        "hostUrl": "https://git.example.com",
        "hasPullRequests": false,
        "isPrivateNetworkAllowed": true,
    });
    // A directory of the Runner's own machine is no Git server.
    let mock = Mock::default();
    exception_task_on_a_code_host(&mock, &bare, git_server.clone());
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Error", "{}", mock.timeline());
    let message = final_status(&mock)["statusMessage"].to_string();
    assert!(
        message.contains("OneUptime works in Git repositories over https"),
        "{message}"
    );
    assert!(mock
        .calls_to("/api/ai-agent-data/llm-completion")
        .is_empty());

    // Neither is the Runner's own host, whatever the server says it may reach.
    let temp = TempDir::new()?;
    let mock = Mock::default();
    exception_task_on_a_code_host(&mock, &bare, git_server);
    let token = mock
        .answers
        .lock()
        .get("/api/ai-agent-data/get-repository-token")
        .cloned();
    let (_, mut token) = token.ok_or("the token's answer is scripted")?;
    token["repositoryUrl"] = json!(format!("{}/acme/app.git", serve(&mock).await?));
    mock.answer("/api/ai-agent-data/get-repository-token", 200, token);
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Error", "{}", mock.timeline());
    let message = final_status(&mock)["statusMessage"].to_string();
    assert!(
        message.contains("Git server host 127.0.0.1 is not allowed"),
        "{message}"
    );
    assert!(mock
        .calls
        .lock()
        .iter()
        .all(|(path, _, _)| !path.contains("app.git")));
    Ok(())
}

#[tokio::test]
async fn a_github_issue_reaches_the_agent_with_the_request_and_the_discussion() -> TestResult {
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare = bare_repo(root.path(), "a", None)?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "GitHubIssueFix");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({
            "taskType": "GitHubIssueFix",
            "commandType": "fix",
            "instruction": "please guard the divisor in divide()",
            "triggeredByLogin": "octocat",
            "repository": repository(REPO_A, None),
            "issue": { "number": 41, "title": "divide panics on zero", "body": "Calling divide(1, 0) crashes the API.", "labels": ["bug"] },
            "pullRequest": null,
            "comments": [
                { "authorLogin": "hubot", "isBot": true, "body": "I am a bot", "createdAt": "" },
                { "authorLogin": "maria", "isBot": false, "body": "It happens on every empty cart.", "createdAt": "" }
            ]
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "Guarded the divisor.", "toolCalls": [] }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());

    let prompt = mock.calls_to("/api/ai-agent-data/llm-completion")[0]["messages"].to_string();
    for expected in [
        "please guard the divisor in divide()",
        "@octocat",
        "Calling divide(1, 0) crashes the API.",
        "divide panics on zero",
        "Labels: bug",
        "It happens on every empty cart.",
    ] {
        assert!(
            prompt.contains(expected),
            "missing {expected:?} in {prompt}"
        );
    }
    assert!(
        !prompt.contains("I am a bot"),
        "a bot's comment is left out"
    );

    let prs = mock.calls_to("/api/ai-agent-data/open-pull-request");
    assert_eq!(prs.len(), 1);
    assert_eq!(prs[0]["headBranch"], json!("oneuptime-issue-41-0f8fad5b"));
    assert_eq!(prs[0]["title"], json!("fix: divide panics on zero (#41)"));
    assert!(prs[0]["body"]
        .as_str()
        .unwrap_or_default()
        .contains("Closes #41"));
    Ok(())
}

#[tokio::test]
async fn a_revision_lands_on_the_pull_requests_own_branch_and_opens_no_new_pull_request(
) -> TestResult {
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare = bare_repo(
        root.path(),
        "a",
        Some((
            "feature/cart",
            "src/cart.rs",
            "pub fn total() -> i32 { 1 }\n",
        )),
    )?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "GitHubPullRequestRevision");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({
            "instruction": "return 2 from total()",
            "triggeredByLogin": "reviewer",
            "repository": repository(REPO_A, None),
            "pullRequest": { "number": 5, "title": "Cart totals", "body": "Adds totals.", "headRefName": "feature/cart", "baseRefName": "main", "isFromFork": false, "changedFilesCount": 1, "additions": 1, "deletions": 0 },
            "files": [{ "filename": "src/cart.rs", "status": "added", "additions": 1, "deletions": 0, "patch": "+pub fn total() -> i32 { 1 }" }]
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(json!({
            "content": "Changing the total.",
            "toolCalls": [{ "id": "c1", "name": "edit_file", "arguments": { "path": "src/cart.rs", "old_text": "{ 1 }", "new_text": "{ 2 }" } }]
        }));
        llm.push_back(json!({ "content": "total() now returns 2.", "toolCalls": [] }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());

    // The commit is on the pull request's branch, on top of its work.
    assert!(git(&bare, &["show", "feature/cart:src/cart.rs"])?.contains("{ 2 }"));
    assert_eq!(
        git(&bare, &["rev-list", "--count", "main..feature/cart"])?.trim(),
        "2"
    );
    let branches = git(&bare, &["branch", "--list"])?;
    assert!(!branches.contains("oneuptime"), "no new branch: {branches}");
    assert!(mock
        .calls_to("/api/ai-agent-data/open-pull-request")
        .is_empty());
    let prompt = mock.calls_to("/api/ai-agent-data/llm-completion")[0]["messages"].to_string();
    assert!(
        prompt.contains("return 2 from total()") && prompt.contains("+pub fn total() -> i32 { 1 }"),
        "{prompt}"
    );
    let message = final_status(&mock)["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        message.starts_with("Pushed a revision to pull request #5 (1 file(s) changed)."),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn a_review_reads_the_pull_requests_head_and_posts_its_line_comments() -> TestResult {
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare = bare_repo(
        root.path(),
        "a",
        Some((
            "feature/cart",
            "src/cart.rs",
            "pub fn total() -> i32 { 1 }\n",
        )),
    )?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "GitHubPullRequestReview");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "pullRequest": { "number": 5, "title": "Cart totals", "body": "", "headRefName": "feature/cart", "baseRefName": "main" }
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(json!({
            "content": "Reading the change.",
            "toolCalls": [{ "id": "c1", "name": "read_file", "arguments": { "path": "src/cart.rs" } }]
        }));
        llm.push_back(json!({
            "content": "total() is hard-coded.\n\n```json\n{\"comments\": [{\"path\": \"src/cart.rs\", \"line\": 1, \"body\": \"Hard-coded total.\"}, {\"path\": \"\", \"line\": 0, \"body\": \"dropped\"}]}\n```",
            "toolCalls": []
        }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());

    // The file exists only on the pull request's branch: the review read its head.
    let second = mock.calls_to("/api/ai-agent-data/llm-completion")[1]["messages"].to_string();
    assert!(second.contains("pub fn total() -> i32 { 1 }"), "{second}");
    let reviews = mock.calls_to("/api/ai-agent-data/post-github-review");
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0]["body"], json!("total() is hard-coded."));
    assert_eq!(
        reviews[0]["comments"],
        json!([{ "path": "src/cart.rs", "line": 1, "body": "Hard-coded total." }])
    );
    assert!(mock
        .calls_to("/api/ai-agent-data/open-pull-request")
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn a_review_that_cannot_be_posted_is_an_error() -> TestResult {
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare = bare_repo(
        root.path(),
        "a",
        Some(("feature/cart", "src/cart.rs", "x\n")),
    )?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "GitHubPullRequestReview");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "pullRequest": { "number": 5, "headRefName": "feature/cart", "baseRefName": "main" }
        }),
    )
    .answer(
        "/api/ai-agent-data/post-github-review",
        400,
        json!({ "message": "The GitHub App cannot write to this repository." }),
    );
    mock.llm
        .lock()
        .push_back(json!({ "content": "Looks fine.", "toolCalls": [] }));
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Error");
    let message = final_status(&mock)["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        message.contains("could not be posted") && message.contains("cannot write"),
        "{message}"
    );
    Ok(())
}

#[test]
fn a_review_without_a_json_block_is_all_text() {
    assert_eq!(parse_review("  Fine.  "), ("Fine.".to_string(), Vec::new()));
    let (body, comments) =
        parse_review("```json\n[{\"path\": \"a.rs\", \"line\": 3, \"body\": \"x\"}]\n```");
    assert_eq!(body, ou_runbook::code_fix_task::EMPTY_REVIEW_BODY);
    assert_eq!(
        comments,
        vec![json!({ "path": "a.rs", "line": 3, "body": "x" })]
    );
    let (body, comments) = parse_review("Text\n```json\nnot json\n```");
    assert_eq!(body, "Text\n```json\nnot json\n```");
    assert!(comments.is_empty());
}

#[tokio::test]
async fn github_issue_fix_covers_no_fix_long_comments_branch_only_and_missing_fields() -> TestResult
{
    let root = TempDir::new()?;
    let bare = bare_repo(root.path(), "a", None)?;

    // 1. Details HTTP 500 -> Error
    let temp = TempDir::new()?;
    let mock = Mock::default();
    pending(&mock, "GitHubIssueFix");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        500,
        json!({ "message": "github down" }),
    );
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Error");

    // 2. Missing repository -> Error; missing issue -> Error
    let temp = TempDir::new()?;
    let mock = Mock::default();
    pending(&mock, "GitHubIssueFix");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({ "issue": { "number": 1, "title": "t" } }),
    );
    assert_eq!(run_once(&mock, temp.path()).await?.reported_status, "Error");

    let temp = TempDir::new()?;
    let mock = Mock::default();
    pending(&mock, "GitHubIssueFix");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({ "repository": repository(REPO_A, None) }),
    );
    assert_eq!(run_once(&mock, temp.path()).await?.reported_status, "Error");

    // 3. Issue fix with empty summary & no changes -> Completed (no fix), plus >MAX_PROMPT_COMMENTS & long comment truncation
    let temp = TempDir::new()?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "GitHubIssueFix");
    let comments: Vec<Value> = (0..15)
        .map(|i| {
            json!({
                "authorLogin": format!("user{i}"),
                "isBot": false,
                "body": format!("comment {i} {}", "x".repeat(2_500))
            })
        })
        .collect();
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "issue": { "number": 77, "title": "Question?", "body": "", "labels": [{ "name": "question" }] },
            "comments": comments,
            "memoryBrief": "Always guard divisors."
        }),
    );
    mock.llm
        .lock()
        .push_back(json!({ "content": "   ", "toolCalls": [] }));
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "NoFixFound");
    let status = final_status(&mock);
    assert!(status["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("did not find a change"));
    let prompt = mock.calls_to("/api/ai-agent-data/llm-completion")[0]["messages"].to_string();
    assert!(prompt.contains("…(truncated)"));
    assert!(prompt.contains("Always guard divisors."));

    // 4. Issue fix on plain Git host (hasPullRequests: false) -> pushes branch without opening PR!
    let temp = TempDir::new()?;
    let mock = Mock {
        serves_local_repositories: true,
        ..Default::default()
    };
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "GitHubIssueFix");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "issue": { "number": 88, "title": "Plain git fix", "body": "Fix it." }
        }),
    );
    mock.answer(
        "/api/ai-agent-data/get-repository-token",
        200,
        json!({
            "token": "git_tok",
            "repositoryUrl": format!("file://{}", bare.display()),
            "organizationName": "acme",
            "repositoryName": REPO_A,
            "codeHost": {
                "type": "Git",
                "hostUrl": "https://git.example.com",
                "hasPullRequests": false,
                "isPrivateNetworkAllowed": true
            }
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "Fixed on branch.", "toolCalls": [] }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    assert!(mock
        .calls_to("/api/ai-agent-data/open-pull-request")
        .is_empty());

    Ok(())
}

#[tokio::test]
async fn github_pr_revision_and_review_cover_ci_repair_forks_deleted_branch_and_huge_diffs(
) -> TestResult {
    let root = TempDir::new()?;
    let bare = bare_repo(
        root.path(),
        "a",
        Some(("feature/ci", "src/cart.rs", "pub fn total() -> i32 { 1 }\n")),
    )?;

    // 1. Revision errors: missing PR, fork PR, CI repair head==base, deleted remote branch
    for details in [
        json!({ "repository": repository(REPO_A, None) }),
        json!({
            "repository": repository(REPO_A, None),
            "pullRequest": { "number": 9, "title": "Fork", "headRefName": "fork-branch", "baseRefName": "main", "isFromFork": true }
        }),
        json!({
            "repository": repository(REPO_A, None),
            "pullRequest": { "number": 9, "title": "Same", "headRefName": "main", "baseRefName": "main" },
            "ciRepair": { "attemptNumber": 1, "maxAttempts": 2, "failingCheckNames": ["lint"], "failureSummary": "err" }
        }),
        json!({
            "repository": repository(REPO_A, None),
            "pullRequest": { "number": 9, "title": "Deleted", "headRefName": "branch-gone", "baseRefName": "main" }
        }),
    ] {
        let temp = TempDir::new()?;
        let mock = Mock::default();
        mock.repo_urls
            .lock()
            .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
        pending(&mock, "GitHubPullRequestRevision");
        mock.answer("/api/ai-agent-data/get-github-task-details", 200, details);
        assert_eq!(run_once(&mock, temp.path()).await?.reported_status, "Error");
    }

    // 2. CI repair with no changes (empty summary) -> no_fix message for CI repair
    let temp = TempDir::new()?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "GitHubPullRequestRevision");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "pullRequest": { "number": 11, "title": "CI Fix", "body": "", "head": { "ref": "feature/ci" }, "base": { "ref": "main" }, "changed_files": 2 },
            "files": [
                { "filename": "bin.dat", "status": "added", "additions": 0, "deletions": 0, "patch": null },
                { "filename": "huge.rs", "status": "modified", "additions": 500, "deletions": 0, "patch": "+".repeat(35_000) }
            ],
            "filesTruncated": true,
            "ciRepair": { "attemptNumber": 1, "maxAttempts": 3, "failingCheckNames": [], "failureSummary": "" }
        }),
    );
    mock.llm
        .lock()
        .push_back(json!({ "content": "   ", "toolCalls": [] }));
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "NoFixFound");
    assert!(final_status(&mock)["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("failing CI checks"));

    // 3. CI repair making a real commit on feature/ci
    let temp = TempDir::new()?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "GitHubPullRequestRevision");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "pullRequest": { "number": 11, "title": "CI Fix", "headRefName": "feature/ci", "baseRefName": "main" },
            "ciRepair": { "attemptNumber": 2, "maxAttempts": 3, "failingCheckNames": ["clippy", "test"], "failureSummary": "expected 3" }
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(json!({
            "content": "Repairing CI.",
            "toolCalls": [{ "id": "c1", "name": "edit_file", "arguments": { "path": "src/cart.rs", "old_text": "{ 1 }", "new_text": "{ 3 }" } }]
        }));
        llm.push_back(json!({ "content": "Fixed failing test.", "toolCalls": [] }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    assert!(final_status(&mock)["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("Pushed a CI repair to pull request #11"));

    // 4. Fork PR review + agent accidentally modifying a file (discarded) + empty review -> no_fix
    let temp = TempDir::new()?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "GitHubPullRequestReview");
    mock.answer(
        "/api/ai-agent-data/get-github-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "pullRequest": { "number": 12, "title": "Fork PR", "headRefName": "fork-branch", "baseRefName": "main", "isFromFork": true }
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "   ", "toolCalls": [] }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "NoFixFound");
    assert!(final_status(&mock)["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("without producing a review"));
    assert!(mock
        .log_lines()
        .iter()
        .any(|l| l.contains("discarding them")));
    let prompt = mock.calls_to("/api/ai-agent-data/llm-completion")[0]["messages"].to_string();
    assert!(prompt.contains("comes from a fork"));

    Ok(())
}

#[tokio::test]
async fn code_request_covers_telemetry_origin_conversation_existing_pr_plain_git_and_missing_branches(
) -> TestResult {
    let root = TempDir::new()?;
    let bare = bare_repo(
        root.path(),
        "a",
        Some((
            "oneuptime/code-req-1",
            "src/cart.rs",
            "pub fn total() -> i32 { 1 }\n",
        )),
    )?;

    // 1. Missing repository / missing message / missing workingBranch / missing baseBranch -> Error
    for details in [
        json!({ "message": "hello" }),
        json!({ "repository": repository(REPO_A, None) }),
        json!({
            "repository": repository(REPO_A, None),
            "message": "continue",
            "workingBranch": "no-such-working-branch"
        }),
        json!({
            "repository": repository(REPO_A, None),
            "message": "start from gone",
            "baseBranch": "no-such-base-branch"
        }),
    ] {
        let temp = TempDir::new()?;
        let mock = Mock::default();
        mock.repo_urls
            .lock()
            .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
        pending(&mock, "CodeRequest");
        mock.answer("/api/ai-agent-data/get-code-task-details", 200, details);
        assert_eq!(run_once(&mock, temp.path()).await?.reported_status, "Error");
    }

    // 2. Telemetry-started CodeRequest with full conversation, all context kinds, and reply without edits
    let temp = TempDir::new()?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "CodeRequest");
    mock.answer(
        "/api/ai-agent-data/get-code-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "taskNumber": 42,
            "taskTitle": "Investigate divide by zero",
            "taskUrl": "https://oneuptime.test/tasks/42",
            "startedBy": {
                "finding": "ZeroDivisionError spike in checkout",
                "findingUrl": "https://oneuptime.test/exceptions/(42)"
            },
            "omittedTurns": 2,
            "conversation": [
                { "role": "user", "author": "Ada", "text": "Why did it crash?", "context": [{ "path": "src/lib.rs" }, { "url": "https://docs.test" }] },
                { "role": "ai", "text": "Checking divide()." }
            ],
            "request": {
                "message": "Explain whether divide() needs a guard.",
                "context": [
                    { "type": "File", "path": "src/lib.rs", "label": "lib" },
                    { "type": "Link", "url": "https://status.test", "label": "status" },
                    { "type": "Note", "content": "Happens only on empty baskets" },
                    { "type": "Trace", "label": "Span 1", "content": "status=ERROR" }
                ]
            }
        }),
    );
    mock.llm
        .lock()
        .push_back(json!({ "content": "   ", "toolCalls": [] }));
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed");
    assert_eq!(
        final_status(&mock)["statusMessage"],
        json!("Replied without changing any files.")
    );
    let prompt = mock.calls_to("/api/ai-agent-data/llm-completion")[0]["messages"].to_string();
    assert!(prompt.contains("ZeroDivisionError spike in checkout"));
    assert!(prompt.contains("2 earlier turn(s) are left out"));
    assert!(prompt.contains("Happens only on empty baskets"));

    // 3. Follow-up push onto existing workingBranch + open pullRequest (updates PR, no new PR opened)
    let temp = TempDir::new()?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "CodeRequest");
    mock.answer(
        "/api/ai-agent-data/get-code-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "requestedBy": "Ada",
            "taskNumber": 42,
            "workingBranch": "oneuptime/code-req-1",
            "pullRequest": { "number": 15, "url": "https://github.com/acme/a/pull/15" },
            "message": "Update total() to 9"
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(json!({
            "content": "Updating total().",
            "toolCalls": [{ "id": "c1", "name": "edit_file", "arguments": { "path": "src/cart.rs", "old_text": "{ 1 }", "new_text": "{ 9 }" } }]
        }));
        llm.push_back(json!({ "content": "Updated total() to 9.", "toolCalls": [] }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    assert!(final_status(&mock)["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("Updated pull request #15"));
    assert!(mock
        .calls_to("/api/ai-agent-data/open-pull-request")
        .is_empty());

    // 4. New CodeRequest on plain Git host (hasPullRequests: false) -> pushes branch & describes it
    let temp = TempDir::new()?;
    let mock = Mock {
        serves_local_repositories: true,
        ..Default::default()
    };
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "CodeRequest");
    mock.answer(
        "/api/ai-agent-data/get-code-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "startedBy": {
                "finding": "Panic in divide()",
                "findingUrl": "https://oneuptime.test/f/1"
            },
            "taskNumber": 99,
            "taskUrl": "https://oneuptime.test/tasks/99",
            "message": "Guard divide()"
        }),
    );
    mock.answer(
        "/api/ai-agent-data/get-repository-token",
        200,
        json!({
            "token": "git_tok",
            "repositoryUrl": format!("file://{}", bare.display()),
            "organizationName": "acme",
            "repositoryName": REPO_A,
            "codeHost": {
                "type": "Git",
                "hostUrl": "https://git.example.com",
                "hasPullRequests": false,
                "isPrivateNetworkAllowed": true
            }
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "Guarded divide().", "toolCalls": [] }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    assert!(final_status(&mock)["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("Its Git server takes no pull requests from OneUptime."));

    // 5. New CodeRequest opening a fresh PR with telemetry startedBy section + taskUrl
    let temp = TempDir::new()?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "CodeRequest");
    mock.answer(
        "/api/ai-agent-data/get-code-task-details",
        200,
        json!({
            "repository": repository(REPO_A, None),
            "requestedBy": "Grace",
            "startedBy": {
                "finding": "Division error",
                "findingUrl": "https://oneuptime.test/f/(2)"
            },
            "taskNumber": 100,
            "taskUrl": "https://oneuptime.test/tasks/100",
            "newBranchName": "fix/divide-guard-100",
            "message": "Guard divide() against zero"
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "Added zero guard.", "toolCalls": [] }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    let prs = mock.calls_to("/api/ai-agent-data/open-pull-request");
    assert_eq!(prs.len(), 1);
    let pr_body = prs[0]["body"].as_str().unwrap_or_default();
    assert!(pr_body.contains("Why this pull request"));
    assert!(pr_body.contains("open the task"));

    Ok(())
}

#[tokio::test]
async fn fix_exception_covers_plain_git_branches_existing_pr_open_errors_and_no_fix() -> TestResult
{
    // 1. Plain Git host (hasPullRequests: false) -> PushedChange::Branch, describe_changes, pushed_branches_outcome!
    let temp = TempDir::new()?;
    let bare = bare_repo(temp.path(), "origin", None)?;
    let mock = Mock {
        serves_local_repositories: true,
        ..Default::default()
    };
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "FixException");
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({
            "exception": { "message": "Division by zero in cart", "stackTrace": "at src/cart.rs:1" },
            "repositories": [repository(REPO_A, None)]
        }),
    );
    mock.answer(
        "/api/ai-agent-data/get-repository-token",
        200,
        json!({
            "token": "git_tok",
            "repositoryUrl": format!("file://{}", bare.display()),
            "organizationName": "acme",
            "repositoryName": REPO_A,
            "serverOpensPullRequest": false,
            "codeHost": {
                "type": "Git",
                "hostUrl": "https://git.example.com",
                "webUrl": "https://git.example.com/acme/a",
                "hasPullRequests": false,
                "isPrivateNetworkAllowed": true
            }
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "Guarded divide().", "toolCalls": [] }));
    }
    let outcome = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    let msg = final_status(&mock)["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(msg.contains("Pushed 1 branch(es)"));

    // 2. Existing PR (`isNew: false`) on FixException + fallback get-code-repositories + second repo failing -> partial error message!
    let temp = TempDir::new()?;
    let bare = bare_repo(temp.path(), "origin", None)?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "FixException");
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({ "exception": { "message": "Zero div" } }),
    );
    mock.answer(
        "/api/ai-agent-data/get-code-repositories",
        200,
        json!({
            "repositories": [
                repository(REPO_A, None),
                repository("missing-repo-id", None)
            ]
        }),
    );
    mock.answer(
        "/api/ai-agent-data/open-pull-request",
        200,
        json!({
            "pullRequestUrl": "https://github.com/acme/a/pull/9",
            "pullRequestNumber": 9,
            "isNew": false
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "Fixed divide().", "toolCalls": [] }));
    }
    let outcome2 = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome2.reported_status, "Completed", "{}", mock.timeline());
    assert!(final_status(&mock)["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("Not done:"));

    // 3. No fix proposed -> NoFixFound status with agent summary
    let temp = TempDir::new()?;
    let bare = bare_repo(temp.path(), "origin", None)?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "FixException");
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({
            "exception": { "message": "Transient error" },
            "repositories": [repository(REPO_A, None)]
        }),
    );
    mock.llm
        .lock()
        .push_back(json!({ "content": "No code change required.", "toolCalls": [] }));
    let outcome3 = run_once(&mock, temp.path()).await?;
    assert_eq!(
        outcome3.reported_status,
        "NoFixFound",
        "{}",
        mock.timeline()
    );

    // 4. `open-pull-request` returns empty URL -> Error status with clear failure message
    let temp = TempDir::new()?;
    let bare = bare_repo(temp.path(), "origin", None)?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "FixException");
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({
            "exception": { "message": "Missing PR URL" },
            "repositories": [repository(REPO_A, None)]
        }),
    );
    mock.answer("/api/ai-agent-data/open-pull-request", 200, json!({}));
    {
        let mut llm = mock.llm.lock();
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "Fixed.", "toolCalls": [] }));
    }
    let outcome4 = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome4.reported_status, "Error", "{}", mock.timeline());

    // 5. `serverOpensPullRequest: false` with `codeHost: null` -> runner refuses opening GitHub PR itself
    let temp = TempDir::new()?;
    let bare = bare_repo(temp.path(), "origin", None)?;
    let mock = Mock::default();
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "FixException");
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({
            "exception": { "message": "No server open" },
            "repositories": [repository(REPO_A, None)]
        }),
    );
    mock.answer(
        "/api/ai-agent-data/get-repository-token",
        200,
        json!({
            "token": "ghs_tok",
            "repositoryUrl": format!("file://{}", bare.display()),
            "organizationName": "acme",
            "repositoryName": REPO_A,
            "serverOpensPullRequest": false
        }),
    );
    {
        let mut llm = mock.llm.lock();
        llm.push_back(edit_divide());
        llm.push_back(json!({ "content": "Fixed.", "toolCalls": [] }));
    }
    let outcome5 = run_once(&mock, temp.path()).await?;
    assert_eq!(outcome5.reported_status, "Error", "{}", mock.timeline());

    Ok(())
}

/// A fix is done, and OneUptime restarts for ten seconds at `path`: the task ends as `Completed`
/// all the same, with its one pull request.
async fn a_fix_done_while_oneuptime_restarts_at(path: &'static str) -> TestResult {
    let root = TempDir::new()?;
    let temp = TempDir::new()?;
    let bare = bare_repo(root.path(), "a", None)?;
    let mock = Mock::default();
    *mock.restart.lock() = Some((path, Duration::from_secs(10), None));
    mock.repo_urls
        .lock()
        .insert(REPO_A.to_string(), format!("file://{}", bare.display()));
    pending(&mock, "FixException");
    // The request whose answer was lost had opened the pull request, so the next one finds it.
    let pull_request = "https://github.com/acme/app/pull/7";
    mock.answer(
        "/api/ai-agent-data/get-exception-details",
        200,
        json!({
            "exception": { "message": "division by zero", "stackTrace": "at src/lib.rs:2" },
            "repositories": [repository(REPO_A, None)]
        }),
    )
    .answer(
        "/api/ai-agent-data/open-pull-request",
        200,
        json!({ "pullRequestUrl": pull_request, "pullRequestNumber": 7, "isNew": false }),
    );
    mock.llm.lock().extend([
        edit_divide(),
        json!({ "content": "Fixed divide().", "toolCalls": [] }),
    ]);

    let outcome = run_once(&mock, temp.path()).await?;

    assert_eq!(outcome.reported_status, "Completed", "{}", mock.timeline());
    let answered_late = mock.calls_to(path);
    assert!(answered_late.len() >= 2, "{}", mock.timeline());
    let report = final_status(&mock);
    assert_eq!(report["status"], "Completed", "{report}");
    assert_eq!(report["pullRequestUrls"], json!([pull_request]), "{report}");
    assert_eq!(
        answered_late.last(),
        answered_late.get(answered_late.len() - 2)
    );
    Ok(())
}

#[tokio::test]
async fn a_fix_that_is_done_while_oneuptime_restarts_is_not_lost() -> TestResult {
    tokio::try_join!(
        a_fix_done_while_oneuptime_restarts_at("/api/ai-agent-data/open-pull-request"),
        a_fix_done_while_oneuptime_restarts_at("/api/ai-agent-task/update-task-status"),
    )?;
    Ok(())
}
