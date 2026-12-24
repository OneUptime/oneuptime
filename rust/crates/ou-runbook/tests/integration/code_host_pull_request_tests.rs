//! A fix's merge or pull request on a Git server only the project's Runner reaches, opened
//! by the Runner with the token it pushed with and recorded on OneUptime (Node's
//! `PullRequestOpener` and `recordOpenedPullRequest`), against a fake GitLab, a fake
//! Forgejo and a recording OneUptime.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::{Json, Router};
use ou_code_host::hosts::http::{CodeHostTransport, UnguardedTransportForTests};
use ou_code_host::kind::CodeRepositoryType;
use ou_runbook::code_host_pull_request::{open_and_record_on_code_host, RunnerPullRequestAsk};
use ou_runbook::{
    CodeFixBackendClient, CodeFixRepositoryToken, CodeFixTaskLog, FixVerificationStatus,
    RecordPullRequestRequest, RunnerCodeHost, SecretRedactor, VerificationOutcome,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TASK_ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const REPOSITORY_ID: &str = "6f1e9a3c-0b7e-4c51-9a55-3f0d2a8b4c11";
const BRANCH: &str = "oneuptime-fix-exception-0f8fad5b";

/// A request's headers, by name.
type Headers = Vec<(String, String)>;

/// A request a fake server saw: its path, its headers and its body.
type SeenRequest = (String, Headers, Value);

/// A server that answers every request with `answer`, and records each request's path,
/// headers and body.
#[derive(Clone)]
struct Recorder {
    answer: Arc<Mutex<(u16, Value)>>,
    seen: Arc<Mutex<Vec<SeenRequest>>>,
}

impl Recorder {
    fn answering(status: u16, answer: Value) -> Self {
        Self {
            answer: Arc::new(Mutex::new((status, answer))),
            seen: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn requests_to(&self, path: &str) -> Vec<(Headers, Value)> {
        self.seen
            .lock()
            .iter()
            .filter(|(seen, _, _)| seen == path)
            .map(|(_, headers, body)| (headers.clone(), body.clone()))
            .collect()
    }
}

async fn record(State(recorder): State<Recorder>, request: Request) -> (StatusCode, Json<Value>) {
    let path = request.uri().path().to_string();
    let headers = request
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_string(),
                value.to_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    let bytes = axum::body::to_bytes(request.into_body(), 1024 * 1024)
        .await
        .unwrap_or_default();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    recorder.seen.lock().push((path, headers, body));
    let (status, answer) = recorder.answer.lock().clone();
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(answer),
    )
}

async fn serve(recorder: &Recorder) -> Result<String, Box<dyn std::error::Error>> {
    let app = Router::new().fallback(record).with_state(recorder.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(address)
}

fn header<'h>(headers: &'h [(String, String)], name: &str) -> Option<&'h str> {
    headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// The token OneUptime hands a project's own Runner for a repository on `host_url`.
fn token(kind: CodeRepositoryType, host_url: &str, api_path: &str) -> CodeFixRepositoryToken {
    CodeFixRepositoryToken {
        token: "glpat-made-for-this-run".to_string(),
        repository_url: Some(format!("{host_url}/team/app.git")),
        organization_name: Some("team".to_string()),
        repository_name: Some("app".to_string()),
        username: "oauth2".to_string(),
        server_opens_pull_request: false,
        code_host: Some(RunnerCodeHost {
            kind,
            host_url: host_url.to_string(),
            api_url: Some(format!("{host_url}{api_path}")),
            web_url: Some(format!("{host_url}/team/app")),
            username: Some("oauth2".to_string()),
            project_id: (kind == CodeRepositoryType::GitLab).then(|| "42".to_string()),
            has_pull_requests: true,
            is_private_network_allowed: true,
        }),
    }
}

fn passed() -> VerificationOutcome {
    VerificationOutcome {
        status: FixVerificationStatus::Passed,
        summary: "Setup, build and test all passed.".to_string(),
        repair_attempts_used: 0,
        repair_summaries: Vec::new(),
        repair_paths: Vec::new(),
        failed_stage: None,
        failed_command: None,
        output_tail: None,
    }
}

fn ask(verification: &VerificationOutcome) -> RunnerPullRequestAsk<'_> {
    RunnerPullRequestAsk {
        task_id: TASK_ID,
        code_repository_id: REPOSITORY_ID,
        head_branch: BRANCH,
        base_branch: "main",
        title: "Fix the divide by zero".to_string(),
        body: "Guards the divisor.".to_string(),
        verification,
        reproduction: None,
        // No clone, and so no CODEOWNERS, unless a test makes one.
        repository_path: Path::new("/nonexistent-clone"),
        changed_files: &[],
    }
}

fn transport() -> Arc<dyn CodeHostTransport> {
    Arc::new(UnguardedTransportForTests)
}

#[tokio::test]
async fn a_gitlab_merge_request_is_opened_with_the_token_and_recorded_with_what_node_sent(
) -> TestResult {
    let gitlab = Recorder::answering(
        201,
        json!({ "id": 9001, "iid": 7, "web_url": "https://gitlab.example.com/team/app/-/merge_requests/7" }),
    );
    let gitlab_url = serve(&gitlab).await?;
    let oneuptime = Recorder::answering(200, json!({ "success": true, "pullRequestId": "r1" }));
    let oneuptime_url = serve(&oneuptime).await?;
    let client = CodeFixBackendClient::new(&oneuptime_url, "runner-1", "runner-key")?;
    let redactor = Arc::new(SecretRedactor::new());
    let (log, _lines) = CodeFixTaskLog::to_channel("Fix Exception", Arc::clone(&redactor));
    let verification = passed();

    let opened = open_and_record_on_code_host(
        &client,
        &log,
        &redactor,
        &token(CodeRepositoryType::GitLab, &gitlab_url, "/api/v4"),
        transport(),
        ask(&verification),
    )
    .await?;

    assert_eq!(
        opened.url,
        "https://gitlab.example.com/team/app/-/merge_requests/7"
    );
    assert_eq!(opened.number, 7);
    assert_eq!(opened.unrecorded, None);
    // GitLab was asked for the merge request of the pushed branch, with the token in a
    // header, on the project GitLab knows it by.
    let asked = gitlab.requests_to("/api/v4/projects/42/merge_requests");
    assert_eq!(asked.len(), 1, "{:?}", gitlab.seen.lock());
    let (headers, body) = &asked[0];
    assert_eq!(
        header(headers, "PRIVATE-TOKEN"),
        Some("glpat-made-for-this-run")
    );
    assert_eq!(body["source_branch"], json!(BRANCH));
    assert_eq!(body["target_branch"], json!("main"));
    assert_eq!(body["title"], json!("Fix the divide by zero"));
    assert_eq!(body["description"], json!("Guards the divisor."));
    assert_eq!(body["remove_source_branch"], json!(false));
    // OneUptime recorded it with everything the route reads.
    let recorded = oneuptime.requests_to("/api/ai-agent-data/record-pull-request");
    assert_eq!(recorded.len(), 1);
    let (_, record) = &recorded[0];
    assert_eq!(record["taskId"], json!(TASK_ID));
    assert_eq!(record["codeRepositoryId"], json!(REPOSITORY_ID));
    assert_eq!(
        record["pullRequestUrl"],
        json!("https://gitlab.example.com/team/app/-/merge_requests/7")
    );
    assert_eq!(record["pullRequestNumber"], json!(7));
    assert_eq!(record["pullRequestId"], json!(9001));
    assert_eq!(record["title"], json!("Fix the divide by zero"));
    assert_eq!(record["description"], json!("Guards the divisor."));
    assert_eq!(record["headRefName"], json!(BRANCH));
    assert_eq!(record["baseRefName"], json!("main"));
    assert_eq!(record["runnerVerificationStatus"], json!("Passed"));
    assert_eq!(
        record["runnerVerificationSummary"],
        json!("Setup, build and test all passed.")
    );
    assert_eq!(record["aiAgentId"], json!("runner-1"));
    Ok(())
}

#[tokio::test]
async fn a_forgejo_pull_request_is_opened_with_the_token_in_an_authorization_header() -> TestResult
{
    let forgejo = Recorder::answering(
        201,
        json!({ "id": 31, "number": 4, "html_url": "https://forgejo.example.com/team/app/pulls/4" }),
    );
    let forgejo_url = serve(&forgejo).await?;
    let oneuptime = Recorder::answering(200, json!({ "success": true }));
    let oneuptime_url = serve(&oneuptime).await?;
    let client = CodeFixBackendClient::new(&oneuptime_url, "runner-1", "runner-key")?;
    let redactor = Arc::new(SecretRedactor::new());
    let (log, _lines) = CodeFixTaskLog::to_channel("Fix Exception", Arc::clone(&redactor));
    let verification = passed();

    let opened = open_and_record_on_code_host(
        &client,
        &log,
        &redactor,
        &token(CodeRepositoryType::Forgejo, &forgejo_url, "/api/v1"),
        transport(),
        ask(&verification),
    )
    .await?;

    assert_eq!(opened.url, "https://forgejo.example.com/team/app/pulls/4");
    let asked = forgejo.requests_to("/api/v1/repos/team/app/pulls");
    assert_eq!(asked.len(), 1, "{:?}", forgejo.seen.lock());
    let (headers, body) = &asked[0];
    assert_eq!(
        header(headers, "Authorization"),
        Some("token glpat-made-for-this-run")
    );
    assert_eq!(body["head"], json!(BRANCH));
    assert_eq!(body["base"], json!("main"));
    assert_eq!(body["body"], json!("Guards the divisor."));
    let recorded = oneuptime.requests_to("/api/ai-agent-data/record-pull-request");
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].1["pullRequestNumber"], json!(4));
    assert_eq!(recorded[0].1["pullRequestId"], json!(31));
    Ok(())
}

#[tokio::test]
async fn the_code_owners_the_clone_names_are_asked_to_review_it() -> TestResult {
    let forgejo = Recorder::answering(
        201,
        json!({ "id": 31, "number": 4, "html_url": "https://forgejo.example.com/team/app/pulls/4" }),
    );
    let forgejo_url = serve(&forgejo).await?;
    let oneuptime = Recorder::answering(200, json!({ "success": true }));
    let client = CodeFixBackendClient::new(&serve(&oneuptime).await?, "runner-1", "runner-key")?;
    let redactor = Arc::new(SecretRedactor::new());
    let (log, _lines) = CodeFixTaskLog::to_channel("Fix Exception", Arc::clone(&redactor));
    let verification = passed();
    let clone = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let token = token(CodeRepositoryType::Forgejo, &forgejo_url, "/api/v1");
    let changed = vec!["src/math.rs".to_string()];
    let open = || {
        open_and_record_on_code_host(
            &client,
            &log,
            &redactor,
            &token,
            transport(),
            RunnerPullRequestAsk {
                repository_path: clone.path(),
                changed_files: &changed,
                ..ask(&verification)
            },
        )
    };
    let reviewers = "/api/v1/repos/team/app/pulls/4/requested_reviewers";

    // A link out of the clone is not followed: nobody is asked by a file that is not its own.
    std::fs::write(outside.path().join("owners"), "* @mallory\n")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("owners"),
        clone.path().join("CODEOWNERS"),
    )?;
    open().await?;
    assert!(forgejo.requests_to(reviewers).is_empty());

    // The token's own account is never asked, nor a team of another organization.
    std::fs::create_dir(clone.path().join(".forgejo"))?;
    std::fs::write(
        clone.path().join(".forgejo/CODEOWNERS"),
        "* @grace\nsrc/ @ada @oauth2 @team/maths @other/team\n",
    )?;
    open().await?;
    let asked = forgejo.requests_to(reviewers);
    assert_eq!(asked.len(), 1, "{:?}", forgejo.seen.lock());
    assert_eq!(
        asked[0].1,
        json!({ "reviewers": ["ada"], "team_reviewers": ["maths"] })
    );
    Ok(())
}

#[tokio::test]
async fn a_record_oneuptime_did_not_take_is_kept_for_the_completed_report_and_the_run_goes_on(
) -> TestResult {
    let gitlab = Recorder::answering(
        201,
        json!({ "id": 9001, "iid": 7, "web_url": "https://gitlab.example.com/team/app/-/merge_requests/7" }),
    );
    let gitlab_url = serve(&gitlab).await?;
    let oneuptime = Recorder::answering(400, json!({ "message": "Pull request not recorded" }));
    let oneuptime_url = serve(&oneuptime).await?;
    let client = CodeFixBackendClient::new(&oneuptime_url, "runner-1", "runner-key")?;
    let redactor = Arc::new(SecretRedactor::new());
    let (log, _lines) = CodeFixTaskLog::to_channel("Fix Exception", Arc::clone(&redactor));
    let verification = passed();

    let opened = open_and_record_on_code_host(
        &client,
        &log,
        &redactor,
        &token(CodeRepositoryType::GitLab, &gitlab_url, "/api/v4"),
        transport(),
        ask(&verification),
    )
    .await?;

    assert_eq!(
        opened.url,
        "https://gitlab.example.com/team/app/-/merge_requests/7"
    );
    let unrecorded: RecordPullRequestRequest = opened
        .unrecorded
        .ok_or("the record that failed was not kept")?;
    assert_eq!(unrecorded.pull_request_number, Some(7));
    assert_eq!(unrecorded.code_repository_id, REPOSITORY_ID);
    assert_eq!(unrecorded.head_ref_name, BRANCH);
    assert_eq!(
        oneuptime
            .requests_to("/api/ai-agent-data/record-pull-request")
            .len(),
        1,
        "asked once; the Completed report carries it"
    );
    Ok(())
}

/// OneUptime restarts for ten seconds just when the Runner has opened a merge request: it is
/// recorded once OneUptime is back, and opened once.
#[tokio::test]
async fn a_merge_request_is_recorded_when_oneuptime_is_back() -> TestResult {
    let gitlab = Recorder::answering(
        201,
        json!({ "id": 9001, "iid": 7, "web_url": "https://gitlab.example.com/team/app/-/merge_requests/7" }),
    );
    let gitlab_url = serve(&gitlab).await?;
    let oneuptime = Recorder::answering(502, Value::Null);
    let oneuptime_url = serve(&oneuptime).await?;
    let answer = Arc::clone(&oneuptime.answer);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        *answer.lock() = (200, json!({ "success": true }));
    });
    let client = CodeFixBackendClient::new(&oneuptime_url, "runner-1", "runner-key")?;
    let redactor = Arc::new(SecretRedactor::new());
    let (log, _lines) = CodeFixTaskLog::to_channel("Fix Exception", Arc::clone(&redactor));
    let verification = passed();

    let opened = open_and_record_on_code_host(
        &client,
        &log,
        &redactor,
        &token(CodeRepositoryType::GitLab, &gitlab_url, "/api/v4"),
        transport(),
        ask(&verification),
    )
    .await?;

    assert!(opened.unrecorded.is_none(), "{:?}", opened.unrecorded);
    let records = oneuptime.requests_to("/api/ai-agent-data/record-pull-request");
    assert!(records.len() > 1, "{records:?}");
    assert!(records
        .iter()
        .all(|(_, record)| record["pullRequestNumber"] == json!(7)));
    let merge_requests = gitlab.requests_to("/api/v4/projects/42/merge_requests");
    assert_eq!(merge_requests.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_merge_request_gitlab_refuses_fails_the_run_saying_so_and_records_nothing() -> TestResult
{
    let gitlab = Recorder::answering(
        409,
        json!({ "message": ["Another open merge request already exists for this source branch"] }),
    );
    let gitlab_url = serve(&gitlab).await?;
    let oneuptime = Recorder::answering(200, json!({ "success": true }));
    let oneuptime_url = serve(&oneuptime).await?;
    let client = CodeFixBackendClient::new(&oneuptime_url, "runner-1", "runner-key")?;
    let redactor = Arc::new(SecretRedactor::new());
    let (log, _lines) = CodeFixTaskLog::to_channel("Fix Exception", Arc::clone(&redactor));
    let verification = passed();

    let refused = open_and_record_on_code_host(
        &client,
        &log,
        &redactor,
        &token(CodeRepositoryType::GitLab, &gitlab_url, "/api/v4"),
        transport(),
        ask(&verification),
    )
    .await;

    let message = refused
        .err()
        .ok_or("a refused merge request was taken as opened")?;
    assert!(
        message.contains(&format!(
            "but no merge request was opened: Failed to open the merge request: one is already open for {BRANCH}"
        )),
        "{message}"
    );
    assert!(oneuptime
        .requests_to("/api/ai-agent-data/record-pull-request")
        .is_empty());
    Ok(())
}
