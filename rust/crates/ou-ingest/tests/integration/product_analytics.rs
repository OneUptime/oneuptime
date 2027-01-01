//! A RUM recorder's product analytics batches, sent over HTTP as a recorder
//! sends them (`POST /session-replay/v1/events`), and the sessions its replay
//! chunks count in the application's own signals: what lands in ClickHouse
//! and in the metric catalog, on a live PostgreSQL, ClickHouse and Valkey
//! (Node's `ProductAnalyticsEventIngest` and `SessionReplaySignalMetrics`).

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use chrono::Utc;
use fred::prelude::KeysInterface;
use http_body_util::BodyExt;
use ou_billing::SubscriptionPlans;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_cache::{LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::{
    ClickHouseBaseline, ClickHouseClient, ClickHouseError, ClusterTarget, IngestBuffer, WalConfig,
    WalRecord,
};
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_ingest::auth::{InMemoryTelemetryKeyStore, TelemetryKeyPolicy};
use ou_ingest::replay_artifacts::RecorderArtifacts;
use ou_ingest::replay_liveness::InMemoryApplicationLiveness;
use ou_ingest::replay_policy::{PgSessionReplayPolicySource, SessionReplayGate};
use ou_ingest::replay_valkey::{ReplayValkey, ValkeyReplay};
use ou_ingest::rum_metrics::{IngestRumMetricStore, RumMetrics};
use ou_ingest::session_replay::{
    self, derive_identified_user_key, SessionReplayChunkStorage, SessionReplaySettings,
    SessionReplayState,
};
use ou_model_hooks::rum_application::replay_plan::ReplayPlans;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::ttl_cache::SystemClock;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use tower::ServiceExt;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const KEY: &str = concat!("events-", "server-", "key");
const SECRET: &str = concat!("events-", "test-secret");
const APP: &str = "shop-web";
const EVENTS: &str = "/telemetry/session-replay/v1/events";
/// The tables the recorders' ingest writes.
const TABLES: [&str; 4] = [
    "MetricItemV3",
    "RumProductAnalyticsEventV1",
    "RumSessionChunkV1",
    "RumSessionV1",
];

/// Inserts each batch as it comes, as the app does, and while nobody holds `turn`.
struct Inserts {
    ch: ClickHouseClient,
    turn: Arc<RwLock<()>>,
}

#[async_trait]
impl IngestBuffer for Inserts {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        let _turn = self.turn.read().await;
        self.ch
            .insert_json_each_row_bytes(&record.table, &record.payload)
            .await
    }

    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        Ok(Vec::new())
    }

    fn buffered_bytes(&self) -> u64 {
        0
    }
}

/// A project's RUM application, and the ingest its recorders send to.
struct Shop {
    pool: PgPool,
    ch: ClickHouseClient,
    valkey: Arc<ValkeyCacheBackend>,
    metrics: Arc<RumMetrics>,
    /// Held by a test for as long as nothing is to be inserted.
    inserts: Arc<RwLock<()>>,
    app: axum::Router,
    project: Uuid,
    application: Uuid,
    _wal: tempfile::TempDir,
    _pg: ou_testkit::TestPgDatabase,
    _ch_db: ou_testkit::TestClickHouseDatabase,
}

/// The instance's settings the shop runs under: replay offered, targets signed with [`SECRET`].
fn shop_settings() -> SessionReplaySettings {
    SessionReplaySettings {
        enabled_by_default: true,
        encryption_secret: SECRET.to_string(),
        ..SessionReplaySettings::default()
    }
}

impl Shop {
    /// An application with replay and product analytics on, and `columns` over
    /// a new one's.
    async fn open(columns: Value) -> Result<Option<Self>, AnyError> {
        Self::open_with(columns, shop_settings()).await
    }

    /// The same, on an instance with `settings`.
    async fn open_with(
        columns: Value,
        settings: SessionReplaySettings,
    ) -> Result<Option<Self>, AnyError> {
        Self::open_on(columns, settings, ReplayPlans::default()).await
    }

    /// The same, of a project that is on none of `plans`.
    async fn open_on(
        columns: Value,
        settings: SessionReplaySettings,
        plans: ReplayPlans,
    ) -> Result<Option<Self>, AnyError> {
        let Some((pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let Some(ch_db) = ou_testkit::TestClickHouseDatabase::reserve()? else {
            return Ok(None);
        };
        let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
            return Ok(None);
        };
        let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
        let ch = ou_db_ch::testing::client_for(&ch_db)?;
        let mut text = String::new();
        for object in ClickHouseBaseline::embedded()?.objects() {
            let name = object.name();
            if TABLES.contains(&name.trim_end_matches("Local")) {
                text.push_str(&format!(
                    "-- ou:statement {name}\n{}\n\n",
                    object.statement()
                ));
            }
        }
        let target = ClusterTarget::new(ch_db.database(), ou_db_ch::testing::TEST_CLUSTER, None)?;
        ou_db_ch::apply_clickhouse_baseline(&ch, &ClickHouseBaseline::parse(&text)?, &target)
            .await?;

        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "isSessionReplayAllowed") VALUES ($1, 1, 'Shop', $2, true)"#,
        )
        .bind(project)
        .bind(format!("shop-{project}"))
        .execute(&pool)
        .await?;
        let mut on = json!({
            "isSessionReplayEnabled": true,
            "isProductAnalyticsEnabled": true,
            "retainTelemetryDataForDays": 90,
        });
        if let (Some(on), Some(columns)) = (on.as_object_mut(), columns.as_object()) {
            on.extend(columns.clone());
        }
        let names = on
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, _)| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let application = Uuid::new_v4();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "RumApplication" (_id, version, "projectId", name, slug, "appIdentifier", {names})
               SELECT $1, 1, $2, $3, $4, $3, {names}
               FROM jsonb_populate_record(NULL::"RumApplication", $5)"#
        )))
        .bind(application)
        .bind(project)
        .bind(APP)
        .bind(format!("shop-{application}"))
        .bind(sqlx::types::Json(on))
        .execute(&pool)
        .await?;

        let wal = tempfile::tempdir()?;
        let otlp = Arc::new(OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: Arc::new(InMemoryKeyStore::new()),
            rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::new(InMemoryBudgetGate::new()),
            scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
            pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
            wal_writer: Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
                WalConfig::new(wal.path().join("wal")),
            ))?),
            encryption_secret: SECRET.into(),
            max_wire_bytes: 1024 * 1024,
            max_decompressed_bytes: 2 * 1024 * 1024,
            service_resolver: Arc::new(TelemetryServiceResolver::new(
                Arc::new(PgTelemetryServiceStore::new(pool.clone())),
                Arc::new(LocalCacheBackend::new(100)),
            )),
        });
        let inserts = Arc::new(RwLock::new(()));
        let buffer: Arc<dyn IngestBuffer> = Arc::new(Inserts {
            ch: ch.clone(),
            turn: Arc::clone(&inserts),
        });
        let metrics = Arc::new(RumMetrics::new(Arc::new(IngestRumMetricStore::new(
            Arc::clone(&buffer),
            Some(otlp),
        ))));
        let keys = InMemoryTelemetryKeyStore::new();
        let key_id = Uuid::new_v4().to_string();
        keys.upsert_key(TelemetryKeyPolicy::server(key_id, project.to_string(), KEY));
        let replay_valkey: Arc<dyn ReplayValkey> =
            Arc::new(ValkeyReplay::new(valkey.client().clone()));
        let state = SessionReplayState::new(
            Arc::new(keys),
            SessionReplayChunkStorage::new(
                BlobStore::from_config(&BlobBackendConfig::Memory)?,
                buffer,
                false,
            ),
            SessionReplayGate::new(
                Arc::new(PgSessionReplayPolicySource::new(pool.clone()).on_plans(plans)),
                Some(valkey.clone()),
                Arc::new(SystemClock),
            ),
            Arc::new(InMemoryApplicationLiveness::new()),
            Some(replay_valkey),
            RecorderArtifacts::new(wal.path()),
            settings,
        )
        .with_rum_metrics(Arc::clone(&metrics));
        Ok(Some(Self {
            pool,
            ch,
            valkey,
            metrics,
            inserts,
            app: session_replay::router(state),
            project,
            application,
            _wal: wal,
            _pg: pg,
            _ch_db: ch_db,
        }))
    }

    async fn post(
        &self,
        uri: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Result<(StatusCode, HeaderMap, Value), AnyError> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("x-oneuptime-token", KEY)
            .header("x-oneuptime-app-identifier", APP);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body))?)
            .await?;
        let (status, headers) = (response.status(), response.headers().clone());
        let body = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            headers,
            serde_json::from_slice(&body).unwrap_or_default(),
        ))
    }

    /// Sends a batch: its status, and the reason it was answered with.
    async fn send(
        &self,
        headers: &[(&str, &str)],
        batch: &Value,
    ) -> Result<(StatusCode, String), AnyError> {
        let body = batch.to_string().into_bytes();
        let (status, headers, body) = self.post(EVENTS, headers, body).await?;
        let reason = headers
            .get("x-oneuptime-replay-reason")
            .and_then(|reason| reason.to_str().ok())
            .or_else(|| body["reason"].as_str())
            .unwrap_or_default()
            .to_string();
        Ok((status, reason))
    }

    /// What is written under the application, the minutes in hand too, a series
    /// at a time: name, kind, attributes, value (what its minutes add up to; a
    /// number, as ClickHouse writes a whole one without its fraction) and the
    /// days it is kept.
    async fn points(&self) -> Result<Vec<Value>, AnyError> {
        self.metrics.write_all().await;
        let mut points = self
            .ch
            .query_json_rows::<Value>(&format!(
                "SELECT name, metricPointType AS kind, toString(attributes) AS attributes, sum(p.value) AS value, dateDiff('day', time, retentionDate) AS days FROM MetricItemV3 AS p WHERE projectId = '{}' AND primaryEntityId = '{}' AND primaryEntityType = 'RealUserMonitor' GROUP BY name, kind, attributes, days ORDER BY name, attributes",
                self.project, self.application
            ))
            .await?;
        for point in &mut points {
            point["value"] = json!(point["value"].as_f64());
        }
        Ok(points)
    }

    /// The key a batch of the project's is remembered by.
    fn claim_of(&self, batch_id: char) -> String {
        format!("product-analytics:batch:{}:{}", self.project, id(batch_id))
    }

    async fn forget(&self, keys: &[String]) -> TestResult {
        let _: i64 = self.valkey.client().del(keys.to_vec()).await?;
        Ok(())
    }

    /// The service that writes as the Dashboard and the API do.
    fn service(&self) -> Result<PgService, AnyError> {
        let deps = ModelHookDeps::default()
            .with_postgres(self.pool.clone())
            .with_cache(self.valkey.clone());
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &deps)?;
        Ok(PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ))
    }
}

fn id(digit: char) -> String {
    digit.to_string().repeat(32)
}

/// A batch with nothing in it.
fn batch(batch_id: char) -> Value {
    json!({
        "v": 1, "batchId": id(batch_id), "sessionId": id('b'), "visitorId": id('c'),
        "consentState": "NotRequired", "sentAt": Utc::now().timestamp_millis(),
        "context": { "deviceType": "mobile", "browserName": "Safari", "osName": "iOS", "appVersion": "1.2.3" },
        "events": [], "metrics": [],
    })
}

#[tokio::test]
async fn a_batch_is_filed_under_its_application_and_counted_a_minute_at_a_time() -> TestResult {
    let shop = ou_testkit::or_skip!(
        Shop::open(json!({
            "sessionReplayCaptureUserIdentity": true,
            "productAnalyticsUserPropertyKeys": ["plan"],
        }))
        .await?
    );
    // The phone's clock is an hour behind, and every event a minute old.
    let sent_at = Utc::now().timestamp_millis() - 3_600_000;
    let at = sent_at - 60_000;
    let mut sent = batch('a');
    sent["sentAt"] = json!(sent_at);
    sent["userRef"] = json!(" jane@example.com ");
    sent["userProperties"] = json!({ "plan": "pro", "email": "jane@example.com" });
    sent["events"] = json!([
        { "kind": "session", "name": "ignored", "at": at },
        { "kind": "page", "name": "https://shop.example.com/u/jane%40example.com/cart?token=1", "at": at },
        { "kind": "custom", "name": " checkout\n done ", "at": at, "page": "app/#/pay?card=1", "properties": {
            "total": 12.50, "vip": true, "next": "https://shop.example.com/pay/4242424242424242?cvc=1", "nested": {}
        } },
        { "kind": "custom", "name": "checkout done", "at": at },
        // Left out, each alone: no such kind, no name, and days too old.
        { "kind": "click", "name": "x", "at": at },
        { "kind": "custom", "name": " \n ", "at": at },
        { "kind": "custom", "name": "old", "at": at - 4 * 86_400_000 },
    ]);
    sent["metrics"] = json!([
        { "name": "cart.value", "value": 12.5, "at": at, "attributes": { "currency": "EUR" } },
        // OneUptime's own series is not a page's to write.
        { "name": "OneUptime.rum.product.events", "value": 1_000_000, "at": at },
    ]);
    assert_eq!(
        shop.send(&[], &sent).await?,
        (StatusCode::ACCEPTED, "accepted".to_string())
    );
    let claim = shop.claim_of('a');
    let remembered: i64 = shop.valkey.client().ttl(&claim).await?;
    assert!((1..=600).contains(&remembered), "{remembered}");
    // A recorder that lost the answer sends it again: filed once.
    assert_eq!(
        shop.send(&[], &sent).await?,
        (StatusCode::ACCEPTED, "duplicate".to_string())
    );

    let rows: Vec<Value> = shop
        .ch
        .query_json_rows(&format!(
            "SELECT kind, name, page, sessionId, visitorId, identifiedUserKey, deviceType, browserName, osName, appVersion, countryCode, toString(properties) AS properties, toString(userProperties) AS userProperties, abs(dateDiff('second', time, now() - 60)) < 30 AS isAMinuteAgo FROM RumProductAnalyticsEventV1 WHERE projectId = '{}' AND rumApplicationId = '{}' ORDER BY kind DESC, name, page",
            shop.project, shop.application
        ))
        .await?;
    let row = |kind: &str, name: &str, page: &str, properties: &str| {
        json!({
            "kind": kind, "name": name, "page": page, "properties": properties,
            "sessionId": id('b'), "visitorId": id('c'),
            "identifiedUserKey":
                derive_identified_user_key(SECRET, &shop.project.to_string(), "jane@example.com"),
            "deviceType": "mobile", "browserName": "Safari", "osName": "iOS", "appVersion": "1.2.3",
            "countryCode": "", "userProperties": "{'plan':'pro'}", "isAMinuteAgo": 1,
        })
    };
    assert_eq!(
        rows,
        [
            row("session", "", "", "{}"),
            row("page", "/u/[redacted]/cart", "/u/[redacted]/cart", "{}"),
            row("custom", "checkout done", "", "{}"),
            row(
                "custom",
                "checkout done",
                "/app/pay",
                "{'next':'https://shop.example.com/pay/[redacted]','total':'12.5','vip':'true'}",
            ),
        ]
    );

    let point = |name: &str, kind: &str, attributes: &str, value: f64| json!({ "name": name, "kind": kind, "attributes": attributes, "value": value, "days": 90 });
    assert_eq!(
        shop.points().await?,
        [
            point("cart.value", "Gauge", "{'currency':'EUR'}", 12.5),
            point(
                "oneuptime.rum.product.events",
                "Sum",
                "{'event.name':'checkout done'}",
                2.0
            ),
            point(
                "oneuptime.rum.product.page.views",
                "Sum",
                "{'device.type':'mobile'}",
                1.0
            ),
            point(
                "oneuptime.rum.product.sessions",
                "Sum",
                "{'device.type':'mobile'}",
                1.0
            ),
        ]
    );
    // In the catalog, so they can be picked for a chart or a monitor.
    let named: Vec<String> =
        sqlx::query_scalar(r#"SELECT name FROM "MetricType" WHERE "projectId" = $1 ORDER BY name"#)
            .bind(shop.project)
            .fetch_all(&shop.pool)
            .await?;
    assert_eq!(
        named,
        [
            "cart.value",
            "oneuptime.rum.product.events",
            "oneuptime.rum.product.page.views",
            "oneuptime.rum.product.sessions",
        ]
    );
    shop.forget(&[shop.claim_of('a')]).await
}

/// The minutes of every application are written at once: a number of days that no date reaches, saved
/// before such numbers were refused, takes none of them along.
#[tokio::test]
async fn an_application_kept_longer_than_any_date_reaches_has_its_minutes_written() -> TestResult {
    let shop = ou_testkit::or_skip!(
        Shop::open(json!({
            "telemetryRetentionConfig": { "metrics": { "default": 1_000_000_000 } },
        }))
        .await?
    );
    let at = Utc::now().timestamp_millis();
    let mut sent = batch('d');
    sent["events"] = json!([{ "kind": "page", "name": "https://shop.example.com/cart", "at": at }]);
    sent["metrics"] = json!([{ "name": "cart.value", "value": 12.5, "at": at }]);
    assert_eq!(
        shop.send(&[], &sent).await?,
        (StatusCode::ACCEPTED, "accepted".to_string())
    );
    let written: Vec<(Value, Value)> = shop
        .points()
        .await?
        .into_iter()
        .map(|point| (point["name"].clone(), point["days"].clone()))
        .collect();
    assert_eq!(
        written,
        [
            (json!("cart.value"), json!(3650)),
            (json!("oneuptime.rum.product.page.views"), json!(3650)),
        ]
    );
    shop.forget(&[shop.claim_of('d')]).await
}

#[tokio::test]
async fn a_batch_counts_as_taken_once_it_is_stored() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::open(json!({})).await?);
    let mut sent = batch('f');
    sent["events"] = json!([
        { "kind": "session", "name": "", "at": Utc::now().timestamp_millis() },
    ]);
    let stored = shop.claim_of('f');
    let being_stored = format!("{stored}:storing");
    let count = format!(
        "SELECT toUInt32(count()) AS count FROM RumProductAnalyticsEventV1 WHERE projectId = '{}'",
        shop.project
    );

    // The first request waits for its insert, and its server ends before that comes.
    let held = shop.inserts.write().await;
    let is_at_work = async {
        loop {
            if shop.valkey.client().exists(&being_stored).await? {
                return Ok::<(), AnyError>(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        answer = shop.send(&[], &sent) => {
            return Err(format!("answered before it was stored: {answer:?}").into());
        }
        is_at_work = is_at_work => is_at_work?,
    }
    drop(held);
    let is_noted: bool = shop.valkey.client().exists(&stored).await?;
    assert!(!is_noted);
    // Until its time is up it may still be at work, so the recorder is told to come again.
    let again = StatusCode::SERVICE_UNAVAILABLE;
    assert_eq!(
        shop.send(&[], &sent).await?,
        (again, "batch-being-stored".to_string())
    );
    let time_left: i64 = shop.valkey.client().ttl(&being_stored).await?;
    assert!((1..=120).contains(&time_left), "{time_left}");
    let rows: Vec<Value> = shop.ch.query_json_rows(&count).await?;
    assert_eq!(rows, [json!({ "count": 0 })]);

    // Then the batch is stored, once.
    shop.forget(std::slice::from_ref(&being_stored)).await?;
    for reason in ["accepted", "duplicate"] {
        assert_eq!(
            shop.send(&[], &sent).await?,
            (StatusCode::ACCEPTED, reason.to_string())
        );
        let is_held: bool = shop.valkey.client().exists(&being_stored).await?;
        assert!(!is_held);
    }
    let rows: Vec<Value> = shop.ch.query_json_rows(&count).await?;
    assert_eq!(rows, [json!({ "count": 1 })]);
    shop.forget(&[stored]).await
}

/// `PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS`, as Node read it
/// (`getProductAnalyticsBatchClaimTtlSeconds`): a whole number of seconds of 1
/// or more, else 10 minutes.
#[tokio::test]
async fn a_batch_is_remembered_as_long_as_the_instance_says() -> TestResult {
    let read = |value: &str| {
        let mut warnings = Vec::new();
        let env = EnvSource::from_pairs([("PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS", value)]);
        let settings = SessionReplaySettings::from_env(&env, SECRET, &mut warnings);
        let warned: Vec<String> = warnings.into_iter().map(|warning| warning.key).collect();
        (settings.product_analytics_batch_claim_ttl_seconds, warned)
    };
    let warned = vec!["PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS".to_string()];
    assert_eq!(read("30"), (30, vec![]));
    assert_eq!(read(""), (600, vec![]));
    assert_eq!(read("0"), (600, warned.clone()));
    assert_eq!(read("ten"), (600, warned));
    assert_eq!(
        SessionReplaySettings::default().product_analytics_batch_claim_ttl_seconds,
        600
    );

    let shop = ou_testkit::or_skip!(
        Shop::open_with(
            json!({}),
            SessionReplaySettings {
                product_analytics_batch_claim_ttl_seconds: 30,
                ..shop_settings()
            },
        )
        .await?
    );
    assert_eq!(
        shop.send(&[], &batch('d')).await?,
        (StatusCode::ACCEPTED, "accepted".to_string())
    );
    let remembered: i64 = shop.valkey.client().ttl(&shop.claim_of('d')).await?;
    assert!((1..=30).contains(&remembered), "{remembered}");
    // Sent again while it is remembered: filed once.
    assert_eq!(
        shop.send(&[], &batch('d')).await?,
        (StatusCode::ACCEPTED, "duplicate".to_string())
    );
    shop.forget(&[shop.claim_of('d')]).await
}

/// The country of a batch's events is the one the trusted proxy's header
/// (`SESSION_REPLAY_TRUSTED_GEO_HEADER`) says, for an application that
/// captures it, and never the one the page sends.
#[tokio::test]
async fn a_batch_s_country_is_the_trusted_proxy_s_where_its_application_captures_it() -> TestResult
{
    /// The countries the shop's application's events were stored with.
    async fn countries(shop: &Shop) -> Result<Vec<Value>, AnyError> {
        Ok(shop
            .ch
            .query_json_rows(&format!(
                "SELECT countryCode FROM RumProductAnalyticsEventV1 WHERE projectId = '{}' AND rumApplicationId = '{}'",
                shop.project, shop.application
            ))
            .await?)
    }
    let geo = SessionReplaySettings {
        trusted_geo_header: Some("cf-ipcountry".to_string()),
        ..shop_settings()
    };
    // The page claims France, the proxy says Germany.
    let mut forged = batch('e');
    forged["countryCode"] = json!("FR");
    forged["events"] = json!([{
        "kind": "custom", "name": "checkout", "at": Utc::now().timestamp_millis(),
        "countryCode": "FR",
    }]);
    let cases = [
        // Captured: the proxy's, whatever the page says.
        (
            json!({ "sessionReplayCaptureGeo": true }),
            geo.clone(),
            " de ",
            "DE",
        ),
        // Cloudflare's unknown is no country.
        (
            json!({ "sessionReplayCaptureGeo": true }),
            geo.clone(),
            "XX",
            "",
        ),
        // An application that does not capture it records none.
        (json!({ "sessionReplayCaptureGeo": false }), geo, "DE", ""),
        // Nor does an instance that trusts no header.
        (
            json!({ "sessionReplayCaptureGeo": true }),
            shop_settings(),
            "DE",
            "",
        ),
    ];
    for (columns, settings, header, stored) in cases {
        let shop = ou_testkit::or_skip!(Shop::open_with(columns.clone(), settings).await?);
        assert_eq!(
            shop.send(&[("cf-ipcountry", header)], &forged).await?,
            (StatusCode::ACCEPTED, "accepted".to_string())
        );
        assert_eq!(
            countries(&shop).await?,
            [json!({ "countryCode": stored })],
            "{columns} {header:?}"
        );
        shop.forget(&[shop.claim_of('e')]).await?;
    }
    Ok(())
}

#[tokio::test]
async fn who_the_user_is_is_kept_only_where_the_application_captures_it() -> TestResult {
    // An application captures who its users are unless it is told not to.
    let shop = ou_testkit::or_skip!(
        Shop::open(json!({
            "sessionReplayCaptureUserIdentity": false,
            "productAnalyticsUserPropertyKeys": ["plan"],
        }))
        .await?
    );
    let mut sent = batch('a');
    sent["userRef"] = json!("jane@example.com");
    sent["identifiedUserKey"] = json!("jane@example.com");
    sent["userProperties"] = json!({ "plan": "pro" });
    sent["events"] = json!([{ "kind": "session" }]);
    assert_eq!(shop.send(&[], &sent).await?.0, StatusCode::ACCEPTED);
    let kept: Vec<Value> = shop
        .ch
        .query_json_rows(&format!(
            "SELECT identifiedUserKey, toString(userProperties) AS userProperties FROM RumProductAnalyticsEventV1 WHERE projectId = '{}'",
            shop.project
        ))
        .await?;
    assert_eq!(
        kept,
        [json!({ "identifiedUserKey": "", "userProperties": "{}" })]
    );
    shop.forget(&[shop.claim_of('a')]).await
}

#[tokio::test]
async fn a_batch_not_taken_says_why_and_files_nothing() -> TestResult {
    let shop = ou_testkit::or_skip!(
        Shop::open(json!({
            "sessionReplayConsentMode": "RequireExplicit",
            "sessionReplayAllowedOrigins": ["https://shop.example.com"],
        }))
        .await?
    );
    let home = ("origin", "https://shop.example.com");
    let mut consented = batch('a');
    consented["consentState"] = json!("Granted");
    consented["events"] = json!([{ "kind": "session" }]);
    let with = |field: &str, value: Value| {
        let mut changed = consented.clone();
        changed[field] = value;
        changed
    };
    let many: Vec<Value> = vec![json!({ "kind": "session" }); 101];
    let refused = [
        (
            vec![("origin", "https://evil.example")],
            consented.clone(),
            403,
            "origin-not-allowed",
        ),
        (
            vec![home],
            with("consentState", json!("Unknown")),
            409,
            "consent-required",
        ),
        (vec![home], with("v", json!(2)), 400, "unsupported-version"),
        (
            vec![home],
            with("batchId", json!("a")),
            400,
            "invalid-batch-id",
        ),
        (
            vec![home],
            with("sessionId", json!("B".repeat(32))),
            400,
            "invalid-session-id",
        ),
        (
            vec![home],
            with("visitorId", json!(7)),
            400,
            "invalid-visitor-id",
        ),
        (
            vec![home],
            with("events", json!(many)),
            400,
            "too-many-events",
        ),
        (
            vec![home],
            with("metrics", json!(many)),
            400,
            "too-many-metrics",
        ),
        (
            vec![home],
            with("page", json!("x".repeat(64 * 1024))),
            413,
            "payload-too-large",
        ),
        (
            vec![home, ("x-oneuptime-replay-recorder-kind", "flash")],
            consented.clone(),
            400,
            "unsupported-recorder-kind",
        ),
    ];
    for (headers, sent, status, reason) in &refused {
        assert_eq!(
            shop.send(headers, sent).await?,
            (StatusCode::from_u16(*status)?, (*reason).to_string())
        );
    }
    // A body that is not an object is read as one with nothing in it: an
    // application that requires consent refuses it for that first, as Node's
    // gate did, and one that does not cannot read it.
    let anyone = ou_testkit::or_skip!(Shop::open(json!({})).await?);
    for body in ["{", "[]", "\u{1f}\u{8b}"] {
        let (status, _, said) = shop.post(EVENTS, &[home], body.into()).await?;
        assert_eq!(
            (status, &said["reason"]),
            (StatusCode::CONFLICT, &json!("consent-required"))
        );
        let (status, _, said) = anyone.post(EVENTS, &[], body.into()).await?;
        assert_eq!(
            (status, &said["reason"]),
            (StatusCode::BAD_REQUEST, &json!("not-an-object"))
        );
    }
    // Headers that do not say which application, or which mobile app.
    let native = ("x-oneuptime-replay-recorder-kind", "rn-view-tree");
    for (headers, reason) in [
        (vec![("x-oneuptime-token", KEY)], "missing-app-identifier"),
        (
            vec![
                ("x-oneuptime-token", KEY),
                ("x-oneuptime-app-identifier", APP),
                native,
                ("x-oneuptime-mobile-app-identifier", "nodot"),
            ],
            "invalid-mobile-app-identifier",
        ),
    ] {
        let mut request = Request::builder().method(Method::POST).uri(EVENTS);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let body = Body::from(consented.to_string());
        let response = shop.app.clone().oneshot(request.body(body)?).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let said = response.into_body().collect().await?.to_bytes();
        let said: Value = serde_json::from_slice(&said)?;
        assert_eq!(said["reason"], reason);
        assert!(said["message"].as_str().is_some_and(|m| !m.is_empty()));
    }

    // A project past its minute's allowance waits for the next.
    let minute = Utc::now().timestamp().div_euclid(60);
    let rates =
        [minute, minute + 1].map(|m| format!("product-analytics:rate:{}:{m}", shop.project));
    for rate in &rates {
        let _: () = shop
            .valkey
            .client()
            .set(rate, "60000", None, None, false)
            .await?;
    }
    let body = consented.to_string().into_bytes();
    let (status, headers, said) = shop.post(EVENTS, &[home], body).await?;
    assert_eq!(
        (status, said["reason"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("rate-limited"))
    );
    let wait = said["retryAfterSeconds"].as_u64().ok_or("it says when")?;
    assert!((1..=60).contains(&wait));
    assert_eq!(
        headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some(wait.to_string().as_str())
    );
    shop.forget(&rates).await?;

    let counted: Vec<Value> = shop
        .ch
        .query_json_rows(&format!(
            "SELECT count() AS rows FROM RumProductAnalyticsEventV1 WHERE projectId = '{}'",
            shop.project
        ))
        .await?;
    assert_eq!(counted[0]["rows"].to_string().trim_matches('"'), "0");
    assert!(shop.points().await?.is_empty());

    // The same batch, right: nothing above took its id.
    assert_eq!(
        shop.send(&[home], &consented).await?,
        (StatusCode::ACCEPTED, "accepted".to_string())
    );
    shop.forget(&[shop.claim_of('a')]).await
}

/// An open page's next batch hears of a switch as soon as somebody turned it, and which one it was.
/// The page of an application that was deleted does not bring it back.
#[tokio::test]
async fn an_application_that_is_off_tells_its_recorders_to_stop() -> TestResult {
    let shop =
        ou_testkit::or_skip!(Shop::open(json!({ "isProductAnalyticsEnabled": false })).await?);
    let send = |batch_id: char| {
        let mut sent = batch(batch_id);
        sent["events"] = json!([{ "kind": "session", "at": Utc::now().timestamp_millis() }]);
        let shop = &shop;
        async move { shop.send(&[], &sent).await }
    };
    let taken = (StatusCode::ACCEPTED, "accepted".to_string());
    let stopped = |reason: &str| (StatusCode::NO_CONTENT, reason.to_string());
    assert_eq!(send('0').await?, stopped("product-analytics-not-enabled"));

    let service = shop.service()?;
    let root = InteractionProps::root();
    let application = |switch: &str, is_on: bool| {
        let id = shop.application;
        ("RumApplication", id, json!({ switch: is_on }))
    };
    let project = |is_on: bool| {
        let id = shop.project;
        ("Project", id, json!({ "isSessionReplayAllowed": is_on }))
    };
    for (batch_id, (table, id, switched), answer) in [
        (
            '1',
            application("isProductAnalyticsEnabled", true),
            taken.clone(),
        ),
        (
            '2',
            application("isSessionReplayEnabled", false),
            stopped("application-not-enabled"),
        ),
        (
            '3',
            application("isSessionReplayEnabled", true),
            taken.clone(),
        ),
        ('4', project(false), stopped("project-not-allowed")),
        ('5', project(true), taken),
    ] {
        let table = find_table(table).ok_or("no such table")?;
        let data = switched.as_object().cloned().unwrap_or_default();
        let update = UpdateBy::by_id(id, data, root.clone());
        assert_eq!(service.update_by(table, update).await?, 1);
        assert_eq!(send(batch_id).await?, answer, "{switched}");
    }

    let table = find_table("RumApplication").ok_or("no such table")?;
    let delete = DeleteBy::by_id(shop.application, root);
    assert_eq!(service.delete_by(table, delete).await?, 1);
    assert_eq!(send('6').await?, stopped("application-unknown"));
    let applications: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "RumApplication" WHERE "projectId" = $1"#)
            .bind(shop.project)
            .fetch_one(&shop.pool)
            .await?;
    assert_eq!(applications, 0);

    let kept: Vec<Value> = shop
        .ch
        .query_json_rows(&format!(
            "SELECT kind FROM RumProductAnalyticsEventV1 WHERE projectId = '{}'",
            shop.project
        ))
        .await?;
    assert_eq!(kept, ["session"; 3].map(|kind| json!({ "kind": kind })));
    shop.forget(&['1', '3', '5'].map(|batch_id| shop.claim_of(batch_id)))
        .await
}

/// An application added under Real User Monitoring is recorded from its first visitor on: nobody
/// has to find the switch first.
#[tokio::test]
async fn an_application_added_on_the_page_has_its_first_events_stored() -> TestResult {
    let shop =
        ou_testkit::or_skip!(Shop::open(json!({ "isProductAnalyticsEnabled": false })).await?);
    sqlx::query(r#"DELETE FROM "RumApplication" WHERE _id = $1"#)
        .bind(shop.application)
        .execute(&shop.pool)
        .await?;
    let table = find_table("RumApplication").ok_or("no such table")?;
    let row = json!({ "projectId": shop.project, "name": APP, "appIdentifier": APP });
    let row = row.as_object().cloned().unwrap_or_default();
    let added = shop
        .service()?
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;

    let mut sent = batch('a');
    let at = Utc::now().timestamp_millis();
    sent["events"] = json!([
        { "kind": "session", "at": at },
        { "kind": "page", "name": "/cart", "at": at },
    ]);
    assert_eq!(
        shop.send(&[], &sent).await?,
        (StatusCode::ACCEPTED, "accepted".to_string())
    );
    let rows: Vec<Value> = shop
        .ch
        .query_json_rows(&format!(
            "SELECT kind, toString(rumApplicationId) AS application FROM RumProductAnalyticsEventV1 WHERE projectId = '{}' ORDER BY kind",
            shop.project
        ))
        .await?;
    assert_eq!(
        rows,
        ["page", "session"].map(|kind| json!({ "kind": kind, "application": added.record["_id"] }))
    );
    shop.forget(&[shop.claim_of('a')]).await
}

/// A replay chunk of `session`'s tab, that names the signals fired in it.
fn chunk(session: char, tab: &str, index: u32, signals: &[&str]) -> Vec<u8> {
    let signals: Vec<Value> = signals
        .iter()
        .map(|name| json!({ "name": name, "count": 2, "isFrustration": true }))
        .collect();
    let envelope = json!({
        "v": 1, "appIdentifier": APP, "sessionId": id(session), "tabId": tab, "chunkIndex": index,
        "payloadEncoding": "identity", "payloadBytes": 2, "consentState": "NotRequired",
        "signals": { "customSignals": signals },
    });
    format!("{envelope}\n[]").into_bytes()
}

/// What people do in an app is counted on every plan, also on one that opens no recording, where
/// their sessions are not recorded (#20436).
#[tokio::test]
async fn a_plan_that_opens_no_recording_keeps_its_events() -> TestResult {
    let on_no_plan = ReplayPlans::sold(SubscriptionPlans::default());
    let shop = ou_testkit::or_skip!(Shop::open_on(json!({}), shop_settings(), on_no_plan).await?);
    let mut sent = batch('a');
    sent["events"] = json!([{ "kind": "session", "at": Utc::now().timestamp_millis() }]);
    assert_eq!(
        shop.send(&[], &sent).await?,
        (StatusCode::ACCEPTED, "accepted".to_string())
    );
    let recording = chunk('b', "a", 0, &["Gave up"]);
    let (status, headers, _) = shop
        .post("/session-replay/v1/chunk", &[], recording)
        .await?;
    let reason = headers.get("x-oneuptime-replay-reason");
    assert_eq!(
        (status, reason.and_then(|reason| reason.to_str().ok())),
        (StatusCode::NO_CONTENT, Some("plan-not-included"))
    );
    for (table, rows) in [("RumProductAnalyticsEventV1", 1), ("RumSessionChunkV1", 0)] {
        let kept: Vec<Value> = shop
            .ch
            .query_json_rows(&format!(
                "SELECT projectId FROM {table} WHERE projectId = '{}'",
                shop.project
            ))
            .await?;
        assert_eq!(kept.len(), rows, "{table}");
    }
    shop.forget(&[shop.claim_of('a')]).await
}

#[tokio::test]
async fn a_session_counts_once_in_each_signal_it_hits() -> TestResult {
    let shop = ou_testkit::or_skip!(
        Shop::open(json!({
            "sessionReplayFrustrationSignals": { "customSignals": [
                { "id": "signal-1", "name": "Gave up", "trigger": "event", "match": "gave-up", "isEnabled": false },
            ] },
        }))
        .await?
    );
    for (session, tab, index, signals) in [
        ('1', "a", 0, &["Gave up", "Renamed since"][..]),
        // Again in its next chunk, in another case, and in a second tab.
        ('1', "a", 1, &["gave UP"][..]),
        ('1', "b", 0, &["Gave up"][..]),
        ('1', "b", 1, &[][..]),
        ('2', "a", 0, &["Gave up", "GAVE UP"][..]),
    ] {
        let body = chunk(session, tab, index, signals);
        let (status, _, said) = shop.post("/session-replay/v1/chunk", &[], body).await?;
        assert_eq!(status, StatusCode::ACCEPTED, "{said}");
    }
    let point = |attributes: &str, value: f64| {
        json!({
            "name": "oneuptime.rum.session.replay.signal.sessions", "kind": "Sum",
            "attributes": attributes, "value": value, "days": 90,
        })
    };
    assert_eq!(
        shop.points().await?,
        [
            // By its id too, which outlives a rename.
            point("{'signal.id':'signal-1','signal.name':'Gave up'}", 2.0),
            point("{'signal.name':'Renamed since'}", 1.0),
        ]
    );
    let sets = ['1', '2'].map(|s| format!("replay:signals:{}:{}", shop.project, id(s)));
    shop.forget(&sets).await
}
