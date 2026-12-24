//! A pinned request keeps why it failed, in Node's words for it (issue
//! #13958): a refused connection, a connection closed or reset before the
//! response, a body cut short or over the limit (with the response's status),
//! and a certificate refused as OpenSSL refuses it. `rejectUnauthorized:
//! false` takes any certificate, for the one request. The words expected are
//! those Node 26's VMRunner gave a sandbox script for the same server.

use axum::body::{to_bytes, Body};
use axum::{routing, Router};
use bytes::Bytes;
use http::{HeaderMap, Method, Request, StatusCode};
use ou_http_kit::{
    node_dial_order, node_tls_config, send_pinned_request, send_pinned_request_direct,
    unanswered_code, unanswered_reason, AllowlistEntry, BodyBudget, CertificateCheck,
    CertificateProblem, HttpClientError, PinnedRequest, PinnedRequestError, RetryConfig,
    SsrfPolicy, TlsOptions, TrustRoots, Unanswered,
};
use ou_runtime::{answer_memory, build_runtime_router, RuntimeState};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, Issuer, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Barrier, Notify};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const HOST: &str = "pinned.test";
const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// What a test server does once it has read a request.
#[derive(Debug, Clone, Copy)]
enum Answer {
    /// Writes these bytes, then closes the connection.
    Bytes(&'static [u8]),
    /// Writes these bytes, then resets the connection.
    BytesThenReset(&'static [u8]),
}

/// A server that ends with the test.
struct Server(JoinHandle<()>);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Reads a request's head, then answers as `answer` says.
async fn answer<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, answer: Answer) {
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(read) => request.extend_from_slice(&buffer[..read]),
        }
    }
    let (Answer::Bytes(bytes) | Answer::BytesThenReset(bytes)) = answer;
    let _ = stream.write_all(bytes).await;
    let _ = stream.flush().await;
    if matches!(answer, Answer::Bytes(_)) {
        let _ = stream.shutdown().await;
    }
}

/// A plain HTTP server on 127.0.0.1 answering every request as `how` says.
async fn http_server(how: Answer) -> Result<(u16, Server), std::io::Error> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            answer(&mut socket, how).await;
            if matches!(how, Answer::BytesThenReset(_)) {
                // Give the client the bytes before the reset discards them.
                tokio::time::sleep(Duration::from_millis(100)).await;
                let _ = socket.set_zero_linger();
            }
        }
    });
    Ok((port, Server(task)))
}

/// A port nothing listens on, on 127.0.0.1 and on ::1.
async fn closed_port() -> Result<u16, std::io::Error> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

/// A policy letting a request reach `HOST`, and the loopback addresses by
/// themselves.
fn policy() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: [HOST, "127.0.0.1", "127.0.0.2", "::1"]
            .iter()
            .filter_map(|entry| AllowlistEntry::parse(entry))
            .collect(),
        ..SsrfPolicy::default()
    }
}

fn retry(max_response_bytes: usize) -> RetryConfig {
    RetryConfig {
        max_attempts: 1,
        base_delay: Duration::ZERO,
        max_delay: Duration::ZERO,
        request_timeout: Duration::from_secs(10),
        max_response_bytes,
    }
}

/// Sends a GET of `url` to `ips`, checking certificates as `check` says.
async fn get(
    url: &str,
    ips: Vec<IpAddr>,
    check: CertificateCheck,
    max_response_bytes: usize,
) -> Result<Result<ou_http_kit::BoundedResponse, PinnedRequestError>, tokio::time::error::Elapsed> {
    let request = PinnedRequest {
        method: Method::GET,
        url,
        resolved_ips: ips,
        headers: HeaderMap::new(),
        body: None,
        certificate_check: check,
        tls_options: TlsOptions::default(),
    };
    tokio::time::timeout(
        Duration::from_secs(20),
        request.send_direct(&policy(), &retry(max_response_bytes)),
    )
    .await
}

/// The error a GET of `url` at `ips` failed with.
async fn failure(url: &str, ips: Vec<IpAddr>) -> Result<PinnedRequestError, String> {
    match get(url, ips, CertificateCheck::Required, 1024).await {
        Ok(Err(error)) => Ok(error),
        other => Err(format!("{url} did not fail: {other:?}")),
    }
}

#[tokio::test]
async fn a_refused_connection_names_each_address_as_node_dials_them() -> TestResult {
    let port = closed_port().await?;
    let v6 = IpAddr::V6(Ipv6Addr::LOCALHOST);
    let second = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
    for (url, ips, expected) in [
        (
            format!("http://127.0.0.1:{port}/"),
            vec![],
            format!("connect ECONNREFUSED 127.0.0.1:{port}"),
        ),
        (
            format!("http://[::1]:{port}/"),
            vec![],
            format!("connect ECONNREFUSED ::1:{port}"),
        ),
        (
            format!("http://{HOST}:{port}/"),
            vec![v6, LOCALHOST, v6],
            format!("connect ECONNREFUSED ::1:{port}; connect ECONNREFUSED 127.0.0.1:{port}"),
        ),
        (
            format!("http://{HOST}:{port}/"),
            vec![LOCALHOST, v6],
            format!("connect ECONNREFUSED 127.0.0.1:{port}; connect ECONNREFUSED ::1:{port}"),
        ),
        (
            format!("http://{HOST}:{port}/"),
            vec![second, LOCALHOST],
            format!("connect ECONNREFUSED 127.0.0.2:{port}; connect ECONNREFUSED 127.0.0.1:{port}"),
        ),
    ] {
        let error = failure(&url, ips).await?;
        assert!(
            matches!(
                error,
                PinnedRequestError::Unanswered {
                    reason: Unanswered::Refused(_),
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(error.to_string(), expected);
    }
    Ok(())
}

/// A client of the caller's own (the Runner's Kubernetes steps build theirs)
/// dials in Node's order, and its refused connection has Node's words too.
#[tokio::test]
async fn a_callers_own_client_dials_in_node_s_order_and_is_refused_in_node_s_words() -> TestResult {
    let port = closed_port().await?;
    let v6 = IpAddr::V6(Ipv6Addr::LOCALHOST);
    let second = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
    assert_eq!(
        node_dial_order(&[LOCALHOST, second, v6, LOCALHOST], port),
        vec![
            SocketAddr::new(LOCALHOST, port),
            SocketAddr::new(v6, port),
            SocketAddr::new(second, port),
        ]
    );

    let dialled = node_dial_order(&[LOCALHOST], port);
    let client = reqwest::Client::builder().no_proxy().build()?;
    let sent = client.get(format!("http://127.0.0.1:{port}/")).send();
    let error = match tokio::time::timeout(Duration::from_secs(20), sent).await? {
        Ok(response) => return Err(format!("a closed port answered {}", response.status()).into()),
        Err(error) => error,
    };
    let reason = unanswered_reason(&error, &dialled);
    assert!(matches!(reason, Unanswered::Refused(_)), "{reason:?}");
    assert_eq!(
        reason.to_string(),
        format!("connect ECONNREFUSED 127.0.0.1:{port}")
    );
    Ok(())
}

/// Why a request of a client of the caller's own got no response, as the code
/// Node gives it.
async fn code_of(client: &reqwest::Client, url: &str) -> Result<Option<String>, String> {
    let sent = tokio::time::timeout(Duration::from_secs(20), client.get(url).send());
    match sent.await.map_err(|err| err.to_string())? {
        Ok(response) => Err(format!("{url} answered {}", response.status())),
        Err(error) => Ok(unanswered_code(&error)),
    }
}

#[tokio::test]
async fn a_callers_own_client_s_failures_have_node_s_codes() -> TestResult {
    let closed = closed_port().await?;
    let (closing, _closing) = http_server(Answer::Bytes(b"")).await?;
    let (resetting, _resetting) = http_server(Answer::BytesThenReset(b"")).await?;
    let self_signed = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()])?;
    let (untrusted, _untrusted) = tls_server(
        vec![self_signed.cert.der().clone()],
        &self_signed.signing_key,
        &[&rustls::version::TLS13],
    )
    .await?;
    // Accepts connections, and never answers.
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let silent_port = silent.local_addr()?.port();

    let builder = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(1_500));
    let client = node_tls_config(CertificateCheck::Required)?
        .onto(builder)
        .build()?;
    for (url, code) in [
        (format!("http://127.0.0.1:{closed}/"), "ECONNREFUSED"),
        (format!("http://127.0.0.1:{closing}/"), "ECONNRESET"),
        (format!("http://127.0.0.1:{resetting}/"), "ECONNRESET"),
        (
            format!("https://127.0.0.1:{untrusted}/"),
            "DEPTH_ZERO_SELF_SIGNED_CERT",
        ),
        (format!("http://127.0.0.1:{silent_port}/"), "ECONNABORTED"),
    ] {
        assert_eq!(
            code_of(&client, &url).await?.as_deref(),
            Some(code),
            "{url}"
        );
    }
    // A name that resolves nowhere: gone, or the resolver does not answer here.
    let unresolved = code_of(&client, "http://no-such-name.invalid/").await?;
    assert!(
        matches!(
            unresolved.as_deref(),
            Some("ENOTFOUND" | "EAI_AGAIN" | "ECONNABORTED")
        ),
        "{unresolved:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_connection_closed_or_reset_before_the_response_is_worded_as_node_words_it() -> TestResult
{
    let (closing, _closing) = http_server(Answer::Bytes(b"")).await?;
    let (resetting, _resetting) = http_server(Answer::BytesThenReset(b"")).await?;
    let (garbling, _garbling) = http_server(Answer::Bytes(b"NOT HTTP AT ALL\r\n\r\n")).await?;

    let closed = failure(&format!("http://{HOST}:{closing}/"), vec![LOCALHOST]).await?;
    assert_eq!(closed.to_string(), "socket hang up");
    let reset = failure(&format!("http://{HOST}:{resetting}/"), vec![LOCALHOST]).await?;
    assert_eq!(reset.to_string(), "read ECONNRESET");

    // Node's words for a server answering bytes that are not HTTP (llhttp).
    let garbled = failure(&format!("http://{HOST}:{garbling}/"), vec![LOCALHOST]).await?;
    assert_eq!(
        garbled.to_string(),
        "Parse Error: Expected HTTP/, RTSP/ or ICE/"
    );
    Ok(())
}

#[tokio::test]
async fn a_body_cut_short_keeps_the_response_and_the_bytes_read() -> TestResult {
    let (closing, _closing) = http_server(Answer::Bytes(
        b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\nx-kept: yes\r\n\r\nabc",
    ))
    .await?;
    let (chunked, _chunked) = http_server(Answer::Bytes(
        b"HTTP/1.1 201 Created\r\ntransfer-encoding: chunked\r\n\r\n3\r\nabc\r\n",
    ))
    .await?;
    let (resetting, _resetting) = http_server(Answer::BytesThenReset(
        b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nabc",
    ))
    .await?;
    for (port, expected_status) in [
        (closing, StatusCode::OK),
        (chunked, StatusCode::CREATED),
        (resetting, StatusCode::OK),
    ] {
        let error = failure(&format!("http://{HOST}:{port}/"), vec![LOCALHOST]).await?;
        assert_eq!(error.to_string(), "aborted");
        let PinnedRequestError::Aborted {
            status,
            headers,
            received,
            ..
        } = error
        else {
            return Err(format!("not aborted: {error:?}").into());
        };
        assert_eq!((status, received), (expected_status, 3));
        assert_eq!(
            headers.get("x-kept").is_some(),
            port == closing,
            "{headers:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_body_over_the_limit_keeps_the_response_and_the_bytes_read() -> TestResult {
    let hundred = "x".repeat(100);
    let declared: &'static [u8] = Box::leak(
        format!("HTTP/1.1 500 Internal Server Error\r\ncontent-length: 100\r\n\r\n{hundred}")
            .into_bytes()
            .into_boxed_slice(),
    );
    let streamed: &'static [u8] = Box::leak(
        format!(
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n64\r\n{hundred}\r\n0\r\n\r\n"
        )
        .into_bytes()
        .into_boxed_slice(),
    );
    let (declaring, _declaring) = http_server(Answer::Bytes(declared)).await?;
    let (streaming, _streaming) = http_server(Answer::Bytes(streamed)).await?;

    // Refused by its Content-Length, before a byte of it is read.
    let error = get(
        &format!("http://{HOST}:{declaring}/"),
        vec![LOCALHOST],
        CertificateCheck::Required,
        10,
    )
    .await?;
    let Err(error) = error else {
        return Err("a body over the limit was taken".into());
    };
    assert_eq!(
        error.to_string(),
        "Remote response exceeded the allowed size."
    );
    assert!(
        matches!(
            error,
            PinnedRequestError::TooLarge {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                received: 0,
                max_bytes: 10,
                ..
            }
        ),
        "{error:?}"
    );

    // Refused once the bytes read pass the limit: those bytes were read.
    let error = get(
        &format!("http://{HOST}:{streaming}/"),
        vec![LOCALHOST],
        CertificateCheck::Required,
        10,
    )
    .await?;
    let Err(PinnedRequestError::TooLarge {
        status, received, ..
    }) = error
    else {
        return Err(format!("not too large: {error:?}").into());
    };
    assert_eq!(status, StatusCode::OK);
    assert!(received > 10, "{received}");

    // Within the limit, the body is the response's.
    let taken = get(
        &format!("http://{HOST}:{streaming}/"),
        vec![LOCALHOST],
        CertificateCheck::Required,
        100,
    )
    .await??;
    assert_eq!(taken.body, Bytes::from(hundred));
    Ok(())
}

#[tokio::test]
async fn an_answer_whose_values_take_too_much_memory_is_refused() -> TestResult {
    const MB: usize = 1024 * 1024;
    let records = format!("[{}0]", r#"{"a":1},"#.repeat(3 * MB / 8));
    let text = format!("[\"{}\"]", "a".repeat(records.len()));
    let served = |body: &str| {
        let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
        Answer::Bytes((head + body).leak().as_bytes())
    };
    let (records_port, _records) = http_server(served(&records)).await?;
    let (text_port, _text) = http_server(served(&text)).await?;
    let ask = |port: u16, max_bytes: usize| async move {
        let url = format!("http://{HOST}:{port}/");
        get(&url, vec![LOCALHOST], CertificateCheck::Required, max_bytes).await
    };

    let Err(error) = ask(records_port, 4 * MB).await? else {
        return Err("an answer of too many values was taken".into());
    };
    assert_eq!(
        error.to_string(),
        "The values of the answer take more than 256\u{a0}MB of memory, so it was not read."
    );
    let PinnedRequestError::TooManyValues {
        status, received, ..
    } = error
    else {
        return Err(format!("refused for something else: {error:?}").into());
    };
    assert_eq!((status, received), (StatusCode::OK, records.len()));

    // One text of that length is read, and so are the records where an answer may be longer.
    assert_eq!(ask(text_port, 4 * MB).await??.body.len(), text.len());
    let read = ask(records_port, 32 * MB).await??;
    assert_eq!(read.body.len(), records.len());

    let url = format!("http://{HOST}:{records_port}/");
    let (policy, retry) = (policy(), retry(4 * MB));
    let (ips, headers) = (vec![LOCALHOST], HeaderMap::new());
    let (proxied, direct) = tokio::join!(
        send_pinned_request(
            &policy,
            &retry,
            Method::GET,
            &url,
            ips.clone(),
            headers.clone(),
            None
        ),
        send_pinned_request_direct(&policy, &retry, Method::GET, &url, ips, headers, None),
    );
    for answered in [proxied, direct] {
        assert_eq!(
            answered.err().map(|error| error.to_string()).as_deref(),
            Some(
                "the values of the answer take more than 256\u{a0}MB of memory, so it was not read"
            )
        );
    }

    let request = || PinnedRequest {
        method: Method::GET,
        url: &url,
        resolved_ips: vec![LOCALHOST],
        headers: HeaderMap::new(),
        body: None,
        certificate_check: CertificateCheck::Required,
        tls_options: TlsOptions::default(),
    };
    assert!(matches!(
        request().send(&policy, &retry).await,
        Err(PinnedRequestError::TooManyValues { megabytes: 256, .. })
    ));
    // A script reads an answer within its own memory.
    let roots = TrustRoots::of_process();
    let read = request()
        .send_direct_trusting(&policy, &retry, &roots, None)
        .await?;
    assert_eq!(read.body.len(), records.len());
    Ok(())
}

/// Answers that share a budget are counted against it together, each piece as it arrives, as
/// Node's `HTTPResponseBodyReader` counts them.
#[tokio::test]
async fn answers_that_share_a_budget_are_counted_together() -> TestResult {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let url = format!("http://{HOST}:{}/", listener.local_addr()?.port());
    let go_on = Arc::new(Notify::new());
    let told = Arc::clone(&go_on);
    // Every answer holds a hundred bytes, and stops after ten until it is told to go on.
    let _server = Server(tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0; 1024];
            let _ = socket.read(&mut request).await;
            let start = b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n0123456789";
            let _ = socket.write_all(start).await;
            told.notified().await;
            let _ = socket.write_all(&[b'x'; 90]).await;
        }
    }));
    let ask = |budget: Arc<BodyBudget>| {
        let request = PinnedRequest {
            method: Method::GET,
            url: &url,
            resolved_ips: vec![LOCALHOST],
            headers: HeaderMap::new(),
            body: None,
            certificate_check: CertificateCheck::Required,
            tls_options: TlsOptions::default(),
        };
        async move {
            let roots = TrustRoots::of_process();
            request
                .send_direct_trusting(&policy(), &retry(1_000), &roots, Some(&budget))
                .await
        }
    };
    let started = |budget: Arc<BodyBudget>, left: usize| async move {
        while budget.left() > left {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };

    let budget = Arc::new(BodyBudget::new(260));
    let (taken, ()) = tokio::join!(ask(Arc::clone(&budget)), async {
        started(Arc::clone(&budget), 250).await;
        go_on.notify_one();
    });
    assert_eq!(taken?.body.len(), 100);
    assert_eq!(budget.left(), 160);

    // While the second is read, others leave less of the budget than its next piece holds: the
    // piece is not taken, and what is left stays for a smaller answer.
    let (refused, ()) = tokio::join!(ask(Arc::clone(&budget)), async {
        started(Arc::clone(&budget), 150).await;
        assert!(budget.take(100));
        go_on.notify_one();
    });
    let error = refused.err().ok_or("more than the budget was taken")?;
    assert_eq!(
        error.to_string(),
        "Remote response exceeded the allowed cumulative size."
    );
    assert!(
        matches!(error, PinnedRequestError::BudgetSpent { received: 10, .. }),
        "{error:?}"
    );
    assert_eq!(budget.left(), 50);

    // One larger than what is left when it comes is refused by its length, and costs nothing.
    let refused = ask(Arc::clone(&budget)).await;
    assert!(
        matches!(
            refused,
            Err(PinnedRequestError::TooLarge { received: 0, .. })
        ),
        "{refused:?}"
    );
    go_on.notify_one();
    assert_eq!(budget.left(), 50);

    // Once nothing is left, an answer is refused unread.
    budget.take_up_to(100);
    let refused = ask(Arc::clone(&budget)).await;
    assert!(
        matches!(
            refused,
            Err(PinnedRequestError::BudgetSpent { received: 0, .. })
        ),
        "{refused:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_older_senders_say_why_in_the_same_words() -> TestResult {
    let port = closed_port().await?;
    let (cutting, _cutting) = http_server(Answer::Bytes(
        b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nabc",
    ))
    .await?;
    let send = |url: String, direct: bool| async move {
        let ips = vec![LOCALHOST];
        let (headers, body) = (HeaderMap::new(), None::<Bytes>);
        let sent = match direct {
            true => {
                send_pinned_request_direct(
                    &policy(),
                    &retry(1024),
                    Method::GET,
                    &url,
                    ips,
                    headers,
                    body,
                )
                .await
            }
            false => {
                send_pinned_request(
                    &policy(),
                    &retry(1024),
                    Method::GET,
                    &url,
                    ips,
                    headers,
                    body,
                )
                .await
            }
        };
        sent.err().map(|error| error.to_string())
    };
    for direct in [true, false] {
        assert_eq!(
            send(format!("http://{HOST}:{port}/"), direct).await,
            Some(format!(
                "HTTP request failed: connect ECONNREFUSED 127.0.0.1:{port}"
            ))
        );
        assert_eq!(
            send(format!("http://{HOST}:{cutting}/"), direct).await,
            Some("HTTP request failed: aborted".to_string())
        );
        assert_eq!(
            send(format!("ftp://{HOST}:{port}/"), direct).await,
            Some("disallowed protocol 'ftp'".to_string())
        );
    }
    let refused: HttpClientError = PinnedRequestError::TooLarge {
        status: StatusCode::OK,
        headers: HeaderMap::new(),
        received: 0,
        max_bytes: 7,
    }
    .into();
    assert_eq!(
        refused.to_string(),
        "response exceeded maximum size of 7 bytes"
    );
    Ok(())
}

/// The address may hold a token, and whoever sends the request logs why it failed (#17626).
#[tokio::test]
async fn a_failure_never_names_the_address_it_was_sent_to() -> TestResult {
    let closed = closed_port().await?;
    let (cutting, _cutting) = http_server(Answer::Bytes(
        b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nabc",
    ))
    .await?;
    // Speaks no TLS, and says so before it reads a word.
    let plain = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let plain_port = plain.local_addr()?.port();
    let _plain = Server(tokio::spawn(async move {
        while let Ok((mut socket, _)) = plain.accept().await {
            let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            let _ = socket.read_to_end(&mut Vec::new()).await;
        }
    }));
    // Takes connections, and answers nothing.
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let retry = RetryConfig {
        request_timeout: Duration::from_secs(1),
        ..retry(1024)
    };
    let no_tls = match cfg!(feature = "openssl") {
        true => "does not speak TLS",
        false => "InvalidContentType",
    };
    for (scheme, port, why) in [
        ("http", closed, "ECONNREFUSED"),
        ("http", cutting, "aborted"),
        ("https", plain_port, no_tls),
        ("http", silent.local_addr()?.port(), "operation timed out"),
    ] {
        let url = format!("{scheme}://{HOST}:{port}/catch/1234?token=s3cr3t");
        let sent = send_pinned_request(
            &policy(),
            &retry,
            Method::POST,
            &url,
            vec![LOCALHOST],
            HeaderMap::new(),
            None,
        )
        .await;
        let Err(error) = sent else {
            return Err(format!("{scheme} on {port} did not fail").into());
        };
        let said = error.to_string();
        assert!(said.contains(why), "{said}");
        for text in [said, format!("{error:?}")] {
            assert!(
                !text.contains("s3cr3t") && !text.contains("/catch"),
                "{text}"
            );
        }
    }
    Ok(())
}

/// A certificate authority made for one test.
struct TestCa {
    issuer: CertifiedIssuer<'static, KeyPair>,
}

impl TestCa {
    fn root(name: &str) -> Result<Self, rcgen::Error> {
        Ok(Self {
            issuer: CertifiedIssuer::self_signed(ca_params(name)?, KeyPair::generate()?)?,
        })
    }

    /// A CA this one signed.
    fn intermediate(&self, name: &str) -> Result<Self, rcgen::Error> {
        Ok(Self {
            issuer: CertifiedIssuer::signed_by(
                ca_params(name)?,
                KeyPair::generate()?,
                &self.issuer,
            )?,
        })
    }

    fn der(&self) -> CertificateDer<'static> {
        self.issuer.der().clone()
    }

    /// A server certificate for `HOST` this CA signed, valid as `params` says.
    fn leaf(
        &self,
        params: CertificateParams,
    ) -> Result<(CertificateDer<'static>, KeyPair), rcgen::Error> {
        let key = KeyPair::generate()?;
        let issuer: &Issuer<'_, KeyPair> = &self.issuer;
        Ok((params.signed_by(&key, issuer)?.der().clone(), key))
    }
}

fn ca_params(name: &str) -> Result<CertificateParams, rcgen::Error> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    Ok(params)
}

fn leaf_params() -> Result<CertificateParams, rcgen::Error> {
    let mut params = CertificateParams::new(vec![HOST.to_string()])?;
    params.distinguished_name.push(DnType::CommonName, HOST);
    Ok(params)
}

/// An HTTPS server on 127.0.0.1 presenting `chain` with `key`, over the TLS
/// versions given, answering every request with `tls ok`.
async fn tls_server(
    chain: Vec<CertificateDer<'static>>,
    key: &KeyPair,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> Result<(u16, Server), Box<dyn std::error::Error + Send + Sync>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    serve_tls(config).await
}

/// An HTTPS server on 127.0.0.1 set up as `config` says, answering every
/// request with `tls ok`.
async fn serve_tls(
    config: rustls::ServerConfig,
) -> Result<(u16, Server), Box<dyn std::error::Error + Send + Sync>> {
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            if let Ok(mut stream) = acceptor.accept(socket).await {
                answer(
                    &mut stream,
                    Answer::Bytes(b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\ntls ok"),
                )
                .await;
            }
        }
    });
    Ok((port, Server(task)))
}

/// What a GET of the server presenting `chain` gets, checking certificates as
/// `check` says.
async fn tls_get(
    chain: Vec<CertificateDer<'static>>,
    key: &KeyPair,
    versions: &[&'static rustls::SupportedProtocolVersion],
    check: CertificateCheck,
) -> Result<Result<String, String>, Box<dyn std::error::Error + Send + Sync>> {
    let (port, _server) = tls_server(chain, key, versions).await?;
    let got = get(
        &format!("https://{HOST}:{port}/"),
        vec![LOCALHOST],
        check,
        1024,
    )
    .await?;
    Ok(match got {
        Ok(response) => Ok(String::from_utf8_lossy(&response.body).into_owned()),
        Err(error) => Err(error.to_string()),
    })
}

#[tokio::test]
async fn a_refused_certificate_is_worded_as_openssl_words_the_chain() -> TestResult {
    let root = TestCa::root("Test Root")?;
    let intermediate = root.intermediate("Test Intermediate")?;
    let (by_root, by_root_key) = root.leaf(leaf_params()?)?;
    let (by_intermediate, by_intermediate_key) = intermediate.leaf(leaf_params()?)?;
    let self_signed = rcgen::generate_simple_self_signed(vec![HOST.to_string()])?;
    let mut expired = leaf_params()?;
    expired.not_before = rcgen::date_time_ymd(2000, 1, 1);
    expired.not_after = rcgen::date_time_ymd(2001, 1, 1);
    let expired_key = KeyPair::generate()?;
    let expired = expired.self_signed(&expired_key)?;
    let mut early = leaf_params()?;
    early.not_before = rcgen::date_time_ymd(2999, 1, 1);
    early.not_after = rcgen::date_time_ymd(3000, 1, 1);
    let (early, early_key) = root.leaf(early)?;
    let tls13: &[&'static rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13];

    let cases = [
        (
            vec![self_signed.cert.der().clone()],
            &self_signed.signing_key,
            CertificateProblem::SelfSigned,
            "self-signed certificate; if the root CA is installed locally, try running Node.js with --use-system-ca",
        ),
        (
            vec![by_root.clone()],
            &by_root_key,
            CertificateProblem::FirstUnverified,
            "unable to verify the first certificate; if the root CA is installed locally, try running Node.js with --use-system-ca",
        ),
        (
            vec![by_root, root.der()],
            &by_root_key,
            CertificateProblem::SelfSignedInChain,
            "self-signed certificate in certificate chain",
        ),
        (
            vec![by_intermediate.clone(), intermediate.der(), root.der()],
            &by_intermediate_key,
            CertificateProblem::SelfSignedInChain,
            "self-signed certificate in certificate chain",
        ),
        (
            // Presented out of order, and with a certificate of no use.
            vec![by_intermediate.clone(), early.clone(), intermediate.der()],
            &by_intermediate_key,
            CertificateProblem::IssuerUnknown,
            "unable to get local issuer certificate",
        ),
        (
            vec![expired.der().clone()],
            &expired_key,
            CertificateProblem::Expired,
            "certificate has expired",
        ),
        (
            vec![early, root.der()],
            &early_key,
            CertificateProblem::NotYetValid,
            "certificate is not yet valid",
        ),
    ];
    for (chain, key, problem, words) in cases {
        assert_eq!(problem.to_string(), words);
        let got = tls_get(chain, key, tls13, CertificateCheck::Required).await?;
        assert_eq!(got, Err(words.to_string()));
    }
    Ok(())
}

#[tokio::test]
async fn a_certificate_that_is_none_is_refused_in_the_librarys_words() -> TestResult {
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let key = KeyPair::generate()?;
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let signing_key = provider.key_provider.load_private_key(key)?;
    let not_a_certificate = CertificateDer::from(vec![0x30, 0x03, 0x02, 0x01, 0x00]);
    let presented = rustls::sign::CertifiedKey::new(vec![not_a_certificate], signing_key);
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(rustls::sign::SingleCertAndKey::from(presented)));
    let (port, _server) = serve_tls(config).await?;
    let url = format!("https://{HOST}:{port}/");
    let got = get(&url, vec![LOCALHOST], CertificateCheck::Required, 1024).await?;
    let Err(PinnedRequestError::Unanswered { reason }) = got else {
        return Err("a certificate that is not one was not refused".into());
    };
    let (code, words) = match reason {
        Unanswered::Tls { code, words } => (code, words),
        Unanswered::Other(words) => (None, words),
        reason => return Err(format!("it was refused otherwise: {reason:?}").into()),
    };
    if cfg!(feature = "openssl") {
        assert_eq!(code.as_deref(), Some("ERR_SSL_ASN1_LIB"), "{words}");
        assert!(words.starts_with("TLS failed: "), "{words}");
    } else {
        assert_eq!(words, "invalid peer certificate: BadEncoding");
    }
    Ok(())
}

#[tokio::test]
async fn an_unchecked_request_takes_any_certificate_over_either_tls_version() -> TestResult {
    let self_signed = rcgen::generate_simple_self_signed(vec!["other.test".to_string()])?;
    let chain = vec![self_signed.cert.der().clone()];
    for version in [&rustls::version::TLS12, &rustls::version::TLS13] {
        let got = tls_get(
            chain.clone(),
            &self_signed.signing_key,
            &[version],
            CertificateCheck::Skipped,
        )
        .await?;
        assert_eq!(got, Ok("tls ok".to_string()));
    }

    // The check is the one request's: the next is checked again.
    let checked = tls_get(
        chain,
        &self_signed.signing_key,
        &[&rustls::version::TLS13],
        CertificateCheck::default(),
    )
    .await?;
    assert_eq!(checked, Err(CertificateProblem::SelfSigned.to_string()));
    Ok(())
}

#[tokio::test]
async fn an_unchecked_request_still_lands_only_where_the_checks_let_it() -> TestResult {
    let request = PinnedRequest {
        method: Method::GET,
        url: "https://10.0.0.1/",
        resolved_ips: vec![],
        headers: HeaderMap::new(),
        body: None,
        certificate_check: CertificateCheck::Skipped,
        tls_options: TlsOptions::default(),
    };
    let refused = request
        .send_direct(&SsrfPolicy::default(), &retry(1024))
        .await;
    assert!(
        matches!(refused, Err(PinnedRequestError::Ssrf(_))),
        "{refused:?}"
    );
    Ok(())
}

/// What is read from other servers for a request counts towards the memory that all requests share.
#[tokio::test]
async fn an_answer_is_not_read_for_a_request_while_others_hold_the_memory() -> TestResult {
    const MIB: usize = 1024 * 1024;
    let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", 6 * MIB);
    let answer = (head + &"a".repeat(6 * MIB)).leak().as_bytes();
    let (port, _server) = http_server(Answer::Bytes(answer)).await?;
    // Two requests hold all there is. The third reads once they do, and until it has they wait.
    let gates = [Arc::new(Barrier::new(3)), Arc::new(Barrier::new(3))];
    let hold = {
        let gates = gates.clone();
        move || async move {
            let is_held = answer_memory::hold(1_028 * MIB).is_ok();
            for gate in &gates {
                gate.wait().await;
            }
            is_held.to_string()
        }
    };
    let read = move || async move {
        let url = format!("http://{HOST}:{port}/");
        gates[0].wait().await;
        let read = get(&url, vec![LOCALHOST], CertificateCheck::Required, 8 * MIB).await;
        gates[1].wait().await;
        read.map_or_else(
            |late| late.to_string(),
            |read| read.map_or_else(|error| error.to_string(), |_| "read".to_string()),
        )
    };
    let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
    state.gate().open();
    let routes = Router::new()
        .route("/api/hold", routing::get(hold))
        .route("/api/read", routing::get(read));
    let app = build_runtime_router(state, routes);
    let ask = |path: &'static str| {
        let app = app.clone();
        async move {
            let answer = app.oneshot(Request::get(path).body(Body::empty())?).await?;
            let text = to_bytes(answer.into_body(), MIB).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(String::from_utf8(text.to_vec())?)
        }
    };
    let (first, second, third) = tokio::join!(ask("/api/hold"), ask("/api/hold"), ask("/api/read"));
    assert_eq!([first?, second?], ["true", "true"]);
    assert_eq!(
        third?,
        "OneUptime is answering many large requests right now. Try again in a moment."
    );
    Ok(())
}
