//! One HTTP call against real servers on 127.0.0.1: what reaches one, whom the agent trusts, and
//! what each failure is (Node's `ProxmoxHttpsTransport.test.ts`).

use super::*;
use crate::test_support::serve_https;
use axum::response::{IntoResponse, Response};
use axum::Router;
use http::header::LOCATION;
use http::{StatusCode, Uri};
use ou_tls::testing::{cases, Server, Speaks, TestError};
use parking_lot::Mutex;
use std::future::pending;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PATH: &str = "/api2/json/version";

/// What a server was sent: each request's method and address, its headers and its body.
type Seen = Arc<Mutex<Vec<(String, HeaderMap, String)>>>;

/// A server that answers everything with "seen", and keeps it.
fn recording(seen: &Seen) -> Router {
    let seen = Arc::clone(seen);
    Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: String| async move {
            seen.lock().push((format!("{method} {uri}"), headers, body));
            "seen"
        },
    )
}

fn get(port: u16, trust: Trust) -> DirectRequest {
    DirectRequest {
        method: Method::GET,
        is_https: true,
        host: "127.0.0.1".to_string(),
        port,
        path: PATH.to_string(),
        headers: Vec::new(),
        body: None,
        trust,
        server_name: None,
        timeout: Duration::from_secs(20),
        connect_timeout: None,
        max_response_bytes: 1_000,
    }
}

/// Why a request that has to fail did.
async fn failure_of(request: DirectRequest) -> Result<DirectError, String> {
    match send(request).await {
        Ok(answer) => Err(format!("it was answered: {answer:?}")),
        Err(error) => Ok(error),
    }
}

/// Proxmox and OpenStack may have their name in the Common Name alone, which XCP-ng's collector and
/// agent never look at (#18645).
#[tokio::test]
async fn a_certificate_lists_a_name_or_has_it_in_its_common_name() -> Result<(), TestError> {
    let answer = "HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
    for case in cases()? {
        let kind = case.kind;
        let shows = Speaks::Tls13.server(&case.certificate, None)?;
        let server = Server::answering(shows, answer).await?;
        let ca = case.ca.pem()?;
        let ask = |trust| {
            send(DirectRequest {
                host: "localhost".to_string(),
                ..get(server.port(), trust)
            })
        };
        let taken = ask(Trust::Only(ca.clone())).await;
        assert_eq!(taken.is_ok(), case.refused.is_none(), "{kind}: {taken:?}");
        let listed = ask(Trust::Listed(ca)).await;
        let lists = kind == "its name in subjectAltName";
        assert_eq!(listed.is_ok(), lists, "{kind}: {listed:?}");
        if let (Ok(_), Err(error)) = (taken, listed) {
            assert_eq!(error.message, CERTIFICATE_NAMES_NO_ADDRESS, "{kind}");
            assert_eq!(error.code, Some("ERR_TLS_CERT_ALTNAME_INVALID"));
            assert!(!error.may_have_been_sent());
        }
    }
    Ok(())
}

/// A port of 127.0.0.1 nothing listens on.
async fn closed_port() -> io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    Ok(listener.local_addr()?.port())
}

#[tokio::test]
async fn a_request_arrives_as_it_was_built() -> TestResult {
    let seen = Seen::default();
    let (port, _) = serve_https(recording(&seen)).await?;
    let token = (
        "Authorization".to_string(),
        "PVEAPIToken=a@pam!b=c".to_string(),
    );
    let read = DirectRequest {
        path: "/api2/json/nodes/pve1/syslog?since=2025-01-31%2014%3A05&limit=10".to_string(),
        headers: vec![token.clone()],
        ..get(port, Trust::Anyone)
    };
    let answer = send(read.clone()).await?;
    assert_eq!(
        (answer.status, answer.reason.as_str(), answer.body.as_str()),
        (200, "OK", "seen")
    );
    for form in ["timeout=30", ""] {
        let change = DirectRequest {
            method: Method::POST,
            headers: vec![
                token.clone(),
                ("Content-Length".to_string(), form.len().to_string()),
            ],
            body: Some(form.to_string()),
            ..read.clone()
        };
        assert_eq!(send(change).await?.status, 200);
    }
    let seen = seen.lock();
    let lines: Vec<(&str, &str)> = seen
        .iter()
        .map(|(line, _, body)| (line.as_str(), body.as_str()))
        .collect();
    assert_eq!(
        lines,
        [
            (format!("GET {}", read.path).as_str(), ""),
            (format!("POST {}", read.path).as_str(), "timeout=30"),
            (format!("POST {}", read.path).as_str(), ""),
        ]
    );
    let host = format!("127.0.0.1:{port}");
    for ((_, headers, _), length) in seen.iter().zip([None, Some("10"), Some("0")]) {
        let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
        assert_eq!(header("authorization"), Some("PVEAPIToken=a@pam!b=c"));
        assert_eq!(header("host"), Some(host.as_str()));
        assert_eq!(header("content-length"), length);
    }
    // What a log may print of it has no header and no body.
    let shown = format!("{read:?}");
    assert!(
        shown.contains("syslog") && !shown.contains("PVEAPIToken"),
        "{shown}"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_whose_certificate_is_not_trusted_gets_no_request() -> TestResult {
    let seen = Seen::default();
    let (port, own) = serve_https(recording(&seen)).await?;
    let (_, others) = serve_https(Router::new()).await?;
    for trust in [Trust::Only(own.clone()), Trust::Anyone] {
        assert_eq!(send(get(port, trust)).await?.status, 200);
    }
    // Neither the authorities the agent trusts anywhere nor another server's made it.
    for trust in [
        Trust::Agent,
        Trust::Only(others),
        Trust::Only(String::new()),
    ] {
        let error = failure_of(get(port, trust)).await?;
        assert_eq!(error.kind, FailureKind::Tls, "{error:?}");
        assert!(error.code.is_some() && !error.may_have_been_sent());
    }
    // It has to list the name it is asked by.
    let other_name = DirectRequest {
        server_name: Some("pve1.example.com".to_string()),
        ..get(port, Trust::Only(own))
    };
    let error = failure_of(other_name).await?;
    assert_eq!(error.code, Some("ERR_TLS_CERT_ALTNAME_INVALID"));
    assert_eq!(seen.lock().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_redirect_and_a_status_of_the_servers_own_are_answers() -> TestResult {
    let (port, _) = serve_https(Router::new().fallback(|uri: Uri| async move {
        if uri.path() == PATH {
            let target = [(LOCATION, "https://sso.example.com/login")];
            return (StatusCode::FOUND, target).into_response();
        }
        let status = StatusCode::from_u16(595).unwrap_or_default();
        let mut response: Response = (status, "{\"data\":null}").into_response();
        let reason = ReasonPhrase::from_static(b"Connection refused (pve3)");
        response.extensions_mut().insert(reason);
        response
    }))
    .await?;
    let redirect = send(get(port, Trust::Anyone)).await?;
    assert_eq!((redirect.status, redirect.reason.as_str()), (302, "Found"));
    let target = "https://sso.example.com/login";
    assert_eq!(redirect.header("location"), Some(target));
    let refused = DirectRequest {
        path: "/api2/json/nodes/pve3/status".to_string(),
        ..get(port, Trust::Anyone)
    };
    let refused = send(refused).await?;
    assert_eq!(
        (
            refused.status,
            refused.reason.as_str(),
            refused.body.as_str()
        ),
        (595, "Connection refused (pve3)", "{\"data\":null}")
    );
    Ok(())
}

#[tokio::test]
async fn an_answer_is_read_up_to_its_cap() -> TestResult {
    let (port, _) = serve_https(Router::new().fallback(|| async { "a".repeat(300) })).await?;
    for (cap, length, truncated) in [(299, 299, true), (300, 300, false), (0, 0, true)] {
        let answer = send(DirectRequest {
            max_response_bytes: cap,
            ..get(port, Trust::Anyone)
        })
        .await?;
        assert_eq!((answer.body.len(), answer.truncated), (length, truncated));
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_does_not_answer_in_time_may_have_done_what_was_asked() -> TestResult {
    let never = Router::new().fallback(|| async { pending::<&'static str>().await });
    let (port, _) = serve_https(never).await?;
    let late = DirectRequest {
        timeout: Duration::from_secs(2),
        ..get(port, Trust::Anyone)
    };
    let error = failure_of(late).await?;
    assert_eq!(error.kind, FailureKind::Timeout);
    assert_eq!(error.message, "no answer within 2000ms");
    assert!(error.may_have_been_sent() && !error.is_unreachable());

    // One that closes the connection instead.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        let (mut connection, _) = listener.accept().await?;
        let mut received = vec![0; 1_024];
        let length = connection.read(&mut received).await?;
        received.truncate(length);
        Ok::<_, io::Error>(received)
    });
    let plain = DirectRequest {
        is_https: false,
        ..get(port, Trust::Anyone)
    };
    let error = failure_of(plain).await?;
    assert_eq!(
        (error.kind, error.code),
        (FailureKind::Reset, Some("ECONNRESET"))
    );
    assert!(error.may_have_been_sent());
    let received = String::from_utf8(server.await??)?;
    assert!(
        received.starts_with("GET /api2/json/version HTTP/1.1\r\n"),
        "{received}"
    );
    Ok(())
}

#[tokio::test]
async fn the_limit_of_the_connection_ends_with_the_handshake() -> TestResult {
    // The system takes the connection, and nobody ever answers the handshake.
    let silent = TcpListener::bind("127.0.0.1:0").await?;
    let started = Instant::now();
    let error = failure_of(DirectRequest {
        connect_timeout: Some(Duration::from_millis(200)),
        ..get(silent.local_addr()?.port(), Trust::Anyone)
    })
    .await?;
    assert_eq!(error.kind, FailureKind::ConnectTimeout);
    assert_eq!(error.message, "no connection within 200ms");
    assert!(error.is_unreachable() && !error.may_have_been_sent());
    assert!(started.elapsed() < Duration::from_secs(10));

    // An answer that takes longer than the connection may has the time of the whole call.
    let slow = Router::new().fallback(|| async {
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        "late"
    });
    let (port, _) = serve_https(slow).await?;
    let answer = send(DirectRequest {
        connect_timeout: Some(Duration::from_secs(2)),
        ..get(port, Trust::Anyone)
    })
    .await?;
    assert_eq!(answer.body, "late");
    Ok(())
}

#[tokio::test]
async fn a_port_that_is_closed_or_speaks_no_tls_never_got_the_request() -> TestResult {
    let error = failure_of(get(closed_port().await?, Trust::Anyone)).await?;
    assert_eq!(
        (error.kind, error.code),
        (FailureKind::Connect, Some("ECONNREFUSED"))
    );
    assert!(error.is_unreachable() && !error.may_have_been_sent());

    let seen = Seen::default();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let app = recording(&seen);
    tokio::spawn(async move { axum::serve(listener, app).await });
    let error = failure_of(get(port, Trust::Anyone)).await?;
    assert_eq!(error.kind, FailureKind::Tls);
    assert_eq!(seen.lock().len(), 0);
    // Asked without TLS, it answers.
    let plain = DirectRequest {
        is_https: false,
        ..get(port, Trust::Anyone)
    };
    assert_eq!(send(plain).await?.body, "seen");
    Ok(())
}
