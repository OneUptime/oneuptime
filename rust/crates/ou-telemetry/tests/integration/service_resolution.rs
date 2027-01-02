//! Which entity OTLP telemetry is filed under: the project's `Service` row,
//! found or created in a real OneUptime database as Node's ingest finds or
//! creates it (`OpenTelemetryIngestService.findOrCreateTelemetryService`),
//! and the project for a resource that names no service. The expected values
//! of the Node-only rules (the colours a service is given, the container
//! names, the RUM clients) were read off Node's own code.

use axum::body::Body;
use http::{HeaderValue, Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_db_ch::{IngestBuffer, WalConfig};
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter, KeyLookup,
    KeyLookupOutcome, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch, HEADER_ONEUPTIME_TOKEN, UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_telemetry::otlp_http::{
    build_otlp_http_router, InMemoryPipelineConfigProvider, OtlpIngestService,
    ProjectPipelineConfig,
};
use ou_telemetry::pipeline_config::PgPipelineConfigProvider;
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{
    extract_oneuptime_label_names, log_severity_retention_bucket, not_a_host_reason,
    resolve_telemetry_retention_days, rum_client_kind_of_resource, span_status_retention_bucket,
    PgTelemetryServiceStore, RequestFiling, RumClientKind, ServiceResolution,
    ServiceResolutionError, TelemetryPillar, TelemetryServiceResolver, TelemetryServiceStore,
    DOCKER_HOST_ENTITY_TYPE, HOST_ENTITY_TYPE, KUBERNETES_CLUSTER_ENTITY_TYPE,
    PODMAN_HOST_ENTITY_TYPE, RUM_APPLICATION_ENTITY_TYPE, SERVICE_COLORS, SERVICE_ENTITY_TYPE,
    SERVICE_NAME_HEADER, UNKNOWN_ENTITY_TYPE,
};
use ou_telemetry::telemetry_config::TelemetryConfigVersions;
use ou_telemetry::ttl_cache::SystemClock;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A request: the key it is made with, its headers and its one resource's attributes.
pub(super) type LogsRequest<'a> = (&'a str, &'a [(&'a str, HeaderValue)], Vec<Value>);

pub(super) const SERVER_TOKEN: &str = "server-token";
const PINNED_TOKEN: &str = "pinned-token";
pub(super) const BROWSER_TOKEN: &str = "browser-token";
const MOBILE_TOKEN: &str = "mobile-token";
pub(super) const PAGE_ORIGIN: &str = "https://app.example.com";

/// A database of the test's own holding OneUptime's schema, a project in it,
/// and an OTLP ingest over it.
pub(super) struct Harness {
    _dir: tempfile::TempDir,
    _db: TestPgDatabase,
    pub(super) pool: PgPool,
    pub(super) project_id: String,
    shared: Arc<LocalCacheBackend>,
    pub(super) wal: Arc<WalBatchWriter>,
    pub(super) service: Arc<OtlpIngestService>,
    pub(super) app: axum::Router,
}

pub(super) async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let (project_id,): (String,) = sqlx::query_as(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Telemetry', 'telemetry-1') RETURNING _id::text"#,
    )
    .fetch_one(&pool)
    .await?;
    let shared = Arc::new(LocalCacheBackend::new(1_000));
    let resolver = Arc::new(TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(pool.clone())),
        shared.clone(),
    ));
    let dir = tempfile::tempdir()?;
    let (wal, service) = ingest(&dir, &project_id, resolver)?;
    Ok(Some(Harness {
        _dir: dir,
        _db: db,
        pool,
        project_id,
        shared,
        wal,
        app: build_otlp_http_router(Arc::clone(&service)),
        service,
    }))
}

fn key(project_id: &str, key_type: TelemetryIngestionKeyType) -> TelemetryIngestionKeyPolicy {
    TelemetryIngestionKeyPolicy {
        project_id: project_id.to_string(),
        ingestion_key_id: "key".into(),
        key_type,
        is_enabled: true,
        expires_at: None,
        allowed_origins: vec![PAGE_ORIGIN.into()],
        pinned_service_name: None,
        requests_per_minute_limit: None,
    }
}

type Ingest = (Arc<WalBatchWriter>, Arc<OtlpIngestService>);

fn ingest(
    dir: &tempfile::TempDir,
    project_id: &str,
    resolver: Arc<TelemetryServiceResolver>,
) -> Result<Ingest, Box<dyn std::error::Error>> {
    let keys = Arc::new(InMemoryKeyStore::new());
    keys.insert_policy(
        SERVER_TOKEN,
        key(project_id, TelemetryIngestionKeyType::Server),
    );
    keys.insert_policy(
        PINNED_TOKEN,
        TelemetryIngestionKeyPolicy {
            pinned_service_name: Some(" payments ".into()),
            ..key(project_id, TelemetryIngestionKeyType::Server)
        },
    );
    keys.insert_policy(
        BROWSER_TOKEN,
        key(project_id, TelemetryIngestionKeyType::Browser),
    );
    keys.insert_policy(
        MOBILE_TOKEN,
        key(project_id, TelemetryIngestionKeyType::Mobile),
    );
    let wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(dir.path().join("wal")),
    ))?);
    let service = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: keys,
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
        wal_writer: wal.clone(),
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: resolver,
    });
    Ok((wal, service))
}

fn text(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

/// One log line from each resource with `attributes`.
pub(super) fn logs(resources: &[Vec<Value>]) -> Vec<u8> {
    let resource_logs: Vec<Value> = resources
        .iter()
        .map(|attributes| {
            json!({
                "resource": { "attributes": attributes },
                "scopeLogs": [{ "logRecords": [{ "body": { "stringValue": "hi" } }] }]
            })
        })
        .collect();
    json!({ "resourceLogs": resource_logs })
        .to_string()
        .into_bytes()
}

pub(super) async fn post_logs(
    app: &axum::Router,
    token: &str,
    headers: &[(&str, HeaderValue)],
    body: Vec<u8>,
) -> Result<(StatusCode, Option<String>, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/otlp/v1/logs")
        .header(HEADER_ONEUPTIME_TOKEN, token)
        .header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, value.clone());
    }
    let response = app.clone().oneshot(request.body(Body::from(body))?).await?;
    let status = response.status();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((status, retry_after, serde_json::from_slice(&bytes)?))
}

/// The `(primaryEntityId, primaryEntityType)` of each log row written so far, in order.
pub(super) async fn filed(
    wal: &WalBatchWriter,
) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
    wal.flush_all_to_wal().await?;
    let mut rows = Vec::new();
    for record in wal.wal().read_pending().await? {
        if record.table != "LogItemV3" {
            continue;
        }
        for line in record
            .payload
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
        {
            let row: Value = serde_json::from_slice(line)?;
            rows.push((
                row["primaryEntityId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                row["primaryEntityType"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            ));
        }
    }
    Ok(rows)
}

pub(super) type ServiceRowOf = (
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    i32,
    Option<String>,
);

/// Each of the project's services: id, name, telemetry name, description, slug, colour,
/// version and the kind of actor that created it, oldest first.
pub(super) async fn services(
    pool: &PgPool,
    project_id: &str,
) -> Result<Vec<ServiceRowOf>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT _id::text, name, "telemetryServiceName", description, slug, "serviceColor", version, "createdByActorType" FROM "Service" WHERE "projectId" = $1::uuid ORDER BY "createdAt", name"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
}

pub(super) async fn add_service(
    pool: &PgPool,
    project_id: &str,
    name: &str,
    telemetry_name: Option<&str>,
    created_minutes_ago: i32,
) -> Result<String, sqlx::Error> {
    let (id,): (String,) = sqlx::query_as(
        r#"INSERT INTO "Service" ("projectId", name, slug, "telemetryServiceName", version, "createdAt") VALUES ($1::uuid, $2, $2 || '-slug', $3, 1, now() - make_interval(mins => $4)) RETURNING _id::text"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(telemetry_name)
    .bind(created_minutes_ago)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_resource_is_filed_under_its_services_postgres_row() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);

    let (status, _, _) = post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[vec![text("service.name", "checkout")]]),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    // Created as Node's ingest creates it: named, described and known to telemetry by the
    // name, slugged from it, in one of OneUptime's colours, by OneUptime itself.
    let rows = services(&h.pool, &h.project_id).await?;
    assert_eq!(rows.len(), 1);
    let (id, name, telemetry_name, description, slug, color, version, actor) = &rows[0];
    assert_eq!(name, "checkout");
    assert_eq!(telemetry_name.as_deref(), Some("checkout"));
    assert_eq!(description.as_deref(), Some("checkout"));
    let digits = slug.strip_prefix("checkout-").ok_or("a slug of the name")?;
    assert_eq!(digits.len(), 10);
    assert!(digits.chars().all(|c| ('1'..='9').contains(&c)), "{slug}");
    assert!(SERVICE_COLORS.contains(&color.as_deref().unwrap_or_default()));
    assert_eq!(*version, 1);
    assert_eq!(actor.as_deref(), Some("System"));
    assert_eq!(
        filed(&h.wal).await?,
        vec![(id.clone(), SERVICE_ENTITY_TYPE.to_string())]
    );

    // The same service, named in other case and with white space round it, is the same row.
    let (status, _, _) = post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[vec![text("service.name", " CheckOut ")]]),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(services(&h.pool, &h.project_id).await?.len(), 1);
    assert_eq!(filed(&h.wal).await?.len(), 2);
    assert!(filed(&h.wal).await?.iter().all(|(row_id, _)| row_id == id));

    // Node's colours, as it stores them.
    assert_eq!(
        SERVICE_COLORS,
        [
            "#6366f1", "#d97706", "#0d9488", "#ec4899", "#65a30d", "#0284c7", "#ef4444", "#a855f7",
            "#16a34a", "#d946ef"
        ]
    );
    assert_eq!(
        (SERVICE_ENTITY_TYPE, UNKNOWN_ENTITY_TYPE),
        ("OpenTelemetry", "Unknown")
    );
    Ok(())
}

#[tokio::test]
async fn a_service_is_found_by_its_telemetry_name_else_by_its_name_oldest_first() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let payments = add_service(&h.pool, &h.project_id, "Payments API", Some("payments"), 5).await?;
    let older_billing = add_service(&h.pool, &h.project_id, "billing", None, 10).await?;
    add_service(&h.pool, &h.project_id, "Billing", None, 1).await?;
    // Known to telemetry by another name: not this one's.
    add_service(&h.pool, &h.project_id, "search", Some("search-v2"), 20).await?;
    // Deleted: never found.
    let deleted = add_service(&h.pool, &h.project_id, "orders-old", Some("orders"), 30).await?;
    sqlx::query(r#"UPDATE "Service" SET "deletedAt" = now() WHERE _id = $1::uuid"#)
        .bind(&deleted)
        .execute(&h.pool)
        .await?;

    let (status, _, _) = post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[
            vec![text("service.name", "PAYMENTS")],
            vec![text("service.name", "BILLING")],
            vec![text("service.name", "orders")],
        ]),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let rows = filed(&h.wal).await?;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].0, payments);
    assert_eq!(rows[1].0, older_billing);
    // The deleted service is not found: one is created in its place.
    let created: Vec<(String, String)> = services(&h.pool, &h.project_id)
        .await?
        .into_iter()
        .filter(|row| row.7.as_deref() == Some("System"))
        .map(|row| (row.0, row.1))
        .collect();
    assert_eq!(created, vec![(rows[2].0.clone(), "orders".to_string())]);
    assert_ne!(rows[2].0, deleted);

    // "search" is not the telemetry name of the service named so: it is a service of its own.
    let (status, _, _) = post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[vec![text("service.name", "search")]]),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let search = services(&h.pool, &h.project_id).await?.pop();
    let search = search.ok_or("the new service")?;
    assert_eq!(search.0, filed(&h.wal).await?[3].0);
    assert_eq!(
        (search.1.as_str(), search.2.as_deref()),
        ("search (2)", Some("search"))
    );
    Ok(())
}

#[tokio::test]
async fn a_resource_that_names_no_service_is_filed_under_its_project() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let origin = [("origin", HeaderValue::from_static(PAGE_ORIGIN))];
    let cases: [LogsRequest<'_>; 6] = [
        // A host's own telemetry, with no service named.
        (
            SERVER_TOKEN,
            &[],
            vec![text("host.name", "vm-01"), text("os.type", "linux")],
        ),
        // A name that is not text, or is empty, names none.
        (
            SERVER_TOKEN,
            &[],
            vec![json!({ "key": "service.name", "value": { "intValue": "7" } })],
        ),
        (SERVER_TOKEN, &[], vec![text("service.name", "")]),
        // A page's or an app's telemetry is its RUM application's, never a backend service's.
        (
            BROWSER_TOKEN,
            &origin,
            vec![text("service.name", "checkout")],
        ),
        (MOBILE_TOKEN, &[], vec![text("service.name", "checkout")]),
        (
            SERVER_TOKEN,
            &[],
            vec![
                text("service.name", "checkout"),
                text("browser.platform", "MacIntel"),
            ],
        ),
    ];
    for (token, headers, attributes) in cases {
        let (status, _, _) = post_logs(&h.app, token, headers, logs(&[attributes])).await?;
        assert_eq!(status, StatusCode::OK);
    }
    let rows = filed(&h.wal).await?;
    assert_eq!(rows.len(), 6);
    // Case 0: Host resource (`host.name` + `os.type`) resolves to `Host` (never a backend Service).
    assert_eq!(rows[0].1, HOST_ENTITY_TYPE);
    assert_ne!(rows[0].0, h.project_id);
    // Cases 1 & 2: Invalid / empty `service.name` with no infrastructure resource falls back to `Unknown`.
    assert_eq!(
        rows[1],
        (h.project_id.clone(), UNKNOWN_ENTITY_TYPE.to_string())
    );
    assert_eq!(
        rows[2],
        (h.project_id.clone(), UNKNOWN_ENTITY_TYPE.to_string())
    );
    // Cases 3, 4, 5: Browser / Mobile / RUM telemetry resolves to `RealUserMonitor` (`RumApplication`),
    // never a backend `Service`.
    for row in &rows[3..] {
        assert_eq!(row.1, RUM_APPLICATION_ENTITY_TYPE);
        assert_ne!(row.0, h.project_id);
    }
    assert!(services(&h.pool, &h.project_id).await?.is_empty());
    Ok(())
}

/// What people do in an app is kept from its first log on. One that has it switched off stays off.
#[tokio::test]
async fn an_app_found_in_its_telemetry_sends_product_analytics_events() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("projectId", name, slug, "appIdentifier", version)
           VALUES ($1::uuid, 'older-ios', 'older-ios', 'older-ios', 1)"#,
    )
    .bind(&h.project_id)
    .execute(&h.pool)
    .await?;
    for name in ["shop-ios", "older-ios"] {
        let app = vec![
            text("service.name", name),
            text("os.name", "iOS"),
            text("telemetry.sdk.language", "swift"),
        ];
        let (status, _, _) = post_logs(&h.app, MOBILE_TOKEN, &[], logs(&[app])).await?;
        assert_eq!(status, StatusCode::OK);
    }
    let switches: Vec<(String, bool)> = sqlx::query_as(
        r#"SELECT "appIdentifier", "isProductAnalyticsEnabled" FROM "RumApplication"
           WHERE "projectId" = $1::uuid ORDER BY "appIdentifier""#,
    )
    .bind(&h.project_id)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(
        switches,
        [
            ("older-ios".to_string(), false),
            ("shop-ios".to_string(), true)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_keys_pin_and_the_service_name_header_name_the_service() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let header = [(SERVICE_NAME_HEADER, HeaderValue::from_static("from-header"))];
    // A repeated header is read as Node reads it: its values joined, each byte a character.
    let repeated = [
        (SERVICE_NAME_HEADER, HeaderValue::from_static("a")),
        (SERVICE_NAME_HEADER, HeaderValue::from_bytes(b"caf\xe9")?),
    ];
    let empty = [(SERVICE_NAME_HEADER, HeaderValue::from_static(""))];
    let requests: [LogsRequest<'_>; 5] = [
        // The pin wins over what the resource says, trimmed.
        (PINNED_TOKEN, &[], vec![text("service.name", "evil")]),
        // The header names the service of a resource that names none...
        (SERVER_TOKEN, &header, vec![]),
        // ...and not of one that does.
        (SERVER_TOKEN, &header, vec![text("service.name", "own")]),
        (SERVER_TOKEN, &repeated, vec![]),
        // An empty header names nothing.
        (SERVER_TOKEN, &empty, vec![]),
    ];
    for (token, headers, attributes) in requests {
        let (status, _, _) = post_logs(&h.app, token, headers, logs(&[attributes])).await?;
        assert_eq!(status, StatusCode::OK);
    }

    let names: Vec<String> = services(&h.pool, &h.project_id)
        .await?
        .into_iter()
        .map(|row| row.1)
        .collect();
    assert_eq!(names, vec!["payments", "from-header", "own", "a, café"]);
    let rows = filed(&h.wal).await?;
    assert_eq!(rows.len(), 5);
    assert_eq!(
        rows[4],
        (h.project_id.clone(), UNKNOWN_ENTITY_TYPE.to_string())
    );
    Ok(())
}

/// Such a name was a service's until it was looked up again, without its white space.
#[tokio::test]
async fn a_name_of_white_space_alone_names_no_service() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let blank = [(SERVICE_NAME_HEADER, HeaderValue::from_static(" "))];
    let body = logs(&[vec![text("service.name", "   ")]]);
    let (status, _, _) = post_logs(&h.app, SERVER_TOKEN, &blank, body).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(services(&h.pool, &h.project_id).await?.is_empty());
    let project = (h.project_id.clone(), UNKNOWN_ENTITY_TYPE.to_string());
    assert_eq!(filed(&h.wal).await?, [project]);
    Ok(())
}

#[tokio::test]
async fn a_long_name_is_cut_and_a_refusal_is_told_from_a_store_that_does_not_answer() -> TestResult
{
    let h = ou_testkit::or_skip!(harness().await?);
    // Longer than 100 chars: cleanly truncated to 100 chars so one exporter with a long
    // service name does not loop forever on 503 (#14439 Finding 6).
    let too_long = "s".repeat(101);
    let (status, _, _) = post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[vec![text("service.name", &too_long)]]),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let created_services = services(&h.pool, &h.project_id).await?;
    assert_eq!(created_services.len(), 1);
    assert_eq!(created_services[0].1.len(), 100);

    // At the 100-char limit, it resolves to the same truncated service.
    let at_limit = "s".repeat(100);
    let (status, _, _) = post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[vec![text("service.name", &at_limit)]]),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(services(&h.pool, &h.project_id).await?.len(), 1);

    // What PostgreSQL refuses now it refuses the next time too.
    let project = "not-a-project-id";
    let store = PgTelemetryServiceStore::new(h.pool.clone());
    let found = store.find_service(project, "checkout").await.err();
    let created = store.create_service(project, "checkout").await.err();
    let resolver = TelemetryServiceResolver::new(Arc::new(store), h.shared.clone());
    let resolved = resolver.resolve_service(project, "checkout").await.err();
    for refused in [found, created, resolved] {
        let refused = refused.ok_or("no service of a project that is none")?;
        assert!(
            matches!(refused, ServiceResolutionError::NotFound(_)),
            "{refused:?}"
        );
    }
    // A store that does not answer may the next time.
    h.pool.close().await;
    let away = resolver.resolve_service(&h.project_id, "checkout").await;
    assert!(
        matches!(away, Err(ServiceResolutionError::Store(_))),
        "{away:?}"
    );
    Ok(())
}

/// The store underneath, but its first find finds nothing: as when another process
/// creates the service between this one's find and its create.
struct RacedStore {
    inner: PgTelemetryServiceStore,
    finds: AtomicUsize,
    creates: AtomicUsize,
}

#[async_trait::async_trait]
impl TelemetryServiceStore for RacedStore {
    async fn find_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        if self.finds.fetch_add(1, Ordering::SeqCst) == 0 {
            return Ok(None);
        }
        self.inner.find_service(project_id, service_name).await
    }

    async fn create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        self.creates.fetch_add(1, Ordering::SeqCst);
        self.inner.create_service(project_id, service_name).await
    }
}

#[tokio::test]
async fn a_create_that_loses_a_race_finds_the_service_the_winner_created() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let winner = add_service(&h.pool, &h.project_id, "checkout", Some("checkout"), 1).await?;
    let store = Arc::new(RacedStore {
        inner: PgTelemetryServiceStore::new(h.pool.clone()),
        finds: AtomicUsize::new(0),
        creates: AtomicUsize::new(0),
    });
    let resolver = TelemetryServiceResolver::new(store.clone(), h.shared.clone());
    let resolved = resolver.resolve_service(&h.project_id, "checkout").await?;
    assert_eq!(resolved.service_id, winner);
    // The create finds it: nobody else asks again.
    assert_eq!(store.creates.load(Ordering::SeqCst), 1);
    assert_eq!(store.finds.load(Ordering::SeqCst), 1);
    assert_eq!(services(&h.pool, &h.project_id).await?.len(), 1);
    Ok(())
}

/// A store that counts its reads and finds every service under `service-<name>`.
#[derive(Default)]
struct CountingStore {
    finds: AtomicUsize,
}

#[async_trait::async_trait]
impl TelemetryServiceStore for CountingStore {
    async fn find_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        self.finds.fetch_add(1, Ordering::SeqCst);
        Ok(Some(ServiceResolution {
            service_id: format!("service-{service_name}"),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        }))
    }

    async fn create_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Err(ServiceResolutionError::NotFound(service_name.to_string()))
    }
}

/// A shared cache that is down.
struct DownCache;

#[async_trait::async_trait]
impl CacheBackend for DownCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("down".into()))
    }

    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("down".into()))
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("down".into()))
    }
}

#[tokio::test]
async fn a_resolution_is_kept_and_shared_in_nodes_shape() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let project = h.project_id.as_str();
    let (status, _, _) = post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[vec![text("service.name", "Checkout")]]),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let id = services(&h.pool, project).await?[0].0.clone();

    // Shared under the name as it was sent, in Node's shape.
    let shared = h
        .shared
        .get(&format!("service-resolution-{project}:Checkout"))
        .await?
        .ok_or("a shared resolution")?;
    assert_eq!(
        shared,
        format!(
            r#"{{"serviceId":"{id}","retainTelemetryDataForDays":null,"telemetryRetentionConfig":null}}"#
        )
    );

    // Kept in this process: a service deleted since is still filed under for a while, as
    // in Node.
    sqlx::query(r#"DELETE FROM "Service" WHERE "projectId" = $1::uuid"#)
        .bind(project)
        .execute(&h.pool)
        .await?;
    post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[vec![text("service.name", "Checkout")]]),
    )
    .await?;
    assert_eq!(filed(&h.wal).await?[1].0, id);
    assert!(services(&h.pool, project).await?.is_empty());

    // Another process reads what this one shared, and what Node shared, without Postgres.
    let store = Arc::new(CountingStore::default());
    let other = TelemetryServiceResolver::new(store.clone(), h.shared.clone());
    assert!(format!("{other:?}").contains("TelemetryServiceResolver"));
    assert_eq!(
        other.resolve_service(project, "Checkout").await?.service_id,
        id
    );
    h.shared
        .set(
            &format!("service-resolution-{project}:billing"),
            r#"{"serviceId":"from-node","retainTelemetryDataForDays":30,"telemetryRetentionConfig":{"logs":7}}"#.into(),
            Duration::from_secs(60),
        )
        .await?;
    let from_node = other.resolve_service(project, "billing").await?;
    assert_eq!(
        from_node,
        ServiceResolution {
            service_id: "from-node".into(),
            retain_telemetry_data_for_days: Some(30),
            telemetry_retention_config: Some(json!({ "logs": 7 })),
        }
    );
    // Read once, then kept in that process too.
    assert_eq!(other.resolve_service(project, "billing").await?, from_node);
    assert_eq!(store.finds.load(Ordering::SeqCst), 0);

    // An entry that names no service, or is not one, is passed over.
    for unreadable in [r#"{"serviceId":""}"#, "not json"] {
        h.shared
            .set(
                &format!("service-resolution-{project}:search"),
                unreadable.into(),
                Duration::from_secs(60),
            )
            .await?;
        let fresh = TelemetryServiceResolver::new(store.clone(), h.shared.clone());
        assert_eq!(
            fresh.resolve_service(project, "search").await?.service_id,
            "service-search"
        );
    }
    assert_eq!(store.finds.load(Ordering::SeqCst), 2);

    // A shared cache that is down never fails ingest.
    let alone = TelemetryServiceResolver::new(store.clone(), Arc::new(DownCache));
    assert_eq!(
        alone.resolve_service(project, "orders").await?.service_id,
        "service-orders"
    );
    Ok(())
}

/// A resolver over a store that finds every service under `service-<name>`.
fn named_resolver(shared: Arc<dyn CacheBackend>) -> TelemetryServiceResolver {
    TelemetryServiceResolver::new(Arc::new(CountingStore::default()), shared)
}

fn kv(key: &str, value: &str) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: AnyValue::String(value.into()),
    }
}

async fn entity_of(
    resolver: &TelemetryServiceResolver,
    attributes: &[KeyValue],
) -> Result<(String, &'static str), ServiceResolutionError> {
    let entity = resolver
        .primary_entity("project-1", attributes, &RequestFiling::default())
        .await?;
    Ok((entity.id, entity.entity_type))
}

#[tokio::test]
async fn docker_and_podman_containers_are_services_of_their_own() -> TestResult {
    let shared: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1_000));
    let resolver = named_resolver(shared.clone());

    // Each container name as Node names its service (read off Node's
    // normalizeDockerContainerName).
    let names = [
        ("/web-1", "web"),
        ("web_12", "web"),
        ("a-1-23", "a-1"),
        ("-5", "-5"),
        ("/api", "api"),
        (" db-1 ", "db"),
        ("x\n-1", "x\n-1"),
        ("x-1\n", "x"),
        ("x-\u{661}", "x-\u{661}"),
        ("//w-2", "/w"),
        ("w-", "w-"),
        ("w_x-3", "w_x"),
    ];
    for (container, service) in names {
        for runtime in ["docker", "podman"] {
            let attributes = [
                kv("container.runtime", runtime),
                kv("container.name", container),
            ];
            assert_eq!(
                entity_of(&resolver, &attributes).await?,
                (format!("service-{service}"), SERVICE_ENTITY_TYPE),
                "{runtime} {container:?}"
            );
        }
    }

    // A container's metrics name it and its id; its logs, only the id.
    let metrics = [
        kv("container.runtime", "docker"),
        kv("container.id", "abc"),
        kv("container.name", "/shop-1"),
    ];
    assert_eq!(entity_of(&resolver, &metrics).await?.0, "service-shop");
    let log_lines = [kv("container.runtime", "docker"), kv("container.id", "abc")];
    assert_eq!(entity_of(&resolver, &log_lines).await?.0, "service-shop");
    // Kept for a day, for every process.
    assert_eq!(
        shared
            .get("docker-container-name-project-1:abc")
            .await?
            .as_deref(),
        Some("/shop-1")
    );
    let other = named_resolver(shared.clone());
    assert_eq!(entity_of(&other, &log_lines).await?.0, "service-shop");
    assert_eq!(entity_of(&other, &log_lines).await?.0, "service-shop");
    // Written again only when the name changes.
    assert_eq!(entity_of(&resolver, &metrics).await?.0, "service-shop");
    let renamed = [
        kv("container.runtime", "docker"),
        kv("container.id", "abc"),
        kv("container.name", "/cart-1"),
    ];
    assert_eq!(entity_of(&resolver, &renamed).await?.0, "service-cart");
    assert_eq!(
        shared
            .get("docker-container-name-project-1:abc")
            .await?
            .as_deref(),
        Some("/cart-1")
    );
    // Podman's are kept apart from Docker's.
    let podman_logs = [kv("container.runtime", "podman"), kv("container.id", "abc")];
    assert_eq!(
        entity_of(&other, &podman_logs).await?.1,
        UNKNOWN_ENTITY_TYPE
    );

    // Nothing to name it by, or a name that is nothing once cut: the project's.
    let unnamed = [
        vec![kv("container.runtime", "docker"), kv("container.id", "zzz")],
        vec![kv("container.runtime", "docker"), kv("container.name", "/")],
        vec![
            kv("container.runtime", "containerd"),
            kv("container.name", "web-1"),
        ],
        vec![
            kv("container.runtime", "Docker"),
            kv("container.name", "web-1"),
        ],
    ];
    for attributes in unnamed {
        assert_eq!(
            entity_of(&resolver, &attributes).await?,
            ("project-1".to_string(), UNKNOWN_ENTITY_TYPE),
            "{attributes:?}"
        );
    }
    // A cached name that is empty names nothing.
    shared
        .set(
            "docker-container-name-project-1:empty",
            String::new(),
            Duration::from_secs(60),
        )
        .await?;
    let empty = [
        kv("container.runtime", "docker"),
        kv("container.id", "empty"),
    ];
    assert_eq!(entity_of(&other, &empty).await?.1, UNKNOWN_ENTITY_TYPE);

    // A shared cache that is down: the name is not kept, and nothing fails.
    let alone = named_resolver(Arc::new(DownCache));
    assert_eq!(entity_of(&alone, &metrics).await?.0, "service-shop");
    assert_eq!(entity_of(&alone, &log_lines).await?.1, UNKNOWN_ENTITY_TYPE);
    Ok(())
}

#[test]
fn rum_clients_are_told_apart_as_node_tells_them() {
    let brands = |values: Vec<AnyValue>| KeyValue {
        key: "browser.brands".into(),
        value: AnyValue::Array(values),
    };
    let text_value = |s: &str| AnyValue::String(s.into());
    // Read off Node's getRumClientKindOfResource.
    let cases: Vec<(&str, Vec<KeyValue>, Option<RumClientKind>)> = vec![
        (
            "stamped mobile",
            vec![
                kv("oneuptime.rum.client.kind", "mobile"),
                kv("browser.platform", "x"),
            ],
            Some(RumClientKind::Mobile),
        ),
        (
            "stamped browser",
            vec![kv("oneuptime.rum.client.kind", " browser ")],
            Some(RumClientKind::Browser),
        ),
        (
            "stamped other",
            vec![kv("oneuptime.rum.client.kind", "Mobile")],
            None,
        ),
        (
            "browser.platform",
            vec![kv("browser.platform", "MacIntel")],
            Some(RumClientKind::Browser),
        ),
        (
            "browser.language",
            vec![kv("browser.language", "en")],
            Some(RumClientKind::Browser),
        ),
        (
            "browser.brands array",
            vec![brands(vec![text_value(" "), text_value("Chromium")])],
            Some(RumClientKind::Browser),
        ),
        (
            "browser.brands blank",
            vec![brands(vec![text_value(" ")])],
            None,
        ),
        (
            "browser.brands text",
            vec![kv("browser.brands", "Chromium")],
            Some(RumClientKind::Browser),
        ),
        (
            "browser.brands not text",
            vec![KeyValue {
                key: "browser.brands".into(),
                value: AnyValue::Int(1),
            }],
            None,
        ),
        (
            "device.id",
            vec![kv("device.id", "d1")],
            Some(RumClientKind::Mobile),
        ),
        (
            "device.model.identifier",
            vec![kv("device.model.identifier", "iPhone15,2")],
            Some(RumClientKind::Mobile),
        ),
        (
            "a device of an IoT fleet",
            vec![kv("device.id", "sensor-001"), kv("iot.fleet.name", "yard")],
            None,
        ),
        (
            "its make",
            vec![
                kv("device.manufacturer", "Acme"),
                kv("iot.fleet.name", "yard"),
            ],
            None,
        ),
        (
            "a mobile key's batch that names a fleet",
            vec![
                kv("oneuptime.rum.client.kind", "mobile"),
                kv("iot.fleet.name", "yard"),
            ],
            Some(RumClientKind::Mobile),
        ),
        (
            "manufacturer alone",
            vec![kv("device.manufacturer", "Apple")],
            Some(RumClientKind::Mobile),
        ),
        (
            "manufacturer + host.name",
            vec![kv("device.manufacturer", "Dell"), kv("host.name", "box")],
            None,
        ),
        (
            "manufacturer + k8s.node.name",
            vec![kv("device.manufacturer", "Dell"), kv("k8s.node.name", "n1")],
            None,
        ),
        (
            "manufacturer + host.id",
            vec![kv("device.manufacturer", "Dell"), kv("host.id", "h1")],
            None,
        ),
        ("blank platform", vec![kv("browser.platform", "  ")], None),
        ("none", vec![kv("service.name", "api")], None),
    ];
    for (name, attributes, kind) in cases {
        assert_eq!(rum_client_kind_of_resource(&attributes), kind, "{name}");
    }
    assert_eq!(
        RumClientKind::of_key(TelemetryIngestionKeyType::Server),
        None
    );
    assert_eq!(
        RumClientKind::of_key(TelemetryIngestionKeyType::Browser),
        Some(RumClientKind::Browser)
    );
    assert_eq!(
        RumClientKind::of_key(TelemetryIngestionKeyType::Mobile),
        Some(RumClientKind::Mobile)
    );
}

#[tokio::test]
async fn only_a_resolution_that_failed_for_good_is_kept() -> TestResult {
    // A store that finds no service and creates none, for good or not.
    struct Empty {
        finds: AtomicUsize,
        for_good: bool,
    }

    #[async_trait::async_trait]
    impl TelemetryServiceStore for Empty {
        async fn find_service(
            &self,
            _project_id: &str,
            _service_name: &str,
        ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
            self.finds.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }

        async fn create_service(
            &self,
            _project_id: &str,
            service_name: &str,
        ) -> Result<ServiceResolution, ServiceResolutionError> {
            let reason = service_name.to_string();
            Err(if self.for_good {
                ServiceResolutionError::NotFound(reason)
            } else {
                ServiceResolutionError::Store(reason)
            })
        }
    }

    for (for_good, asked, said) in [
        (true, 1, "Failed to create or find service: checkout"),
        (false, 2, "the service store failed: checkout"),
    ] {
        let finds = AtomicUsize::new(0);
        let store = Arc::new(Empty { finds, for_good });
        let resolver =
            TelemetryServiceResolver::new(store.clone(), Arc::new(LocalCacheBackend::new(10)));
        for _ in 0..2 {
            let refused = resolver.resolve_service("project-1", "checkout").await;
            let refused = refused.err().ok_or("no service")?;
            assert_eq!(refused.to_string(), said);
        }
        assert_eq!(store.finds.load(Ordering::SeqCst), asked, "{said}");
    }
    Ok(())
}

/// People write a resource's labels by hand, a few for an agent.
#[test]
fn a_resource_gives_a_limited_number_of_labels() {
    let label = |n: usize| KeyValue {
        key: format!("oneuptime.label.key-{n}"),
        value: AnyValue::String("a".to_string()),
    };
    let attributes: Vec<KeyValue> = (0..300_000).map(label).collect();
    let first: Vec<String> = (0..100).map(|n| format!("key-{n}:a")).collect();
    assert_eq!(extract_oneuptime_label_names(&attributes), first);
}

#[tokio::test]
async fn non_service_resources_resolve_host_docker_podman_k8s_and_rum_and_reject_phantom_hosts(
) -> TestResult {
    // 1. Unit checks on phantom-host rejection (`not_a_host_reason`) and label extraction.
    let kv = |k: &str, v: &str| KeyValue {
        key: k.to_string(),
        value: AnyValue::String(v.to_string()),
    };
    assert!(not_a_host_reason(&[kv("host.name", "vm-01"), kv("os.type", "linux")]).is_none());
    assert!(not_a_host_reason(&[kv("host.name", "pod-1"), kv("k8s.pod.name", "api-0")]).is_some());
    assert!(
        not_a_host_reason(&[kv("host.name", "ctr-1"), kv("container.id", "abcdef123456")])
            .is_some()
    );
    assert!(not_a_host_reason(&[
        kv("host.name", "app-1"),
        kv("telemetry.sdk.name", "opentelemetry")
    ])
    .is_some());
    assert_eq!(
        extract_oneuptime_label_names(&[
            kv("oneuptime.label.tier", "critical"),
            kv("oneuptime.label.env", "prod"),
            kv("service.name", "api"),
        ]),
        vec!["tier:critical".to_string(), "env:prod".to_string()]
    );

    // 2. Live Postgres resolution of Host, DockerHost, PodmanHost, KubernetesCluster,
    //    RumApplication, and phantom-host rejection.
    let h = ou_testkit::or_skip!(harness().await?);
    let origin = [("origin", HeaderValue::from_static(PAGE_ORIGIN))];
    let resources: Vec<LogsRequest<'_>> = vec![
        // Host
        (
            SERVER_TOKEN,
            &[],
            vec![
                text("host.name", "web-node-1"),
                text("os.type", "linux"),
                text("os.version", "Ubuntu 24.04"),
            ],
        ),
        // DockerHost (docker runtime + host.name)
        (
            SERVER_TOKEN,
            &[],
            vec![
                text("host.name", "docker-host-1"),
                text("container.runtime", "docker"),
                text("os.type", "linux"),
            ],
        ),
        // PodmanHost (podman runtime + host.name)
        (
            SERVER_TOKEN,
            &[],
            vec![
                text("host.name", "podman-host-1"),
                text("container.runtime", "podman"),
                text("os.type", "linux"),
            ],
        ),
        // KubernetesCluster
        (
            SERVER_TOKEN,
            &[],
            vec![
                text("k8s.cluster.name", "prod-us-east"),
                text("k8s.node.name", "node-a"),
            ],
        ),
        // RumApplication (Browser key)
        (
            BROWSER_TOKEN,
            &origin,
            vec![
                text("service.name", "storefront-web"),
                text("telemetry.sdk.language", "webjs"),
            ],
        ),
        // Phantom host (has host.name + telemetry.sdk.name, no service.name) -> Unknown, NOT Host!
        (
            SERVER_TOKEN,
            &[],
            vec![
                text("host.name", "ephemeral-worker"),
                text("telemetry.sdk.name", "opentelemetry"),
            ],
        ),
    ];

    for (token, hdrs, attrs) in resources {
        let (st, _, _) = post_logs(&h.app, token, hdrs, logs(&[attrs])).await?;
        assert_eq!(st, StatusCode::OK);
    }

    let rows = filed(&h.wal).await?;
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0].1, HOST_ENTITY_TYPE);
    assert_eq!(rows[1].1, DOCKER_HOST_ENTITY_TYPE);
    assert_eq!(rows[2].1, PODMAN_HOST_ENTITY_TYPE);
    assert_eq!(rows[3].1, KUBERNETES_CLUSTER_ENTITY_TYPE);
    assert_eq!(rows[4].1, RUM_APPLICATION_ENTITY_TYPE);
    assert_eq!(
        rows[5],
        (h.project_id.clone(), UNKNOWN_ENTITY_TYPE.to_string())
    );

    // Verify each Postgres row was actually created in its owning table.
    let host_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Host" WHERE "projectId" = $1::uuid AND "hostIdentifier" = 'web-node-1'"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(host_count, 1);

    let phantom_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Host" WHERE "projectId" = $1::uuid AND "hostIdentifier" = 'ephemeral-worker'"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(phantom_count, 0);

    let docker_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DockerHost" WHERE "projectId" = $1::uuid AND "hostIdentifier" = 'docker-host-1'"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(docker_count, 1);

    let podman_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "PodmanHost" WHERE "projectId" = $1::uuid AND "hostIdentifier" = 'podman-host-1'"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(podman_count, 1);

    let k8s_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "KubernetesCluster" WHERE "projectId" = $1::uuid AND "clusterIdentifier" = 'prod-us-east'"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(k8s_count, 1);

    let rum_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "RumApplication" WHERE "projectId" = $1::uuid AND "appIdentifier" = 'storefront-web'"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(rum_count, 1);

    Ok(())
}

#[tokio::test]
async fn retention_resolution_precedence_and_otlp_per_severity_and_per_status_overrides(
) -> TestResult {
    // 1. Unit checks for all 7 fallback tiers + maxTelemetryRetentionInDays cap.
    let res_cfg = json!({
        "logs": { "default": 30, "bySeverity": { "Error": 90, "Debug": 7 } },
        "traces": { "byStatus": { "2": 60 } }
    });
    let proj_cfg = json!({
        "logs": { "default": 20, "bySeverity": { "Warning": 25 } },
        "metrics": { "default": 45 }
    });
    assert_eq!(
        resolve_telemetry_retention_days(
            TelemetryPillar::Logs,
            Some("Error"),
            Some(&res_cfg),
            Some(14),
            Some(&proj_cfg),
            Some(10),
            None,
        ),
        90
    );
    // Clamped by max_retention_days
    assert_eq!(
        resolve_telemetry_retention_days(
            TelemetryPillar::Logs,
            Some("Error"),
            Some(&res_cfg),
            Some(14),
            Some(&proj_cfg),
            Some(10),
            Some(40),
        ),
        40
    );
    // Falls back to resource[pillar].default -> 30
    assert_eq!(
        resolve_telemetry_retention_days(
            TelemetryPillar::Logs,
            Some("Information"),
            Some(&res_cfg),
            Some(14),
            Some(&proj_cfg),
            Some(10),
            None,
        ),
        30
    );
    // Falls back to resource flat retention -> 14
    assert_eq!(
        resolve_telemetry_retention_days(
            TelemetryPillar::Metrics,
            None,
            Some(&res_cfg),
            Some(14),
            Some(&proj_cfg),
            Some(10),
            None,
        ),
        14
    );
    // Falls back to project[pillar].default -> 45
    assert_eq!(
        resolve_telemetry_retention_days(
            TelemetryPillar::Metrics,
            None,
            None,
            None,
            Some(&proj_cfg),
            Some(10),
            None,
        ),
        45
    );
    // Falls back to hardcoded 15
    assert_eq!(
        resolve_telemetry_retention_days(
            TelemetryPillar::Profiles,
            None,
            None,
            None,
            None,
            None,
            None
        ),
        15
    );
    assert_eq!(log_severity_retention_bucket("ERROR", 17), "Error");
    assert_eq!(log_severity_retention_bucket("DEBUG", 5), "Debug");
    // Keyed as Node's `SpanStatus` numbers, as the retention form saves them.
    assert_eq!(span_status_retention_bucket(2), "2");
    assert_eq!(span_status_retention_bucket(1), "1");
    assert_eq!(span_status_retention_bucket(0), "0");
    assert_eq!(span_status_retention_bucket(7), "");
    assert_eq!(
        resolve_telemetry_retention_days(
            TelemetryPillar::Traces,
            Some(span_status_retention_bucket(2)),
            Some(&res_cfg),
            Some(14),
            None,
            None,
            None,
        ),
        60
    );

    // 2. Live Postgres OTLP test with PgPipelineConfigProvider + Service.telemetryRetentionConfig
    //    and Project.maxTelemetryRetentionInDays!
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id,): (String,) = sqlx::query_as(
        r#"INSERT INTO "Project" (version, name, slug, "defaultTelemetryRetentionInDays", "maxTelemetryRetentionInDays") VALUES (1, 'Ret', 'ret-1', 20, 45) RETURNING _id::text"#,
    )
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("projectId", name, slug, "telemetryServiceName", "retainTelemetryDataForDays", "telemetryRetentionConfig", version) VALUES ($1::uuid, 'billing', 'billing', 'billing', 25, $2, 1)"#,
    )
    .bind(&project_id)
    .bind(&res_cfg)
    .execute(&pool)
    .await?;

    let dir = tempfile::tempdir()?;
    let shared = Arc::new(LocalCacheBackend::new(1_000));
    let resolver = Arc::new(TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(pool.clone())),
        shared.clone(),
    ));
    let versions = Arc::new(TelemetryConfigVersions::new(
        Some(shared),
        None,
        Arc::new(SystemClock),
    ));
    let pipeline_config = Arc::new(PgPipelineConfigProvider::new(
        pool.clone(),
        versions,
        Arc::new(SystemClock),
    ));
    let keys = Arc::new(InMemoryKeyStore::new());
    keys.insert_policy(
        SERVER_TOKEN,
        key(&project_id, TelemetryIngestionKeyType::Server),
    );
    let wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(dir.path().join("wal")),
    ))?);
    let service = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: keys,
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
        pipeline_config,
        wal_writer: wal.clone(),
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: resolver,
    });
    let app = build_otlp_http_router(service);

    let batch = json!({
        "resourceLogs": [{
            "resource": { "attributes": [text("service.name", "billing")] },
            "scopeLogs": [{
                "logRecords": [
                    { "severityNumber": 5, "severityText": "DEBUG", "body": { "stringValue": "dbg" } },
                    { "severityNumber": 17, "severityText": "ERROR", "body": { "stringValue": "err" } }
                ]
            }]
        }]
    })
    .to_string()
    .into_bytes();

    let (st, _, _) = post_logs(&app, SERVER_TOKEN, &[], batch).await?;
    assert_eq!(st, StatusCode::OK);
    wal.flush_all_to_wal().await?;

    let mut retentions = Vec::new();
    for rec in wal.wal().read_pending().await? {
        if rec.table != "LogItemV3" {
            continue;
        }
        for line in rec.payload.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            let row: Value = serde_json::from_slice(line)?;
            retentions.push((
                row["body"].as_str().unwrap_or_default().to_string(),
                row["retentionDate"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            ));
        }
    }
    assert_eq!(retentions.len(), 2);
    // Debug -> 7 days, Error -> min(90, maxTelemetryRetentionInDays=45) = 45 days.
    // Therefore Error's retentionDate is strictly later than Debug's by ~38 days!
    let dbg_date = chrono::NaiveDateTime::parse_from_str(&retentions[0].1, "%Y-%m-%d %H:%M:%S")?;
    let err_date = chrono::NaiveDateTime::parse_from_str(&retentions[1].1, "%Y-%m-%d %H:%M:%S")?;
    let diff_days = err_date.signed_duration_since(dbg_date).num_days();
    assert!(
        (37..=39).contains(&diff_days),
        "expected ~38 days difference (45 - 7), got {diff_days} ({retentions:?})"
    );
    Ok(())
}

/// A trace retention by status, as the Enterprise retention form saves it (keyed by Node's
/// `SpanStatus` numbers, `{"2": 90}` for Error), counts for the spans of that status ingested
/// through the OTLP route, and the others get the traces' default (#15717).
#[tokio::test]
async fn a_trace_retention_by_status_counts_as_the_retention_form_saves_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id,): (String,) = sqlx::query_as(
        r#"INSERT INTO "Project" (version, name, slug, "defaultTelemetryRetentionInDays") VALUES (1, 'Spans', 'spans-1', 20) RETURNING _id::text"#,
    )
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("projectId", name, slug, "telemetryServiceName", "telemetryRetentionConfig", version) VALUES ($1::uuid, 'checkout', 'checkout', 'checkout', $2, 1)"#,
    )
    .bind(&project_id)
    .bind(json!({ "traces": { "default": 5, "byStatus": { "2": 90 } } }))
    .execute(&pool)
    .await?;

    let dir = tempfile::tempdir()?;
    let shared = Arc::new(LocalCacheBackend::new(1_000));
    let keys = Arc::new(InMemoryKeyStore::new());
    keys.insert_policy(
        SERVER_TOKEN,
        key(&project_id, TelemetryIngestionKeyType::Server),
    );
    let wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(dir.path().join("wal")),
    ))?);
    let app = build_otlp_http_router(Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: keys,
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
        pipeline_config: Arc::new(PgPipelineConfigProvider::new(
            pool.clone(),
            Arc::new(TelemetryConfigVersions::new(
                Some(shared.clone()),
                None,
                Arc::new(SystemClock),
            )),
            Arc::new(SystemClock),
        )),
        wal_writer: wal.clone(),
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            shared,
        )),
    }));
    let spans = json!({
        "resourceSpans": [{
            "resource": { "attributes": [text("service.name", "checkout")] },
            "scopeSpans": [{
                "spans": [
                    { "traceId": "11".repeat(16), "spanId": "22".repeat(8), "name": "failed",
                      "startTimeUnixNano": "100", "endTimeUnixNano": "200", "status": { "code": 2 } },
                    { "traceId": "11".repeat(16), "spanId": "33".repeat(8), "name": "fine",
                      "startTimeUnixNano": "100", "endTimeUnixNano": "200", "status": { "code": 1 } }
                ]
            }]
        }]
    });
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/traces")
                .header(HEADER_ONEUPTIME_TOKEN, SERVER_TOKEN)
                .header("content-type", "application/json")
                .body(Body::from(spans.to_string()))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    wal.flush_all_to_wal().await?;

    let mut kept = Vec::new();
    for rec in wal.wal().read_pending().await? {
        if rec.table != "SpanItemV3" {
            continue;
        }
        for line in rec.payload.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            let row: Value = serde_json::from_slice(line)?;
            let until = chrono::NaiveDateTime::parse_from_str(
                row["retentionDate"].as_str().unwrap_or_default(),
                "%Y-%m-%d %H:%M:%S",
            )?
            .and_utc();
            let days = (until - chrono::Utc::now()).num_hours() as f64 / 24.0;
            kept.push((
                row["name"].as_str().unwrap_or_default().to_string(),
                days.round() as i64,
            ));
        }
    }
    kept.sort();
    assert_eq!(kept, [("failed".to_string(), 90), ("fine".to_string(), 5)]);
    Ok(())
}

/// Telemetry retention overrides are an Enterprise feature (`telemetry-retention`): while it is
/// not active - the Community Edition, or a license that lapsed - a row ingested for a service
/// with its own retention, by severity and flat, gets the project's default retention alone, as
/// Node's `applyRetentionOverrideEdition` gave it; the overrides count again once it is active.
#[tokio::test]
async fn without_telemetry_retention_every_row_gets_the_projects_default_retention() -> TestResult {
    #[derive(Debug)]
    struct Licensed(bool);
    impl ou_db_pg::enterprise_features::EnterpriseFeatures for Licensed {
        fn is_feature_active(&self, feature: &str) -> bool {
            self.0 && feature == ou_telemetry::retention_edition::TELEMETRY_RETENTION_FEATURE
        }
    }

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id,): (String,) = sqlx::query_as(
        r#"INSERT INTO "Project" (version, name, slug, "defaultTelemetryRetentionInDays", "telemetryRetentionConfig") VALUES (1, 'Lapsed', 'lapsed-1', 20, '{"logs":{"default":60}}') RETURNING _id::text"#,
    )
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("projectId", name, slug, "telemetryServiceName", "retainTelemetryDataForDays", "telemetryRetentionConfig", version) VALUES ($1::uuid, 'billing', 'billing', 'billing', 25, $2, 1)"#,
    )
    .bind(&project_id)
    .bind(json!({ "logs": { "default": 30, "bySeverity": { "Error": 90, "Debug": 7 } } }))
    .execute(&pool)
    .await?;

    let dir = tempfile::tempdir()?;
    let shared = Arc::new(LocalCacheBackend::new(1_000));
    let keys = Arc::new(InMemoryKeyStore::new());
    keys.insert_policy(
        SERVER_TOKEN,
        key(&project_id, TelemetryIngestionKeyType::Server),
    );
    let wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(dir.path().join("wal")),
    ))?);
    let app = build_otlp_http_router(Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: keys,
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
        pipeline_config: Arc::new(PgPipelineConfigProvider::new(
            pool.clone(),
            Arc::new(TelemetryConfigVersions::new(
                Some(shared.clone()),
                None,
                Arc::new(SystemClock),
            )),
            Arc::new(SystemClock),
        )),
        wal_writer: wal.clone(),
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            shared,
        )),
    }));
    let batch = || {
        json!({
            "resourceLogs": [{
                "resource": { "attributes": [text("service.name", "billing")] },
                "scopeLogs": [{
                    "logRecords": [
                        { "severityNumber": 5, "severityText": "DEBUG", "body": { "stringValue": "dbg" } },
                        { "severityNumber": 17, "severityText": "ERROR", "body": { "stringValue": "err" } }
                    ]
                }]
            }]
        })
        .to_string()
        .into_bytes()
    };
    // The days from now each row is kept, by its body, for the rows written since `skip`.
    let kept_days = |skip: usize| {
        let wal = Arc::clone(&wal);
        async move {
            wal.flush_all_to_wal().await?;
            let mut kept = Vec::new();
            for rec in wal.wal().read_pending().await? {
                if rec.table != "LogItemV3" {
                    continue;
                }
                for line in rec.payload.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
                    let row: Value = serde_json::from_slice(line)?;
                    let until = chrono::NaiveDateTime::parse_from_str(
                        row["retentionDate"].as_str().unwrap_or_default(),
                        "%Y-%m-%d %H:%M:%S",
                    )?
                    .and_utc();
                    let days = (until - chrono::Utc::now()).num_hours() as f64 / 24.0;
                    kept.push((
                        row["body"].as_str().unwrap_or_default().to_string(),
                        days.round() as i64,
                    ));
                }
            }
            Ok::<_, Box<dyn std::error::Error>>(kept.into_iter().skip(skip).collect::<Vec<_>>())
        }
    };

    // A license that lapsed: the project's default, 20 days, for both.
    ou_telemetry::retention_edition::install(Some(Arc::new(Licensed(false))));
    let (st, _, _) = post_logs(&app, SERVER_TOKEN, &[], batch()).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        kept_days(0).await?,
        [("dbg".to_string(), 20), ("err".to_string(), 20)]
    );

    // Licensed: the service's retention by severity, 7 and 90 days.
    ou_telemetry::retention_edition::install(Some(Arc::new(Licensed(true))));
    let (st, _, _) = post_logs(&app, SERVER_TOKEN, &[], batch()).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        kept_days(2).await?,
        [("dbg".to_string(), 7), ("err".to_string(), 90)]
    );
    Ok(())
}

#[tokio::test]
async fn service_last_seen_at_and_oneuptime_label_promotion_on_postgres() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let attrs = vec![
        text("service.name", "payments-api"),
        text("oneuptime.label.tier", "critical"),
        text("oneuptime.label.team", "billing"),
    ];
    let (st, _, _) = post_logs(&h.app, SERVER_TOKEN, &[], logs(&[attrs])).await?;
    assert_eq!(st, StatusCode::OK);

    // Wait briefly for the spawned maintenance task to stamp lastSeenAt and link labels.
    let mut ready = false;
    for _ in 0..80 {
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ServiceLabel" sl JOIN "Service" s ON s._id = sl."serviceId" WHERE s."projectId" = $1::uuid AND s.name = 'payments-api' AND s."lastSeenAt" IS NOT NULL"#,
        )
        .bind(&h.project_id)
        .fetch_one(&h.pool)
        .await?;
        if count >= 2 {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        ready,
        "Service.lastSeenAt and promoted oneuptime.label.* rows should be persisted"
    );

    let label_names: Vec<String> = sqlx::query_scalar(
        r#"SELECT l.name FROM "Label" l JOIN "ServiceLabel" sl ON sl."labelId" = l._id JOIN "Service" s ON s._id = sl."serviceId" WHERE s."projectId" = $1::uuid ORDER BY l.name ASC"#,
    )
    .bind(&h.project_id)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(
        label_names,
        vec!["team:billing".to_string(), "tier:critical".to_string()]
    );
    Ok(())
}

#[tokio::test]
async fn issue_14129_otlp_unexplained_500_attaches_validated_request_id_reference() -> TestResult {
    #[derive(Debug)]
    struct UnavailableOtlpKeys;

    #[async_trait::async_trait]
    impl KeyLookup for UnavailableOtlpKeys {
        async fn lookup(&self, _token: &str) -> KeyLookupOutcome {
            KeyLookupOutcome::Unavailable("pg down".into())
        }
    }

    struct NoopServiceStore;

    #[async_trait::async_trait]
    impl TelemetryServiceStore for NoopServiceStore {
        async fn find_service(
            &self,
            _project_id: &str,
            _service_name: &str,
        ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
            Ok(None)
        }
        async fn create_service(
            &self,
            _project_id: &str,
            service_name: &str,
        ) -> Result<ServiceResolution, ServiceResolutionError> {
            Err(ServiceResolutionError::NotFound(service_name.to_string()))
        }
    }

    let dir = tempfile::tempdir()?;
    let wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(dir.path().join("wal")),
    ))?);
    let resolver = Arc::new(TelemetryServiceResolver::new(
        Arc::new(NoopServiceStore),
        Arc::new(LocalCacheBackend::new(10)),
    ));
    let pipeline = Arc::new(InMemoryPipelineConfigProvider::new());
    pipeline.set_config("p1", ProjectPipelineConfig::default());
    let service = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(UnavailableOtlpKeys),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
        pipeline_config: pipeline,
        wal_writer: wal,
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: resolver,
    });
    let app = build_otlp_http_router(service);

    // 1. Valid X-Request-Id -> 503 with Retry-After, "reference": "cafebabe" and support-reference sentence (#21746)
    let (st, retry_after, body) = post_logs(
        &app,
        SERVER_TOKEN,
        &[(
            "x-request-id",
            HeaderValue::from_static("CAFEBABE-1111-2222-3333-444455556666"),
        )],
        logs(&[vec![]]),
    )
    .await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after.as_deref(), Some("5"));
    assert_eq!(body["reference"], "cafebabe");
    assert_eq!(
        body["error"],
        "The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: cafebabe."
    );

    // 2. Absent or malformed X-Request-Id -> 503 with Retry-After, no "reference", plain sentence
    for bad in [None, Some("bad id <>")] {
        let hdrs: Vec<(&str, HeaderValue)> = match bad {
            Some(v) => vec![("x-request-id", HeaderValue::from_str(v)?)],
            None => Vec::new(),
        };
        let (st, retry_after, body) = post_logs(&app, SERVER_TOKEN, &hdrs, logs(&[vec![]])).await?;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(retry_after.as_deref(), Some("5"));
        assert_eq!(body.get("reference"), None);
        assert_eq!(body["error"], UNEXPLAINED_SERVER_ERROR_MESSAGE);
    }
    Ok(())
}

/// What a collector's PostgreSQL receiver reports of the database at `address`.
fn collector_database(
    address: &str,
) -> Result<ou_telemetry::discovery::DatabaseReport, Box<dyn std::error::Error>> {
    let attributes =
        [("server.address", address), ("server.port", "5432")].map(|(key, value)| KeyValue {
            key: key.to_string(),
            value: AnyValue::String(value.to_string()),
        });
    let batch = ou_telemetry::discovery::Batch {
        receiver_system: Some("postgresql"),
        ..ou_telemetry::discovery::Batch::of(TelemetryPillar::Metrics)
    };
    Ok(ou_telemetry::discovery::database_report(&attributes, batch)
        .ok_or("a receiver's database")?)
}

#[tokio::test]
async fn a_project_gets_no_more_discovered_databases_than_database_server_auto_create_budget(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let env = ou_config::EnvSource::from_pairs([("DATABASE_SERVER_AUTO_CREATE_BUDGET", "2")]);
    let budget =
        ou_telemetry::auto_create_budget::database_server_auto_create_budget(&env, &mut Vec::new());
    assert_eq!(budget, 2);
    let store = PgTelemetryServiceStore::new(h.pool.clone()).with_database_server_budget(budget);
    // A database added by hand, and one archived, do not count.
    for (name, manual, archived) in [("by-hand", true, false), ("archived", false, true)] {
        sqlx::query(
            r#"INSERT INTO "DatabaseServer" ("projectId", name, slug, "databaseIdentifier", "dbSystem", "discoverySource", "isArchived", version)
               VALUES ($1::uuid, $2, $2, $2, 'postgresql', $3, $4, 1)"#,
        )
        .bind(&h.project_id)
        .bind(name)
        .bind(if manual { "manual" } else { "collector" })
        .bind(archived)
        .execute(&h.pool)
        .await?;
    }
    let first = store
        .find_or_create_database(&h.project_id, &collector_database("db-1.example.com")?)
        .await?;
    let second = store
        .find_or_create_database(&h.project_id, &collector_database("db-2.example.com")?)
        .await?;
    assert!(first.is_some() && second.is_some());
    // At its budget: no new row, and the ones it has are still found.
    let third = store
        .find_or_create_database(&h.project_id, &collector_database("db-3.example.com")?)
        .await?;
    assert!(third.is_none());
    let again = store
        .find_or_create_database(&h.project_id, &collector_database("db-1.example.com")?)
        .await?;
    assert_eq!(again, first);
    let made: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "DatabaseServer" WHERE "projectId" = $1::uuid AND "discoverySource" = 'collector' AND "isArchived" = false"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(made, 2);

    // 0 creates none, Node's 500 by default.
    let off = PgTelemetryServiceStore::new(h.pool.clone()).with_database_server_budget(0);
    assert!(off
        .find_or_create_database(&h.project_id, &collector_database("db-4.example.com")?)
        .await?
        .is_none());
    assert_eq!(
        ou_telemetry::auto_create_budget::database_server_auto_create_budget(
            &ou_config::EnvSource::new(),
            &mut Vec::new()
        ),
        500
    );
    Ok(())
}

/// A store whose first row of a database is deleted before its heartbeat: as when a person
/// deletes a discovered database while ingest still remembers its id.
#[derive(Default)]
struct DeletedDatabaseStore {
    finds: AtomicUsize,
    touched: Mutex<Vec<String>>,
}

const DELETED_DATABASE: &str = "11111111-1111-4111-8111-111111111111";
const FOUND_AGAIN: &str = "22222222-2222-4222-8222-222222222222";

#[async_trait::async_trait]
impl TelemetryServiceStore for DeletedDatabaseStore {
    async fn find_service(
        &self,
        _project_id: &str,
        _service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(None)
    }

    async fn create_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Err(ServiceResolutionError::NotFound(service_name.to_string()))
    }

    async fn find_or_create_database(
        &self,
        _project_id: &str,
        _report: &ou_telemetry::discovery::DatabaseReport,
    ) -> Result<Option<ou_telemetry::service_resolution::DatabaseFound>, ServiceResolutionError>
    {
        let id = if self.finds.fetch_add(1, Ordering::SeqCst) == 0 {
            DELETED_DATABASE
        } else {
            FOUND_AGAIN
        };
        Ok(Some(ou_telemetry::service_resolution::DatabaseFound {
            resolution: ServiceResolution {
                service_id: id.to_string(),
                retain_telemetry_data_for_days: None,
                telemetry_retention_config: None,
            },
            cacheable: true,
        }))
    }

    async fn touch_resource_maintenance(
        &self,
        _project_id: &str,
        _resource: &ou_telemetry::discovery::DiscoveredResource,
        resource_id: &str,
        _labels: &[String],
        _signal: TelemetryPillar,
    ) -> bool {
        self.touched.lock().push(resource_id.to_string());
        resource_id != DELETED_DATABASE
    }
}

#[tokio::test]
async fn a_database_deleted_while_its_id_was_remembered_is_found_again() -> TestResult {
    let store = Arc::new(DeletedDatabaseStore::default());
    let resolver =
        TelemetryServiceResolver::new(store.clone(), Arc::new(LocalCacheBackend::new(100)));
    let policy = key("p1", TelemetryIngestionKeyType::Server);
    let attributes = [
        ("server.address", "orders-db.example.com"),
        ("server.port", "5432"),
    ]
    .map(|(key, value)| KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value.to_string()),
    });
    let batch = ou_telemetry::discovery::Batch {
        receiver_system: Some("postgresql"),
        ..ou_telemetry::discovery::Batch::of(TelemetryPillar::Metrics)
    };
    let resolved = resolver
        .resolve_primary_entity("p1", &attributes, &RequestFiling::new(&policy, None), batch)
        .await?;
    // Its heartbeat found the row gone: the id was forgotten, and the database found again.
    assert_eq!(resolved.database_id(), Some(FOUND_AGAIN));
    assert_eq!(resolved.entity.id, FOUND_AGAIN);
    assert_eq!(resolved.entity.entity_type, "DatabaseServer");
    assert_eq!(
        resolved.entity_name.as_deref(),
        Some("PostgreSQL orders-db.example.com:5432")
    );
    assert_eq!(*store.touched.lock(), [DELETED_DATABASE, FOUND_AGAIN]);
    // And the row found again is what is remembered now.
    let again = resolver
        .resolve_primary_entity("p1", &attributes, &RequestFiling::new(&policy, None), batch)
        .await?;
    assert_eq!(again.database_id(), Some(FOUND_AGAIN));
    assert_eq!(store.finds.load(Ordering::SeqCst), 2);
    Ok(())
}
