//! Live PostgreSQL + Valkey integration tests for `ou-ingest`
//! production stores (`PgSourceMapsStore`, `PgDsymStore`, `CacheDedupStore`,
//! and `PgSecondaryFeedStore`).

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use hmac::{Hmac, Mac};
use ou_cache::testing::each_server_cache;
use ou_cache::{LocalCacheBackend, ServerCache};
use ou_db_ch::{ClickHouseError, IngestBuffer, WalRecord};
use ou_db_pg::{PgService, PgServiceConfig, RecordingRealtimeEmitter, SqlxPgExecutor};
use ou_ingest::auth::{
    BasicJwtOidcVerifier, CloudStreamConnection, InMemoryTelemetryKeyStore, MemoryIngestBuffer,
    OidcClaims, SheddingController, TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::dsym::{encode_apple_symbols, lookup_apple_symbol, DsymStoreBackend, PgDsymStore};
use ou_ingest::kubernetes_cost::find_or_create_cluster;
use ou_ingest::secondary;
use ou_ingest::secondary_stores::{DataPipelineFirstSeen, DedupNamespace, PgSecondaryFeedStore};
use ou_ingest::source_maps::{self, SourceMapState, DEFAULT_MAX_MAPS_PER_RELEASE};
use ou_ingest::wire::{ProtoReader, ProtoWriter};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::{PgPool, Row};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type HmacSha256 = Hmac<Sha256>;

const VALID_SOURCE_MAP_A: &str =
    r#"{"version":3,"sources":["src/app.ts"],"names":["run"],"mappings":"AAAA"}"#;
const VALID_SOURCE_MAP_B: &str =
    r#"{"version":3,"sources":["src/other.ts"],"names":["go"],"mappings":"AACA"}"#;

pub(crate) async fn insert_project(pool: &PgPool, allow_replay: bool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let slug = format!("proj-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isSessionReplayAllowed")
           VALUES ($1, 1, 'Ingest Test Project', $2, $3)"#,
    )
    .bind(id)
    .bind(slug)
    .bind(allow_replay)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The cache of a server without Valkey.
pub(crate) fn own_cache() -> Arc<dyn ServerCache> {
    Arc::new(LocalCacheBackend::new(1_000))
}

fn build_multipart_source_map(
    boundary: &str,
    service_name: &str,
    service_version: &str,
    files: &[(&str, &str)],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\n{service_name}\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n{service_version}\r\n"
        )
        .as_bytes(),
    );
    for (filename, content) in files {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{filename}\"\r\nContent-Type: application/json\r\n\r\n{content}\r\n"
            )
            .as_bytes(),
        );
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

async fn response_json(
    resp: axum::response::Response,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[tokio::test]
async fn pg_source_maps_store_persists_services_releases_and_brotli_content() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = insert_project(&pool, false).await?;
    let project_str = project_id.to_string();

    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    let secret = "sm-pg-secret-key";
    key_store.upsert_key(TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        project_str.clone(),
        secret,
    ));

    let mut sm_state = SourceMapState::postgres(key_store.clone(), pool.clone());
    assert_eq!(sm_state.max_maps_per_release, DEFAULT_MAX_MAPS_PER_RELEASE);
    sm_state.max_maps_per_release = 2;
    let app = source_maps::router(sm_state.clone());

    // 1. Upload initial bundle -> creates Service, TelemetrySourceMap and TelemetrySourceMapContent.
    let boundary = "----ou-test-sm";
    let body = build_multipart_source_map(
        boundary,
        "web-frontend",
        "1.2.3",
        &[("main.abc.js.map", VALID_SOURCE_MAP_A)],
    );
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/source-maps/v1/upload")
                .header("x-oneuptime-token", secret)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let body_json = response_json(resp).await?;
    let service_id = body_json["serviceId"]
        .as_str()
        .ok_or("missing serviceId")?
        .to_string();
    let row_id = body_json["sourceMaps"][0]["_id"]
        .as_str()
        .ok_or("missing _id")?;
    assert!(
        Uuid::parse_str(row_id).is_ok(),
        "expected UUID _id, got {row_id}"
    );

    // Verify PostgreSQL Service, TelemetrySourceMap, and TelemetrySourceMapContent rows exist.
    let svc_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Service" WHERE "_id" = $1::uuid AND "projectId" = $2"#,
    )
    .bind(&service_id)
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(svc_count, 1);
    // Described by its name, and told on its feed, as Node's ingest made one.
    let description: Option<String> =
        sqlx::query_scalar(r#"SELECT description FROM "Service" WHERE "_id" = $1::uuid"#)
            .bind(&service_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(description.as_deref(), Some("web-frontend"));
    let told: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "serviceFeedEventType", "feedInfoInMarkdown" FROM "ServiceFeed" WHERE "serviceId" = $1::uuid"#,
    )
    .bind(&service_id)
    .fetch_all(&pool)
    .await?;
    let first = told
        .first()
        .map(|(kind, line)| (kind.as_str(), line.as_str()));
    assert!(
        told.len() == 1
            && first.is_some_and(|(kind, line)| kind == "ServiceCreated"
                && line.starts_with("🤖 [Service web-frontend](")
                && line.ends_with(&format!("/service/{service_id}) was created automatically by OneUptime the first time telemetry for it arrived."))),
        "{told:?}"
    );

    let content_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TelemetrySourceMapContent" WHERE "projectId" = $1 AND "serviceId" = $2::uuid"#,
    )
    .bind(project_id)
    .bind(&service_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(content_rows, 1);

    // 2. The release's map is read from the Brotli-compressed TelemetrySourceMapContent.
    let bundles = sm_state
        .load_release_bundles(&project_str, &service_id, "1.2.3")
        .await?;
    assert_eq!(bundles.len(), 1);
    assert_eq!(bundles[0].bundle_path, "main.abc.js");
    assert_eq!(bundles[0].content, VALID_SOURCE_MAP_A);

    // 3. Re-upload the same bundle with new content -> replaces row & purges orphaned TelemetrySourceMapContent!
    let replace_body = build_multipart_source_map(
        boundary,
        "web-frontend",
        "1.2.3",
        &[("main.abc.js.map", VALID_SOURCE_MAP_B)],
    );
    let resp2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", secret)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(replace_body))?,
        )
        .await?;
    assert_eq!(resp2.status(), StatusCode::OK);
    let json2 = response_json(resp2).await?;
    assert_eq!(json2["serviceId"].as_str(), Some(service_id.as_str()));

    let content_rows_after: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TelemetrySourceMapContent" WHERE "projectId" = $1 AND "serviceId" = $2::uuid"#,
    )
    .bind(project_id)
    .bind(&service_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        content_rows_after, 1,
        "orphaned content hash should be pruned"
    );

    // 4. Per-release ceiling (max = 2) allows 2nd distinct bundle, refuses 3rd.
    let second_body = build_multipart_source_map(
        boundary,
        "web-frontend",
        "1.2.3",
        &[("vendor.js.map", VALID_SOURCE_MAP_A)],
    );
    let resp3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", secret)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(second_body))?,
        )
        .await?;
    assert_eq!(resp3.status(), StatusCode::OK);

    let third_body = build_multipart_source_map(
        boundary,
        "web-frontend",
        "1.2.3",
        &[("extra.js.map", VALID_SOURCE_MAP_A)],
    );
    let resp4 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", secret)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(third_body))?,
        )
        .await?;
    assert_eq!(resp4.status(), StatusCode::BAD_REQUEST);

    // 5. Legacy DB text column fallback (pre-contentHash row with no content row).
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMap"
             ("_id", "version", "projectId", "serviceId", "serviceVersion", "bundlePath", "content", "sizeInBytes")
           VALUES ($1, 1, $2, $3::uuid, 'legacy-1', 'old.js', $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(&service_id)
    .bind(VALID_SOURCE_MAP_A)
    .bind(VALID_SOURCE_MAP_A.len() as i32)
    .execute(&pool)
    .await?;
    let legacy_bundles = sm_state
        .load_release_bundles(&project_str, &service_id, "legacy-1")
        .await?;
    assert_eq!(legacy_bundles.len(), 1);
    assert_eq!(legacy_bundles[0].bundle_path, "old.js");
    assert_eq!(legacy_bundles[0].content, VALID_SOURCE_MAP_A);

    Ok(())
}

#[tokio::test]
async fn a_cluster_kubernetes_costs_name_first_is_added_once_and_told_on_its_feed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = insert_project(&pool, false).await?.to_string();
    let made = find_or_create_cluster(Some(&pool), &project_id, "prod-eu").await?;
    assert_eq!(made.identifier, "prod-eu");
    // Found again, in another case: the same cluster.
    assert_eq!(
        find_or_create_cluster(Some(&pool), &project_id, "PROD-EU").await?,
        made
    );
    let id = made.id;
    let clusters: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "KubernetesCluster" WHERE "projectId" = $1::uuid"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(clusters, 1);
    // Its feed says how it came, once, as Node's `KubernetesClusterService` wrote it.
    let told: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "kubernetesClusterFeedEventType", "feedInfoInMarkdown" FROM "KubernetesClusterFeed" WHERE "kubernetesClusterId" = $1::uuid"#,
    )
    .bind(&id)
    .fetch_all(&pool)
    .await?;
    let first = told
        .first()
        .map(|(kind, line)| (kind.as_str(), line.as_str()));
    assert!(
        told.len() == 1
            && first.is_some_and(|(kind, line)| kind == "KubernetesClusterCreated"
                && line.starts_with("🤖 [Kubernetes Cluster prod-eu](")
                && line.ends_with(&format!("/kubernetes/{id}) was created automatically by OneUptime the first time telemetry for it arrived."))),
        "{told:?}"
    );

    // Of two that PostgreSQL does not tell apart the costs are of the one that is spelled so, else
    // of the oldest, as the cluster's other telemetry is.
    let capitals: String = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" ("projectId", name, slug, "clusterIdentifier", version, "createdAt") VALUES ($1::uuid, 'PROD-EU', 'PROD-EU', 'PROD-EU', 1, now() - interval '1 day') RETURNING "_id"::text"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    for (name, cluster) in [
        ("prod-eu", &id),
        ("PROD-EU", &capitals),
        ("Prod-EU", &capitals),
    ] {
        let found = find_or_create_cluster(Some(&pool), &project_id, name).await?;
        assert_eq!(&found.id, cluster, "{name}");
    }
    Ok(())
}

/// Regression test for `#14396` Finding 3: a source map replaced through one server is the one
/// every other server has, as they keep it in PostgreSQL `TelemetrySourceMapContent` alone.
#[tokio::test]
async fn a_source_map_replaced_through_one_server_is_the_one_another_serves() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = insert_project(&pool, false).await?;
    let project_str = project_id.to_string();

    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    let secret = "sm-multireplica-secret";
    key_store.upsert_key(TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        project_str.clone(),
        secret,
    ));

    let replica_a = SourceMapState::postgres(key_store.clone(), pool.clone());
    let replica_b = SourceMapState::postgres(key_store.clone(), pool.clone());
    let app_a = source_maps::router(replica_a.clone());
    let app_b = source_maps::router(replica_b);

    let boundary = "----ou-test-sm-replica";
    // 1. Replica A uploads v1.
    let v1_body = build_multipart_source_map(
        boundary,
        "checkout-web",
        "2.0.0",
        &[("app.bundle.js.map", VALID_SOURCE_MAP_A)],
    );
    let resp1 = app_a
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", secret)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(v1_body))?,
        )
        .await?;
    assert_eq!(resp1.status(), StatusCode::OK);
    let json1 = response_json(resp1).await?;
    let service_id = json1["serviceId"]
        .as_str()
        .ok_or("missing serviceId")?
        .to_string();

    // 2. Replica B replaces the same bundle with fresher v2 in PostgreSQL.
    let v2_body = build_multipart_source_map(
        boundary,
        "checkout-web",
        "2.0.0",
        &[("app.bundle.js.map", VALID_SOURCE_MAP_B)],
    );
    let resp2 = app_b
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", secret)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(v2_body))?,
        )
        .await?;
    assert_eq!(resp2.status(), StatusCode::OK);

    // 3. Replica A MUST return v2 from PostgreSQL, NOT the v1 it took itself!
    let bundles_on_a = replica_a
        .load_release_bundles(&project_str, &service_id, "2.0.0")
        .await?;
    assert_eq!(bundles_on_a.len(), 1);
    assert_eq!(bundles_on_a[0].bundle_path, "app.bundle.js");
    assert_eq!(
        bundles_on_a[0].content, VALID_SOURCE_MAP_B,
        "Replica A served the map it took itself instead of the fresher one in PostgreSQL"
    );

    // 4. A map whose TelemetrySourceMapContent is missing is not served from anywhere else.
    sqlx::query(
        r#"DELETE FROM "TelemetrySourceMapContent"
           WHERE "projectId" = $1 AND "serviceId" = $2::uuid"#,
    )
    .bind(project_id)
    .bind(&service_id)
    .execute(&pool)
    .await?;
    let bundles_without_pg_content = replica_a
        .load_release_bundles(&project_str, &service_id, "2.0.0")
        .await?;
    assert!(
        bundles_without_pg_content.is_empty(),
        "a map without its content must never be served"
    );

    Ok(())
}

#[tokio::test]
async fn pg_dsym_store_replaces_and_loads_symbol_tables_over_http() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = insert_project(&pool, false).await?;
    let project_str = project_id.to_string();

    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    let secret = "dsym-pg-secret";
    key_store.upsert_key(TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        project_str.clone(),
        secret,
    ));

    let state = TelemetryState::postgres(
        key_store,
        Arc::new(MemoryIngestBuffer::new()),
        pool.clone(),
        own_cache(),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    );
    let app = secondary::router(state);

    let debug_id = "11112222-3333-4444-5555-666677778888";
    let symbols_v1 = encode_apple_symbols(0x5000, [(0x1000, "-[AppDelegate start]")]);
    let symbols_v2 = encode_apple_symbols(
        0x5000,
        [
            (0x1000, "-[AppDelegate startV2]"),
            (0x2000, "-[Checkout pay]"),
        ],
    );

    let upload_v1 = json!({
        "appName": "ShopApp",
        "symbolFiles": [{
            "debugId": debug_id,
            "binaryName": "ShopApp",
            "architecture": "arm64",
            "symbols": symbols_v1,
        }]
    });
    let resp1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/dsyms/v1/upload")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(upload_v1.to_string()))?,
        )
        .await?;
    assert_eq!(resp1.status(), StatusCode::OK);
    let j1 = response_json(resp1).await?;
    assert_eq!(j1["dsyms"][0]["symbolCount"], 1);
    let first_id = j1["dsyms"][0]["_id"].as_str().ok_or("missing _id")?;
    assert!(Uuid::parse_str(first_id).is_ok());

    // Re-upload same UUID -> hard-deletes old row and inserts replacement.
    let upload_v2 = json!({
        "appName": "ShopApp",
        "symbolFiles": [{
            "debugId": debug_id,
            "binaryName": "ShopApp",
            "architecture": "arm64",
            "symbols": symbols_v2,
        }]
    });
    let resp2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/dsyms/v1/upload")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(upload_v2.to_string()))?,
        )
        .await?;
    assert_eq!(resp2.status(), StatusCode::OK);
    let j2 = response_json(resp2).await?;
    assert_eq!(j2["dsyms"][0]["symbolCount"], 2);
    assert_ne!(j2["dsyms"][0]["_id"].as_str(), Some(first_id));

    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TelemetryDsym" WHERE "projectId" = $1 AND "debugId" = $2"#,
    )
    .bind(project_id)
    .bind(debug_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, 1);

    let pg_store = PgDsymStore::new(pool);
    let found = pg_store
        .find(&project_str, debug_id)
        .await?
        .ok_or("expected stored dsym")?;
    assert_eq!(found.symbol_count, 2);
    let tables = pg_store
        .find_symbol_tables(&project_str, &[debug_id])
        .await?;
    let tbl = tables.get(debug_id).ok_or("expected symbol table")?;
    let matched = lookup_apple_symbol(tbl, 0x2010).ok_or("expected symbol match")?;
    assert_eq!(matched.name, "-[Checkout pay]");
    assert_eq!(matched.symbol_offset, 0x10);

    Ok(())
}

#[tokio::test]
async fn a_delivery_that_arrives_twice_is_taken_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for cache in each_server_cache().await? {
        take_deliveries_twice(&pool, cache).await?;
    }
    Ok(())
}

async fn take_deliveries_twice(pool: &PgPool, cache: Arc<dyn ServerCache>) -> TestResult {
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let streams = Streams::of(pool, cache.clone(), buffer.clone()).await?;
    for (before, feed) in [Feed::Aws, Feed::Google].into_iter().enumerate() {
        let id = Uuid::new_v4().to_string();
        // ClickHouse cannot take it: the delivery is refused, and is new again at once.
        buffer.set_backpressure(Some(503));
        let refused = streams.send(feed, &id).await?;
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
        buffer.set_backpressure(None);
        for _ in 0..2 {
            let taken = streams.send(feed, &id).await?.status();
            let expected = match feed {
                Feed::Aws => StatusCode::OK,
                Feed::Google => StatusCode::NO_CONTENT,
            };
            assert_eq!(taken, expected);
            let rows = buffer.rows_for_table("LogItemV3").len();
            assert_eq!(rows, before + 1, "{feed:?}");
        }
        let (noted, _) = streams.keys(feed, &id);
        assert!(cache.get(&noted).await?.is_some(), "{noted}");
        cache.delete(&noted).await?;
    }
    Ok(())
}

/// Whoever sends a delivery chooses its id, which the cache keeps for an hour. A text longer than
/// any id of AWS's or Google's is none.
#[tokio::test]
async fn an_overlong_id_of_a_delivery_is_not_kept() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let id = "7".repeat(100_000);
    for cache in each_server_cache().await? {
        let buffer = Arc::new(MemoryIngestBuffer::new());
        let streams = Streams::of(&pool, cache.clone(), buffer.clone()).await?;
        for (feed, answered) in [
            (Feed::Aws, StatusCode::OK),
            (Feed::Google, StatusCode::BAD_REQUEST),
        ] {
            let answer = streams.send(feed, &id).await?;
            let (noted, _) = streams.keys(feed, &id);
            let is_kept = cache.get(&noted).await?.is_some();
            cache.delete(&noted).await?;
            assert!(!is_kept, "{feed:?}");
            assert_eq!(answer.status(), answered, "{feed:?}");
        }
        assert_eq!(buffer.rows_for_table("LogItemV3").len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_delivery_counts_as_taken_once_it_is_stored() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for cache in each_server_cache().await? {
        for feed in [Feed::Aws, Feed::Google] {
            stop_a_delivery_before_it_is_stored(&pool, cache.clone(), feed).await?;
        }
    }
    Ok(())
}

async fn stop_a_delivery_before_it_is_stored(
    pool: &PgPool,
    cache: Arc<dyn ServerCache>,
    feed: Feed,
) -> TestResult {
    let buffer = Arc::new(HeldBuffer::default());
    let streams = Streams::of(pool, cache.clone(), buffer.clone()).await?;
    let rows = || buffer.rows.rows_for_table("LogItemV3").len();
    let id = Uuid::new_v4().to_string();
    let (noted, held) = streams.keys(feed, &id);

    // The first request waits for its write: the same delivery is to come again.
    let turn = buffer.turn.write().await;
    let first = tokio::spawn({
        let (streams, id) = (streams.clone(), id.clone());
        async move { streams.send(feed, &id).await.map(|answer| answer.status()) }
    });
    while buffer.writes.load(Ordering::SeqCst) == 0 {
        assert!(!first.is_finished(), "{feed:?}: answered without a write");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let again = streams.send(feed, &id).await?;
    assert_eq!(again.status(), StatusCode::SERVICE_UNAVAILABLE, "{feed:?}");
    assert!(again.headers().contains_key(header::RETRY_AFTER));

    // It is stopped before anything is stored: the delivery is new again.
    first.abort();
    assert!(first.await.is_err_and(|error| error.is_cancelled()));
    drop(turn);
    assert!(cache.get(&noted).await?.is_none(), "{feed:?}");
    streams.send_until_taken(feed, &id).await?;
    assert_eq!(rows(), 1, "{feed:?}");
    cache.delete(&noted).await?;

    // A server that ended while it stored the delivery holds it for a little longer.
    let left_behind = cache.acquire(&held, Duration::from_secs(1)).await?;
    assert!(left_behind.is_some(), "{feed:?}");
    let refused = streams.send(feed, &id).await?;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    streams.send_until_taken(feed, &id).await?;
    assert_eq!(rows(), 2, "{feed:?}");
    cache.delete(&noted).await?;
    Ok(())
}

/// Keeps what is written to it, but for as long as a test holds `turn`.
#[derive(Default)]
struct HeldBuffer {
    rows: MemoryIngestBuffer,
    turn: RwLock<()>,
    writes: AtomicUsize,
}

#[async_trait]
impl IngestBuffer for HeldBuffer {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        let _turn = self.turn.read().await;
        self.rows.append(record).await
    }

    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        self.rows.read_pending().await
    }

    fn buffered_bytes(&self) -> u64 {
        self.rows.buffered_bytes()
    }
}

#[derive(Clone, Copy, Debug)]
enum Feed {
    Aws,
    Google,
}

/// The streams of a project's AWS and Google Cloud connections, and the server they send to.
#[derive(Clone)]
struct Streams {
    app: axum::Router,
    aws: String,
    google: String,
}

impl Streams {
    async fn of(
        pool: &PgPool,
        cache: Arc<dyn ServerCache>,
        buffer: Arc<dyn IngestBuffer>,
    ) -> TestResult<Self> {
        let project = insert_project(pool, false).await?.to_string();
        let (aws, google) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
        key_store.upsert_cloud_stream(CloudStreamConnection::aws(
            aws.clone(),
            project.clone(),
            "aws-stream-key",
        ));
        key_store.upsert_cloud_stream(CloudStreamConnection::gcp(
            google.clone(),
            project,
            "gcp-aud-key",
            "pubsub-push@proj.iam.gserviceaccount.com",
        ));
        let oidc = Arc::new(BasicJwtOidcVerifier::new());
        oidc.register_token(
            "valid-gcp-jwt",
            OidcClaims {
                audience: "gcp-aud-key".to_string(),
                email: "pubsub-push@proj.iam.gserviceaccount.com".to_string(),
            },
        );
        let state = TelemetryState::postgres(
            key_store,
            buffer,
            pool.clone(),
            cache,
            oidc,
            Arc::new(SheddingController::new()),
        );
        Ok(Self {
            app: secondary::router(state),
            aws,
            google,
        })
    }

    /// Sends the delivery `id`, which holds one line of a log.
    async fn send(&self, feed: Feed, id: &str) -> TestResult<Response> {
        let request = Request::builder()
            .method("POST")
            .header(header::CONTENT_TYPE, "application/json");
        let (request, sent) = match feed {
            Feed::Aws => (
                request
                    .uri("/telemetry/aws-firehose/v1/logs")
                    .header("x-amz-firehose-access-key", "aws-stream-key")
                    .header("x-amz-firehose-request-id", id),
                json!({
                    "requestId": id,
                    "timestamp": 1700000000000i64,
                    "records": [{"data": BASE64_STD.encode(r#"{"message":"hello from firehose"}"#)}]
                }),
            ),
            Feed::Google => (
                request
                    .uri("/telemetry/gcp-pubsub/v1/logs")
                    .header("authorization", "Bearer valid-gcp-jwt"),
                json!({
                    "message": {
                        "data": BASE64_STD.encode(r#"{"textPayload":"hello gcp"}"#),
                        "messageId": id,
                        "attributes": {}
                    },
                    "subscription": "projects/p/subscriptions/s"
                }),
            ),
        };
        let request = request.body(Body::from(sent.to_string()))?;
        Ok(self.app.clone().oneshot(request).await?)
    }

    /// Sends it until it is taken, as AWS and Google do.
    async fn send_until_taken(&self, feed: Feed, id: &str) -> TestResult {
        for _ in 0..200 {
            let status = self.send(feed, id).await?.status();
            if status.is_success() {
                return Ok(());
            }
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{feed:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(format!("{feed:?}: never taken").into())
    }

    /// Where the server's cache says that the delivery is stored, and that it is being stored.
    fn keys(&self, feed: Feed, id: &str) -> (String, String) {
        let (namespace, connection) = match feed {
            Feed::Aws => (DedupNamespace::Firehose, &self.aws),
            Feed::Google => (DedupNamespace::PubSub, &self.google),
        };
        let key = format!("{connection}:{id}");
        (namespace.full_key(&key), namespace.claim_key(&key))
    }
}

#[tokio::test]
async fn pg_secondary_feed_store_persists_all_specialized_feeds() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = insert_project(&pool, false).await?;
    let project_str = project_id.to_string();

    let key_id = Uuid::new_v4().to_string();
    let secret = "feeds-pg-secret-key";
    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    key_store.upsert_key(TelemetryKeyPolicy::server(
        key_id.clone(),
        project_str.clone(),
        secret,
    ));

    let state = TelemetryState::postgres(
        key_store,
        Arc::new(MemoryIngestBuffer::new()),
        pool.clone(),
        own_cache(),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    );
    let app = secondary::router(state);

    // 1. OpenLineage: START + COMPLETE -> DataPipeline + DataPipelineRun!
    let ol_run_id = Uuid::new_v4().to_string();
    let t_start = (Utc::now() - ChronoDuration::seconds(42)).to_rfc3339();
    let t_end = Utc::now().to_rfc3339();
    let ol_events = json!([
        {
            "eventType": "START",
            "eventTime": t_start,
            "run": { "runId": ol_run_id },
            "job": { "namespace": "airflow://prod", "name": "daily_revenue" },
            "inputs": [{ "namespace": "snowflake://wh", "name": "raw.orders" }],
            "outputs": [{ "namespace": "snowflake://wh", "name": "mart.revenue" }]
        },
        {
            "eventType": "COMPLETE",
            "eventTime": t_end,
            "run": { "runId": ol_run_id },
            "job": { "namespace": "airflow://prod", "name": "daily_revenue" },
            "inputs": [{ "namespace": "snowflake://wh", "name": "raw.orders" }],
            "outputs": [{ "namespace": "snowflake://wh", "name": "mart.revenue" }]
        }
    ]);
    let r_ol = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/openlineage/api/v1/lineage")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(ol_events.to_string()))?,
        )
        .await?;
    assert_eq!(r_ol.status(), StatusCode::OK);
    assert_eq!(response_json(r_ol).await?["accepted"], 2);

    let ol_row = sqlx::query(
        r#"SELECT "lastRunState", "runCount", "lastRunDurationInSeconds"
           FROM "DataPipeline"
           WHERE "projectId" = $1 AND "pipelineKey" = 'airflow://prod/daily_revenue'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ol_row
            .try_get::<Option<String>, _>("lastRunState")?
            .as_deref(),
        Some("COMPLETE")
    );
    assert_eq!(ol_row.try_get::<Option<i32>, _>("runCount")?, Some(1));
    assert!(
        ol_row
            .try_get::<Option<i32>, _>("lastRunDurationInSeconds")?
            .unwrap_or(-1)
            >= 40
    );

    // 2. dbt artifacts -> DataPipeline + DataPipelineRun!
    let dbt_body = json!({
        "project": "analytics_dbt",
        "manifest": {
            "metadata": { "project_name": "analytics_dbt" },
            "nodes": {
                "model.analytics.orders": { "unique_id": "model.analytics.orders", "name": "orders", "resource_type": "model" },
                "test.analytics.not_null_orders_id": {
                    "unique_id": "test.analytics.not_null_orders_id",
                    "name": "not_null_orders_id",
                    "resource_type": "test",
                    "attached_node": "model.analytics.orders"
                }
            },
            "sources": { "source.analytics.raw": { "unique_id": "source.analytics.raw", "name": "raw", "resource_type": "source" } }
        },
        "run_results": {
            "metadata": { "invocation_id": Uuid::new_v4().to_string(), "generated_at": t_end },
            "elapsed_time": 12.5,
            "results": [{ "unique_id": "model.analytics.orders", "status": "success" }]
        }
    });
    let r_dbt = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/dbt/v1/artifacts")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(dbt_body.to_string()))?,
        )
        .await?;
    assert_eq!(r_dbt.status(), StatusCode::OK);
    let dbt_json = response_json(r_dbt).await?;
    // `DbtIngestSummary`, as Node answered it.
    assert_eq!(dbt_json["projectName"], "analytics_dbt");
    assert_eq!(dbt_json["tables"], 2);
    assert_eq!(dbt_json["tests"], 1);
    assert_eq!(dbt_json["run"], "COMPLETE");
    assert_eq!(dbt_json["testResults"], 0);
    let dbt_pipeline_state: Option<String> = sqlx::query_scalar(
        r#"SELECT "lastRunState" FROM "DataPipeline" WHERE "projectId" = $1 AND "pipelineKey" = 'dbt/analytics_dbt'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(dbt_pipeline_state.as_deref(), Some("COMPLETE"));

    // 3. Fivetran webhook (HMAC-SHA256 signed) -> DataPipeline + DataPipelineRun!
    let ft_payload = json!({
        "event": "sync_end",
        "connector_id": "conn_pg_1",
        "connector_name": "postgres_prod",
        "destination_group_id": "grp_wh_1",
        "sync_id": "sync-42",
        "data": { "status": "SUCCESSFUL" }
    })
    .to_string();
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())?;
    mac.update(ft_payload.as_bytes());
    let ft_sig = hex::encode(mac.finalize().into_bytes());
    let r_ft = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/telemetry/fivetran/v1/webhook/{key_id}"))
                .header("x-fivetran-signature-256", ft_sig)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(ft_payload))?,
        )
        .await?;
    assert_eq!(r_ft.status(), StatusCode::OK);
    let ft_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataPipeline" WHERE "projectId" = $1 AND "pipelineKey" = 'fivetran://grp_wh_1/postgres_prod'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ft_count, 1);

    // 4. Airbyte webhook -> DataPipeline + DataPipelineRun!
    let ab_payload = json!({
        "data": {
            "workspaceId": "ws-99",
            "connectionName": "stripe_to_snowflake",
            "jobId": "job-77",
            "success": false,
            "errorMessage": "quota exceeded"
        }
    });
    let r_ab = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/telemetry/airbyte/v1/webhook/{secret}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(ab_payload.to_string()))?,
        )
        .await?;
    assert_eq!(r_ab.status(), StatusCode::OK);
    let ab_state: Option<String> = sqlx::query_scalar(
        r#"SELECT "lastRunState" FROM "DataPipeline" WHERE "projectId" = $1 AND "pipelineKey" = 'airbyte://ws-99/stripe_to_snowflake'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ab_state.as_deref(), Some("FAIL"));

    // 5. OpAMP: seed a linux HostCollectorConfig, send AgentToServer -> creates Host + returns remote config!
    sqlx::query(
        r#"INSERT INTO "HostCollectorConfig"
             ("_id", "version", "projectId", "name", "osType", "order", "configYaml", "configHash")
           VALUES ($1, 1, $2, 'Default Linux', 'linux', 1, 'receivers:\n  hostmetrics: {}', 'hash-linux-v1')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let uid_uuid = Uuid::new_v4();
    let mut kv_host = ProtoWriter::new();
    kv_host.write_bytes_field(1, b"host.name");
    let mut any_host = ProtoWriter::new();
    any_host.write_bytes_field(1, b"prod-web-01");
    kv_host.write_bytes_field(2, &any_host.into_bytes());

    let mut kv_os = ProtoWriter::new();
    kv_os.write_bytes_field(1, b"os.type");
    let mut any_os = ProtoWriter::new();
    any_os.write_bytes_field(1, b"linux");
    kv_os.write_bytes_field(2, &any_os.into_bytes());

    // The supervisor reports where it runs as non-identifying attributes (field 2).
    let mut desc = ProtoWriter::new();
    desc.write_bytes_field(2, &kv_host.into_bytes());
    desc.write_bytes_field(2, &kv_os.into_bytes());

    let mut opamp_req = ProtoWriter::new();
    opamp_req.write_bytes_field(1, uid_uuid.as_bytes());
    opamp_req.write_varint_field(2, 1);
    opamp_req.write_bytes_field(3, &desc.into_bytes());

    let r_opamp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/opamp/v1")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/x-protobuf")
                .body(Body::from(opamp_req.into_bytes()))?,
        )
        .await?;
    assert_eq!(r_opamp.status(), StatusCode::OK);
    let opamp_resp_bytes = to_bytes(r_opamp.into_body(), 1024 * 1024).await?;

    // Verify real OpAMP `ServerToAgent` wire tags:
    //   field 1 (wt=2): instance_uid
    //   field 3 (wt=2): remote_config (field 1: AgentConfigMap, field 2: 32-byte raw SHA-256 config_hash)
    //   field 7 (wt=0): capabilities (0x23)
    let mut pr = ProtoReader::new(&opamp_resp_bytes);
    let mut got_uid: Option<Vec<u8>> = None;
    let mut got_remote_cfg: Option<Vec<u8>> = None;
    let mut got_caps: Option<u64> = None;
    while pr.has_remaining() {
        let (field, wt) = pr.read_tag()?;
        match (field, wt) {
            (1, 2) => got_uid = Some(pr.read_bytes()?.to_vec()),
            (3, 2) => got_remote_cfg = Some(pr.read_bytes()?.to_vec()),
            (7, 0) => got_caps = Some(pr.read_varint()?),
            _ => {
                return Err(format!(
                    "unexpected ServerToAgent protobuf tag (field={field}, wt={wt})"
                )
                .into());
            }
        }
    }
    assert_eq!(got_uid.as_deref(), Some(uid_uuid.as_bytes().as_slice()));
    assert_eq!(got_caps, Some(0x23));
    let remote_cfg_bytes = got_remote_cfg.ok_or("expected field 3 remote_config")?;
    let mut rc_reader = ProtoReader::new(&remote_cfg_bytes);
    let mut got_cfg_map: Option<Vec<u8>> = None;
    let mut got_hash: Option<Vec<u8>> = None;
    while rc_reader.has_remaining() {
        let (field, wt) = rc_reader.read_tag()?;
        match (field, wt) {
            (1, 2) => got_cfg_map = Some(rc_reader.read_bytes()?.to_vec()),
            (2, 2) => got_hash = Some(rc_reader.read_bytes()?.to_vec()),
            _ => rc_reader.skip_field(wt)?,
        }
    }
    let cfg_map_bytes = got_cfg_map.ok_or("expected AgentConfigMap in field 1")?;
    assert!(
        cfg_map_bytes
            .windows(b"hostmetrics: {}".len())
            .any(|w| w == b"hostmetrics: {}"),
        "expected seeded HostCollectorConfig YAML inside AgentConfigMap"
    );
    let hash_bytes = got_hash.ok_or("expected config_hash in field 2")?;
    assert_eq!(
        hash_bytes.len(),
        32,
        "AgentRemoteConfig.config_hash must be 32 raw SHA-256 bytes"
    );

    // Also verify fresh-install default config delivery when NO HostCollectorConfig exists for darwin.
    let fresh_uid = Uuid::new_v4();
    let mut kv_mac_host = ProtoWriter::new();
    kv_mac_host.write_bytes_field(1, b"host.name");
    let mut any_mac_host = ProtoWriter::new();
    any_mac_host.write_bytes_field(1, b"dev-mac-01");
    kv_mac_host.write_bytes_field(2, &any_mac_host.into_bytes());
    let mut kv_mac_os = ProtoWriter::new();
    kv_mac_os.write_bytes_field(1, b"os.type");
    let mut any_mac_os = ProtoWriter::new();
    any_mac_os.write_bytes_field(1, b"darwin");
    kv_mac_os.write_bytes_field(2, &any_mac_os.into_bytes());
    let mut mac_desc = ProtoWriter::new();
    mac_desc.write_bytes_field(2, &kv_mac_host.into_bytes());
    mac_desc.write_bytes_field(2, &kv_mac_os.into_bytes());
    let mut mac_req = ProtoWriter::new();
    mac_req.write_bytes_field(1, fresh_uid.as_bytes());
    mac_req.write_varint_field(2, 0);
    mac_req.write_bytes_field(3, &mac_desc.into_bytes());
    let r_mac = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/opamp/v1")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/x-protobuf")
                .body(Body::from(mac_req.into_bytes()))?,
        )
        .await?;
    assert_eq!(r_mac.status(), StatusCode::OK);
    let mac_resp = to_bytes(r_mac.into_body(), 1024 * 1024).await?;
    let mut mac_pr = ProtoReader::new(&mac_resp);
    let mut mac_rc: Option<Vec<u8>> = None;
    let mut mac_caps: Option<u64> = None;
    while mac_pr.has_remaining() {
        let (field, wt) = mac_pr.read_tag()?;
        match (field, wt) {
            (1, 2) => {
                assert_eq!(mac_pr.read_bytes()?, fresh_uid.as_bytes().as_slice());
            }
            (3, 2) => mac_rc = Some(mac_pr.read_bytes()?.to_vec()),
            (7, 0) => mac_caps = Some(mac_pr.read_varint()?),
            _ => mac_pr.skip_field(wt)?,
        }
    }
    assert_eq!(mac_caps, Some(0x23));
    let mac_rc_bytes = mac_rc.ok_or("expected default remote_config on fresh darwin install")?;
    assert!(
        mac_rc_bytes
            .windows(b"default config for macOS hosts".len())
            .any(|w| w == b"default config for macOS hosts"),
        "expected default macOS HostCollectorConfig YAML on install"
    );

    let host_row = sqlx::query(
        r#"SELECT "collectorInstanceUid", "otelCollectorStatus", "osType", "lastSeenAt"
           FROM "Host"
           WHERE "projectId" = $1 AND "hostIdentifier" = 'prod-web-01'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        host_row
            .try_get::<Option<String>, _>("collectorInstanceUid")?
            .as_deref(),
        Some(uid_uuid.to_string().as_str())
    );
    // A poll is not telemetry: the host is "connected" and "seen" once its data arrives
    // (Node's `isRegisteredByCollectorManagement`).
    assert_ne!(
        host_row
            .try_get::<Option<String>, _>("otelCollectorStatus")?
            .as_deref(),
        Some("connected")
    );
    assert!(host_row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("lastSeenAt")?
        .is_none());
    assert_eq!(
        host_row.try_get::<Option<String>, _>("osType")?.as_deref(),
        Some("linux")
    );

    Ok(())
}

/// A device of `project` named `identifier`, with a log session at `status` that somebody asked for.
async fn device_with_session(
    pool: &PgPool,
    project: Uuid,
    identifier: &str,
    status: &str,
) -> Result<Uuid, sqlx::Error> {
    let (host, session) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Host"
             ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "osType")
           VALUES ($1, 1, $2, $3, $1::text, $3, 'android')"#,
    )
    .bind(host)
    .bind(project)
    .bind(identifier)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HostLogSession"
             ("_id", "version", "projectId", "hostId", "status", "durationMinutes",
              "minimumLevel", "createdAt", "expiresAt", "note")
           VALUES ($1, 1, $2, $3, $4, 15, 'debug', '2026-12-24T10:00:00Z',
                   now() + interval '30 minutes', 'Investigate crash')"#,
    )
    .bind(session)
    .bind(project)
    .bind(host)
    .bind(status)
    .execute(pool)
    .await?;
    Ok(session)
}

#[tokio::test]
async fn a_devices_log_session_moves_on_as_the_device_says() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = insert_project(&pool, false).await?;
    let secret = "log-session-secret-key";
    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    key_store.upsert_key(TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        project.to_string(),
        secret,
    ));
    let pages = Arc::new(RecordingRealtimeEmitter::default());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            realtime_emitter: Some(pages.clone()),
            ..PgServiceConfig::default()
        },
    );
    let state = TelemetryState::postgres(
        key_store,
        Arc::new(MemoryIngestBuffer::new()),
        pool.clone(),
        own_cache(),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    )
    .with_feed_store(Arc::new(
        PgSecondaryFeedStore::new(pool.clone())
            .with_database_service(Arc::new(service))
            .with_realtime_emitter(pages.clone()),
    ));
    let app = secondary::router(state);
    // What the agent sends every minute (`LogSessionClient.kt`).
    let exchange = |host: &str, sessions: Value| {
        let body = json!({
            "hostName": host,
            "androidApiLevel": 35,
            "agentVersion": "18.8.0",
            "canSendLogs": true,
            "sessions": sessions,
        });
        let app = app.clone();
        async move {
            let request = Request::builder()
                .method("POST")
                .uri("/telemetry/android-agent/v1/log-sessions")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))?;
            let answer = app.oneshot(request).await?;
            assert_eq!(answer.status(), StatusCode::OK);
            response_json(answer).await
        }
    };
    let told = |status: &str, id: Uuid, expires: &Value| {
        json!({ "sessions": [{
            "id": id,
            "status": status,
            "durationMinutes": 15,
            "minimumLevel": "debug",
            "requestedAt": "2026-12-24T10:00:00.000Z",
            "note": "Investigate crash",
            "expiresAt": expires,
        }] })
    };

    let session = device_with_session(&pool, project, "Küche-Pixel-9", "Requested").await?;
    let theirs = device_with_session(&pool, project, "pixel-8", "Requested").await?;
    // A device nobody asked anything of, or that OneUptime never heard from, has no session.
    assert_eq!(
        exchange("pixel-7", json!([])).await?,
        json!({ "sessions": [] })
    );
    let answer = exchange("KÜCHE-pixel-9 ", json!([])).await?;
    let expires = answer["sessions"][0]["expiresAt"].clone();
    assert_eq!(answer, told("Requested", session, &expires));
    // No status of OneUptime's, and another device's session: neither is believed.
    let answer = exchange(
        "Küche-Pixel-9",
        json!([{ "id": session, "status": "Active" }, { "id": theirs, "status": "Declined" }]),
    )
    .await?;
    assert_eq!(answer, told("Requested", session, &expires));
    assert!(pages.events().is_empty());

    let began = Utc::now();
    let at = |minutes: i64| {
        (began + ChronoDuration::minutes(minutes)).to_rfc3339_opts(SecondsFormat::Millis, true)
    };
    for (status, report) in [
        ("AwaitingApproval", json!({})),
        ("Starting", json!({})),
        (
            "Collecting",
            json!({ "startedAt": at(0), "endsAt": at(600) }),
        ),
        // An older report that arrives late changes nothing.
        ("Collecting", json!({ "status": "AwaitingApproval" })),
    ] {
        let mut sent = json!({ "id": session, "status": status });
        for (key, value) in report.as_object().into_iter().flatten() {
            sent[key] = value.clone();
        }
        let answer = exchange("Küche-Pixel-9", json!([sent])).await?;
        assert_eq!(answer, told(status, session, &expires));
    }
    let row = sqlx::query(r#"SELECT * FROM "HostLogSession" WHERE "_id" = $1"#)
        .bind(session)
        .fetch_one(&pool)
        .await?;
    let moment = |column: &str| row.try_get::<Option<DateTime<Utc>>, _>(column);
    let written =
        |minutes: i64| DateTime::from_timestamp_millis(began.timestamp_millis() + minutes * 60_000);
    assert_eq!(moment("startedAt")?, written(0));
    // No session runs longer than the longest one can be asked for, whatever its device says.
    assert_eq!(moment("endsAt")?, written(241));
    assert_eq!(moment("endedAt")?, None);

    let ended =
        json!([{ "id": session, "status": "Ended", "statusMessage": "Stopped at the device." }]);
    assert_eq!(
        exchange("Küche-Pixel-9", ended).await?,
        json!({ "sessions": [] })
    );
    let row: (String, Option<String>, bool) = sqlx::query_as(
        r#"SELECT "status", "statusMessage", "endedAt" IS NOT NULL
           FROM "HostLogSession" WHERE "_id" = $1"#,
    )
    .bind(session)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (row.0.as_str(), row.1.as_deref(), row.2),
        ("Ended", Some("Stopped at the device."), true)
    );
    // The page that shows the device's sessions was told of each step.
    let events: Vec<(String, String, String)> = pages
        .events()
        .into_iter()
        .map(|event| (event.table_name, event.event_type, event.record_id))
        .collect();
    let step = (
        "HostLogSession".to_string(),
        "update".to_string(),
        session.to_string(),
    );
    assert_eq!(events, vec![step; 4]);

    // One cancelled in OneUptime is told for an hour, so that the device stops, and stays
    // cancelled whatever the device says of it.
    sqlx::query(
        r#"UPDATE "HostLogSession" SET "status" = 'Cancelled', "endedAt" = now() WHERE "_id" = $1"#,
    )
    .bind(theirs)
    .execute(&pool)
    .await?;
    let answer = exchange("pixel-8", json!([{ "id": theirs, "status": "Collecting" }])).await?;
    let expires = answer["sessions"][0]["expiresAt"].clone();
    assert_eq!(answer, told("Cancelled", theirs, &expires));
    sqlx::query(
        r#"UPDATE "HostLogSession" SET "endedAt" = now() - interval '61 minutes' WHERE "_id" = $1"#,
    )
    .bind(theirs)
    .execute(&pool)
    .await?;
    assert_eq!(
        exchange("pixel-8", json!([])).await?,
        json!({ "sessions": [] })
    );

    // A stale session settled during an exchange also announces its realtime update.
    let stale = Uuid::new_v4();
    let pixel8_host: Uuid =
        sqlx::query_scalar(r#"SELECT "hostId" FROM "HostLogSession" WHERE "_id" = $1"#)
            .bind(theirs)
            .fetch_one(&pool)
            .await?;
    sqlx::query(
        r#"INSERT INTO "HostLogSession"
             ("_id", "version", "projectId", "hostId", "status", "durationMinutes",
              "minimumLevel", "createdAt", "expiresAt", "note")
           VALUES ($1, 1, $2, $3, 'Requested', 15, 'debug', '2026-12-24T10:00:00Z',
                   now() - interval '20 minutes', 'Stale request')"#,
    )
    .bind(stale)
    .bind(project)
    .bind(pixel8_host)
    .execute(&pool)
    .await?;
    assert_eq!(
        exchange("pixel-8", json!([])).await?,
        json!({ "sessions": [] })
    );
    let stale_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "HostLogSession" WHERE "_id" = $1"#)
            .bind(stale)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stale_status, "Expired");
    let stale_events: Vec<(String, String, String)> = pages
        .events()
        .into_iter()
        .filter(|event| event.record_id == stale.to_string())
        .map(|event| (event.table_name, event.event_type, event.record_id))
        .collect();
    assert_eq!(
        stale_events,
        vec![(
            "HostLogSession".to_string(),
            "update".to_string(),
            stale.to_string(),
        )]
    );
    Ok(())
}

/// What a pipeline recorded for the first time was handed to: each project and pipeline once.
#[derive(Debug, Default)]
struct FirstSeenRecorder {
    seen: parking_lot::Mutex<Vec<(String, String)>>,
}

#[async_trait::async_trait]
impl DataPipelineFirstSeen for FirstSeenRecorder {
    async fn first_seen(&self, project_id: &str, pipeline_id: &str) {
        self.seen
            .lock()
            .push((project_id.to_string(), pipeline_id.to_string()));
    }
}

#[tokio::test]
async fn a_pipeline_seen_for_the_first_time_is_handed_to_its_project_s_owner_rules() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let project_id = insert_project(&pool, false).await?;
    let project_str = project_id.to_string();
    let secret = "first-seen-secret-key";
    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    key_store.upsert_key(TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        project_str.clone(),
        secret,
    ));
    let recorder = Arc::new(FirstSeenRecorder::default());
    let state = TelemetryState::postgres(
        key_store,
        Arc::new(MemoryIngestBuffer::new()),
        pool.clone(),
        own_cache(),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    )
    .with_feed_store(Arc::new(
        PgSecondaryFeedStore::new(pool.clone())
            .with_data_pipeline_first_seen(Arc::clone(&recorder) as Arc<dyn DataPipelineFirstSeen>),
    ));
    let app = secondary::router(state);
    let event = |state: &str| {
        json!([{
            "eventType": state,
            "eventTime": Utc::now().to_rfc3339(),
            "run": { "runId": "run-1" },
            "job": { "namespace": "airflow://prod", "name": "daily_orders" },
        }])
    };
    let told = ou_db_pg::testing::ToldWorkflows::install(&pool);
    // A START, then a COMPLETE of the same run: one pipeline, recorded once.
    for state in ["START", "COMPLETE"] {
        let answer = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/telemetry/openlineage/api/v1/lineage")
                    .header("x-oneuptime-token", secret)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(event(state).to_string()))?,
            )
            .await?;
        assert_eq!(answer.status(), StatusCode::OK);
    }
    let pipeline: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataPipeline" WHERE "projectId" = $1 AND "pipelineKey" = 'airflow://prod/daily_orders'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let mut seen = Vec::new();
    for _ in 0..100 {
        seen = recorder.seen.lock().clone();
        if !seen.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(seen, vec![(project_str, pipeline.to_string())]);
    // Should whoever it is handed to not get to the rules, a job applies them.
    let jobs: Vec<String> = sqlx::query_scalar(
        r#"SELECT "payload"->'data'->>'recordId' FROM "ou_jobs" WHERE "payload"->>'jobName' = $1"#,
    )
    .bind(ou_model_hooks::resource_rules::APPLY_RULES_JOB)
    .fetch_all(&pool)
    .await?;
    assert_eq!(jobs, [pipeline.to_string()]);
    // The workflows that wait for a new pipeline started on it once.
    assert_eq!(told.created("DataPipeline"), [pipeline.to_string()]);
    Ok(())
}

/// A Data Observability store with its collection target, and its tables (schema, name,
/// description).
pub(crate) async fn insert_watched_store(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    kind: &str,
    target: Value,
    tables: &[(&str, &str, Option<&str>)],
) -> Result<Vec<Uuid>, sqlx::Error> {
    let store_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                    "tableHealthTarget")
           VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
    )
    .bind(store_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("manual:{}", store_id.simple()))
    .bind(kind)
    .bind(target)
    .execute(pool)
    .await?;
    let mut ids = Vec::new();
    for (schema, table, description) in tables {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName",
                                        "assetKey", "schemaName", "name", "description", "isDropped")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, false)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(store_id)
        .bind(name)
        .bind(format!("{schema}.{table}"))
        .bind(schema)
        .bind(table)
        .bind(description)
        .execute(pool)
        .await?;
        ids.push(id);
    }
    Ok(ids)
}

/// A table's `dbtNode` and description.
async fn dbt_node_of(pool: &PgPool, asset: Uuid) -> Result<(Value, Option<String>), sqlx::Error> {
    let row = sqlx::query(r#"SELECT "dbtNode", "description" FROM "DataAsset" WHERE "_id" = $1"#)
        .bind(asset)
        .fetch_one(pool)
        .await?;
    Ok((
        row.try_get::<Option<Value>, _>("dbtNode")?
            .unwrap_or(Value::Null),
        row.try_get("description")?,
    ))
}

#[tokio::test]
async fn dbt_and_openlineage_reach_the_watched_table_of_the_store_they_name() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = insert_project(&pool, false).await?;
    let project_str = project_id.to_string();
    let secret = "dbt-matching-secret";
    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    key_store.upsert_key(TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        project_str.clone(),
        secret,
    ));
    let app = secondary::router(TelemetryState::postgres(
        key_store,
        Arc::new(MemoryIngestBuffer::new()),
        pool.clone(),
        own_cache(),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    ));

    // Production's warehouse, then staging's shop: each holds `public.orders`.
    let production = insert_watched_store(
        &pool,
        project_id,
        "Production warehouse",
        "PostgreSQL",
        json!({ "databaseName": "analytics", "host": "prod-db", "port": 5432 }),
        &[
            ("public", "orders", None),
            ("public", "customers", Some("Written by a person.")),
            ("raw", "orders_raw", None),
        ],
    )
    .await?;
    let staging = insert_watched_store(
        &pool,
        project_id,
        "Staging shop",
        "PostgreSQL",
        json!({ "databaseName": "shop", "host": "staging-db" }),
        &[("public", "orders", None), ("public", "customers", None)],
    )
    .await?;
    let (prod_orders, prod_customers, prod_raw) = (production[0], production[1], production[2]);
    let (staging_orders, staging_customers) = (staging[0], staging[1]);

    let invocation = Uuid::new_v4().to_string();
    let ago = |seconds| {
        let at = Utc::now() - ChronoDuration::seconds(seconds);
        at.to_rfc3339_opts(SecondsFormat::Millis, true)
    };
    let (compiled, executed) = (ago(63), ago(62));
    let upload = json!({
        "manifest": {
            "metadata": { "project_name": "analytics_dbt", "adapter_type": "Postgres" },
            "nodes": {
                "model.analytics_dbt.orders": {
                    "unique_id": "model.analytics_dbt.orders",
                    "resource_type": "model",
                    "name": "orders",
                    "database": "analytics",
                    "schema": "public",
                    "alias": "orders",
                    "description": "One row per order.",
                    "tags": ["finance", "daily", "finance"],
                    "meta": { "owner": "data-team@example.com" },
                    "config": { "materialized": "incremental" },
                    "package_name": "analytics_dbt",
                    "original_file_path": "models/orders.sql",
                    "depends_on": { "nodes": ["source.analytics_dbt.raw.raw_orders"] }
                },
                "model.analytics_dbt.customers": {
                    "unique_id": "model.analytics_dbt.customers",
                    "resource_type": "model",
                    "name": "customers",
                    "database": "analytics",
                    "schema": "public",
                    "description": "dbt's words.",
                    "config": { "materialized": "table", "meta": { "owner": "crm-team" } }
                }
            },
            "sources": {
                "source.analytics_dbt.raw.raw_orders": {
                    "unique_id": "source.analytics_dbt.raw.raw_orders",
                    "resource_type": "source",
                    "name": "raw_orders",
                    "identifier": "orders_raw",
                    "database": "analytics",
                    "schema": "raw"
                }
            }
        },
        "run_results": {
            "metadata": { "invocation_id": invocation, "generated_at": (Utc::now() - ChronoDuration::minutes(1)).to_rfc3339() },
            "elapsed_time": 12.5,
            "results": [{
                "unique_id": "model.analytics_dbt.orders",
                "status": "success",
                "execution_time": 3,
                "message": "INSERT 0 42",
                "timing": [
                    { "name": "compile", "completed_at": compiled },
                    { "name": "execute", "completed_at": executed }
                ]
            }]
        }
    });
    let answer = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/dbt/v1/artifacts")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(upload.to_string()))?,
        )
        .await?;
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(response_json(answer).await?["matchedTables"], 3);

    // The tables of the database dbt names: production's, never staging's of the same name.
    let (orders_node, orders_description) = dbt_node_of(&pool, prod_orders).await?;
    assert_eq!(dbt_node_of(&pool, staging_orders).await?.0, Value::Null);
    assert_eq!(dbt_node_of(&pool, staging_customers).await?.0, Value::Null);
    // How the model is built, its tags, its owner and how its last build went.
    let read_at = orders_node["readAt"].clone();
    assert!(read_at.as_str().is_some_and(|at| at.ends_with('Z')));
    assert_eq!(
        orders_node,
        json!({
            "uniqueId": "model.analytics_dbt.orders",
            "resourceType": "model",
            "projectName": "analytics_dbt",
            "packageName": "analytics_dbt",
            "materialized": "incremental",
            "path": "models/orders.sql",
            "tags": ["finance", "daily"],
            "owner": "data-team@example.com",
            "readAt": read_at,
            "lastRun": {
                "status": "success",
                "completedAt": executed,
                "executionTimeInSeconds": 3,
                "message": "INSERT 0 42"
            }
        })
    );
    // dbt's description fills an empty one; a person's stands.
    assert_eq!(orders_description.as_deref(), Some("One row per order."));
    let (customers_node, customers_description) = dbt_node_of(&pool, prod_customers).await?;
    assert_eq!(
        customers_description.as_deref(),
        Some("Written by a person.")
    );
    assert_eq!(customers_node["owner"], "crm-team");
    assert_eq!(customers_node["materialized"], "table");
    assert_eq!(customers_node["tags"], json!([]));
    assert_eq!(customers_node["lastRun"], Value::Null);
    let (raw_node, _) = dbt_node_of(&pool, prod_raw).await?;
    assert_eq!(raw_node["resourceType"], "source");
    // The model's lineage: built from its source.
    let edge: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "projectId" = $1 AND "downstreamDataAssetId" = $2
             AND "upstreamDataAssetId" IS NOT NULL"#,
    )
    .bind(project_id)
    .bind(prod_orders)
    .fetch_optional(&pool)
    .await?;
    assert_eq!(edge, Some(prod_raw));

    // An OpenLineage job writing staging's orders from a topic of the same name.
    let events = json!([{
        "eventType": "COMPLETE",
        "eventTime": Utc::now().to_rfc3339(),
        "run": { "runId": Uuid::new_v4().to_string() },
        "job": { "namespace": "airflow://prod", "name": "load_orders" },
        "inputs": [{ "namespace": "kafka://broker:9092", "name": "orders" }],
        "outputs": [{ "namespace": "postgres://Staging-DB:5432", "name": "shop.public.orders" }]
    }]);
    let answer = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/openlineage/api/v1/lineage")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(events.to_string()))?,
        )
        .await?;
    assert_eq!(answer.status(), StatusCode::OK);
    let edges = sqlx::query(
        r#"SELECT edge."upstreamDataAssetId" AS upstream, edge."downstreamDataAssetId" AS downstream
           FROM "DataAssetLineage" edge
           JOIN "DataPipeline" pipeline ON pipeline."_id" = edge."dataPipelineId"
           WHERE edge."projectId" = $1 AND pipeline."pipelineKey" = 'airflow://prod/load_orders'"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    let edges: Vec<(Option<Uuid>, Uuid)> = edges
        .iter()
        .map(|row| Ok((row.try_get("upstream")?, row.try_get("downstream")?)))
        .collect::<Result<_, sqlx::Error>>()?;
    // The host the dataset names picks staging's table; a topic is no watched table.
    assert_eq!(edges, vec![(None, staging_orders)]);
    Ok(())
}

/// Parity regression: HTTP OpenLineage / dbt / Fivetran / Airbyte pipeline ingest
/// learns schedule (`expectedRunIntervalInSeconds`, `typicalRunDurationInSeconds`,
/// `lateAt`), persists `scheduledAt` / `attemptNumber` / `traceId`, clears
/// circuit-breaker stops only for runs starting after the stop, and writes
/// `oneuptime.data.pipeline.*` metric rows to `MetricItemV3`.
#[tokio::test]
async fn pipeline_feeds_learn_schedules_clear_circuit_breaker_and_emit_metrics() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = insert_project(&pool, false).await?;
    let project_str = project_id.to_string();
    let key_id = Uuid::new_v4().to_string();
    let secret = "pipeline-parity-secret";
    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    key_store.upsert_key(TelemetryKeyPolicy::server(
        key_id.clone(),
        project_str.clone(),
        secret,
    ));
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let app = secondary::router(TelemetryState::postgres(
        key_store,
        Arc::clone(&buffer) as Arc<dyn ou_db_ch::wal::IngestBuffer>,
        pool.clone(),
        own_cache(),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    ));

    // Seed a watched table in schema `salesforce_raw` for Fivetran schema-table matching.
    let ft_tables = insert_watched_store(
        &pool,
        project_id,
        "Warehouse",
        "PostgreSQL",
        json!({ "databaseName": "dw", "host": "dw-host" }),
        &[("salesforce_raw", "accounts", None)],
    )
    .await?;
    let sf_accounts = ft_tables[0];

    // 1. Send 5 hourly OpenLineage runs (each lasting 120s). Put COMPLETE before START in the
    //    first batch to verify chronological sorting, plus nominalTime, airflow try_number, traceId.
    let base = Utc::now() - ChronoDuration::hours(6);
    for i in 0..5_i64 {
        let start = base + ChronoDuration::hours(i);
        let end = start + ChronoDuration::seconds(120);
        let sched = start - ChronoDuration::minutes(2);
        let run_id = Uuid::new_v4().to_string();
        let trace_id = format!("trace-hourly-{i}");
        let payload = json!([
            {
                "eventType": "COMPLETE",
                "eventTime": end.to_rfc3339(),
                "run": {
                    "runId": run_id,
                    "facets": {
                        "nominalTime": { "nominalStartTime": sched.to_rfc3339() },
                        "airflow": { "taskInstance": { "try_number": i + 1 } },
                        "trace": { "traceId": trace_id }
                    }
                },
                "job": { "namespace": "airflow://prod", "name": "hourly_ledger" }
            },
            {
                "eventType": "START",
                "eventTime": start.to_rfc3339(),
                "run": {
                    "runId": run_id,
                    "facets": {
                        "nominalTime": { "nominalStartTime": sched.to_rfc3339() }
                    }
                },
                "job": { "namespace": "airflow://prod", "name": "hourly_ledger" }
            }
        ]);
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/telemetry/openlineage/api/v1/lineage")
                    .header("x-oneuptime-token", secret)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(payload.to_string()))?,
            )
            .await?;
        assert_eq!(res.status(), StatusCode::OK);
    }

    // Verify learned schedule + run facets on DataPipeline and DataPipelineRun.
    let pipe_row = sqlx::query(
        r#"SELECT "_id", "runCount", "expectedRunIntervalInSeconds",
                  "typicalRunDurationInSeconds", "lateAt", "lastRunStartedAt"
           FROM "DataPipeline"
           WHERE "projectId" = $1 AND "pipelineKey" = 'airflow://prod/hourly_ledger'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let pipeline_id: Uuid = pipe_row.try_get("_id")?;
    assert_eq!(pipe_row.try_get::<Option<i32>, _>("runCount")?, Some(5));
    assert_eq!(
        pipe_row.try_get::<Option<i32>, _>("expectedRunIntervalInSeconds")?,
        Some(3600)
    );
    assert_eq!(
        pipe_row.try_get::<Option<i32>, _>("typicalRunDurationInSeconds")?,
        Some(120)
    );
    let last_start: DateTime<Utc> = pipe_row
        .try_get::<Option<DateTime<Utc>>, _>("lastRunStartedAt")?
        .ok_or("missing lastRunStartedAt")?;
    let late_at: DateTime<Utc> = pipe_row
        .try_get::<Option<DateTime<Utc>>, _>("lateAt")?
        .ok_or("missing lateAt")?;
    // 3600s interval + 25% slack (900s = 15m minimum) = 4500s.
    assert_eq!((late_at - last_start).num_seconds(), 4500);

    let last_run = sqlx::query(
        r#"SELECT "scheduledAt", "attemptNumber", "traceId", "durationInSeconds"
           FROM "DataPipelineRun"
           WHERE "dataPipelineId" = $1
           ORDER BY "startedAt" DESC LIMIT 1"#,
    )
    .bind(pipeline_id)
    .fetch_one(&pool)
    .await?;
    assert!(last_run
        .try_get::<Option<DateTime<Utc>>, _>("scheduledAt")?
        .is_some());
    assert_eq!(
        last_run.try_get::<Option<i32>, _>("attemptNumber")?,
        Some(5)
    );
    assert_eq!(
        last_run.try_get::<Option<String>, _>("traceId")?.as_deref(),
        Some("trace-hourly-4")
    );
    assert_eq!(
        last_run.try_get::<Option<i32>, _>("durationInSeconds")?,
        Some(120)
    );

    // 2. Arm a circuit-breaker stop on the pipeline at T_stop.
    let stop_at = base + ChronoDuration::hours(5) - ChronoDuration::minutes(10);
    sqlx::query(
        r#"UPDATE "DataPipeline"
           SET "circuitBreakerStoppedAt" = $2,
               "circuitBreakerReasons" = '[{"reason":"upstream late"}]'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(pipeline_id)
    .bind(stop_at)
    .execute(&pool)
    .await?;

    // A late event for a run started BEFORE the stop must NOT clear the circuit breaker.
    let pre_stop_start = stop_at - ChronoDuration::minutes(5);
    let pre_stop_payload = json!([{
        "eventType": "START",
        "eventTime": pre_stop_start.to_rfc3339(),
        "run": { "runId": Uuid::new_v4().to_string() },
        "job": { "namespace": "airflow://prod", "name": "hourly_ledger" }
    }]);
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/openlineage/api/v1/lineage")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(pre_stop_payload.to_string()))?,
        )
        .await?;
    assert_eq!(res.status(), StatusCode::OK);
    let cb_after_pre: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "circuitBreakerStoppedAt" FROM "DataPipeline" WHERE "_id" = $1"#,
    )
    .bind(pipeline_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        cb_after_pre.is_some(),
        "pre-stop run must keep circuitBreakerStoppedAt"
    );

    // 3. A 6th run started AFTER the stop (lasting 240s = 2.0x typical 120s) clears the
    //    circuit breaker and emits run_failed=0, run_duration=240, run_duration_ratio=2.
    let before_metrics = buffer.rows_for_table("MetricItemV3").len();
    let run6_start = base + ChronoDuration::hours(5);
    let run6_end = run6_start + ChronoDuration::seconds(240);
    let run6_id = Uuid::new_v4().to_string();
    let run6_payload = json!([
        {
            "eventType": "START",
            "eventTime": run6_start.to_rfc3339(),
            "run": { "runId": run6_id },
            "job": { "namespace": "airflow://prod", "name": "hourly_ledger" }
        },
        {
            "eventType": "COMPLETE",
            "eventTime": run6_end.to_rfc3339(),
            "run": { "runId": run6_id },
            "job": { "namespace": "airflow://prod", "name": "hourly_ledger" }
        }
    ]);
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/openlineage/api/v1/lineage")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(run6_payload.to_string()))?,
        )
        .await?;
    assert_eq!(res.status(), StatusCode::OK);

    let cb_row = sqlx::query(
        r#"SELECT "circuitBreakerStoppedAt", "circuitBreakerReasons"
           FROM "DataPipeline" WHERE "_id" = $1"#,
    )
    .bind(pipeline_id)
    .fetch_one(&pool)
    .await?;
    assert!(cb_row
        .try_get::<Option<DateTime<Utc>>, _>("circuitBreakerStoppedAt")?
        .is_none());
    assert!(cb_row
        .try_get::<Option<Value>, _>("circuitBreakerReasons")?
        .is_none());

    let run6_metrics: Vec<Value> = buffer.rows_for_table("MetricItemV3")[before_metrics..].to_vec();
    let metric_val = |name: &str| {
        run6_metrics
            .iter()
            .find(|r| r["name"] == name)
            .and_then(|r| r["value"].as_f64())
    };
    assert_eq!(metric_val("oneuptime.data.pipeline.run_failed"), Some(0.0));
    assert_eq!(
        metric_val("oneuptime.data.pipeline.run_duration"),
        Some(240.0)
    );
    assert_eq!(
        metric_val("oneuptime.data.pipeline.run_duration_ratio"),
        Some(2.0)
    );
    assert!(run6_metrics
        .iter()
        .all(|r| r["primaryEntityType"] == "DataPipeline"
            && r["attributes"]["oneuptime.data.pipeline.name"] == "hourly_ledger"));

    // 4. Fivetran RESCHEDULED sync: emits run_failed=0 only (no run_duration) and matches
    //    schema tables into DataAssetLineage.
    let before_ft = buffer.rows_for_table("MetricItemV3").len();
    let ft_body = json!({
        "event": "sync_end",
        "connector_id": "sf_conn_1",
        "connector_name": "salesforce_raw",
        "destination_group_id": "grp_dw",
        "sync_id": "sync-resched-1",
        "created": Utc::now().to_rfc3339(),
        "data": { "status": "RESCHEDULED", "reason": "API quota hit" }
    })
    .to_string();
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())?;
    mac.update(ft_body.as_bytes());
    let ft_sig = hex::encode(mac.finalize().into_bytes());
    let r_ft = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/telemetry/fivetran/v1/webhook/{key_id}"))
                .header("x-fivetran-signature-256", ft_sig)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(ft_body))?,
        )
        .await?;
    assert_eq!(r_ft.status(), StatusCode::OK);
    let ft_metrics = &buffer.rows_for_table("MetricItemV3")[before_ft..];
    assert_eq!(ft_metrics.len(), 1);
    assert_eq!(ft_metrics[0]["name"], "oneuptime.data.pipeline.run_failed");
    assert_eq!(ft_metrics[0]["value"], json!(0));
    let ft_edge: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "downstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "projectId" = $1 AND "downstreamDataAssetId" = $2 AND "upstreamDataAssetId" IS NULL"#,
    )
    .bind(project_id)
    .bind(sf_accounts)
    .fetch_optional(&pool)
    .await?;
    assert_eq!(ft_edge, Some(sf_accounts));

    // 5. Airbyte failure with `durationInSeconds` (no `startedAt`) + errorType/errorOrigin:
    //    computes 90s duration and emits run_failed=1 + run_duration=90.
    let before_ab = buffer.rows_for_table("MetricItemV3").len();
    let ab_body = json!({
        "data": {
            "workspace": { "id": "ws-ab" },
            "connection": { "id": "conn-ab", "name": "hubspot_sync" },
            "jobId": "404",
            "finishedAt": Utc::now().to_rfc3339(),
            "durationInSeconds": 90,
            "success": false,
            "errorMessage": "rate limited",
            "errorType": "transient_error",
            "errorOrigin": "source"
        }
    });
    let r_ab = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/telemetry/airbyte/v1/webhook/{secret}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(ab_body.to_string()))?,
        )
        .await?;
    assert_eq!(r_ab.status(), StatusCode::OK);
    let ab_metrics = &buffer.rows_for_table("MetricItemV3")[before_ab..];
    assert_eq!(ab_metrics.len(), 2);
    assert!(ab_metrics
        .iter()
        .any(|r| r["name"] == "oneuptime.data.pipeline.run_failed" && r["value"] == json!(1)));
    assert!(ab_metrics
        .iter()
        .any(|r| r["name"] == "oneuptime.data.pipeline.run_duration" && r["value"] == json!(90)));
    let ab_err: Option<String> = sqlx::query_scalar(
        r#"SELECT "lastErrorMessage" FROM "DataPipeline"
           WHERE "projectId" = $1 AND "pipelineKey" = 'airbyte://ws-ab/hubspot_sync'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ab_err.as_deref(),
        Some("rate limited (transient_error, source)")
    );

    // 6. dbt artifacts matched against watched catalog tables: writes DataAsset metadata &
    //    lineage, creates DataQualityCheck + DataQualityCheckResult (fail then pass), and
    //    emits dbt test metrics.
    let dbt_tables = insert_watched_store(
        &pool,
        project_id,
        "DbtWarehouse",
        "PostgreSQL",
        json!({ "databaseName": "analytics_dw", "host": "dw-dbt" }),
        &[
            ("public", "raw_orders", None),
            ("public", "fct_orders", Some("human description")),
        ],
    )
    .await?;
    let raw_orders_id = dbt_tables[0];
    let fct_orders_id = dbt_tables[1];

    let before_dbt = buffer.rows_for_table("MetricItemV3").len();
    let dbt_manifest = json!({
        "metadata": { "project_name": "shop_dbt", "adapter_type": "postgres" },
        "sources": {
            "source.shop.raw.raw_orders": {
                "unique_id": "source.shop.raw.raw_orders",
                "resource_type": "source",
                "name": "raw_orders",
                "database": "analytics_dw",
                "schema": "public",
                "identifier": "raw_orders",
                "description": "Raw orders source"
            }
        },
        "nodes": {
            "model.shop.fct_orders": {
                "unique_id": "model.shop.fct_orders",
                "resource_type": "model",
                "name": "fct_orders",
                "database": "analytics_dw",
                "schema": "public",
                "alias": "fct_orders",
                "description": "dbt description should not overwrite human description",
                "depends_on": { "nodes": ["source.shop.raw.raw_orders"] },
                "tags": ["finance"]
            },
            "test.shop.not_null_fct_orders_id": {
                "unique_id": "test.shop.not_null_fct_orders_id",
                "resource_type": "test",
                "name": "not_null_fct_orders_id",
                "column_name": "id",
                "attached_node": "model.shop.fct_orders",
                "depends_on": { "nodes": ["model.shop.fct_orders"] },
                "test_metadata": { "name": "not_null" }
            }
        }
    });
    let fail_upload = json!({
        "project": "shop_dbt",
        "manifest": dbt_manifest,
        "run_results": {
            "metadata": { "invocation_id": Uuid::new_v4().to_string(), "generated_at": Utc::now().to_rfc3339() },
            "elapsed_time": 4.2,
            "results": [
                { "unique_id": "model.shop.fct_orders", "status": "success", "execution_time": 2.0 },
                {
                    "unique_id": "test.shop.not_null_fct_orders_id",
                    "status": "fail",
                    "failures": 3,
                    "execution_time": 0.4,
                    "message": "Got 3 results, configured to fail if != 0"
                }
            ]
        }
    });
    let told = ou_db_pg::testing::ToldWorkflows::install(&pool);
    let r_dbt_fail = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/dbt/v1/artifacts")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(fail_upload.to_string()))?,
        )
        .await?;
    assert_eq!(r_dbt_fail.status(), StatusCode::OK);
    let fail_summary = response_json(r_dbt_fail).await?;
    assert_eq!(fail_summary["tables"], 2);
    assert_eq!(fail_summary["tests"], 1);
    assert_eq!(fail_summary["testResults"], 1);

    // Second upload updates existing DataQualityCheck to Passed.
    let pass_upload = json!({
        "project": "shop_dbt",
        "manifest": dbt_manifest,
        "run_results": {
            "metadata": { "invocation_id": Uuid::new_v4().to_string(), "generated_at": Utc::now().to_rfc3339() },
            "elapsed_time": 3.1,
            "results": [
                { "unique_id": "model.shop.fct_orders", "status": "success", "execution_time": 1.5 },
                { "unique_id": "test.shop.not_null_fct_orders_id", "status": "pass", "failures": 0, "execution_time": 0.2 }
            ]
        }
    });
    let r_dbt_pass = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/dbt/v1/artifacts")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(pass_upload.to_string()))?,
        )
        .await?;
    assert_eq!(r_dbt_pass.status(), StatusCode::OK);

    // Verify lineage edge raw_orders -> fct_orders, preserved human description, and 2 check results.
    let dbt_edge: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "projectId" = $1 AND "downstreamDataAssetId" = $2 AND "upstreamDataAssetId" = $3"#,
    )
    .bind(project_id)
    .bind(fct_orders_id)
    .bind(raw_orders_id)
    .fetch_optional(&pool)
    .await?;
    assert_eq!(dbt_edge, Some(raw_orders_id));

    let kept_desc: Option<String> =
        sqlx::query_scalar(r#"SELECT "description" FROM "DataAsset" WHERE "_id" = $1"#)
            .bind(fct_orders_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept_desc.as_deref(), Some("human description"));

    let check_status: Option<String> = sqlx::query_scalar(
        r#"SELECT "lastRunStatus" FROM "DataCheck" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(&pool)
    .await?;
    assert_eq!(check_status.as_deref(), Some("Passed"));
    assert!(buffer.rows_for_table("MetricItemV3").len() > before_dbt);
    // The workflows that wait for the check are told that it fails, and that it passes again.
    let news: Vec<Value> = (told.news("DataCheck").into_iter())
        .map(|(_, changed)| changed)
        .collect();
    assert_eq!(
        news,
        [
            json!({ "health": "Failing", "healthRank": 0 }),
            json!({ "health": "Passing", "healthRank": 2 })
        ]
    );

    // No metric is made of the results of an older history, as it would be one of now.
    let stored = buffer.rows_for_table("MetricItemV3").len();
    let mut old_upload = pass_upload;
    old_upload["run_results"]["metadata"] = json!({
        "invocation_id": Uuid::new_v4().to_string(),
        "generated_at": (Utc::now() - ChronoDuration::days(401)).to_rfc3339(),
    });
    let request = Request::builder()
        .method("POST")
        .uri("/telemetry/dbt/v1/artifacts")
        .header("x-oneuptime-token", secret)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(old_upload.to_string()))?;
    let answer = app.clone().oneshot(request).await?;
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), stored);
    Ok(())
}

#[tokio::test]
async fn sentry_envelope_live_pg_writes_traces_logs_and_telemetry_exceptions() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = insert_project(&pool, false).await?;
    let project_str = project_id.to_string();

    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    let mut pol = TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        project_str.clone(),
        "sentry-pg-secret",
    );
    pol.pinned_service_name = Some("sentry-pinned-svc".to_string());
    key_store.upsert_key(pol);

    let buffer = Arc::new(MemoryIngestBuffer::new());
    let state = TelemetryState::postgres(
        key_store,
        buffer.clone(),
        pool.clone(),
        own_cache(),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    );
    let app = ou_ingest::compatible::router(state);

    let tx_item = json!({
        "type": "transaction",
        "event_id": "11111111111111111111111111111111",
        "transaction": "GET /checkout",
        "start_timestamp": 1_700_000_000.0,
        "timestamp": 1_700_000_001.5,
        "contexts": {
            "trace": {
                "trace_id": "22222222222222222222222222222222",
                "span_id": "3333333333333333",
                "status": "internal_error"
            }
        },
        "exception": {
            "values": [{
                "type": "CheckoutError",
                "value": "payment declined",
                "stacktrace": {
                    "frames": [{ "filename": "checkout.ts", "function": "charge", "lineno": 42 }]
                }
            }]
        }
    });
    let err_event = json!({
        "event_id": "44444444444444444444444444444444",
        "level": "error",
        "timestamp": 1_700_000_002.0,
        "message": "Unhandled database error",
        "exception": {
            "values": [{
                "type": "PgTimeout",
                "value": "statement timed out",
                "stacktrace": {
                    "frames": [{ "filename": "db.ts", "function": "query", "lineno": 19 }]
                }
            }]
        }
    });
    let log_item = json!({
        "items": [{
            "timestamp": 1_700_000_003.0,
            "level": "error",
            "body": "sentry structured log",
            "attributes": { "env": { "value": "prod" } }
        }]
    });
    let envelope = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
        json!({"event_id": "11111111111111111111111111111111", "dsn": "https://sentry-pg-secret@o1.ingest.sentry.io/1"}),
        json!({"type": "transaction"}),
        tx_item,
        json!({"type": "event"}),
        err_event,
        json!({"type": "log"}),
        log_item,
    );

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/sentry/api/1/envelope/")
                .header(
                    "x-sentry-auth",
                    "Sentry sentry_version=7, sentry_key=sentry-pg-secret",
                )
                .header(header::CONTENT_TYPE, "application/x-sentry-envelope")
                .body(Body::from(envelope))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!buffer.rows_for_table("SpanItemV3").is_empty());
    assert!(!buffer.rows_for_table("LogItemV3").is_empty());
    assert!(!buffer.rows_for_table("ExceptionItemV3").is_empty());

    let exc_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::BIGINT FROM "TelemetryException" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(exc_count >= 1);
    Ok(())
}
