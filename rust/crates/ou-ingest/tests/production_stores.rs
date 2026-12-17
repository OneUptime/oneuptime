//! Live PostgreSQL + Valkey + `ou-blob` integration tests for `ou-ingest`
//! production stores (`PgSourceMapsStore`, `PgDsymStore`, `PgAnalyticsAppStore`,
//! `ValkeyDedupStore`, and `PgSecondaryFeedStore`).

use axum::body::{to_bytes, Body, Bytes};
use axum::http::{header, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use fred::prelude::{Builder, ClientLike, Config, KeysInterface};
use hmac::{Hmac, Mac};
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_ingest::auth::{
    BasicJwtOidcVerifier, CloudStreamConnection, InMemoryTelemetryKeyStore, MemoryIngestBuffer,
    OidcClaims, SheddingController, TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::dsym::{encode_apple_symbols, lookup_apple_symbol, DsymStoreBackend, PgDsymStore};
use ou_ingest::replay_policy::kill_key;
use ou_ingest::secondary;
use ou_ingest::secondary_stores::{
    DedupNamespace, ValkeyDedupStore, PRODUCT_ANALYTICS_BATCH_KEY_PREFIX,
};
use ou_ingest::source_maps::{
    self, source_map_blob_key, source_map_content_blob_key, SourceMapState,
    DEFAULT_MAX_MAPS_PER_RELEASE,
};
use ou_ingest::wire::{ProtoReader, ProtoWriter};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;
type HmacSha256 = Hmac<Sha256>;

const VALID_SOURCE_MAP_A: &str =
    r#"{"version":3,"sources":["src/app.ts"],"names":["run"],"mappings":"AAAA"}"#;
const VALID_SOURCE_MAP_B: &str =
    r#"{"version":3,"sources":["src/other.ts"],"names":["go"],"mappings":"AACA"}"#;

async fn insert_project(pool: &PgPool, allow_replay: bool) -> Result<Uuid, sqlx::Error> {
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

async fn connect_valkey(
) -> Result<Option<fred::prelude::Client>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    let config = Config::from_url(&url)?;
    let client = Builder::from_config(config).build()?;
    let _handle = client.init().await?;
    Ok(Some(client))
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
async fn pg_source_maps_store_persists_services_releases_brotli_and_blob_fallback() -> TestResult {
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

    let blob_store = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let mut sm_state =
        SourceMapState::postgres(key_store.clone(), blob_store.clone(), pool.clone());
    assert_eq!(sm_state.max_maps_per_release, DEFAULT_MAX_MAPS_PER_RELEASE);
    sm_state.max_maps_per_release = 2;
    let app = source_maps::router(sm_state.clone());

    // 1. Upload initial bundle -> creates Service, TelemetrySourceMap, TelemetrySourceMapContent, and blob.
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

    let content_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TelemetrySourceMapContent" WHERE "projectId" = $1 AND "serviceId" = $2::uuid"#,
    )
    .bind(project_id)
    .bind(&service_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(content_rows, 1);

    // 2. Load from ou-blob works.
    let bundles = sm_state
        .load_release_bundles(&project_str, &service_id, "1.2.3")
        .await?;
    assert_eq!(bundles.len(), 1);
    assert_eq!(bundles[0].bundle_path, "main.abc.js");
    assert_eq!(bundles[0].content, VALID_SOURCE_MAP_A);

    // 3. Delete the content-addressed blob from ou-blob -> transparently reads from Brotli-compressed TelemetrySourceMapContent!
    let hash_a = hex::encode(Sha256::digest(VALID_SOURCE_MAP_A.as_bytes()));
    let bkey = source_map_content_blob_key(&project_str, &service_id, &hash_a);
    blob_store.delete(&bkey).await?;
    let bundles_from_pg = sm_state
        .load_release_bundles(&project_str, &service_id, "1.2.3")
        .await?;
    assert_eq!(bundles_from_pg.len(), 1);
    assert_eq!(bundles_from_pg[0].content, VALID_SOURCE_MAP_A);

    // 4. Re-upload the same bundle with new content -> replaces row & purges orphaned TelemetrySourceMapContent!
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

    // 5. Per-release ceiling (max = 2) allows 2nd distinct bundle, refuses 3rd.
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

    // 6. Legacy DB text column fallback (pre-contentHash row with no blob and no content row).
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

/// Regression test for `#14396` Finding 3: a replica holding a stale local temp
/// blob for `(service, version, bundle_path)` must NEVER serve that stale file
/// ahead of a fresher upload persisted in PostgreSQL `TelemetrySourceMapContent`
/// by another replica.
#[tokio::test]
async fn pg_source_maps_never_serve_stale_local_blob_ahead_of_postgres() -> TestResult {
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

    let replica_a_blobs = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let replica_b_blobs = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let replica_a =
        SourceMapState::postgres(key_store.clone(), replica_a_blobs.clone(), pool.clone());
    let replica_b = SourceMapState::postgres(key_store.clone(), replica_b_blobs, pool.clone());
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

    // Seed a stale legacy unhashed local blob on Replica A (simulating pre-fix /tmp cache).
    let legacy_key = source_map_blob_key(&project_str, &service_id, "2.0.0", "app.bundle.js");
    replica_a_blobs
        .put(
            &legacy_key,
            Bytes::from_static(VALID_SOURCE_MAP_A.as_bytes()),
        )
        .await?;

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

    // 3. Replica A MUST return v2 from PostgreSQL, NOT its stale local blob!
    let bundles_on_a = replica_a
        .load_release_bundles(&project_str, &service_id, "2.0.0")
        .await?;
    assert_eq!(bundles_on_a.len(), 1);
    assert_eq!(bundles_on_a[0].bundle_path, "app.bundle.js");
    assert_eq!(
        bundles_on_a[0].content, VALID_SOURCE_MAP_B,
        "Replica A served stale local blob instead of fresher Postgres TelemetrySourceMapContent"
    );

    // 4. Even if TelemetrySourceMapContent is missing, Replica A MUST reject the
    //    legacy local blob whose SHA-256 does not match PostgreSQL's `contentHash`.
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
        "stale legacy blob with mismatched SHA-256 must never be served"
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
        None,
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

/// A batch may name any country: the one kept is the trusted proxy's, where the application
/// captures it (#14724).
#[tokio::test]
async fn an_events_country_is_what_the_trusted_proxy_says_never_what_the_batch_does() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = insert_project(&pool, true).await?;
    for (app, captures_geo) in [("shop-geo", true), ("shop-private", false)] {
        sqlx::query(
            r#"INSERT INTO "RumApplication"
                 ("_id", "version", "projectId", "name", "slug", "appIdentifier", "isSessionReplayEnabled", "isProductAnalyticsEnabled", "sessionReplayCaptureGeo")
               VALUES ($1, 1, $2, $3, $3, $3, true, true, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(app)
        .bind(captures_geo)
        .execute(&pool)
        .await?;
    }
    let secret = "pa-country-secret";
    // The country `app` keeps of an event sent through a proxy that says `proxy_says`.
    let country_kept = async |app: &str, trusted: Option<&str>, proxy_says: &str| {
        let keys = Arc::new(InMemoryTelemetryKeyStore::new());
        keys.upsert_key(TelemetryKeyPolicy::server(
            Uuid::new_v4().to_string(),
            project_id.to_string(),
            secret,
        ));
        let buffer = Arc::new(MemoryIngestBuffer::new());
        let state = TelemetryState::postgres(
            keys,
            buffer.clone(),
            pool.clone(),
            None,
            Arc::new(BasicJwtOidcVerifier::new()),
            Arc::new(SheddingController::new()),
        )
        .with_trusted_geo_header(trusted.map(str::to_string));
        let forged = json!({
            "consentState": "NotRequired",
            "countryCode": "KP",
            "events": [{ "name": "signup_clicked", "countryCode": "KP" }],
        });
        let answer = secondary::router(state)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/telemetry/session-replay/v1/events")
                    .header("x-oneuptime-token", secret)
                    .header("x-oneuptime-app-identifier", app)
                    .header("x-oneuptime-recorder-kind", "web")
                    .header("cf-ipcountry", proxy_says)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(forged.to_string()))?,
            )
            .await?;
        assert_eq!(answer.status(), StatusCode::ACCEPTED, "{app}");
        let rows = buffer.rows_for_table("RumProductAnalyticsEventV1");
        assert_eq!(rows.len(), 1, "{app}");
        Ok::<_, Box<dyn std::error::Error>>(rows[0]["countryCode"].clone())
    };
    let trusted = Some("cf-ipcountry");
    assert_eq!(country_kept("shop-geo", trusted, "de").await?, "DE");
    // Unknown to the proxy, or no header of a proxy's is trusted: no country at all.
    assert_eq!(country_kept("shop-geo", trusted, "XX").await?, "");
    assert_eq!(country_kept("shop-geo", None, "de").await?, "");
    assert_eq!(country_kept("shop-private", trusted, "de").await?, "");
    Ok(())
}

#[tokio::test]
async fn pg_analytics_app_store_and_valkey_dedup_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(connect_valkey().await?);

    let project_id = insert_project(&pool, true).await?;
    let project_str = project_id.to_string();

    // Seed a RumApplication in PG requiring explicit consent and origin https://shop.example.com.
    sqlx::query(
        r#"INSERT INTO "RumApplication"
             ("_id", "version", "projectId", "name", "slug", "appIdentifier", "isSessionReplayEnabled", "isProductAnalyticsEnabled", "sessionReplayConsentMode", "sessionReplayAllowedOrigins")
           VALUES ($1, 1, $2, 'Shop Web', 'shop-web', 'shop-web', true, true, 'RequireExplicit', '["https://shop.example.com"]'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    let secret = "pa-pg-valkey-secret";
    key_store.upsert_key(TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        project_str.clone(),
        secret,
    ));
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let state = TelemetryState::postgres(
        key_store,
        buffer.clone(),
        pool.clone(),
        Some(valkey.clone()),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    );
    let app = secondary::router(state);

    let batch_id = format!("batch-{}", Uuid::new_v4().simple());
    let valkey_batch_key = format!("{PRODUCT_ANALYTICS_BATCH_KEY_PREFIX}{project_str}:{batch_id}");
    let kill = kill_key(&project_str);

    // 1. Disallowed origin -> 403 origin-refused.
    let payload_granted = json!({
        "batchId": batch_id,
        "consentState": "Granted",
        "events": [{"name": "signup_clicked"}]
    });
    let r_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/session-replay/v1/events")
                .header("x-oneuptime-token", secret)
                .header("x-oneuptime-app-identifier", "shop-web")
                .header("x-oneuptime-recorder-kind", "web")
                .header("origin", "https://evil.example.com")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload_granted.to_string()))?,
        )
        .await?;
    assert_eq!(r_origin.status(), StatusCode::FORBIDDEN);

    // 2. Missing consent -> 409 consent-required.
    let payload_no_consent = json!({
        "batchId": batch_id,
        "consentState": "Pending",
        "events": [{"name": "signup_clicked"}]
    });
    let r_consent = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/session-replay/v1/events")
                .header("x-oneuptime-token", secret)
                .header("x-oneuptime-app-identifier", "shop-web")
                .header("x-oneuptime-recorder-kind", "web")
                .header("origin", "https://shop.example.com")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload_no_consent.to_string()))?,
        )
        .await?;
    assert_eq!(r_consent.status(), StatusCode::CONFLICT);

    // 3. Valid origin + consent -> 202 accepted, row written, Valkey batch key created with TTL!
    let r_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/session-replay/v1/events")
                .header("x-oneuptime-token", secret)
                .header("x-oneuptime-app-identifier", "shop-web")
                .header("x-oneuptime-recorder-kind", "web")
                .header("origin", "https://shop.example.com")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload_granted.to_string()))?,
        )
        .await?;
    assert_eq!(r_ok.status(), StatusCode::ACCEPTED);
    assert_eq!(response_json(r_ok).await?["reason"], "accepted");
    assert_eq!(buffer.rows_for_table("RumProductAnalyticsEventV1").len(), 1);

    let ttl: i64 = valkey.ttl(&valkey_batch_key).await?;
    assert!(ttl > 0 && ttl <= 600, "unexpected batch dedup TTL: {ttl}");

    // 4. Duplicate batchId -> 202 duplicate from Valkey without writing another row!
    let r_dup = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/session-replay/v1/events")
                .header("x-oneuptime-token", secret)
                .header("x-oneuptime-app-identifier", "shop-web")
                .header("x-oneuptime-recorder-kind", "web")
                .header("origin", "https://shop.example.com")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload_granted.to_string()))?,
        )
        .await?;
    assert_eq!(r_dup.status(), StatusCode::ACCEPTED);
    assert_eq!(response_json(r_dup).await?["reason"], "duplicate");
    assert_eq!(buffer.rows_for_table("RumProductAnalyticsEventV1").len(), 1);

    // 5. Valkey kill key stops the project -> 204 No Content with project-killed header!
    let _: () = valkey.set(&kill, "1", None, None, false).await?;
    // Fresh state with fresh kill cache so the kill key is read immediately.
    let state2 = TelemetryState::postgres(
        Arc::new({
            let ks = InMemoryTelemetryKeyStore::new();
            ks.upsert_key(TelemetryKeyPolicy::server(
                Uuid::new_v4().to_string(),
                project_str.clone(),
                secret,
            ));
            ks
        }),
        buffer,
        pool,
        Some(valkey.clone()),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    );
    let r_killed = secondary::router(state2)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/session-replay/v1/events")
                .header("x-oneuptime-token", secret)
                .header("x-oneuptime-app-identifier", "shop-web")
                .header("x-oneuptime-recorder-kind", "web")
                .header("origin", "https://shop.example.com")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload_granted.to_string()))?,
        )
        .await?;
    assert_eq!(r_killed.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        r_killed
            .headers()
            .get("x-oneuptime-replay-reason")
            .and_then(|v| v.to_str().ok()),
        Some("project-killed")
    );

    // Cleanup Valkey keys.
    let _: i64 = valkey.del(&valkey_batch_key).await?;
    let _: i64 = valkey.del(&kill).await?;
    Ok(())
}

#[tokio::test]
async fn valkey_dedup_store_firehose_and_pubsub_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(connect_valkey().await?);
    let project_id = insert_project(&pool, false).await?;
    let project_str = project_id.to_string();

    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    let conn_aws = Uuid::new_v4().to_string();
    let conn_gcp = Uuid::new_v4().to_string();
    key_store.upsert_cloud_stream(CloudStreamConnection::aws(
        conn_aws.clone(),
        project_str.clone(),
        "aws-stream-key",
    ));
    key_store.upsert_cloud_stream(CloudStreamConnection::gcp(
        conn_gcp.clone(),
        project_str.clone(),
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

    let buffer = Arc::new(MemoryIngestBuffer::new());
    let state = TelemetryState::postgres(
        key_store,
        buffer.clone(),
        pool,
        Some(valkey.clone()),
        oidc,
        Arc::new(SheddingController::new()),
    );
    let app = secondary::router(state);

    let req_id = format!("fh-{}", Uuid::new_v4().simple());
    let fh_body = json!({
        "requestId": req_id,
        "timestamp": 1700000000000i64,
        "records": [{"data": BASE64_STD.encode(r#"{"message":"hello from firehose"}"#)}]
    });

    // Simulate CH backpressure on first attempt -> 503 AND releases Valkey dedup key!
    buffer.set_backpressure(Some(503));
    let r_fail = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "aws-stream-key")
                .header("x-amz-firehose-request-id", &req_id)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(fh_body.to_string()))?,
        )
        .await?;
    assert_eq!(r_fail.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Clear backpressure -> retry succeeds, writes 1 row, and sets Valkey key!
    buffer.set_backpressure(None);
    let r_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "aws-stream-key")
                .header("x-amz-firehose-request-id", &req_id)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(fh_body.to_string()))?,
        )
        .await?;
    assert_eq!(r_ok.status(), StatusCode::OK);
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 1);

    // Duplicate Firehose requestId -> 200 OK without duplicating row!
    let r_dup = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "aws-stream-key")
                .header("x-amz-firehose-request-id", &req_id)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(fh_body.to_string()))?,
        )
        .await?;
    assert_eq!(r_dup.status(), StatusCode::OK);
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 1);

    // GCP Pub/Sub deduplication via Valkey.
    let msg_id = format!("msg-{}", Uuid::new_v4().simple());
    let pubsub_body = json!({
        "message": {
            "data": BASE64_STD.encode(r#"{"textPayload":"hello gcp"}"#),
            "messageId": msg_id,
            "attributes": {}
        },
        "subscription": "projects/p/subscriptions/s"
    });
    let r_ps1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer valid-gcp-jwt")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(pubsub_body.to_string()))?,
        )
        .await?;
    assert_eq!(r_ps1.status(), StatusCode::NO_CONTENT);
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 2);

    let r_ps2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer valid-gcp-jwt")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(pubsub_body.to_string()))?,
        )
        .await?;
    assert_eq!(r_ps2.status(), StatusCode::NO_CONTENT);
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 2);

    // Cleanup Valkey dedup keys.
    let store = ValkeyDedupStore::new(valkey.clone());
    let _: i64 = valkey
        .del(store.full_key(DedupNamespace::Firehose, &format!("{conn_aws}:{req_id}")))
        .await?;
    let _: i64 = valkey
        .del(store.full_key(DedupNamespace::PubSub, &format!("{conn_gcp}:{msg_id}")))
        .await?;
    Ok(())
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
        None,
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

    // 6. Android Agent Log Sessions: seed Android Host + Requested HostLogSession ->
    //    walk Requested -> AwaitingApproval -> Starting -> Collecting -> Ended (#14407)
    let android_host_id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host"
             ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "osType")
           VALUES ($1, 1, $2, 'pixel-9-pro', 'pixel-9-pro', 'pixel-9-pro', 'android')"#,
    )
    .bind(android_host_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HostLogSession"
             ("_id", "version", "projectId", "hostId", "status", "durationMinutes", "minimumLevel", "expiresAt", "note")
           VALUES ($1, 1, $2, $3, 'Requested', 15, 'debug', $4, 'Investigate crash')"#,
    )
    .bind(session_id)
    .bind(project_id)
    .bind(android_host_id)
    .bind(Utc::now() + ChronoDuration::minutes(30))
    .execute(&pool)
    .await?;

    // Invalid legacy 'Active' must be ignored (session stays Requested)
    let bad_req = json!({
        "hostName": "pixel-9-pro",
        "reports": [{ "id": session_id.to_string(), "status": "Active" }]
    });
    let r_bad = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/android-agent/v1/log-sessions")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bad_req.to_string()))?,
        )
        .await?;
    assert_eq!(r_bad.status(), StatusCode::OK);
    let bad_json = response_json(r_bad).await?;
    assert_eq!(bad_json["sessions"][0]["status"], "Requested");

    // Walk canonical Node/Android transitions: AwaitingApproval -> Starting -> Collecting
    for next_status in ["AwaitingApproval", "Starting", "Collecting"] {
        let req_body = json!({
            "hostName": "pixel-9-pro",
            "reports": [{ "id": session_id.to_string(), "status": next_status }]
        });
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/telemetry/android-agent/v1/log-sessions")
                    .header("x-oneuptime-token", secret)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(req_body.to_string()))?,
            )
            .await?;
        assert_eq!(r.status(), StatusCode::OK);
        let j = response_json(r).await?;
        assert_eq!(j["hostName"], "pixel-9-pro");
        let sessions = j["sessions"].as_array().ok_or("missing sessions array")?;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["id"], session_id.to_string());
        assert_eq!(sessions[0]["status"], next_status);
        assert_eq!(sessions[0]["durationMinutes"], 15);
        assert_eq!(sessions[0]["minimumLevel"], "debug");
        assert_eq!(sessions[0]["note"], "Investigate crash");
        if next_status == "Collecting" {
            assert!(sessions[0].get("startedAt").is_some());
            assert!(sessions[0].get("endsAt").is_some());
        }
    }

    let db_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "HostLogSession" WHERE "_id" = $1"#)
            .bind(session_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(db_status, "Collecting");

    // Finish the session cleanly with Ended
    let end_req = json!({
        "hostName": "pixel-9-pro",
        "reports": [{ "id": session_id.to_string(), "status": "Ended", "statusMessage": "Collected 15m" }]
    });
    let r_end = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/telemetry/android-agent/v1/log-sessions")
                .header("x-oneuptime-token", secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(end_req.to_string()))?,
        )
        .await?;
    assert_eq!(r_end.status(), StatusCode::OK);
    let end_json = response_json(r_end).await?;
    assert_eq!(end_json["sessions"].as_array().map(Vec::len), Some(0));

    let final_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "HostLogSession" WHERE "_id" = $1"#)
            .bind(session_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(final_status, "Ended");

    Ok(())
}
