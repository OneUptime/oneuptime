//! Regression tests for serialized and validated instance upserts on
//! `/enterprise-license/validate` and `/enterprise-license/report-user-count`.

#[path = "support/identity.rs"]
mod identity;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use futures::future::join_all;
use http_body_util::BodyExt;
use identity::Identities;
use ou_cache::LocalCacheBackend;
use ou_ee::license::{
    sha256_hex, InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider,
    LicenseServerRateLimiter, TrustedLicenseKeyRing, MAX_INSTANCES_PER_LICENSE,
};
use ou_ee::pg_license::{
    build_pg_license_server_router, PgLicenseApiState, PgLicenseStore, UpsertLicenseInstance,
};
use ou_security::CaptchaVerifier;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

async fn send_post(
    app: &Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error + Send + Sync>> {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

async fn insert_license(pool: &PgPool, key: &str, company: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicense"
           (_id, version, "companyName", "licenseKey", "expiresAt", "userLimit",
            "isEvaluationLicense", "canBeWhiteLabelled", "createdByActorType")
           VALUES ($1, 1, $2, $3, $4, 100, false, false, 'System')"#,
    )
    .bind(id)
    .bind(company)
    .bind(key)
    .bind(Utc::now() + ChronoDuration::days(90))
    .execute(pool)
    .await?;
    Ok(id)
}

fn build_server(pool: PgPool) -> (Arc<PgLicenseStore>, Router) {
    let store = Arc::new(PgLicenseStore::new(pool));
    let provider = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default())),
        TrustedLicenseKeyRing::empty(),
    ));
    let state = Arc::new(PgLicenseApiState {
        is_billing_enabled: true,
        store: Arc::clone(&store),
        provider,
        signing_key: None,
        rate_limiter: Arc::new(LicenseServerRateLimiter::new(
            Arc::new(LocalCacheBackend::new(4096)),
            900,
        )),
        captcha: CaptchaVerifier::new(false, None),
        request_origins: ou_auth::request_origin::RequestOriginReader::default(),
    });
    let ids = Identities::new();
    let router = build_pg_license_server_router(state, ids.auth());
    (store, router)
}

/// Concurrent `/validate` and `/report-user-count` calls for the same `instanceId`
/// serialize behind the license row lock without HTTP 500 duplicate-key violations
/// and leave a single instance row with consistent aggregated usage.
#[tokio::test]
async fn concurrent_validate_and_report_same_instance_never_500() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let lic_id = insert_license(&pool, "concurrent-same-key", "SameCo").await?;
    let (store, app) = build_server(pool);
    let inst_id = Uuid::new_v4().to_string();
    let hashes = vec![sha256_hex("a@same.test"), sha256_hex("b@same.test")];

    let mut tasks = Vec::new();
    for i in 0..8usize {
        let app = app.clone();
        let inst_id = inst_id.clone();
        let hashes = hashes.clone();
        tasks.push(tokio::spawn(async move {
            if i.is_multiple_of(2) {
                send_post(
                    &app,
                    "/enterprise-license/validate",
                    json!({
                        "licenseKey": "concurrent-same-key",
                        "instanceId": inst_id,
                        "host": "same.example.test",
                        "version": "v18.7.0",
                    }),
                )
                .await
            } else {
                send_post(
                    &app,
                    "/enterprise-license/report-user-count",
                    json!({
                        "licenseKey": "concurrent-same-key",
                        "instanceId": inst_id,
                        "userCount": 2,
                        "host": "same.example.test",
                        "version": "v18.7.0",
                        "userEmailHashes": hashes,
                        "masterAdminEmails": ["admin@same.test"],
                    }),
                )
                .await
            }
        }));
    }

    for outcome in join_all(tasks).await {
        let (status, body) = outcome??;
        assert_eq!(status, StatusCode::OK, "unexpected error body: {body}");
    }

    let instances = store.list_instances(lic_id).await?;
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0].instance_id, inst_id);
    assert_eq!(instances[0].oneuptime_version.as_deref(), Some("18.7.0"));
    let updated_lic = store
        .find_license_by_id(lic_id)
        .await?
        .ok_or("license missing")?;
    assert_eq!(updated_lic.current_user_count, Some(2));
    Ok(())
}

/// Concurrent distinct installations racing at `MAX_INSTANCES_PER_LICENSE` strictly
/// honor the 100-instance cap and reconcile the exact sum of committed reports.
#[tokio::test]
async fn concurrent_distinct_instances_respect_cap_and_reconcile_usage() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let lic_id = insert_license(&pool, "concurrent-cap-key", "CapRaceCo").await?;
    let (store, app) = build_server(pool);
    let now = Utc::now();

    let preseeded = MAX_INSTANCES_PER_LICENSE - 5;
    for i in 0..preseeded {
        let id = format!("seed-{i:03}");
        let hashes = vec![sha256_hex(&format!("seed-{i}@cap.test"))];
        assert!(store
            .upsert_instance(&UpsertLicenseInstance {
                license_id: lic_id,
                instance_id: &id,
                host: None,
                version: None,
                user_count: Some(1),
                user_email_hashes: Some(&hashes),
                master_admin_emails: None,
                last_reported_at: Some(now),
            })
            .await?
            .is_ok());
    }

    let mut tasks = Vec::new();
    for i in 0..15usize {
        let app = app.clone();
        tasks.push(tokio::spawn(async move {
            let inst_id = format!("racer-{i:02}");
            let hash = sha256_hex(&format!("racer-{i}@cap.test"));
            if i < 3 {
                send_post(
                    &app,
                    "/enterprise-license/validate",
                    json!({
                        "licenseKey": "concurrent-cap-key",
                        "instanceId": inst_id,
                        "host": "cap.example.test",
                        "version": "18.8.0",
                    }),
                )
                .await
            } else {
                send_post(
                    &app,
                    "/enterprise-license/report-user-count",
                    json!({
                        "licenseKey": "concurrent-cap-key",
                        "instanceId": inst_id,
                        "userCount": 1,
                        "host": "cap.example.test",
                        "version": "18.8.0",
                        "userEmailHashes": [hash],
                        "masterAdminEmails": [],
                    }),
                )
                .await
            }
        }));
    }

    let mut ok_count = 0usize;
    let mut cap_refusals = 0usize;
    for outcome in join_all(tasks).await {
        let (status, body) = outcome??;
        match status {
            StatusCode::OK => ok_count += 1,
            StatusCode::BAD_REQUEST => {
                assert!(
                    body["error"]
                        .as_str()
                        .is_some_and(|m| m.contains("Too many instances")),
                    "unexpected 400 body: {body}"
                );
                cap_refusals += 1;
            }
            other => return Err(format!("unexpected status {other}: {body}").into()),
        }
    }

    assert_eq!(ok_count, 5);
    assert_eq!(cap_refusals, 10);
    let instances = store.list_instances(lic_id).await?;
    assert_eq!(instances.len(), MAX_INSTANCES_PER_LICENSE);
    let reported_racers = instances
        .iter()
        .filter(|i| i.instance_id.starts_with("racer-") && i.last_reported_at.is_some())
        .count();
    let expected_total = (preseeded + reported_racers) as u64;
    let lic = store
        .find_license_by_id(lic_id)
        .await?
        .ok_or("license missing")?;
    assert_eq!(lic.current_user_count, Some(expected_total));
    Ok(())
}

/// Overlong multi-byte `instanceId`/`host` strings are trimmed and capped to 100 Unicode
/// characters instead of failing with PostgreSQL 22001, and `version` is canonicalized or
/// cleared on invalid values (matching Node's `EnterpriseLicenseAPI.parseVersion`).
#[tokio::test]
async fn overlong_fields_are_capped_utf8_safely_and_versions_are_canonicalized() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let lic_id = insert_license(&pool, "sanitize-fields-key", "SanitizeCo").await?;
    let (store, app) = build_server(pool);

    let long_inst = format!("  {}  ", "é".repeat(130));
    let long_host = format!("  {}.example.test  ", "ü".repeat(120));
    let expected_inst = "é".repeat(100);
    let expected_host = "ü".repeat(100);

    // 1. Validate with >100-char UTF-8 instanceId/host and a tagged semver with build metadata.
    let (st, body) = send_post(
        &app,
        "/enterprise-license/validate",
        json!({
            "licenseKey": "sanitize-fields-key",
            "instanceId": long_inst,
            "host": long_host,
            "version": " v18.7.3-rc.2+sha.abc123 ",
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");

    let instances = store.list_instances(lic_id).await?;
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0].instance_id, expected_inst);
    assert_eq!(instances[0].host.as_deref(), Some(expected_host.as_str()));
    assert_eq!(
        instances[0].oneuptime_version.as_deref(),
        Some("18.7.3-rc.2")
    );

    // 2. Omitting version on a subsequent report preserves the stored canonical version.
    let (st, body) = send_post(
        &app,
        "/enterprise-license/report-user-count",
        json!({
            "licenseKey": "sanitize-fields-key",
            "instanceId": long_inst,
            "userCount": 4,
            "userEmailHashes": [],
            "masterAdminEmails": [],
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let instances = store.list_instances(lic_id).await?;
    assert_eq!(instances.len(), 1);
    assert_eq!(
        instances[0].oneuptime_version.as_deref(),
        Some("18.7.3-rc.2")
    );

    // 3. Reporting "unknown" or overlong garbage clears oneuptimeVersion to NULL.
    let (st, body) = send_post(
        &app,
        "/enterprise-license/report-user-count",
        json!({
            "licenseKey": "sanitize-fields-key",
            "instanceId": long_inst,
            "userCount": 4,
            "host": "   ",
            "version": "unknown",
            "userEmailHashes": [],
            "masterAdminEmails": [],
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let instances = store.list_instances(lic_id).await?;
    assert_eq!(instances[0].oneuptime_version, None);
    // Whitespace-only host preserves the existing host.
    assert_eq!(instances[0].host.as_deref(), Some(expected_host.as_str()));

    // 4. Inserting a new instance with an overlong non-semver version stores NULL without 500.
    let (st, body) = send_post(
        &app,
        "/enterprise-license/validate",
        json!({
            "licenseKey": "sanitize-fields-key",
            "instanceId": "inst-bad-ver",
            "host": "valid.example.test",
            "version": "x".repeat(250),
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let instances = store.list_instances(lic_id).await?;
    let second = instances
        .iter()
        .find(|i| i.instance_id == "inst-bad-ver")
        .ok_or("second instance missing")?;
    assert_eq!(second.oneuptime_version, None);
    assert_eq!(second.host.as_deref(), Some("valid.example.test"));
    Ok(())
}
