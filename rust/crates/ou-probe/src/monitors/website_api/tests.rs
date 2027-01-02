use super::*;
use crate::config::private_network_refusal_hint;
use crate::monitors::totp::TotpAlgorithm;
use crate::proxy_tunnel::tests::{FakeProxy, ProxyAnswer};
use crate::test_support::{
    joined, localhost_policy, self_signed_localhost_leaf, serve, serve_raw_http,
};
use async_trait::async_trait;
use axum::{
    body::Bytes as AxumBytes,
    http::{header, HeaderMap as AxumHeaders, HeaderValue, Uri},
    response::{IntoResponse, Response},
    routing::{get, head, post},
    Json, Router,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_http_kit::AllowlistEntry;
use serde_json::json;
use std::io::ErrorKind;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::net::lookup_host;

fn loopback_allowlist_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

async fn spawn_target_http() -> Result<String, crate::test_support::BoxError> {
    let app = Router::new()
        .route("/ok", get(|| async { Json(json!({ "healthy": true })) }))
        .route(
            "/head-refused",
            head(|| async { StatusCode::METHOD_NOT_ALLOWED })
                .get(|| async { (StatusCode::OK, "fell-back-to-get") }),
        )
        .route(
            "/redirect",
            get(|| async {
                let mut resp: Response = StatusCode::FOUND.into_response();
                resp.headers_mut()
                    .insert(header::LOCATION, HeaderValue::from_static("/ok"));
                resp
            }),
        )
        .route(
            "/redirect-loop",
            get(|| async {
                let mut resp: Response = StatusCode::FOUND.into_response();
                resp.headers_mut()
                    .insert(header::LOCATION, HeaderValue::from_static("/redirect-loop"));
                resp
            }),
        )
        .route(
            "/echo-api",
            post(|headers: AxumHeaders, body: AxumBytes| async move {
                let otp = headers
                    .get("x-otp")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let body_str = String::from_utf8_lossy(&body).into_owned();
                Json(json!({ "otp": otp, "body": body_str }))
            }),
        );
    Ok(format!("http://{}", serve(app).await?))
}

#[tokio::test]
async fn a_check_has_one_random_text_wherever_it_stands_and_at_each_attempt(
) -> Result<(), crate::test_support::BoxError> {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&seen);
    let answer = move |uri: Uri, headers: AxumHeaders, body: String| async move {
        let header = headers.get("x-request").and_then(|id| id.to_str().ok());
        let mut log = log.lock();
        log.push(format!("{uri} {} {body}", header.unwrap_or_default()));
        match log.len() {
            1 => StatusCode::BAD_GATEWAY,
            _ => StatusCode::OK,
        }
    };
    let address = serve(Router::new().route("/health", post(answer))).await?;
    let mut config = HttpMonitorRequestConfig::api(
        format!("http://{address}/health?id={{{{random}}}}&again={{{{random}}}}"),
        Method::POST,
        BTreeMap::from([("X-Request".to_string(), "{{random}}".to_string())]),
        ApiRequestBody::Text("{{random}}".to_string()),
        loopback_allowlist_policy(),
    );
    config.retries = 1;
    config.retry_delay = Duration::ZERO;
    let outcome = execute_http_monitor(&config).await;
    assert!(outcome.is_online, "{}", outcome.failure_cause);

    let seen = seen.lock().clone();
    let random = seen.first().and_then(|first| first.split(' ').nth(2));
    let random = random.ok_or("nothing was sent")?;
    assert_eq!(random.len(), 32, "{random}");
    let sent = format!("/health?id={random}&again={random} {random} {random}");
    assert_eq!(seen, [sent.clone(), sent]);
    Ok(())
}

#[tokio::test]
async fn a_json_object_is_sent_as_a_multipart_form() -> Result<(), crate::test_support::BoxError> {
    let received: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let log = Arc::clone(&received);
    let answer = move |headers: AxumHeaders, body: String| async move {
        let content_type = headers.get(header::CONTENT_TYPE);
        let content_type = content_type.and_then(|value| value.to_str().ok());
        let content_type = content_type.unwrap_or_default().to_string();
        log.lock().push((content_type, body));
        StatusCode::OK
    };
    let address = serve(Router::new().route("/", post(answer))).await?;
    let written = "Multipart/Form-Data; boundary=mine";
    let send = async |body: ApiRequestBody| {
        let headers = BTreeMap::from([("content-TYPE".to_string(), written.to_string())]);
        let url = format!("http://{address}/");
        let policy = loopback_allowlist_policy();
        let mut config = HttpMonitorRequestConfig::api(url, Method::POST, headers, body, policy);
        let code = TotpSecretSpec {
            secret: "JBSWY3DPEHPK3PXP".to_string(),
            algorithm: TotpAlgorithm::Sha1,
            digits: 6,
            period: 30,
        };
        config.totp_secrets.insert("CODE".to_string(), code);
        execute_http_monitor(&config).await
    };

    let object = r#"{user: "zoë", code: "{{monitorSecrets.CODE}}", home: {city: "Oslo"},
        tags: [1, 2.50], id: 123456789012345678901}"#;
    let sent = send(ApiRequestBody::JsonText(object.to_string())).await;
    assert!(sent.is_online, "{}", sent.failure_cause);
    let (content_type, body) = received.lock().pop().ok_or("nothing was sent")?;
    let boundary = content_type.strip_prefix("multipart/form-data; boundary=");
    let boundary = boundary.ok_or("no boundary")?;
    let parts: Vec<(&str, &str)> = body
        .split(boundary)
        .filter_map(|part| {
            let field = part.strip_prefix("\r\nContent-Disposition: form-data; name=\"")?;
            let (name, value) = field.split_once("\"\r\n\r\n")?;
            Some((name, value.strip_suffix("\r\n--")?))
        })
        .collect();
    let code = parts.get(1).map(|(_, code)| *code).unwrap_or_default();
    assert!(code.len() == 6 && code.parse::<u32>().is_ok(), "{code}");
    assert_eq!(
        parts,
        [
            ("user", "zoë"),
            ("code", code),
            ("home[city]", "Oslo"),
            ("tags[]", "1"),
            ("tags[]", "2.50"),
            ("id", "123456789012345678901"),
        ]
    );

    // Anything else is sent as it is written.
    for (body, text) in [
        (ApiRequestBody::JsonText("[1, 2]".to_string()), "[1, 2]"),
        (ApiRequestBody::JsonText("7".to_string()), "7"),
        (ApiRequestBody::Text("{\"a\":1}".to_string()), "{\"a\":1}"),
    ] {
        let sent = send(body).await;
        assert!(sent.is_online, "{}", sent.failure_cause);
        let expected = (written.to_string(), text.to_string());
        assert_eq!(received.lock().pop(), Some(expected));
    }

    // A form has a limit of size.
    let too_large = format!(r#"{{"file":"{}"}}"#, "x".repeat(10 * 1024 * 1024));
    let refused = send(ApiRequestBody::JsonText(too_large)).await;
    assert_eq!(refused.failure_cause, REQUEST_FORM_TOO_LARGE_CAUSE);
    assert_eq!(refused.total_attempts, 1);
    assert!(received.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_answer_that_is_too_large_is_asked_for_once() -> Result<(), crate::test_support::BoxError>
{
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&asked);
    let answer = move |uri: Uri| async move {
        counted.fetch_add(1, Ordering::SeqCst);
        let length = uri.path().trim_start_matches('/').parse();
        "x".repeat(length.unwrap_or_default())
    };
    let address = serve(Router::new().fallback(answer)).await?;
    // The guides say that a probe reads 512 KiB.
    for (length, cause) in [
        (512 * 1024, ""),
        (512 * 1024 + 1, "Remote response exceeded the allowed size."),
    ] {
        let url = format!("http://{address}/{length}");
        let mut config = HttpMonitorRequestConfig::website(url, false, loopback_allowlist_policy());
        config.retries = 3;
        config.retry_delay = Duration::ZERO;
        let before = asked.load(Ordering::SeqCst);
        let outcome = execute_http_monitor(&config).await;
        assert_eq!(outcome.failure_cause, cause);
        assert_eq!(outcome.is_online, cause.is_empty());
        assert_eq!(outcome.total_attempts, 1);
        assert_eq!(asked.load(Ordering::SeqCst) - before, 1);
    }
    Ok(())
}

#[tokio::test]
async fn website_and_api_monitors_redirects_totp_redaction_and_ssrf(
) -> Result<(), crate::test_support::BoxError> {
    let base = spawn_target_http().await?;

    // Website GET with redirect + {{timestamp}}/{{random}}
    let web_cfg = HttpMonitorRequestConfig::website(
        format!("{base}/redirect?t={{{{timestamp}}}}&r={{{{random}}}}"),
        false,
        loopback_allowlist_policy(),
    );
    let web_res = execute_http_monitor(&web_cfg).await;
    assert!(web_res.is_online);
    assert_eq!(web_res.response_code, Some(200));
    assert_eq!(web_res.json(), Some(json!({ "healthy": true })));
    assert!(web_res.http_timings.is_some());

    // Website HEAD -> GET fallback on 405
    let head_cfg = HttpMonitorRequestConfig::website(
        format!("{base}/head-refused"),
        true,
        loopback_allowlist_policy(),
    );
    let head_res = execute_http_monitor(&head_cfg).await;
    assert!(head_res.is_online);
    assert_eq!(head_res.response_code, Some(200));
    assert_eq!(head_res.response_body.as_deref(), Some("fell-back-to-get"));

    // API POST with JSON body + TOTP header expansion AND redaction from echoed response
    let mut hdrs = BTreeMap::new();
    hdrs.insert(
        "x-otp".to_string(),
        "{{monitorSecrets.LOGIN_OTP}}".to_string(),
    );
    let mut api_cfg = HttpMonitorRequestConfig::api(
        format!("{base}/echo-api"),
        Method::POST,
        hdrs,
        ApiRequestBody::Json(json!({ "code": "{{monitorSecrets.LOGIN_OTP}}" })),
        loopback_allowlist_policy(),
    );
    api_cfg.totp_secrets.insert(
        "LOGIN_OTP".to_string(),
        TotpSecretSpec {
            secret: "JBSWY3DPEHPK3PXP".to_string(),
            algorithm: TotpAlgorithm::Sha1,
            digits: 6,
            period: 30,
        },
    );
    let api_res = execute_http_monitor(&api_cfg).await;
    assert!(api_res.is_online);
    assert_eq!(api_res.response_code, Some(200));
    let echoed = api_res.json().ok_or("missing body")?;
    // Echoed TOTP code MUST be redacted to ******
    assert_eq!(echoed["otp"], json!("******"));

    // API POST with raw Text body
    let text_cfg = HttpMonitorRequestConfig::api(
        format!("{base}/echo-api"),
        Method::POST,
        BTreeMap::new(),
        ApiRequestBody::Text("raw-body-{{random}}".to_string()),
        loopback_allowlist_policy(),
    );
    let text_res = execute_http_monitor(&text_cfg).await;
    assert!(text_res.is_online);

    // SSRF blocks loopback/private by default without allowlist
    let blocked_cfg =
        HttpMonitorRequestConfig::website(format!("{base}/ok"), false, SsrfPolicy::default());
    let blocked_res = execute_http_monitor(&blocked_cfg).await;
    assert!(!blocked_res.is_online);
    assert_eq!(
        blocked_res.request_failed_details.map(|d| d.failed_phase),
        Some(RequestFailedPhase::TargetResolution)
    );

    // Redirect loop hits max_redirects
    let mut loop_cfg = HttpMonitorRequestConfig::website(
        format!("{base}/redirect-loop"),
        false,
        loopback_allowlist_policy(),
    );
    loop_cfg.max_redirects = 2;
    let loop_res = execute_http_monitor(&loop_cfg).await;
    assert!(!loop_res.is_online);
    assert_eq!(
        loop_res.failure_cause,
        "Monitor target exceeded 2 redirects."
    );

    // Timeout reports is_timeout = true: the kernel accepts the connection into
    // the listen backlog, but nothing ever answers.
    let silent = std::net::TcpListener::bind("127.0.0.1:0")?;
    let mut slow_cfg = HttpMonitorRequestConfig::website(
        format!("http://{}/slow", silent.local_addr()?),
        false,
        loopback_allowlist_policy(),
    );
    slow_cfg.timeout = Duration::from_millis(40);
    let slow_res = execute_http_monitor(&slow_cfg).await;
    assert!(!slow_res.is_online);
    assert!(slow_res.is_timeout);

    // Oversized response rejected cleanly
    let mut tiny_cap =
        HttpMonitorRequestConfig::website(format!("{base}/ok"), false, loopback_allowlist_policy());
    tiny_cap.max_response_bytes = 2;
    let cap_res = execute_http_monitor(&tiny_cap).await;
    assert!(!cap_res.is_online);
    assert_eq!(
        cap_res.failure_cause,
        "Remote response exceeded the allowed size."
    );

    // Invalid URL, DNS failure (opaque & detailed), connection refused with retry, bad TOTP
    let bad_url = execute_http_monitor(&HttpMonitorRequestConfig::website(
        "not a url",
        false,
        SsrfPolicy::default(),
    ))
    .await;
    assert!(!bad_url.is_online);

    let dns_opaque = execute_http_monitor(&HttpMonitorRequestConfig::website(
        "http://nonexistent.invalid.test./",
        false,
        SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        },
    ))
    .await;
    assert_eq!(dns_opaque.failure_cause, "Target could not be reached.");

    let mut refused = HttpMonitorRequestConfig::website(
        "http://127.0.0.1:1/",
        false,
        loopback_allowlist_policy(),
    );
    refused.retries = 1;
    refused.retry_delay = Duration::from_millis(5);
    let refused_res = execute_http_monitor(&refused).await;
    assert!(!refused_res.is_online);
    assert_eq!(refused_res.total_attempts, 2);

    let mut bad_totp = HttpMonitorRequestConfig::api(
        format!("{base}/echo-api?c={{{{monitorSecrets.BAD}}}}"),
        Method::POST,
        BTreeMap::new(),
        ApiRequestBody::None,
        loopback_allowlist_policy(),
    );
    bad_totp.totp_secrets.insert(
        "BAD".to_string(),
        TotpSecretSpec {
            secret: "!!!bad!!!".to_string(),
            algorithm: TotpAlgorithm::Sha1,
            digits: 6,
            period: 30,
        },
    );
    let bad_totp_res = execute_http_monitor(&bad_totp).await;
    assert!(!bad_totp_res.is_online);

    // POST -> 302 redirect converts method to GET; also exercise localhost DNS pinning, detailed DNS error, and streaming body cap
    let redir_app = Router::new()
        .route(
            "/post-302",
            post(|| async {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, HeaderValue::from_static("/ok"))],
                )
            }),
        )
        .route("/ok", get(|| async { "redirected-ok" }))
        .route(
            "/chunked",
            get(|| async {
                let s = futures::stream::iter([
                    Ok::<_, std::io::Error>(AxumBytes::from_static(b"chunk1-")),
                    Ok(AxumBytes::from_static(b"chunk2-exceeds-limit")),
                ]);
                axum::body::Body::from_stream(s)
            }),
        );
    let rport = serve(redir_app).await?.port();

    let mut lh_policy = loopback_allowlist_policy();
    lh_policy.allow_private_networks = true;
    lh_policy.allowlist.extend(
        AllowlistEntry::parse("::1/128")
            .into_iter()
            .chain(AllowlistEntry::parse("localhost")),
    );
    let post_redir = HttpMonitorRequestConfig::api(
        format!("http://localhost:{rport}/post-302"),
        Method::POST,
        BTreeMap::new(),
        ApiRequestBody::Text("ignored".to_string()),
        lh_policy,
    );
    let post_redir_res = execute_http_monitor(&post_redir).await;
    assert!(
        post_redir_res.is_online,
        "post_redir failed: {}",
        post_redir_res.failure_cause
    );
    assert_eq!(post_redir_res.response_code, Some(200));
    assert!(post_redir_res
        .http_timings
        .as_ref()
        .and_then(|t| t.dns_lookup_in_ms)
        .is_some());

    let mut chunked_cap = HttpMonitorRequestConfig::website(
        format!("http://127.0.0.1:{rport}/chunked"),
        false,
        loopback_allowlist_policy(),
    );
    chunked_cap.max_response_bytes = 5;
    let chunked_res = execute_http_monitor(&chunked_cap).await;
    assert!(!chunked_res.is_online);
    assert_eq!(
        chunked_res.failure_cause,
        "Remote response exceeded the allowed size."
    );

    let dns_detailed = execute_http_monitor(&HttpMonitorRequestConfig::website(
        "http://nonexistent.invalid.test./",
        false,
        SsrfPolicy::default(),
    ))
    .await;
    assert!(!dns_detailed.is_online);
    assert_eq!(dns_detailed.failure_cause, "Cannot Find Host.");
    let dns_details = dns_detailed
        .request_failed_details
        .as_ref()
        .ok_or("missing dns details")?;
    assert_eq!(dns_details.failed_phase, RequestFailedPhase::DnsResolution);
    assert_eq!(dns_details.error_code.as_deref(), Some("ENOTFOUND"));
    assert_eq!(dns_details.error_description, DESC_DNS_RESOLUTION_FAILED);
    assert!(dns_details
        .raw_error_message
        .as_deref()
        .is_some_and(|m| m.contains("ENOTFOUND")));

    let missing_host = execute_http_monitor(&HttpMonitorRequestConfig::website(
        "data:text/plain,hello",
        false,
        SsrfPolicy::default(),
    ))
    .await;
    assert!(!missing_host.is_online);
    Ok(())
}

async fn spawn_edge_case_http() -> Result<String, crate::test_support::BoxError> {
    let app = Router::new()
        .route(
            "/echo-headers",
            post(|headers: AxumHeaders| async move {
                let seen: BTreeMap<String, String> = headers
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.to_string(),
                            String::from_utf8_lossy(v.as_bytes()).into_owned(),
                        )
                    })
                    .collect();
                Json(seen)
            }),
        )
        .route(
            "/bad-redirect",
            get(|| async { (StatusCode::FOUND, [(header::LOCATION, "http://[::1")]) }),
        )
        .route(
            "/temp-redirect",
            post(|| async {
                (
                    StatusCode::TEMPORARY_REDIRECT,
                    [(header::LOCATION, "/echo")],
                )
            }),
        )
        .route(
            "/echo",
            post(|body: AxumBytes| async move { body })
                .get(|body: AxumBytes| async move { format!("{} body bytes", body.len()) }),
        )
        .route("/no-location", get(|| async { StatusCode::FOUND }))
        .route(
            "/empty-location",
            get(|| async { (StatusCode::FOUND, [(header::LOCATION, "")]) }),
        )
        .route(
            "/odd-header",
            get(|| async {
                let mut resp = "ok".into_response();
                resp.headers_mut().insert(
                    "x-odd",
                    HeaderValue::from_bytes(b"caf\xe9").unwrap_or(HeaderValue::from_static("")),
                );
                for (name, value) in [
                    ("x-plain", "1"),
                    ("x-plain", "2"),
                    ("server", "first"),
                    ("server", "second"),
                ] {
                    resp.headers_mut()
                        .append(name, HeaderValue::from_static(value));
                }
                resp
            }),
        );
    Ok(format!("http://{}", serve(app).await?))
}

fn api(
    url: String,
    method: Method,
    headers: &[(&str, &str)],
    body: ApiRequestBody,
) -> HttpMonitorRequestConfig {
    let headers = headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    HttpMonitorRequestConfig::api(url, method, headers, body, loopback_allowlist_policy())
}

#[tokio::test]
async fn retries_pause_a_second_as_the_ts_probe_s_do() {
    let mut cfg = HttpMonitorRequestConfig::website(
        "http://127.0.0.1:1/",
        false,
        loopback_allowlist_policy(),
    );
    cfg.retries = 1;
    let started = Instant::now();
    let res = execute_http_monitor(&cfg).await;
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(res.total_attempts, 2);
    let api = api(String::new(), Method::GET, &[], ApiRequestBody::None);
    assert_eq!(api.retry_delay, Duration::from_secs(1));
}

#[tokio::test]
async fn zero_retry_delay_retries_immediately() {
    let mut cfg = api(
        "http://127.0.0.1:1/".to_string(),
        Method::GET,
        &[],
        ApiRequestBody::None,
    );
    cfg.retries = 2;
    cfg.retry_delay = Duration::ZERO;
    let res = execute_http_monitor(&cfg).await;
    assert!(!res.is_online);
    assert_eq!(res.total_attempts, 3);
    assert_eq!(res.probe_attempts.len(), 3);
    assert_eq!(
        res.request_failed_details.map(|d| d.failed_phase),
        Some(RequestFailedPhase::TcpConnection)
    );
}

#[tokio::test]
async fn invalid_custom_headers_are_dropped_and_an_explicit_content_type_wins(
) -> Result<(), crate::test_support::BoxError> {
    let base = spawn_edge_case_http().await?;

    // Invalid header names fail explicitly naming the offending token (#21665).
    let bad_cfg = api(
        format!("{base}/echo-headers"),
        Method::POST,
        &[("bad header", "x"), ("x-good", "1")],
        ApiRequestBody::Json(json!({ "a": 1 })),
    );
    let bad_res = execute_http_monitor(&bad_cfg).await;
    assert!(!bad_res.is_online);
    assert!(
        bad_res.failure_cause.contains("bad header"),
        "expected invalid header token in failure cause, got: {}",
        bad_res.failure_cause
    );

    // Blank header names are dropped, control characters in values are stripped,
    // and an explicit Content-Type wins over the JSON default.
    let cfg = api(
        format!("{base}/echo-headers"),
        Method::POST,
        &[
            ("   ", "dropped"),
            ("content-type", "application/vnd.api+json"),
            ("x-bad-value", "a\nb"),
            ("x-good", "1"),
        ],
        ApiRequestBody::Json(json!({ "a": 1 })),
    );
    let res = execute_http_monitor(&cfg).await;
    assert!(res.is_online, "{}", res.failure_cause);
    let seen = res.json().ok_or("missing body")?;
    assert_eq!(seen["content-type"], json!("application/vnd.api+json"));
    assert_eq!(seen["x-good"], json!("1"));
    assert_eq!(seen["x-bad-value"], json!("ab"));
    Ok(())
}

/// The request headers a test server was sent, by name.
fn headers_sent(headers: &AxumHeaders) -> BTreeMap<String, String> {
    headers
        .iter()
        .map(|(name, value)| {
            (
                name.to_string(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect()
}

/// A redirect within the monitored origin takes the monitor's headers along, except for a `Host` of
/// its own; one to another origin takes none of them, and a request with a body is not sent on to it
/// at all (`HttpMonitorRequest.getRedirectRequest`).
#[tokio::test]
async fn a_redirect_to_another_origin_is_sent_none_of_the_monitors_headers_or_body(
) -> Result<(), crate::test_support::BoxError> {
    let asked_elsewhere = Arc::new(AtomicUsize::new(0));
    let counted = asked_elsewhere.clone();
    let elsewhere = Router::new().route(
        "/echo-headers",
        get(move |headers: AxumHeaders| {
            counted.fetch_add(1, Ordering::SeqCst);
            async move { Json(headers_sent(&headers)) }
        }),
    );
    let elsewhere_address = serve(elsewhere).await?.to_string();
    let elsewhere = format!("http://{elsewhere_address}/echo-headers");
    let away = elsewhere.clone();
    let monitored = Router::new()
        .route(
            "/echo-headers",
            get(|headers: AxumHeaders| async move { Json(headers_sent(&headers)) }),
        )
        .route(
            "/here",
            get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/echo-headers")]) }),
        )
        .route(
            "/away",
            get(move || {
                let away = away.clone();
                async move { (StatusCode::FOUND, [(header::LOCATION, away)]) }
            }),
        )
        .route(
            "/away-with-the-body",
            post(move || {
                let away = elsewhere.clone();
                async move { (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, away)]) }
            }),
        );
    let monitored_address = serve(monitored).await?.to_string();
    let monitored = format!("http://{monitored_address}");
    let given = [
        ("authorization", "Bearer monitor-secret"),
        ("cookie", "session=monitor"),
        ("x-api-key", "monitor-key"),
    ];
    let and_a_host = [&given[..], &[("host", "status.example")]].concat();

    let here = execute_http_monitor(&api(
        format!("{monitored}/here"),
        Method::GET,
        &and_a_host,
        ApiRequestBody::None,
    ))
    .await;
    assert!(here.is_online, "{}", here.failure_cause);
    let sent = here.json().ok_or("missing body")?;
    for (name, value) in given {
        assert_eq!(sent[name], json!(value), "{name}: {sent}");
    }
    assert_eq!(sent["host"], json!(monitored_address));

    let away = execute_http_monitor(&api(
        format!("{monitored}/away"),
        Method::GET,
        &and_a_host,
        ApiRequestBody::None,
    ))
    .await;
    assert!(away.is_online, "{}", away.failure_cause);
    let sent = away.json().ok_or("missing body")?;
    for (name, _) in given {
        assert!(sent.get(name).is_none(), "{name}: {sent}");
    }
    assert_eq!(sent["host"], json!(elsewhere_address));
    assert_eq!(asked_elsewhere.load(Ordering::SeqCst), 1);

    let refused = execute_http_monitor(&api(
        format!("{monitored}/away-with-the-body"),
        Method::POST,
        &given,
        ApiRequestBody::Json(json!({ "token": "monitor-secret" })),
    ))
    .await;
    assert!(!refused.is_online);
    assert_eq!(
        refused
            .request_failed_details
            .and_then(|details| details.error_code)
            .as_deref(),
        Some("UNSAFE_CROSS_ORIGIN_REDIRECT")
    );
    assert_eq!(
        asked_elsewhere.load(Ordering::SeqCst),
        1,
        "the other origin is never sent the request with its body"
    );
    Ok(())
}

#[tokio::test]
async fn an_unparseable_redirect_location_fails_the_attempt(
) -> Result<(), crate::test_support::BoxError> {
    let base = spawn_edge_case_http().await?;
    let res = execute_http_monitor(&api(
        format!("{base}/bad-redirect"),
        Method::GET,
        &[],
        ApiRequestBody::None,
    ))
    .await;
    assert!(!res.is_online);
    assert_eq!(
        res.failure_cause,
        "Monitor target returned an invalid redirect URL."
    );
    let details = res.request_failed_details.ok_or("missing details")?;
    let raw = details.raw_error_message.ok_or("missing raw message")?;
    assert!(raw.ends_with(": http://[::1"), "{raw}");
    assert_eq!(details.error_code.as_deref(), Some("INVALID_REDIRECT"));
    assert_eq!(details.failed_phase, RequestFailedPhase::ServerResponse);
    Ok(())
}

#[tokio::test]
async fn get_requests_carry_the_configured_body_matching_node(
) -> Result<(), crate::test_support::BoxError> {
    let base = spawn_edge_case_http().await?;
    let cfg = api(
        format!("{base}/echo"),
        Method::GET,
        &[],
        ApiRequestBody::Text("payload".to_string()),
    );
    let res = execute_http_monitor(&cfg).await;
    assert!(res.is_online, "{}", res.failure_cause);
    assert_eq!(res.response_body.as_deref(), Some("7 body bytes"));
    Ok(())
}

#[tokio::test]
async fn a_307_redirect_keeps_the_method_and_body() -> Result<(), crate::test_support::BoxError> {
    let base = spawn_edge_case_http().await?;
    let cfg = api(
        format!("{base}/temp-redirect"),
        Method::POST,
        &[],
        ApiRequestBody::Text("payload".to_string()),
    );
    let res = execute_http_monitor(&cfg).await;
    assert!(res.is_online, "{}", res.failure_cause);
    assert_eq!(res.response_body.as_deref(), Some("payload"));
    Ok(())
}

#[tokio::test]
async fn a_redirect_without_location_is_the_final_response(
) -> Result<(), crate::test_support::BoxError> {
    let base = spawn_edge_case_http().await?;
    for page in ["no-location", "empty-location"] {
        let res = execute_http_monitor(&api(
            format!("{base}/{page}"),
            Method::GET,
            &[],
            ApiRequestBody::None,
        ))
        .await;
        assert!(res.is_online, "{page}: {}", res.failure_cause);
        assert_eq!(res.response_code, Some(302), "{page}");
        assert_eq!(res.http_timings.and_then(|t| t.tls_handshake_in_ms), None);
    }
    Ok(())
}

/// Some sites send the letters of an address as they are (#17635).
#[tokio::test]
async fn a_redirect_to_an_address_with_an_accent_is_followed_as_a_browser_does(
) -> Result<(), crate::test_support::BoxError> {
    let sent: [(&[u8], &str); 2] = [
        (b"/pages/caf\xc3\xa9", "/pages/caf%C3%A9"),
        (b"/pages/caf\xe9", "/pages/caf%E9"),
    ];
    for (location, opened) in sent {
        let location = HeaderValue::from_bytes(location)?;
        let app = Router::new()
            .route(
                "/",
                get(move || async move { (StatusCode::FOUND, [(header::LOCATION, location)]) }),
            )
            .fallback(|page: Uri| async move { page.path().to_string() });
        let base = format!("http://{}", serve(app).await?);
        let res = execute_http_monitor(&api(base, Method::GET, &[], ApiRequestBody::None)).await;
        assert_eq!(res.response_code, Some(200), "{}", res.failure_cause);
        assert_eq!(res.response_body.as_deref(), Some(opened));
    }
    Ok(())
}

#[tokio::test]
async fn every_response_header_is_reported_as_node_reads_it(
) -> Result<(), crate::test_support::BoxError> {
    let base = spawn_edge_case_http().await?;
    let res = execute_http_monitor(&api(
        format!("{base}/odd-header"),
        Method::GET,
        &[],
        ApiRequestBody::None,
    ))
    .await;
    assert!(res.is_online);
    for (name, value) in [
        ("x-odd", "caf\u{e9}"),
        ("x-plain", "1, 2"),
        ("server", "first"),
    ] {
        let header = res.response_headers.get(name).map(String::as_str);
        assert_eq!(header, Some(value), "{name}");
    }
    Ok(())
}

/// The address a check of `localhost:port` approves and connects to: the first it
/// resolves to.
async fn localhost_address(port: u16) -> Result<SocketAddr, crate::test_support::BoxError> {
    Ok(lookup_host(("localhost", port))
        .await?
        .next()
        .ok_or("localhost resolves to nothing")?)
}

/// A probe whose `scheme` requests go through `proxy`, apart from the hosts `no_proxy`
/// names.
fn through(
    scheme: &str,
    proxy: &FakeProxy,
    no_proxy: &str,
) -> Result<ProbeProxy, crate::test_support::BoxError> {
    let setting = if scheme == "https" {
        "HTTPS_PROXY_URL"
    } else {
        "HTTP_PROXY_URL"
    };
    let mut warnings = Vec::new();
    Ok(ProbeProxy::from_env(
        &ou_config::EnvSource::from_pairs(vec![
            (setting, proxy.url.as_str()),
            ("NO_PROXY", no_proxy),
        ]),
        &mut warnings,
    )?)
}

#[tokio::test]
async fn http_checks_ask_the_proxy_for_the_address_they_approved(
) -> Result<(), crate::test_support::BoxError> {
    let unused: SocketAddr = "127.0.0.1:9".parse()?;
    let proxy = FakeProxy::start(
        unused,
        ProxyAnswer::Answers(
            "HTTP/1.1 203 Non-Authoritative Information\r\ncontent-length: 7\r\nconnection: close\r\n\r\nproxied",
        ),
        None,
    )
    .await?;
    let address = localhost_address(8080).await?;
    let mut cfg = HttpMonitorRequestConfig::website(
        "http://localhost:8080/status?x=1",
        false,
        localhost_policy(),
    );
    cfg.proxy = through("http", &proxy, "")?;

    let res = execute_http_monitor(&cfg).await;

    assert!(res.is_online, "{}", res.failure_cause);
    assert_eq!(res.response_code, Some(203));
    assert_eq!(res.response_body.as_deref(), Some("proxied"));
    let requests = proxy.requests();
    let head = requests
        .first()
        .ok_or("the proxy was not asked")?
        .to_lowercase();
    // The proxy is sent the address, the server the name it was asked for.
    assert!(
        head.starts_with(&format!("get http://{address}/status?x=1 http/1.1\r\n")),
        "{head}"
    );
    assert!(head.contains("\r\nhost: localhost:8080\r\n"), "{head}");
    assert!(head.contains("\r\nproxy-authorization: basic "), "{head}");

    // A Host header of the check's own is sent as it is.
    cfg.headers
        .insert("Host".to_string(), "status.example".to_string());
    let res = execute_http_monitor(&cfg).await;
    assert!(res.is_online, "{}", res.failure_cause);
    let requests = proxy.requests();
    let head = requests
        .get(1)
        .ok_or("the proxy was not asked again")?
        .to_lowercase();
    assert!(head.contains("\r\nhost: status.example\r\n"), "{head}");
    assert!(!head.contains("host: localhost"), "{head}");

    // A URL without a port: the address alone, and the name alone in Host.
    let mut cfg =
        HttpMonitorRequestConfig::website("http://localhost/status", false, localhost_policy());
    cfg.proxy = through("http", &proxy, "")?;
    let res = execute_http_monitor(&cfg).await;
    assert!(res.is_online, "{}", res.failure_cause);
    let expected = url::Url::parse(&format!("http://{}/status", localhost_address(80).await?))?;
    let requests = proxy.requests();
    let head = requests
        .get(2)
        .ok_or("the proxy was not asked a third time")?
        .to_lowercase();
    assert!(
        head.starts_with(&format!("get {expected} http/1.1\r\n")),
        "{head}"
    );
    assert!(head.contains("\r\nhost: localhost\r\n"), "{head}");
    Ok(())
}

#[tokio::test]
async fn https_checks_tunnel_through_the_proxy_to_the_address_they_approved(
) -> Result<(), crate::test_support::BoxError> {
    let ca = crate::test_support::TestCa::new()?;
    let (server, task) = crate::test_support::serve_https(&ca, "{\"ok\":true}").await?;
    let proxy = FakeProxy::start(server, ProxyAnswer::Opens, None).await?;
    let address = localhost_address(server.port()).await?;
    let mut cfg = HttpMonitorRequestConfig::website(
        format!("https://localhost:{}/", server.port()),
        false,
        localhost_policy(),
    );
    cfg.trusted_cas = TrustedCas::from_pem(&ca.pem()).0;
    cfg.proxy = through("https", &proxy, "")?;

    let res = execute_http_monitor(&cfg).await;

    // The TLS inside the tunnel is to the name, its certificate checked for it.
    assert!(res.is_online, "{}", res.failure_cause);
    assert_eq!(res.json(), Some(json!({ "ok": true })));
    let connects: Vec<String> = proxy
        .requests()
        .iter()
        .map(|head| head.lines().next().unwrap_or_default().to_string())
        .collect();
    assert_eq!(connects, [format!("CONNECT {address} HTTP/1.1")]);
    task.abort();
    Ok(())
}

/// What a check says of its server's certificate is not said of the proxy's (#17556).
#[tokio::test]
async fn the_proxy_s_certificate_is_checked_where_the_server_s_is_not(
) -> Result<(), crate::test_support::BoxError> {
    let unused: SocketAddr = "127.0.0.1:9".parse()?;
    let answer = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
    let of_nobody = Some(self_signed_localhost_leaf()?);
    let proxy = FakeProxy::start(unused, ProxyAnswer::Answers(answer), of_nobody).await?;
    let mut cfg =
        HttpMonitorRequestConfig::website("http://localhost:8080/", false, localhost_policy());
    cfg.allow_self_signed_certificates = true;
    cfg.proxy = through("http", &proxy, "")?;
    let res = execute_http_monitor(&cfg).await;
    assert!(!res.is_online);
    assert_eq!(proxy.requests(), Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_tunnel_the_proxy_refuses_is_the_check_s_failure(
) -> Result<(), crate::test_support::BoxError> {
    let unused: SocketAddr = "127.0.0.1:9".parse()?;
    let proxy = FakeProxy::start(
        unused,
        ProxyAnswer::Answers("HTTP/1.1 403 Forbidden\r\n\r\n"),
        None,
    )
    .await?;
    let address = localhost_address(8443).await?;
    let mut cfg =
        HttpMonitorRequestConfig::website("https://localhost:8443/", false, localhost_policy());
    cfg.proxy = through("https", &proxy, "")?;

    let res = execute_http_monitor(&cfg).await;

    assert!(!res.is_online);
    let port = proxy.url.port().ok_or("no port")?;
    assert!(!res.failure_cause.contains(&port.to_string()));
    assert_eq!(
        res.failure_cause,
        "The outbound proxy did not open a connection to localhost:8443: it answered HTTP/1.1 403 Forbidden. The request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host."
    );
    let details = res.request_failed_details.ok_or("missing details")?;
    assert_eq!(details.failed_phase, RequestFailedPhase::TcpConnection);
    assert_eq!(details.error_code.as_deref(), Some("ERR_PROXY_TUNNEL"));
    assert!(details.raw_error_message.is_some());
    let _ = address;
    Ok(())
}

#[tokio::test]
async fn checks_of_hosts_no_proxy_names_go_directly() -> Result<(), crate::test_support::BoxError> {
    let target = spawn_target_http().await?;
    let unused: SocketAddr = "127.0.0.1:9".parse()?;
    let proxy = FakeProxy::start(unused, ProxyAnswer::Closes, None).await?;
    let mut cfg = HttpMonitorRequestConfig::website(
        format!("{target}/ok"),
        false,
        loopback_allowlist_policy(),
    );
    cfg.proxy = through("http", &proxy, "127.0.0.0/8")?;

    let res = execute_http_monitor(&cfg).await;

    assert!(res.is_online, "{}", res.failure_cause);
    assert_eq!(res.json(), Some(json!({ "healthy": true })));
    assert!(proxy.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_body_cut_short_is_reported_as_a_closed_connection(
) -> Result<(), crate::test_support::BoxError> {
    let (addr, server) =
        serve_raw_http(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\npartial").await?;
    let res = execute_http_monitor(&api(
        format!("http://{addr}/"),
        Method::GET,
        &[],
        ApiRequestBody::None,
    ))
    .await;
    assert!(!res.is_online);
    assert!(!res.is_timeout);
    assert_eq!(
        res.failure_cause,
        "The connection closed before the whole response arrived."
    );
    let details = res.request_failed_details.ok_or("missing details")?;
    assert_eq!(details.failed_phase, RequestFailedPhase::TcpConnection);
    assert_eq!(details.error_code.as_deref(), Some("ECONNRESET"));
    assert!(joined(server).await??.starts_with(b"GET / HTTP/1.1\r\n"));
    Ok(())
}

#[tokio::test]
async fn failed_http_requests_match_node_probe_wording_against_real_endpoints(
) -> Result<(), crate::test_support::BoxError> {
    // 1. Refused connection
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.local_addr()?
    };
    let refused = execute_http_monitor(&HttpMonitorRequestConfig::website(
        format!("http://{closed_port}/"),
        false,
        loopback_allowlist_policy(),
    ))
    .await;
    assert!(!refused.is_online);
    assert_eq!(refused.failure_cause, "Connection Refused.");
    let d = refused.request_failed_details.ok_or("missing details")?;
    assert_eq!(d.failed_phase, RequestFailedPhase::TcpConnection);
    assert_eq!(d.error_code.as_deref(), Some("ECONNREFUSED"));
    assert_eq!(d.error_description, DESC_CONNECTION_REFUSED);
    assert!(d.raw_error_message.is_some());

    // 2. Socket hang up (peer closes connection without replying)
    let (hangup_addr, hangup_task) = serve_raw_http(b"").await?;
    let hangup = execute_http_monitor(&HttpMonitorRequestConfig::website(
        format!("http://{hangup_addr}/"),
        false,
        loopback_allowlist_policy(),
    ))
    .await;
    let _ = joined(hangup_task).await;
    assert!(!hangup.is_online);
    assert!(
        hangup.failure_cause == "socket hang up" || hangup.failure_cause == "Connection Reset.",
        "unexpected hangup cause: {}",
        hangup.failure_cause
    );
    let d = hangup.request_failed_details.ok_or("missing details")?;
    assert_eq!(d.failed_phase, RequestFailedPhase::TcpConnection);
    assert_eq!(d.error_code.as_deref(), Some("ECONNRESET"));
    assert_eq!(d.error_description, DESC_CONNECTION_RESET);

    // 3. Timeout
    let slow_app = Router::new().route(
        "/slow",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            "too late"
        }),
    );
    let slow_addr = serve(slow_app).await?;
    let mut slow_cfg = HttpMonitorRequestConfig::website(
        format!("http://{slow_addr}/slow"),
        false,
        loopback_allowlist_policy(),
    );
    slow_cfg.timeout = Duration::from_millis(80);
    let timed_out = execute_http_monitor(&slow_cfg).await;
    assert!(!timed_out.is_online);
    assert!(timed_out.is_timeout);
    assert_eq!(timed_out.failure_cause, "Timeout Error.");
    let d = timed_out.request_failed_details.ok_or("missing details")?;
    assert_eq!(d.failed_phase, RequestFailedPhase::RequestTimeout);
    assert_eq!(d.error_code.as_deref(), Some("ETIMEDOUT"));
    assert_eq!(d.error_description, DESC_REQUEST_TIMED_OUT);

    // 4. Expired TLS certificate (signed by trusted CA)
    let ca = crate::test_support::TestCa::new()?;
    let (exp_cert, exp_key) = crate::test_support::expired_localhost_leaf(&ca)?;
    let (exp_addr, exp_task) =
        crate::test_support::serve_https_with_cert(exp_cert, exp_key, "{}").await?;
    let mut exp_cfg = HttpMonitorRequestConfig::website(
        format!("https://localhost:{}/", exp_addr.port()),
        false,
        localhost_policy(),
    );
    exp_cfg.trusted_cas = TrustedCas::from_pem(&ca.pem()).0;
    let expired = execute_http_monitor(&exp_cfg).await;
    exp_task.abort();
    assert!(!expired.is_online);
    assert_eq!(expired.failure_cause, "SSL Certificate Expired.");
    let d = expired.request_failed_details.ok_or("missing details")?;
    assert_eq!(d.failed_phase, RequestFailedPhase::CertificateError);
    assert_eq!(d.error_code.as_deref(), Some("CERT_HAS_EXPIRED"));
    assert_eq!(d.error_description, DESC_CERTIFICATE_EXPIRED);

    // 5. Self-signed TLS certificate
    let (ss_cert, ss_key) = crate::test_support::self_signed_localhost_leaf()?;
    let (ss_addr, ss_task) =
        crate::test_support::serve_https_with_cert(ss_cert, ss_key, "{}").await?;
    let ss_cfg = HttpMonitorRequestConfig::website(
        format!("https://localhost:{}/", ss_addr.port()),
        false,
        localhost_policy(),
    );
    let self_signed = execute_http_monitor(&ss_cfg).await;
    ss_task.abort();
    assert!(!self_signed.is_online);
    assert_eq!(self_signed.failure_cause, "Self Signed Certificate.");
    let d = self_signed
        .request_failed_details
        .ok_or("missing details")?;
    assert_eq!(d.failed_phase, RequestFailedPhase::CertificateError);
    assert_eq!(d.error_code.as_deref(), Some("SELF_SIGNED_CERT"));
    assert_eq!(d.error_description, DESC_SELF_SIGNED_CERT);

    // 6. Unknown CA TLS certificate (leaf signed by untrusted CA)
    let untrusted_ca = crate::test_support::TestCa::new()?;
    let (ua_addr, ua_task) = crate::test_support::serve_https(&untrusted_ca, "{}").await?;
    let ua_cfg = HttpMonitorRequestConfig::website(
        format!("https://localhost:{}/", ua_addr.port()),
        false,
        localhost_policy(),
    );
    let unknown_ca = execute_http_monitor(&ua_cfg).await;
    ua_task.abort();
    assert!(!unknown_ca.is_online);
    assert_eq!(
        unknown_ca.failure_cause,
        "SSL Certificate Signed By Unknown Authority."
    );
    let d = unknown_ca.request_failed_details.ok_or("missing details")?;
    assert_eq!(d.failed_phase, RequestFailedPhase::CertificateError);
    assert_eq!(d.error_code.as_deref(), Some("CERT_UNKNOWN_AUTHORITY"));
    assert_eq!(d.error_description, DESC_CERT_UNKNOWN_AUTHORITY);

    // 7. Proxy 407 authentication refusal without leaking proxy address
    let unused: SocketAddr = "127.0.0.1:9".parse()?;
    let proxy_407 = FakeProxy::start(
        unused,
        ProxyAnswer::Answers("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n"),
        None,
    )
    .await?;
    let mut cfg_407 =
        HttpMonitorRequestConfig::website("https://localhost:8443/", false, localhost_policy());
    cfg_407.proxy = through("https", &proxy_407, "")?;
    let res_407 = execute_http_monitor(&cfg_407).await;
    assert!(!res_407.is_online);
    assert!(!res_407
        .failure_cause
        .contains(&proxy_407.url.port().unwrap_or(0).to_string()));
    assert_eq!(
        res_407.failure_cause,
        "The outbound proxy answered HTTP/1.1 407 Proxy Authentication Required: it did not take OneUptime's user name and password, so the request to localhost:8443 was not sent. Ask whoever runs this OneUptime server to check the user name and password in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY."
    );

    // 8. Endpoint that is NOT an HTTP proxy (SSH banner)
    let proxy_ssh = FakeProxy::start(
        unused,
        ProxyAnswer::Answers("SSH-2.0-OpenSSH_9.0\r\n\r\n"),
        None,
    )
    .await?;
    let mut cfg_ssh =
        HttpMonitorRequestConfig::website("https://localhost:8443/", false, localhost_policy());
    cfg_ssh.proxy = through("https", &proxy_ssh, "")?;
    let res_ssh = execute_http_monitor(&cfg_ssh).await;
    assert!(!res_ssh.is_online);
    assert!(!res_ssh
        .failure_cause
        .contains(&proxy_ssh.url.port().unwrap_or(0).to_string()));
    assert_eq!(
        res_ssh.failure_cause,
        "The outbound proxy did not open a connection to localhost:8443, so the request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host."
    );

    // 9. Proxy that closes before CONNECT response
    let proxy_eof = FakeProxy::start(unused, ProxyAnswer::Closes, None).await?;
    let mut cfg_eof =
        HttpMonitorRequestConfig::website("https://localhost:8443/", false, localhost_policy());
    cfg_eof.proxy = through("https", &proxy_eof, "")?;
    let res_eof = execute_http_monitor(&cfg_eof).await;
    assert!(!res_eof.is_online);
    assert_eq!(
        res_eof.failure_cause,
        "Proxy connection ended before receiving CONNECT response"
    );

    // 10. Probe-side network errors (EADDRNOTAVAIL / EAFNOSUPPORT / ENETUNREACH)
    let (v6_na, v6_na_det) = classify_probe_network_failure(
        ProbeNetworkFailureKind::NoSourceAddress,
        "2001:db8::1",
        true,
        "connect EADDRNOTAVAIL 2001:db8::1:443",
    );
    assert!(v6_na.starts_with("This probe could not open an IPv6 connection from its own side"));
    assert_eq!(v6_na_det.error_code.as_deref(), Some("EADDRNOTAVAIL"));
    assert_eq!(
        v6_na_det.error_description,
        DESC_PROBE_COULD_NOT_CONNECT_IPV6
    );

    let (v6_af, v6_af_det) = classify_probe_network_failure(
        ProbeNetworkFailureKind::AddressFamilyNotSupported,
        "2001:db8::1",
        true,
        "connect EAFNOSUPPORT 2001:db8::1:443",
    );
    assert!(v6_af.starts_with("This probe cannot send IPv6 traffic"));
    assert_eq!(v6_af_det.error_code.as_deref(), Some("EAFNOSUPPORT"));
    assert_eq!(v6_af_det.error_description, DESC_PROBE_CANNOT_SEND_IPV6);

    let (v6_nu, v6_nu_det) = classify_probe_network_failure(
        ProbeNetworkFailureKind::NetworkUnreachable,
        "2001:db8::1",
        true,
        "connect ENETUNREACH 2001:db8::1:443",
    );
    assert!(v6_nu.starts_with("This probe could not reach 2001:db8::1 over IPv6"));
    assert_eq!(v6_nu_det.error_code.as_deref(), Some("ENETUNREACH"));
    assert_eq!(v6_nu_det.error_description, DESC_NO_IPV6_ROUTE);

    let (v4_nu, v4_nu_det) = classify_probe_network_failure(
        ProbeNetworkFailureKind::NetworkUnreachable,
        "198.51.100.1",
        false,
        "connect ENETUNREACH 198.51.100.1:80",
    );
    assert_eq!(v4_nu, "connect ENETUNREACH 198.51.100.1:80");
    assert_eq!(v4_nu_det.error_description, DESC_NETWORK_UNREACHABLE);
    Ok(())
}

#[tokio::test]
async fn private_network_and_always_blocked_literal_ips_use_exact_egress_guard_wording(
) -> Result<(), crate::test_support::BoxError> {
    let opaque_policy = SsrfPolicy {
        allow_private_networks: false,
        opaque_errors: true,
        ..SsrfPolicy::default()
    };

    for (is_global, billing, expected_hint) in [
        (
            false,
            false,
            " Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it.",
        ),
        (
            true,
            false,
            " Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it (probes.<name>.allowPrivateNetworkMonitors in the Helm chart). This is a global probe, so that allows it for every project on this instance; otherwise, select a private probe deployed on that network.",
        ),
        (
            true,
            true,
            " Global probes cannot monitor private network addresses. Deploy and select a private probe for this target.",
        ),
    ] {
        let hint = private_network_refusal_hint(is_global, billing);
        assert_eq!(hint, expected_hint);

        // Private RFC 1918 literal IP reports Node EgressGuard reason + probe-mode hint.
        let cfg = HttpMonitorRequestConfig::website(
            "http://10.12.34.56/",
            false,
            opaque_policy.clone(),
        )
        .with_private_network_hint(hint);
        let res = execute_http_monitor(&cfg).await;
        assert!(!res.is_online);
        assert_eq!(
            res.failure_cause,
            format!(
                "Monitor target host 10.12.34.56 is not allowed: private network address.{expected_hint}"
            )
        );
        assert_eq!(res.response_code, None);
        assert_eq!(res.response_body, None);
        assert!(res.response_headers.is_empty());

        // Always-blocked reserved address (`ProbeExecution.spec.ts:397`) reports exact
        // `"is not allowed: reserved address"` under BOTH strict and allow-private policies.
        for allow_private in [false, true] {
            let policy = SsrfPolicy {
                allow_private_networks: allow_private,
                opaque_errors: !allow_private,
                ..SsrfPolicy::default()
            };
            let reserved_cfg =
                HttpMonitorRequestConfig::website("http://240.0.0.1/", false, policy)
                    .with_private_network_hint(hint);
            let reserved_res = execute_http_monitor(&reserved_cfg).await;
            assert!(!reserved_res.is_online);
            assert_eq!(
                reserved_res.failure_cause,
                "Monitor target host 240.0.0.1 is not allowed: reserved address."
            );
            assert!(reserved_res
                .failure_cause
                .contains("is not allowed: reserved address"));
            assert_eq!(reserved_res.response_code, None);
            assert_eq!(reserved_res.response_body, None);
            assert!(reserved_res.response_headers.is_empty());
        }

        // Forbidden IP (IMDS) reports exact link-local reason and does NOT get private hint.
        let imds_cfg = HttpMonitorRequestConfig::website(
            "http://169.254.169.254/latest/meta-data/",
            false,
            opaque_policy.clone(),
        )
        .with_private_network_hint(hint);
        let imds_res = execute_http_monitor(&imds_cfg).await;
        assert!(!imds_res.is_online);
        assert_eq!(
            imds_res.failure_cause,
            "Monitor target host 169.254.169.254 is not allowed: link-local address (cloud metadata range)."
        );

        // DNS failure under opaque policy stays opaque and does NOT get private hint.
        let dns_cfg = HttpMonitorRequestConfig::website(
            "http://nonexistent.invalid.test./",
            false,
            opaque_policy.clone(),
        )
        .with_private_network_hint(hint);
        let dns_res = execute_http_monitor(&dns_cfg).await;
        assert!(!dns_res.is_online);
        assert_eq!(dns_res.failure_cause, "Target could not be reached.");
    }
    Ok(())
}

#[tokio::test]
async fn website_and_api_retry_error_statuses_unless_marked_healthy(
) -> Result<(), crate::test_support::BoxError> {
    let calls = Arc::new(AtomicUsize::new(0));
    let flaky_calls = Arc::clone(&calls);
    let healthy_calls = Arc::new(AtomicUsize::new(0));
    let hc = Arc::clone(&healthy_calls);

    let app = Router::new()
        .route(
            "/flaky",
            get(move || {
                let n = flaky_calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n < 2 {
                        (StatusCode::SERVICE_UNAVAILABLE, "overloaded")
                    } else {
                        (StatusCode::OK, "recovered")
                    }
                }
            }),
        )
        .route(
            "/expected-401",
            get(move || {
                hc.fetch_add(1, Ordering::SeqCst);
                async move { (StatusCode::UNAUTHORIZED, "login required") }
            }),
        );
    let addr = serve(app).await?;

    // 503 fails twice then recovers on attempt 3.
    let mut cfg = HttpMonitorRequestConfig::website(
        format!("http://{addr}/flaky"),
        false,
        loopback_allowlist_policy(),
    );
    cfg.retries = 2;
    cfg.retry_delay = Duration::ZERO;
    let res = execute_http_monitor(&cfg).await;
    assert!(res.is_online);
    assert_eq!(res.response_code, Some(200));
    assert_eq!(res.total_attempts, 3);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        res.probe_attempts[0].failure_cause.as_deref(),
        Some("Request failed with status code 503")
    );
    assert_eq!(res.probe_attempts[2].failure_cause, None);

    // 401 listed in healthy_error_status_codes is NOT retried.
    let mut healthy_cfg = HttpMonitorRequestConfig::api(
        format!("http://{addr}/expected-401"),
        Method::GET,
        BTreeMap::new(),
        ApiRequestBody::None,
        loopback_allowlist_policy(),
    );
    healthy_cfg.retries = 2;
    healthy_cfg.retry_delay = Duration::ZERO;
    healthy_cfg.healthy_error_status_codes = Some(vec![StatusCodeRange { min: 401, max: 401 }]);
    let res401 = execute_http_monitor(&healthy_cfg).await;
    assert!(res401.is_online);
    assert_eq!(res401.response_code, Some(401));
    assert_eq!(res401.total_attempts, 1);
    assert_eq!(healthy_calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn api_body_formats_headers_redirects_and_head_fallback_match_node(
) -> Result<(), crate::test_support::BoxError> {
    let app = Router::new()
        .route(
            "/inspect",
            axum::routing::any(|req: axum::extract::Request| async move {
                let method = req.method().as_str().to_string();
                let ct = req
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let accept = req
                    .headers()
                    .get(header::ACCEPT)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let ua = req
                    .headers()
                    .get(header::USER_AGENT)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                    .await
                    .unwrap_or_default();
                let body = String::from_utf8_lossy(&bytes).into_owned();
                Json(json!({
                    "method": method,
                    "contentType": ct,
                    "accept": accept,
                    "userAgent": ua,
                    "body": body,
                }))
            }),
        )
        .route(
            "/redir-302-put",
            axum::routing::any(|| async {
                (StatusCode::FOUND, [(header::LOCATION, "/inspect")], "")
            }),
        )
        .route(
            "/head-400",
            axum::routing::any(|req: axum::extract::Request| async move {
                if req.method() == Method::HEAD {
                    (StatusCode::BAD_REQUEST, "no head").into_response()
                } else {
                    (StatusCode::OK, Json(json!({ "fellBack": true }))).into_response()
                }
            }),
        );
    let addr = serve(app).await?;
    let base = format!("http://{addr}");

    // 1. JSON5 body -> strict JSON + default Content-Type, Accept, and User-Agent.
    let json5_cfg = HttpMonitorRequestConfig::api(
        format!("{base}/inspect"),
        Method::POST,
        BTreeMap::new(),
        ApiRequestBody::JsonText(
            "{ // comment\n  unquoted: 'hello', trailing: [1, 2,], }".to_string(),
        ),
        loopback_allowlist_policy(),
    );
    let r1 = execute_http_monitor(&json5_cfg).await;
    assert!(r1.is_online, "{}", r1.failure_cause);
    let b1 = r1.json().ok_or("missing body")?;
    assert_eq!(b1["contentType"], DEFAULT_JSON_CONTENT_TYPE);
    assert_eq!(b1["accept"], "application/json");
    assert!(b1["userAgent"]
        .as_str()
        .is_some_and(|ua| ua.starts_with("OneUptime-Probe/")));
    let parsed_sent: Value = serde_json::from_str(b1["body"].as_str().unwrap_or(""))?;
    assert_eq!(
        parsed_sent,
        json!({ "unquoted": "hello", "trailing": [1, 2] })
    );
    // An address needs no lookup, and plain HTTP no handshake.
    let timings = r1.http_timings.ok_or("missing timings")?;
    assert_eq!(timings.dns_lookup_in_ms, None);
    assert!(timings.tcp_connect_in_ms.is_some());
    assert_eq!(timings.tls_handshake_in_ms, None);
    assert!(timings.time_to_first_byte_in_ms.is_some());

    // 2. Form Content-Type URL-encodes a JSON object body: its fields in their order, a repeated
    // one in its first place with its last value, and each value but a text as it is written.
    let mut form_headers = BTreeMap::new();
    form_headers.insert(
        "Content-Type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    );
    let form_cfg = HttpMonitorRequestConfig::api(
        format!("{base}/inspect"),
        Method::POST,
        form_headers,
        ApiRequestBody::JsonText(
            r#"{"scope":"read","grant_type":"client_credentials","7":12345678901234567890,
                "rate":1.0,"none":null,"filter":{"b":[1],"a":"é"},"scope":"read write"}"#
                .to_string(),
        ),
        loopback_allowlist_policy(),
    );
    let r2 = execute_http_monitor(&form_cfg).await;
    assert!(r2.is_online, "{}", r2.failure_cause);
    let b2 = r2.json().ok_or("missing body")?;
    assert_eq!(b2["contentType"], "application/x-www-form-urlencoded");
    assert_eq!(
        b2["body"],
        "scope=read+write&grant_type=client_credentials&7=12345678901234567890&rate=1.0&none=null\
         &filter=%7B%22b%22%3A%5B1%5D%2C%22a%22%3A%22%C3%A9%22%7D"
    );

    // 3. Text body sends byte-for-byte with text/plain;charset=UTF-8.
    let text_cfg = HttpMonitorRequestConfig::api(
        format!("{base}/inspect"),
        Method::POST,
        BTreeMap::new(),
        ApiRequestBody::Text("<xml>ok</xml>".to_string()),
        loopback_allowlist_policy(),
    );
    let r3 = execute_http_monitor(&text_cfg).await;
    assert!(r3.is_online, "{}", r3.failure_cause);
    let b3 = r3.json().ok_or("missing body")?;
    assert_eq!(b3["contentType"], DEFAULT_TEXT_CONTENT_TYPE);
    assert_eq!(b3["body"], "<xml>ok</xml>");

    // 4. Invalid JSON fails immediately with Node's exact failureCause without sending.
    let bad_json_cfg = HttpMonitorRequestConfig::api(
        format!("{base}/inspect"),
        Method::POST,
        BTreeMap::new(),
        ApiRequestBody::JsonText("{ not valid json".to_string()),
        loopback_allowlist_policy(),
    );
    let r4 = execute_http_monitor(&bad_json_cfg).await;
    assert!(!r4.is_online);
    assert_eq!(r4.failure_cause, REQUEST_BODY_NOT_JSON_CAUSE);
    assert_eq!(r4.total_attempts, 1);

    // 5. doNotFollowRedirects returns the 302 directly.
    let mut no_follow = HttpMonitorRequestConfig::website(
        format!("{base}/redir-302-put"),
        false,
        loopback_allowlist_policy(),
    );
    no_follow.follow_redirects = false;
    let r5 = execute_http_monitor(&no_follow).await;
    assert!(r5.is_online);
    assert_eq!(r5.response_code, Some(302));
    assert_eq!(
        r5.response_headers.get("location").map(String::as_str),
        Some("/inspect")
    );

    // 6. 302 redirect preserves PUT method and body (only POST rewrites to GET).
    let put_redir = HttpMonitorRequestConfig::api(
        format!("{base}/redir-302-put"),
        Method::PUT,
        BTreeMap::new(),
        ApiRequestBody::JsonText(r#"{"k":1}"#.to_string()),
        loopback_allowlist_policy(),
    );
    let r6 = execute_http_monitor(&put_redir).await;
    assert!(r6.is_online, "{}", r6.failure_cause);
    let b6 = r6.json().ok_or("missing body")?;
    assert_eq!(b6["method"], "PUT");
    assert_eq!(b6["body"], r#"{"k":1}"#);

    // 7. HEAD API request returning 4xx falls back to GET.
    let head_cfg = HttpMonitorRequestConfig::api(
        format!("{base}/head-400"),
        Method::HEAD,
        BTreeMap::new(),
        ApiRequestBody::None,
        loopback_allowlist_policy(),
    );
    let r7 = execute_http_monitor(&head_cfg).await;
    assert!(r7.is_online, "{}", r7.failure_cause);
    assert_eq!(r7.response_code, Some(200));
    assert_eq!(r7.json(), Some(json!({ "fellBack": true })));

    Ok(())
}

#[tokio::test]
async fn allow_self_signed_and_mtls_options_are_honored_per_hop(
) -> Result<(), crate::test_support::BoxError> {
    use crate::test_support::{serve_https, TestCa};

    let ca = TestCa::new()?;
    let (addr, server_task) = serve_https(&ca, r#"{"secure":true}"#).await?;
    let url = format!("https://127.0.0.1:{}/", addr.port());

    // 1. Default (strict) fails on self-signed / untrusted CA.
    let strict = HttpMonitorRequestConfig::website(&url, false, loopback_allowlist_policy());
    let r_strict = execute_http_monitor(&strict).await;
    assert!(!r_strict.is_online);

    // 2. allow_self_signed_certificates = true succeeds on the monitor's own hostname.
    let mut allowed = HttpMonitorRequestConfig::website(&url, false, loopback_allowlist_policy());
    allowed.allow_self_signed_certificates = true;
    let r_allowed = execute_http_monitor(&allowed).await;
    assert!(r_allowed.is_online, "{}", r_allowed.failure_cause);
    assert_eq!(r_allowed.response_code, Some(200));
    assert_eq!(r_allowed.json(), Some(json!({ "secure": true })));

    // 3. Redirect to a DIFFERENT hostname does NOT inherit allowSelfSignedCertificates.
    let target_url = url.clone();
    let redirect_app = Router::new().route(
        "/hop",
        get(move || {
            let dest = target_url.clone();
            async move { (StatusCode::FOUND, [(header::LOCATION, dest)], "") }
        }),
    );
    let redir_addr = serve(redirect_app).await?;
    let mut lh_policy = loopback_allowlist_policy();
    lh_policy
        .allowlist
        .extend(AllowlistEntry::parse("localhost"));
    let mut cross_host = HttpMonitorRequestConfig::website(
        format!("http://localhost:{}/hop", redir_addr.port()),
        false,
        lh_policy,
    );
    cross_host.allow_self_signed_certificates = true;
    let r_cross = execute_http_monitor(&cross_host).await;
    assert!(
        !r_cross.is_online,
        "redirect to different hostname must still verify TLS certificate"
    );

    // 4. Invalid mTLS cert/key fails cleanly without retrying or silently dropping mTLS.
    let mut bad_mtls = HttpMonitorRequestConfig::website(&url, false, loopback_allowlist_policy());
    bad_mtls.allow_self_signed_certificates = true;
    bad_mtls.tls_client_certificate = Some("not-a-pem".to_string());
    bad_mtls.tls_client_key = Some("not-a-key".to_string());
    bad_mtls.retries = 2;
    let r_bad_mtls = execute_http_monitor(&bad_mtls).await;
    assert!(!r_bad_mtls.is_online);
    assert_eq!(r_bad_mtls.total_attempts, 1);

    server_task.abort();
    Ok(())
}

#[tokio::test]
async fn attempt_deadline_bounds_cumulative_slow_redirects_and_head_fallback(
) -> Result<(), crate::test_support::BoxError> {
    let app = Router::new()
        .route(
            "/r1",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(140)).await;
                (StatusCode::FOUND, [(header::LOCATION, "/r2")], "")
            }),
        )
        .route(
            "/r2",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(140)).await;
                (StatusCode::FOUND, [(header::LOCATION, "/r3")], "")
            }),
        )
        .route(
            "/r3",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(140)).await;
                (StatusCode::OK, "ok")
            }),
        )
        .route(
            "/head-slow",
            axum::routing::head(|| async {
                tokio::time::sleep(Duration::from_millis(180)).await;
                StatusCode::METHOD_NOT_ALLOWED
            })
            .get(|| async {
                tokio::time::sleep(Duration::from_millis(180)).await;
                (StatusCode::OK, "ok")
            }),
        );
    let addr = serve(app).await?;

    // 3 hops x 140ms = 420ms cumulative must fail against a single 280ms attempt budget.
    let mut redir_cfg = HttpMonitorRequestConfig::website(
        format!("http://{addr}/r1"),
        false,
        loopback_allowlist_policy(),
    );
    redir_cfg.timeout = Duration::from_millis(280);
    redir_cfg.retries = 0;
    let started = Instant::now();
    let redir_out = execute_http_monitor(&redir_cfg).await;
    assert!(!redir_out.is_online);
    assert!(redir_out.is_timeout, "{redir_out:?}");
    assert!(
        started.elapsed() < Duration::from_millis(800),
        "redirect chain outlived single attempt budget: {:?}",
        started.elapsed()
    );

    // HEAD (180ms -> 405) + GET (180ms -> 200) = 360ms must fail against a 260ms attempt budget.
    let mut head_cfg = HttpMonitorRequestConfig::website(
        format!("http://{addr}/head-slow"),
        true,
        loopback_allowlist_policy(),
    );
    head_cfg.timeout = Duration::from_millis(260);
    head_cfg.retries = 0;
    let head_out = execute_http_monitor(&head_cfg).await;
    assert!(!head_out.is_online);
    assert!(head_out.is_timeout, "{head_out:?}");
    Ok(())
}

#[tokio::test]
async fn duplicate_response_headers_are_joined_with_comma_space(
) -> Result<(), crate::test_support::BoxError> {
    let app = Router::new().route(
        "/multi",
        get(|| async {
            let mut headers = HeaderMap::new();
            headers.append("X-Custom", HeaderValue::from_static("val1"));
            headers.append("X-Custom", HeaderValue::from_static("val2"));
            headers.append(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            headers.append(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            (StatusCode::OK, headers, "ok")
        }),
    );
    let addr = serve(app).await?;
    let cfg = HttpMonitorRequestConfig::website(
        format!("http://{addr}/multi"),
        false,
        loopback_allowlist_policy(),
    );
    let out = execute_http_monitor(&cfg).await;
    assert!(out.is_online, "{}", out.failure_cause);
    assert_eq!(
        out.response_headers.get("x-custom").map(String::as_str),
        Some("val1, val2")
    );
    assert_eq!(
        out.response_headers
            .get("cache-control")
            .map(String::as_str),
        Some("no-cache, no-store")
    );
    Ok(())
}

#[derive(Debug)]
struct CountingResolver {
    lookups: Arc<AtomicUsize>,
    result: Result<Vec<SocketAddr>, String>,
}

#[async_trait]
impl HostResolver for CountingResolver {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<SocketAddr>, std::io::Error> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        self.result
            .clone()
            .map_err(|msg| std::io::Error::new(ErrorKind::NotFound, msg))
    }
}

#[tokio::test]
async fn pre_dns_validation_blocks_disallowed_schemes_and_internal_hosts_with_zero_dns_lookups(
) -> Result<(), crate::test_support::BoxError> {
    let lookups = Arc::new(AtomicUsize::new(0));
    let resolver = CountingResolver {
        lookups: Arc::clone(&lookups),
        result: Ok(vec![SocketAddr::from(([93, 184, 216, 34], 80))]),
    };
    let opaque_policy = SsrfPolicy {
        allow_private_networks: false,
        opaque_errors: true,
        ..SsrfPolicy::default()
    };

    // Disallowed schemes must be refused with InvalidTarget and zero DNS queries.
    for raw_url in [
        "ftp://example.com/resource",
        "gopher://metadata.google.internal/",
        "file:///etc/passwd",
    ] {
        let err = match resolve_and_validate_ssrf_with_resolver(
            raw_url,
            &opaque_policy,
            None,
            MONITOR_TARGET_LABEL,
            &resolver,
        )
        .await
        {
            Ok(ok) => return Err(format!("expected refusal for {raw_url}, got {ok:?}").into()),
            Err(err) => err,
        };
        assert_eq!(err.error_code.as_deref(), Some("INVALID_TARGET"));
        assert_eq!(err.refusal, Some(Refusal::InvalidTarget));
    }

    // Forbidden and cluster-private hostnames must be refused with Unreachable and zero DNS queries.
    for raw_url in [
        "http://metadata.google.internal/computeMetadata/v1/",
        "http://localhost/admin",
        "http://instance-data.ec2.internal/",
        "http://api.default.svc.cluster.local/health",
        "http://metrics.monitoring.svc/metrics",
        "http://redis/",
    ] {
        let err = match resolve_and_validate_ssrf_with_resolver(
            raw_url,
            &opaque_policy,
            None,
            MONITOR_TARGET_LABEL,
            &resolver,
        )
        .await
        {
            Ok(ok) => return Err(format!("expected refusal for {raw_url}, got {ok:?}").into()),
            Err(err) => err,
        };
        assert_eq!(err.error_code.as_deref(), Some("TARGET_UNREACHABLE"));
        assert_eq!(err.refusal, Some(Refusal::Unreachable));
    }

    assert_eq!(
        lookups.load(Ordering::SeqCst),
        0,
        "disallowed schemes and forbidden/private hostnames must never trigger DNS lookups"
    );

    // Under opaque_errors=true, NXDOMAIN and DNS-resolved private IP must produce the
    // exact same Refusal::Unreachable + opaque message so neither wording nor retry count
    // leaks internal DNS existence.
    let nxdomain_resolver = CountingResolver {
        lookups: Arc::clone(&lookups),
        result: Err("NXDOMAIN".to_string()),
    };
    let private_ip_resolver = CountingResolver {
        lookups: Arc::clone(&lookups),
        result: Ok(vec![SocketAddr::from(([10, 42, 0, 9], 443))]),
    };
    let nx_err = match resolve_and_validate_ssrf_with_resolver(
        "https://missing.corp.example.com/",
        &opaque_policy,
        Some(" Use a private probe."),
        MONITOR_TARGET_LABEL,
        &nxdomain_resolver,
    )
    .await
    {
        Ok(_) => return Err("expected NXDOMAIN refusal".into()),
        Err(err) => err,
    };
    let priv_err = match resolve_and_validate_ssrf_with_resolver(
        "https://existing.corp.example.com/",
        &opaque_policy,
        Some(" Use a private probe."),
        MONITOR_TARGET_LABEL,
        &private_ip_resolver,
    )
    .await
    {
        Ok(_) => return Err("expected private IP refusal".into()),
        Err(err) => err,
    };
    assert_eq!(nx_err.refusal, Some(Refusal::Unreachable));
    assert_eq!(priv_err.refusal, Some(Refusal::Unreachable));
    assert_eq!(nx_err.error_code, priv_err.error_code);
    assert_eq!(nx_err.failure_cause, "Target could not be reached.");
    assert_eq!(priv_err.failure_cause, "Target could not be reached.");

    // End-to-end execute_http_monitor with retries=2 must perform exactly 1 attempt for both
    // forbidden/private names and NXDOMAIN under opaque_errors=true (no retry-count oracle),
    // and A4-T7-08: zero `response_time_in_ms` on sanitized Refusal::Unreachable refusals to
    // close the DNS timing oracle.
    for (url, expect_zero_timing) in [
        ("ftp://example.com/", false),
        ("http://metadata.google.internal/", true),
        ("http://foo.cluster.local/", true),
        ("http://redis/", true),
        ("http://definitely-nonexistent-r2-t8-07.invalid./", true),
    ] {
        let mut cfg = HttpMonitorRequestConfig::website(url, false, opaque_policy.clone());
        cfg.retries = 2;
        cfg.retry_delay = Duration::from_millis(1);
        let out = execute_http_monitor(&cfg).await;
        assert!(!out.is_online);
        assert_eq!(
            out.probe_attempts.len(),
            1,
            "expected 1 attempt (0 retries) for {url}, got {}",
            out.probe_attempts.len()
        );
        assert_eq!(out.total_attempts, 1);
        if expect_zero_timing {
            assert_eq!(
                out.refusal,
                Some(Refusal::Unreachable),
                "expected Refusal::Unreachable for {url}"
            );
            assert_eq!(
                out.response_time_in_ms, 0.0,
                "sanitized SSRF refusal must zero outcome response_time_in_ms for {url}"
            );
            assert_eq!(
                out.probe_attempts[0].response_time_in_ms,
                Some(0.0),
                "sanitized SSRF refusal must zero attempt response_time_in_ms for {url}"
            );
        }
    }

    Ok(())
}

fn der_tlv_test(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    if body.len() < 0x80 {
        out.push(body.len() as u8);
    } else if body.len() <= 0xff {
        out.push(0x81);
        out.push(body.len() as u8);
    } else {
        out.push(0x82);
        out.push((body.len() >> 8) as u8);
        out.push((body.len() & 0xff) as u8);
    }
    out.extend_from_slice(body);
    out
}

fn build_pkcs8_pbes2_pem_with_iterations(iterations: u32) -> String {
    const OID_PBES2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0d];
    const OID_PBKDF2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0c];
    const OID_HMAC_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x09];
    const OID_AES256_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2a];

    let iter_be = iterations.to_be_bytes();
    let iter_trimmed = iter_be
        .iter()
        .position(|&b| b != 0)
        .map_or(&iter_be[3..], |idx| &iter_be[idx..]);
    let mut iter_der = Vec::with_capacity(iter_trimmed.len() + 1);
    if iter_trimmed.first().is_some_and(|&b| b & 0x80 != 0) {
        iter_der.push(0x00);
    }
    iter_der.extend_from_slice(iter_trimmed);

    let mut pbkdf2_inner = Vec::new();
    pbkdf2_inner.extend_from_slice(&der_tlv_test(0x04, b"12345678"));
    pbkdf2_inner.extend_from_slice(&der_tlv_test(0x02, &iter_der));
    pbkdf2_inner.extend_from_slice(&der_tlv_test(0x02, &[32]));
    pbkdf2_inner.extend_from_slice(&der_tlv_test(0x30, &der_tlv_test(0x06, OID_HMAC_SHA256)));

    let mut kdf_seq = der_tlv_test(0x06, OID_PBKDF2);
    kdf_seq.extend_from_slice(&der_tlv_test(0x30, &pbkdf2_inner));

    let mut enc_seq = der_tlv_test(0x06, OID_AES256_CBC);
    enc_seq.extend_from_slice(&der_tlv_test(0x04, &[0u8; 16]));

    let mut pbes2_params = der_tlv_test(0x30, &kdf_seq);
    pbes2_params.extend_from_slice(&der_tlv_test(0x30, &enc_seq));

    let mut alg_id = der_tlv_test(0x06, OID_PBES2);
    alg_id.extend_from_slice(&der_tlv_test(0x30, &pbes2_params));

    let mut top = der_tlv_test(0x30, &alg_id);
    top.extend_from_slice(&der_tlv_test(0x04, &[0u8; 16]));
    let der = der_tlv_test(0x30, &top);
    format!(
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\n{}\n-----END ENCRYPTED PRIVATE KEY-----\n",
        STANDARD.encode(&der)
    )
}

#[tokio::test]
async fn mtls_pkcs8_pbkdf2_iteration_cap_and_hoisted_spawn_blocking_across_retries(
) -> Result<(), crate::test_support::BoxError> {
    // A key that would hold a processor for long is refused at once.
    let excessive_pem = build_pkcs8_pbes2_pem_with_iterations(1_000_001);

    // Client identity decryption runs once across retries and offloads to Tokio's blocking pool.
    let (cert_der, key_der) = self_signed_localhost_leaf()?;
    let cert_pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        STANDARD.encode(&cert_der)
    );
    let key_pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(key_der.secret_der())
    );

    let req_calls = Arc::new(AtomicUsize::new(0));
    let req_calls_srv = Arc::clone(&req_calls);
    let app = Router::new().route(
        "/flaky-mtls",
        get(move || {
            let n = req_calls_srv.fetch_add(1, Ordering::SeqCst);
            async move {
                if n < 2 {
                    (StatusCode::SERVICE_UNAVAILABLE, "retry-me")
                } else {
                    (StatusCode::OK, "ok")
                }
            }
        }),
    );
    let addr = serve(app).await?;

    let mut cfg = HttpMonitorRequestConfig::website(
        format!("http://{addr}/flaky-mtls"),
        false,
        loopback_allowlist_policy(),
    );
    cfg.retries = 2;
    cfg.retry_delay = Duration::from_millis(1);
    cfg.tls_client_certificate = Some(cert_pem.clone());
    cfg.tls_client_key = Some(key_pem.clone());

    let identity_loads = Arc::new(AtomicUsize::new(0));
    let identity_loads_cb = Arc::clone(&identity_loads);
    let out = execute_http_monitor_with_identity_loader(&cfg, || {
        identity_loads_cb.fetch_add(1, Ordering::SeqCst);
        load_client_identity_async(
            cfg.tls_client_certificate.as_deref(),
            cfg.tls_client_key.as_deref(),
            cfg.tls_client_key_passphrase.as_deref(),
        )
    })
    .await;
    assert!(out.is_online, "{}", out.failure_cause);
    assert_eq!(out.total_attempts, 3);
    assert_eq!(req_calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        identity_loads.load(Ordering::SeqCst),
        1,
        "client identity must be parsed/decrypted once per monitor step, not once per retry"
    );

    // Nor is it read again when the probe's own code fails on it, and the check says so.
    let unread = execute_http_monitor_with_identity_loader(&cfg, || async {
        std::panic::resume_unwind(Box::new("index out of bounds"))
    })
    .await;
    assert!(!unread.is_online);
    assert_eq!(
        unread.failure_cause,
        "The probe could not read the client certificate or its key."
    );
    assert_eq!(unread.total_attempts, 1);
    let error = load_client_identity(Some(&cert_pem), Some(&excessive_pem), Some("secret"))
        .err()
        .unwrap_or_default();
    assert!(error.contains("1000001 rounds of hashing"), "{error}");

    // Invalid mTLS key must fail immediately on attempt 1 without retrying.
    let mut bad_cfg = HttpMonitorRequestConfig::website(
        format!("http://{addr}/flaky-mtls"),
        false,
        loopback_allowlist_policy(),
    );
    bad_cfg.retries = 2;
    bad_cfg.retry_delay = Duration::from_millis(1);
    bad_cfg.tls_client_certificate = Some(cert_pem);
    bad_cfg.tls_client_key = Some(excessive_pem);
    bad_cfg.tls_client_key_passphrase = Some("secret".to_string());
    let bad_out = execute_http_monitor(&bad_cfg).await;
    assert!(!bad_out.is_online);
    assert_eq!(bad_out.total_attempts, 1);
    assert_eq!(bad_out.refusal, Some(Refusal::InvalidTarget));
    assert_eq!(
        bad_out
            .request_failed_details
            .as_ref()
            .and_then(|d| d.error_code.as_deref()),
        Some("TLS_CLIENT_AUTH_INVALID")
    );
    Ok(())
}
