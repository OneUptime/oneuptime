//! The address check, as Node's tests held it (`AddressCheck.test.ts` under
//! `Types/InstallationHealth` and `Server/Utils/Network`): what each answer says
//! of the proxy and of each step, and the check itself through a proxy on this
//! machine. A stand-in for OneUptime answers what the check asks the way
//! OneUptime does: the readiness proof with how the request arrived, live
//! updates' WebSocket (engine.io's 400, code 3, for a request without its
//! Upgrade header), the bodies, counted, and over HTTPS a gRPC call. In front of
//! it, a stand-in for Nginx as people set it up: without the Upgrade lines, with
//! `client_max_body_size 1m`, with the host name changed. Nothing leaves this
//! machine.

use super::*;
use crate::address_check_findings::{
    address_check_findings, PROXY_BLOCKS_WEBSOCKET, PROXY_LIMITS_REQUEST_SIZE,
};
use crate::status_health::InstallationHealthLevel;
use http::{HeaderValue, Response};
use hyper::body::Incoming;
use hyper::service::service_fn;
use ou_config::setup::InstallKind;
use serde_json::json;
use std::convert::Infallible;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::TlsAcceptor;

/// How many addresses an X-Forwarded-For header holds: "a, b" is two. A header
/// that came more than once, as Node joins it, counts each (`countForwardedFor`).
fn count_forwarded_for(header: Option<&str>) -> u64 {
    let count = header
        .unwrap_or_default()
        .split(',')
        .filter(|entry| !entry.trim().is_empty())
        .count();
    u64::try_from(count).unwrap_or(u64::MAX)
}

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const PROOF: &str = "0123456789abcdef0123456789abcdef.abababababababababababababababababababababababababababababababab";

/// Nginx's own error page for a body over `client_max_body_size`.
const NGINX_413_PAGE: &str = "<html>\r\n<head><title>413 Request Entity Too Large</title></head>\r\n<body>\r\n<center><h1>413 Request Entity Too Large</h1></center>\r\n<hr><center>nginx/1.24.0</center>\r\n</body>\r\n</html>\r\n";

type Answer = Response<UnsyncBoxBody<Bytes, std::io::Error>>;

fn answer_of(status: StatusCode, headers: &[(&str, &str)], body: String) -> Answer {
    let mut answer = Response::new(
        Full::new(Bytes::from(body))
            .map_err(|never: Infallible| -> std::io::Error { match never {} })
            .boxed_unsync(),
    );
    *answer.status_mut() = status;
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            http::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            answer.headers_mut().insert(name, value);
        }
    }
    answer
}

/// One request a stand-in saw: its method, path and headers, and its body's size.
type SeenRequest = (String, String, BTreeMap<String, String>, Option<u64>);

/// What a stand-in saw.
#[derive(Debug, Clone, Default)]
struct Seen(Arc<Mutex<Vec<SeenRequest>>>);

impl Seen {
    fn paths(&self) -> Vec<String> {
        self.0
            .lock()
            .iter()
            .map(|(method, path, _, _)| format!("{method} {path}"))
            .collect()
    }

    fn received(&self) -> Vec<u64> {
        self.0
            .lock()
            .iter()
            .filter_map(|(_, _, _, received)| *received)
            .collect()
    }
}

/// What OneUptime answers, behind its own ingress: the host name without its
/// port, HTTPS as the connection or X-Forwarded-Proto says, and the addresses
/// X-Forwarded-For held once the ingress added the one it saw.
async fn answer_as_one_uptime(
    request: Request<Incoming>,
    is_tls: bool,
    seen: Seen,
) -> Result<Answer, Infallible> {
    let method = request.method().to_string();
    let path = request
        .uri()
        .path_and_query()
        .map(|path| path.as_str().to_string())
        .unwrap_or_default();
    let headers = headers_of(request.headers());
    let json_headers = [("content-type", "application/json"), ("server", "nginx")];
    if path == ADDRESS_CHECK_GRPC_PATH {
        seen.0.lock().push((method, path, headers, None));
        let mut trailers = HeaderMap::new();
        trailers.insert("grpc-status", HeaderValue::from_static("16"));
        let body = StreamBody::new(futures::stream::iter(vec![Ok::<_, std::io::Error>(
            Frame::trailers(trailers),
        )]))
        .boxed_unsync();
        let mut answer = Response::new(body);
        answer
            .headers_mut()
            .insert("content-type", HeaderValue::from_static("application/grpc"));
        return Ok(answer);
    }
    if method == "GET" && path == format!("{ADDRESS_CHECK_PROOF_PATH}{PROOF}") {
        let host = headers
            .get("host")
            .map(|host| {
                host.rsplit_once(':')
                    .map_or(host.as_str(), |(name, _)| name)
            })
            .unwrap_or_default()
            .to_string();
        let is_https =
            is_tls || headers.get("x-forwarded-proto").map(String::as_str) == Some("https");
        let forwarded = count_forwarded_for(headers.get("x-forwarded-for").map(String::as_str)) + 1;
        seen.0.lock().push((method, path, headers, None));
        let body = json!({
            "proof": PROOF,
            "request": {
                "host": host,
                "isHttps": is_https,
                "forwardedFor": forwarded,
                "proxyHeaders": [],
                "via": null,
            },
        });
        let mut extra = json_headers.to_vec();
        if is_tls {
            extra.push(("strict-transport-security", "max-age=31536000"));
        }
        return Ok(answer_of(StatusCode::OK, &extra, body.to_string()));
    }
    if method == "POST" && path == format!("{ADDRESS_CHECK_BODY_PATH}{PROOF}") {
        let mut received: u64 = 0;
        let mut body = request.into_body();
        while let Some(Ok(frame)) = body.frame().await {
            if let Some(data) = frame.data_ref() {
                received += u64::try_from(data.len()).unwrap_or(0);
            }
        }
        seen.0.lock().push((method, path, headers, Some(received)));
        let body = json!({ "proof": PROOF, "received": received });
        return Ok(answer_of(StatusCode::OK, &json_headers, body.to_string()));
    }
    if path == ADDRESS_CHECK_WEBSOCKET_PATH {
        let upgrade = headers.get("upgrade").cloned();
        seen.0.lock().push((method, path, headers, None));
        if upgrade.as_deref() == Some("websocket") {
            // A WebSocket request that reached OneUptime with its Upgrade header: switched.
            return Ok(answer_of(
                StatusCode::SWITCHING_PROTOCOLS,
                &[("upgrade", "websocket"), ("connection", "Upgrade")],
                String::new(),
            ));
        }
        // Live updates' WebSocket request without its Upgrade header: engine.io's answer.
        return Ok(answer_of(
            StatusCode::BAD_REQUEST,
            &json_headers,
            json!({ "code": 3, "message": "Bad request" }).to_string(),
        ));
    }
    seen.0.lock().push((method, path, headers, None));
    Ok(answer_of(
        StatusCode::NOT_FOUND,
        &[],
        "Not Found".to_string(),
    ))
}

/// Serves `handle` on 127.0.0.1, over TLS when `tls` is given; its port.
async fn serve<F, Fut>(tls: Option<TlsAcceptor>, handle: F) -> Result<u16, std::io::Error>
where
    F: Fn(Request<Incoming>, bool) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<Answer, Infallible>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let handle = handle.clone();
            let tls = tls.clone();
            tokio::spawn(async move {
                let builder = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
                match tls {
                    Some(acceptor) => {
                        let Ok(socket) = acceptor.accept(socket).await else {
                            return;
                        };
                        let service = service_fn(move |request| handle(request, true));
                        let _ = builder
                            .serve_connection_with_upgrades(TokioIo::new(socket), service)
                            .await;
                    }
                    None => {
                        let service = service_fn(move |request| handle(request, false));
                        let _ = builder
                            .serve_connection_with_upgrades(TokioIo::new(socket), service)
                            .await;
                    }
                }
            });
        }
    });
    Ok(port)
}

async fn start_one_uptime(tls: Option<TlsAcceptor>) -> Result<(u16, Seen), std::io::Error> {
    let seen = Seen::default();
    let kept = seen.clone();
    let port = serve(tls, move |request, is_tls| {
        answer_as_one_uptime(request, is_tls, kept.clone())
    })
    .await?;
    Ok((port, seen))
}

/// Nginx in front of OneUptime, as set up.
#[derive(Debug, Clone)]
struct NginxSetUp {
    /// `client_max_body_size`, in bytes.
    max_body_bytes: u64,
    /// `proxy_set_header Host`: another name than the one asked for.
    host: Option<String>,
}

/// Nginx as people set it up, without the Upgrade lines: it names itself with
/// its version, adds the visitor's address to X-Forwarded-For, refuses a body
/// over its limit with its own 413 page, and passes a WebSocket request on as
/// a plain one, as Nginx does.
async fn answer_as_nginx(
    request: Request<Incoming>,
    one_uptime: u16,
    set_up: NginxSetUp,
    seen: Seen,
) -> Result<Answer, Infallible> {
    let length = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    seen.0.lock().push((
        request.method().to_string(),
        request.uri().path().to_string(),
        headers_of(request.headers()),
        None,
    ));
    let nginx = [("server", "nginx/1.24.0"), ("content-type", "text/html")];
    if length > set_up.max_body_bytes {
        // Answered before the body is read.
        return Ok(answer_of(
            StatusCode::PAYLOAD_TOO_LARGE,
            &nginx,
            NGINX_413_PAGE.to_string(),
        ));
    }
    let (mut parts, body) = request.into_parts();
    // Nginx passes neither on unless told to.
    parts.headers.remove(header::UPGRADE);
    parts
        .headers
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    parts
        .headers
        .insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
    if let Some(host) = set_up.host.as_deref() {
        if let Ok(host) = HeaderValue::from_str(host) {
            parts.headers.insert(header::HOST, host);
        }
    }
    let Some(answer) = passed_on(Request::from_parts(parts, body), one_uptime).await else {
        return Ok(answer_of(StatusCode::BAD_GATEWAY, &nginx, String::new()));
    };
    let (mut parts, body) = answer.into_parts();
    parts
        .headers
        .insert(header::SERVER, HeaderValue::from_static("nginx/1.24.0"));
    Ok(Response::from_parts(
        parts,
        body.map_err(std::io::Error::other).boxed_unsync(),
    ))
}

/// What OneUptime answers to `request`, as a proxy in front of it gets it.
async fn passed_on(request: Request<Incoming>, one_uptime: u16) -> Option<Response<Incoming>> {
    let stream = TcpStream::connect(("127.0.0.1", one_uptime)).await.ok()?;
    let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
        .handshake::<_, Incoming>(TokioIo::new(stream))
        .await
        .ok()?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    sender.send_request(request).await.ok()
}

/// HAProxy as the guide sets it up: every request passed on as it came, with the
/// visitor's address in X-Forwarded-For, and every answer passed back as it came.
async fn answer_as_haproxy(
    mut request: Request<Incoming>,
    one_uptime: u16,
) -> Result<Answer, Infallible> {
    request
        .headers_mut()
        .insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
    Ok(match passed_on(request, one_uptime).await {
        Some(answer) => answer.map(|body| body.map_err(std::io::Error::other).boxed_unsync()),
        None => answer_of(StatusCode::BAD_GATEWAY, &[], String::new()),
    })
}

async fn start_nginx(one_uptime: u16, set_up: NginxSetUp) -> Result<(u16, Seen), std::io::Error> {
    let seen = Seen::default();
    let kept = seen.clone();
    let port = serve(None, move |request, _| {
        answer_as_nginx(request, one_uptime, set_up.clone(), kept.clone())
    })
    .await?;
    Ok((port, seen))
}

fn options_for(port: u16, is_https: bool) -> AddressCheckOptions {
    AddressCheckOptions {
        allow_loopback: true,
        step_timeout: Duration::from_secs(5),
        body_timeout: Duration::from_secs(20),
        ..AddressCheckOptions::new(
            is_https,
            &format!("127.0.0.1:{port}"),
            Arc::new(|_| PROOF.to_string()),
        )
    }
}

fn step_of(result: &AddressCheckResult, step: AddressCheckStep) -> AddressCheckStepResult {
    result
        .step(step)
        .cloned()
        .unwrap_or_else(|| AddressCheckStepResult::of(step, AddressCheckOutcome::NotChecked))
}

fn outcomes(
    result: &AddressCheckResult,
) -> Vec<(&'static str, &'static str, Option<&'static str>)> {
    result
        .steps
        .iter()
        .map(|step| {
            (
                step.step.as_str(),
                step.outcome.as_str(),
                step.reason.map(AddressCheckReason::as_str),
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Through what stands in front of OneUptime
// ---------------------------------------------------------------------------

/// Straight to OneUptime: the host name, a WebSocket, and bodies of 5 and 50 MB all get through.
#[tokio::test]
async fn straight_to_one_uptime_everything_gets_through() -> TestResult {
    let (port, seen) = start_one_uptime(None).await?;
    let result = run(&options_for(port, false)).await;

    assert_eq!(result.address, format!("http://127.0.0.1:{port}"));
    assert_eq!(
        outcomes(&result),
        vec![
            ("dns", "ok", None),
            ("reach", "ok", None),
            ("host", "ok", None),
            ("forwarded-proto", "not-checked", Some("not-https")),
            ("websocket", "ok", None),
            ("request-size", "ok", None),
            ("grpc", "not-checked", Some("not-https")),
            ("hsts", "not-checked", Some("not-https")),
        ]
    );
    assert_eq!(
        step_of(&result, AddressCheckStep::Dns).value.as_deref(),
        Some("127.0.0.1")
    );
    assert_eq!(
        step_of(&result, AddressCheckStep::Host).value.as_deref(),
        Some("127.0.0.1")
    );
    assert_eq!(
        step_of(&result, AddressCheckStep::WebSocket).status,
        Some(101)
    );
    assert_eq!(
        step_of(&result, AddressCheckStep::RequestSize).bytes,
        Some(50_000_000)
    );
    // OneUptime's own ingress names no proxy: a bare "nginx", one address in X-Forwarded-For.
    assert_eq!(result.proxy, None);
    assert_eq!(result.server.as_deref(), Some("nginx"));
    assert_eq!(result.forwarded_for_count, Some(1));
    // Both bodies reached OneUptime, which kept none of them.
    assert_eq!(seen.received(), vec![5_000_000, 50_000_000]);
    assert!(address_check_findings(Some(&result), InstallKind::DockerCompose).is_empty());
    Ok(())
}

/// A proxy that passes every answer back as it came, and with it the bare "nginx" OneUptime's
/// ingress says, names itself nowhere: everything gets through, and it is not taken for Nginx.
#[tokio::test]
async fn a_proxy_that_leaves_the_answers_as_they_are_is_not_taken_for_nginx() -> TestResult {
    let (one_uptime, _) = start_one_uptime(None).await?;
    let port = serve(None, move |request, _| {
        answer_as_haproxy(request, one_uptime)
    })
    .await?;
    let result = run(&options_for(port, false)).await;
    assert_eq!(result.server.as_deref(), Some("nginx"));
    assert_eq!(result.forwarded_for_count, Some(2));
    assert_eq!(result.proxy, None);
    assert_eq!(
        step_of(&result, AddressCheckStep::WebSocket).status,
        Some(101)
    );
    assert_eq!(
        step_of(&result, AddressCheckStep::RequestSize).bytes,
        Some(50_000_000)
    );
    assert!(address_check_findings(Some(&result), InstallKind::DockerCompose).is_empty());
    Ok(())
}

/// Nginx without the Upgrade lines and with `client_max_body_size 1m`: WebSockets do not get
/// through, the 5 MB body is refused, and the fixes are Nginx's - without sending 50 MB.
#[tokio::test]
async fn nginx_without_the_upgrade_lines_and_a_small_body_limit_is_named_with_its_fixes(
) -> TestResult {
    let (one_uptime, behind) = start_one_uptime(None).await?;
    let (port, nginx) = start_nginx(
        one_uptime,
        NginxSetUp {
            max_body_bytes: 1_000_000,
            host: None,
        },
    )
    .await?;
    let result = run(&options_for(port, false)).await;

    let web_socket = step_of(&result, AddressCheckStep::WebSocket);
    assert_eq!(web_socket.outcome, AddressCheckOutcome::Failed);
    assert_eq!(web_socket.reason, Some(AddressCheckReason::UpgradeDropped));
    assert_eq!(web_socket.status, Some(400));
    let size = step_of(&result, AddressCheckStep::RequestSize);
    assert_eq!(size.outcome, AddressCheckOutcome::Failed);
    assert_eq!(size.reason, Some(AddressCheckReason::TooLarge));
    assert_eq!(size.status, Some(413));
    assert_eq!(size.bytes, Some(5_000_000));
    assert_eq!(
        step_of(&result, AddressCheckStep::Host).outcome,
        AddressCheckOutcome::Ok
    );
    assert_eq!(result.proxy, Some(AddressCheckProxy::Nginx));
    assert_eq!(result.forwarded_for_count, Some(2));
    // The 50 MB body was never sent: the 5 MB one was refused, and never reached OneUptime.
    assert_eq!(behind.received(), Vec::<u64>::new());
    let body_requests = nginx
        .paths()
        .into_iter()
        .filter(|path| path.starts_with("POST "))
        .count();
    assert_eq!(body_requests, 1, "{:?}", nginx.paths());
    // The WebSocket request reached OneUptime without its Upgrade header.
    assert!(behind
        .0
        .lock()
        .iter()
        .any(|(_, path, headers, _)| path == ADDRESS_CHECK_WEBSOCKET_PATH
            && !headers.contains_key("upgrade")));

    let findings = address_check_findings(Some(&result), InstallKind::DockerCompose);
    let ids: Vec<&str> = findings.iter().map(|finding| finding.id.as_str()).collect();
    assert_eq!(ids, vec![PROXY_BLOCKS_WEBSOCKET, PROXY_LIMITS_REQUEST_SIZE]);
    assert_eq!(
        findings[0].fix_sentence.as_deref(),
        Some("In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection \"upgrade\"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx.")
    );
    assert_eq!(findings[1].level, InstallationHealthLevel::Fix);
    assert_eq!(
        findings[1].fix_sentence.as_deref(),
        Some("In Nginx, set client_max_body_size 50M; in the server block that passes requests on to OneUptime, then reload Nginx.")
    );
    Ok(())
}

/// A proxy that changes the host name: said, and nothing more asked of it, since OneUptime
/// routes that name elsewhere.
#[tokio::test]
async fn a_proxy_that_changes_the_host_name_is_said_and_nothing_more_is_asked() -> TestResult {
    let (one_uptime, behind) = start_one_uptime(None).await?;
    let (port, _) = start_nginx(
        one_uptime,
        NginxSetUp {
            max_body_bytes: 50_000_000,
            host: Some("internal.example.com".to_string()),
        },
    )
    .await?;
    let result = run(&options_for(port, false)).await;

    let host = step_of(&result, AddressCheckStep::Host);
    assert_eq!(host.outcome, AddressCheckOutcome::Failed);
    assert_eq!(host.value.as_deref(), Some("internal.example.com"));
    for step in [
        AddressCheckStep::WebSocket,
        AddressCheckStep::RequestSize,
        AddressCheckStep::Grpc,
    ] {
        let made = step_of(&result, step);
        assert_eq!(made.outcome, AddressCheckOutcome::NotChecked, "{made:?}");
        assert_eq!(
            made.reason,
            Some(AddressCheckReason::HostRewritten),
            "{made:?}"
        );
    }
    assert_eq!(result.proxy, Some(AddressCheckProxy::Nginx));
    // Only the proof was asked.
    assert_eq!(
        behind.paths(),
        vec![format!("GET {ADDRESS_CHECK_PROOF_PATH}{PROOF}")]
    );
    Ok(())
}

/// An address that is not this OneUptime, or that nothing answers, is not checked, and
/// nothing failed but reaching it.
#[tokio::test]
async fn an_address_that_is_not_this_one_uptime_or_answers_nothing_is_not_checked() -> TestResult {
    // Something else: it answers the proof with a page of its own.
    let other = serve(None, |_request, _| async {
        Ok::<_, Infallible>(answer_of(
            StatusCode::NOT_FOUND,
            &[("server", "caddy")],
            "Not Found".to_string(),
        ))
    })
    .await?;
    let result = run(&options_for(other, false)).await;
    let reach = step_of(&result, AddressCheckStep::Reach);
    assert_eq!(reach.outcome, AddressCheckOutcome::Failed);
    assert_eq!(reach.reason, Some(AddressCheckReason::NotPassedOn));
    assert_eq!(reach.status, Some(404));
    assert_eq!(result.proxy, Some(AddressCheckProxy::Caddy));
    for step in &result.steps[2..] {
        assert_eq!(step.outcome, AddressCheckOutcome::NotChecked, "{step:?}");
        assert_eq!(
            step.reason,
            Some(AddressCheckReason::Unreachable),
            "{step:?}"
        );
    }

    // Nothing: a port nothing listens on any more.
    let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
    let result = run(&options_for(closed, false)).await;
    let reach = step_of(&result, AddressCheckStep::Reach);
    assert_eq!(reach.outcome, AddressCheckOutcome::NotChecked);
    assert_eq!(reach.reason, Some(AddressCheckReason::NoAnswer));
    assert_eq!(reach.error.as_deref(), Some("ECONNREFUSED"));
    assert!(address_check_findings(Some(&result), InstallKind::Unknown).is_empty());
    Ok(())
}

/// #20879: a name that nobody finds any more between two steps was "Error".
#[tokio::test]
async fn a_name_that_is_found_no_more_is_told_as_the_first_step_tells_it() -> TestResult {
    let target = target_of(false, "no-such-host.invalid").ok_or("no address")?;
    let ask = Ask {
        method: Method::GET,
        path: "/".to_string(),
        timeout: Duration::from_secs(20),
        headers: Vec::new(),
        body_bytes: None,
    };
    let error = send(&target, ask).await.error;
    // A machine without a name server gets no answer about it.
    let code = error.as_deref();
    assert!(matches!(code, Some("ENOTFOUND" | "EAI_AGAIN")), "{error:?}");
    Ok(())
}

/// A HOST of this server's own is never asked.
#[tokio::test]
async fn a_host_of_this_server_s_own_is_never_asked() {
    for host in [
        "localhost",
        "localhost:3000",
        "127.0.0.1",
        "app.localhost",
        "[::1]",
        "",
    ] {
        let result = run(&AddressCheckOptions::new(
            true,
            host,
            Arc::new(|_| PROOF.to_string()),
        ))
        .await;
        assert_eq!(result.steps.len(), AddressCheckStep::ALL.len(), "{host}");
        assert!(
            result.steps.iter().all(|step| {
                step.outcome == AddressCheckOutcome::NotChecked
                    && step.reason == Some(AddressCheckReason::LoopbackHost)
            }),
            "{host}: {result:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// OTLP over gRPC, over HTTPS
// ---------------------------------------------------------------------------

fn tls_acceptor(alpn: &[&[u8]]) -> Result<TlsAcceptor, Box<dyn std::error::Error + Send + Sync>> {
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])?;
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
    let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
    let mut config = tokio_rustls::rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)?;
    config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// An address that speaks HTTP/2 and passes gRPC on gets OneUptime's gRPC answer; over
/// HTTPS, the scheme it arrived with and HSTS are read too.
#[tokio::test]
async fn an_address_that_speaks_http2_and_passes_grpc_on_gets_one_uptime_s_grpc_answer(
) -> TestResult {
    let (port, seen) = start_one_uptime(Some(tls_acceptor(&[b"h2", b"http/1.1"])?)).await?;
    let result = run(&options_for(port, true)).await;

    assert_eq!(result.address, format!("https://127.0.0.1:{port}"));
    let grpc = step_of(&result, AddressCheckStep::Grpc);
    assert_eq!(grpc.outcome, AddressCheckOutcome::Ok, "{result:?}");
    assert_eq!(grpc.status, Some(200));
    assert_eq!(
        step_of(&result, AddressCheckStep::ForwardedProto).outcome,
        AddressCheckOutcome::Ok
    );
    let hsts = step_of(&result, AddressCheckStep::Hsts);
    assert_eq!(hsts.outcome, AddressCheckOutcome::Ok);
    assert_eq!(hsts.value.as_deref(), Some("max-age=31536000"));
    assert!(seen
        .paths()
        .contains(&format!("POST {ADDRESS_CHECK_GRPC_PATH}")));
    Ok(())
}

/// An address that speaks no HTTP/2 carries no OTLP over gRPC: said, never as something to fix.
#[tokio::test]
async fn an_address_that_speaks_no_http2_carries_no_otlp_over_grpc() -> TestResult {
    let (port, _) = start_one_uptime(Some(tls_acceptor(&[b"http/1.1"])?)).await?;
    let result = run(&options_for(port, true)).await;

    let grpc = step_of(&result, AddressCheckStep::Grpc);
    assert_eq!(grpc.outcome, AddressCheckOutcome::Info, "{result:?}");
    assert_eq!(grpc.reason, Some(AddressCheckReason::NoHttp2));
    assert_eq!(grpc.value.as_deref(), Some("http/1.1"));
    let findings = address_check_findings(Some(&result), InstallKind::DockerCompose);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].level, InstallationHealthLevel::Info);
    assert_eq!(
        findings[0].sentence,
        format!("https://127.0.0.1:{port} does not speak HTTP/2, so OpenTelemetry exporters cannot send OTLP over gRPC there. OTLP over HTTP at /otlp works.")
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// What each answer says
// ---------------------------------------------------------------------------

fn answered(status: u16, headers: &[(&str, &str)], body: &str) -> AddressCheckAnswer {
    AddressCheckAnswer {
        status: Some(status),
        headers: headers
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        body: body.to_string(),
        ..AddressCheckAnswer::default()
    }
}

fn proxy_of(
    answers: &[AddressCheckAnswer],
    proxy_headers: &[&str],
    via: Option<&str>,
) -> Option<AddressCheckProxy> {
    let proxy_headers: Vec<String> = proxy_headers.iter().map(|name| name.to_string()).collect();
    get_proxy(&AddressCheckProxySigns {
        answers: answers.iter().map(Some).collect(),
        proxy_headers: &proxy_headers,
        via,
    })
}

#[test]
fn the_proxy_is_named_by_its_answers_and_the_headers_a_request_arrived_with() {
    use AddressCheckProxy::{
        Apache, AwsLoadBalancer, Caddy, Cloudflare, Envoy, GoogleLoadBalancer, HaProxy,
        IngressNginx, Nginx, Traefik,
    };
    type Case = (
        AddressCheckAnswer,
        &'static [&'static str],
        Option<&'static str>,
        Option<AddressCheckProxy>,
    );
    let ok = |server: &str| answered(200, &[("server", server)], "");
    // Each with the ingress's own Server header, where the proxy leaves it.
    let cases: Vec<Case> = vec![
        (ok("cloudflare"), &[], None, Some(Cloudflare)),
        (
            answered(200, &[("cf-ray", "8a1")], ""),
            &[],
            None,
            Some(Cloudflare),
        ),
        (ok("nginx"), &["cf-connecting-ip"], None, Some(Cloudflare)),
        (ok("awselb/2.0"), &[], None, Some(AwsLoadBalancer)),
        (
            ok("nginx"),
            &["x-amzn-trace-id"],
            None,
            Some(AwsLoadBalancer),
        ),
        (
            ok("nginx"),
            &[],
            Some("1.1 google"),
            Some(GoogleLoadBalancer),
        ),
        (ok("nginx"), &[], Some("1.1 googlebot-proxy"), None),
        (ok("nginx"), &["x-scheme"], None, Some(IngressNginx)),
        (ok("Caddy"), &[], None, Some(Caddy)),
        (ok("nginx"), &[], Some("1.1 Caddy"), Some(Caddy)),
        (
            answered(200, &[("server", "nginx"), ("via", "2.0 Caddy")], ""),
            &[],
            None,
            Some(Caddy),
        ),
        (ok("nginx"), &[], Some("1.1 caddyshack"), None),
        (
            ok("nginx"),
            &["x-forwarded-server", "x-forwarded-port"],
            None,
            Some(Traefik),
        ),
        (ok("nginx"), &["x-forwarded-server"], None, Some(Apache)),
        (ok("envoy"), &[], None, Some(Envoy)),
        (ok("HAProxy"), &[], None, Some(HaProxy)),
        (ok("nginx/1.24.0"), &[], None, Some(Nginx)),
        (ok("openresty"), &[], None, Some(Nginx)),
        (ok("openresty/1.25.3.1"), &[], None, Some(Nginx)),
    ];
    for (answer, proxy_headers, via, named) in cases {
        let said = format!("{:?} {proxy_headers:?} {via:?}", answer.headers);
        assert_eq!(proxy_of(&[answer], proxy_headers, via), named, "{said}");
    }
    assert_eq!(proxy_of(&[], &[], None), None);
}

/// OneUptime's ingress says a bare "nginx" in every answer that passed it, its own refusals among
/// them, and takes every body the check sends: one refused as too large was refused before it.
#[test]
fn a_bare_nginx_is_a_proxy_in_front_only_where_it_refused_a_body() {
    let nginx = [("server", "nginx")];
    let page = |name: &str| format!("<hr><center>{name}</center>\r\n</body>");
    for (answer, named) in [
        (answered(200, &nginx, ""), false),
        (
            answered(400, &nginx, r#"{"code":3,"message":"Bad request"}"#),
            false,
        ),
        (answered(502, &nginx, &page("nginx")), false),
        (answered(413, &nginx, &page("nginx")), true),
        // Its Server header taken off, or written by another hand.
        (answered(413, &[], &page("nginx")), true),
        (
            answered(413, &[("server", "web")], &page("openresty")),
            true,
        ),
        (answered(413, &[], "Payload Too Large"), false),
    ] {
        let said = format!("{answer:?}");
        // Beside the answer that reached OneUptime, as the check hands them over.
        let proxy = proxy_of(&[answered(200, &nginx, ""), answer], &[], None);
        assert_eq!(proxy, named.then_some(AddressCheckProxy::Nginx), "{said}");
    }
}

#[test]
fn a_web_socket_request_is_switched_or_says_who_answered_it() {
    assert_eq!(
        web_socket_step(&answered(101, &[], "")).outcome,
        AddressCheckOutcome::Ok
    );
    let dropped = web_socket_step(&answered(400, &[], r#"{"code":3,"message":"Bad request"}"#));
    assert_eq!(dropped.reason, Some(AddressCheckReason::UpgradeDropped));
    assert_eq!(
        web_socket_step(&answered(400, &[], r#"{"code" : 3 }"#)).reason,
        Some(AddressCheckReason::UpgradeDropped)
    );
    assert_eq!(
        web_socket_step(&answered(400, &[], r#"{"code":30}"#)).reason,
        Some(AddressCheckReason::NotPassedOn)
    );
    let refused = web_socket_step(&answered(403, &[], "Forbidden"));
    assert_eq!(
        (refused.outcome, refused.reason, refused.status),
        (
            AddressCheckOutcome::Failed,
            Some(AddressCheckReason::NotPassedOn),
            Some(403)
        )
    );
    let timed_out = web_socket_step(&AddressCheckAnswer::none("ETIMEDOUT"));
    assert_eq!(
        (
            timed_out.outcome,
            timed_out.reason,
            timed_out.error.as_deref()
        ),
        (
            AddressCheckOutcome::NotChecked,
            Some(AddressCheckReason::TimedOut),
            Some("ETIMEDOUT")
        )
    );
    assert_eq!(
        web_socket_step(&AddressCheckAnswer::none("ECONNRESET")).reason,
        Some(AddressCheckReason::NoAnswer)
    );
}

#[test]
fn the_bodies_say_the_largest_that_got_through_or_why_the_first_did_not() {
    let through = |bytes: u64| SentBody {
        bytes,
        answer: answered(200, &[], ""),
        read: Some(bytes),
    };
    let step = request_size_step(&[through(5_000_000), through(50_000_000)]);
    assert_eq!(
        (step.outcome, step.bytes),
        (AddressCheckOutcome::Ok, Some(50_000_000))
    );
    let refused = request_size_step(&[
        through(5_000_000),
        SentBody {
            bytes: 50_000_000,
            answer: answered(413, &[], ""),
            read: None,
        },
    ]);
    assert_eq!(
        (
            refused.outcome,
            refused.reason,
            refused.bytes,
            refused.status
        ),
        (
            AddressCheckOutcome::Failed,
            Some(AddressCheckReason::TooLarge),
            Some(50_000_000),
            Some(413)
        )
    );
    let slow = request_size_step(&[
        through(5_000_000),
        SentBody {
            bytes: 50_000_000,
            answer: AddressCheckAnswer::none("ETIMEDOUT"),
            read: None,
        },
    ]);
    assert_eq!(
        (slow.outcome, slow.reason, slow.bytes),
        (
            AddressCheckOutcome::NotChecked,
            Some(AddressCheckReason::TimedOut),
            Some(5_000_000)
        )
    );
    let closed = request_size_step(&[SentBody {
        bytes: 5_000_000,
        answer: AddressCheckAnswer::none("EPIPE"),
        read: None,
    }]);
    assert_eq!(
        (closed.outcome, closed.reason, closed.error.as_deref()),
        (
            AddressCheckOutcome::Failed,
            Some(AddressCheckReason::ClosedWhileSending),
            Some("EPIPE")
        )
    );
    let short = request_size_step(&[SentBody {
        bytes: 5_000_000,
        answer: answered(200, &[], ""),
        read: Some(1_000_000),
    }]);
    assert_eq!(short.reason, Some(AddressCheckReason::NotPassedOn));
    let nothing = request_size_step(&[]);
    assert_eq!(
        (nothing.outcome, nothing.reason),
        (
            AddressCheckOutcome::NotChecked,
            Some(AddressCheckReason::NoAnswer)
        )
    );
}

#[test]
fn a_grpc_call_says_whether_it_was_passed_on() {
    let no_http2 = grpc_step(&AddressCheckAnswer {
        alpn: Some("http/1.1".to_string()),
        ..AddressCheckAnswer::default()
    });
    assert_eq!(
        (no_http2.outcome, no_http2.reason, no_http2.value.as_deref()),
        (
            AddressCheckOutcome::Info,
            Some(AddressCheckReason::NoHttp2),
            Some("http/1.1")
        )
    );
    let passed = grpc_step(&AddressCheckAnswer {
        alpn: Some("h2".to_string()),
        ..answered(200, &[("grpc-status", "16")], "")
    });
    assert_eq!(passed.outcome, AddressCheckOutcome::Ok);
    let not_passed = grpc_step(&answered(404, &[], ""));
    assert_eq!(
        (not_passed.outcome, not_passed.reason),
        (
            AddressCheckOutcome::Info,
            Some(AddressCheckReason::NotPassedOn)
        )
    );
    assert_eq!(
        grpc_step(&AddressCheckAnswer::none("ETIMEDOUT")).outcome,
        AddressCheckOutcome::NotChecked
    );
}

#[test]
fn host_is_opened_as_its_address() {
    let target = target_of(true, " OneUptime.Example.com ");
    assert_eq!(
        target
            .as_ref()
            .map(|t| (t.address.as_str(), t.hostname.as_str(), t.port)),
        Some((
            "https://oneuptime.example.com",
            "oneuptime.example.com",
            443
        ))
    );
    assert_eq!(
        target_of(false, "example.com:8080").map(|t| t.port),
        Some(8080)
    );
    assert_eq!(
        target_of(true, "[2001:db8::1]:8443").map(|t| (t.hostname, t.port, t.authority)),
        Some((
            "2001:db8::1".to_string(),
            8443,
            "[2001:db8::1]:8443".to_string()
        ))
    );
    assert_eq!(target_of(false, "example.com").map(|t| t.port), Some(80));
    for nothing in [
        "",
        "a b",
        "example.com/path",
        "user@example.com",
        "example.com:0",
        "example.com:70000",
    ] {
        assert_eq!(target_of(true, nothing), None, "{nothing}");
    }
}

#[test]
fn a_result_is_kept_and_read_back_as_it_was() -> Result<(), serde_json::Error> {
    let result = AddressCheckResult {
        checked_at: "2026-12-18T10:00:00.000Z".to_string(),
        address: "https://oneuptime.example.com".to_string(),
        proxy: Some(AddressCheckProxy::IngressNginx),
        server: Some("nginx".to_string()),
        proxy_headers: vec!["x-scheme".to_string()],
        forwarded_for_count: Some(2),
        steps: vec![
            AddressCheckStepResult::of(AddressCheckStep::Dns, AddressCheckOutcome::Ok)
                .value(Some("203.0.113.7".to_string())),
            AddressCheckStepResult::of(AddressCheckStep::RequestSize, AddressCheckOutcome::Failed)
                .reason(AddressCheckReason::TooLarge)
                .status(Some(413))
                .bytes(Some(5_000_000)),
        ],
    };
    let json = serde_json::to_value(&result)?;
    // In the keys the page and the doctors read.
    assert_eq!(json["checkedAt"], "2026-12-18T10:00:00.000Z");
    assert_eq!(json["proxy"], "ingress-nginx");
    assert_eq!(json["forwardedForCount"], 2);
    assert_eq!(json["proxyHeaders"], json!(["x-scheme"]));
    assert_eq!(
        json["steps"][1],
        json!({
            "step": "request-size",
            "outcome": "failed",
            "reason": "too-large",
            "status": 413,
            "error": null,
            "bytes": 5_000_000,
            "value": null,
        })
    );
    assert_eq!(parse(&json), Some(result.clone()));
    // What is not one of its steps, proxies or headers is left out.
    let mut odd = json.clone();
    odd["proxy"] = json!("squid");
    odd["proxyHeaders"] = json!(["x-scheme", "x-secret"]);
    odd["steps"] = json!([{ "step": "teleport", "outcome": "ok" }, { "step": "hsts", "outcome": "ok", "status": 99 }]);
    let read = parse(&odd);
    assert_eq!(read.as_ref().and_then(|r| r.proxy), None);
    assert_eq!(
        read.as_ref().map(|r| r.proxy_headers.clone()),
        Some(vec!["x-scheme".to_string()])
    );
    assert_eq!(read.as_ref().map(|r| r.steps.len()), Some(1));
    assert_eq!(
        read.and_then(|r| r.steps.first().and_then(|s| s.status)),
        None
    );
    // Not an address, or no time: not a result.
    let mut no_address = json.clone();
    no_address["address"] = json!("oneuptime.example.com");
    assert_eq!(parse(&no_address), None);
    let mut no_time = json;
    no_time["checkedAt"] = json!("yesterday");
    assert_eq!(parse(&no_time), None);
    Ok(())
}

#[test]
fn a_result_is_shown_for_a_day() {
    let at = |text: &str| {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    };
    let result = AddressCheckResult {
        checked_at: "2026-12-18T10:00:00.000Z".to_string(),
        address: "https://oneuptime.example.com".to_string(),
        proxy: None,
        server: None,
        proxy_headers: Vec::new(),
        forwarded_for_count: None,
        steps: Vec::new(),
    };
    assert!(is_fresh(&result, at("2026-12-19T09:59:00Z")));
    assert!(!is_fresh(&result, at("2026-12-19T10:00:00Z")));
    // A clock a little behind still shows it; one far behind does not.
    assert!(is_fresh(&result, at("2026-12-18T09:59:30Z")));
    assert!(!is_fresh(&result, at("2026-12-18T09:58:00Z")));
}

/// What the last check found is kept, and read back by every App server; one run under way
/// is joined, not started again.
#[tokio::test]
async fn the_last_check_is_kept_and_a_run_under_way_is_joined() {
    let cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(16));
    let store = AddressCheckStore::new(Some(Arc::clone(&cache))).with_key("address-check-test");
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let check = |runs: Arc<std::sync::atomic::AtomicUsize>| async move {
        runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(100)).await;
        AddressCheckResult {
            checked_at: crate::health_history::iso(Utc::now()),
            address: "https://oneuptime.example.com".to_string(),
            proxy: Some(AddressCheckProxy::Traefik),
            server: None,
            proxy_headers: Vec::new(),
            forwarded_for_count: None,
            steps: Vec::new(),
        }
    };
    let (first, second) = tokio::join!(
        store.run(check(Arc::clone(&runs))),
        store.run(check(Arc::clone(&runs)))
    );
    assert_eq!(first, second);
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    // Another App server reads it from the cache.
    let other = AddressCheckStore::new(Some(cache)).with_key("address-check-test");
    assert_eq!(other.read(Utc::now()).await, Some(first));
    // A day later, none is shown.
    assert_eq!(
        other
            .read(Utc::now() + chrono::Duration::milliseconds(ADDRESS_CHECK_KEEP_FOR_MS))
            .await,
        None
    );
}

#[tokio::test]
async fn resolve_tls_code_and_headers_of_cover_edge_paths() {
    let ok_dns = resolve("localhost", 80, Duration::from_secs(2)).await;
    assert_eq!(ok_dns.outcome, AddressCheckOutcome::Ok);
    assert!(ok_dns.value.as_deref().is_some_and(|v| !v.is_empty()));

    let bad_dns = resolve("nonexistent-audit-host.invalid", 80, Duration::from_secs(2)).await;
    assert_eq!(bad_dns.outcome, AddressCheckOutcome::Failed);

    assert_eq!(
        tls_code(&std::io::Error::new(std::io::ErrorKind::InvalidData, "bad")),
        "EPROTO"
    );
    assert_eq!(
        tls_code(&std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "rst"
        )),
        "ECONNRESET"
    );

    let mut hdrs = HeaderMap::new();
    hdrs.append("x-test", axum::http::HeaderValue::from_static("one"));
    hdrs.append("x-test", axum::http::HeaderValue::from_static("two"));
    let parsed = headers_of(&hdrs);
    assert_eq!(parsed.get("x-test").map(String::as_str), Some("one, two"));

    let mem_store = AddressCheckStore::new(None);
    assert!(format!("{mem_store:?}").contains("AddressCheckStore"));
    let res = AddressCheckResult {
        checked_at: crate::health_history::iso(Utc::now()),
        address: "https://oneuptime.example.com".to_string(),
        proxy: None,
        server: None,
        proxy_headers: Vec::new(),
        forwarded_for_count: None,
        steps: Vec::new(),
    };
    mem_store.save(&res).await;
    assert_eq!(mem_store.read(Utc::now()).await, Some(res));
}
