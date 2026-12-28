//! Regression tests for Enterprise license client downgrade guards and
//! `LicenseProvider` failure backoff & in-flight read coalescing.

#[path = "support/identity.rs"]
mod identity;

use async_trait::async_trait;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::future::join_all;
use http_body_util::BodyExt;
use identity::{Header, Identities};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, encode_ed25519_spki_pem, issue_license_token, LicenseInputs,
    LicenseInputsLoader, LicenseProvider, LicenseServerRateLimiter, LicenseStatus,
    LicenseTokenClaims, TrustedLicenseKeyRing, LICENSE_INPUTS_RETRY_AFTER_FAILURE_MS,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use ou_ee::pg_license::{
    build_pg_license_client_router, run_report_user_count, LicenseSyncUpdate, PgLicenseApiState,
    PgLicenseStore,
};
use ou_security::CaptchaVerifier;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::Notify;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type StoredReportRow = (
    Option<String>,
    Option<i32>,
    Option<bool>,
    Option<i32>,
    Option<Value>,
);
type StoredRefreshRow = (
    Option<String>,
    Option<i32>,
    Option<bool>,
    Option<i32>,
    Option<DateTime<Utc>>,
    Option<Value>,
);

fn make_key_pair_and_ring(
) -> Result<(Ed25519KeyPair, TrustedLicenseKeyRing), Box<dyn std::error::Error>> {
    let rng = aws_lc_rs::rand::SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "pkcs8 failed")?;
    let kp = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8.as_ref()).map_err(|_| "kp failed")?;
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let pem = encode_ed25519_spki_pem(&raw_pub);
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pem)?;
    Ok((kp, ring))
}

fn sign_token(
    kp: &Ed25519KeyPair,
    license_key: &str,
    company_name: &str,
    user_limit: Option<u64>,
    exp: DateTime<Utc>,
    instance_id: Option<String>,
) -> Result<String, Box<dyn std::error::Error>> {
    let (_, tok) = issue_license_token(
        kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-1".to_string(),
            license_key: license_key.to_string(),
            company_name: company_name.to_string(),
            user_limit,
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: exp.timestamp(),
            iat: Some(Utc::now().timestamp()),
            instance_id,
            environment: None,
            can_be_white_labelled: Some(false),
        },
    )?;
    Ok(tok)
}

async fn send(
    app: &Router,
    uri: &str,
    headers: &[Header],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method("POST").uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let req = match body {
        Some(v) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&v)?))?,
        None => builder.body(Body::empty())?,
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

/// When a declarative license (`ENTERPRISE_LICENSE_TOKEN` or `ENTERPRISE_LICENSE_TOKEN_FILE`)
/// is configured, `run_report_user_count` must still judge returned license terms strictly
/// against the stored `GlobalConfig` database columns so a downgraded/corrupted license-server
/// response never overwrites the database license terms while still persisting usage figures.
#[tokio::test]
async fn report_user_count_downgrade_guard_ignores_declarative_override() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (kp, ring) = make_key_pair_and_ring()?;
    let now = Utc::now();
    let store = Arc::new(PgLicenseStore::new(pool.clone()));
    let instance_id = store.ensure_instance_id().await?;

    // Valid +90d token stored in GlobalConfig DB columns.
    let good_db_tok = sign_token(
        &kp,
        "decl-db-key",
        "GoodDbCo",
        Some(50),
        now + ChronoDuration::days(90),
        None,
    )?;
    // Valid declarative token bound to this instance (configured via env).
    let declarative_tok = sign_token(
        &kp,
        "decl-env-key",
        "DeclarativeCo",
        Some(200),
        now + ChronoDuration::days(365),
        Some(instance_id.to_string()),
    )?;
    // Expired/downgraded token returned by a misconfigured license server.
    let expired_srv_tok = sign_token(
        &kp,
        "decl-db-key",
        "CorruptedCo",
        Some(5),
        now - ChronoDuration::days(30),
        None,
    )?;

    store.set_client_license_key("decl-db-key").await?;
    store
        .apply_client_sync(&LicenseSyncUpdate {
            license_token: Some(good_db_tok.clone()),
            company_name: Some("GoodDbCo".to_string()),
            expires_at: Some(now + ChronoDuration::days(90)),
            user_limit: Some(50),
            update_user_limit: true,
            is_evaluation: Some(false),
            current_user_count: Some(1),
            user_count_updated_at: Some(now - ChronoDuration::days(1)),
            instances: Some(json!([])),
        })
        .await?;

    let mock = Router::new().route(
        "/api/enterprise-license/report-user-count",
        post(move || {
            let tok = expired_srv_tok.clone();
            async move {
                (
                    StatusCode::OK,
                    Json(json!({
                        "token": tok,
                        "companyName": "CorruptedCo",
                        "expiresAt": (Utc::now() - ChronoDuration::days(30)).to_rfc3339(),
                        "userLimit": 5,
                        "isEvaluationLicense": true,
                        "currentUserCount": 17,
                        "instances": [{ "instanceId": "inst-a", "userCount": 17 }],
                    })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });

    // Configure store with ENTERPRISE_LICENSE_TOKEN so declarative override is active.
    let report_url = format!("http://{addr}/api/enterprise-license/report-user-count");
    let env = EnvSource::from_pairs([
        ("ENTERPRISE_LICENSE_TOKEN", declarative_tok.as_str()),
        (
            "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
            report_url.as_str(),
        ),
        ("ENVIRONMENT", "test"),
    ]);
    store.configure_from_env(&env);

    let provider = LicenseProvider::new(Arc::clone(&store) as Arc<dyn LicenseInputsLoader>, ring);
    let outcome = run_report_user_count(&store, &provider, &env, now).await?;
    srv.abort();
    assert!(outcome.reported);
    assert_eq!(outcome.aggregated_user_count, Some(17));

    // Stored DB license terms must NOT have been overwritten by the expired server response!
    let (_, _, stored_tok) = store.read_client_license().await?;
    assert_eq!(stored_tok.as_deref(), Some(good_db_tok.as_str()));
    let (company, user_limit, is_eval, current_count, instances): StoredReportRow = sqlx::query_as(
        r#"SELECT "enterpriseCompanyName", "enterpriseLicenseUserLimit",
                  "enterpriseLicenseIsEvaluation", "enterpriseLicenseCurrentUserCount",
                  "enterpriseLicenseInstances"
           FROM "GlobalConfig"
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(company.as_deref(), Some("GoodDbCo"));
    assert_eq!(user_limit, Some(50));
    assert_eq!(is_eval, Some(false));
    // Usage figures ARE persisted!
    assert_eq!(current_count, Some(17));
    assert_eq!(
        instances,
        Some(json!([{ "instanceId": "inst-a", "userCount": 17 }]))
    );
    Ok(())
}

/// On online refresh downgrade (`POST /global-config/license/refresh`), fresh usage fields
/// (`currentUserCount`, `userCountUpdatedAt`, `instances`) are saved while license terms
/// stay untouched, the cached provider is invalidated, and HTTP 400 is returned.
#[tokio::test]
async fn online_refresh_downgrade_saves_usage_invalidates_provider_and_returns_400() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (kp, ring) = make_key_pair_and_ring()?;
    let now = Utc::now();
    let good_tok = sign_token(
        &kp,
        "refresh-key",
        "KeepCo",
        Some(50),
        now + ChronoDuration::days(90),
        None,
    )?;
    let downgraded_tok = sign_token(
        &kp,
        "refresh-key",
        "BrokenCo",
        Some(5),
        now - ChronoDuration::days(30),
        None,
    )?;
    let fresh_updated_at = now + ChronoDuration::seconds(5);
    let fresh_updated_at_rfc = fresh_updated_at.to_rfc3339();
    let fresh_instances = json!([{
        "instanceId": "inst-refresh-1",
        "host": "prod.keepco.test",
        "userCount": 23,
        "isCountedTowardsUsage": true,
    }]);

    let downgraded_for_srv = downgraded_tok.clone();
    let updated_for_srv = fresh_updated_at_rfc.clone();
    let instances_for_srv = fresh_instances.clone();
    let mock = Router::new().route(
        "/api/enterprise-license/validate",
        post(move || {
            let tok = downgraded_for_srv.clone();
            let ts = updated_for_srv.clone();
            let insts = instances_for_srv.clone();
            async move {
                (
                    StatusCode::OK,
                    Json(json!({
                        "licenseKey": "refresh-key",
                        "companyName": "BrokenCo",
                        "expiresAt": (Utc::now() - ChronoDuration::days(30)).to_rfc3339(),
                        "token": tok,
                        "userLimit": 5,
                        "isEvaluationLicense": true,
                        "currentUserCount": 23,
                        "userCountUpdatedAt": ts,
                        "instances": insts,
                    })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });

    let store = Arc::new(PgLicenseStore::new(pool.clone()));
    let server_url = format!("http://{addr}");
    store.configure_from_env(&EnvSource::from_pairs([
        ("ENTERPRISE_LICENSE_SERVER_URL", server_url.as_str()),
        ("ENVIRONMENT", "test"),
    ]));
    store.set_client_license_key("refresh-key").await?;
    store
        .apply_client_sync(&LicenseSyncUpdate {
            license_token: Some(good_tok.clone()),
            company_name: Some("KeepCo".to_string()),
            expires_at: Some(now + ChronoDuration::days(90)),
            user_limit: Some(50),
            update_user_limit: true,
            is_evaluation: Some(false),
            current_user_count: Some(2),
            user_count_updated_at: Some(now - ChronoDuration::days(2)),
            instances: Some(json!([])),
        })
        .await?;

    let provider = Arc::new(LicenseProvider::new(
        Arc::clone(&store) as Arc<dyn LicenseInputsLoader>,
        ring,
    ));
    // Warm the cached snapshot so we can verify refresh downgrade invalidates it.
    let warmed = provider.get_snapshot(now).await;
    assert_eq!(warmed.status, LicenseStatus::Valid);
    assert!(provider.cached_snapshot().is_some());

    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let app = build_pg_license_client_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: false,
            store: Arc::clone(&store),
            provider: Arc::clone(&provider),
            signing_key: None,
            rate_limiter: Arc::new(LicenseServerRateLimiter::new(
                Arc::new(LocalCacheBackend::new(1024)),
                900,
            )),
            captcha: CaptchaVerifier::new(false, None),
            request_origins: ou_auth::request_origin::RequestOriginReader::default(),
        }),
        ids.auth(),
    );

    let (status, body) = send(&app, "/global-config/license/refresh", &[admin], None).await?;
    srv.abort();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Provider cache was invalidated on refresh downgrade.
    assert!(provider.cached_snapshot().is_none());

    // License terms stayed intact while usage fields were saved.
    let (_, _, stored_tok) = store.read_client_license().await?;
    assert_eq!(stored_tok.as_deref(), Some(good_tok.as_str()));
    let (company, user_limit, is_eval, current_count, updated_at, instances): StoredRefreshRow =
        sqlx::query_as(
            r#"SELECT "enterpriseCompanyName", "enterpriseLicenseUserLimit",
                  "enterpriseLicenseIsEvaluation", "enterpriseLicenseCurrentUserCount",
                  "enterpriseLicenseUserCountUpdatedAt", "enterpriseLicenseInstances"
           FROM "GlobalConfig"
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .fetch_one(&pool)
        .await?;
    assert_eq!(company.as_deref(), Some("KeepCo"));
    assert_eq!(user_limit, Some(50));
    assert_eq!(is_eval, Some(false));
    assert_eq!(current_count, Some(23));
    assert_eq!(
        updated_at.map(|ts| ts.timestamp()),
        Some(fresh_updated_at.timestamp())
    );
    assert_eq!(instances, Some(fresh_instances));
    Ok(())
}

/// Loader that counts calls, holds each load until released, and pops scripted outcomes.
#[derive(Debug)]
struct ScriptedBlockingLoader {
    calls: AtomicUsize,
    started: Notify,
    release: Notify,
    hold_next: Mutex<bool>,
    outcomes: Mutex<VecDeque<Result<LicenseInputs, String>>>,
}

impl ScriptedBlockingLoader {
    fn new(outcomes: Vec<Result<LicenseInputs, String>>, hold: bool) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            started: Notify::new(),
            release: Notify::new(),
            hold_next: Mutex::new(hold),
            outcomes: Mutex::new(outcomes.into()),
        }
    }

    fn set_hold(&self, hold: bool) {
        *self.hold_next.lock() = hold;
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl LicenseInputsLoader for ScriptedBlockingLoader {
    async fn load_inputs(&self) -> Result<LicenseInputs, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let should_hold = *self.hold_next.lock();
        if should_hold {
            let wait = self.release.notified();
            tokio::pin!(wait);
            wait.as_mut().enable();
            self.started.notify_one();
            wait.await;
        }
        self.outcomes
            .lock()
            .pop_front()
            .unwrap_or_else(|| Err("no scripted outcome".to_string()))
    }
}

/// During a startup DB outage (`inputs` is `None`), concurrent `get_snapshot` calls
/// coalesce into a single `load_inputs()` call and subsequent calls respect the 5-second
/// failure backoff before retrying.
#[tokio::test]
async fn license_provider_enforces_startup_failure_backoff_and_coalesces_concurrent_loads(
) -> TestResult {
    let t0 = Utc::now();
    let trial = LicenseInputs {
        enterprise_edition_first_seen_at: Some(t0),
        ..LicenseInputs::default()
    };
    let loader = Arc::new(ScriptedBlockingLoader::new(
        vec![Err("db unavailable".to_string()), Ok(trial)],
        true,
    ));
    let provider = Arc::new(LicenseProvider::new(
        Arc::clone(&loader) as Arc<dyn LicenseInputsLoader>,
        TrustedLicenseKeyRing::empty(),
    ));

    // Fire 8 concurrent startup requests while the DB read is in flight.
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let p = Arc::clone(&provider);
        tasks.push(tokio::spawn(async move { p.get_snapshot(t0).await }));
    }
    loader.started.notified().await;
    // Let sibling tasks enqueue on the shared in-flight watch channel before releasing.
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    loader.release.notify_one();

    for outcome in join_all(tasks).await {
        let snap = outcome?;
        assert_eq!(snap.status, LicenseStatus::Missing);
        assert_eq!(snap.reason.as_deref(), Some("inputs-unavailable"));
    }
    // All 8 concurrent startup requests coalesced into 1 loader call!
    assert_eq!(loader.call_count(), 1);

    // Within the 5-second failure backoff (even past snapshot's 1s reuse window),
    // repeated calls do NOT hammer load_inputs().
    loader.set_hold(false);
    for offset_ms in [500, 1_500, LICENSE_INPUTS_RETRY_AFTER_FAILURE_MS - 1] {
        let snap = provider
            .get_snapshot(t0 + ChronoDuration::milliseconds(offset_ms))
            .await;
        assert_eq!(snap.status, LicenseStatus::Missing);
        assert_eq!(
            loader.call_count(),
            1,
            "unexpected retry at +{offset_ms}ms during startup outage backoff"
        );
    }

    // Once the 5-second backoff elapses, the next call retries and succeeds.
    let recovered = provider
        .get_snapshot(t0 + ChronoDuration::milliseconds(LICENSE_INPUTS_RETRY_AFTER_FAILURE_MS))
        .await;
    assert_eq!(recovered.status, LicenseStatus::Trial);
    assert_eq!(loader.call_count(), 2);
    Ok(())
}

/// A stale pre-invalidation load error neither blocks post-invalidation callers from starting
/// a fresh load, nor clobbers the newer in-flight load, nor poisons the provider with a 5-second
/// failure backoff.
#[tokio::test]
async fn license_provider_invalidation_starts_fresh_load_and_ignores_stale_error() -> TestResult {
    let t0 = Utc::now();
    let trial = LicenseInputs {
        enterprise_edition_first_seen_at: Some(t0),
        ..LicenseInputs::default()
    };
    let loader = Arc::new(ScriptedBlockingLoader::new(
        vec![Err("stale transient error".to_string()), Ok(trial)],
        true,
    ));
    let provider = Arc::new(LicenseProvider::new(
        Arc::clone(&loader) as Arc<dyn LicenseInputsLoader>,
        TrustedLicenseKeyRing::empty(),
    ));

    // Start load #1 and hold it in flight.
    let stale_reader = tokio::spawn({
        let p = Arc::clone(&provider);
        async move { p.get_snapshot(t0).await }
    });
    loader.started.notified().await;

    // Invalidate while load #1 is still running and start load #2 concurrently so load #2
    // replaces `in_flight` before load #1 finishes.
    provider.invalidate();
    let fresh_reader = tokio::spawn({
        let p = Arc::clone(&provider);
        async move { p.get_snapshot(t0).await }
    });
    loader.started.notified().await;

    // Release load #1 (error) first; it must neither clear load #2's in_flight entry nor set backoff.
    loader.release.notify_one();
    let stale_snap = stale_reader.await?;
    assert_eq!(stale_snap.status, LicenseStatus::Missing);

    // Release load #2 (valid trial).
    loader.release.notify_one();
    let fresh_snap = fresh_reader.await?;
    assert_eq!(fresh_snap.status, LicenseStatus::Trial);
    assert_eq!(loader.call_count(), 2);
    Ok(())
}
