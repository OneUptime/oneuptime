//! The code-fix backend client against Node's (`packages/Runner/Utils/BackendAPI.ts`,
//! `packages/Runner/Utils/RunnerAPIRequest.ts`, `packages/Common/Utils/SameServerRedirect.ts`).

use axum::{
    extract::Path,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use futures::future::try_join_all;
use ou_runbook::{
    is_same_server_redirect, CodeAgentError, CodeAgentServer, CodeFixBackendClient, LlmCallOptions,
    ModelCallFailure, OpenPullRequestRequest, RecordPullRequestRequest,
};
use serde_json::json;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn stays(from: &str, to: &str) -> Result<bool, url::ParseError> {
    Ok(is_same_server_redirect(
        &Url::parse(from)?,
        &Url::parse(to)?,
    ))
}

#[test]
fn a_redirect_stays_on_the_server_it_was_sent_to() -> TestResult {
    // The same address, whatever the case of its host or a spelled-out default port.
    assert!(stays(
        "https://oneuptime.com/api/a",
        "https://ONEUPTIME.COM:443/api/b"
    )?);
    assert!(stays(
        "http://10.0.0.5:3000/a",
        "http://10.0.0.5:3000/b?x=1"
    )?);
    // http moved to https on the default ports: what a TLS front door answers plain HTTP with.
    assert!(stays(
        "http://oneuptime.com/api/a",
        "https://oneuptime.com/api/a"
    )?);
    assert!(stays(
        "http://oneuptime.com:80/api/a",
        "https://oneuptime.com:443/api/a"
    )?);
    // Not on another port, nor down from https to http.
    assert!(!stays(
        "http://oneuptime.com:8080/a",
        "https://oneuptime.com:8080/a"
    )?);
    assert!(!stays(
        "http://oneuptime.com/a",
        "https://oneuptime.com:8443/a"
    )?);
    assert!(!stays("https://oneuptime.com/a", "http://oneuptime.com/a")?);
    assert!(!stays("http://10.0.0.5:3000/a", "http://10.0.0.5:3001/a")?);
    // Never to another host.
    assert!(!stays(
        "https://oneuptime.com/a",
        "https://evil.example/steal"
    )?);
    // Never to an address that names a user: the key would go with the user's name.
    assert!(!stays(
        "https://oneuptime.com/a",
        "https://someone@oneuptime.com/a"
    )?);
    assert!(!stays(
        "https://oneuptime.com/a",
        "https://someone:pw@oneuptime.com/a"
    )?);
    assert!(!stays(
        "https://oneuptime.com/a",
        "https://:pw@oneuptime.com/a"
    )?);
    // Only http and https are servers a request may be redirected on.
    assert!(!stays("ftp://oneuptime.com/a", "ftp://oneuptime.com/b")?);
    assert!(!stays("https://oneuptime.com/a", "ftp://oneuptime.com/a")?);
    assert!(!stays("data:text/plain,a", "data:text/plain,b")?);
    Ok(())
}

/// Serves `app` on a free local port until the test ends.
async fn serve(app: Router) -> Result<SocketAddr, std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(addr)
}

fn redirect_to(location: String) -> Response {
    (
        StatusCode::TEMPORARY_REDIRECT,
        [(header::LOCATION, location)],
    )
        .into_response()
}

/// A server whose alive route answers only after `hops` redirects on itself.
fn redirect_chain(hops: u32) -> Router {
    Router::new()
        .route(
            "/api/ai-agent/alive",
            post(|| async { redirect_to("/hop/1".to_string()) }),
        )
        .route(
            "/hop/{n}",
            post(move |Path(n): Path<u32>| async move {
                if n < hops {
                    redirect_to(format!("/hop/{}", n + 1))
                } else {
                    Json(json!({ "hops": n })).into_response()
                }
            }),
        )
}

#[tokio::test]
async fn redirects_on_the_server_are_followed_as_far_as_node_follows_them() -> TestResult {
    // Node's HTTP client (follow-redirects under axios) follows up to 21 redirects.
    let addr = serve(redirect_chain(21)).await?;
    let client = CodeFixBackendClient::new(&format!("http://{addr}"), "agent-1", "key-1")?;
    assert_eq!(client.alive().await?, json!({ "hops": 21 }));

    let addr = serve(redirect_chain(22)).await?;
    let client = CodeFixBackendClient::new(&format!("http://{addr}"), "agent-1", "key-1")?;
    // follow-redirects' own words.
    assert_eq!(
        error_of(client.alive()).await?,
        "backend API error: POST /api/ai-agent/alive failed: Maximum number of redirects exceeded"
    );
    Ok(())
}

#[tokio::test]
async fn requests_go_under_the_path_of_the_oneuptime_address() -> TestResult {
    // Node appends each route to ONEUPTIME_URL (URL.addRoute), so a OneUptime served
    // under a path prefix is reached there.
    let app = Router::new().route(
        "/oneuptime/api/ai-agent/alive",
        post(|| async { Json(json!({ "alive": true })) }),
    );
    let addr = serve(app).await?;
    for base in [
        format!("http://{addr}/oneuptime"),
        format!("http://{addr}/oneuptime/"),
    ] {
        let client = CodeFixBackendClient::new(&base, "agent-1", "key-1")?;
        assert_eq!(client.alive().await?, json!({ "alive": true }), "{base}");
    }
    Ok(())
}

#[tokio::test]
async fn only_a_200_answer_is_a_success() -> TestResult {
    // Node's BackendAPI reads an answer only when it is a 200 (HTTPResponse.isSuccess).
    let app = Router::new()
        .route(
            "/api/ai-agent/alive",
            post(|| async { (StatusCode::CREATED, Json(json!({ "alive": true }))) }),
        )
        .route(
            "/api/ai-agent-task/get-pending-task",
            post(|| async { (StatusCode::OK, Json(json!({ "task": null }))) }),
        );
    let addr = serve(app).await?;
    let client = CodeFixBackendClient::new(&format!("http://{addr}"), "agent-1", "key-1")?;
    let error = client
        .alive()
        .await
        .err()
        .ok_or("a 201 was read as success")?;
    assert_eq!(
        error.to_string(),
        r#"backend API error: POST /api/ai-agent/alive returned HTTP 201: {"alive":true}"#
    );
    assert_eq!(client.get_pending_task().await?, json!({ "task": null }));
    Ok(())
}

/// A server answering the pending-task count with `answer`.
async fn count_client(
    answer: serde_json::Value,
) -> Result<CodeFixBackendClient, Box<dyn std::error::Error>> {
    let app = Router::new().route(
        "/api/ai-agent-task/get-pending-task-count",
        post(move || async move { Json(answer) }),
    );
    let addr = serve(app).await?;
    Ok(CodeFixBackendClient::new(
        &format!("http://{addr}"),
        "agent-1",
        "key-1",
    )?)
}

#[tokio::test]
async fn the_pending_task_count_is_read_as_the_server_sends_it() -> TestResult {
    // Node's server sends the count as a PositiveNumber (AIAgentTaskAPI.ts).
    let wrapped = json!({
        "count": { "_type": "PositiveNumber", "value": 4 },
        "message": "Pending task count fetched successfully",
    });
    for (answer, expected) in [
        (wrapped, 4),
        (json!({ "count": 3 }), 3),
        // Text reads as JavaScript's parseInt reads it: its leading digits.
        (json!({ "count": "12" }), 12),
        (json!({ "count": " 7 tasks" }), 7),
        (json!({ "count": "+5" }), 5),
        (json!({ "count": "none" }), 0),
        (json!({ "count": "" }), 0),
        // No count, a count below 0 or not a whole number: no tasks.
        (json!({}), 0),
        (json!({ "count": -2 }), 0),
        (json!({ "count": "-2" }), 0),
        (json!({ "count": 2.5 }), 0),
        (json!({ "count": { "_type": "Other", "value": 9 } }), 0),
        (json!({ "count": null }), 0),
    ] {
        let client = count_client(answer.clone()).await?;
        assert_eq!(client.get_pending_task_count().await?, expected, "{answer}");
    }
    Ok(())
}

async fn error_of<T: std::fmt::Debug>(
    call: impl std::future::Future<Output = Result<T, ou_runbook::CodeAgentError>>,
) -> Result<String, String> {
    match call.await {
        Ok(value) => Err(format!("succeeded with {value:?}")),
        Err(error) => Ok(error.to_string()),
    }
}

#[tokio::test]
async fn an_answer_that_is_not_what_the_runner_asked_for_fails_the_call() -> TestResult {
    let app = Router::new()
        .route(
            "/api/ai-agent/alive",
            post(|| async { "<html>proxy</html>" }),
        )
        .route(
            "/api/ai-agent-data/llm-completion",
            post(|| async { Json(json!({ "content": 5 })) }),
        );
    let addr = serve(app).await?;
    let client = CodeFixBackendClient::new(&format!("http://{addr}"), "agent-1", "key-1")?;
    assert_eq!(
        error_of(client.alive()).await?,
        "backend API error: invalid JSON from /api/ai-agent/alive: expected value at line 1 column 1"
    );
    let completion = error_of(CodeAgentServer::llm_completion(&client, "t1", &[], &[])).await?;
    assert!(
        completion.starts_with(
            "backend API error: invalid llm-completion response: invalid type: integer `5`"
        ),
        "{completion}"
    );
    Ok(())
}

/// Reads one HTTP request (its headers and its body) from `socket`.
async fn read_request(socket: &mut TcpStream) -> std::io::Result<()> {
    let mut seen = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = socket.read(&mut chunk).await?;
        seen.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&seen).to_ascii_lowercase();
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if read == 0 || seen.len() >= end + 4 + length {
                return Ok(());
            }
        } else if read == 0 {
            return Ok(());
        }
    }
}

#[tokio::test]
async fn an_answer_cut_off_on_its_way_fails_the_call() -> TestResult {
    // The server promises 100 bytes of answer and closes after a few.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            if read_request(&mut socket).await.is_ok() {
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n{\"alive\"",
                    )
                    .await;
                let _ = socket.shutdown().await;
            }
        }
    });
    let client = CodeFixBackendClient::new(&format!("http://{addr}"), "agent-1", "key-1")?;
    let error = error_of(client.alive()).await?;
    assert!(
        error.starts_with("backend API error: reading response from /api/ai-agent/alive: "),
        "{error}"
    );
    Ok(())
}

/// What a finished code fix is lost without.
const LAST_REQUESTS: [&str; 3] = ["open", "record", "report"];

/// Sends `request` to a OneUptime that answers it with `first`, and takes it the next time:
/// whether it arrived, and how often it was sent.
async fn sent_to_a_server_answering(
    first: String,
    request: &str,
) -> Result<(bool, usize), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    let sent = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&sent);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            if read_request(&mut socket).await.is_err() {
                continue;
            }
            let answer = if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                first.clone()
            } else {
                answered_with("200 OK")
            };
            let _ = socket.write_all(answer.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    let client = CodeFixBackendClient::new(&address, "agent-1", "key-1")?;
    let has_arrived = match request {
        "open" => client
            .open_pull_request(&OpenPullRequestRequest::default())
            .await
            .is_ok(),
        "record" => client
            .record_pull_request(&RecordPullRequestRequest::default())
            .await
            .is_ok(),
        _ => client
            .update_task_status_report("task-1", "Completed", None, &[], &[], None)
            .await
            .is_ok(),
    };
    Ok((has_arrived, sent.load(Ordering::SeqCst)))
}

fn answered_with(status: &str) -> String {
    format!("HTTP/1.1 {status}\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}")
}

#[tokio::test]
async fn what_ends_a_code_fix_is_sent_again_until_oneuptime_answers() -> TestResult {
    let lost_on_its_way = "HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"success\"".to_string();
    let no_answers = [
        String::new(),
        lost_on_its_way,
        answered_with("408 Request Timeout"),
        answered_with("429 Too Many Requests"),
        answered_with("500 Internal Server Error"),
        answered_with("502 Bad Gateway"),
        answered_with("503 Service Unavailable"),
    ];
    let refusals = ["400 Bad Request", "403 Forbidden", "404 Not Found"].map(answered_with);
    for (answers, expected) in [(&no_answers[..], (true, 2)), (&refusals[..], (false, 1))] {
        let every_request = answers.iter().flat_map(|answer| {
            LAST_REQUESTS.map(|request| sent_to_a_server_answering(answer.clone(), request))
        });
        let outcomes = try_join_all(every_request).await?;
        assert_eq!(
            outcomes,
            vec![expected; answers.len() * LAST_REQUESTS.len()]
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_redirect_off_the_server_fails_the_call_and_says_where_it_pointed() -> TestResult {
    let app = Router::new()
        .route(
            "/api/ai-agent/alive",
            post(|| async { redirect_to("https://evil.example/steal?token=abc".to_string()) }),
        )
        .route(
            "/api/ai-agent-task/get-pending-task",
            post(|| async { redirect_to("ftp://evil.example:2121/steal".to_string()) }),
        )
        .route(
            "/api/ai-agent-task/update-task-status",
            post(|| async { redirect_to("custom://evil.example/steal".to_string()) }),
        );
    let addr = serve(app).await?;
    let client = CodeFixBackendClient::new(&format!("http://{addr}"), "agent-1", "key-1")?;
    // Node's RedirectOffServerError, naming where the redirect pointed by its origin
    // alone: a redirect's path or query can carry anything.
    let off_server = |route: &str, to: &str| {
        format!(
            "backend API error: POST {route} failed: The request to http://{addr} was \
             redirected to {to}, another server, so it was not sent on: a request that carries \
             a key follows redirects only on the server it was sent to. If the server is at \
             {to}, set its address to that."
        )
    };
    assert_eq!(
        error_of(client.alive()).await?,
        off_server("/api/ai-agent/alive", "https://evil.example")
    );
    assert_eq!(
        error_of(client.get_pending_task()).await?,
        off_server(
            "/api/ai-agent-task/get-pending-task",
            "ftp://evil.example:2121"
        )
    );
    // An address with no origin to name.
    assert_eq!(
        error_of(client.update_task_status("t1", "InProgress", None)).await?,
        format!(
            "backend API error: POST /api/ai-agent-task/update-task-status failed: The request \
             to http://{addr} was redirected to an address that could not be read, so it was not \
             sent on: a request that carries a key follows redirects only on the server it was \
             sent to."
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_fails_the_call() -> TestResult {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    drop(listener);
    let client = CodeFixBackendClient::new(&format!("http://{addr}"), "agent-1", "key-1")?;
    let error = error_of(client.alive()).await?;
    assert!(
        error.starts_with(
            "backend API error: POST /api/ai-agent/alive failed: error sending request"
        ),
        "{error}"
    );
    assert!(error.contains(&addr.to_string()), "{error}");
    assert!(error.contains("Connection refused"), "{error}");
    Ok(())
}

/// What a model call through `client` failed with, if it failed as a model call does.
async fn model_call_failure(
    client: &CodeFixBackendClient,
    options: LlmCallOptions,
) -> Result<ModelCallFailure, String> {
    match CodeAgentServer::llm_completion_within(client, "t1", &[], &[], options).await {
        Err(CodeAgentError::ModelCall(failure)) => Ok(failure),
        other => Err(format!("{other:?}")),
    }
}

#[tokio::test]
async fn a_model_call_the_server_refuses_fails_in_its_words_with_its_status_and_kind() -> TestResult
{
    let app = Router::new().route(
        "/api/ai-agent-data/llm-completion",
        post(|| async {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "message": "prompt is too long: 213000 tokens > 200000 maximum",
                    "failureKind": "ContextWindow",
                })),
            )
        }),
    );
    let client =
        CodeFixBackendClient::new(&format!("http://{}", serve(app).await?), "agent-1", "key-1")?;
    assert_eq!(
        model_call_failure(&client, LlmCallOptions::default()).await?,
        ModelCallFailure {
            message: "prompt is too long: 213000 tokens > 200000 maximum".to_string(),
            status: Some(400),
            failure_kind: Some("ContextWindow".to_string()),
            timed_out: false,
        }
    );
    Ok(())
}

#[tokio::test]
async fn a_proxys_page_is_read_by_its_status_alone() -> TestResult {
    // nginx answers a body larger than it takes with a page of its own.
    let app = Router::new().route(
        "/api/ai-agent-data/llm-completion",
        post(|| async {
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                "<html><body>413 Request Entity Too Large</body></html>",
            )
        }),
    );
    let client =
        CodeFixBackendClient::new(&format!("http://{}", serve(app).await?), "agent-1", "key-1")?;
    assert_eq!(
        model_call_failure(&client, LlmCallOptions::default()).await?,
        ModelCallFailure {
            message: "LLM completion request failed (HTTP 413)".to_string(),
            status: Some(413),
            failure_kind: None,
            timed_out: false,
        }
    );
    Ok(())
}

#[tokio::test]
async fn a_model_call_the_server_never_answers_says_it_could_not_be_reached() -> TestResult {
    // Nothing listens there any more.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    drop(listener);
    let client = CodeFixBackendClient::new(&format!("http://{addr}"), "agent-1", "key-1")?;
    let failure = model_call_failure(&client, LlmCallOptions::default()).await?;
    assert!(
        failure
            .message
            .starts_with("The OneUptime server could not be reached for the model call: "),
        "{}",
        failure.message
    );
    assert_eq!((failure.status, failure.timed_out), (None, false));
    Ok(())
}

#[tokio::test]
async fn a_model_call_is_given_up_after_its_time() -> TestResult {
    let app = Router::new().route(
        "/api/ai-agent-data/llm-completion",
        post(|| async {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            Json(json!({ "content": "late" }))
        }),
    );
    let client =
        CodeFixBackendClient::new(&format!("http://{}", serve(app).await?), "agent-1", "key-1")?;
    let failure = model_call_failure(
        &client,
        LlmCallOptions {
            max_tokens: None,
            timeout: Some(std::time::Duration::from_millis(200)),
        },
    )
    .await?;
    assert_eq!((failure.status, failure.timed_out), (None, true));
    Ok(())
}
