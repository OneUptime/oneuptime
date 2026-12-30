//! The session replay routes answered as Node's `SessionReplayIngest`
//! answers them: a chunk's key checked before its body is read, the gate's
//! decisions and their directives, the config of an application byte for
//! byte with its ETag, the reasons replay is off, a spent budget's pause, a
//! user's target, the validate probe and the recorder's files.
//!
//! Each case runs on the policies' rows in memory and on Node's own tables
//! in PostgreSQL, their rows as Node writes them; what Node keeps on Valkey
//! (targets, byte counters) runs on the test Valkey. Configs are held to
//! what Node's code printed for the same rows
//! (`fixtures/node_session_replay.json`).
use crate::logged::Logged;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use chrono::{Datelike as _, Utc};
use fred::prelude::{Expiration, KeysInterface, LuaInterface};
use http_body_util::{BodyExt, Full};
use ou_billing::SubscriptionPlans;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_cache::{CacheStructures, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_ingest::auth::{InMemoryTelemetryKeyStore, KeyType, MemoryIngestBuffer, TelemetryKeyPolicy};
use ou_ingest::replay_artifacts::RecorderArtifacts;
use ou_ingest::replay_liveness::{
    ApplicationLiveness, InMemoryApplicationLiveness, ReplayMark, RumApplicationLiveness,
};
use ou_ingest::replay_policy::{
    new_application_view, InMemorySessionReplayPolicySource, PgSessionReplayPolicySource,
    PolicyReadError, ProjectReplay, RumApplicationRow, SessionReplayGate,
    SessionReplayPolicySource,
};
use ou_ingest::replay_valkey::{
    daily_project_byte_key, drop_counter_key, monthly_application_byte_key, refusal_counter_key,
    target_key, InMemoryReplayValkey, ReplayValkey, ValkeyReplay,
    UNRESOLVED_APPLICATION_COUNTER_SCOPE,
};
use ou_ingest::session_replay::{
    self, SessionReplayChunkStorage, SessionReplaySettings, SessionReplayState,
    MAX_SESSION_REPLAY_CHUNK_OFFSET_MS, SESSION_REPLAY_CONFIG_VARY,
};
use ou_model_hooks::rum_application::replay_plan::ReplayPlans;
use ou_telemetry::decode_budget;
use ou_telemetry::ttl_cache::SystemClock;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Failure = Box<dyn std::error::Error>;

/// What Node's code printed.
const NODE: &str = include_str!("../fixtures/node_session_replay.json");

/// The keys, made at run time.
const SERVER_KEY: &str = concat!("replay-", "server-", "key");
const MOBILE_KEY: &str = concat!("replay-", "mobile-", "key");
/// The secret targets are signed with.
const SECRET: &str = concat!("replay-target-", "test-secret");
/// The mobile app the mobile key is pinned to.
const MOBILE_APP: &str = "com.example.shop";
/// The plans a server with billing sells: only the second comes with recordings.
const PLANS: [(&str, &str); 2] = [
    (
        "SUBSCRIPTION_PLAN_FREE",
        "Free,price_free_m,price_free_y,0,0,1,0",
    ),
    (
        "SUBSCRIPTION_PLAN_GROWTH",
        "Growth,price_growth_m,price_growth_y,22,220,2,14",
    ),
];

/// Where the policies' rows are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    Memory,
    Postgres,
}

/// The policies' rows of one case.
enum Rows {
    Memory {
        policies: Arc<InMemorySessionReplayPolicySource>,
        liveness: Arc<InMemoryApplicationLiveness>,
    },
    Postgres {
        _db: TestPgDatabase,
        pool: PgPool,
    },
}

/// What a case is built with.
struct Options {
    settings: SessionReplaySettings,
    /// The recorder build's `recorder.js` integrity; none: not built.
    integrity: Option<String>,
    /// Whether Valkey is used (only on PostgreSQL).
    valkey: bool,
    /// The chunks' storage.
    storage: Option<SessionReplayChunkStorage>,
    /// Policies read from a database that cannot be read.
    unreadable: bool,
    /// Applications that cannot be marked alive.
    unwritable_liveness: bool,
    /// The price of the project's plan, on a server with billing; none: one without.
    plan: Option<&'static str>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            settings: SessionReplaySettings {
                enabled_by_default: true,
                encryption_secret: SECRET.to_string(),
                ..SessionReplaySettings::default()
            },
            integrity: Some(integrity()),
            valkey: false,
            storage: None,
            unreadable: false,
            unwritable_liveness: false,
            plan: None,
        }
    }
}

/// The recorder build's integrity, as a build writes it.
fn integrity() -> String {
    format!("sha384-{}+/{}", "A".repeat(10), "b".repeat(52))
}

/// One case's routes and what they read.
struct Replay {
    rows: Rows,
    project_id: String,
    app: axum::Router,
    buffer: Arc<MemoryIngestBuffer>,
    valkey: Option<Arc<ValkeyCacheBackend>>,
    /// What a case without a Valkey keeps where one would.
    kept: Arc<InMemoryReplayValkey>,
    _dist: tempfile::TempDir,
}

/// A recorder build in `dir`'s `dist`, its manifest naming `integrity`.
fn write_build(dir: &Path, integrity: &str) -> TestResult {
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist)?;
    std::fs::write(dist.join("recorder.js"), b"window.recorder = 1;")?;
    std::fs::write(dist.join("loader.js"), b"window.loader = 1;")?;
    let manifest = json!({
        "recorderVersion": "latest",
        "rrwebVersion": "2.0.0",
        "files": {
            "recorder.js": { "bytes": 20, "gzipBytes": 10, "integrity": integrity },
            "loader.js": { "bytes": 18, "gzipBytes": 9, "integrity": format!("sha384-{}", "9".repeat(64)) },
        },
    });
    std::fs::write(dist.join("manifest.json"), manifest.to_string())?;
    Ok(())
}

/// A recorder that is built, for a test that asks for none of its files: only what the build says
/// of them is read.
pub(crate) fn built_recorder() -> Result<RecorderArtifacts, Failure> {
    let dist = tempfile::tempdir()?;
    write_build(dist.path(), &integrity())?;
    let recorder = RecorderArtifacts::new(dist.path());
    recorder.manifest().ok_or("the build's manifest")?;
    Ok(recorder)
}

async fn build(backend: Backend, options: Options) -> Result<Option<Replay>, Failure> {
    let project_id = Uuid::new_v4().to_string();
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        &project_id,
        SERVER_KEY,
    ));
    let mut mobile =
        TelemetryKeyPolicy::server(Uuid::new_v4().to_string(), &project_id, MOBILE_KEY);
    mobile.key_type = KeyType::Mobile;
    mobile.pinned_service_name = Some(MOBILE_APP.to_string());
    keys.upsert_key(mobile);

    let valkey = match (backend, options.valkey) {
        (Backend::Postgres, true) => {
            let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
                return Ok(None);
            };
            Some(Arc::new(ValkeyCacheBackend::connect(&url).await?))
        }
        _ => None,
    };
    let replay_valkey: Option<Arc<dyn ReplayValkey>> = valkey
        .as_ref()
        .map(|v| Arc::new(ValkeyReplay::new(v.client().clone())) as Arc<dyn ReplayValkey>);

    let plans = match options.plan {
        Some(_) => ReplayPlans::sold(SubscriptionPlans::from_env(PLANS)),
        None => ReplayPlans::default(),
    };
    let (rows, source, liveness): (
        Rows,
        Arc<dyn SessionReplayPolicySource>,
        Arc<dyn ApplicationLiveness>,
    ) = match backend {
        Backend::Memory => {
            let policies = Arc::new(InMemorySessionReplayPolicySource::new());
            policies.put_project_replay(
                &project_id,
                ProjectReplay {
                    is_allowed: true,
                    is_in_plan: plans.include_replay(options.plan),
                },
            );
            let liveness = Arc::new(InMemoryApplicationLiveness::new());
            (
                Rows::Memory {
                    policies: policies.clone(),
                    liveness: liveness.clone(),
                },
                policies,
                liveness,
            )
        }
        Backend::Postgres => {
            let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
                return Ok(None);
            };
            sqlx::query(
                    r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isSessionReplayAllowed", "paymentProviderPlanId") VALUES ($1::uuid, 1, 'P', $2, true, $3)"#,
                )
                .bind(&project_id)
                .bind(format!("p-{project_id}"))
                .bind(options.plan)
                .execute(&pool)
                .await?;
            let read_from = if options.unreadable {
                let closed = PgPool::connect_lazy(db.url())?;
                closed.close().await;
                closed
            } else {
                pool.clone()
            };
            let source =
                Arc::new(PgSessionReplayPolicySource::new(read_from.clone()).on_plans(plans));
            let liveness = Arc::new(RumApplicationLiveness::new(
                read_from,
                replay_valkey.clone(),
                Arc::new(SystemClock),
            ));
            (Rows::Postgres { _db: db, pool }, source, liveness)
        }
    };

    let liveness: Arc<dyn ApplicationLiveness> = if options.unwritable_liveness {
        Arc::new(UnwritableLiveness)
    } else {
        liveness
    };

    let dist = tempfile::tempdir()?;
    if let Some(integrity) = &options.integrity {
        write_build(dist.path(), integrity)?;
    }
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let storage = match options.storage {
        Some(storage) => storage,
        None => SessionReplayChunkStorage::new(
            BlobStore::from_config(&BlobBackendConfig::Memory)?,
            buffer.clone(),
            false,
        ),
    };
    let kept = Arc::new(InMemoryReplayValkey::default());
    let state = SessionReplayState::new(
        keys,
        storage,
        SessionReplayGate::new(source, None, Arc::new(SystemClock)),
        liveness,
        replay_valkey.or_else(|| Some(kept.clone())),
        RecorderArtifacts::new(dist.path()),
        options.settings,
    );
    Ok(Some(Replay {
        rows,
        project_id,
        app: session_replay::router(state),
        buffer,
        valkey,
        kept,
        _dist: dist,
    }))
}

impl Replay {
    /// Puts the project's application of `identifier`, its policy's
    /// columns `columns` over a new application's, last changed at
    /// `updated_at_ms`: its id.
    async fn put_app(
        &self,
        identifier: &str,
        columns: &Value,
        updated_at_ms: i64,
    ) -> Result<String, Failure> {
        let id = Uuid::new_v4().to_string();
        let columns = columns.as_object().cloned().unwrap_or_default();
        match &self.rows {
            Rows::Memory { policies, .. } => {
                let mut view = new_application_view();
                view.extend(columns);
                policies.put_application(
                    &self.project_id,
                    identifier,
                    RumApplicationRow {
                        id: id.clone(),
                        updated_at_ms: Some(updated_at_ms),
                        view,
                    },
                );
            }
            Rows::Postgres { pool, .. } => {
                insert_app(pool, &self.project_id, &id, identifier).await?;
                set_columns(pool, &id, &columns, updated_at_ms).await?;
            }
        }
        Ok(id)
    }

    /// Sets the project's replay switch.
    async fn allow(&self, allowed: bool) -> TestResult {
        match &self.rows {
            Rows::Memory { policies, .. } => policies.put_project(&self.project_id, allowed),
            Rows::Postgres { pool, .. } => {
                sqlx::query(
                    r#"UPDATE "Project" SET "isSessionReplayAllowed" = $2 WHERE "_id" = $1::uuid"#,
                )
                .bind(&self.project_id)
                .bind(allowed)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    /// Waits, at most five seconds, until the application is seen alive.
    async fn wait_until_alive(&self, id: &str) -> TestResult {
        for _ in 0..100 {
            let alive = match &self.rows {
                Rows::Memory { liveness, .. } => liveness.seen().iter().any(|seen| seen == id),
                Rows::Postgres { pool, .. } => sqlx::query_scalar::<_, bool>(
                    r#"SELECT "lastSeenAt" IS NOT NULL AND "otelCollectorStatus" = 'connected' FROM "RumApplication" WHERE "_id" = $1::uuid"#,
                )
                .bind(id)
                .fetch_one(pool)
                .await?,
            };
            if alive {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(format!("{id} was not seen alive").into())
    }

    /// Sets a Valkey key for five minutes.
    async fn set_key(&self, key: &str, value: &str) -> TestResult {
        let valkey = self.valkey.as_ref().ok_or("no Valkey")?;
        let _: Option<String> = valkey
            .client()
            .set(key, value, Some(Expiration::EX(300)), None, false)
            .await?;
        Ok(())
    }

    async fn key_exists(&self, key: &str) -> Result<bool, Failure> {
        let valkey = self.valkey.as_ref().ok_or("no Valkey")?;
        let found: Option<String> = valkey.client().get(key).await?;
        Ok(found.is_some())
    }

    async fn delete_key(&self, key: &str) -> TestResult {
        let valkey = self.valkey.as_ref().ok_or("no Valkey")?;
        let _: u64 = valkey.client().del(key).await?;
        Ok(())
    }
}

/// Inserts an application row as Node's `create` writes one.
async fn insert_app(pool: &PgPool, project_id: &str, id: &str, identifier: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "projectId", name, slug, "appIdentifier", version) VALUES ($1::uuid, $2::uuid, $3, $4, $3, 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(identifier)
    .bind(format!("s-{id}"))
    .execute(pool)
    .await?;
    Ok(())
}

/// Sets the row's policy columns to `columns` and its `updatedAt`.
async fn set_columns(
    pool: &PgPool,
    id: &str,
    columns: &Map<String, Value>,
    updated_at_ms: i64,
) -> TestResult {
    let mut assignments =
        vec![r#""updatedAt" = 'epoch'::timestamptz + $3 * interval '1 millisecond'"#.to_string()];
    if !columns.is_empty() {
        let list = columns
            .keys()
            .map(|column| format!("\"{column}\""))
            .collect::<Vec<_>>()
            .join(", ");
        assignments.push(format!(
            r#"({list}) = (SELECT {list} FROM jsonb_populate_record(NULL::"RumApplication", $2))"#
        ));
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "RumApplication" SET {} WHERE "_id" = $1::uuid"#,
        assignments.join(", ")
    )))
    .bind(id)
    .bind(sqlx::types::Json(columns))
    .bind(updated_at_ms)
    .execute(pool)
    .await?;
    Ok(())
}

/// An answer: status, headers and body.
struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

async fn send(app: &axum::Router, request: Request<Body>) -> Result<Answer, Failure> {
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await?.to_bytes().to_vec();
    Ok(Answer {
        status,
        headers,
        body,
    })
}

fn get(uri: &str, headers: &[(&str, &str)]) -> Result<Request<Body>, Failure> {
    let mut request = Request::builder().method(Method::GET).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    Ok(request.body(Body::empty())?)
}

fn post(uri: &str, headers: &[(&str, &str)], body: Vec<u8>) -> Result<Request<Body>, Failure> {
    post_body(uri, headers, Body::from(body))
}

fn post_body(uri: &str, headers: &[(&str, &str)], body: Body) -> Result<Request<Body>, Failure> {
    let mut request = Request::builder().method(Method::POST).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    Ok(request.body(body)?)
}

/// Liveness whose writes fail.
#[derive(Debug)]
struct UnwritableLiveness;

#[async_trait::async_trait]
impl ApplicationLiveness for UnwritableLiveness {
    async fn update_last_seen(&self, _: &str) -> Result<(), PolicyReadError> {
        Err(PolicyReadError("the database is gone".to_string()))
    }

    async fn mark_replay(&self, _: &str, _: ReplayMark) -> Result<(), PolicyReadError> {
        Err(PolicyReadError("the database is gone".to_string()))
    }
}

/// Waits, at most five seconds, until `logged` holds `text`.
async fn wait_until_logged(logged: &Logged, text: &str) -> TestResult {
    for _ in 0..500 {
        if !logged.with(text).is_empty() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Err(format!("{text} was not logged").into())
}

/// A chunk request's frame: its envelope's line, then its payload.
fn frame(envelope: Value, payload: &[u8]) -> Vec<u8> {
    let mut out = envelope.to_string().into_bytes();
    out.push(b'\n');
    out.extend_from_slice(payload);
    out
}

/// A frame of `app`'s session `session_id`, chunk `chunk_index`.
pub(super) fn chunk(app: &str, session_id: &str, chunk_index: u32, extra: Value) -> Vec<u8> {
    let mut envelope = json!({
        "v": 1, "appIdentifier": app, "sessionId": session_id, "tabId": "t",
        "chunkIndex": chunk_index, "payloadEncoding": "identity", "payloadBytes": 2,
        "consentState": "Granted",
    });
    if let (Some(envelope), Some(extra)) = (envelope.as_object_mut(), extra.as_object()) {
        envelope.extend(extra.clone());
    }
    frame(envelope, b"[]")
}

const CHUNK: &str = "/session-replay/v1/chunk";
const CONFIG: &str = "/session-replay/v1/config";
const VALIDATE: &str = "/session-replay/v1/validate";

/// The headers of a server key's request for `app`.
fn for_app(app: &str) -> Vec<(&'static str, String)> {
    vec![
        ("x-oneuptime-token", SERVER_KEY.to_string()),
        ("x-oneuptime-app-identifier", app.to_string()),
    ]
}

fn borrowed<'a>(headers: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect()
}

/// Runs each case in memory and on PostgreSQL.
macro_rules! on_both_backends {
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

on_both_backends!(
    configs_are_answered_byte_for_byte_as_node_answers_them,
    a_config_says_why_replay_is_off_as_node_does,
    chunks_are_gated_as_node_gates_them,
    a_chunks_key_is_checked_before_its_body_is_read,
    the_validate_probe_says_whether_the_application_records,
    nothing_is_recorded_on_a_plan_that_opens_no_recording,
);

async fn configs_are_answered_byte_for_byte_as_node_answers_them(backend: Backend) -> TestResult {
    let node: Value = serde_json::from_str(NODE)?;
    let cases = node["configs"].as_array().ok_or("no configs")?;
    assert_eq!(cases.len(), 5);
    for case in cases {
        // The budgets' and sample's columns are integers: a fraction is only
        // in memory.
        if backend == Backend::Postgres && case["memoryOnly"] == json!(true) {
            continue;
        }
        let debug = case["debug"] == json!(true);
        let mut options = Options::default();
        options.settings.debug = debug;
        let Some(replay) = build(backend, options).await? else {
            return Ok(());
        };
        let updated_at_ms = case["updatedAtMs"].as_i64().ok_or("no updatedAtMs")?;
        let id = replay.put_app("shop", &case["view"], updated_at_ms).await?;
        let is_dom = case["recorderKind"] == "dom";
        let mut headers = for_app("shop");
        if !is_dom {
            headers.push((
                "x-oneuptime-replay-recorder-kind",
                "rn-view-tree".to_string(),
            ));
            headers.push(("x-oneuptime-mobile-app-identifier", MOBILE_APP.to_string()));
        }
        let answer = send(&replay.app, get(CONFIG, &borrowed(&headers))?).await?;
        assert_eq!(answer.status, StatusCode::OK);
        let mut expected = case["json"].as_str().ok_or("no json")?.to_string();
        let mut etag = case["etag"].as_str();
        // Node took a consent mode that does not exist for none; it waits for consent.
        if case["view"]["sessionReplayConsentMode"] == "Other" {
            expected = expected.replace(r#""NotRequired""#, r#""RequireExplicit""#);
            etag = Some(r#"W/"cLEdv8CDS9sQeTRsdHBCuqgZVeqYLpz83iAOnzwObcg""#);
        }
        assert_eq!(String::from_utf8(answer.body.clone())?, expected);
        assert_eq!(answer.header("vary"), Some(SESSION_REPLAY_CONFIG_VARY));
        replay.wait_until_alive(&id).await?;
        if !is_dom {
            assert_eq!(answer.header("cache-control"), Some("no-store"));
            assert_eq!(answer.header("etag"), None);
            continue;
        }
        let etag = etag.ok_or("no etag")?;
        assert_eq!(answer.header("cache-control"), Some("private, max-age=60"));
        assert_eq!(answer.header("etag"), Some(etag));
        // A copy that is current: 304, and the same headers.
        let bare = etag.trim_start_matches("W/");
        for sent in [
            etag.to_string(),
            format!("W/\"other\", {bare}"),
            "*".to_string(),
        ] {
            let mut conditional = borrowed(&headers);
            conditional.push(("if-none-match", sent.as_str()));
            let current = send(&replay.app, get(CONFIG, &conditional)?).await?;
            assert_eq!(current.status, StatusCode::NOT_MODIFIED, "{sent}");
            assert!(current.body.is_empty());
            assert_eq!(current.header("etag"), Some(etag));
            assert_eq!(current.header("cache-control"), Some("private, max-age=60"));
            assert_eq!(current.header("vary"), Some(SESSION_REPLAY_CONFIG_VARY));
        }
        let mut stale = borrowed(&headers);
        stale.push(("if-none-match", "W/\"other\""));
        assert_eq!(
            send(&replay.app, get(CONFIG, &stale)?).await?.status,
            StatusCode::OK
        );
        // A request naming its user is never kept.
        let mut named = borrowed(&headers);
        named.push(("x-oneuptime-user-ref", "user-1"));
        let answer = send(&replay.app, get(CONFIG, &named)?).await?;
        assert_eq!(answer.header("cache-control"), Some("no-store"));
        assert_eq!(answer.header("etag"), None);
        assert_eq!(answer.json()?["isTargeted"], false);
    }
    Ok(())
}

/// The config of a recorder told to stop, as Node's `sendDisabledConfig`
/// writes it.
fn disabled_config(recorder_version: &str, reason: &str, debug: bool) -> String {
    format!(
        r#"{{"enabled":false,"recorderVersion":"{recorder_version}","maskingMode":"MaskAllText","captureTrigger":"OnErrorOrFrustration","consentMode":"RequireExplicit","samplePercentage":0,"maskSelectors":[],"blockSelectors":[],"urlAllowlist":[],"ignoreErrorPatterns":[],"tracePropagationOrigins":[],"sameOriginTracePropagation":false,"lcpBudgetMs":0,"longTaskBudgetMs":0,"slowRequestBudgetMs":0,"isTargeted":false,"frustrationSignals":{{"rageClick":{{"isEnabled":true,"clickCount":3,"windowMs":1000,"radiusPx":30,"ignoreSelectors":[]}},"deadClick":{{"isEnabled":true,"timeoutMs":3000,"ignoreSelectors":[]}},"errorClick":{{"isEnabled":true,"windowMs":1000}},"refreshRage":{{"isEnabled":true,"reloadCount":3,"windowSeconds":60}},"customSignals":[]}},"recordCanvas":false,"captureUserIdentity":false,"respectDoNotTrack":true,"configEpoch":0,"directive":"stop","disabledReason":"{reason}","debug":{debug}}}"#
    )
}

/// The disabled config with its detail.
fn disabled_with_detail(recorder_version: &str, reason: &str, detail: &str) -> String {
    let base = disabled_config(recorder_version, reason, false);
    format!(
        "{},\"disabledDetail\":\"{detail}\"}}",
        base.trim_end_matches('}')
    )
}

async fn a_config_says_why_replay_is_off_as_node_does(backend: Backend) -> TestResult {
    let shop = for_app("shop");
    for (settings, integrity, recorder_version, reason) in [
        (
            SessionReplaySettings {
                ingest_enabled: false,
                debug: true,
                ..Options::default().settings
            },
            Some(integrity()),
            "latest",
            "ingest-disabled",
        ),
        (
            SessionReplaySettings::default(),
            Some(integrity()),
            "latest",
            "disabled-by-default",
        ),
        (Options::default().settings, None, "", "recorder-not-built"),
    ] {
        let debug = settings.debug;
        let Some(replay) = build(
            backend,
            Options {
                settings,
                integrity,
                ..Options::default()
            },
        )
        .await?
        else {
            return Ok(());
        };
        let answer = send(&replay.app, get(CONFIG, &borrowed(&shop))?).await?;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(
            String::from_utf8(answer.body.clone())?,
            disabled_config(recorder_version, reason, debug)
        );
        assert_eq!(answer.header("cache-control"), Some("no-store"));
        assert_eq!(answer.header("vary"), Some(SESSION_REPLAY_CONFIG_VARY));
    }

    let Some(replay) = build(
        backend,
        Options {
            integrity: None,
            ..Options::default()
        },
    )
    .await?
    else {
        return Ok(());
    };
    // A mobile recorder needs no build: its application's policy is read.
    replay
        .put_app("shop", &json!({ "isSessionReplayEnabled": false }), 5)
        .await?;
    let mut mobile = borrowed(&shop);
    mobile.push(("x-oneuptime-replay-recorder-kind", "rn-view-tree"));
    mobile.push(("x-oneuptime-mobile-app-identifier", MOBILE_APP));
    let answer = send(&replay.app, get(CONFIG, &mobile)?).await?;
    assert_eq!(
        String::from_utf8(answer.body)?,
        disabled_with_detail("", "not-enabled-for-application", "application-not-enabled")
    );

    let Some(replay) = build(backend, Options::default()).await? else {
        return Ok(());
    };
    replay.allow(false).await?;
    let answer = send(&replay.app, get(CONFIG, &borrowed(&shop))?).await?;
    assert_eq!(
        String::from_utf8(answer.body)?,
        disabled_with_detail(
            "latest",
            "not-enabled-for-application",
            "project-not-allowed"
        )
    );

    // What the config route refuses, and to whom: never kept either.
    let answer = send(
        &replay.app,
        get(CONFIG, &[("x-oneuptime-token", SERVER_KEY)])?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer.json()?,
        json!({ "error": "missing-app-identifier", "message": "Send the RUM application identifier in the x-oneuptime-app-identifier header." })
    );
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    assert_eq!(answer.header("vary"), Some(SESSION_REPLAY_CONFIG_VARY));
    let answer = send(
        &replay.app,
        get(CONFIG, &[("x-oneuptime-token", "no-such-key")])?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.header("vary"), None);
    Ok(())
}

async fn chunks_are_gated_as_node_gates_them(backend: Backend) -> TestResult {
    // This instance does not take replays, or does not offer them.
    for (settings, reason) in [
        (
            SessionReplaySettings {
                ingest_enabled: false,
                ..Options::default().settings
            },
            "ingest-disabled",
        ),
        (
            SessionReplaySettings::default(),
            "instance-not-offering-replay",
        ),
    ] {
        let Some(replay) = build(
            backend,
            Options {
                settings,
                ..Options::default()
            },
        )
        .await?
        else {
            return Ok(());
        };
        let answer = send(
            &replay.app,
            post(
                CHUNK,
                &borrowed(&for_app("shop")),
                chunk("shop", "s", 0, json!({})),
            )?,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::NO_CONTENT);
        assert!(answer.body.is_empty());
        assert_eq!(answer.header("x-oneuptime-replay-directive"), Some("stop"));
        assert_eq!(answer.header("x-oneuptime-replay-config-epoch"), Some("0"));
        assert_eq!(answer.header("x-oneuptime-replay-reason"), Some(reason));
    }

    let Some(replay) = build(backend, Options::default()).await? else {
        return Ok(());
    };
    let gated = replay
        .put_app(
            "gated",
            &json!({
                "sessionReplayAllowedOrigins": ["https://shop.example"],
                "sessionReplayConsentMode": "RequireExplicit",
                "sessionReplaySamplePercentage": 0,
            }),
            41,
        )
        .await?;
    let shop = replay.put_app("shop", &json!({}), 42).await?;
    let headers = for_app("gated");
    let mut from_shop = borrowed(&headers);
    from_shop.push(("origin", "https://shop.example"));
    let directive =
        |answer: &Answer| -> (StatusCode, Option<String>, Option<String>, Option<String>) {
            let read = |name: &str| answer.header(name).map(str::to_string);
            (
                answer.status,
                read("x-oneuptime-replay-directive"),
                read("x-oneuptime-replay-config-epoch"),
                read("x-oneuptime-replay-reason"),
            )
        };
    let stop = |epoch: &str, reason: &str| {
        (
            StatusCode::NO_CONTENT,
            Some("stop".to_string()),
            Some(epoch.to_string()),
            Some(reason.to_string()),
        )
    };

    // A page the application does not take replays from: 403.
    let mut elsewhere = borrowed(&headers);
    elsewhere.push(("origin", "https://elsewhere.example"));
    let answer = send(
        &replay.app,
        post(CHUNK, &elsewhere, chunk("gated", "s", 0, json!({})))?,
    )
    .await?;
    assert_eq!(
        (answer.status, answer.json()?),
        (
            StatusCode::FORBIDDEN,
            json!({
                "directive": "stop",
                "configEpoch": 41,
                "reason": "origin-not-allowed",
                "message": "The origin of this request is not in the allowed origins of the application's replay policy. Add it there, or empty that list to allow every origin the ingestion key allows.",
            })
        )
    );
    // Past a session's last chunk.
    let answer = send(
        &replay.app,
        post(CHUNK, &from_shop, chunk("gated", "s", 480, json!({})))?,
    )
    .await?;
    assert_eq!(directive(&answer), stop("41", "session-chunk-cap"));
    // A visitor who has not consented: go on recording, keep nothing.
    let unknown = json!({ "consentState": "Unknown" });
    let answer = send(
        &replay.app,
        post(CHUNK, &from_shop, chunk("gated", "s", 0, unknown))?,
    )
    .await?;
    assert_eq!(
        directive(&answer),
        (
            StatusCode::NO_CONTENT,
            Some("continue".to_string()),
            Some("41".to_string()),
            Some("consent-required".to_string())
        )
    );
    // A session outside the sample, unless an error made the recorder send it.
    let answer = send(
        &replay.app,
        post(CHUNK, &from_shop, chunk("gated", "s", 0, json!({})))?,
    )
    .await?;
    assert_eq!(directive(&answer), stop("41", "not-sampled"));
    let sampled = json!({ "triggerReason": "sampled" });
    let answer = send(
        &replay.app,
        post(CHUNK, &from_shop, chunk("gated", "s", 0, sampled))?,
    )
    .await?;
    assert_eq!(directive(&answer), stop("41", "not-sampled"));
    let error = json!({ "triggerReason": "error" });
    let answer = send(
        &replay.app,
        post(CHUNK, &from_shop, chunk("gated", "s", 0, error))?,
    )
    .await?;
    assert_eq!(
        (answer.status, answer.json()?),
        (
            StatusCode::ACCEPTED,
            json!({ "directive": "continue", "configEpoch": 41, "reason": "accepted" })
        )
    );
    replay.wait_until_alive(&gated).await?;

    // Taken: stored, and the application seen alive.
    let shop_headers = for_app("shop");
    let answer = send(
        &replay.app,
        post(
            CHUNK,
            &borrowed(&shop_headers),
            chunk("shop", "s1", 0, json!({})),
        )?,
    )
    .await?;
    assert_eq!(
        (answer.status, answer.json()?),
        (
            StatusCode::ACCEPTED,
            json!({ "directive": "continue", "configEpoch": 42, "reason": "accepted" })
        )
    );
    replay.wait_until_alive(&shop).await?;
    assert_eq!(replay.buffer.rows_for_table("RumSessionChunkV1").len(), 2);
    // Some frames past their session's last chunk: the rest are kept, and the
    // recorder told to stop.
    let mut both = chunk("shop", "s2", 3, json!({}));
    both.extend(chunk("shop", "s2", 480, json!({})));
    let answer = send(&replay.app, post(CHUNK, &borrowed(&shop_headers), both)?).await?;
    assert_eq!(
        (answer.status, answer.json()?),
        (
            StatusCode::ACCEPTED,
            json!({ "directive": "stop", "configEpoch": 42, "reason": "session-chunk-cap" })
        )
    );
    assert_eq!(replay.buffer.rows_for_table("RumSessionChunkV1").len(), 3);
    // Two frames of one session and one of another: all kept.
    let mut three = chunk("shop", "s4", 0, json!({}));
    three.extend(chunk("shop", "s4", 1, json!({})));
    three.extend(chunk("shop", "s5", 0, json!({})));
    let answer = send(&replay.app, post(CHUNK, &borrowed(&shop_headers), three)?).await?;
    assert_eq!(
        (answer.status, answer.json()?),
        (
            StatusCode::ACCEPTED,
            json!({ "directive": "continue", "configEpoch": 42, "reason": "accepted" })
        )
    );
    assert_eq!(replay.buffer.rows_for_table("RumSessionChunkV1").len(), 6);

    // Chunks that cannot be stored: try again in 30 seconds.
    replay.buffer.set_backpressure(Some(503));
    let answer = send(
        &replay.app,
        post(
            CHUNK,
            &borrowed(&shop_headers),
            chunk("shop", "s3", 0, json!({})),
        )?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer.header("retry-after"), Some("30"));
    assert_eq!(
        answer.json()?,
        json!({ "directive": "throttle", "configEpoch": 42, "reason": "staging-failed", "retryAfterSeconds": 30 })
    );
    replay.buffer.set_backpressure(None);

    // An application that is switched off, and one that is not there: a chunk makes none.
    let off = json!({ "isSessionReplayEnabled": false });
    replay.put_app("off", &off, 43).await?;
    for (application, reason) in [
        ("off", "application-not-enabled"),
        ("gone", "application-unknown"),
        ("gone", "application-unknown"),
    ] {
        let headers = for_app(application);
        let sent = chunk(application, "s", 0, json!({}));
        let answer = send(&replay.app, post(CHUNK, &borrowed(&headers), sent)?).await?;
        assert_eq!(directive(&answer), stop("0", reason));
    }
    // A project that does not allow replay.
    let Some(refused) = build(backend, Options::default()).await? else {
        return Ok(());
    };
    refused.allow(false).await?;
    let answer = send(
        &refused.app,
        post(
            CHUNK,
            &borrowed(&shop_headers),
            chunk("shop", "s", 0, json!({})),
        )?,
    )
    .await?;
    assert_eq!(directive(&answer), stop("0", "project-not-allowed"));
    Ok(())
}

async fn a_chunks_key_is_checked_before_its_body_is_read(backend: Backend) -> TestResult {
    let Some(replay) = build(backend, Options::default()).await? else {
        return Ok(());
    };
    replay.put_app("shop", &json!({}), 42).await?;
    let shop = for_app("shop");
    // A body however large is not read for a key that is not taken.
    let answer = send(
        &replay.app,
        post(
            CHUNK,
            &[
                ("x-oneuptime-token", "no-such-key"),
                ("content-length", "3145728"),
            ],
            vec![b'x'; 16],
        )?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    // Too large by its own word, then by what arrives.
    let mut declared = borrowed(&shop);
    declared.push(("content-length", "3145728"));
    let answer = send(&replay.app, post(CHUNK, &declared, vec![b'x'; 16])?).await?;
    assert_eq!(
        (answer.status, answer.json()?),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "payload-too-large", "message": "A session replay chunk request may not exceed 2097152 bytes. Received at least 3145728." })
        )
    );
    let answer = send(
        &replay.app,
        post(CHUNK, &borrowed(&shop), vec![b'x'; 2_097_153])?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        answer.json()?["message"],
        "A session replay chunk request may not exceed 2097152 bytes. Received at least 2097153."
    );
    // A length that is no number is not believed: the body is read.
    let mut wordy = borrowed(&shop);
    wordy.push(("content-length", "lots"));
    let answer = send(
        &replay.app,
        post(CHUNK, &wordy, chunk("shop", "s", 0, json!({})))?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    // A request that breaks off is answered 400, though nobody reads it.
    let broken = Full::new(Bytes::from(chunk("shop", "s", 0, json!({}))))
        .map_err(|never: std::convert::Infallible| -> std::io::Error { match never {} })
        .with_trailers(async { Some(Err(std::io::Error::other("the client went away"))) });
    let answer = send(
        &replay.app,
        post_body(CHUNK, &borrowed(&shop), Body::new(broken))?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    // Trailers after the frames are not read as frames.
    let trailed = Full::new(Bytes::from(chunk("shop", "s", 0, json!({}))))
        .with_trailers(async { Some(Ok::<_, std::convert::Infallible>(HeaderMap::new())) });
    let answer = send(
        &replay.app,
        post_body(CHUNK, &borrowed(&shop), Body::new(trailed))?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::ACCEPTED);

    // A chunk too big to keep: the recorder drops it and goes on.
    let huge = vec![b'['; 9 * 1024 * 1024];
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut encoder, &huge)?;
    let gzipped = encoder.finish()?;
    let envelope = json!({
        "v": 1, "appIdentifier": "shop", "sessionId": "s", "tabId": "t", "chunkIndex": 1,
        "payloadEncoding": "gzip", "payloadBytes": gzipped.len(), "consentState": "Granted",
    });
    let answer = send(
        &replay.app,
        post(CHUNK, &borrowed(&shop), frame(envelope, &gzipped))?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer.json()?["error"], "snapshot-too-large");
    assert_eq!(answer.json()?.get("directive"), None);
    // A request that cannot be read: the recorder gives up.
    let answer = send(
        &replay.app,
        post(CHUNK, &borrowed(&shop), b"not a frame".to_vec())?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(answer.json()?["directive"], "stop");
    assert_eq!(answer.json()?["configEpoch"], 0);

    // With telemetry ingestion off, a chunk is answered 200 {}, key or not.
    let Some(off) = replay_off(backend).await? else {
        return Ok(());
    };
    let answer = send(&off.app, post(CHUNK, &[], b"x".to_vec())?).await?;
    assert_eq!((answer.status, answer.json()?), (StatusCode::OK, json!({})));
    Ok(())
}

/// A refused chunk's body is read to its end and dropped, as Node's server
/// reads it once its 413 is sent: the recorder reads the 413, which it
/// drops the chunk on, rather than a reset it would retry, and the
/// connection takes the next request.
#[tokio::test]
async fn a_refused_chunks_body_is_read_to_its_end_and_its_connection_kept() -> TestResult {
    let Some(replay) = build(Backend::Memory, Options::default()).await? else {
        return Ok(());
    };
    replay.allow(true).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = replay.app.clone();
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let exchanges = tokio::time::timeout(Duration::from_secs(60), async {
        let mut connection = RawConnection {
            stream: tokio::net::TcpStream::connect(address).await?,
            unread: Vec::new(),
        };
        let piece = vec![b'x'; 64 * 1024];

        // Too large by its own word: answered before the body is sent.
        connection
            .write(&raw_chunk_head("content-length: 3145728"))
            .await?;
        let refused = connection.response().await?;
        assert_eq!(refused.status, 413);
        assert!(!refused.head.to_ascii_lowercase().contains("connection: close"));
        assert_eq!(
            serde_json::from_slice::<Value>(&refused.body)?["message"],
            "A session replay chunk request may not exceed 2097152 bytes. Received at least 3145728."
        );
        for _ in 0..48 {
            connection.write(&piece).await?;
        }
        connection.write(&raw_config_request()).await?;
        assert_eq!(connection.response().await?.status, 200);

        // Too large by what arrives, in chunks: the rest still arrives.
        connection
            .write(&raw_chunk_head("transfer-encoding: chunked"))
            .await?;
        for _ in 0..33 {
            connection.write(&chunked(&piece)).await?;
        }
        let refused = connection.response().await?;
        assert_eq!(refused.status, 413);
        let message = serde_json::from_slice::<Value>(&refused.body)?["message"].clone();
        assert!(message.as_str().is_some_and(|message| message
            .starts_with("A session replay chunk request may not exceed 2097152 bytes. Received at least ")));
        for _ in 0..16 {
            connection.write(&chunked(&piece)).await?;
        }
        connection.write(b"0\r\n\r\n").await?;
        connection.write(&raw_config_request()).await?;
        assert_eq!(connection.response().await?.status, 200);

        // A chunk that fits, its length said, is taken on it too.
        let fits = chunk("shop", "s", 0, json!({}));
        connection
            .write(&raw_chunk_head(&format!("content-length: {}", fits.len())))
            .await?;
        connection.write(&fits).await?;
        assert_eq!(connection.response().await?.status, 202);
        Ok::<(), Failure>(())
    })
    .await;
    server.abort();
    exchanges??;
    Ok(())
}

/// An unauthenticated large chunk is refused with 401 while its body is
/// drained in O(1) memory, so a reverse proxy streaming a 3 MiB request
/// reads the 401 cleanly instead of hitting TCP RST (502 Bad Gateway).
#[tokio::test]
async fn a_large_unauthenticated_chunk_drains_and_answers_401_without_reset() -> TestResult {
    let Some(replay) = build(Backend::Memory, Options::default()).await? else {
        return Ok(());
    };
    replay.allow(true).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = replay.app.clone();
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let exchanges = tokio::time::timeout(Duration::from_secs(60), async {
        let mut connection = RawConnection {
            stream: tokio::net::TcpStream::connect(address).await?,
            unread: Vec::new(),
        };
        let piece = vec![b'x'; 64 * 1024];
        let head = format!(
            "POST {CHUNK} HTTP/1.1\r\nhost: replay.test\r\nx-oneuptime-app-identifier: shop\r\ncontent-length: 3145728\r\n\r\n"
        );
        connection.write(head.as_bytes()).await?;
        // Stream all 3 MiB before reading the response, mirroring Nginx proxy buffering.
        for _ in 0..48 {
            connection.write(&piece).await?;
        }
        let refused = connection.response().await?;
        assert_eq!(refused.status, 401);
        assert!(!refused.head.to_ascii_lowercase().contains("connection: close"));

        // The keep-alive connection stays usable for a subsequent request.
        connection.write(&raw_config_request()).await?;
        assert_eq!(connection.response().await?.status, 200);
        Ok::<(), Failure>(())
    })
    .await;
    server.abort();
    exchanges??;
    Ok(())
}

/// One HTTP/1.1 connection, written and read byte for byte.
struct RawConnection {
    stream: tokio::net::TcpStream,
    unread: Vec<u8>,
}

/// A response read off a raw connection.
struct RawResponse {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl RawConnection {
    async fn write(&mut self, bytes: &[u8]) -> TestResult {
        tokio::io::AsyncWriteExt::write_all(&mut self.stream, bytes).await?;
        Ok(())
    }

    /// Reads one response: its head, then the body its length says.
    async fn response(&mut self) -> Result<RawResponse, Failure> {
        let head_end = loop {
            if let Some(at) = self.unread.windows(4).position(|w| w == b"\r\n\r\n") {
                break at;
            }
            self.fill().await?;
        };
        let head = String::from_utf8(self.unread.drain(..head_end + 4).collect())?;
        let status = head.split(' ').nth(1).ok_or("no status")?.parse()?;
        let length = head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map(|(_, value)| value.trim().parse::<usize>())
            .transpose()?
            .unwrap_or(0);
        while self.unread.len() < length {
            self.fill().await?;
        }
        let body = self.unread.drain(..length).collect();
        Ok(RawResponse { status, head, body })
    }

    async fn fill(&mut self) -> TestResult {
        let mut buffer = [0u8; 16 * 1024];
        let read = tokio::io::AsyncReadExt::read(&mut self.stream, &mut buffer).await?;
        if read == 0 {
            return Err("the server closed the connection".into());
        }
        self.unread.extend_from_slice(&buffer[..read]);
        Ok(())
    }
}

/// A chunk request's head for the shop, with `extra`, on a raw connection.
fn raw_chunk_head(extra: &str) -> Vec<u8> {
    format!(
        "POST {CHUNK} HTTP/1.1\r\nhost: replay.test\r\nx-oneuptime-token: {SERVER_KEY}\r\nx-oneuptime-app-identifier: shop\r\n{extra}\r\n\r\n"
    )
    .into_bytes()
}

/// The shop's config request on a raw connection.
fn raw_config_request() -> Vec<u8> {
    format!(
        "GET {CONFIG} HTTP/1.1\r\nhost: replay.test\r\nx-oneuptime-token: {SERVER_KEY}\r\nx-oneuptime-app-identifier: shop\r\n\r\n"
    )
    .into_bytes()
}

/// `piece` as one chunk of a chunked body.
fn chunked(piece: &[u8]) -> Vec<u8> {
    let mut out = format!("{:x}\r\n", piece.len()).into_bytes();
    out.extend_from_slice(piece);
    out.extend_from_slice(b"\r\n");
    out
}

async fn replay_off(backend: Backend) -> Result<Option<Replay>, Failure> {
    let mut options = Options::default();
    options.settings.telemetry_ingestion_disabled = true;
    build(backend, options).await
}

async fn the_validate_probe_says_whether_the_application_records(backend: Backend) -> TestResult {
    let Some(replay) = build(backend, Options::default()).await? else {
        return Ok(());
    };
    replay
        .put_app("off-app", &json!({ "isSessionReplayEnabled": false }), 1)
        .await?;
    let valid = |app_id: Option<&str>, enabled: bool, detail: Value, ingest: bool| {
        json!({
            "tokenProvided": true,
            "valid": true,
            "projectId": replay.project_id,
            "appIdentifierProvided": app_id.is_some(),
            "isSessionReplayEnabled": enabled,
            "sessionReplayDisabledDetail": detail,
            "isIngestEnabledOnThisInstance": ingest,
            "keyType": "Server",
            "message": "Ingestion token is valid.",
        })
    };
    for (app_id, enabled, detail) in [
        (Some("Off-App"), false, json!("application-not-enabled")),
        // An application first seen is made, and records.
        (Some("new-app"), true, Value::Null),
        (None, false, Value::Null),
    ] {
        let mut headers = vec![("x-oneuptime-token", SERVER_KEY)];
        if let Some(app_id) = app_id {
            headers.push(("x-oneuptime-app-identifier", app_id));
        }
        let answer = send(&replay.app, get(VALIDATE, &headers)?).await?;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(
            answer.json()?,
            valid(app_id, enabled, detail, true),
            "{app_id:?}"
        );
    }

    let mut options = Options::default();
    options.settings.ingest_enabled = false;
    let Some(off) = build(backend, options).await? else {
        return Ok(());
    };
    let answer = send(
        &off.app,
        get(VALIDATE, &[("x-oneuptime-token", SERVER_KEY)])?,
    )
    .await?;
    assert_eq!(
        answer.json()?["isIngestEnabledOnThisInstance"],
        json!(false)
    );
    Ok(())
}

/// Asserts that a recorder runs by `config` for the events of product analytics alone: `detail`
/// says why it records nothing, and `until` when that ends, if it is for a spent budget.
fn assert_events_alone(config: &Value, detail: &str, until: Option<&str>) {
    let fields = [
        "enabled",
        "directive",
        "captureTrigger",
        "samplePercentage",
        "isTargeted",
        "productAnalytics",
        "sessionReplayDisabledDetail",
        "budgetResetsAt",
    ];
    assert_eq!(
        fields.map(|field| config[field].clone()),
        [
            json!(true),
            json!("continue"),
            json!("Always"),
            json!(0),
            json!(false),
            json!({ "enabled": true, "userPropertyKeys": [] }),
            json!(detail),
            json!(until),
        ]
    );
}

/// Nobody opens a recording of a project below the Growth plan, so none is made (#20436): its
/// recorders are told so and why, and a chunk that comes all the same is not stored and ends
/// its recorder. The recorder runs on for the events product analytics counts, which such a plan
/// keeps.
async fn nothing_is_recorded_on_a_plan_that_opens_no_recording(backend: Backend) -> TestResult {
    let on = |plan: &'static str| {
        let options = Options {
            plan: Some(plan),
            ..Options::default()
        };
        build(backend, options)
    };
    let with_events = json!({ "isProductAnalyticsEnabled": true });
    let shop = for_app("shop");
    let mut mobile = borrowed(&shop);
    mobile.push(("x-oneuptime-replay-recorder-kind", "rn-view-tree"));
    mobile.push(("x-oneuptime-mobile-app-identifier", MOBILE_APP));

    let Some(replay) = on("price_free_y").await? else {
        return Ok(());
    };
    let id = replay.put_app("shop", &with_events, 7).await?;
    for headers in [&borrowed(&shop), &mobile] {
        let answer = send(&replay.app, get(CONFIG, headers)?).await?;
        assert_events_alone(&answer.json()?, "plan-not-included", None);
    }
    replay.wait_until_alive(&id).await?;
    let error = json!({ "triggerReason": "error" });
    let sent = post(CHUNK, &borrowed(&shop), chunk("shop", "s", 0, error))?;
    let answer = send(&replay.app, sent).await?;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(
        ["directive", "reason"].map(|name| answer.header(&format!("x-oneuptime-replay-{name}"))),
        [Some("stop"), Some("plan-not-included")]
    );
    assert!(replay.buffer.rows_for_table("RumSessionChunkV1").is_empty());
    let answer = send(&replay.app, get(VALIDATE, &borrowed(&shop))?)
        .await?
        .json()?;
    assert_eq!(
        (
            &answer["isSessionReplayEnabled"],
            &answer["sessionReplayDisabledDetail"]
        ),
        (&json!(false), &json!("plan-not-included"))
    );

    // Without product analytics there is nothing left to run for.
    let Some(replay) = on("price_free_m").await? else {
        return Ok(());
    };
    let without_events = json!({ "isProductAnalyticsEnabled": false });
    replay.put_app("shop", &without_events, 7).await?;
    let answer = send(&replay.app, get(CONFIG, &borrowed(&shop))?).await?;
    assert_eq!(
        String::from_utf8(answer.body)?,
        disabled_with_detail("latest", "not-enabled-for-application", "plan-not-included")
    );
    // A project that switched replay off itself hears of its switch.
    let Some(replay) = on("price_free_m").await? else {
        return Ok(());
    };
    replay.allow(false).await?;
    let answer = send(&replay.app, get(CONFIG, &borrowed(&shop))?).await?;
    assert_eq!(answer.json()?["disabledDetail"], "project-not-allowed");

    // On a plan that opens them, sessions are recorded.
    let Some(replay) = on("price_growth_y").await? else {
        return Ok(());
    };
    replay.put_app("shop", &with_events, 7).await?;
    let config = send(&replay.app, get(CONFIG, &borrowed(&shop))?)
        .await?
        .json()?;
    assert_eq!(config["samplePercentage"], 100);
    assert_eq!(config.get("sessionReplayDisabledDetail"), None);
    let sent = post(CHUNK, &borrowed(&shop), chunk("shop", "s", 0, json!({})))?;
    assert_eq!(send(&replay.app, sent).await?.status, StatusCode::ACCEPTED);
    assert_eq!(replay.buffer.rows_for_table("RumSessionChunkV1").len(), 1);
    Ok(())
}

#[test]
fn settings_are_read_from_the_environment_as_node_reads_them() -> TestResult {
    let node: Value = serde_json::from_str(NODE)?;
    let cases = node["settings"].as_array().ok_or("no settings")?;
    assert_eq!(cases.len(), 11);
    for case in cases {
        let env =
            EnvSource::from_pairs(case["env"].as_object().ok_or("no env")?.iter().map(
                |(name, value)| (name.clone(), value.as_str().unwrap_or_default().to_string()),
            ));
        let mut warnings = Vec::new();
        let settings = SessionReplaySettings::from_env(&env, SECRET, &mut warnings);
        assert_eq!(
            read_settings(&settings),
            case["settings"],
            "{}",
            case["env"]
        );
        assert_eq!(settings.encryption_secret, SECRET);
        // What Node warned about, a switch's warning in Node's words (an
        // integer's is worded by `ou-config`).
        let node_warnings = case["warnings"].as_array().ok_or("no warnings")?;
        let warned: Vec<&str> = warnings.iter().map(|w| w.key.as_str()).collect();
        let node_warned: Vec<&str> = node_warnings
            .iter()
            .filter_map(|w| w["envVar"].as_str())
            .collect();
        assert_eq!(warned, node_warned, "{}", case["env"]);
        for (warning, node) in warnings.iter().zip(node_warnings) {
            if warning.key != "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY" {
                assert_eq!(json!(warning.message), node["message"]);
            }
        }
    }
    // Node's defaults are the settings of no environment.
    let defaults = SessionReplaySettings::default();
    assert_eq!(read_settings(&defaults), cases[0]["settings"]);
    assert_eq!(defaults.encryption_secret, "");
    // The secret is never printed.
    let printed = format!(
        "{:?}",
        SessionReplaySettings {
            encryption_secret: SECRET.to_string(),
            ..defaults
        }
    );
    assert!(printed.starts_with("SessionReplaySettings { telemetry_ingestion_disabled: false"));
    assert!(!printed.contains(SECRET));
    Ok(())
}

/// The settings, named as Node names them.
fn read_settings(settings: &SessionReplaySettings) -> Value {
    json!({
        "telemetryIngestionDisabled": settings.telemetry_ingestion_disabled,
        "ingestEnabled": settings.ingest_enabled,
        "enabledByDefault": settings.enabled_by_default,
        "debug": settings.debug,
        "maxBytesPerProjectPerDay": settings.max_bytes_per_project_per_day,
    })
}

// ============================================================================
// PostgreSQL and Valkey only: what Node reads from a database that may fail,
// and keeps on Valkey.
// ============================================================================

#[tokio::test]
async fn a_policy_that_cannot_be_read_throttles_chunks_and_pauses_nothing_else() -> TestResult {
    let Some(replay) = build(
        Backend::Postgres,
        Options {
            unreadable: true,
            ..Options::default()
        },
    )
    .await?
    else {
        return Ok(());
    };
    let shop = for_app("shop");
    let (logged, _guard) = Logged::start();
    let answer = send(
        &replay.app,
        post(CHUNK, &borrowed(&shop), chunk("shop", "s", 0, json!({})))?,
    )
    .await?;
    assert_eq!(
        logged
            .with("SessionReplayIngestService: policy lookup failed: ")
            .len(),
        1
    );
    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer.header("retry-after"), Some("30"));
    assert_eq!(
        answer.json()?,
        json!({ "directive": "throttle", "configEpoch": 0, "reason": "policy-unavailable", "retryAfterSeconds": 30 })
    );
    let answer = send(&replay.app, get(CONFIG, &borrowed(&shop))?).await?;
    assert_eq!(
        String::from_utf8(answer.body)?,
        disabled_config("latest", "policy-unavailable", false)
    );
    assert_eq!(
        logged
            .with("Error resolving the session replay config policy: ")
            .len(),
        1
    );
    let answer = send(&replay.app, get(VALIDATE, &borrowed(&shop))?).await?;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.json()?["isSessionReplayEnabled"], false);
    assert_eq!(answer.json()?["sessionReplayDisabledDetail"], Value::Null);
    assert_eq!(
        logged
            .with("Error resolving the session replay policy during validation: ")
            .len(),
        1
    );
    Ok(())
}

/// A chunk is taken though its application cannot be marked alive, the
/// failure said as Node says it.
#[tokio::test]
async fn a_chunk_is_taken_though_its_application_cannot_be_marked_alive() -> TestResult {
    let Some(replay) = build(
        Backend::Memory,
        Options {
            unwritable_liveness: true,
            ..Options::default()
        },
    )
    .await?
    else {
        return Ok(());
    };
    replay.put_app("shop", &json!({}), 42).await?;
    let (logged, _guard) = Logged::start();
    let answer = send(
        &replay.app,
        post(
            CHUNK,
            &borrowed(&for_app("shop")),
            chunk("shop", "s", 0, json!({})),
        )?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    wait_until_logged(
        &logged,
        "Could not refresh RUM application liveness from session replay: the database is gone",
    )
    .await
}

/// A chunk shares the memory for the requests that are read at the same time.
#[tokio::test]
async fn a_chunk_waits_until_others_leave_room_for_it() -> TestResult {
    let Some(replay) = build(Backend::Memory, Options::default()).await? else {
        return Ok(());
    };
    replay.put_app("shop", &json!({}), 42).await?;
    let budget = decode_budget::global();
    let others = budget.acquire(budget.max_bytes(), None).await?;
    let headers = for_app("shop");
    let request = post(
        CHUNK,
        &borrowed(&headers),
        chunk("shop", "s1", 0, json!({})),
    )?;
    let answering = send(&replay.app, request);
    tokio::pin!(answering);
    let answered = tokio::time::timeout(Duration::from_millis(200), &mut answering).await;
    assert!(answered.is_err(), "it did not wait");
    assert_eq!(budget.waiting_count(), 1);
    drop(others);
    assert_eq!(answering.await?.status, StatusCode::ACCEPTED);
    assert_eq!(budget.in_flight_bytes(), 0);
    Ok(())
}

/// Without product analytics there is nothing left to run for: the recorder is not loaded.
#[tokio::test]
async fn a_config_is_paused_while_its_budget_is_spent() -> TestResult {
    let mut options = Options {
        valkey: true,
        ..Options::default()
    };
    options.settings.max_bytes_per_project_per_day = 100;
    let Some(replay) = build(Backend::Postgres, options).await? else {
        return Ok(());
    };
    let shop = replay
        .put_app("shop", &json!({ "sessionReplayMonthlyBudgetInGB": 1 }), 7)
        .await?;
    let headers = for_app("shop");
    let now = chrono::Utc::now();
    let daily = daily_project_byte_key(&replay.project_id, now);
    let monthly = monthly_application_byte_key(&replay.project_id, &shop, now);

    // Under both budgets: recorded.
    replay.set_key(&daily, "99").await?;
    replay.set_key(&monthly, "1073741823").await?;
    let answer = send(&replay.app, get(CONFIG, &borrowed(&headers))?).await?;
    assert_eq!(answer.json()?["enabled"], true);

    // The application's month is spent: until the first of the next.
    replay.set_key(&monthly, "1073741824").await?;
    let answer = send(&replay.app, get(CONFIG, &borrowed(&headers))?).await?;
    let first_of_next_month = {
        let next = now.date_naive().with_day(1).ok_or("no first")? + chrono::Months::new(1);
        format!("{}T00:00:00.000Z", next.format("%Y-%m-%d"))
    };
    assert_eq!(
        String::from_utf8(answer.body)?,
        format!(
            "{},\"disabledDetail\":\"app-monthly-budget-exhausted\",\"budgetResetsAt\":\"{first_of_next_month}\"}}",
            disabled_config("latest", "budget-exhausted", false).trim_end_matches('}')
        )
    );
    // The project's day is spent: until midnight.
    replay.set_key(&daily, "100").await?;
    let answer = send(&replay.app, get(CONFIG, &borrowed(&headers))?).await?;
    let tomorrow = (now.date_naive() + chrono::Days::new(1)).format("%Y-%m-%d");
    assert_eq!(
        answer.json()?["disabledDetail"],
        "project-daily-budget-exhausted"
    );
    assert_eq!(
        answer.json()?["budgetResetsAt"],
        format!("{tomorrow}T00:00:00.000Z")
    );
    // The application was seen alive all the same.
    replay.wait_until_alive(&shop).await?;
    replay.delete_key(&daily).await?;
    replay.delete_key(&monthly).await?;

    // A counter that cannot be read pauses nothing, as in Node.
    let valkey = replay.valkey.as_ref().ok_or("no Valkey")?;
    let _: u64 = valkey
        .client()
        .eval(
            "return redis.call('LPUSH', KEYS[1], ARGV[1])",
            vec![daily.clone()],
            vec!["not a counter"],
        )
        .await?;
    let (logged, _guard) = Logged::start();
    let answer = send(&replay.app, get(CONFIG, &borrowed(&headers))?).await?;
    assert_eq!(answer.json()?["enabled"], true);
    let said = logged.with(&format!(
        "SessionReplayUsage: could not read the byte counter at {daily}: "
    ));
    assert_eq!(said.len(), 1);
    assert!(
        said.iter().all(|line| line.contains("WRONGTYPE")),
        "{said:?}"
    );
    replay.delete_key(&daily).await?;
    Ok(())
}

/// A spent budget stops the recordings and nothing else (#20653): the recorder of a page or an app
/// that opens runs on for the events of product analytics, and is told which budget it is and when
/// it clears. Whoever is to be recorded next still is, once it has.
#[tokio::test]
async fn a_spent_budget_leaves_the_events_of_product_analytics() -> TestResult {
    let mut options = Options {
        valkey: true,
        ..Options::default()
    };
    options.settings.max_bytes_per_project_per_day = 100;
    let Some(replay) = build(Backend::Postgres, options).await? else {
        return Ok(());
    };
    let columns = json!({ "isProductAnalyticsEnabled": true, "sessionReplayMonthlyBudgetInGB": 1 });
    let shop = replay.put_app("shop", &columns, 7).await?;
    let headers = for_app("shop");
    let mut web = borrowed(&headers);
    web.push(("x-oneuptime-user-ref", "user-1"));
    let mut mobile = web.clone();
    mobile.push(("x-oneuptime-replay-recorder-kind", "rn-view-tree"));
    mobile.push(("x-oneuptime-mobile-app-identifier", MOBILE_APP));
    let target = target_key(SECRET, &replay.project_id, "shop", "user-1");

    let now = chrono::Utc::now();
    let tomorrow = now.date_naive() + chrono::Days::new(1);
    let next_month = now.date_naive().with_day(1).ok_or("no first")? + chrono::Months::new(1);
    for (counter, spent, detail, until) in [
        (
            daily_project_byte_key(&replay.project_id, now),
            "100",
            "project-daily-budget-exhausted",
            tomorrow,
        ),
        (
            monthly_application_byte_key(&replay.project_id, &shop, now),
            "1073741824",
            "app-monthly-budget-exhausted",
            next_month,
        ),
    ] {
        replay.set_key(&target, "1").await?;
        replay.set_key(&counter, spent).await?;
        for headers in [&web, &mobile] {
            let answer = send(&replay.app, get(CONFIG, headers)?).await?;
            let until = format!("{until}T00:00:00.000Z");
            assert_events_alone(&answer.json()?, detail, Some(&until));
        }

        // It is recorded again as soon as the budget is there again.
        replay.delete_key(&counter).await?;
        let config = send(&replay.app, get(CONFIG, &web)?).await?.json()?;
        assert_eq!(
            ["samplePercentage", "isTargeted"].map(|field| config[field].clone()),
            [json!(100), json!(true)]
        );
        for field in ["sessionReplayDisabledDetail", "budgetResetsAt"] {
            assert_eq!(config.get(field), None, "{detail}");
        }
    }
    Ok(())
}

/// What the budget alerts, Settings and Replay Health read of an application (#17216): when its
/// last chunk was stored, written once however many came that minute, and when one was refused for
/// a used-up budget. Asking for its settings says neither.
#[tokio::test]
async fn an_application_says_when_it_last_recorded_and_when_its_budget_ran_out() -> TestResult {
    let options = Options {
        valkey: true,
        ..Options::default()
    };
    let Some(replay) = build(Backend::Postgres, options).await? else {
        return Ok(());
    };
    let Rows::Postgres { pool, .. } = &replay.rows else {
        return Err("the rows are on PostgreSQL".into());
    };
    let shop = replay
        .put_app("shop", &json!({ "sessionReplayMonthlyBudgetInGB": 1 }), 3)
        .await?;
    // Every write of either time leaves a line.
    sqlx::raw_sql(
        r#"CREATE TABLE "Marks" ("id" serial, "storedAt" timestamptz, "refusedAt" timestamptz);
           CREATE FUNCTION "noteMark"() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               INSERT INTO "Marks" ("storedAt", "refusedAt")
               VALUES (NEW."sessionReplayLastChunkReceivedAt", NEW."sessionReplayBudgetExceededAt");
               RETURN NEW;
           END $$;
           CREATE TRIGGER "noteMark" AFTER UPDATE
               OF "sessionReplayLastChunkReceivedAt", "sessionReplayBudgetExceededAt"
               ON "RumApplication" FOR EACH ROW EXECUTE FUNCTION "noteMark"();"#,
    )
    .execute(pool)
    .await?;
    let headers = for_app("shop");
    let headers = borrowed(&headers);
    let answer = send(&replay.app, get(CONFIG, &headers)?).await?;
    assert_eq!(answer.json()?["enabled"], true);
    replay.wait_until_alive(&shop).await?;
    assert!(marks_once(pool, 0).await?.is_empty());

    for index in 0..100 {
        let request = post(CHUNK, &headers, chunk("shop", "s-1", index, json!({})))?;
        let answer = send(&replay.app, request).await?;
        assert_eq!(answer.status, StatusCode::ACCEPTED, "{index}");
    }
    let marks = marks_once(pool, 1).await?;
    assert_eq!(marks, [(true, false)]);

    let monthly = monthly_application_byte_key(&replay.project_id, &shop, Utc::now());
    replay.set_key(&monthly, "1073741824").await?;
    for index in 100..110 {
        let request = post(CHUNK, &headers, chunk("shop", "s-1", index, json!({})))?;
        let answer = send(&replay.app, request).await?;
        assert_eq!(answer.status, StatusCode::NO_CONTENT);
        assert_eq!(
            answer.header("x-oneuptime-replay-reason"),
            Some("app-monthly-budget-exhausted")
        );
    }
    let marks = marks_once(pool, 2).await?;
    assert_eq!(marks, [(true, false), (true, true)]);
    replay.delete_key(&monthly).await?;
    Ok(())
}

/// The writes of an application's two times so far, whether each of the times was set a moment ago,
/// once there are `expected`, at most five seconds later.
async fn marks_once(pool: &PgPool, expected: usize) -> Result<Vec<(bool, bool)>, Failure> {
    let recent = |column: &str| {
        format!(
            r#"COALESCE("{column}" BETWEEN NOW() - INTERVAL '1 minute' AND NOW() + INTERVAL '1 minute', FALSE)"#
        )
    };
    let sql = format!(
        r#"SELECT {}, {} FROM "Marks" ORDER BY "id""#,
        recent("storedAt"),
        recent("refusedAt")
    );
    for _ in 0..100 {
        let marks: Vec<(bool, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(pool)
            .await?;
        if marks.len() >= expected {
            return Ok(marks);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!("there were never {expected} writes").into())
}

#[tokio::test]
async fn a_target_records_its_users_next_session_once() -> TestResult {
    let Some(replay) = build(
        Backend::Postgres,
        Options {
            valkey: true,
            ..Options::default()
        },
    )
    .await?
    else {
        return Ok(());
    };
    replay.put_app("shop", &json!({}), 3).await?;
    let user = "user@example.com";
    let key = target_key(SECRET, &replay.project_id, "Shop", user);
    replay.set_key(&key, "1").await?;
    let headers = for_app("shop");
    let mut named = borrowed(&headers);
    named.push(("x-oneuptime-user-ref", "user%40example.com"));
    let answer = send(&replay.app, get(CONFIG, &named)?).await?;
    assert_eq!(answer.json()?["isTargeted"], true);
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    assert!(!replay.key_exists(&key).await?);
    let answer = send(&replay.app, get(CONFIG, &named)?).await?;
    assert_eq!(answer.json()?["isTargeted"], false);

    // A reference that does not decode is taken as it was sent.
    let raw = "100%";
    let key = target_key(SECRET, &replay.project_id, "shop", raw);
    replay.set_key(&key, "1").await?;
    let mut undecoded = borrowed(&headers);
    undecoded.push(("x-oneuptime-user-ref", raw));
    let answer = send(&replay.app, get(CONFIG, &undecoded)?).await?;
    assert_eq!(answer.json()?["isTargeted"], true);

    // One too long to name anyone targets no one.
    let long = "u".repeat(513);
    let key = target_key(SECRET, &replay.project_id, "shop", &long);
    replay.set_key(&key, "1").await?;
    let mut too_long = borrowed(&headers);
    too_long.push(("x-oneuptime-user-ref", long.as_str()));
    let answer = send(&replay.app, get(CONFIG, &too_long)?).await?;
    assert_eq!(answer.json()?["isTargeted"], false);
    assert!(replay.key_exists(&key).await?);
    replay.delete_key(&key).await?;
    Ok(())
}

#[tokio::test]
async fn a_chunk_of_a_session_erasure_took_is_never_written() -> TestResult {
    let Some(replay) = build(
        Backend::Postgres,
        Options {
            valkey: true,
            ..Options::default()
        },
    )
    .await?
    else {
        return Ok(());
    };
    replay.put_app("shop", &json!({}), 3).await?;
    // Erasure tombstoned the session before deleting it.
    let erased = format!("replay:erased:{}", replay.project_id);
    let valkey = replay.valkey.as_ref().ok_or("no Valkey")?;
    let _: i64 = valkey
        .client()
        .eval(
            "redis.call('SADD', KEYS[1], ARGV[1]); return redis.call('EXPIRE', KEYS[1], 300)",
            vec![erased.clone()],
            vec!["gone".to_string()],
        )
        .await?;
    let headers = for_app("shop");
    let mut both = chunk("shop", "gone", 0, json!({}));
    both.extend(chunk("shop", "kept", 0, json!({})));
    let answer = send(&replay.app, post(CHUNK, &borrowed(&headers), both)?).await?;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    let sessions: Vec<String> = replay
        .buffer
        .rows_for_table("RumSessionChunkV1")
        .iter()
        .filter_map(|row| row["sessionId"].as_str().map(str::to_string))
        .collect();
    assert!(
        sessions.iter().all(|session| session != "gone"),
        "{sessions:?}"
    );
    assert!(
        sessions.iter().any(|session| session == "kept"),
        "{sessions:?}"
    );
    replay.delete_key(&erased).await?;
    Ok(())
}

// ============================================================================
// The recorder's files, as Node's artifact routes send them.
// ============================================================================

/// Sets when the file at `path` was last changed to `seconds` after the epoch.
fn set_modified(path: &Path, seconds: u64) -> TestResult {
    let file = std::fs::File::options().write(true).open(path)?;
    file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds))?;
    Ok(())
}

#[tokio::test]
async fn the_recorder_is_served_as_node_serves_it() -> TestResult {
    let Some(replay) = build(Backend::Memory, Options::default()).await? else {
        return Ok(());
    };
    let dist = replay._dist.path().join("dist");
    let loader = dist.join("loader.js");
    set_modified(&loader, 1_700_000_000)?;

    let answer = send(&replay.app, get("/session-replay/v1/recorder.js", &[])?).await?;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.body, b"window.loader = 1;");
    let etag = format!("W/\"12-{:x}\"", 1_700_000_000_000_u64);
    for (name, value) in [
        ("content-type", "application/javascript; charset=utf-8"),
        ("cache-control", "public, max-age=300"),
        ("access-control-allow-origin", "*"),
        ("x-content-type-options", "nosniff"),
        ("etag", etag.as_str()),
        ("last-modified", "Tue, 14 Nov 2023 22:13:20 GMT"),
    ] {
        assert_eq!(answer.header(name), Some(value), "{name}");
    }
    assert_eq!(answer.header("vary"), None);
    // A copy that is current: 304, without its type.
    let current = send(
        &replay.app,
        get(
            "/telemetry/session-replay/v1/recorder.js",
            &[("if-none-match", etag.as_str())],
        )?,
    )
    .await?;
    assert_eq!(current.status, StatusCode::NOT_MODIFIED);
    assert!(current.body.is_empty());
    assert_eq!(current.header("content-type"), None);
    assert_eq!(current.header("etag"), Some(etag.as_str()));

    // Stored brotli and gzip beside it: sent as the browser takes them.
    std::fs::write(dist.join("loader.js.br"), b"BR")?;
    std::fs::write(dist.join("loader.js.gz"), b"GZIP")?;
    for (accepted, encoding, body) in [
        (Some("gzip, br"), Some("br"), b"BR".as_slice()),
        (Some("gzip"), Some("gzip"), b"GZIP".as_slice()),
        (None, None, b"window.loader = 1;".as_slice()),
    ] {
        let headers: Vec<(&str, &str)> = accepted
            .map(|a| ("accept-encoding", a))
            .into_iter()
            .collect();
        let answer = send(
            &replay.app,
            get("/session-replay/v1/recorder.js", &headers)?,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.header("content-encoding"), encoding, "{accepted:?}");
        assert_eq!(answer.header("vary"), Some("Accept-Encoding"));
        assert_eq!(answer.body, body);
    }
    // A stored copy older than the file is not sent.
    set_modified(&dist.join("loader.js.br"), 1_600_000_000)?;
    let answer = send(
        &replay.app,
        get(
            "/session-replay/v1/recorder.js",
            &[("accept-encoding", "br")],
        )?,
    )
    .await?;
    assert_eq!(answer.header("content-encoding"), None);
    assert_eq!(answer.body, b"window.loader = 1;");
    // One that cannot be read: the file as it is.
    let gz = dist.join("loader.js.gz");
    std::fs::set_permissions(&gz, std::os::unix::fs::PermissionsExt::from_mode(0o000))?;
    if std::fs::read(&gz).is_err() {
        let answer = send(
            &replay.app,
            get(
                "/session-replay/v1/recorder.js",
                &[("accept-encoding", "gzip")],
            )?,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.header("content-encoding"), None);
        assert_eq!(answer.body, b"window.loader = 1;");
    }
    std::fs::set_permissions(&gz, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;

    // The recorder: `latest` never kept, the hashed one kept a year.
    let answer = send(&replay.app, get("/session-replay/latest/recorder.js", &[])?).await?;
    assert_eq!(
        (answer.status, answer.header("cache-control")),
        (StatusCode::OK, Some("no-store"))
    );
    assert_eq!(answer.body, b"window.recorder = 1;");
    let hashed = send(
        &replay.app,
        get("/session-replay/latest/recorder.AAAAAAAAAA-_bbbb.js", &[])?,
    )
    .await?;
    assert_eq!(
        (hashed.status, hashed.header("cache-control")),
        (StatusCode::OK, Some("public, max-age=31536000, immutable"))
    );
    // Another build's hash, or none Node would take: 404, never kept.
    for uri in [
        "/session-replay/latest/recorder.BBBBBBBBBBBBBBBB.js",
        "/session-replay/latest/recorder.short.js",
    ] {
        let answer = send(&replay.app, get(uri, &[])?).await?;
        assert_eq!(
            (answer.status, answer.header("cache-control")),
            (StatusCode::NOT_FOUND, Some("no-store")),
            "{uri}"
        );
    }
    // Names no route of Node's has.
    for uri in [
        "/session-replay/latest/recorder.a.b.js",
        "/session-replay/latest/other.js",
    ] {
        let answer = send(&replay.app, get(uri, &[])?).await?;
        assert_eq!(
            (answer.status, answer.header("cache-control")),
            (StatusCode::NOT_FOUND, None),
            "{uri}"
        );
    }
    // A file the manifest lists that is not there: 500.
    std::fs::remove_file(dist.join("recorder.js"))?;
    let answer = send(&replay.app, get("/session-replay/latest/recorder.js", &[])?).await?;
    assert_eq!(answer.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        answer.header("content-type"),
        Some("application/javascript; charset=utf-8")
    );
    assert_eq!(answer.header("cache-control"), Some("no-store"));

    // No build: nothing to send.
    let Some(unbuilt) = build(
        Backend::Memory,
        Options {
            integrity: None,
            ..Options::default()
        },
    )
    .await?
    else {
        return Ok(());
    };
    let answer = send(&unbuilt.app, get("/session-replay/v1/recorder.js", &[])?).await?;
    assert_eq!(
        (answer.status, answer.header("cache-control")),
        (StatusCode::NOT_FOUND, None)
    );
    for uri in [
        "/session-replay/latest/recorder.js",
        "/session-replay/latest/recorder.AAAAAAAAAA-_bbbb.js",
    ] {
        let answer = send(&unbuilt.app, get(uri, &[])?).await?;
        assert_eq!(
            (answer.status, answer.header("cache-control")),
            (StatusCode::NOT_FOUND, Some("no-store")),
            "{uri}"
        );
    }
    // A manifest that does not read is no build either.
    let Some(garbled) = build(
        Backend::Memory,
        Options {
            integrity: None,
            ..Options::default()
        },
    )
    .await?
    else {
        return Ok(());
    };
    std::fs::create_dir_all(garbled._dist.path().join("dist"))?;
    std::fs::write(
        garbled._dist.path().join("dist/manifest.json"),
        b"{not json",
    )?;
    let answer = send(&garbled.app, get(CONFIG, &borrowed(&for_app("shop")))?).await?;
    assert_eq!(answer.json()?["disabledReason"], "recorder-not-built");
    Ok(())
}

/// A chunk request is counted in the telemetry ingestion metrics by the replay's own outcomes, as
/// Node's replay metrics counted it: 202 accepted, 204 refused under the gate's reason (and the
/// switch, when replay is not enabled), 5xx an error, with the size of the body as it came. A
/// chunk whose key is refused is not counted: Node counted one only once its key and body were
/// read. The counters are this process's, and nextest runs each test in a process of its own.
#[tokio::test]
async fn a_chunk_request_is_counted_by_the_replays_own_outcomes() -> TestResult {
    use ou_runtime::app_metrics::telemetry_ingest::{BYTES, REQUEST_COUNT};
    let counted = |outcome: &str, reason: &str, detail: Option<&str>| {
        let mut attributes = vec![
            ("telemetry.signal", "session-replay"),
            ("telemetry.surface", "session-replay"),
            ("outcome", outcome),
            ("reason", reason),
        ];
        attributes.extend(detail.map(|detail| ("reason.detail", detail)));
        // Each is one the page about these metrics lists.
        for (name, _) in &attributes {
            assert!(REQUEST_COUNT.attributes.contains(name), "{name}");
        }
        REQUEST_COUNT.sum_of(&attributes)
    };
    let Some(replay) = build(Backend::Memory, Options::default()).await? else {
        return Ok(());
    };
    replay.put_app("shop", &json!({}), 42).await?;
    let headers = for_app("shop");

    let taken = chunk("shop", "s1", 0, json!({}));
    let taken_bytes = taken.len();
    let answer = send(&replay.app, post(CHUNK, &borrowed(&headers), taken)?).await?;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    assert_eq!(counted("accepted", "accepted", None), 1.0);

    let past_the_end = chunk("shop", "s2", 480, json!({}));
    let past_the_end_bytes = past_the_end.len();
    let answer = send(&replay.app, post(CHUNK, &borrowed(&headers), past_the_end)?).await?;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(counted("refused", "session-chunk-cap", None), 1.0);

    replay.buffer.set_backpressure(Some(503));
    let unstored = chunk("shop", "s3", 0, json!({}));
    let unstored_bytes = unstored.len();
    let answer = send(&replay.app, post(CHUNK, &borrowed(&headers), unstored)?).await?;
    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(counted("error", "staging-failed", None), 1.0);
    replay.buffer.set_backpressure(None);

    // A key nobody has: not counted.
    let mut wrong_key = for_app("shop");
    for (name, value) in &mut wrong_key {
        if *name == "x-oneuptime-token" {
            *value = "no-such-key".to_string();
        }
    }
    let answer = send(
        &replay.app,
        post(
            CHUNK,
            &borrowed(&wrong_key),
            chunk("shop", "s4", 0, json!({})),
        )?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        BYTES.sum_of(&[
            ("telemetry.signal", "session-replay"),
            ("telemetry.surface", "session-replay"),
        ]),
        (taken_bytes + past_the_end_bytes + unstored_bytes) as f64
    );

    // A project that does not allow replay: refused, and why.
    let Some(refused) = build(Backend::Memory, Options::default()).await? else {
        return Ok(());
    };
    refused.allow(false).await?;
    let answer = send(
        &refused.app,
        post(CHUNK, &borrowed(&headers), chunk("shop", "s", 0, json!({})))?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(
        counted("refused", "not-enabled", Some("project-not-allowed")),
        1.0
    );
    Ok(())
}

/// A request may hold a chunk that says it lies days after its session began, beside others that
/// can be kept: they are, and the recorder is told that all went well. The application's Health
/// page and the server's own metrics count the one that is left out, with why. A request that the
/// application refuses, or that the recorder sends again, counts none (#19466).
#[tokio::test]
async fn a_chunk_that_is_left_out_for_its_place_in_time_is_counted() -> TestResult {
    use ou_runtime::app_metrics::telemetry_ingest::REQUEST_COUNT;
    const REASON: &str = "chunk-offset-out-of-bounds";
    let Some(replay) = build(Backend::Memory, Options::default()).await? else {
        return Ok(());
    };
    let needs_consent = json!({ "sessionReplayConsentMode": "RequireExplicit" });
    replay.put_app("shop", &needs_consent, 42).await?;
    let headers = for_app("shop");
    let drops = drop_counter_key(&replay.project_id, "shop", Utc::now());
    for (consent, backpressure, status, stored, counted) in [
        ("Unknown", None, StatusCode::NO_CONTENT, 0, 0),
        ("Granted", Some(503), StatusCode::SERVICE_UNAVAILABLE, 0, 0),
        ("Granted", None, StatusCode::ACCEPTED, 1, 1),
    ] {
        replay.buffer.set_backpressure(backpressure);
        let mut body = chunk("shop", "s", 0, json!({ "consentState": consent }));
        body.extend(chunk(
            "shop",
            "s",
            1,
            json!({
                "consentState": consent,
                "chunkEndOffsetMs": MAX_SESSION_REPLAY_CHUNK_OFFSET_MS + 1,
            }),
        ));
        let answer = send(&replay.app, post(CHUNK, &borrowed(&headers), body)?).await?;
        assert_eq!(answer.status, status);
        let chunks = replay.buffer.rows_for_table("RumSessionChunkV1");
        assert_eq!(chunks.len(), stored, "{status}");
        let on_the_page = replay.kept.hash_entries(&drops).get(REASON).copied();
        assert_eq!(on_the_page.unwrap_or(0), counted, "{status}");
        let of_the_server = REQUEST_COUNT.sum_of(&[
            ("telemetry.signal", "session-replay"),
            ("outcome", "dropped"),
            ("drop.reason", REASON),
        ]);
        assert_eq!(of_the_server, counted as f64, "{status}");
    }
    Ok(())
}

/// `A4-T4-08`: Refused and dropped session replay chunks increment the canonical
/// `replay:refusals:{projectId}:{appScope}:{YYYY-MM-DD}` and
/// `replay:drops:{projectId}:{appScope}:{YYYY-MM-DD}` Valkey hashes with TTL.
#[tokio::test]
async fn a4_t4_08_replay_routes_record_refusal_and_drop_health_counters() -> TestResult {
    let Some(disallowed) = build(
        Backend::Postgres,
        Options {
            valkey: true,
            ..Options::default()
        },
    )
    .await?
    else {
        return Ok(());
    };
    let Some(replay) = build(
        Backend::Postgres,
        Options {
            valkey: true,
            ..Options::default()
        },
    )
    .await?
    else {
        return Ok(());
    };
    let valkey = replay.valkey.as_ref().ok_or("valkey required")?;
    let now = Utc::now();
    let app_ref_key = refusal_counter_key(&replay.project_id, "shop", now);
    let unresolved_ref_key = refusal_counter_key(
        &disallowed.project_id,
        UNRESOLVED_APPLICATION_COUNTER_SCOPE,
        now,
    );
    let app_drop_key = drop_counter_key(&replay.project_id, "shop", now);
    let erased_key = format!("replay:erased:{}", replay.project_id);

    let outcome = async {
        // 1. Refusal before an application is resolved (`not-enabled` because project disallows replay)
        //    must be filed under `(unresolved-application)` rather than trusting the client's appIdentifier.
        disallowed.allow(false).await?;
        let headers = for_app("shop");
        let ans_unres = send(
            &disallowed.app,
            post(
                CHUNK,
                &borrowed(&headers),
                chunk("shop", "s-unres", 0, json!({})),
            )?,
        )
        .await?;
        assert_eq!(ans_unres.status, StatusCode::NO_CONTENT);
        let unresolved_map = valkey.hash_entries(&unresolved_ref_key).await?;
        assert_eq!(
            unresolved_map.get("not-enabled").map(String::as_str),
            Some("1"),
            "unresolved refusal map: {unresolved_map:?}"
        );
        let ttl: i64 = valkey.client().ttl(&unresolved_ref_key).await?;
        assert!(ttl > 0, "refusal hash must carry 48h TTL, got {ttl}");

        // 2. Proven application refusals (`session-chunk-cap`, `origin-not-allowed`, `consent-required`)
        //    file under the proven `appIdentifier` (`shop`).
        replay
            .put_app(
                "shop",
                &json!({
                    "sessionReplayAllowedOrigins": ["https://allowed.example"],
                    "sessionReplayConsentMode": "RequireExplicit",
                }),
                42,
            )
            .await?;

        // Origin mismatch -> origin-not-allowed (HTTP 403)
        let mut bad_origin_hdrs = for_app("shop");
        bad_origin_hdrs.push(("origin", "https://evil.example".to_string()));
        let ans_orig = send(
            &replay.app,
            post(
                CHUNK,
                &borrowed(&bad_origin_hdrs),
                chunk("shop", "s-orig", 0, json!({ "consentState": "Granted" })),
            )?,
        )
        .await?;
        assert_eq!(ans_orig.status, StatusCode::FORBIDDEN);

        // Missing consent -> consent-required
        let mut ok_hdrs = for_app("shop");
        ok_hdrs.push(("origin", "https://allowed.example".to_string()));
        let ans_consent = send(
            &replay.app,
            post(
                CHUNK,
                &borrowed(&ok_hdrs),
                chunk("shop", "s-consent", 0, json!({ "consentState": "Unknown" })),
            )?,
        )
        .await?;
        assert_eq!(ans_consent.status, StatusCode::NO_CONTENT);

        // Past chunk cap -> session-chunk-cap
        let ans_cap = send(
            &replay.app,
            post(
                CHUNK,
                &borrowed(&ok_hdrs),
                chunk("shop", "s-cap", 480, json!({ "consentState": "Granted" })),
            )?,
        )
        .await?;
        assert_eq!(ans_cap.status, StatusCode::NO_CONTENT);

        let app_ref_map = valkey.hash_entries(&app_ref_key).await?;
        assert_eq!(
            app_ref_map.get("origin-not-allowed").map(String::as_str),
            Some("1"),
            "app refusals: {app_ref_map:?}"
        );
        assert_eq!(
            app_ref_map.get("consent-required").map(String::as_str),
            Some("1"),
            "app refusals: {app_ref_map:?}"
        );
        assert_eq!(
            app_ref_map.get("session-chunk-cap").map(String::as_str),
            Some("1"),
            "app refusals: {app_ref_map:?}"
        );

        // 3. Erased session chunk drop (`session-erased`) increments `replay:drops:{projectId}:shop:{today}`
        //    and returns 202 without storing the chunk.
        let store = ValkeyReplay::new(valkey.client().clone());
        store
            .add_members(&erased_key, &["s-erased".to_string()], 300)
            .await?;
        let ans_drop = send(
            &replay.app,
            post(
                CHUNK,
                &borrowed(&ok_hdrs),
                chunk("shop", "s-erased", 0, json!({ "consentState": "Granted" })),
            )?,
        )
        .await?;
        assert_eq!(ans_drop.status, StatusCode::ACCEPTED);
        let drop_map = valkey.hash_entries(&app_drop_key).await?;
        assert_eq!(
            drop_map.get("session-erased").map(String::as_str),
            Some("1"),
            "app drops: {drop_map:?}"
        );
        let drop_ttl: i64 = valkey.client().ttl(&app_drop_key).await?;
        assert!(drop_ttl > 0, "drop hash must carry 48h TTL, got {drop_ttl}");

        TestResult::Ok(())
    }
    .await;

    let _: i64 = valkey
        .client()
        .del(vec![
            app_ref_key,
            unresolved_ref_key,
            app_drop_key,
            erased_key,
        ])
        .await?;
    outcome
}

/// Regression for #21765: project daily and app monthly replay budgets charge the full uploaded
/// staged frame bytes (envelope line + newline + payload), not payload bytes alone.
#[tokio::test]
async fn session_replay_budgets_charge_full_uploaded_frame_including_envelope() -> TestResult {
    let body_0 = chunk(
        "shop",
        "sess-budget-wire",
        0,
        json!({
            "url": "https://shop.example/checkout/step-1",
            "routes": ["/checkout", "/checkout/step-1"],
            "traceIds": ["0123456789abcdef0123456789abcdef"]
        }),
    );
    let body_1 = chunk(
        "shop",
        "sess-budget-wire",
        1,
        json!({
            "url": "https://shop.example/checkout/step-2",
            "routes": ["/checkout", "/checkout/step-2"],
            "traceIds": ["fedcba9876543210fedcba9876543210"]
        }),
    );
    // Each chunk has only 2 bytes of payload (`[]`), while the full frame (envelope + '\n' +
    // payload) is >200 bytes. Set the daily budget between 1 frame and 2 frames.
    assert!(body_0.len() > 200 && body_1.len() > 200);
    let daily_limit = i64::try_from(body_0.len() + 50)?;
    let mut options = Options::default();
    options.settings.max_bytes_per_project_per_day = daily_limit;
    let replay = build(Backend::Memory, options)
        .await?
        .ok_or("in-memory replay")?;
    let shop_id = replay
        .put_app("shop", &json!({ "sessionReplayMonthlyBudgetInGB": 1 }), 1)
        .await?;
    let headers = for_app("shop");
    let headers = borrowed(&headers);

    let first = send(&replay.app, post(CHUNK, &headers, body_0.clone())?).await?;
    assert_eq!(first.status, StatusCode::ACCEPTED);

    let now = Utc::now();
    let daily_key = daily_project_byte_key(&replay.project_id, now);
    let monthly_key = monthly_application_byte_key(&replay.project_id, &shop_id, now);
    let daily_used = replay.kept.get(&daily_key).await?;
    let monthly_used = replay.kept.get(&monthly_key).await?;
    assert_eq!(
        daily_used.as_deref(),
        Some(body_0.len().to_string().as_str()),
        "daily budget must charge full frame wire bytes (envelope + newline + payload)"
    );
    assert_eq!(
        monthly_used.as_deref(),
        Some(body_0.len().to_string().as_str()),
        "monthly budget must charge full frame wire bytes (envelope + newline + payload)"
    );

    // Second frame pushes total uploaded wire bytes over `daily_limit` (even though payloadBytes
    // alone is only 4 bytes) and must be refused with budget-exhausted.
    let second = send(&replay.app, post(CHUNK, &headers, body_1)?).await?;
    assert_eq!(second.status, StatusCode::NO_CONTENT);
    assert_eq!(
        second.header("x-oneuptime-replay-reason"),
        Some("budget-exhausted")
    );
    Ok(())
}
