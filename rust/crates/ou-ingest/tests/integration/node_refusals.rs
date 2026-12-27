//! Ingest refusals as Node answers them: the key check's order and words,
//! each route refusing a published key by the route's own name, a mobile
//! key's session replay rules, the replay validate probe, and the answers
//! past the key check. The words are Node's (`TelemetryIngest.ts`,
//! `TelemetryIngestionKeyGuard.ts`, `TelemetryIngestSurface.ts` and the
//! routes), as Node gives them. Each case runs on the in-memory key store
//! and on the PostgreSQL one, its keys rows as Node writes them.

use crate::replay_routes::built_recorder;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use chrono::{Duration as Span, Utc};
use http_body_util::BodyExt;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_ingest::auth::{
    InMemoryTelemetryKeyStore, IngestSignal, KeyType, MemoryIngestBuffer, TelemetryKeyPolicy,
    TelemetryKeyStore, TelemetryState,
};
use ou_ingest::pg_key_store::PgTelemetryKeyStore;
use ou_ingest::replay_policy::{
    new_application_view, InMemorySessionReplayPolicySource, RumApplicationRow,
    SessionReplayPolicySource,
};
use ou_ingest::session_replay::{
    self, SessionReplayChunkStorage, SessionReplaySettings, SessionReplayState,
};
use ou_ingest::source_maps::{self, SourceMapState};
use ou_ingest::wire::hmac_sha256_hex;
use ou_ingest::{compatible, secondary};
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use ou_telemetry::auth::BROWSER_KEY_WITHOUT_ORIGIN_MESSAGE;
use ou_telemetry::ingestion_keys::{
    IngestionKeyError, KeySecrets, PayAsYouGo, PgIngestionKeys, ProjectAdmission,
    PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE, PROJECT_BLOCKED_MESSAGE,
};
use ou_telemetry::ttl_cache::SystemClock;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Headers a case sends.
type Headers = &'static [(&'static str, &'static str)];

// Keys as Node makes them: UUIDs.
const SERVER: &str = concat!("13883000-0000-4000-8000-", "000000000001");
const BROWSER: &str = concat!("13883000-0000-4000-8000-", "000000000002");
const MOBILE: &str = concat!("13883000-0000-4000-8000-", "000000000003");
const PINNED: &str = concat!("13883000-0000-4000-8000-", "000000000004");
const DISABLED_AND_EXPIRED: &str = concat!("13883000-0000-4000-8000-", "000000000005");
const EXPIRED: &str = concat!("13883000-0000-4000-8000-", "000000000006");
const VERCEL: &str = concat!("13883000-0000-4000-8000-", "000000000007");
const FIVETRAN: &str = concat!("13883000-0000-4000-8000-", "000000000008");
const PROJECT: &str = "13883000-1111-4111-8111-111111111111";
const SHOP: &str = "https://shop.example";
const SHOP_APP: &str = "com.example.shop";

const WEB_RECORDER: &str = "A mobile ingestion key can send session replays only from a React Native app's recorder. Use a browser ingestion key in a web page.";
const OTHER_APP: &str = "A mobile ingestion key can send session replays only for the app it is pinned to. Set the recorder's appIdentifier to the key's Pinned Service Name, or send with that app's own mobile ingestion key.";
const OTHER_APPLICATION: &str = "This browser ingestion key can send session replays and product analytics events only for the application it is pinned to. Set the recorder's appIdentifier to the key's Pinned Service Name, or send with a key of the application you record.";
const SWITCHED_OFF: &str = "This telemetry ingestion key has been disabled.";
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

/// The key store a case runs on.
#[derive(Debug, Clone, Copy)]
enum Backend {
    Memory,
    Postgres,
}

/// The keys of a case, kept where its backend keeps them.
enum Keys {
    Memory(Arc<InMemoryTelemetryKeyStore>),
    Postgres {
        _db: TestPgDatabase,
        pool: PgPool,
        billing: Arc<Billing>,
    },
}

/// Pay-as-you-go billing that refuses the projects it is told to.
#[derive(Debug, Default)]
struct Billing {
    unpaid: Mutex<HashSet<String>>,
}

#[async_trait]
impl PayAsYouGo for Billing {
    async fn require(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        match self.unpaid.lock().contains(project_id) {
            true => Err(IngestionKeyError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.into(),
            )),
            false => Ok(()),
        }
    }
}

/// The secret Node's encryption is keyed with in the PostgreSQL runs.
fn encryption_secret() -> String {
    concat!("node-refusals-", "fixture-", "secret").to_string()
}

impl Keys {
    /// Adds the project `id`, blocked by a master admin or not.
    async fn add_project(&self, id: &str, is_blocked: bool) -> TestResult {
        match self {
            Self::Memory(store) => {
                if is_blocked {
                    store.block_project(id);
                }
            }
            Self::Postgres { pool, .. } => {
                sqlx::query(
                    r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked") VALUES ($1::uuid, 1, 'P', $1, $2)"#,
                )
                .bind(id)
                .bind(is_blocked)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    /// Has pay-as-you-go billing refuse the project `id`.
    fn refuse_payment(&self, id: &str) {
        match self {
            Self::Memory(store) => store.refuse_payment(id),
            Self::Postgres { billing, .. } => {
                billing.unpaid.lock().insert(id.to_string());
            }
        }
    }

    /// Whether a request was taken with the key `id`: on PostgreSQL, whether
    /// its row has been stamped (`lastUsedAt`).
    async fn was_used(&self, id: &str) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(match self {
            Self::Memory(store) => store.used_keys().iter().any(|used| used == id),
            Self::Postgres { pool, .. } => {
                sqlx::query_scalar(
                    r#"SELECT "lastUsedAt" IS NOT NULL FROM "TelemetryIngestionKey" WHERE _id = $1::uuid"#,
                )
                .bind(id)
                .fetch_one(pool)
                .await?
            }
        })
    }

    /// Adds `key`: on PostgreSQL, a row as Node writes it (the key
    /// encrypted, its lookup hash, an expired key's time already past).
    async fn add(&self, key: TelemetryKeyPolicy) -> TestResult {
        match self {
            Self::Memory(store) => store.upsert_key(key),
            Self::Postgres { pool, .. } => {
                let key_type = match key.key_type {
                    KeyType::Server => "Server",
                    KeyType::Browser => "Browser",
                    KeyType::Mobile => "Mobile",
                };
                let expires_at = key.expired.then(|| Utc::now() - Span::days(1));
                sqlx::query(
                    r#"INSERT INTO "TelemetryIngestionKey" ("_id", "projectId", "name", "version", "secretKey", "secretKeyHash", "keyType", "allowedOrigins", "pinnedServiceName", "isEnabled", "expiresAt") VALUES ($1::uuid, $2::uuid, 'Key', 1, $3, $4, $5, $6, $7, $8, $9)"#,
                )
                .bind(&key.id)
                .bind(&key.project_id)
                .bind(encrypt(&key.secret_key, &encryption_secret()))
                .bind(legacy_hash_bare(&key.secret_key.to_lowercase(), &encryption_secret()))
                .bind(key_type)
                .bind(json!(key.allowed_origins))
                .bind(&key.pinned_service_name)
                .bind(key.enabled)
                .bind(expires_at)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }
}

/// The ingest under test: its state, its keys, the applications it records and every ingest
/// router. A case holds its keys to its end: on PostgreSQL they hold the case's database.
struct Ingest {
    state: TelemetryState,
    keys: Keys,
    applications: Arc<InMemorySessionReplayPolicySource>,
    app: axum::Router,
}

/// Where a recorder sends its chunks and its events, and reads its policy.
const RECORDER_ROUTES: [(Method, &str); 3] = [
    (Method::POST, "/session-replay/v1/chunk"),
    (Method::GET, "/session-replay/v1/config"),
    (Method::POST, "/session-replay/v1/events"),
];

/// Holds an answer to the one that ends a recording: a 403 with a stop, which the recorders of
/// every release end on, and why, as a code (in a header too) and in words.
fn assert_stops(answer: &Answer, reason: &str, message: &str, case: &str) {
    assert_eq!(
        (answer.status, &answer.body),
        (
            StatusCode::FORBIDDEN,
            &json!({ "error": reason, "message": message, "directive": "stop", "reason": reason, "configEpoch": 0 })
        ),
        "{case}"
    );
    let header = answer.headers.get("x-oneuptime-replay-reason");
    assert_eq!(
        header.map(|value| value.as_bytes()),
        Some(reason.as_bytes()),
        "{case}"
    );
}

/// A key's id, made at run time: a UUID of `n`.
fn id_of(n: u32) -> String {
    format!("{n:08x}-1388-4000-8000-{n:012x}")
}

/// Every ingest router over one key store on `backend` (`None`: no
/// PostgreSQL to run on), with a server key, a browser key for the shop's
/// page, a mobile key pinned to the shop's app, a pinned server key, and two
/// dead keys.
async fn ingest(backend: Backend) -> Result<Option<Ingest>, Box<dyn std::error::Error>> {
    let (state, memory, _, _, _) = TelemetryState::in_memory();
    let (keys, store): (Keys, Arc<dyn TelemetryKeyStore>) = match backend {
        Backend::Memory => (Keys::Memory(memory.clone()), memory),
        Backend::Postgres => {
            let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
                return Ok(None);
            };
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'P', 'p')"#,
            )
            .bind(PROJECT)
            .execute(&pool)
            .await?;
            let billing = Arc::new(Billing::default());
            let admission = Arc::new(ProjectAdmission::new(
                pool.clone(),
                billing.clone(),
                Arc::new(SystemClock),
            ));
            let ingestion_keys = Arc::new(PgIngestionKeys::new(
                pool.clone(),
                KeySecrets::new(encryption_secret(), None),
                None,
                None,
                admission,
                Arc::new(SystemClock),
            ));
            let cluster_key = Arc::new(ClusterKeyAuthorization::new(
                None,
                concat!("signing-", "fixture"),
                Arc::new(WrongClusterKeyLimit::new(Arc::new(
                    InMemoryRateLimitStore::new(),
                ))),
                ClientIpResolver::new(1),
            ));
            let store = Arc::new(PgTelemetryKeyStore::new(
                ingestion_keys,
                None,
                None,
                cluster_key,
            ));
            (
                Keys::Postgres {
                    _db: db,
                    pool,
                    billing,
                },
                store,
            )
        }
    };
    let state = TelemetryState {
        key_store: store.clone(),
        ..state
    };
    keys.add(TelemetryKeyPolicy::server(id_of(1), PROJECT, SERVER))
        .await?;
    let mut browser = TelemetryKeyPolicy::browser(id_of(2), PROJECT, BROWSER);
    browser.allowed_origins = vec![SHOP.to_string()];
    keys.add(browser).await?;
    let mut mobile = TelemetryKeyPolicy::server(id_of(3), PROJECT, MOBILE);
    mobile.key_type = KeyType::Mobile;
    mobile.pinned_service_name = Some(SHOP_APP.to_string());
    keys.add(mobile).await?;
    let mut pinned = TelemetryKeyPolicy::server(id_of(4), PROJECT, PINNED);
    pinned.pinned_service_name = Some("checkout".to_string());
    keys.add(pinned).await?;
    let mut dead = TelemetryKeyPolicy::server(id_of(5), PROJECT, DISABLED_AND_EXPIRED);
    dead.enabled = false;
    dead.expired = true;
    keys.add(dead).await?;
    let mut old = TelemetryKeyPolicy::browser(id_of(6), PROJECT, EXPIRED);
    old.expired = true;
    keys.add(old).await?;

    // The instance offers replays, its recorder is built, and the project records those of its web
    // app.
    let (replay, policies, _) = SessionReplayState::in_memory(
        store.clone(),
        SessionReplayChunkStorage::new(
            BlobStore::from_config(&BlobBackendConfig::Memory)?,
            Arc::new(MemoryIngestBuffer::new()),
            false,
        ),
    );
    let replay = SessionReplayState {
        settings: Arc::new(SessionReplaySettings {
            enabled_by_default: true,
            ..SessionReplaySettings::default()
        }),
        artifacts: Arc::new(built_recorder()?),
        ..replay
    };
    policies.put_project(PROJECT, true);
    policies.put_application(
        PROJECT,
        "web",
        RumApplicationRow {
            id: id_of(9),
            updated_at_ms: Some(1),
            view: new_application_view(),
        },
    );
    let maps = SourceMapState::new(store);
    let app = axum::Router::new()
        .merge(secondary::router(state.clone()))
        .merge(compatible::router(state.clone()))
        .merge(session_replay::router(replay))
        .merge(source_maps::router(maps));
    Ok(Some(Ingest {
        state,
        keys,
        applications: policies,
        app,
    }))
}

/// Runs each case on both key stores.
macro_rules! on_both_key_stores {
    ($($case:ident),* $(,)?) => {
        mod in_memory {
            $(
                #[tokio::test]
                async fn $case() -> super::TestResult {
                    super::$case(super::Backend::Memory).await
                }
            )*
        }
        mod on_postgres {
            $(
                #[tokio::test]
                async fn $case() -> super::TestResult {
                    super::$case(super::Backend::Postgres).await
                }
            )*
        }
    };
}

on_both_key_stores!(
    each_route_refuses_a_published_key_by_the_routes_own_name,
    a_key_is_checked_in_nodes_order_and_answered_in_its_words,
    a_mobile_key_sends_session_replays_only_from_its_own_react_native_app,
    a_key_that_may_not_send_ends_the_recording_and_says_why,
    a_pinned_browser_key_sends_only_for_its_own_application,
    replay_header_refusals_are_nodes,
    the_replay_validate_probe_answers_as_node_does,
    refusals_past_the_key_check_are_answered_as_nodes_error_handler_answers,
    each_route_is_shed_for_the_signals_node_sheds_it_for,
    routes_with_their_own_refusals_answer_in_nodes_words,
    a_project_that_may_not_send_is_answered_as_nodes_error_handler_answers_it,
    a_keys_use_is_recorded_once_its_request_is_taken,
);

/// A key of a blocked project, and of a project billing refuses: what the
/// key lookup throws, answered in Node's error handler's field.
async fn a_project_that_may_not_send_is_answered_as_nodes_error_handler_answers_it(
    backend: Backend,
) -> TestResult {
    let Some(Ingest { app, keys, .. }) = ingest(backend).await? else {
        return Ok(());
    };
    let (blocked, unpaid) = (id_of(21), id_of(22));
    keys.add_project(&blocked, true).await?;
    keys.add_project(&unpaid, false).await?;
    keys.refuse_payment(&unpaid);
    let (blocked_key, unpaid_key) = (id_of(31), id_of(32));
    keys.add(TelemetryKeyPolicy::server(
        id_of(41),
        &blocked,
        &blocked_key,
    ))
    .await?;
    keys.add(TelemetryKeyPolicy::server(id_of(42), &unpaid, &unpaid_key))
        .await?;
    for (key, status, message) in [
        (&blocked_key, StatusCode::FORBIDDEN, PROJECT_BLOCKED_MESSAGE),
        (
            &unpaid_key,
            StatusCode::PAYMENT_REQUIRED,
            PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
        ),
    ] {
        let answer = send(
            &app,
            request(
                Method::POST,
                "/fluentd/v1/logs",
                &[("x-oneuptime-token", key.as_str())],
                "{}",
            )?,
        )
        .await?;
        assert_eq!(
            (answer.status, answer.body),
            (status, json!({ "error": message }))
        );
    }
    Ok(())
}

/// A request taken with a key is a use of the key, recorded once it is
/// answered (`TelemetryIngestionKeyLastUsed.stamp`); a key not sent is not used.
async fn a_keys_use_is_recorded_once_its_request_is_taken(backend: Backend) -> TestResult {
    let Some(Ingest { app, keys, .. }) = ingest(backend).await? else {
        return Ok(());
    };
    let answer = send(
        &app,
        request(
            Method::POST,
            "/fluentd/v1/logs",
            &[("x-oneuptime-token", SERVER)],
            r#"{"message":"hello"}"#,
        )?,
    )
    .await?;
    assert!(answer.status.is_success(), "{:?}", answer.body);
    for _ in 0..400 {
        if keys.was_used(&id_of(1)).await? {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(keys.was_used(&id_of(1)).await?);
    assert!(!keys.was_used(&id_of(4)).await?);
    Ok(())
}

async fn each_route_refuses_a_published_key_by_the_routes_own_name(backend: Backend) -> TestResult {
    let Some(Ingest {
        app, keys: _keys, ..
    }) = ingest(backend).await?
    else {
        return Ok(());
    };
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

async fn a_key_is_checked_in_nodes_order_and_answered_in_its_words(backend: Backend) -> TestResult {
    let Some(Ingest {
        app, keys: _keys, ..
    }) = ingest(backend).await?
    else {
        return Ok(());
    };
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

async fn a_mobile_key_sends_session_replays_only_from_its_own_react_native_app(
    backend: Backend,
) -> TestResult {
    let Some(Ingest {
        app, keys: _keys, ..
    }) = ingest(backend).await?
    else {
        return Ok(());
    };
    for (method, uri) in RECORDER_ROUTES {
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
            let case = format!("{uri} {sent:?}");
            assert_stops(&answer, "mobile-key-not-allowed-here", message, &case);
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
        assert_ne!(answer.status, StatusCode::FORBIDDEN, "{uri}");
        assert_ne!(answer.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    Ok(())
}

/// What a key may not send is refused to every request of the page alike: its recorder is told
/// to stop at the first one, and why. A refusal that another request may not meet is not.
async fn a_key_that_may_not_send_ends_the_recording_and_says_why(backend: Backend) -> TestResult {
    let Some(Ingest { app, keys, .. }) = ingest(backend).await? else {
        return Ok(());
    };
    let blocked = id_of(51);
    keys.add_project(&blocked, true).await?;
    let blocked_key = id_of(52);
    keys.add(TelemetryKeyPolicy::server(
        id_of(53),
        &blocked,
        &blocked_key,
    ))
    .await?;
    for (method, uri) in RECORDER_ROUTES {
        let ask = |key: &str, origin: Option<&str>| {
            let mut headers = vec![
                ("x-oneuptime-token", key),
                ("x-oneuptime-app-identifier", "web"),
            ];
            headers.extend(origin.map(|origin| ("origin", origin)));
            let asked = request(method.clone(), uri, &headers, "");
            let app = &app;
            async move { send(app, asked?).await }
        };
        let elsewhere =
            "Origin https://elsewhere.example is not allowed for this browser ingestion key.";
        for (key, origin, reason, message) in [
            (
                DISABLED_AND_EXPIRED,
                Some(SHOP),
                "key-disabled",
                SWITCHED_OFF,
            ),
            (
                BROWSER,
                Some("https://elsewhere.example"),
                "origin-not-allowed",
                elsewhere,
            ),
            (
                BROWSER,
                None,
                "origin-not-allowed",
                BROWSER_KEY_WITHOUT_ORIGIN_MESSAGE,
            ),
        ] {
            let answer = ask(key, origin).await?;
            assert_stops(&answer, reason, message, &format!("{uri} {reason}"));
        }

        // The answers a recorder already ended on, or waits after, are as they were.
        for (key, status, body) in [
            (
                "no-such-key",
                StatusCode::UNAUTHORIZED,
                json!({ "message": "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header." }),
            ),
            (
                EXPIRED,
                StatusCode::UNAUTHORIZED,
                json!({ "message": "This telemetry ingestion key expired." }),
            ),
            (
                blocked_key.as_str(),
                StatusCode::FORBIDDEN,
                json!({ "error": PROJECT_BLOCKED_MESSAGE }),
            ),
        ] {
            let answer = ask(key, Some(SHOP)).await?;
            assert_eq!((answer.status, answer.body), (status, body), "{uri} {key}");
        }
    }
    Ok(())
}

/// A browser key that is pinned to an application sends session replays and product analytics
/// events for that one alone, its name compared as a mobile key's is. What it is refused for makes
/// no application.
async fn a_pinned_browser_key_sends_only_for_its_own_application(backend: Backend) -> TestResult {
    let Some(Ingest {
        app,
        keys,
        applications,
        ..
    }) = ingest(backend).await?
    else {
        return Ok(());
    };
    let pinned_key = id_of(61);
    let mut pinned = TelemetryKeyPolicy::browser(id_of(62), PROJECT, &pinned_key);
    pinned.allowed_origins = vec![SHOP.to_string()];
    pinned.pinned_service_name = Some("Checkout Web".to_string());
    keys.add(pinned).await?;

    let named = [
        // The application a key is pinned to, whatever the case and the blanks around it.
        (pinned_key.as_str(), "Checkout Web", true),
        (pinned_key.as_str(), " checkout web ", true),
        (pinned_key.as_str(), "checkout-web", false),
        (pinned_key.as_str(), "web", false),
        // A browser key that is pinned to none, and a server key, name any.
        (BROWSER, "first-seen-by-a-browser-key", true),
        (PINNED, "first-seen-by-a-server-key", true),
    ];
    for (method, uri) in RECORDER_ROUTES {
        for (key, application, is_taken) in named {
            let case = format!("{uri} {application}");
            let answer = send(
                &app,
                request(
                    method.clone(),
                    uri,
                    &[
                        ("x-oneuptime-token", key),
                        ("x-oneuptime-app-identifier", application),
                        ("origin", SHOP),
                    ],
                    "",
                )?,
            )
            .await?;
            if is_taken {
                assert_ne!(answer.status, StatusCode::FORBIDDEN, "{case}");
                assert_ne!(answer.status, StatusCode::UNAUTHORIZED, "{case}");
            } else {
                assert_stops(
                    &answer,
                    "key-pinned-to-another-app",
                    OTHER_APPLICATION,
                    &case,
                );
            }
        }

        // A request that names none is told so by its route, as with any key.
        let unnamed = send(
            &app,
            request(
                method,
                uri,
                &[("x-oneuptime-token", pinned_key.as_str()), ("origin", SHOP)],
                "",
            )?,
        )
        .await?;
        let code = unnamed
            .body
            .get("error")
            .or_else(|| unnamed.body.get("reason"));
        assert_eq!(
            (unnamed.status, code),
            (
                StatusCode::BAD_REQUEST,
                Some(&json!("missing-app-identifier"))
            ),
            "{uri}"
        );
    }
    for (application, is_made) in [
        ("checkout web", true),
        ("first-seen-by-a-browser-key", true),
        ("first-seen-by-a-server-key", true),
        ("checkout-web", false),
    ] {
        let row = applications.find_application(PROJECT, application).await?;
        assert_eq!(row.is_some(), is_made, "{application}");
    }
    Ok(())
}

async fn replay_header_refusals_are_nodes(backend: Backend) -> TestResult {
    let Some(Ingest {
        app, keys: _keys, ..
    }) = ingest(backend).await?
    else {
        return Ok(());
    };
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

async fn the_replay_validate_probe_answers_as_node_does(backend: Backend) -> TestResult {
    let Some(Ingest { app, keys, .. }) = ingest(backend).await? else {
        return Ok(());
    };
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
    // Nor may a browser key that is pinned to one application send for another.
    let pinned_key: &'static str = concat!("13883000-0000-4000-8000-", "000000000009");
    let mut pinned = TelemetryKeyPolicy::browser(id_of(63), PROJECT, pinned_key);
    pinned.allowed_origins = vec![SHOP.to_string()];
    pinned.pinned_service_name = Some("Web".to_string());
    keys.add(pinned).await?;
    let other_application = probe(vec![
        ("x-oneuptime-token", pinned_key),
        ("x-oneuptime-app-identifier", "checkout"),
    ])
    .await?;
    assert_eq!(
        (other_application.status, other_application.body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "tokenProvided": true, "valid": false, "keyType": "Browser", "reason": "key-pinned-to-another-app", "message": OTHER_APPLICATION })
        )
    );
    // A browser key is not asked for its page here, nor a key that is pinned to one application
    // for an application it was not given.
    for (key, key_type, app_id) in [
        (BROWSER, "Browser", Some("web")),
        (MOBILE, "Mobile", None),
        (pinned_key, "Browser", Some("web")),
        (pinned_key, "Browser", None),
    ] {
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
                    "projectId": PROJECT,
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

async fn refusals_past_the_key_check_are_answered_as_nodes_error_handler_answers(
    backend: Backend,
) -> TestResult {
    let Some(Ingest {
        state,
        app,
        keys: _keys,
        ..
    }) = ingest(backend).await?
    else {
        return Ok(());
    };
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
            &[("x-oneuptime-token", SERVER), ("content-encoding", "lz4")],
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

async fn each_route_is_shed_for_the_signals_node_sheds_it_for(backend: Backend) -> TestResult {
    let Some(Ingest {
        state,
        app,
        keys: _keys,
        ..
    }) = ingest(backend).await?
    else {
        return Ok(());
    };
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

async fn routes_with_their_own_refusals_answer_in_nodes_words(backend: Backend) -> TestResult {
    let Some(Ingest { keys, app, .. }) = ingest(backend).await? else {
        return Ok(());
    };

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
    let mut vercel_key = TelemetryKeyPolicy::server(id_of(7), PROJECT, VERCEL);
    vercel_key.vercel_webhook_secret = Some(concat!("drain", "-signing-", "value").to_string());
    keys.add(vercel_key).await?;
    let vercel = send(
        &app,
        request(
            Method::POST,
            "/vercel/v1/logs",
            &[("x-oneuptime-token", VERCEL), ("x-vercel-signature", "00")],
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
    let mut fivetran_key = TelemetryKeyPolicy::browser(fivetran_id, PROJECT, FIVETRAN);
    fivetran_key.allowed_origins = vec![SHOP.to_string()];
    keys.add(fivetran_key).await?;
    let uri = format!("/fivetran/v1/webhook/{fivetran_id}");
    let unsigned = send(&app, request(Method::POST, &uri, &[], "{}")?).await?;
    assert_eq!(
        (unsigned.status, unsigned.body),
        (
            StatusCode::FORBIDDEN,
            json!({ "message": "This delivery is not signed with the ingestion key the URL names. Set the Fivetran webhook's secret to the ingestion key whose ID is in the URL." })
        )
    );
    let signature = hmac_sha256_hex(FIVETRAN.as_bytes(), b"{}");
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
