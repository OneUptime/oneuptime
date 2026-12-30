//! What a check that failed says of it, which goes to the monitor's page and log, and to the
//! incident and its email (issue #17153): the words of the Node probe, or words as plain. And how
//! often it was tried, and how long its phases took.

use super::*;
use crate::monitors::website_api::resolve_and_validate_ssrf_with_resolver;
use crate::test_support::{
    expired_localhost_leaf, localhost_leaf, self_signed_localhost_leaf, serve_https_with_cert,
    BoxError,
};
use crate::wire::RequestFailedPhase::{self, *};
use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::Redirect;
use flate2::{
    write::{DeflateEncoder, GzEncoder},
    Compression,
};
use std::io::Write;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const HTTP_CHECKS: [&str; 2] = ["Website", "API"];

const NOT_TLS: &str =
    "The server did not answer in TLS. The port may be one for plain HTTP or another protocol.";
const UNKNOWN_AUTHORITY: &str = "SSL Certificate Signed By Unknown Authority.";

/// A server that answers every connection with `answer`, whatever it is asked, and hangs up.
async fn answering(answer: impl Into<Vec<u8>>) -> std::io::Result<SocketAddr> {
    let answer = answer.into();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut connection, _)) = listener.accept().await {
            let _ = connection.read(&mut [0; 4096]).await;
            let _ = connection.write_all(&answer).await;
            let _ = connection.shutdown().await;
            // To close with something unread would be a reset.
            let _ = connection.read_to_end(&mut Vec::new()).await;
        }
    });
    Ok(address)
}

/// An answer of 200 whose body is `body`, sent with `headers`.
fn answer_of(headers: &str, body: &[u8]) -> Vec<u8> {
    [format!("HTTP/1.1 200 OK\r\n{headers}\r\n").as_bytes(), body].concat()
}

fn gzipped(text: &str) -> std::io::Result<Vec<u8>> {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
    gzip.write_all(text.as_bytes())?;
    gzip.finish()
}

/// A port nobody listens on.
fn closed_port() -> std::io::Result<SocketAddr> {
    std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()
}

/// A server for HTTPS with the certificate and key `leaf`.
async fn https(leaf: (Vec<u8>, PrivateKeyDer<'static>)) -> Result<SocketAddr, BoxError> {
    Ok(serve_https_with_cert(leaf.0, leaf.1, "{}").await?.0)
}

/// An executor whose probe trusts the certificates of `ca`.
fn trusting(ca: &TestCa) -> Result<MonitorExecutor, BoxError> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("trusted.pem");
    std::fs::write(&file, ca.pem())?;
    executor_with(&[("NODE_EXTRA_CA_CERTS", &file.display().to_string())])
}

#[tokio::test]
async fn a_request_that_failed_says_why_in_plain_words() -> TestResult {
    let ca = TestCa::new()?;
    let over_header_limit = "X-Shop: open\r\n".repeat(1050);
    let exec = executor()?;
    for kind in HTTP_CHECKS {
        // `openssl req -x509` makes a certificate of a CA, which is refused for that first.
        let (of_a_ca, server) = start_self_signed_tls().await?;
        let expired = https(expired_localhost_leaf(&ca)?).await?;
        let self_signed = https(self_signed_localhost_leaf()?).await?;
        let unknown = https(localhost_leaf(&ca)?).await?;
        let closed = closed_port()?;
        let plain = serve(Router::new()).await?;
        let not_gzip = answer_of(
            "Content-Encoding: gzip\r\nContent-Length: 9\r\n",
            b"not gzip!",
        );
        let cut = answer_of("Content-Length: 100\r\n", b"cut");
        let garbled = answer_of("Transfer-Encoding: chunked\r\n", b"zz\r\nup\r\n0\r\n\r\n");
        let huge = answer_of("Content-Length: 99999999999\r\n", b"");
        let rows: [(String, RequestFailedPhase, &str, &str); 14] = [
            (
                format!("https://{of_a_ca}/"),
                CertificateError,
                "SELF_SIGNED_CERT",
                "Self Signed Certificate.",
            ),
            (
                format!("https://{self_signed}/"),
                CertificateError,
                "SELF_SIGNED_CERT",
                "Self Signed Certificate.",
            ),
            (
                format!("https://{expired}/"),
                CertificateError,
                "CERT_HAS_EXPIRED",
                "SSL Certificate Expired.",
            ),
            (
                format!("https://{unknown}/"),
                CertificateError,
                "CERT_UNKNOWN_AUTHORITY",
                UNKNOWN_AUTHORITY,
            ),
            (
                format!("https://{plain}/"),
                TlsHandshake,
                "TLS_ERROR",
                NOT_TLS,
            ),
            (
                format!("https://{}/", answering("").await?),
                TcpConnection,
                "ECONNRESET",
                "The server closed the connection before the TLS handshake was done.",
            ),
            (
                format!("http://{closed}/"),
                TcpConnection,
                "ECONNREFUSED",
                "Connection Refused.",
            ),
            (
                format!("http://{}/", answering("").await?),
                TcpConnection,
                "ECONNRESET",
                "socket hang up",
            ),
            (
                format!("http://{}/", answering("220 mail.example.com ESMTP\r\n").await?),
                ServerResponse,
                "INVALID_HTTP_RESPONSE",
                "The server did not answer in HTTP/1.1. The port may be one for HTTPS or another protocol.",
            ),
            (
                format!("http://{}/", answering(answer_of(&over_header_limit, b"")).await?),
                ServerResponse,
                "INVALID_HTTP_RESPONSE",
                "The server's answer has more headers than the probe reads.",
            ),
            (
                format!("http://{}/", answering(garbled).await?),
                ServerResponse,
                "INVALID_HTTP_RESPONSE",
                "The server's answer is not valid HTTP/1.1.",
            ),
            (
                format!("http://{}/", answering(cut).await?),
                TcpConnection,
                "ECONNRESET",
                "The connection closed before the whole response arrived.",
            ),
            (
                format!("http://{}/", answering(not_gzip).await?),
                ServerResponse,
                "Z_DATA_ERROR",
                "The response could not be decompressed. It is not compressed as its Content-Encoding header says.",
            ),
            (
                format!("http://{}/", answering(huge).await?),
                ServerResponse,
                "RESPONSE_TOO_LARGE",
                "Remote response exceeded the allowed size.",
            ),
        ];
        for (url, phase, code, cause) in rows {
            let step = json!({ "monitorDestination": url, "useHeadRequest": false });
            let res = run_step(&exec, kind, step).await?;
            assert_eq!(res.failure_cause, cause, "{kind}");
            assert_eq!(res.is_online, Some(false), "{kind}: {cause}");
            assert_eq!(res.is_timeout, Some(false), "{kind}: {cause}");
            // Unanswered HTTP checks must omit response_time_in_ms (#21662).
            assert_eq!(res.response_time_in_ms, None, "{kind}: {cause}");
            let details = res.request_failed_details.ok_or("no details")?;
            assert_eq!(details.failed_phase, phase, "{cause}");
            assert_eq!(details.error_code.as_deref(), Some(code), "{cause}");
            // Neither the client's words, which name the URL, nor the number of an error.
            let said = serde_json::to_string(&details)?;
            for not_plain in [
                "error sending request",
                "error decoding",
                "os error",
                "http://",
            ] {
                assert!(!said.contains(not_plain), "{said}");
            }
            let attempts = res.probe_attempts.ok_or("no attempts")?;
            let said = attempts
                .iter()
                .map(|attempt| attempt.failure_cause.as_deref());
            assert!(said.eq([Some(cause)]), "{kind}: {cause}");
        }
        server.abort();
    }
    Ok(())
}

/// The words name what the certificate is for: a server often answers with that of another site.
#[tokio::test]
async fn a_certificate_for_another_name_says_so() -> TestResult {
    let ca = TestCa::new()?;
    let extensions =
        "basicConstraints=CA:FALSE\nsubjectAltName=DNS:shop.example.com,IP:192.0.2.7\n";
    let address = https(ca.issue("shop", "/CN=shop.example.com", extensions)?).await?;
    for kind in ["Website", "API", "SSL Certificate"] {
        let step = json!({ "monitorDestination": format!("https://{address}/") });
        let res = run_step(&trusting(&ca)?, kind, step).await?;
        assert_eq!(
            res.failure_cause,
            "Hostname/IP does not match certificate's altnames: IP: 127.0.0.1 is not in the cert's list: 192.0.2.7",
            "{kind}"
        );
    }
    Ok(())
}

/// The status is why a website is down. An API's check says it of its attempt only: what is wrong
/// with it is for the criteria to say.
#[tokio::test]
async fn an_error_status_is_why_a_website_failed() -> TestResult {
    let status = |Path(status): Path<u16>| async move {
        StatusCode::from_u16(status).map_err(|error| error.to_string())
    };
    let address = serve(Router::new().route("/{status}", get(status))).await?;
    let exec = executor()?;
    for (status, meaning) in [
        (400, "The request was malformed or invalid."),
        (401, "Authentication is required or has failed."),
        (403, "Access to the resource is forbidden."),
        (404, "The requested resource was not found."),
        (429, "This indicates a client-side error."),
        (503, "This indicates a server-side error."),
    ] {
        let step = json!({
            "monitorDestination": format!("http://{address}/{status}"),
            "useHeadRequest": false,
        });
        let website = run_step(&exec, "Website", step.clone()).await?;
        // It answered: only the criteria take the status for what it is.
        assert_eq!(website.is_online, Some(true));
        assert_eq!(website.response_code, Some(status));
        let cause = format!("Request failed with status code {status}");
        assert_eq!(website.failure_cause, cause);
        let details = website.request_failed_details.ok_or("no details")?;
        assert_eq!(details.failed_phase, ServerResponse);
        assert_eq!(details.error_code, Some(format!("HTTP_{status}")));
        assert_eq!(
            details.error_description,
            format!("Server responded with HTTP status {status}. {meaning}")
        );
        let attempts = website.probe_attempts.ok_or("no attempts")?;
        assert!(!attempts[0].is_online);
        assert_eq!(attempts[0].failure_cause, Some(cause));

        let api = run_step(&exec, "API", step).await?;
        assert_eq!(api.is_online, Some(true));
        assert_eq!(api.failure_cause, "");
        assert_eq!(api.request_failed_details, None);
        let attempts = api.probe_attempts.ok_or("no attempts")?;
        assert!(attempts[0].is_online);
        let returned = format!("Server returned {status}");
        assert_eq!(attempts[0].failure_cause, Some(returned));
    }
    Ok(())
}

#[tokio::test]
async fn a_check_that_ran_out_of_time_says_how_often_it_was_tried() -> TestResult {
    // It takes connections, and never answers.
    let silent = TcpListener::bind("127.0.0.1:0").await?;
    for kind in HTTP_CHECKS {
        let step = json!({
            "monitorDestination": format!("http://{}/", silent.local_addr()?),
            "useHeadRequest": false,
            "requestTimeoutInMs": 100,
            "retryCount": 1,
        });
        let res = run_step(&executor()?, kind, step).await?;
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(
            res.failure_cause,
            "Request was tried 2 times and it timed out."
        );
        let attempts = res.probe_attempts.ok_or("no attempts")?;
        let said = attempts.iter().map(|a| a.failure_cause.as_deref());
        assert!(said.eq([Some("Timeout Error."); 2]));
    }
    Ok(())
}

#[tokio::test]
async fn a_port_and_a_certificate_check_say_why_they_failed() -> TestResult {
    let ca = TestCa::new()?;
    let exec = executor()?;
    let closed = closed_port()?;
    for (address, is_online, cause) in [
        (closed, false, "Connection Refused."),
        (serve(Router::new()).await?, false, NOT_TLS),
        (
            https(expired_localhost_leaf(&ca)?).await?,
            true,
            "SSL Certificate Expired.",
        ),
        (
            https(self_signed_localhost_leaf()?).await?,
            true,
            "Self Signed Certificate.",
        ),
        (https(localhost_leaf(&ca)?).await?, true, UNKNOWN_AUTHORITY),
    ] {
        let step = json!({ "monitorDestination": format!("https://{address}") });
        let res = run_step(&exec, "SSL Certificate", step).await?;
        assert_eq!(res.failure_cause, cause);
        assert_eq!(res.is_online, Some(is_online), "{cause}");
    }
    let step = json!({
        "monitorDestination": closed.ip(),
        "monitorDestinationPort": closed.port(),
    });
    let res = run_step(&exec, "Port", step).await?;
    let refused = format!("Error: connect ECONNREFUSED {closed}");
    assert_eq!(res.failure_cause, refused);
    let details = res.request_failed_details.ok_or("no details")?;
    assert_eq!(details.error_code.as_deref(), Some("ECONNREFUSED"));
    assert_eq!(details.raw_error_message, Some(refused));
    Ok(())
}

/// Browsers show a compressed page that lacks its end, or has something after it. So did the
/// Node probe.
#[tokio::test]
async fn a_compressed_answer_is_read_without_its_end_and_with_more_after_it() -> TestResult {
    let whole = gzipped("all healthy")?;
    let headers = "Content-Encoding: gzip\r\nConnection: close\r\n";
    for body in [
        whole.clone(),
        whole[..whole.len() - 8].to_vec(),
        [whole.as_slice(), b"<!-- cached -->"].concat(),
    ] {
        let address = answering(answer_of(headers, &body)).await?;
        for kind in HTTP_CHECKS {
            let step = json!({
                "monitorDestination": format!("http://{address}/"),
                "useHeadRequest": false,
            });
            let res = run_step(&executor()?, kind, step).await?;
            assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
            assert_eq!(res.response_body, Some(json!("all healthy")));
        }
    }
    Ok(())
}

/// Trying again changes neither, and holds back the news of the outage.
#[tokio::test]
async fn a_redirect_loop_and_an_unknown_name_are_not_tried_again() -> TestResult {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    let circle = move || {
        count.fetch_add(1, Ordering::SeqCst);
        async { Redirect::temporary("/") }
    };
    let circle = serve(Router::new().route("/", get(circle))).await?;
    for (url, cause) in [
        (
            format!("http://{circle}/"),
            "Monitor target exceeded 10 redirects.",
        ),
        ("http://nowhere.invalid/".to_string(), "Cannot Find Host."),
    ] {
        let step = json!({
            "monitorDestination": url,
            "useHeadRequest": false,
            "retryCount": 3,
        });
        let res = run_step(&executor()?, "Website", step).await?;
        assert_eq!(res.failure_cause, cause);
        assert_eq!(res.total_attempts, Some(1), "{cause}");
        assert_eq!(res.probe_attempts.map(|tries| tries.len()), Some(1));
    }
    assert_eq!(asked.load(Ordering::SeqCst), 11);
    Ok(())
}

/// One lookup that failed is no outage.
#[tokio::test(start_paused = true)]
async fn a_name_is_looked_up_again_before_it_counts_as_unknown() {
    for (failures, is_found) in [(2, true), (3, false)] {
        let lookups = Arc::new(AtomicUsize::new(0));
        let resolver = AnsweringLate {
            failures,
            answer: [93, 184, 216, 34].into(),
            lookups: Arc::clone(&lookups),
        };
        let found = resolve_and_validate_ssrf_with_resolver(
            "http://shop.example.com/",
            &SsrfPolicy::default(),
            None,
            MONITOR_TARGET_LABEL,
            &resolver,
        )
        .await;
        assert_eq!(found.is_ok(), is_found);
        assert_eq!(lookups.load(Ordering::SeqCst), 3);
    }
}

/// The waterfall of a check, and the metrics of the connect and of the handshake.
#[tokio::test]
async fn the_phases_of_the_first_connection_are_timed() -> TestResult {
    const LATE: Duration = Duration::from_millis(100);
    let ca = TestCa::new()?;
    let (cert, key) = localhost_leaf(&ca)?;
    let tls = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert)], key)?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    // It is late to the handshake, and with its answer.
    let server = tokio::spawn(async move {
        let (connection, _) = listener.accept().await?;
        tokio::time::sleep(LATE).await;
        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let mut connection = acceptor.accept(connection).await?;
        let _ = connection.read(&mut [0; 4096]).await?;
        tokio::time::sleep(LATE).await;
        let answer = answer_of("Content-Length: 2\r\n", b"up");
        connection.write_all(&answer).await?;
        connection.shutdown().await
    });
    let step = json!({
        "monitorDestination": format!("https://{address}/"),
        "useHeadRequest": false,
    });
    let res = run_step(&trusting(&ca)?, "Website", step).await?;
    joined(server).await??;
    assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
    let timings = serde_json::to_value(res.http_timings)?;
    let phase = |name: &str| {
        timings[name]
            .as_f64()
            .ok_or(format!("no {name}: {timings}"))
    };
    let [connect, handshake] = [phase("tcpConnectInMs")?, phase("tlsHandshakeInMs")?];
    let [first_byte, download] = [phase("timeToFirstByteInMs")?, phase("downloadInMs")?];
    let late = LATE.as_secs_f64() * 1000.0;
    assert!(handshake >= late && first_byte >= late, "{timings}");
    // An address is not looked up.
    assert_eq!(timings.get("dnsLookupInMs"), None);
    // None of them holds the time of another.
    let all = connect + handshake + first_byte + download;
    let took = res.response_time_in_ms.ok_or("no time")?;
    assert!(all <= took + 0.1, "{all} of {took} ms: {timings}");

    // What a page redirects to is part of its download.
    let slow = || async {
        tokio::time::sleep(LATE).await;
        "up"
    };
    let pages = Router::new()
        .route("/", get(|| async { Redirect::temporary("/slow") }))
        .route("/slow", get(slow));
    let step = json!({
        "monitorDestination": format!("http://{}/", serve(pages).await?),
        "useHeadRequest": false,
    });
    let res = run_step(&executor()?, "Website", step).await?;
    let timings = res.http_timings.ok_or("no timings")?;
    assert!(timings
        .download_in_ms
        .is_some_and(|download| download >= late));
    assert_eq!(timings.tls_handshake_in_ms, None);
    Ok(())
}

/// What a server compresses with a coding the probe did not name, the probe cannot read.
#[tokio::test]
async fn an_answer_is_asked_for_in_the_codings_the_probe_reads() -> TestResult {
    let address = start_http_target().await?;
    let step = json!({ "monitorDestination": format!("http://{address}/echo") });
    let res = run_step(&executor()?, "API", step).await?;
    let echoed = answered(&res).ok_or("no body")?;
    let asked = echoed["headers"]["accept-encoding"]
        .as_str()
        .unwrap_or_default();
    let mut codings: Vec<&str> = asked.split(',').map(str::trim).collect();
    codings.sort_unstable();
    assert_eq!(codings, ["br", "deflate", "gzip"]);

    // JSON that begins with a byte order mark is JSON.
    let marked = || async { "\u{feff}{\"status\":\"ok\"}" };
    let address = serve(Router::new().route("/", get(marked))).await?;
    let step = json!({ "monitorDestination": format!("http://{address}/") });
    let res = run_step(&executor()?, "API", step).await?;
    assert_eq!(answered(&res), Some(json!({ "status": "ok" })));
    Ok(())
}

/// Regression test for #21664 and #21665: API monitors send `Content-Length: 0` on empty
/// POST/PUT/PATCH, clean header names/values (trim, strip CR/LF, accept numbers/booleans and
/// Latin-1 accents), and fail naming an invalid header token instead of silently dropping it.
#[tokio::test]
async fn api_monitor_cleans_headers_and_sends_content_length_zero() -> TestResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let seen = Arc::new(parking_lot::Mutex::new(Vec::<Vec<u8>>::new()));
    let seen_srv = Arc::clone(&seen);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let seen_req = Arc::clone(&seen_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = buf[..n].to_vec();
                let req_lower = String::from_utf8_lossy(&req).to_ascii_lowercase();
                seen_req.lock().push(req);
                let reply = if req_lower.starts_with("post ")
                    || req_lower.starts_with("put ")
                    || req_lower.starts_with("patch ")
                {
                    if req_lower.contains("\r\ncontent-length: 0\r\n") {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                            .as_slice()
                    } else {
                        b"HTTP/1.1 411 Length Required\r\nContent-Length: 3\r\nConnection: close\r\n\r\n411".as_slice()
                    }
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        .as_slice()
                };
                let _ = stream.write_all(reply).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let exec = executor()?;
    for method in ["POST", "PUT", "PATCH"] {
        let step = json!({
            "monitorDestination": format!("http://127.0.0.1:{port}/empty"),
            "requestType": method,
        });
        let res = run_step(&exec, "API", step).await?;
        assert_eq!(res.is_online, Some(true), "{method}: {}", res.failure_cause);
        assert_eq!(res.response_code, Some(200), "{method}");
    }

    let step = json!({
        "monitorDestination": format!("http://127.0.0.1:{port}/hdrs"),
        "requestType": "GET",
        "requestHeaders": {
            "Authorization": "Bearer abc\r\n",
            "  X-Sp  ": "v",
            "X-N": 5,
            "X-B": true,
            "X-U": "h\u{e9}"
        }
    });
    let res = run_step(&exec, "API", step).await?;
    assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
    let last_req = seen
        .lock()
        .last()
        .cloned()
        .ok_or("expected captured request")?;
    let last_latin1: String = last_req.iter().map(|&b| char::from(b)).collect();
    let last_lower = last_latin1.to_ascii_lowercase();
    assert!(
        last_lower.contains("authorization: bearer abc\r\n"),
        "{last_latin1}"
    );
    assert!(last_lower.contains("x-sp: v\r\n"), "{last_latin1}");
    assert!(last_lower.contains("x-n: 5\r\n"), "{last_latin1}");
    assert!(last_lower.contains("x-b: true\r\n"), "{last_latin1}");
    assert!(last_lower.contains("x-u: h\u{e9}\r\n"), "{last_latin1}");

    let bad_hdr_step = json!({
        "monitorDestination": format!("http://127.0.0.1:{port}/bad"),
        "requestType": "GET",
        "requestHeaders": { "bad name": "x" }
    });
    let bad_res = run_step(&exec, "API", bad_hdr_step).await?;
    assert_eq!(bad_res.is_online, Some(false));
    assert!(
        bad_res.failure_cause.contains("bad name"),
        "expected failure naming invalid header, got {}",
        bad_res.failure_cause
    );

    server.abort();
    Ok(())
}

/// Regression test for #21659: Website monitors using HEAD fall back to GET when a server
/// closes the socket or sends non-HTTP garbage on HEAD, while explicit API HEAD monitors and
/// unreachable ports (`ECONNREFUSED`) preserve the real failure.
#[tokio::test]
async fn website_head_transport_error_falls_back_to_get() -> TestResult {
    for head_reply in [b"".as_slice(), b"220 weird-firewall\r\n".as_slice()] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let methods = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let methods_srv = Arc::clone(&methods);
        let reply_bytes = head_reply.to_vec();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let methods_req = Arc::clone(&methods_srv);
                let reply_for_head = reply_bytes.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let line = String::from_utf8_lossy(&buf[..n]);
                    let method = line.split_whitespace().next().unwrap_or("").to_string();
                    methods_req.lock().push(method.clone());
                    if method == "HEAD" {
                        if !reply_for_head.is_empty() {
                            let _ = stream.write_all(&reply_for_head).await;
                        }
                    } else {
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                            )
                            .await;
                    }
                    let _ = stream.shutdown().await;
                });
            }
        });

        let exec = executor()?;
        let website = run_step(
            &exec,
            "Website",
            json!({ "monitorDestination": format!("http://{addr}/") }),
        )
        .await?;
        assert_eq!(website.is_online, Some(true), "{}", website.failure_cause);
        assert_eq!(website.response_code, Some(200));
        assert_eq!(website.response_body, Some(json!("ok")));
        assert_eq!(*methods.lock(), vec!["HEAD", "GET"]);

        // An API monitor explicitly configured with HEAD does NOT mask transport errors by switching to GET.
        methods.lock().clear();
        let api = run_step(
            &exec,
            "API",
            json!({
                "monitorDestination": format!("http://{addr}/"),
                "requestType": "HEAD",
            }),
        )
        .await?;
        assert_eq!(api.is_online, Some(false));
        assert_eq!(*methods.lock(), vec!["HEAD"]);

        server.abort();
    }
    Ok(())
}

/// Regression test for #21662: unanswered Website/API checks omit top-level
/// `response_time_in_ms` (leaving attempt timings intact), while HTTP error statuses keep it.
#[tokio::test]
async fn unanswered_http_checks_omit_response_time_while_error_statuses_keep_it() -> TestResult {
    let closed = closed_port()?;
    let silent = TcpListener::bind("127.0.0.1:0").await?;
    let err_srv =
        serve(Router::new().route("/", get(|| async { StatusCode::INTERNAL_SERVER_ERROR })))
            .await?;
    let exec = executor()?;

    for kind in HTTP_CHECKS {
        let refused = run_step(
            &exec,
            kind,
            json!({
                "monitorDestination": format!("http://{closed}/"),
                "useHeadRequest": false,
            }),
        )
        .await?;
        assert_eq!(refused.is_online, Some(false));
        assert_eq!(refused.response_code, None);
        assert_eq!(refused.response_time_in_ms, None, "{kind} refused");
        let attempts = refused.probe_attempts.ok_or("missing attempts")?;
        assert!(attempts[0].response_time_in_ms.is_some(), "{kind} attempt");

        let timed_out = run_step(
            &exec,
            kind,
            json!({
                "monitorDestination": format!("http://{}/", silent.local_addr()?),
                "useHeadRequest": false,
                "requestTimeoutInMs": 100,
                "retryCount": 0,
            }),
        )
        .await?;
        assert_eq!(timed_out.is_online, Some(false));
        assert_eq!(timed_out.is_timeout, Some(true));
        assert_eq!(timed_out.response_time_in_ms, None, "{kind} timeout");
        let attempts = timed_out.probe_attempts.ok_or("missing timeout attempts")?;
        assert!(attempts[0].response_time_in_ms.is_some());

        let http_500 = run_step(
            &exec,
            kind,
            json!({
                "monitorDestination": format!("http://{err_srv}/"),
                "useHeadRequest": false,
            }),
        )
        .await?;
        assert_eq!(http_500.response_code, Some(500));
        assert!(
            http_500.response_time_in_ms.is_some(),
            "{kind} 500 must keep response_time_in_ms"
        );
    }
    Ok(())
}

/// Regression test for #21666: Website and API monitors accept raw RFC 1951 deflate,
/// multi-member gzip, `Content-Encoding: GZIP` and `x-gzip`, >100 response headers (150),
/// and `HTTP/2.0 200 OK` over HTTP/1.1 connections.
#[tokio::test]
async fn http_monitor_handles_raw_deflate_multimember_gzip_case_headers_150_headers_and_http20_line(
) -> TestResult {
    let mut raw_enc = DeflateEncoder::new(Vec::new(), Compression::default());
    raw_enc.write_all(b"raw deflate body")?;
    let raw_deflate = raw_enc.finish()?;

    let gz_multi = [gzipped("one")?, gzipped("two")?].concat();
    let gz_single = gzipped("case ok")?;

    let mut one_fifty_headers = String::new();
    for i in 0..150 {
        one_fifty_headers.push_str(&format!("X-H-{i}: v{i}\r\n"));
    }
    one_fifty_headers.push_str("Content-Length: 7\r\nConnection: close\r\n");

    let cases: [(&str, Vec<u8>, &str); 6] = [
        (
            "raw deflate",
            answer_of(
                &format!(
                    "Content-Encoding: deflate\r\nContent-Length: {}\r\nConnection: close\r\n",
                    raw_deflate.len()
                ),
                &raw_deflate,
            ),
            "raw deflate body",
        ),
        (
            "multi-member gzip",
            answer_of(
                &format!(
                    "Content-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n",
                    gz_multi.len()
                ),
                &gz_multi,
            ),
            "onetwo",
        ),
        (
            "uppercase GZIP",
            answer_of(
                &format!(
                    "Content-Encoding: GZIP\r\nContent-Length: {}\r\nConnection: close\r\n",
                    gz_single.len()
                ),
                &gz_single,
            ),
            "case ok",
        ),
        (
            "x-gzip",
            answer_of(
                &format!(
                    "Content-Encoding: x-gzip\r\nContent-Length: {}\r\nConnection: close\r\n",
                    gz_single.len()
                ),
                &gz_single,
            ),
            "case ok",
        ),
        (
            "150 response headers",
            answer_of(&one_fifty_headers, b"headers"),
            "headers",
        ),
        (
            "HTTP/2.0 status line over HTTP/1.1",
            b"HTTP/2.0 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nh2txt".to_vec(),
            "h2txt",
        ),
    ];

    let exec = executor()?;
    for (label, raw_response, expected_body) in cases {
        let addr = answering(raw_response).await?;
        for kind in HTTP_CHECKS {
            let res = run_step(
                &exec,
                kind,
                json!({
                    "monitorDestination": format!("http://{addr}/"),
                    "useHeadRequest": false,
                }),
            )
            .await?;
            assert_eq!(
                res.is_online,
                Some(true),
                "{kind} ({label}): {}",
                res.failure_cause
            );
            assert_eq!(res.response_code, Some(200), "{kind} ({label})");
            assert_eq!(
                res.response_body,
                Some(json!(expected_body)),
                "{kind} ({label})"
            );
        }
    }
    Ok(())
}

/// Issue #21674: lowercase/whitespace-padded `requestType` on API monitors is sent in uppercase
/// HTTP method form, and DNSSEC steps with missing config or empty `domainName` fail with Node's
/// messages without querying the root zone.
#[tokio::test]
async fn api_step_uppercases_request_type_and_dnssec_rejects_missing_domain() -> Result<(), BoxError>
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let seen_methods: Arc<std::sync::Mutex<Vec<String>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_srv = Arc::clone(&seen_methods);
    tokio::spawn(async move {
        while let Ok((mut conn, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            if let Ok(n) = conn.read(&mut buf).await {
                if let Some(first_line) = String::from_utf8_lossy(&buf[..n]).lines().next() {
                    if let Some(verb) = first_line.split_whitespace().next() {
                        if let Ok(mut guard) = seen_srv.lock() {
                            guard.push(verb.to_string());
                        }
                        // Mimic strict Node/nginx servers: 400 if method is not uppercase.
                        let ok = verb.bytes().all(|b| !b.is_ascii_lowercase());
                        let reply = if ok && verb == "HEAD" {
                            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        } else if ok {
                            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        } else {
                            "HTTP/1.1 400 Bad Request\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad"
                        };
                        let _ = conn.write_all(reply.as_bytes()).await;
                    }
                }
            }
            let _ = conn.shutdown().await;
        }
    });

    let exec = executor()?;
    for (written, expected) in [
        ("post", "POST"),
        ("Post", "POST"),
        (" put ", "PUT"),
        ("patch", "PATCH"),
        ("delete", "DELETE"),
        ("get", "GET"),
        ("head", "HEAD"),
        ("options", "OPTIONS"),
    ] {
        let res = run_step(
            &exec,
            "API",
            json!({
                "monitorDestination": format!("http://{addr}/"),
                "requestType": written,
            }),
        )
        .await?;
        assert_eq!(res.is_online, Some(true), "requestType={written:?}");
        assert_eq!(res.response_code, Some(200), "requestType={written:?}");
        let last = seen_methods
            .lock()
            .ok()
            .and_then(|g| g.last().cloned())
            .unwrap_or_default();
        assert_eq!(last, expected, "wire method for requestType={written:?}");
    }

    // DNSSEC without dnssecMonitor config or with empty/blank domainName must leave `is_online`
    // as `None` and report Node's exact failureCause instead of validating the root zone.
    for (step, expected_cause) in [
        (json!({}), "DNSSEC configuration not specified"),
        (
            json!({ "dnssecMonitor": {} }),
            "DNSSEC domain name not specified",
        ),
        (
            json!({ "dnssecMonitor": { "domainName": "" } }),
            "DNSSEC domain name not specified",
        ),
        (
            json!({ "dnssecMonitor": { "domainName": "   " } }),
            "DNSSEC domain name not specified",
        ),
    ] {
        let res = run_step(&exec, "DNSSEC", step.clone()).await?;
        assert_eq!(res.is_online, None, "step={step}");
        assert!(res.dnssec_response.is_none(), "step={step}");
        assert_eq!(res.failure_cause, expected_cause, "step={step}");
    }
    Ok(())
}
