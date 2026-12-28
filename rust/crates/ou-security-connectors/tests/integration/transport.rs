//! The server's transport over real HTTP, to a server of the test's own.

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect};
use axum::routing::{get, post};
use axum::Router;
use http::Method;
use ou_http_kit::AllowlistEntry;
use ou_security_connectors::transport::{
    ConnectorTransport, GuardedTransport, HttpRequest, MAX_RESPONSE_BYTES,
};
use std::future::IntoFuture;
use std::time::Duration;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

async fn serve() -> Result<String, std::io::Error> {
    let app = Router::new()
        .route(
            "/token",
            post(|headers: HeaderMap, body: Bytes| async move {
                let said = |name: &str| {
                    headers
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned()
                };
                let seen = format!(
                    "{{\"type\":\"{}\",\"agent\":\"{}\",\"body\":\"{}\"}}",
                    said("content-type"),
                    said("user-agent"),
                    String::from_utf8_lossy(&body)
                );
                (
                    StatusCode::CREATED,
                    [("link", "<a>; rel=\"x\""), ("X-Thing", "1")],
                    seen,
                )
            }),
        )
        .route("/refused", get(|| async { (StatusCode::FORBIDDEN, "no") }))
        .route(
            "/moved",
            get(|| async { Redirect::temporary("/refused").into_response() }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                "late"
            }),
        )
        .route(
            "/huge",
            get(|| async { "x".repeat(MAX_RESPONSE_BYTES + 1) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok(address)
}

fn transport() -> GuardedTransport {
    GuardedTransport::new(false, "OneUptime/1.2.3 (+https://oneuptime.com)")
        .reaching(AllowlistEntry::parse("127.0.0.1").into_iter().collect())
}

#[tokio::test]
async fn a_request_goes_out_as_oneuptimes_and_its_answer_comes_back_whatever_its_status(
) -> TestResult {
    let address = serve().await?;
    let get = |path: &str| {
        HttpRequest::new(
            Method::GET,
            format!("{address}{path}"),
            Duration::from_secs(20),
        )
    };

    let form = HttpRequest::new(
        Method::POST,
        format!("{address}/token"),
        Duration::from_secs(20),
    )
    .form(&[("client_id", "a b"), ("client_secret", "c&d")]);
    let answer = transport().send(form).await?;
    assert_eq!(answer.status, 201);
    assert_eq!(
        answer.body_text,
        "{\"type\":\"application/x-www-form-urlencoded\",\"agent\":\"OneUptime/1.2.3 (+https://oneuptime.com)\",\"body\":\"client_id=a+b&client_secret=c%26d\"}"
    );
    assert!(answer.json_object().is_some());
    assert_eq!(answer.header("x-thing"), Some("1"));

    let refused = transport().send(get("/refused")).await?;
    assert_eq!((refused.status, refused.body_text.as_str()), (403, "no"));
    // A redirect is an answer, never followed: the checked address must not send it elsewhere.
    assert_eq!(transport().send(get("/moved")).await?.status, 307);
    Ok(())
}

#[tokio::test]
async fn a_request_that_gets_no_answer_says_why_in_words_the_poller_reads() -> TestResult {
    let address = serve().await?;
    let sent = |url: String, timeout| async move {
        transport()
            .send(HttpRequest::new(Method::GET, url, timeout))
            .await
            .err()
            .map(|error| error.to_string())
    };
    assert_eq!(
        sent(format!("{address}/slow"), Duration::from_millis(300))
            .await
            .as_deref(),
        Some("Could not reach data source: Timeout Error.")
    );
    assert_eq!(
        sent(format!("{address}/huge"), Duration::from_secs(60))
            .await
            .as_deref(),
        Some("Could not reach data source: maxContentLength size of 20971520 exceeded")
    );
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        listener.local_addr()?
    };
    assert_eq!(
        sent(format!("http://{closed}/"), Duration::from_secs(20))
            .await
            .as_deref(),
        Some("Could not reach data source: Connection Refused.")
    );
    Ok(())
}

#[tokio::test]
async fn a_request_that_says_so_reads_more_of_its_answer_than_the_usual() -> TestResult {
    let address = serve().await?;
    let huge = HttpRequest::new(
        Method::GET,
        format!("{address}/huge"),
        Duration::from_secs(60),
    );
    let read = transport()
        .send(huge.clone().reading_up_to(2 * MAX_RESPONSE_BYTES))
        .await?;
    assert_eq!(
        (read.status, read.body_text.len()),
        (200, MAX_RESPONSE_BYTES + 1)
    );
    let refused = transport()
        .send(huge.reading_up_to(1024))
        .await
        .err()
        .map(|error| error.to_string());
    assert_eq!(
        refused.as_deref(),
        Some("Could not reach data source: maxContentLength size of 1024 exceeded")
    );
    Ok(())
}

#[tokio::test]
async fn this_machine_is_never_reached_by_a_connections_address() -> TestResult {
    let address = serve().await?;
    for block_private in [true, false] {
        let guarded = GuardedTransport::new(block_private, "OneUptime");
        let request = HttpRequest::new(
            Method::GET,
            format!("{address}/refused"),
            Duration::from_secs(5),
        );
        let refused = guarded
            .send(request)
            .await
            .err()
            .map(|error| error.to_string());
        assert_eq!(
            refused.as_deref(),
            Some("Data source host 127.0.0.1 is not allowed: loopback address.")
        );
        // Nor by a name that resolves to it; what it resolved to is said only where whoever
        // typed it also runs the network.
        let by_name = guarded
            .assert_url_allowed("http://localhost:1/")
            .await
            .err();
        let by_name = by_name.map(|error| error.to_string()).unwrap_or_default();
        if block_private {
            assert_eq!(by_name, "Data source host localhost could not be reached.");
        } else {
            assert!(
                by_name.contains("which is not allowed: loopback address."),
                "{by_name}"
            );
        }
    }
    Ok(())
}
