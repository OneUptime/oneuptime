//! What Node's StartServer puts in front of every route.

use std::io::Write as _;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::{get as route_get, post as route_post};
use axum::Router;
use flate2::write::GzEncoder;
use flate2::Compression;
use futures::channel::mpsc;
use futures::SinkExt as _;
use http_body_util::BodyExt as _;
use ou_app::http::{
    hostname_of, hsts_max_age, is_api_path, is_never_pinned, not_found, not_ready, wrap,
    HttpSettings, DEFAULT_HSTS_MAX_AGE_SECONDS,
};
use ou_config::EnvSource;
use ou_notifications::router::{notification_router, NotificationRouterState};
use parking_lot::Mutex;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

use crate::support::{config, get, request, send, Answer, TestResult, LIMIT};

#[test]
fn the_settings_are_read_as_node_reads_them() -> TestResult {
    assert_eq!(hsts_max_age(None), DEFAULT_HSTS_MAX_AGE_SECONDS);
    assert_eq!(hsts_max_age(Some(" 120 ")), 120);
    assert_eq!(hsts_max_age(Some("12x")), DEFAULT_HSTS_MAX_AGE_SECONDS);
    assert_eq!(
        hsts_max_age(Some("99999999999999999999999")),
        DEFAULT_HSTS_MAX_AGE_SECONDS
    );
    assert_eq!(hostname_of(""), None);
    assert_eq!(hostname_of("a b"), None);
    assert_eq!(hostname_of("[::1]:80"), Some("[::1]".into()));
    assert_eq!(hostname_of("[::1"), None);
    assert_eq!(hostname_of("Example.COM.:443"), Some("example.com".into()));
    assert_eq!(hostname_of(":80"), None);
    assert!(is_never_pinned("localhost"));
    assert!(is_never_pinned("app.localhost"));
    assert!(is_never_pinned("10.0.0.1"));
    assert!(is_never_pinned("[::1]"));
    assert!(!is_never_pinned("example.com"));
    assert!(is_api_path("/API"));
    assert!(is_api_path("/api/x"));
    assert!(!is_api_path("/apix"));

    let https = EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
        ("HSTS_MAX_AGE_SECONDS", "60"),
    ]);
    let settings = HttpSettings::new(&config(&https)?, &https);
    assert_eq!(settings.hsts, Some(("oneuptime.example.com".into(), 60)));
    let local = EnvSource::from_pairs([("HOST", "localhost"), ("HTTP_PROTOCOL", "https")]);
    assert_eq!(HttpSettings::new(&config(&local)?, &local).hsts, None);
    Ok(())
}

#[tokio::test]
async fn every_answer_carries_node_s_headers() -> TestResult {
    let env = EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]);
    let routes = Router::new()
        .route("/api/plain", route_get(|| async { "plain" }))
        .route(
            "/api/kept",
            route_get(|| async { ([("cache-control", "max-age=5")], "kept") }),
        )
        .route(
            "/api/pragma",
            route_get(|| async { ([("pragma", "custom")], "pragma") }),
        )
        .route("/page", route_get(|| async { "page" }));
    let router = wrap(routes, &HttpSettings::new(&config(&env)?, &env));

    let api = get(&router, "/api/plain", &[("host", "oneuptime.example.com")]).await?;
    assert_eq!(
        api.header("cache-control"),
        "no-store, no-cache, must-revalidate"
    );
    assert_eq!(api.header("pragma"), "no-cache");
    assert_eq!(api.header("expires"), "0");
    assert_eq!(api.header("x-content-type-options"), "nosniff");
    assert_eq!(api.header("strict-transport-security"), "max-age=31536000");
    assert!(!api.header("x-request-id").is_empty());

    let kept = get(
        &router,
        "/api/kept",
        &[("x-request-id", "0123abcd-request")],
    )
    .await?;
    assert_eq!(kept.header("cache-control"), "max-age=5");
    assert_eq!(kept.header("x-request-id"), "0123abcd-request");
    assert_eq!(kept.header("strict-transport-security"), "");
    let pragma = get(&router, "/api/pragma", &[]).await?;
    assert_eq!(pragma.header("pragma"), "custom");
    let page = get(&router, "/page", &[("host", "other.example.com")]).await?;
    assert_eq!(page.header("cache-control"), "");
    assert_eq!(page.header("strict-transport-security"), "");

    let preflight = send(
        &router,
        request(
            Method::OPTIONS,
            "/api/plain",
            &[
                ("origin", "https://a.example.com"),
                ("access-control-request-method", "POST"),
            ],
        )?,
    )
    .await?;
    assert!(!preflight.header("access-control-allow-methods").is_empty());
    Ok(())
}

#[tokio::test]
async fn unrouted_requests_answer_as_node_does() -> TestResult {
    let uri: axum::http::Uri = "/nothing?x=1".parse()?;
    let missing = not_found(&uri);
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let told = missing.into_body().collect().await?.to_bytes();
    let told: serde_json::Value = serde_json::from_slice(&told)?;
    assert_eq!(told["message"], "Page not found - /nothing?x=1");
    let starting = not_ready().into_response();
    assert_eq!(starting.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        starting.headers().get("retry-after").map(|v| v.as_bytes()),
        Some(&b"5"[..])
    );
    Ok(())
}

/// What `router` answers, within `wait`, a POST to `uri` whose body comes in chunks with no
/// length - `sent` bytes of it, and never its end: `None` when no answer came, the route still
/// waiting for the rest.
async fn answer_with_the_rest_unsent(
    router: &Router,
    uri: &str,
    headers: &[(&str, &str)],
    sent: usize,
    wait: Duration,
) -> TestResult<Option<Answer>> {
    let (mut chunks, body) = mpsc::channel::<Result<Bytes, std::io::Error>>(1);
    let feeding = tokio::spawn(async move {
        let chunk = Bytes::from(vec![b'x'; 64 * 1024]);
        let mut left = sent;
        while left > 0 {
            let size = left.min(chunk.len());
            if chunks.send(Ok(chunk.slice(..size))).await.is_err() {
                return;
            }
            left -= size;
        }
        // Held open: the body never ends.
        std::future::pending::<()>().await;
    });
    let mut builder = Request::builder().method(Method::POST).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let answer =
        tokio::time::timeout(wait, send(router, builder.body(Body::from_stream(body))?)).await;
    feeding.abort();
    answer.ok().transpose()
}

/// A JSON array of `inner` empty arrays: `inner + 1` JSON values.
fn arrays(inner: usize) -> String {
    format!("[{}]", vec!["[]"; inner].join(","))
}

/// A route that reads its body line by line holds it to limits of its own: the values of all its
/// lines together are not counted before it.
#[tokio::test]
async fn a_body_of_many_lines_is_left_to_the_route_that_reads_it() -> TestResult {
    let env = EnvSource::from_pairs([("HOST", "oneuptime.example.com")]);
    let length = |body: Body| async move {
        let read = body.collect().await;
        read.map(|read| read.to_bytes().len().to_string())
            .map_err(|_| StatusCode::BAD_REQUEST)
    };
    let router = wrap(
        Router::new().fallback(length),
        &HttpSettings::new(&config(&env)?, &env),
    );
    let lines = |count: usize| "{\"n\":1}\n".repeat(count);
    let many = Bytes::from(lines(600_000));
    for (uri, content_type) in [
        ("/telemetry/fluentd/v1/logs", "application/x-ndjson"),
        ("/telemetry/syslog/v1/logs", "text/plain"),
        (
            "/telemetry/security-events/v1/ingest",
            "application/x-ndjson",
        ),
        ("/telemetry/vercel/v1/logs", "application/x-ndjson"),
        ("/telemetry/loki/api/v1/push", "application/json"),
        ("/telemetry/datadog/api/v2/logs", "application/json"),
        ("/services/collector/event", "application/json"),
        ("/otlp/v1/logs", "application/json"),
        ("/telemetry-writer/insert", "application/x-ndjson"),
    ] {
        let post = Request::post(uri)
            .header("content-type", content_type)
            .body(Body::from(many.clone()))?;
        let answer = send(&router, post).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri}: {}", answer.body);
        assert_eq!(answer.body, many.len().to_string(), "{uri}");
    }
    // A body that is read as a whole is counted whole.
    let post = Request::post("/api/monitor").body(Body::from(lines(60_000)))?;
    let answer = send(&router, post).await?;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(answer.body.contains("JSON values"), "{}", answer.body);
    Ok(())
}

/// A webhook route: the headers its requests are signed with, and the most bytes and JSON
/// values Node read of its body.
struct WebhookRoute<'a> {
    uri: &'a str,
    signed: Vec<(&'a str, &'a str)>,
    bytes: usize,
    values: &'a str,
}

/// A webhook's body is read only as Node read it before routing (`RequestBodyLimit.ts`,
/// `AppBodyParsers`), through the server's own middleware and the notification routes it
/// mounts: Slack's requests, whose signature is checked over the body, to the ordinary 1 MiB
/// and 100,000 JSON values; WhatsApp's status webhook to the notification routes' 50 MiB and
/// million values under `/api/notification`, and to the ordinary limits at the root. A body
/// with no length is waited for up to the limit, and refused as too large past it with the rest
/// never sent; JSON holding more values than the route reads is refused before it is parsed.
#[tokio::test]
async fn a_webhooks_body_is_read_no_further_than_node_read_it() -> TestResult {
    const MIB: usize = 1024 * 1024;
    let env = EnvSource::from_pairs([("HOST", "oneuptime.example.com")]);
    let state = NotificationRouterState {
        slack_signing_secret: Some("slack-signing-secret".to_string()),
        whatsapp_app_secret: Some("whatsapp-app-secret".to_string()),
        ..NotificationRouterState::default()
    };
    let router = wrap(
        notification_router(Arc::new(state)),
        &HttpSettings::new(&config(&env)?, &env),
    );
    // Fresh and well formed, so Slack's check goes on to read the body it is over.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .to_string();
    let slack_signature = format!("v0={}", "0".repeat(64));
    let meta_signature = format!("sha256={}", "0".repeat(64));
    let slack = vec![
        ("x-slack-request-timestamp", now.as_str()),
        ("x-slack-signature", slack_signature.as_str()),
    ];
    let whatsapp = vec![("x-hub-signature-256", meta_signature.as_str())];
    let routes = [
        WebhookRoute {
            uri: "/api/slack/events",
            signed: slack.clone(),
            bytes: MIB,
            values: "100,000",
        },
        WebhookRoute {
            uri: "/api/slack/interactive",
            signed: slack,
            bytes: MIB,
            values: "100,000",
        },
        WebhookRoute {
            uri: "/api/notification/whatsapp/webhook",
            signed: whatsapp.clone(),
            bytes: 50 * MIB,
            values: "1,000,000",
        },
        WebhookRoute {
            uri: "/whatsapp/webhook",
            signed: whatsapp,
            bytes: MIB,
            values: "100,000",
        },
    ];

    for WebhookRoute {
        uri,
        signed,
        bytes,
        values,
    } in &routes
    {
        for content_type in ["application/json", "application/x-www-form-urlencoded"] {
            let mut headers = signed.clone();
            headers.push(("content-type", content_type));
            let within =
                answer_with_the_rest_unsent(&router, uri, &headers, *bytes, Duration::from_secs(2))
                    .await?;
            assert!(
                within.is_none(),
                "{uri} {content_type}: answered before the body ended: {within:?}"
            );
            let past =
                answer_with_the_rest_unsent(&router, uri, &headers, bytes + 64 * 1024, LIMIT)
                    .await?
                    .ok_or_else(|| {
                        format!("{uri} {content_type}: waited for more of the body than Node read")
                    })?;
            assert_eq!(
                past.status,
                StatusCode::PAYLOAD_TOO_LARGE,
                "{uri} {content_type}: {}",
                past.body
            );
        }

        // Whatever the body says it is.
        for content_type in ["application/json", "text/plain"] {
            let mut headers = signed.clone();
            headers.push(("content-type", content_type));
            let mut builder = Request::builder().method(Method::POST).uri(*uri);
            for (name, value) in &headers {
                builder = builder.header(*name, *value);
            }
            let most: usize = values.replace(',', "").parse()?;
            let counted = send(&router, builder.body(Body::from(arrays(most)))?).await?;
            assert_eq!(
                counted.status,
                StatusCode::PAYLOAD_TOO_LARGE,
                "{uri} {content_type}: {}",
                counted.body
            );
            assert!(
                counted.json()?["error"]
                    .as_str()
                    .is_some_and(|error| error.starts_with(&format!(
                        "The request body holds more than {values} JSON values"
                    ))),
                "{uri} {content_type}: {}",
                counted.body
            );
        }
    }
    Ok(())
}

/// A server whose large requests are at work until they are let go.
struct Working {
    router: Router,
    /// The paths of the requests that are at work, or were.
    at_work: Arc<Mutex<Vec<String>>>,
    go: Arc<Semaphore>,
}

impl Working {
    fn new() -> TestResult<Self> {
        let at_work: Arc<Mutex<Vec<String>>> = Arc::default();
        let go = Arc::new(Semaphore::new(0));
        let (paths, may_go) = (Arc::clone(&at_work), Arc::clone(&go));
        let work = move |uri: Uri, body: Bytes| {
            let (paths, may_go) = (Arc::clone(&paths), Arc::clone(&may_go));
            async move {
                paths.lock().push(uri.path().to_string());
                let _go = may_go.acquire().await;
                body.len().to_string()
            }
        };
        let routes = Router::new()
            .route("/incoming-request/{key}", route_post(work.clone()))
            .route("/api/notification/{action}", route_post(work))
            .route("/probe/alive", route_post(|| async { "alive" }));
        let env = EnvSource::from_pairs([("HOST", "localhost")]);
        let router = wrap(routes, &HttpSettings::new(&config(&env)?, &env));
        Ok(Self {
            router,
            at_work,
            go,
        })
    }

    /// Sends JSON that is short and takes about `megabytes` once it is read.
    fn send(
        &self,
        path: &str,
        megabytes: usize,
        is_packed: bool,
    ) -> TestResult<JoinHandle<TestResult<Answer>>> {
        let texts = vec!["\"\""; megabytes * 1024 * 1024 / 256];
        let mut body = format!("[{}]", texts.join(",")).into_bytes();
        let mut request = Request::post(path).header("content-type", "application/json");
        if is_packed {
            let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
            packed.write_all(&body)?;
            body = packed.finish()?;
            request = request.header("content-encoding", "gzip");
        }
        let answering = self.router.clone().oneshot(request.body(Body::from(body))?);
        Ok(tokio::spawn(async move {
            let answer = answering.await?;
            let (status, headers) = (answer.status(), answer.headers().clone());
            let body = answer.into_body().collect().await?.to_bytes();
            let body = String::from_utf8_lossy(&body).into_owned();
            Ok(Answer {
                status,
                headers,
                body,
            })
        }))
    }

    async fn until_at_work(&self, requests: usize) -> TestResult {
        let all = async {
            while self.at_work.lock().len() < requests {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(LIMIT, all)
            .await
            .map_err(|_| format!("at work: {:?}", self.at_work.lock()).into())
    }
}

/// Two of the large ones have room beside each other. The third waits as it was sent, and what is
/// small or no report does not wait for it.
#[tokio::test]
async fn large_requests_are_read_as_far_as_there_is_memory_for_them() -> TestResult {
    for is_packed in [false, true] {
        let server = Working::new()?;
        let report = || server.send("/incoming-request/key", 100, is_packed);
        let mut answers = vec![report()?, report()?];
        server.until_at_work(2).await?;
        answers.push(report()?);
        let small = Request::post("/probe/alive").body(Body::from("{}"))?;
        assert_eq!(send(&server.router, small).await?.body, "alive");
        answers.push(server.send("/api/notification/send", 100, is_packed)?);
        server.until_at_work(3).await?;
        assert_eq!(
            *server.at_work.lock(),
            [
                "/incoming-request/key",
                "/incoming-request/key",
                "/api/notification/send"
            ]
        );

        server.go.add_permits(4);
        // Its route gets the whole body, unpacked.
        let whole = (100 * 1024 * 1024 / 256 * 3 + 1).to_string();
        for answer in answers {
            let answer = answer.await??;
            assert_eq!((answer.status, &answer.body), (StatusCode::OK, &whole));
        }
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_large_request_that_finds_no_memory_in_time_is_to_come_again() -> TestResult {
    let server = Working::new()?;
    let first = server.send("/incoming-request/key", 200, false)?;
    server.until_at_work(1).await?;
    let second = server.send("/incoming-request/key", 100, false)?.await??;
    assert_eq!(second.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(second.header("retry-after"), "5");
    assert_eq!(
        second.json()?["error"],
        "OneUptime is reading as many requests as it has memory for. Send this one again in a few seconds."
    );

    server.go.add_permits(1);
    assert_eq!(first.await??.status, StatusCode::OK);
    let again = server.send("/incoming-request/key", 100, false)?.await??;
    assert_eq!(again.status, StatusCode::OK);
    Ok(())
}
