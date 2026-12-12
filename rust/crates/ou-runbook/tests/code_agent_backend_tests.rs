//! The code-fix backend client against Node's (`packages/Runner/Utils/BackendAPI.ts`,
//! `packages/Runner/Utils/RunnerAPIRequest.ts`, `packages/Common/Utils/SameServerRedirect.ts`).

use axum::{
    extract::Path,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use ou_runbook::{is_same_server_redirect, CodeFixBackendClient};
use serde_json::json;
use std::net::SocketAddr;
use tokio::net::TcpListener;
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
    let error = client
        .alive()
        .await
        .err()
        .ok_or("a 22nd redirect was followed")?;
    assert!(error.to_string().contains("/api/ai-agent/alive"), "{error}");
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
