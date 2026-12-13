//! Ingest refusals as Node answers them: the key check's order and words,
//! each route refusing a published key by the route's own name, a mobile
//! key's session replay rules, the replay validate probe, and the answers
//! past the key check. The words are Node's (`TelemetryIngest.ts`,
//! `TelemetryIngestionKeyGuard.ts`, `TelemetryIngestSurface.ts` and the
//! routes), as Node gives them.

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_ingest::auth::{
    InMemoryTelemetryKeyStore, IngestSignal, KeyType, MemoryIngestBuffer, TelemetryKeyPolicy,
    TelemetryState,
};
use ou_ingest::session_replay::{self, SessionReplayChunkStorage, SessionReplayState};
use ou_ingest::source_maps::{self, SourceMapState};
use ou_ingest::wire::hmac_sha256_hex;
use ou_ingest::{compatible, secondary};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Headers a case sends.
type Headers = &'static [(&'static str, &'static str)];

const SERVER: &str = "server-key-13883";
const BROWSER: &str = "browser-key-13883";
const MOBILE: &str = "mobile-key-13883";
const PINNED: &str = "pinned-key-13883";
const DISABLED_AND_EXPIRED: &str = "dead-key-13883";
const EXPIRED: &str = "old-key-13883";
const SHOP: &str = "https://shop.example";
const SHOP_APP: &str = "com.example.shop";

const WEB_RECORDER: &str = "A mobile ingestion key can send session replays only from a React Native app's recorder. Use a browser ingestion key in a web page.";
const OTHER_APP: &str = "A mobile ingestion key can send session replays only for the app it is pinned to. Set the recorder's appIdentifier to the key's Pinned Service Name, or send with that app's own mobile ingestion key.";
const FROM_A_PAGE: &str = "A mobile ingestion key cannot be used from a web page: this request sent an Origin header, which only a browser sends. Use a browser ingestion key in a web page.";

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

async fn send(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<Answer, Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok(Answer {
        status,
        headers,
        body,
    })
}

fn request(
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> Result<Request<Body>, axum::http::Error> {
    let mut req = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    req.body(body.into())
}

/// Every ingest router over one key store, with a server key, a browser
/// key for the shop's page, a mobile key pinned to the shop's app, a pinned
/// server key, and two dead keys.
fn ingest() -> (TelemetryState, Arc<InMemoryTelemetryKeyStore>, axum::Router) {
    let (state, store, _, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k-server", "proj-n", SERVER));
    let mut browser = TelemetryKeyPolicy::browser("k-browser", "proj-n", BROWSER);
    browser.allowed_origins = vec![SHOP.to_string()];
    store.upsert_key(browser);
    let mut mobile = TelemetryKeyPolicy::server("k-mobile", "proj-n", MOBILE);
    mobile.key_type = KeyType::Mobile;
    mobile.pinned_service_name = Some(SHOP_APP.to_string());
    store.upsert_key(mobile);
    let mut pinned = TelemetryKeyPolicy::server("k-pinned", "proj-n", PINNED);
    pinned.pinned_service_name = Some("checkout".to_string());
    store.upsert_key(pinned);
    let mut dead = TelemetryKeyPolicy::server("k-dead", "proj-n", DISABLED_AND_EXPIRED);
    dead.enabled = false;
    dead.expired = true;
    store.upsert_key(dead);
    let mut old = TelemetryKeyPolicy::browser("k-old", "proj-n", EXPIRED);
    old.expired = true;
    store.upsert_key(old);

    let blob = BlobStore::from_config(&BlobBackendConfig::Memory);
    let replay = blob.map(|blob| {
        SessionReplayState::new(
            store.clone(),
            SessionReplayChunkStorage::new(blob, Arc::new(MemoryIngestBuffer::new()), false),
        )
    });
    let maps = BlobStore::from_config(&BlobBackendConfig::Memory)
        .map(|blob| SourceMapState::new(store.clone(), blob));
    let mut app = axum::Router::new()
        .merge(secondary::router(state.clone()))
        .merge(compatible::router(state.clone()));
    if let (Ok(replay), Ok(maps)) = (replay, maps) {
        app = app
            .merge(session_replay::router(replay))
            .merge(source_maps::router(maps));
    }
    (state, store, app)
}

#[tokio::test]
async fn each_route_refuses_a_published_key_by_the_routes_own_name() -> TestResult {
    let (_, _, app) = ingest();
    // (method, route, Node's name for it: getIngestSurfaceReadableName).
    let routes = [
        (
            Method::POST,
            "/fluentd/v1/logs",
            "Fluentd / Fluent Bit ingest",
        ),
        (
            Method::POST,
            "/telemetry/fluentd/v1/logs",
            "Fluentd / Fluent Bit ingest",
        ),
        (Method::POST, "/syslog/v1/logs", "syslog ingest"),
        (Method::POST, "/vercel/v1/logs", "Vercel log drain ingest"),
        (
            Method::POST,
            "/pyroscope/ingest",
            "Pyroscope profile ingest",
        ),
        (
            Method::POST,
            "/pyroscope/push.v1.PusherService/Push",
            "Pyroscope profile ingest",
        ),
        (
            Method::POST,
            "/change-events/v1/ingest",
            "change event ingest",
        ),
        (
            Method::POST,
            "/security-events/v1/ingest",
            "security event ingest",
        ),
        (
            Method::POST,
            "/openlineage/api/v1/lineage",
            "OpenLineage event ingest",
        ),
        (Method::POST, "/dbt/v1/artifacts", "dbt artifacts upload"),
        (
            Method::POST,
            "/kubernetes-cost/ingest",
            "Kubernetes cost ingest",
        ),
        (
            Method::POST,
            "/airbyte/v1/webhook/any",
            "Fivetran and Airbyte sync webhooks",
        ),
        (
            Method::POST,
            "/opamp/v1",
            "host collector management (OpAMP)",
        ),
        (Method::POST, "/dsyms/v1/upload", "dSYM upload"),
        (
            Method::POST,
            "/android-agent/v1/log-sessions",
            "Android agent log sessions",
        ),
        (
            Method::POST,
            "/prometheus/api/v1/write",
            "Prometheus remote write",
        ),
        (Method::POST, "/loki/api/v1/push", "Loki push"),
        (
            Method::POST,
            "/services/collector",
            "Splunk HTTP Event Collector",
        ),
        (
            Method::POST,
            "/services/collector/raw",
            "Splunk HTTP Event Collector",
        ),
        (Method::POST, "/datadog/api/v2/logs", "Datadog intake"),
        (Method::GET, "/datadog/api/v1/validate", "Datadog intake"),
        (Method::PUT, "/datadog/v0.4/traces", "Datadog intake"),
        (Method::POST, "/source-maps/v1/upload", "source map upload"),
    ];
    for (method, uri, name) in routes {
        let browser = send(
            &app,
            request(
                method.clone(),
                uri,
                &[("x-oneuptime-token", BROWSER), ("origin", SHOP)],
                "{}",
            )?,
        )
        .await?;
        assert_eq!(
            (browser.status, browser.body),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({ "message": format!("A browser ingestion key cannot be used for {name}. Use a server ingestion key.") })
            ),
            "{method} {uri}"
        );
        let mobile = send(
            &app,
            request(method.clone(), uri, &[("x-oneuptime-token", MOBILE)], "{}")?,
        )
        .await?;
        assert_eq!(
            (mobile.status, mobile.body),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({ "message": format!("A mobile ingestion key cannot be used for {name}: it sends only a mobile app's OTLP traces, logs and metrics over HTTP, and its session replays. Use a server ingestion key here.") })
            ),
            "{method} {uri}"
        );
    }

    // Sentry takes a page's key, never an app's.
    let sentry = send(
        &app,
        request(
            Method::POST,
            "/sentry/api/1/store",
            &[("x-oneuptime-token", MOBILE)],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(
        sentry.body["message"],
        "A mobile ingestion key cannot be used for Sentry ingest: it sends only a mobile app's OTLP traces, logs and metrics over HTTP, and its session replays. Use a server ingestion key here."
    );
    Ok(())
}

#[tokio::test]
async fn a_key_is_checked_in_nodes_order_and_answered_in_its_words() -> TestResult {
    let (_, _, app) = ingest();
    let cases = [
        (
            None,
            StatusCode::UNAUTHORIZED,
            "Missing ingestion token. Send your OneUptime telemetry ingestion key in the x-oneuptime-token header.",
        ),
        (
            Some("no-such-key"),
            StatusCode::UNAUTHORIZED,
            "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header.",
        ),
        // Switched off is said before out of date: switching a leaked key
        // off stops it whatever else is true of it.
        (
            Some(DISABLED_AND_EXPIRED),
            StatusCode::UNPROCESSABLE_ENTITY,
            "This telemetry ingestion key has been disabled.",
        ),
        // Out of date is said before where a browser key may write.
        (
            Some(EXPIRED),
            StatusCode::UNAUTHORIZED,
            "This telemetry ingestion key expired.",
        ),
    ];
    for (key, status, message) in cases {
        let mut headers = vec![("origin", SHOP)];
        if let Some(key) = key {
            headers.push(("x-oneuptime-token", key));
        }
        let answer = send(
            &app,
            request(Method::POST, "/fluentd/v1/logs", &headers, "{}")?,
        )
        .await?;
        assert_eq!(
            (answer.status, answer.body),
            (status, json!({ "message": message })),
            "{key:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_mobile_key_sends_session_replays_only_from_its_own_react_native_app() -> TestResult {
    let (_, _, app) = ingest();
    let routes = [
        (Method::POST, "/session-replay/v1/chunk"),
        (Method::GET, "/session-replay/v1/config"),
        (Method::POST, "/session-replay/v1/events"),
    ];
    for (method, uri) in routes {
        let refusals: [(Headers, &str); 5] = [
            // The web recorder, said or not.
            (&[("x-oneuptime-app-identifier", SHOP_APP)], WEB_RECORDER),
            (
                &[
                    ("x-oneuptime-app-identifier", SHOP_APP),
                    ("x-oneuptime-replay-recorder-kind", "dom"),
                ],
                WEB_RECORDER,
            ),
            // A recorder Node does not know is not React Native's.
            (
                &[
                    ("x-oneuptime-app-identifier", SHOP_APP),
                    ("x-oneuptime-replay-recorder-kind", "canvas"),
                ],
                WEB_RECORDER,
            ),
            (
                &[
                    ("x-oneuptime-app-identifier", "com.example.other"),
                    ("x-oneuptime-replay-recorder-kind", "rn-view-tree"),
                ],
                OTHER_APP,
            ),
            (
                &[
                    ("x-oneuptime-app-identifier", SHOP_APP),
                    ("x-oneuptime-replay-recorder-kind", "rn-view-tree"),
                    ("origin", SHOP),
                ],
                FROM_A_PAGE,
            ),
        ];
        for (sent, message) in refusals {
            let mut headers = vec![("x-oneuptime-token", MOBILE)];
            headers.extend_from_slice(sent);
            let answer = send(&app, request(method.clone(), uri, &headers, "")?).await?;
            assert_eq!(
                (answer.status, answer.body),
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({ "message": message })
                ),
                "{uri} {sent:?}"
            );
        }

        // Its own app's React Native recorder, whatever the case and
        // spacing of the name, passes the key check.
        let answer = send(
            &app,
            request(
                method.clone(),
                uri,
                &[
                    ("x-oneuptime-token", MOBILE),
                    ("x-oneuptime-app-identifier", " COM.Example.Shop "),
                    ("x-oneuptime-replay-recorder-kind", "rn-view-tree"),
                    ("x-oneuptime-mobile-app-identifier", SHOP_APP),
                ],
                "",
            )?,
        )
        .await?;
        assert_ne!(answer.status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        assert_ne!(answer.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn replay_header_refusals_are_nodes() -> TestResult {
    let (_, _, app) = ingest();
    let cases: [(Headers, &str, &str); 3] = [
        (
            &[],
            "missing-app-identifier",
            "Send the RUM application identifier in the x-oneuptime-app-identifier header.",
        ),
        (
            &[
                ("x-oneuptime-app-identifier", "web"),
                ("x-oneuptime-replay-recorder-kind", "Dom"),
            ],
            "unsupported-recorder-kind",
            "The x-oneuptime-replay-recorder-kind header must be omitted, \"dom\", or \"rn-view-tree\".",
        ),
        (
            &[
                ("x-oneuptime-app-identifier", "web"),
                ("x-oneuptime-replay-recorder-kind", "rn-view-tree"),
                ("x-oneuptime-mobile-app-identifier", "nodot"),
            ],
            "invalid-mobile-app-identifier",
            "Send a valid Android package name or iOS bundle identifier in the x-oneuptime-mobile-app-identifier header.",
        ),
    ];
    for (sent, error, message) in cases {
        let mut headers = vec![("x-oneuptime-token", SERVER)];
        headers.extend_from_slice(sent);
        // A chunk: a deterministic rejection, which tells the recorder to stop.
        let chunk = send(
            &app,
            request(Method::POST, "/session-replay/v1/chunk", &headers, "x")?,
        )
        .await?;
        assert_eq!(
            (chunk.status, chunk.body),
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": error, "message": message, "directive": "stop", "reason": error, "configEpoch": 0 })
            ),
            "{sent:?}"
        );
        // The config: the code and the words.
        let config = send(
            &app,
            request(Method::GET, "/session-replay/v1/config", &headers, "")?,
        )
        .await?;
        assert_eq!(
            (config.status, config.body),
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": error, "message": message })
            ),
            "{sent:?}"
        );
        // Product analytics: its own { reason, message }.
        let events = send(
            &app,
            request(Method::POST, "/session-replay/v1/events", &headers, "{}")?,
        )
        .await?;
        assert_eq!(
            (events.status, events.body),
            (
                StatusCode::BAD_REQUEST,
                json!({ "reason": error, "message": message })
            ),
            "{sent:?}"
        );
    }

    // A chunk's frames must all be the recorder its request said.
    let frame = format!(
        "{}\n[]",
        json!({"v": 1, "appIdentifier": "web", "sessionId": "s", "tabId": "t", "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": 2, "recorderKind": "rn-view-tree", "consentState": "Granted"})
    );
    let mismatch = send(
        &app,
        request(
            Method::POST,
            "/session-replay/v1/chunk",
            &[
                ("x-oneuptime-token", SERVER),
                ("x-oneuptime-app-identifier", "web"),
            ],
            frame,
        )?,
    )
    .await?;
    assert_eq!(mismatch.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        mismatch.body["message"],
        "Every replay frame recorderKind must match the x-oneuptime-replay-recorder-kind request header (dom)."
    );
    assert_eq!(mismatch.body["error"], "recorder-kind-mismatch");

    // Too big a chunk, and too big an analytics batch, in Node's words.
    let big_chunk = send(
        &app,
        request(
            Method::POST,
            "/session-replay/v1/chunk",
            &[
                ("x-oneuptime-token", SERVER),
                ("x-oneuptime-app-identifier", "web"),
            ],
            vec![b'x'; 2 * 1024 * 1024 + 1],
        )?,
    )
    .await?;
    assert_eq!(
        (big_chunk.status, big_chunk.body),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "payload-too-large", "message": "A session replay chunk request may not exceed 2097152 bytes. Received at least 2097153." })
        )
    );
    let big_batch = send(
        &app,
        request(
            Method::POST,
            "/session-replay/v1/events",
            &[
                ("x-oneuptime-token", SERVER),
                ("x-oneuptime-app-identifier", "web"),
            ],
            vec![b'x'; 65_537],
        )?,
    )
    .await?;
    assert_eq!(
        (big_batch.status, big_batch.body),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "reason": "payload-too-large", "message": "A product analytics batch may not exceed 65536 bytes." })
        )
    );
    Ok(())
}

#[tokio::test]
async fn the_replay_validate_probe_answers_as_node_does() -> TestResult {
    let (_, _, app) = ingest();
    let probe = |headers: Vec<(&'static str, &'static str)>| {
        let app = app.clone();
        async move {
            send(
                &app,
                request(Method::GET, "/session-replay/v1/validate", &headers, "")?,
            )
            .await
        }
    };

    let none = probe(vec![]).await?;
    assert_eq!(
        (none.status, none.body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "tokenProvided": false, "valid": false, "message": "No ingestion token provided. Send it in the x-oneuptime-token header." })
        )
    );
    let unknown = probe(vec![("x-oneuptime-token", "no-such-key")]).await?;
    assert_eq!(
        (unknown.status, unknown.body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "tokenProvided": true, "valid": false, "message": "This ingestion token is unknown or has been revoked. Create or copy a live key from Project Settings > Telemetry & APM > Ingestion Keys, then update the recorder snippet." })
        )
    );
    // The key is read from any of Node's three headers.
    let dead = probe(vec![("x-oneuptime-ingestion-key", DISABLED_AND_EXPIRED)]).await?;
    assert_eq!(
        (dead.status, dead.body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "tokenProvided": true, "valid": false, "keyType": "Server", "reason": "disabled", "message": "This telemetry ingestion key has been disabled." })
        )
    );
    let old = probe(vec![("x-oneuptime-service-token", EXPIRED)]).await?;
    assert_eq!(
        (old.status, old.body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "tokenProvided": true, "valid": false, "keyType": "Browser", "reason": "expired", "message": "This telemetry ingestion key expired." })
        )
    );
    let other_app = probe(vec![
        ("x-oneuptime-token", MOBILE),
        ("x-oneuptime-app-identifier", "com.example.other"),
    ])
    .await?;
    assert_eq!(
        (other_app.status, other_app.body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "tokenProvided": true, "valid": false, "keyType": "Mobile", "reason": "surface-not-allowed-for-mobile-key", "message": OTHER_APP })
        )
    );
    // A browser key is not asked for its page here, nor a mobile key for
    // an app it was not given.
    for (key, key_type, app_id) in [(BROWSER, "Browser", Some("web")), (MOBILE, "Mobile", None)] {
        let mut headers = vec![("x-oneuptime-token", key)];
        if let Some(app_id) = app_id {
            headers.push(("x-oneuptime-app-identifier", app_id));
        }
        let valid = probe(headers).await?;
        assert_eq!(
            (valid.status, valid.body),
            (
                StatusCode::OK,
                json!({
                    "tokenProvided": true,
                    "valid": true,
                    "projectId": "proj-n",
                    "appIdentifierProvided": app_id.is_some(),
                    "isSessionReplayEnabled": app_id.is_some(),
                    "sessionReplayDisabledDetail": null,
                    "isIngestEnabledOnThisInstance": true,
                    "keyType": key_type,
                    "message": "Ingestion token is valid.",
                })
            ),
            "{key}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn refusals_past_the_key_check_are_answered_as_nodes_error_handler_answers() -> TestResult {
    let (state, _, app) = ingest();
    let server = [("x-oneuptime-token", SERVER)];

    // Node hands these to its error handler (next(err)): `{ error }`.
    let msgpack = send(
        &app,
        request(
            Method::POST,
            "/fluentd/v1/logs",
            &[
                ("x-oneuptime-token", SERVER),
                ("content-type", "application/msgpack"),
            ],
            "x",
        )?,
    )
    .await?;
    assert_eq!(
        (msgpack.status, msgpack.body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "MessagePack format is not supported on /fluentd/v1/logs. Send JSON, NDJSON, or plain text." })
        )
    );
    let allocations = vec![json!({ "totalCost": 1.0 }); 5_001];
    let too_many = send(
        &app,
        request(
            Method::POST,
            "/kubernetes-cost/ingest",
            &server,
            json!({ "clusterName": "c", "allocations": allocations }).to_string(),
        )?,
    )
    .await?;
    assert_eq!(
        (too_many.status, too_many.body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "allocations must contain at most 5000 rows per request. Chunk the payload." })
        )
    );
    let source_map = send(
        &app,
        request(
            Method::POST,
            "/source-maps/v1/upload",
            &[
                ("x-oneuptime-token", SERVER),
                ("content-type", "multipart/form-data; boundary=sm"),
            ],
            "--sm\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1\r\n--sm--\r\n",
        )?,
    )
    .await?;
    assert_eq!(
        (source_map.status, source_map.body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "serviceName is required. Send the same value as the service.name OpenTelemetry resource attribute." })
        )
    );
    let unsupported = send(
        &app,
        request(
            Method::POST,
            "/change-events/v1/ingest",
            &[("x-oneuptime-token", SERVER), ("content-encoding", "zstd")],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(unsupported.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(unsupported.body["error"].is_string());
    assert_eq!(unsupported.body.get("message"), None);

    // While OneUptime catches up: Node's queue-full refusal.
    state.shedding.set_shed(IngestSignal::Logs, Some(20));
    let shed = send(
        &app,
        request(Method::POST, "/fluentd/v1/logs", &server, "{}")?,
    )
    .await?;
    assert_eq!(shed.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        shed.headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("20")
    );
    assert_eq!(shed.body["error"], "queue-full");
    assert_eq!(
        shed.body["message"],
        "OneUptime's telemetry queue is nearly full, so it is not taking logs for now. Retry in 20 seconds."
    );
    assert_eq!(shed.body["retryAfterSeconds"], 20);
    let resets_at = shed.body["resetsAt"].as_str().ok_or("no resetsAt")?;
    let resets_at = chrono::DateTime::parse_from_rfc3339(resets_at)?;
    let wait = resets_at
        .signed_duration_since(chrono::Utc::now())
        .num_seconds();
    assert!((15..=20).contains(&wait), "{wait}");
    state.shedding.set_shed(IngestSignal::Logs, None);
    // Prometheus retries a 503, so its refusal is that, in text.
    state.shedding.set_shed(IngestSignal::Metrics, Some(0));
    let prometheus = send(
        &app,
        request(Method::POST, "/prometheus/api/v1/write", &server, "")?,
    )
    .await?;
    assert_eq!(
        (prometheus.status, prometheus.body),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!("OneUptime's telemetry queue is nearly full, so it is not taking metrics for now. Retry in 1 seconds.")
        )
    );
    state.shedding.set_shed(IngestSignal::Metrics, None);
    Ok(())
}

#[tokio::test]
async fn each_route_is_shed_for_the_signals_node_sheds_it_for() -> TestResult {
    let (state, _, app) = ingest();
    let server = [("x-oneuptime-token", SERVER)];
    let queue_full = |words: &str, seconds: u64| {
        format!("OneUptime's telemetry queue is nearly full, so it is not taking {words} for now. Retry in {seconds} seconds.")
    };

    // Pyroscope's routes carry profiles, the security events route security
    // events: each is refused while its own signal is shed (`SURFACE_SIGNALS`).
    state.shedding.set_shed(IngestSignal::Profiles, Some(9));
    state
        .shedding
        .set_shed(IngestSignal::SecurityEvents, Some(11));
    for (uri, words, seconds) in [
        ("/pyroscope/ingest?name=svc&format=folded", "profiles", 9),
        ("/pyroscope/push.v1.PusherService/Push", "profiles", 9),
        ("/security-events/v1/ingest", "security events", 11),
    ] {
        let shed = send(&app, request(Method::POST, uri, &server, "{}")?).await?;
        assert_eq!(shed.status, StatusCode::TOO_MANY_REQUESTS, "{uri}");
        assert_eq!(shed.body["message"], queue_full(words, seconds), "{uri}");
        assert_eq!(
            shed.headers
                .get("retry-after")
                .and_then(|v| v.to_str().ok()),
            Some(seconds.to_string().as_str()),
            "{uri}"
        );
    }
    state.shedding.set_shed(IngestSignal::SecurityEvents, None);

    // A Sentry envelope may carry traces, logs and profiles, a store event
    // traces and logs: each is refused only while every one of them is shed,
    // in the traces' words (Sentry.ts's ENVELOPE and STORE_EVENT).
    let envelope = "/sentry/api/1/envelope";
    let store = "/sentry/api/1/store";
    state.shedding.set_shed(IngestSignal::Profiles, None);
    state.shedding.set_shed(IngestSignal::Traces, Some(6));
    let taken = send(&app, request(Method::POST, store, &server, "{}")?).await?;
    assert_ne!(taken.status, StatusCode::TOO_MANY_REQUESTS);
    state.shedding.set_shed(IngestSignal::Logs, Some(7));
    let shed = send(&app, request(Method::POST, store, &server, "{}")?).await?;
    assert_eq!(shed.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(shed.body["message"], queue_full("traces", 6));
    let taken = send(&app, request(Method::POST, envelope, &server, "{}\n")?).await?;
    assert_ne!(taken.status, StatusCode::TOO_MANY_REQUESTS);
    state.shedding.set_shed(IngestSignal::Profiles, Some(8));
    let shed = send(&app, request(Method::POST, envelope, &server, "{}\n")?).await?;
    assert_eq!(shed.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(shed.body["message"], queue_full("traces", 6));
    Ok(())
}

#[tokio::test]
async fn routes_with_their_own_refusals_answer_in_nodes_words() -> TestResult {
    let (_, store, app) = ingest();

    // A key pinned to one service cannot manage a host's collector.
    let opamp = send(
        &app,
        request(
            Method::POST,
            "/opamp/v1",
            &[("x-oneuptime-token", PINNED)],
            "",
        )?,
    )
    .await?;
    assert_eq!(
        (opamp.status, opamp.body),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "message": "This telemetry ingestion key is pinned to a single service, so it cannot manage a host's collector: a host sends the host's telemetry, not one service's. Use an unpinned server ingestion key." })
        )
    );

    // A Vercel delivery not signed as the drain's secret says.
    let mut vercel_key = TelemetryKeyPolicy::server("k-vercel", "proj-n", "vercel-key-13883");
    vercel_key.vercel_webhook_secret = Some(concat!("drain", "-signing-", "value").to_string());
    store.upsert_key(vercel_key);
    let vercel = send(
        &app,
        request(
            Method::POST,
            "/vercel/v1/logs",
            &[
                ("x-oneuptime-token", "vercel-key-13883"),
                ("x-vercel-signature", "00"),
            ],
            "[]",
        )?,
    )
    .await?;
    assert_eq!(
        (vercel.status, vercel.body),
        (
            StatusCode::FORBIDDEN,
            json!({ "message": "The x-vercel-signature header does not match this delivery. For a drain you set up yourself, set its signing secret to the OneUptime ingestion key you send in x-oneuptime-token." })
        )
    );

    // Fivetran: an unsigned delivery is refused in Node's words; a signed
    // one is then checked as every route's key is.
    let fivetran_id = "33333333-2222-4333-8444-555555555555";
    let mut fivetran_key = TelemetryKeyPolicy::browser(fivetran_id, "proj-n", "fivetran-key-13883");
    fivetran_key.allowed_origins = vec![SHOP.to_string()];
    store.upsert_key(fivetran_key);
    let uri = format!("/fivetran/v1/webhook/{fivetran_id}");
    let unsigned = send(&app, request(Method::POST, &uri, &[], "{}")?).await?;
    assert_eq!(
        (unsigned.status, unsigned.body),
        (
            StatusCode::FORBIDDEN,
            json!({ "message": "This delivery is not signed with the ingestion key the URL names. Set the Fivetran webhook's secret to the ingestion key whose ID is in the URL." })
        )
    );
    let signature = hmac_sha256_hex(b"fivetran-key-13883", b"{}");
    let signed = send(
        &app,
        request(
            Method::POST,
            &uri,
            &[
                ("x-fivetran-signature-256", signature.as_str()),
                ("origin", SHOP),
            ],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(
        (signed.status, signed.body),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "message": "A browser ingestion key cannot be used for Fivetran and Airbyte sync webhooks. Use a server ingestion key." })
        )
    );

    // Airbyte: a key the request sends itself wins over the URL's.
    let airbyte = send(
        &app,
        request(
            Method::POST,
            &format!("/airbyte/v1/webhook/{SERVER}"),
            &[("x-oneuptime-token", "no-such-key")],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(airbyte.status, StatusCode::UNAUTHORIZED);
    let airbyte = send(
        &app,
        request(
            Method::POST,
            &format!("/airbyte/v1/webhook/{SERVER}"),
            &[],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(airbyte.status, StatusCode::OK);

    // Splunk's key refusals are the ingest guard's, not HEC's own.
    let splunk = send(
        &app,
        request(Method::POST, "/services/collector/event", &[], "{}")?,
    )
    .await?;
    assert_eq!(
        (splunk.status, splunk.body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": "Missing ingestion token. Send your OneUptime telemetry ingestion key in the x-oneuptime-token header." })
        )
    );
    Ok(())
}
