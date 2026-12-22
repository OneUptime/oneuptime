//! How the Runner's ingest client reads what the server answers, against
//! Node's `AgentClient` (`packages/Runner/Services/RunnerClient.ts`).

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::Router;
use ou_runbook::{
    JobHeartbeatOutcome, RunbookStepType, RunnerCapabilitySet, RunnerIngestClient, RunnerJobOrigin,
};
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the server answers: a status and a raw body.
type Answer = Arc<Mutex<(StatusCode, String)>>;

async fn answer(State(answer): State<Answer>, _request: Request) -> (StatusCode, String) {
    answer.lock().clone()
}

/// A server that answers every request with what `answer` holds then.
async fn serve() -> Result<(RunnerIngestClient, Answer), Box<dyn std::error::Error>> {
    let state: Answer = Arc::new(Mutex::new((StatusCode::OK, String::new())));
    let app = Router::new().fallback(answer).with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    let client = RunnerIngestClient::new(&format!("http://{address}"), Uuid::new_v4(), "key")?;
    Ok((client, state))
}

fn set(answer: &Answer, status: StatusCode, body: &str) {
    *answer.lock() = (status, body.to_string());
}

const fn caps(runbooks: bool, code_fixes: bool, ai: bool) -> RunnerCapabilitySet {
    RunnerCapabilitySet {
        can_run_runbooks: runbooks,
        can_run_code_fix_tasks: code_fixes,
        can_run_ai_commands: ai,
    }
}

#[tokio::test]
async fn a_heartbeat_answer_is_read_as_node_reads_it() -> TestResult {
    let (client, answer) = serve().await?;
    for (body, expected) in [
        // No capabilities: the ones the Runner has stay.
        ("{}", None),
        ("not json", None),
        ("{\"capabilities\": null}", None),
        // Each one read on its own: runbooks unless false, the others only if true.
        ("{\"capabilities\": {}}", Some(caps(true, false, false))),
        (
            "{\"capabilities\": {\"canRunRunbooks\": false}}",
            Some(caps(false, false, false)),
        ),
        (
            "{\"capabilities\": {\"canRunRunbooks\": \"no\", \"canRunCodeFixTasks\": true, \"canRunAiCommands\": 1}}",
            Some(caps(true, true, false)),
        ),
    ] {
        set(&answer, StatusCode::OK, body);
        let reply = client.heartbeat("1.0.0", Value::Null, false).await?;
        assert_eq!(reply.capabilities, expected, "{body}");
        // An answer that does not say whether the Runner is global leaves it as it was.
        assert_eq!(reply.is_global_runner, None, "{body}");
    }
    for (body, said) in [
        ("{\"isGlobalRunner\": true}", Some(true)),
        ("{\"isGlobalRunner\": false}", Some(false)),
        ("{\"isGlobalRunner\": \"yes\"}", None),
    ] {
        set(&answer, StatusCode::OK, body);
        let reply = client.heartbeat("1.0.0", Value::Null, false).await?;
        assert_eq!(reply.is_global_runner, said, "{body}");
    }
    Ok(())
}

#[tokio::test]
async fn a_claim_the_server_refuses_or_leaves_empty_means_no_job() -> TestResult {
    let (client, answer) = serve().await?;
    let claim =
        || client.claim_next_job(&[RunnerJobOrigin::Runbook], &[RunbookStepType::Bash], None);
    for status in [400, 401, 403, 404, 409] {
        set(
            &answer,
            StatusCode::from_u16(status)?,
            "{\"message\": \"no\"}",
        );
        assert!(claim().await?.is_none(), "{status}");
    }
    for body in ["not json", "{}", "{\"job\": null}"] {
        set(&answer, StatusCode::OK, body);
        assert!(claim().await?.is_none(), "{body}");
    }
    // A status worth retrying says the server could not answer.
    for status in [408, 429, 500, 503] {
        set(&answer, StatusCode::from_u16(status)?, "{}");
        let refused = claim().await;
        assert!(
            refused.is_err_and(|err| err.to_string().contains(&status.to_string())),
            "{status}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_job_heartbeat_answered_without_json_renews_the_lease() -> TestResult {
    let (client, answer) = serve().await?;
    set(&answer, StatusCode::OK, "ok");
    assert_eq!(
        client
            .heartbeat_job(Uuid::new_v4(), Duration::from_secs(5))
            .await?,
        JobHeartbeatOutcome::Renewed
    );
    Ok(())
}
