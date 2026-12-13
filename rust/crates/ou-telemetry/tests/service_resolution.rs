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
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType, TelemetryIngestionSwitch,
    HEADER_ONEUPTIME_TOKEN,
};
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_telemetry::otlp_http::{
    build_otlp_http_router, InMemoryPipelineConfigProvider, OtlpIngestService,
};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{
    rum_client_kind_of_resource, PgTelemetryServiceStore, RequestFiling, RumClientKind,
    ServiceResolution, ServiceResolutionError, TelemetryServiceResolver, TelemetryServiceStore,
    SERVICE_COLORS, SERVICE_ENTITY_TYPE, SERVICE_NAME_HEADER, UNKNOWN_ENTITY_TYPE,
};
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
type LogsRequest<'a> = (&'a str, &'a [(&'a str, HeaderValue)], Vec<Value>);

const SERVER_TOKEN: &str = "server-token";
const PINNED_TOKEN: &str = "pinned-token";
const BROWSER_TOKEN: &str = "browser-token";
const MOBILE_TOKEN: &str = "mobile-token";
const PAGE_ORIGIN: &str = "https://app.example.com";

/// A database of the test's own holding OneUptime's schema, a project in it,
/// and an OTLP ingest over it.
struct Harness {
    _dir: tempfile::TempDir,
    _db: TestPgDatabase,
    pool: PgPool,
    project_id: String,
    shared: Arc<LocalCacheBackend>,
    wal: Arc<WalBatchWriter>,
    app: axum::Router,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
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
    let (wal, app) = ingest(&dir, &project_id, resolver)?;
    Ok(Some(Harness {
        _dir: dir,
        _db: db,
        pool,
        project_id,
        shared,
        wal,
        app,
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

type Ingest = (Arc<WalBatchWriter>, axum::Router);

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
    Ok((wal, build_otlp_http_router(service)))
}

fn text(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

/// One log line from each resource with `attributes`.
fn logs(resources: &[Vec<Value>]) -> Vec<u8> {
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

async fn post_logs(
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
async fn filed(wal: &WalBatchWriter) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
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

type ServiceRowOf = (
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
async fn services(pool: &PgPool, project_id: &str) -> Result<Vec<ServiceRowOf>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT _id::text, name, "telemetryServiceName", description, slug, "serviceColor", version, "createdByActorType" FROM "Service" WHERE "projectId" = $1::uuid ORDER BY "createdAt", name"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
}

async fn add_service(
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
            vec![text("service.name", "Billing")],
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

    // "search" is not the telemetry name of the service named so, and its name is taken:
    // the service can be neither found nor created, so Node fails the batch, and so does
    // this.
    let (status, _, _) = post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[vec![text("service.name", "search")]]),
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(filed(&h.wal).await?.len(), 3);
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
    assert!(rows
        .iter()
        .all(|row| *row == (h.project_id.clone(), UNKNOWN_ENTITY_TYPE.to_string())));
    assert!(services(&h.pool, &h.project_id).await?.is_empty());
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

#[tokio::test]
async fn a_name_of_white_space_alone_is_slugged_from_a_random_name() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, _, _) = post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[vec![text("service.name", "   ")]]),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let rows = services(&h.pool, &h.project_id).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, "   ");
    let (name, digits) = rows[0].4.split_once('-').ok_or("a slug")?;
    assert_eq!(name.len(), 10);
    assert!(name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    assert_eq!(digits.len(), 10);
    Ok(())
}

#[tokio::test]
async fn a_service_that_can_be_neither_created_nor_found_refuses_the_batch() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // Longer than a service's name may be: Node refuses to create it, and finds none.
    let too_long = "s".repeat(101);
    let (status, retry_after, body) = post_logs(
        &h.app,
        SERVER_TOKEN,
        &[],
        logs(&[vec![text("service.name", &too_long)]]),
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after.as_deref(), Some("5"));
    assert_eq!(
        body,
        json!({
            "error": "service-unresolved",
            "message": "Telemetry ingest temporarily unavailable. Please retry."
        })
    );
    assert!(filed(&h.wal).await?.is_empty());
    assert!(services(&h.pool, &h.project_id).await?.is_empty());

    // At the limit, it is created.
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

    // A store that cannot be read refuses the batch too: nothing is filed under a guess.
    let store = PgTelemetryServiceStore::new(h.pool.clone());
    let broken = store.find_service("not-a-project-id", "checkout").await;
    assert!(
        matches!(broken, Err(ServiceResolutionError::Store(_))),
        "{broken:?}"
    );
    let created = store.create_service("not-a-project-id", "checkout").await;
    assert!(
        matches!(created, Err(ServiceResolutionError::Store(_))),
        "{created:?}"
    );
    let resolver = TelemetryServiceResolver::new(Arc::new(store), h.shared.clone());
    let refused = resolver
        .resolve_service("not-a-project-id", "checkout")
        .await;
    assert!(
        matches!(refused, Err(ServiceResolutionError::Store(_))),
        "{refused:?}"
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
    assert_eq!(store.creates.load(Ordering::SeqCst), 1);
    assert_eq!(store.finds.load(Ordering::SeqCst), 2);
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

    // Shared under Node's key, in Node's shape.
    let shared = h
        .shared
        .get(&format!("service-resolution-{project}:checkout"))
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
        logs(&[vec![text("service.name", "checkout")]]),
    )
    .await?;
    assert_eq!(filed(&h.wal).await?[1].0, id);
    assert!(services(&h.pool, project).await?.is_empty());

    // Another process reads what this one shared, and what Node shared, without Postgres.
    let store = Arc::new(CountingStore::default());
    let other = TelemetryServiceResolver::new(store.clone(), h.shared.clone());
    assert!(format!("{other:?}").contains("TelemetryServiceResolver"));
    assert_eq!(
        other.resolve_service(project, "CHECKOUT").await?.service_id,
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
async fn a_failed_resolution_is_not_kept() -> TestResult {
    // A store whose services can be neither found nor created.
    struct Empty(Mutex<usize>);

    #[async_trait::async_trait]
    impl TelemetryServiceStore for Empty {
        async fn find_service(
            &self,
            _project_id: &str,
            _service_name: &str,
        ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
            *self.0.lock() += 1;
            Ok(None)
        }

        async fn create_service(
            &self,
            _project_id: &str,
            service_name: &str,
        ) -> Result<ServiceResolution, ServiceResolutionError> {
            Err(ServiceResolutionError::Store(service_name.to_string()))
        }
    }

    let store = Arc::new(Empty(Mutex::new(0)));
    let resolver =
        TelemetryServiceResolver::new(store.clone(), Arc::new(LocalCacheBackend::new(10)));
    for _ in 0..2 {
        let refused = resolver.resolve_service("project-1", "checkout").await;
        assert!(
            matches!(&refused, Err(ServiceResolutionError::NotFound(name)) if name == "checkout"),
            "{refused:?}"
        );
    }
    assert_eq!(*store.0.lock(), 4);
    assert_eq!(
        ServiceResolutionError::NotFound("checkout".into()).to_string(),
        "Failed to create or find service: checkout"
    );
    Ok(())
}
