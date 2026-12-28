//! Comprehensive PostgreSQL & HTTP tests for `pg_license` (`GlobalConfig`,
//! `EnterpriseLicense`, `EnterpriseLicenseInstance`, `EnterpriseLicenseActivity`,
//! `EnterpriseLicenseAccessLink`, and `EnterpriseLicense:ReportUserCount`).

#[path = "support/identity.rs"]
mod identity;
#[path = "support/logged.rs"]
mod logged;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{Header, Identities};
use logged::Logged;
use ou_app::licensing::{CloudMarketplace, EnterpriseLicensing};
use ou_auth::request_origin::RequestOriginReader;
use ou_auth::server_sending::SeatLimitChecker;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_ee::license::{
    build_pg_license_client_router, build_pg_license_server_router, compute_ed25519_jwk_thumbprint,
    format_seat_limit_reached_message, format_u64_commas, issue_license_token, license_may_replace,
    parse_ed25519_signing_key_pem, run_report_user_count, to_app_license_snapshot,
    verify_license_token, LicenseInputsLoader, LicenseProvider, LicenseServerRateLimiter,
    LicenseSnapshot, LicenseStatus, LicenseSyncUpdate, LicenseTokenClaims, LicenseTokenSource,
    LicenseVerification, PgEnterpriseLicensing, PgLicenseApiState, PgLicenseStore,
    TrustedLicenseKeyRing, UpsertLicenseInstance, ACTIVITY_OFFLINE_TOKEN_ISSUED,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER, MAX_INSTANCES_PER_LICENSE,
    MAX_SELF_SERVED_OFFLINE_INSTALLATIONS,
};
use ou_ee::pg_billing::BillingMailer;
use ou_ee::pg_license::{ACTIVITY_LICENSE_KEY_SHOWN, ACTIVITY_PAGE_LINK_EMAIL, DELIVERY_SENT};
use ou_notifications::email_templates::render_email_template;
use ou_security::CaptchaVerifier;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct TestLicenseMailer {
    fail_for_substr: Option<String>,
    sent: Mutex<Vec<(String, String)>>,
    /// The template of the last email and what it was given.
    last: Mutex<(String, Map<String, Value>)>,
}

impl TestLicenseMailer {
    fn ok() -> Self {
        Self::default()
    }

    fn failing_for(substr: &str) -> Self {
        Self {
            fail_for_substr: Some(substr.to_string()),
            ..Self::default()
        }
    }
}

#[async_trait]
impl BillingMailer for TestLicenseMailer {
    async fn send_template(
        &self,
        recipient: &str,
        _subject: &str,
        template: &str,
        vars: Map<String, Value>,
        _project_id: Option<Uuid>,
    ) -> Result<(), String> {
        if let Some(ref needle) = self.fail_for_substr {
            if recipient.contains(needle) {
                return Err(format!("simulated mail error for {recipient}"));
            }
        }
        self.sent
            .lock()
            .push((recipient.to_string(), template.to_string()));
        *self.last.lock() = (template.to_string(), vars);
        Ok(())
    }
}

fn make_keypair_and_ring(
) -> Result<(Ed25519KeyPair, String, TrustedLicenseKeyRing), Box<dyn std::error::Error>> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| "pkcs8 gen failed")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        BASE64_STD.encode(pkcs8.as_ref())
    );
    let kp = parse_ed25519_signing_key_pem(&pem).ok_or("failed to parse generated PEM")?;
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pub_pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        BASE64_STD.encode(&spki)
    );
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pub_pem)?;
    Ok((kp, pem, ring))
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[Header],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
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
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, val))
}

async fn closed_pool() -> PgPool {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    pool.close().await;
    pool
}

async fn insert_license(
    pool: &PgPool,
    key: &str,
    company: &str,
    expires_at: chrono::DateTime<Utc>,
    user_limit: Option<i32>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicense"
           (_id, version, "companyName", "licenseKey", email, "expiresAt", "userLimit",
            "isEvaluationLicense", "canBeWhiteLabelled", "isLicenseEmailPending")
           VALUES ($1, 1, $2, $3, 'buyer@cloud.test', $4, $5, false, true, false)"#,
    )
    .bind(id)
    .bind(company)
    .bind(key)
    .bind(expires_at)
    .bind(user_limit)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Waits until `expected` emails with a new link to the page of `license_id` were sent, or not
/// taken: they go after the answer.
async fn wait_for_page_link_activities(
    pool: &PgPool,
    license_id: Uuid,
    expected: i64,
) -> TestResult {
    for _ in 0..100 {
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "EnterpriseLicenseActivity"
               WHERE "enterpriseLicenseId" = $1 AND "activityType" = $2
                 AND "deliveryStatus" <> 'Sending'"#,
        )
        .bind(license_id)
        .bind(ACTIVITY_PAGE_LINK_EMAIL)
        .fetch_one(pool)
        .await?;
        if count >= expected {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    Err(format!("timed out waiting for {expected} page-link email activities").into())
}

#[tokio::test]
async fn pg_license_store_crud_reconciliation_and_reminders() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (kp, pem, ring) = make_keypair_and_ring()?;
    assert!(parse_ed25519_signing_key_pem("not-base64!!!").is_none());
    assert!(parse_ed25519_signing_key_pem(&BASE64_STD.encode(b"short")).is_none());
    assert!(parse_ed25519_signing_key_pem(&pem).is_some());

    let env = EnvSource::from_pairs([
        ("ENTERPRISE_LICENSE_TOKEN", "secret-env-token-999"),
        ("ACCEPT_UNVERIFIED_LEGACY_LICENSES", "true"),
        ("BILLING_ENABLED", "false"),
    ]);
    let store = PgLicenseStore::from_env(pool.clone(), &env);
    let dbg = format!("{store:?}");
    assert!(!dbg.contains("secret-env-token-999"));
    assert!(dbg.contains("has_env_token: true"));

    let now = Utc::now();
    // First load stamps enterpriseEditionFirstSeenAt.
    let inputs = store.load_license_inputs_at(now).await?;
    assert!(inputs.enterprise_edition_first_seen_at.is_some());
    assert!(inputs.env_token.is_some());
    // Second load preserves stamped first_seen_at; also test LicenseInputsLoader impl.
    let inputs2 = store.load_inputs().await?;
    assert_eq!(
        inputs2
            .enterprise_edition_first_seen_at
            .map(|t| t.timestamp_micros()),
        inputs
            .enterprise_edition_first_seen_at
            .map(|t| t.timestamp_micros())
    );

    // Instance ID creation & idempotence.
    let inst_id = store.ensure_instance_id().await?;
    assert_eq!(store.ensure_instance_id().await?, inst_id);

    // Client key, token, and sync update.
    store.set_client_license_key("ent-key-1").await?;
    let (id_opt, key_opt, tok_opt) = store.read_client_license().await?;
    assert_eq!(id_opt, Some(inst_id));
    assert_eq!(key_opt.as_deref(), Some("ent-key-1"));
    assert!(tok_opt.is_none());

    store
        .apply_client_sync(&LicenseSyncUpdate {
            license_token: None,
            company_name: Some("Acme Corp".to_string()),
            expires_at: Some(now + ChronoDuration::days(30)),
            user_limit: Some(50),
            update_user_limit: true,
            current_user_count: Some(3),
            is_evaluation: Some(false),
            user_count_updated_at: Some(now),
            instances: None,
        })
        .await?;

    // Signed token stored in DB.
    let (_, signed) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-1".to_string(),
            license_key: "ent-key-1".to_string(),
            company_name: "Acme Corp".to_string(),
            user_limit: Some(50),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(30)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: Some(true),
        },
    )?;
    store.set_client_license_token(&signed).await?;

    // Users for collect_user_report_data.
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin", "isDisabled")
           VALUES ($1, 1, 'admin@acme.test', 'admin', true, false),
                  ($2, 1, 'member@acme.test', 'member', false, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let (hashes, admins) = store.collect_user_report_data().await?;
    assert_eq!(hashes.len(), 2);
    assert_eq!(admins, vec!["admin@acme.test".to_string()]);

    // EnterpriseLicense + instances + reconciliation + MAX_INSTANCES_PER_LICENSE.
    let lic_id = insert_license(
        &pool,
        "server-key-1",
        "BigCo",
        now + ChronoDuration::days(15),
        Some(100),
    )
    .await?;
    let found = store
        .find_license_by_id(lic_id)
        .await?
        .ok_or("missing license")?;
    assert!(!format!("{found:?}").contains("server-key-1"));
    assert!(store.find_license_by_key("server-key-1").await?.is_some());
    assert_eq!(store.list_license_ids().await?, vec![lic_id]);

    let inst_uuid = Uuid::new_v4().to_string();
    let hashes_vec = vec!["h1".to_string(), "h2".to_string()];
    let admins_vec = vec!["a@bigco.test".to_string()];
    let res = store
        .upsert_instance(&UpsertLicenseInstance {
            license_id: lic_id,
            instance_id: &inst_uuid,
            host: Some("app.bigco.test"),
            version: Some("18.7.0"),
            user_count: Some(2),
            user_email_hashes: Some(&hashes_vec),
            master_admin_emails: Some(&admins_vec),
            last_reported_at: Some(now),
        })
        .await?;
    assert!(res.is_ok());
    // Update existing instance.
    let res2 = store
        .upsert_instance(&UpsertLicenseInstance {
            license_id: lic_id,
            instance_id: &inst_uuid,
            host: Some("app2.bigco.test"),
            version: Some("18.8.0"),
            user_count: Some(3),
            user_email_hashes: Some(&hashes_vec),
            master_admin_emails: Some(&admins_vec),
            last_reported_at: Some(now),
        })
        .await?;
    assert!(res2.is_ok());

    let instances = store.list_instances(lic_id).await?;
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0].host.as_deref(), Some("app2.bigco.test"));

    // Reconcile deduplicated usage across instances (2 email hashes + 1 overflow user = 3, per Node getUniqueUserCount).
    let agg = store.reconcile_license_usage(lic_id, now).await?;
    assert_eq!(agg, 3);

    // Fill up to MAX_INSTANCES_PER_LICENSE and verify cap refusal.
    for _ in 1..MAX_INSTANCES_PER_LICENSE {
        let extra_id = Uuid::new_v4().to_string();
        assert!(store
            .upsert_instance(&UpsertLicenseInstance {
                license_id: lic_id,
                instance_id: &extra_id,
                host: None,
                version: None,
                user_count: Some(1),
                user_email_hashes: None,
                master_admin_emails: None,
                last_reported_at: Some(now),
            })
            .await?
            .is_ok());
    }
    let overflow_id = Uuid::new_v4().to_string();
    assert!(store
        .upsert_instance(&UpsertLicenseInstance {
            license_id: lic_id,
            instance_id: &overflow_id,
            host: None,
            version: None,
            user_count: Some(1),
            user_email_hashes: None,
            master_admin_emails: None,
            last_reported_at: Some(now),
        })
        .await?
        .is_err());

    // Customer email processing & expiry reminders (with configured transactional mailer + notification copy).
    let mailer = Arc::new(TestLicenseMailer::ok());
    store.set_mailer(Some(mailer.clone()), "https://oneuptime.test");
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "enterpriseLicenseNotificationEmail" = 'ops-copy@bigco.test',
               "enterpriseLicenseExpiryReminderDays" = 15
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "EnterpriseLicense"
           SET "isLicenseEmailPending" = true, "updatedAt" = NOW()
           WHERE _id = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(lic_id)
    .execute(&pool)
    .await?;
    let url = "https://oneuptime.test";
    assert_eq!(
        store
            .process_pending_customer_emails_with_mailer(Some(mailer.as_ref()), url, now)
            .await?
            .sent,
        1
    );
    assert_eq!(
        store
            .process_expiry_reminders_with_mailer(Some(mailer.as_ref()), url, now)
            .await?
            .expiry_reminders,
        1
    );
    // Already reminded for this stage -> 0 on immediate repeat.
    assert_eq!(
        store
            .process_expiry_reminders_with_mailer(Some(mailer.as_ref()), url, now)
            .await?
            .expiry_reminders,
        0
    );

    // Access links & revocation (valid contact link succeeds; non-contact link is rejected).
    let portal_tok = "portal-token-abc";
    let tok_hash = LicenseServerRateLimiter::hash_key(portal_tok);
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicenseAccessLink"
           (_id, version, "enterpriseLicenseId", email, "tokenHash", "expiresAt")
           VALUES ($1, 1, $2, 'buyer@cloud.test', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(lic_id)
    .bind(&tok_hash)
    .bind(now + ChronoDuration::days(2))
    .execute(&pool)
    .await?;
    let removed_tok_hash = LicenseServerRateLimiter::hash_key("removed-contact-tok");
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicenseAccessLink"
           (_id, version, "enterpriseLicenseId", email, "tokenHash", "expiresAt")
           VALUES ($1, 1, $2, 'removed@bigco.test', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(lic_id)
    .bind(&removed_tok_hash)
    .bind(now + ChronoDuration::days(2))
    .execute(&pool)
    .await?;
    assert!(store
        .find_license_by_access_link_hash(&removed_tok_hash, now)
        .await?
        .is_none());
    assert!(store
        .find_license_by_access_link_hash(&tok_hash, now)
        .await?
        .is_some());
    // The two above, and the links its contact was sent with the license email, the expiry
    // reminder and the user limit email (its 102 users are over its 100).
    assert_eq!(store.revoke_access_links(lic_id, now).await?, 5);
    assert!(store
        .find_license_by_access_link_hash(&tok_hash, now)
        .await?
        .is_none());

    // Blank email user skipped, NULL GlobalConfig.instanceId regenerated, and empty GlobalConfig falls back to default.
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin")
           VALUES ($1, 1, '   ', 'blank-email-user', false)"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let (hashes, _) = store.collect_user_report_data().await?;
    assert_eq!(hashes.len(), 2);

    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "instanceId" = NULL WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    let generated_id = store.ensure_instance_id().await?;
    assert_ne!(generated_id, Uuid::nil());

    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    let empty_inputs = store.load_license_inputs_at(now).await?;
    assert!(empty_inputs.db_token.is_none());

    // LicenseInputsLoader error on closed pool.
    let closed_store = PgLicenseStore::new(closed_pool().await);
    assert!(closed_store.load_inputs().await.is_err());
    let _ = ring;
    Ok(())
}

#[tokio::test]
async fn pg_license_http_routers_and_report_user_count_job() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (kp, _, ring) = make_keypair_and_ring()?;
    let kp = Arc::new(kp);
    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let user = ids.user()?;
    let now = Utc::now();

    // ---- 1. Self-hosted License Client Router ----
    let client_store = Arc::new(PgLicenseStore::new(pool.clone()));
    let client_provider = Arc::new(LicenseProvider::new(client_store.clone(), ring.clone()));
    let limiter = Arc::new(LicenseServerRateLimiter::new(
        Arc::new(LocalCacheBackend::new(256)),
        60,
    ));
    let client_state = Arc::new(PgLicenseApiState {
        is_billing_enabled: false,
        store: client_store.clone(),
        provider: client_provider.clone(),
        signing_key: None,
        rate_limiter: limiter.clone(),
        captcha: CaptchaVerifier::new(false, None),
        request_origins: RequestOriginReader::default(),
    });
    assert!(format!("{client_state:?}").contains("PgLicenseApiState"));
    let client_app = build_pg_license_client_router(client_state.clone(), ids.auth());

    // Auth refusals.
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[user],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license/refresh",
            &[user],
            None
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Missing both key & token -> 400; sending BOTH -> 400.
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({"licenseKey": "k", "licenseToken": "t"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Spin up a local mock license server for online activation & refresh.
    let exp_online = now + ChronoDuration::days(90);
    let (_, online_tok) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-online".to_string(),
            license_key: "my-key".to_string(),
            company_name: "OnlineCo".to_string(),
            user_limit: Some(10),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: exp_online.timestamp(),
            iat: Some(now.timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: Some(true),
        },
    )?;
    let online_tok_clone = online_tok.clone();
    let online_mock = Router::new().route(
        "/api/enterprise-license/validate",
        post(move |Json(req_body): Json<Value>| {
            let tok = online_tok_clone.clone();
            async move {
                match req_body["licenseKey"].as_str().unwrap_or("") {
                    "bad-key" => (StatusCode::BAD_REQUEST, Json(json!({ "error": "License key not found" }))),
                    "bad-exp" => (StatusCode::OK, Json(json!({ "companyName": "X", "expiresAt": "not-a-date", "token": tok }))),
                    "bad-tok" => (StatusCode::OK, Json(json!({ "companyName": "X", "expiresAt": exp_online.to_rfc3339(), "token": "not.a.jwt" }))),
                    "downgrade-key" => (StatusCode::OK, Json(json!({ "companyName": "X", "expiresAt": (Utc::now() - ChronoDuration::days(60)).to_rfc3339() }))),
                    _ => (
                        StatusCode::OK,
                        Json(json!({
                            "licenseKey": "my-key",
                            "companyName": "OnlineCo",
                            "expiresAt": exp_online.to_rfc3339(),
                            "token": tok,
                            "userLimit": 10,
                            "isEvaluationLicense": false,
                            "currentUserCount": 2,
                            "userCountUpdatedAt": Utc::now().to_rfc3339(),
                            "instances": []
                        })),
                    ),
                }
            }
        }),
    );
    let val_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let val_addr = val_listener.local_addr()?;
    let val_srv = tokio::spawn(async move {
        let _ = axum::serve(val_listener, online_mock).await;
    });
    let val_server_url = format!("http://{val_addr}");
    client_store.configure_from_env(&EnvSource::from_pairs([
        ("ENTERPRISE_LICENSE_SERVER_URL", val_server_url.as_str()),
        ("ENVIRONMENT", "test"),
        ("ENCRYPTION_SECRET", "license-enc-secret-test"),
        ("HOST", "selfhosted.example"),
        ("APP_VERSION", "18.7.0"),
    ]));

    // Refresh before any key or token -> 400.
    let (st, _) = send(
        &client_app,
        "POST",
        "/global-config/license/refresh",
        &[admin],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Online server errors / bad expiry / invalid returned token -> 400.
    for bad_key in ["bad-key", "bad-exp", "bad-tok"] {
        let (st, _) = send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({ "licenseKey": bad_key })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for {bad_key}");
    }

    // Online activation -> 200 with build_license_response shape + encrypted GlobalConfig storage.
    let (st, body) = send(
        &client_app,
        "POST",
        "/global-config/license",
        &[admin],
        Some(json!({ "licenseKey": "my-key" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "valid");
    assert_eq!(body["licenseValid"], true);
    assert_eq!(body["companyName"], "OnlineCo");
    // Verify GlobalConfig stored encrypted ciphertext, not plaintext!
    let raw_key: Option<String> = sqlx::query_scalar(
        r#"SELECT "enterpriseLicenseKey" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_ne!(raw_key.as_deref(), Some("my-key"));
    assert!(raw_key.as_deref().unwrap_or("").starts_with("U2FsdGVkX1"));

    // Downgrade activation refused -> 400.
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({ "licenseKey": "downgrade-key" })),
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Online refresh -> 200 with build_license_response.
    let (st, body) = send(
        &client_app,
        "POST",
        "/global-config/license/refresh",
        &[admin],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "valid");

    // Offline activation refusals: unbound token, mismatched instanceId, untrusted key, malformed, expired.
    let local_inst = client_store.ensure_instance_id().await?.to_string();
    let (_, unbound_tok) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-unbound".to_string(),
            license_key: "my-key".to_string(),
            company_name: "ClientCo".to_string(),
            user_limit: Some(10),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(60)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: Some(true),
        },
    )?;
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({ "licenseToken": unbound_tok })),
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (_, wrong_inst_tok) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-wrong".to_string(),
            license_key: "my-key".to_string(),
            company_name: "ClientCo".to_string(),
            user_limit: Some(10),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(60)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: Some(Uuid::new_v4().to_string()),
            environment: None,
            can_be_white_labelled: None,
        },
    )?;
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({ "licenseToken": wrong_inst_tok })),
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (other_kp, _, _) = make_keypair_and_ring()?;
    let (_, untrusted_tok) = issue_license_token(
        &other_kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-untrusted".to_string(),
            license_key: "my-key".to_string(),
            company_name: "ClientCo".to_string(),
            user_limit: Some(10),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(60)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: Some(local_inst.clone()),
            environment: None,
            can_be_white_labelled: None,
        },
    )?;
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({ "licenseToken": untrusted_tok })),
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({ "licenseToken": "not-a-valid-token" })),
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (_, expired_tok) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-exp".to_string(),
            license_key: "my-key".to_string(),
            company_name: "ClientCo".to_string(),
            user_limit: Some(10),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now - ChronoDuration::days(45)).timestamp(),
            iat: Some((now - ChronoDuration::days(90)).timestamp()),
            instance_id: Some(local_inst.clone()),
            environment: None,
            can_be_white_labelled: None,
        },
    )?;
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({ "licenseToken": expired_tok })),
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Valid instance-bound offline token -> 200 with build_license_response.
    let (_, bound_tok) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-client".to_string(),
            license_key: "my-key".to_string(),
            company_name: "ClientCo".to_string(),
            user_limit: Some(10),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(60)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: Some(local_inst.clone()),
            environment: None,
            can_be_white_labelled: Some(true),
        },
    )?;
    let (st, body) = send(
        &client_app,
        "POST",
        "/global-config/license",
        &[admin],
        Some(json!({ "licenseToken": format!("  {bound_tok}\n") })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "valid");
    assert_eq!(body["companyName"], "ClientCo");

    // Refresh after offline activation -> 400 (no license key).
    let (st, body) = send(
        &client_app,
        "POST",
        "/global-config/license/refresh",
        &[admin],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap_or("").contains("offline"));

    // Declarative env token refuses writes and refreshes -> 400.
    client_store.configure_from_env(&EnvSource::from_pairs([
        ("ENTERPRISE_LICENSE_TOKEN", bound_tok.as_str()),
        ("ENCRYPTION_SECRET", "license-enc-secret-test"),
    ]));
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({ "licenseKey": "x" }))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license/refresh",
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Restore online config with key rotation test (previous secret decrypts old ciphertext!).
    client_store.configure_from_env(&EnvSource::from_pairs([
        ("ENTERPRISE_LICENSE_SERVER_URL", val_server_url.as_str()),
        ("ENVIRONMENT", "test"),
        ("ENCRYPTION_SECRET", "rotated-new-secret"),
        ("ENCRYPTION_SECRET_PREVIOUS", "license-enc-secret-test"),
    ]));
    let (_, _, decrypted_old_tok) = client_store.read_client_license().await?;
    assert_eq!(decrypted_old_tok.as_deref(), Some(bound_tok.as_str()));
    val_srv.abort();
    // Billing mode disables client routes (404).
    let billing_client_app = build_pg_license_client_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: client_store.clone(),
            provider: client_provider.clone(),
            signing_key: None,
            rate_limiter: limiter.clone(),
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    assert_eq!(
        send(
            &billing_client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &billing_client_app,
            "POST",
            "/global-config/license/refresh",
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );

    // ---- 2. Cloud License Server Router ----
    let lic_id = insert_license(
        &pool,
        "cloud-key-1",
        "CloudCo",
        now + ChronoDuration::days(90),
        Some(25),
    )
    .await?;
    let expired_lic_id = insert_license(
        &pool,
        "expired-key-1",
        "OldCo",
        now - ChronoDuration::days(1),
        Some(5),
    )
    .await?;

    let portal_token = "live-portal-token";
    let expired_portal_token = "expired-lic-portal-token";
    for (lid, ptok) in [
        (lic_id, portal_token),
        (expired_lic_id, expired_portal_token),
    ] {
        sqlx::query(
            r#"INSERT INTO "EnterpriseLicenseAccessLink"
               (_id, version, "enterpriseLicenseId", email, "tokenHash", "expiresAt")
               VALUES ($1, 1, $2, 'buyer@cloud.test', $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(lid)
        .bind(ou_ee::license::sha256_hex(ptok))
        .bind(now + ChronoDuration::days(5))
        .execute(&pool)
        .await?;
    }

    let server_state = Arc::new(PgLicenseApiState {
        is_billing_enabled: true,
        store: Arc::new(PgLicenseStore::from_env(
            pool.clone(),
            &EnvSource::from_pairs([("BILLING_ENABLED", "true")]),
        )),
        provider: client_provider.clone(),
        signing_key: Some(kp.clone()),
        rate_limiter: limiter.clone(),
        captcha: CaptchaVerifier::new(false, None),
        request_origins: RequestOriginReader::default(),
    });
    let server_app = build_pg_license_server_router(server_state.clone(), ids.auth());

    // Self-hosted mode returns 404 for all server routes.
    let disabled_server_app = build_pg_license_server_router(client_state.clone(), ids.auth());
    let dummy_inst = Uuid::new_v4().to_string();
    for (method, path, body) in [
        (
            "GET",
            format!("/enterprise-license/{lic_id}/active-usage"),
            None,
        ),
        (
            "POST",
            "/enterprise-license/validate".to_string(),
            Some(json!({"licenseKey":"k","instanceId":dummy_inst})),
        ),
        (
            "POST",
            "/enterprise-license/report-user-count".to_string(),
            Some(json!({"licenseKey":"k","instanceId":dummy_inst,"userCount":1})),
        ),
        (
            "POST",
            format!("/enterprise-license/{lic_id}/offline-token"),
            Some(json!({"instanceId":dummy_inst})),
        ),
        (
            "POST",
            format!("/enterprise-license/{lic_id}/send-license-email"),
            None,
        ),
        (
            "POST",
            format!("/enterprise-license/{lic_id}/revoke-page-links"),
            None,
        ),
        (
            "POST",
            "/enterprise-license-page/details".to_string(),
            Some(json!({"token":"t"})),
        ),
        (
            "POST",
            "/enterprise-license-page/license-key".to_string(),
            Some(json!({"token":"t"})),
        ),
        (
            "POST",
            "/enterprise-license-page/offline-token".to_string(),
            Some(json!({"token":"t"})),
        ),
        (
            "POST",
            "/enterprise-license-page/request-link".to_string(),
            Some(json!({"email":"a@b.c"})),
        ),
    ] {
        assert_eq!(
            send(&disabled_server_app, method, &path, &[admin], body)
                .await?
                .0,
            StatusCode::NOT_FOUND
        );
    }

    // Validate: blank key, expired key, unknown key, valid key.
    let inst_uuid = Uuid::new_v4().to_string();
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license/validate",
            &[],
            Some(json!({"licenseKey": "  ", "instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license/validate",
            &[],
            Some(json!({"licenseKey": "expired-key-1", "instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license/validate",
            &[],
            Some(json!({"licenseKey": "nope", "instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, body) = send(
        &server_app,
        "POST",
        "/enterprise-license/validate",
        &[],
        Some(json!({"licenseKey": "cloud-key-1", "instanceId": inst_uuid, "host": "h1.example", "version": "18.7.0"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["companyName"], "CloudCo");

    // Report user count: blank key, missing license, valid.
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license/report-user-count",
            &[],
            Some(json!({"licenseKey":"","instanceId":inst_uuid,"userCount":1}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license/report-user-count",
            &[],
            Some(json!({"licenseKey":"missing","instanceId":inst_uuid,"userCount":1}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, body) = send(
        &server_app,
        "POST",
        "/enterprise-license/report-user-count",
        &[],
        Some(json!({
            "licenseKey": "cloud-key-1",
            "userCount": 2,
            "instanceId": inst_uuid,
            "host": "h1.example",
            "version": "18.7.0",
            "userEmailHashes": ["u1", "u2"],
            "masterAdminEmails": ["boss@example.com"]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["aggregatedUserCount"], 2);

    // Active usage: auth checks, bad UUID, not found, valid.
    assert_eq!(
        send(
            &server_app,
            "GET",
            &format!("/enterprise-license/{lic_id}/active-usage"),
            &[user],
            None
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &server_app,
            "GET",
            "/enterprise-license/not-a-uuid/active-usage",
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &server_app,
            "GET",
            &format!("/enterprise-license/{}/active-usage", Uuid::new_v4()),
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    let (st, body) = send(
        &server_app,
        "GET",
        &format!("/enterprise-license/{lic_id}/active-usage"),
        &[admin],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["licenseId"], lic_id.to_string());

    // Admin offline-token: auth, bad UUID, missing license, expired, invalid instanceId, success, missing signing key.
    assert_eq!(
        send(
            &server_app,
            "POST",
            &format!("/enterprise-license/{lic_id}/offline-token"),
            &[user],
            Some(json!({"instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license/bad/offline-token",
            &[admin],
            Some(json!({"instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            &format!("/enterprise-license/{}/offline-token", Uuid::new_v4()),
            &[admin],
            Some(json!({"instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            &format!("/enterprise-license/{expired_lic_id}/offline-token"),
            &[admin],
            Some(json!({"instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            &format!("/enterprise-license/{lic_id}/offline-token"),
            &[admin],
            Some(json!({"instanceId":"bad-uuid"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, body) = send(
        &server_app,
        "POST",
        &format!("/enterprise-license/{lic_id}/offline-token"),
        &[admin],
        Some(json!({"instanceId": inst_uuid, "environment": "production"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(body["licenseToken"].as_str().is_some());

    // Missing signing key -> 400.
    let no_key_app = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: server_state.store.clone(),
            provider: client_provider.clone(),
            signing_key: None,
            rate_limiter: limiter.clone(),
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    assert_eq!(
        send(
            &no_key_app,
            "POST",
            &format!("/enterprise-license/{lic_id}/offline-token"),
            &[admin],
            Some(json!({"instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &no_key_app,
            "POST",
            "/enterprise-license-page/offline-token",
            &[],
            Some(json!({"token": portal_token, "instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Send email & revoke links.
    assert_eq!(
        send(
            &server_app,
            "POST",
            &format!("/enterprise-license/{lic_id}/send-license-email"),
            &[user],
            None
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license/bad/send-license-email",
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            &format!("/enterprise-license/{}/send-license-email", Uuid::new_v4()),
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            &format!("/enterprise-license/{lic_id}/send-license-email"),
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Portal routes: details, key, offline-token, request-link.
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license-page/details",
            &[],
            Some(json!({"token": "unknown"}))
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license-page/details",
            &[],
            Some(json!({"token": portal_token}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license-page/license-key",
            &[],
            Some(json!({"token": "unknown"}))
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    let (st, body) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/license-key",
        &[],
        Some(json!({"token": portal_token})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["licenseKey"], "cloud-key-1");
    // It is shown when that cannot be recorded too, and the log says what is missing (#17876).
    let history = r#"ALTER TABLE "EnterpriseLicenseActivity""#;
    let refuse = format!(r#"{history} ADD CONSTRAINT "refused" CHECK (false) NOT VALID"#);
    sqlx::query(sqlx::AssertSqlSafe(refuse))
        .execute(&pool)
        .await?;
    let (logged, guard) = Logged::start();
    let (st, body) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/license-key",
        &[],
        Some(json!({"token": portal_token})),
    )
    .await?;
    drop(guard);
    assert_eq!(
        (st, &body["licenseKey"]),
        (StatusCode::OK, &json!("cloud-key-1"))
    );
    let missing = format!(
        "Enterprise license server: could not record {ACTIVITY_LICENSE_KEY_SHOWN} for license {lic_id}"
    );
    assert_eq!(logged.with(&missing).len(), 1);
    let allow = format!(r#"{history} DROP CONSTRAINT "refused""#);
    sqlx::query(sqlx::AssertSqlSafe(allow))
        .execute(&pool)
        .await?;

    // Portal offline-token validations: missing instanceId, bad instanceId, unknown token, expired license, success, 10-install limit!
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license-page/offline-token",
            &[],
            Some(json!({"token": portal_token}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license-page/offline-token",
            &[],
            Some(json!({"token": portal_token, "instanceId": "bad"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license-page/offline-token",
            &[],
            Some(json!({"token": "unknown", "instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license-page/offline-token",
            &[],
            Some(json!({"token": expired_portal_token, "instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license-page/offline-token",
            &[],
            Some(json!({"token": portal_token, "instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    for _ in 1..MAX_SELF_SERVED_OFFLINE_INSTALLATIONS {
        server_state
            .store
            .record_activity(
                lic_id,
                ACTIVITY_OFFLINE_TOKEN_ISSUED,
                Some(&Uuid::new_v4().to_string()),
                None,
                None,
            )
            .await?;
    }
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license-page/offline-token",
            &[],
            Some(json!({"token": portal_token, "instanceId": Uuid::new_v4().to_string()}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license-page/request-link",
            &[],
            Some(json!({"email": "buyer@cloud.test"}))
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Revoke links (forbidden, bad id, missing license, ok).
    assert_eq!(
        send(
            &server_app,
            "POST",
            &format!("/enterprise-license/{lic_id}/revoke-page-links"),
            &[user],
            None
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license/bad/revoke-page-links",
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            &format!("/enterprise-license/{}/revoke-page-links", Uuid::new_v4()),
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            &format!("/enterprise-license/{lic_id}/revoke-page-links"),
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Instance cap refusal on both /validate and /report-user-count.
    let cap_lic_id = insert_license(
        &pool,
        "cap-key-1",
        "CapCo",
        now + ChronoDuration::days(90),
        Some(25),
    )
    .await?;
    for _ in 0..MAX_INSTANCES_PER_LICENSE {
        let extra = Uuid::new_v4().to_string();
        assert!(server_state
            .store
            .upsert_instance(&UpsertLicenseInstance {
                license_id: cap_lic_id,
                instance_id: &extra,
                host: None,
                version: None,
                user_count: Some(1),
                user_email_hashes: None,
                master_admin_emails: None,
                last_reported_at: Some(now),
            })
            .await?
            .is_ok());
    }
    let overflow_inst = Uuid::new_v4().to_string();
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license/validate",
            &[],
            Some(json!({"licenseKey": "cap-key-1", "instanceId": overflow_inst}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &server_app,
            "POST",
            "/enterprise-license/report-user-count",
            &[],
            Some(json!({"licenseKey": "cap-key-1", "instanceId": overflow_inst, "userCount": 1}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // ---- 3. run_report_user_count worker helper ----
    // Billing mode -> no-op.
    let billing_store = PgLicenseStore::from_env(
        pool.clone(),
        &EnvSource::from_pairs([("BILLING_ENABLED", "true")]),
    );
    let out =
        run_report_user_count(&billing_store, &client_provider, &EnvSource::new(), now).await?;
    assert!(!out.reported);

    // Explicitly disabled user-count report -> no-op (default URL otherwise points at oneuptime.com).
    client_store.set_client_license_key("my-key").await?;
    let disabled_env = EnvSource::from_pairs([("ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL", "off")]);
    let out = run_report_user_count(&client_store, &client_provider, &disabled_env, now).await?;
    assert!(!out.reported);

    // Spin up a local mock HTTP server answering report-user-count (200 and 500).
    let mock_router = Router::new()
        .route(
            "/ok",
            post(|| async {
                Json(json!({
                    "companyName": "SyncedCo",
                    "expiresAt": (Utc::now() + ChronoDuration::days(45)).to_rfc3339(),
                    "userLimit": 40,
                    "aggregatedUserCount": 7,
                    "isEvaluation": false
                }))
            }),
        )
        .route(
            "/fail",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route("/empty", post(|| async { Json(json!({})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let ok_env = EnvSource::from_pairs([
        (
            "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
            format!("http://{addr}/ok").as_str(),
        ),
        ("ENVIRONMENT", "test"),
        ("HOST", "selfhosted.example"),
        ("APP_VERSION", "18.7.0"),
    ]);
    let ok_before =
        ou_runtime::app_metrics::access::LICENSE_SYNC_COUNT.sum_of(&[("outcome", "success")]);
    let out = run_report_user_count(&client_store, &client_provider, &ok_env, now).await?;
    assert!(out.reported);
    assert_eq!(out.aggregated_user_count, Some(7));
    assert_eq!(
        ou_runtime::app_metrics::access::LICENSE_SYNC_COUNT.sum_of(&[("outcome", "success")]),
        ok_before + 1.0
    );

    let empty_before =
        ou_runtime::app_metrics::access::LICENSE_SYNC_COUNT.sum_of(&[("outcome", "empty")]);
    let empty_env = EnvSource::from_pairs([
        (
            "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
            format!("http://{addr}/empty").as_str(),
        ),
        ("ENVIRONMENT", "test"),
    ]);
    let empty_out = run_report_user_count(&client_store, &client_provider, &empty_env, now).await?;
    assert!(empty_out.reported);
    assert_eq!(
        ou_runtime::app_metrics::access::LICENSE_SYNC_COUNT.sum_of(&[("outcome", "empty")]),
        empty_before + 1.0
    );

    let err_before =
        ou_runtime::app_metrics::access::LICENSE_SYNC_COUNT.sum_of(&[("outcome", "error")]);
    let fail_env = EnvSource::from_pairs([
        (
            "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
            format!("http://{addr}/fail").as_str(),
        ),
        ("ENVIRONMENT", "test"),
    ]);
    assert!(
        run_report_user_count(&client_store, &client_provider, &fail_env, now)
            .await
            .is_err()
    );
    assert_eq!(
        ou_runtime::app_metrics::access::LICENSE_SYNC_COUNT.sum_of(&[("outcome", "error")]),
        err_before + 1.0
    );

    // Offline-token-only installation (no license key) -> no-op.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "enterpriseLicenseKey" = NULL WHERE _id = '00000000-0000-0000-0000-000000000000'"#)
        .execute(&pool)
        .await?;
    let out = run_report_user_count(&client_store, &client_provider, &ok_env, now).await?;
    assert!(!out.reported);
    srv_handle.abort();

    // Closed-pool run_report_user_count error path (covers lic_err_str).
    let closed_store = Arc::new(PgLicenseStore::new(closed_pool().await));
    assert!(
        run_report_user_count(&closed_store, &client_provider, &ok_env, now)
            .await
            .is_err()
    );

    // ---- 4. Closed-pool DB error paths & rate limiting ----
    let closed_client = build_pg_license_client_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: false,
            store: closed_store.clone(),
            provider: client_provider.clone(),
            signing_key: None,
            rate_limiter: limiter.clone(),
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    assert_eq!(
        send(
            &closed_client,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({"licenseKey":"k"}))
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(
            &closed_client,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({"licenseToken":"t"}))
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    let closed_server = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: closed_store.clone(),
            provider: client_provider.clone(),
            signing_key: Some(kp.clone()),
            rate_limiter: limiter.clone(),
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    for (method, path, body) in [
        (
            "GET",
            format!("/enterprise-license/{lic_id}/active-usage"),
            None,
        ),
        (
            "POST",
            "/enterprise-license/validate".to_string(),
            Some(json!({"licenseKey":"k","instanceId": inst_uuid})),
        ),
        (
            "POST",
            "/enterprise-license/report-user-count".to_string(),
            Some(json!({"licenseKey":"k","instanceId": inst_uuid,"userCount":1})),
        ),
        (
            "POST",
            format!("/enterprise-license/{lic_id}/offline-token"),
            Some(json!({"instanceId": inst_uuid})),
        ),
        (
            "POST",
            format!("/enterprise-license/{lic_id}/send-license-email"),
            None,
        ),
        (
            "POST",
            format!("/enterprise-license/{lic_id}/revoke-page-links"),
            None,
        ),
        (
            "POST",
            "/enterprise-license-page/details".to_string(),
            Some(json!({"token":"t"})),
        ),
        (
            "POST",
            "/enterprise-license-page/license-key".to_string(),
            Some(json!({"token":"t"})),
        ),
        (
            "POST",
            "/enterprise-license-page/offline-token".to_string(),
            Some(json!({"token":"t","instanceId": inst_uuid})),
        ),
    ] {
        assert_eq!(
            send(&closed_server, method, &path, &[admin], body).await?.0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    // Trigger rate limit (429) on validate, report-user-count, and license-page routes!
    let tight_env = EnvSource::from_pairs([
        (
            "ENTERPRISE_LICENSE_VALIDATE_RATE_LIMIT_PER_IP_PER_WINDOW",
            "1",
        ),
        (
            "ENTERPRISE_LICENSE_REPORT_USER_COUNT_RATE_LIMIT_PER_IP_PER_WINDOW",
            "1",
        ),
        ("ENTERPRISE_LICENSE_PAGE_RATE_LIMIT_PER_IP_PER_WINDOW", "1"),
    ]);
    let tight_limiter = Arc::new(LicenseServerRateLimiter::from_env(
        Arc::new(LocalCacheBackend::new(64)),
        &tight_env,
    ));
    let tight_app = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: server_state.store.clone(),
            provider: client_provider.clone(),
            signing_key: Some(kp),
            rate_limiter: tight_limiter,
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    let ip_hdr = [("x-forwarded-for", "198.51.100.7")];
    let _ = send(
        &tight_app,
        "POST",
        "/enterprise-license/validate",
        &ip_hdr,
        Some(json!({"licenseKey":"cloud-key-1","instanceId": inst_uuid})),
    )
    .await?;
    assert_eq!(
        send(
            &tight_app,
            "POST",
            "/enterprise-license/validate",
            &ip_hdr,
            Some(json!({"licenseKey":"cloud-key-1","instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let _ = send(
        &tight_app,
        "POST",
        "/enterprise-license/report-user-count",
        &ip_hdr,
        Some(json!({"licenseKey":"cloud-key-1","instanceId": inst_uuid,"userCount":1})),
    )
    .await?;
    assert_eq!(
        send(
            &tight_app,
            "POST",
            "/enterprise-license/report-user-count",
            &ip_hdr,
            Some(json!({"licenseKey":"cloud-key-1","instanceId": inst_uuid,"userCount":1}))
        )
        .await?
        .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let _ = send(
        &tight_app,
        "POST",
        "/enterprise-license-page/details",
        &ip_hdr,
        Some(json!({"token":"tok1"})),
    )
    .await?;
    assert_eq!(
        send(
            &tight_app,
            "POST",
            "/enterprise-license-page/details",
            &ip_hdr,
            Some(json!({"token":"tok1"}))
        )
        .await?
        .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        send(
            &tight_app,
            "POST",
            "/enterprise-license-page/license-key",
            &ip_hdr,
            Some(json!({"token":"tok1"}))
        )
        .await?
        .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        send(
            &tight_app,
            "POST",
            "/enterprise-license-page/offline-token",
            &ip_hdr,
            Some(json!({"token":"tok1","instanceId": inst_uuid}))
        )
        .await?
        .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        send(
            &tight_app,
            "POST",
            "/enterprise-license-page/request-link",
            &ip_hdr,
            Some(json!({"email":"a@b.c"}))
        )
        .await?
        .0,
        StatusCode::TOO_MANY_REQUESTS
    );

    // PublicMessageRateLimit (EnterpriseLicensePageLink): per-contact (Gmail dot/+tag
    // normalized) and per-IP caps return 429 with Retry-After + Cache-Control: no-store,
    // while invalid emails still return 200 (anti-enumeration, #14689).
    let link_env = EnvSource::from_pairs([
        (
            "PUBLIC_MESSAGE_RATE_LIMIT_ENTERPRISE_LICENSE_PAGE_LINKS_PER_IP",
            "3",
        ),
        (
            "PUBLIC_MESSAGE_RATE_LIMIT_ENTERPRISE_LICENSE_PAGE_LINKS_PER_CONTACT",
            "2",
        ),
    ]);
    let link_limiter = Arc::new(LicenseServerRateLimiter::from_env(
        Arc::new(LocalCacheBackend::new(64)),
        &link_env,
    ));
    let link_app = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: server_state.store.clone(),
            provider: client_provider.clone(),
            signing_key: None,
            rate_limiter: link_limiter,
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    let ask_link = |ip: &str, email: &str| {
        let app = link_app.clone();
        let ip = ip.to_string();
        let email = email.to_string();
        async move {
            let req = axum::http::Request::builder()
                .method("POST")
                .uri("/enterprise-license-page/request-link")
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .header("x-forwarded-for", ip)
                .body(axum::body::Body::from(
                    json!({ "email": email }).to_string(),
                ))?;
            let resp = app.oneshot(req).await?;
            let status = resp.status();
            let retry_after = resp.headers().get(axum::http::header::RETRY_AFTER).cloned();
            let cache_control = resp
                .headers()
                .get(axum::http::header::CACHE_CONTROL)
                .cloned();
            let bytes = http_body_util::BodyExt::collect(resp.into_body())
                .await?
                .to_bytes();
            let body: serde_json::Value = serde_json::from_slice(&bytes)?;
            Result::<_, Box<dyn std::error::Error>>::Ok((status, retry_after, cache_control, body))
        }
    };

    assert_eq!(
        ask_link("203.0.113.1", "a.d.a@gmail.com").await?.0,
        StatusCode::OK
    );
    assert_eq!(
        ask_link("203.0.113.2", "ada+work@gmail.com").await?.0,
        StatusCode::OK
    );
    let (status, retry_after, cache_control, body) =
        ask_link("203.0.113.3", "ada@gmail.com").await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(retry_after.is_some());
    assert_eq!(
        cache_control.as_ref().and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        body["error"],
        "Too many license page links asked for this email address in the last hour. Please use the link in the latest email, or try again later."
    );

    for addr in ["u1@example.com", "u2@example.com", "u3@example.com"] {
        assert_eq!(ask_link("198.51.100.44", addr).await?.0, StatusCode::OK);
    }
    let (status, retry_after, cache_control, body) =
        ask_link("198.51.100.44", "u4@example.com").await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(retry_after.is_some());
    assert_eq!(
        cache_control.as_ref().and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        body["error"],
        "Too many license page links asked for from your network. Please wait a few minutes and try again."
    );
    // Invalid email bypasses email counting and still returns 200.
    assert_eq!(
        ask_link("198.51.100.44", "not-an-email").await?.0,
        StatusCode::OK
    );
    // Request with no X-Forwarded-For and no socket peer falls back to the shared "unknown" client.
    let no_ip_req = axum::http::Request::builder()
        .method("POST")
        .uri("/enterprise-license-page/request-link")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(
            json!({ "email": "anon@example.com" }).to_string(),
        ))?;
    assert_eq!(
        link_app.clone().oneshot(no_ip_req).await?.status(),
        StatusCode::OK
    );

    Ok(())
}

#[tokio::test]
async fn pg_enterprise_licensing_seat_limits_and_marketplace_billing() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (kp, _, ring) = make_keypair_and_ring()?;
    let now = Utc::now();

    // Formatting and never-downgrade ranking helpers.
    assert_eq!(format_u64_commas(1234567), "1,234,567");
    assert!(format_seat_limit_reached_message(1000, 1000).contains("1,000-user"));
    let mk_snap = |status, ver, exp: Option<chrono::DateTime<Utc>>| LicenseSnapshot {
        status,
        verification: ver,
        source: LicenseTokenSource::Database,
        reason: None,
        message: None,
        company_name: None,
        user_limit: None,
        is_evaluation: false,
        features: std::collections::BTreeSet::new(),
        expires_at: exp,
        grace_ends_at: None,
        can_be_white_labelled: false,
        environment: None,
        valid_until_ms: 0,
    };
    let valid_ver = mk_snap(
        LicenseStatus::Valid,
        LicenseVerification::Verified,
        Some(now + ChronoDuration::days(30)),
    );
    let valid_unver = mk_snap(
        LicenseStatus::Valid,
        LicenseVerification::UnverifiedLegacy,
        Some(now + ChronoDuration::days(30)),
    );
    let valid_none = mk_snap(LicenseStatus::Valid, LicenseVerification::None, None);
    let valid_later = mk_snap(
        LicenseStatus::Valid,
        LicenseVerification::Verified,
        Some(now + ChronoDuration::days(60)),
    );
    let expired = mk_snap(
        LicenseStatus::Expired,
        LicenseVerification::Verified,
        Some(now - ChronoDuration::days(40)),
    );
    let missing = mk_snap(LicenseStatus::Missing, LicenseVerification::None, None);
    let invalid = mk_snap(LicenseStatus::Invalid, LicenseVerification::None, None);
    assert!(license_may_replace(&valid_ver, &valid_ver, true));
    assert!(!license_may_replace(&valid_ver, &invalid, false));
    assert!(license_may_replace(&expired, &valid_ver, false));
    assert!(!license_may_replace(&valid_ver, &expired, false));
    assert!(license_may_replace(&valid_unver, &valid_ver, false));
    assert!(!license_may_replace(&valid_ver, &valid_unver, false));
    assert!(license_may_replace(&valid_ver, &valid_later, false));
    // Node LicenseRanking.ts: a DIFFERENT valid token may shorten expiry (corrected license);
    // only the SAME token or a fall-back to trial compares effective end!
    assert!(license_may_replace(&valid_later, &valid_ver, false));
    assert!(!license_may_replace(&valid_later, &valid_ver, true));
    assert!(license_may_replace(
        &valid_none,
        &mk_snap(LicenseStatus::Valid, LicenseVerification::None, Some(now)),
        true
    ));
    // Node LicenseRanking.ts: missing effective end on either side cannot prove a shortening, so candidate is accepted.
    assert!(license_may_replace(
        &mk_snap(LicenseStatus::Valid, LicenseVerification::None, Some(now)),
        &valid_none,
        true
    ));
    assert!(license_may_replace(
        &missing,
        &mk_snap(LicenseStatus::Trial, LicenseVerification::None, None),
        false
    ));

    // Exercise all snapshot conversions.
    for (status, ver, src) in [
        (
            LicenseStatus::Valid,
            LicenseVerification::Verified,
            LicenseTokenSource::Database,
        ),
        (
            LicenseStatus::Grace,
            LicenseVerification::UnverifiedLegacy,
            LicenseTokenSource::Env,
        ),
        (
            LicenseStatus::Trial,
            LicenseVerification::None,
            LicenseTokenSource::File,
        ),
        (
            LicenseStatus::Expired,
            LicenseVerification::None,
            LicenseTokenSource::None,
        ),
        (
            LicenseStatus::Invalid,
            LicenseVerification::None,
            LicenseTokenSource::None,
        ),
        (
            LicenseStatus::Missing,
            LicenseVerification::None,
            LicenseTokenSource::None,
        ),
    ] {
        let mut s = mk_snap(status, ver, None);
        s.source = src;
        s.features.insert(ou_ee::license::EnterpriseFeature::Scim);
        let converted = to_app_license_snapshot(&s, Some(CloudMarketplace::Aws));
        assert!(converted.marketplace.is_none());
    }

    // Store with marketplace billing in GlobalConfig.
    let store = Arc::new(PgLicenseStore::from_env(
        pool.clone(),
        &EnvSource::from_pairs([
            ("ENTERPRISE_MARKETPLACE", "aws"),
            ("ENTERPRISE_LICENSE_VALIDATION_URL", "http://127.0.0.1:9/v"),
            ("ENVIRONMENT", "test"),
        ]),
    ));
    assert_eq!(store.validation_url(), "http://127.0.0.1:9/v");
    let mkt_json = json!({
        "version": 1,
        "marketplace": "AWS",
        "verifiedAt": now.to_rfc3339(),
        "pendingReports": []
    });
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "enterpriseMarketplaceBilling" = $1 WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(&mkt_json)
    .execute(&pool)
    .await?;
    let provider = Arc::new(LicenseProvider::new(store.clone(), ring.clone()));
    let licensing = PgEnterpriseLicensing::new(store.clone(), provider.clone());
    assert!(licensing.cached_snapshot().is_none());
    let snap = licensing.snapshot().await?;
    assert_eq!(
        snap.status,
        ou_app::licensing::EnterpriseLicenseStatus::Valid
    );
    assert_eq!(snap.marketplace, Some(CloudMarketplace::Aws));
    let billed = "Licensed through AWS Marketplace: every user is billed by the hour on your AWS Marketplace account.";
    assert_eq!(snap.message.as_deref(), Some(billed));
    assert_eq!(snap.company_name, None);
    assert!(licensing.cached_snapshot().is_some());
    // Unlimited marketplace license -> seat_usage is_enforced = false, allows new user.
    let seats = licensing.seat_usage().await?.ok_or("expected seat usage")?;
    assert!(!seats.is_enforced);
    EnterpriseLicensing::assert_seat_available_for_new_user(&licensing).await?;
    SeatLimitChecker::assert_seat_available_for_new_user(&licensing).await?;

    // Check other marketplace parsers.
    for val in ["azure", "gcp", "unknown-mkt"] {
        store.configure_from_env(&EnvSource::from_pairs([("ENTERPRISE_MARKETPLACE", val)]));
    }

    // Install a 2-seat verified license and insert 2 users -> seat limit enforced & blocks 3rd user!
    store.configure_from_env(&EnvSource::from_pairs([("BILLING_ENABLED", "false")]));
    let inst_id = store.ensure_instance_id().await?;
    let (_, tok_2seats) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-2seats".to_string(),
            license_key: "key-2".to_string(),
            company_name: "TwoSeatCo".to_string(),
            user_limit: Some(2),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(30)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: Some(inst_id.to_string()),
            environment: None,
            can_be_white_labelled: None,
        },
    )?;
    store.set_client_license_token(&tok_2seats).await?;
    provider.invalidate();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin", "isDisabled")
           VALUES ($1, 1, 'u1@two.test', 'u1', true, false),
                  ($2, 1, 'u2@two.test', 'u2', false, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let seats = licensing.seat_usage().await?.ok_or("expected seat usage")?;
    assert!(seats.is_enforced);
    assert_eq!(seats.seats_in_use, 2);
    assert_eq!(seats.seats_remaining, Some(0));
    assert!(!seats.has_seat_for_new_user);
    assert!(
        EnterpriseLicensing::assert_seat_available_for_new_user(&licensing)
            .await
            .is_err()
    );
    assert!(
        SeatLimitChecker::assert_seat_available_for_new_user(&licensing)
            .await
            .is_err()
    );

    // Billing enabled -> seat_usage returns None.
    store.configure_from_env(&EnvSource::from_pairs([("BILLING_ENABLED", "true")]));
    assert!(licensing.seat_usage().await?.is_none());

    // Closed pool -> snapshot returns Err, read_seat_inputs empty row fallback.
    let closed_store = Arc::new(PgLicenseStore::new(closed_pool().await));
    let closed_prov = Arc::new(LicenseProvider::new(closed_store.clone(), ring.clone()));
    let closed_lic = PgEnterpriseLicensing::new(closed_store, closed_prov);
    assert!(closed_lic.snapshot().await.is_err());
    assert!(closed_lic.seat_usage().await?.is_none());

    // Empty GlobalConfig row -> read_seat_inputs / read_client_license return None.
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    assert_eq!(store.read_seat_inputs().await?, (None, None, Vec::new()));
    assert_eq!(store.read_client_license().await?, (None, None, None));

    // Also verify ENTERPRISE_LICENSE_SERVER_URL fallback in run_report_user_count.
    let report_mock = Router::new().route(
        "/api/enterprise-license/report-user-count",
        post(|| async { Json(json!({ "currentUserCount": 2 })) }),
    );
    let r_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let r_addr = r_listener.local_addr()?;
    let r_srv = tokio::spawn(async move {
        let _ = axum::serve(r_listener, report_mock).await;
    });
    sqlx::query(r#"INSERT INTO "GlobalConfig" (_id, version) VALUES ('00000000-0000-0000-0000-000000000000', 1)"#)
        .execute(&pool)
        .await?;
    store.configure_from_env(&EnvSource::from_pairs([("BILLING_ENABLED", "false")]));
    store.set_client_license_key("key-report").await?;
    let out = run_report_user_count(
        &store,
        &provider,
        &EnvSource::from_pairs([
            (
                "ENTERPRISE_LICENSE_SERVER_URL",
                format!("http://{r_addr}").as_str(),
            ),
            ("ENVIRONMENT", "test"),
        ]),
        now,
    )
    .await?;
    assert!(out.reported);
    assert_eq!(out.aggregated_user_count, Some(2));
    r_srv.abort();

    // Cover license_may_replace Invalid status rank, key-rotation decrypt, apply_client_sync with token,
    // parse_optional_rfc3339(None), validation server unreachable / "message" error, refresh failure & closed DB,
    // and seat_usage error branches on closed store / dropped User table.
    assert!(license_may_replace(&invalid, &valid_ver, false));

    // Key rotation: encrypt under old secret, decrypt under rotated (new + previous) secret!
    store.configure_from_env(&EnvSource::from_pairs([(
        "ENCRYPTION_SECRET",
        "old-rot-sec",
    )]));
    store.set_client_license_key("rot-key-123").await?;
    store
        .apply_client_sync(&LicenseSyncUpdate {
            license_token: Some("synced-tok-123".to_string()),
            expires_at: None,
            company_name: Some("RotCo".to_string()),
            user_limit: Some(10),
            update_user_limit: true,
            is_evaluation: Some(false),
            current_user_count: None,
            user_count_updated_at: None,
            instances: None,
        })
        .await?;
    store.configure_from_env(&EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", "new-rot-sec"),
        ("ENCRYPTION_SECRET_PREVIOUS", "old-rot-sec"),
    ]));
    let (_, dec_key, dec_tok) = store.read_client_license().await?;
    assert_eq!(dec_key.as_deref(), Some("rot-key-123"));
    assert_eq!(dec_tok.as_deref(), Some("synced-tok-123"));

    // Validation server returning 400 {"message": ...}, 200 without expiresAt, and unreachable URL on refresh.
    let msg_mock = Router::new().route(
        "/api/enterprise-license/validate",
        post(|Json(body): Json<Value>| async move {
            if body["licenseKey"].as_str() == Some("msg-fail") {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "message": "Message only failure" })),
                );
            }
            (
                StatusCode::OK,
                Json(json!({
                    "companyName": "NoExpCo",
                    "userLimit": 10
                })),
            )
        }),
    );
    let m_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let m_addr = m_listener.local_addr()?;
    let m_srv = tokio::spawn(async move {
        let _ = axum::serve(m_listener, msg_mock).await;
    });
    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let limiter = Arc::new(LicenseServerRateLimiter::from_env(
        Arc::new(LocalCacheBackend::new(64)),
        &EnvSource::new(),
    ));
    store.configure_from_env(&EnvSource::from_pairs([
        (
            "ENTERPRISE_LICENSE_VALIDATION_URL",
            format!("http://{m_addr}/api/enterprise-license/validate").as_str(),
        ),
        ("ENVIRONMENT", "test"),
    ]));
    let client_app = build_pg_license_client_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: false,
            store: store.clone(),
            provider: provider.clone(),
            signing_key: None,
            rate_limiter: limiter.clone(),
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    let (st, val) = send(
        &client_app,
        "POST",
        "/global-config/license",
        &[admin],
        Some(json!({ "licenseKey": "msg-fail" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(val["error"], "Message only failure");

    // 200 without expiresAt (covers parse_optional_rfc3339(None))
    let (st, _) = send(
        &client_app,
        "POST",
        "/global-config/license",
        &[admin],
        Some(json!({ "licenseKey": "ok-no-exp" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    m_srv.abort();

    // Unreachable validation server on refresh covers send error (1533-1538) + refresh Err return (1802).
    store.configure_from_env(&EnvSource::from_pairs([
        (
            "ENTERPRISE_LICENSE_VALIDATION_URL",
            "http://127.0.0.1:1/api/enterprise-license/validate",
        ),
        ("ENVIRONMENT", "test"),
    ]));
    assert_eq!(
        send(
            &client_app,
            "POST",
            "/global-config/license/refresh",
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Closed pool on refresh hits read_client_license Err (1783).
    let closed_store2 = Arc::new(PgLicenseStore::new(closed_pool().await));
    let closed_prov2 = Arc::new(LicenseProvider::new(closed_store2.clone(), ring.clone()));
    let closed_app = build_pg_license_client_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: false,
            store: closed_store2.clone(),
            provider: closed_prov2,
            signing_key: None,
            rate_limiter: limiter,
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    assert_eq!(
        send(
            &closed_app,
            "POST",
            "/global-config/license/refresh",
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    // seat_usage error branches: 1) cached valid snapshot + closed store -> read_seat_inputs Err (1243);
    // 2) valid GlobalConfig + dropped User table -> count_local_users Err (1248).
    let valid_mem_loader = Arc::new(ou_ee::license::InMemoryLicenseInputsLoader::new(
        ou_ee::license::LicenseInputs {
            instance_id: Some(inst_id.to_string()),
            db_token: Some(tok_2seats),
            ..ou_ee::license::LicenseInputs::default()
        },
    ));
    let valid_mem_prov = Arc::new(LicenseProvider::new(valid_mem_loader, ring));
    let lic_closed_store = PgEnterpriseLicensing::new(closed_store2, valid_mem_prov.clone());
    assert!(lic_closed_store.seat_usage().await.is_err());
    // Nobody gets an account while nothing can say whether a seat is free.
    let seat = EnterpriseLicensing::assert_seat_available_for_new_user(&lic_closed_store).await;
    assert!(
        matches!(seat, Err(ou_db_pg::DbError::Database(_))),
        "{seat:?}"
    );

    sqlx::query(r#"DROP TABLE "User" CASCADE"#)
        .execute(&pool)
        .await?;
    let lic_no_user_tbl = PgEnterpriseLicensing::new(store, valid_mem_prov);
    assert!(lic_no_user_tbl.seat_usage().await.is_err());
    Ok(())
}

#[tokio::test]
async fn pg_license_mailer_legacy_reports_offline_env_and_downgrade_refusal() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (kp, _, ring) = make_keypair_and_ring()?;
    let kp = Arc::new(kp);
    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let now = Utc::now();

    let store = Arc::new(PgLicenseStore::new(pool.clone()));
    // Reconcile unknown license returns 0.
    assert_eq!(store.reconcile_license_usage(Uuid::new_v4(), now).await?, 0);

    // 1. No-recipients license: both send_license_email_now & process_expiry_reminders record NoRecipients.
    let no_contact_lic = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicense"
           (_id, version, "companyName", "licenseKey", email, "otherContactEmails", "expiresAt",
            "isEvaluationLicense", "canBeWhiteLabelled", "isLicenseEmailPending")
           VALUES ($1, 1, 'NoContactCo', 'no-contact-key', NULL, NULL, $2, false, false, true)"#,
    )
    .bind(no_contact_lic)
    .bind(now + ChronoDuration::days(7) - ChronoDuration::hours(1))
    .execute(&pool)
    .await?;
    let mailer_ok = Arc::new(TestLicenseMailer::ok());
    store.set_mailer(Some(mailer_ok.clone()), "https://oneuptime.test");
    let url = "https://oneuptime.test";
    // A new license with no contact waits for one; its reminder goes to nobody.
    assert_eq!(
        store
            .process_pending_customer_emails_with_mailer(Some(mailer_ok.as_ref()), url, now)
            .await?
            .waiting,
        1
    );
    assert_eq!(
        store
            .process_expiry_reminders_with_mailer(Some(mailer_ok.as_ref()), url, now)
            .await?
            .expiry_reminders,
        0
    );

    // 2. Renewal email (customerNotifiedExpiresAt IS NOT NULL) + expiry reminders with no mailer (DELIVERY_FAILED)
    //    and with partial-failure mailer.
    let renew_lic = insert_license(
        &pool,
        "renew-key-1",
        "RenewCo",
        now + ChronoDuration::days(7) - ChronoDuration::hours(1),
        Some(50),
    )
    .await?;
    sqlx::query(
        r#"UPDATE "EnterpriseLicense"
           SET "customerNotifiedExpiresAt" = $2,
               "isLicenseEmailPending" = true,
               "otherContactEmails" = 'fail@renew.test'
           WHERE _id = $1"#,
    )
    .bind(renew_lic)
    .bind(now + ChronoDuration::days(1))
    .execute(&pool)
    .await?;
    let partial_mailer = Arc::new(TestLicenseMailer::failing_for("fail@"));
    // Without a mailer, process_pending_customer_emails fails delivery and keeps pending=true (1604).
    let no_mailer = store
        .process_pending_customer_emails_with_mailer(None, "https://oneuptime.test", now)
        .await?;
    assert_eq!((no_mailer.sent, no_mailer.undelivered), (0, 1));
    store.set_mailer(Some(partial_mailer.clone()), "https://oneuptime.test");
    // Tried again the next quarter hour.
    assert_eq!(
        store
            .process_pending_customer_emails_with_mailer(
                Some(partial_mailer.as_ref()),
                "https://oneuptime.test",
                now + ChronoDuration::minutes(15),
            )
            .await?
            .sent,
        1
    );

    // Seed an instance with duplicate + new masterAdminEmails and matching notificationCopy to cover dedup branches (1693, 1699).
    let inst_admins = vec![
        "buyer@cloud.test".to_string(),
        "admin@renew.test".to_string(),
    ];
    let _ = store
        .upsert_instance(&UpsertLicenseInstance {
            license_id: renew_lic,
            instance_id: &Uuid::new_v4().to_string(),
            host: Some("dup-check.renew.test"),
            version: Some("18.9.0"),
            user_count: Some(2),
            user_email_hashes: None,
            master_admin_emails: Some(&inst_admins),
            last_reported_at: Some(now),
        })
        .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "enterpriseLicenseNotificationEmail" = 'buyer@cloud.test'
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;

    // A reminder is claimed before it is sent, as Node's was: one the mail service took for
    // nobody is not sent again for its stage.
    assert_eq!(
        store
            .process_expiry_reminders_with_mailer(None, "https://oneuptime.test", now)
            .await?
            .expiry_reminders,
        0
    );
    assert_eq!(
        store
            .process_expiry_reminders_with_mailer(
                Some(partial_mailer.as_ref()),
                "https://oneuptime.test",
                now,
            )
            .await?
            .expiry_reminders,
        0
    );
    // Clear temporary instance so legacy report-user-count test below sees 0 active instances.
    sqlx::query(r#"DELETE FROM "EnterpriseLicenseInstance" WHERE "enterpriseLicenseId" = $1"#)
        .bind(renew_lic)
        .execute(&pool)
        .await?;

    // 3. License server HTTP routes:
    //    - POST /enterprise-license/validate WITH and WITHOUT instanceId
    //    - POST /enterprise-license/report-user-count WITHOUT instanceId (legacy Node release)
    //    - POST /enterprise-license/{id}/offline-token WITH and WITHOUT environment
    //    - POST /enterprise-license/{id}/send-license-email with mailer configured
    //    - POST /enterprise-license-page/offline-token WITH environment
    //    - POST /enterprise-license-page/request-link with mailer OK, mailer FAIL, and no mailer
    let provider = Arc::new(LicenseProvider::new(store.clone(), ring.clone()));
    let limiter = Arc::new(LicenseServerRateLimiter::new(
        Arc::new(LocalCacheBackend::new(256)),
        60,
    ));
    let server_state = Arc::new(PgLicenseApiState {
        is_billing_enabled: true,
        store: store.clone(),
        provider: provider.clone(),
        signing_key: Some(kp.clone()),
        rate_limiter: limiter.clone(),
        captcha: CaptchaVerifier::new(false, None),
        request_origins: RequestOriginReader::default(),
    });
    let server_app = build_pg_license_server_router(server_state, ids.auth());

    // Legacy Node release report-user-count without instanceId -> record_legacy_user_count.
    let (st, body) = send(
        &server_app,
        "POST",
        "/enterprise-license/report-user-count",
        &[],
        Some(json!({ "licenseKey": "renew-key-1", "userCount": 7 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["currentUserCount"], json!(7));

    let (st, _) = send(
        &server_app,
        "POST",
        "/enterprise-license/validate",
        &[],
        Some(json!({ "licenseKey": "renew-key-1" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send(
        &server_app,
        "POST",
        "/enterprise-license/validate",
        &[],
        Some(json!({
            "licenseKey": "renew-key-1",
            "instanceId": Uuid::new_v4().to_string(),
            "host": "inst.renew.test",
            "version": "18.9.0",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Offline token (master admin) both WITH and WITHOUT environment.
    let (st, off_no_env) = send(
        &server_app,
        "POST",
        &format!("/enterprise-license/{renew_lic}/offline-token"),
        &[admin],
        Some(json!({ "instanceId": Uuid::new_v4().to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(off_no_env.get("environment").is_none());

    let (st, off_with_env) = send(
        &server_app,
        "POST",
        &format!("/enterprise-license/{renew_lic}/offline-token"),
        &[admin],
        Some(json!({
            "instanceId": Uuid::new_v4().to_string(),
            "environment": "production",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(off_with_env["environment"], json!("production"));

    // Send license email route with mailer configured marks pending=false.
    store.set_mailer(Some(mailer_ok.clone()), "https://oneuptime.test");
    let (st, email_resp) = send(
        &server_app,
        "POST",
        &format!("/enterprise-license/{renew_lic}/send-license-email"),
        &[admin],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(email_resp["sent"], json!(true));

    // Self-service portal offline token WITH environment.
    let (portal_tok, _) = store
        .create_access_link(renew_lic, "buyer@cloud.test", now)
        .await?;
    let (st, portal_off) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/offline-token",
        &[],
        Some(json!({
            "token": portal_tok,
            "instanceId": Uuid::new_v4().to_string(),
            "environment": "non-production",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(portal_off["environment"], json!("non-production"));

    // Request-link with mailer OK, mailer FAIL, and no mailer (waiting deterministically for each
    // background email task so coverage sees every delivery branch without racing set_mailer).
    let (st, _) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/request-link",
        &[],
        Some(json!({ "email": "buyer@cloud.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    wait_for_page_link_activities(&pool, renew_lic, 1).await?;

    store.set_mailer(
        Some(Arc::new(TestLicenseMailer::failing_for("buyer@"))),
        "https://oneuptime.test",
    );
    let (st, _) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/request-link",
        &[],
        Some(json!({ "email": "buyer@cloud.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    wait_for_page_link_activities(&pool, renew_lic, 2).await?;

    store.set_mailer(None, "");
    let (st, _) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/request-link",
        &[],
        Some(json!({ "email": "buyer@cloud.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    wait_for_page_link_activities(&pool, renew_lic, 3).await?;
    // Invalid email silently returns 200 without querying DB (no enumeration).
    let (st, _) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/request-link",
        &[],
        Some(json!({ "email": "not-an-email" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Exceeding EnterpriseLicensePageLink per-contact limit (default 5: 3 already sent above + 2 more)
    // refuses the 6th request with 429 in Node's exact words (#14689).
    for _ in 0..2 {
        let (st, _) = send(
            &server_app,
            "POST",
            "/enterprise-license-page/request-link",
            &[],
            Some(json!({ "email": "buyer@cloud.test" })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, refusal_body) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/request-link",
        &[],
        Some(json!({ "email": "buyer@cloud.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        refusal_body["error"],
        "Too many license page links asked for this email address in the last hour. Please use the link in the latest email, or try again later."
    );

    // 4. ReportUserCount never-downgrade guard: installed +90d signed token is preserved when
    //    license server returns a shorter +10d signed token, while usage figures still persist.
    let inst_id = store.ensure_instance_id().await?;
    let (_, long_tok) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: renew_lic.to_string(),
            license_key: "renew-key-1".to_string(),
            company_name: "RenewCo".to_string(),
            user_limit: Some(100),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(90)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: Some(inst_id.to_string()),
            environment: None,
            can_be_white_labelled: Some(true),
        },
    )?;
    let (_, short_tok) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: renew_lic.to_string(),
            license_key: "renew-key-1".to_string(),
            company_name: "RenewCo".to_string(),
            user_limit: Some(10),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now - ChronoDuration::days(1)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: Some(inst_id.to_string()),
            environment: None,
            can_be_white_labelled: Some(false),
        },
    )?;
    store.set_client_license_key("renew-key-1").await?;
    store
        .apply_client_sync(&LicenseSyncUpdate {
            license_token: Some(long_tok.clone()),
            company_name: Some("RenewCo".to_string()),
            expires_at: Some(now + ChronoDuration::days(90)),
            user_limit: Some(100),
            update_user_limit: true,
            is_evaluation: Some(false),
            current_user_count: None,
            user_count_updated_at: None,
            instances: None,
        })
        .await?;
    provider.invalidate();

    let short_for_srv = short_tok.clone();
    let mock_lic_srv = Router::new().route(
        "/api/enterprise-license/report-user-count",
        post(move || {
            let tok = short_for_srv.clone();
            async move {
                (
                    StatusCode::OK,
                    Json(json!({
                        "token": tok,
                        "companyName": "RenewCo",
                        "expiresAt": (Utc::now() + ChronoDuration::days(10)).to_rfc3339(),
                        "userLimit": 10,
                        "isEvaluationLicense": false,
                        "currentUserCount": 12,
                        "instances": [],
                    })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_lic_srv).await;
    });
    let report_env = EnvSource::from_pairs([
        (
            "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
            format!("http://{addr}/api/enterprise-license/report-user-count"),
        ),
        ("ENVIRONMENT", "test".to_string()),
    ]);
    let reported = run_report_user_count(&store, &provider, &report_env, now).await?;
    assert!(reported.reported);
    srv_handle.abort();

    // Installed +90d token was preserved (not downgraded to short_tok)!
    let (_, _, stored_tok) = store.read_client_license().await?;
    assert_eq!(stored_tok.as_deref(), Some(long_tok.as_str()));

    // Redirect responses are never followed by the license HTTP client (Policy::none() stays active).
    let redir_srv = Router::new().route(
        "/redirect",
        post(|| async { (StatusCode::FOUND, [("location", "/final")], "") }),
    );
    let r_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let r_addr = r_listener.local_addr()?;
    let r_handle = tokio::spawn(async move {
        let _ = axum::serve(r_listener, redir_srv).await;
    });
    let redir_env = EnvSource::from_pairs([
        (
            "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
            format!("http://{r_addr}/redirect"),
        ),
        ("ENVIRONMENT", "test".to_string()),
    ]);
    let redir_res = run_report_user_count(&store, &provider, &redir_env, now).await;
    assert!(
        redir_res.is_err_and(|e| e.contains("302")),
        "expected HTTP 302 refusal without following redirects"
    );
    r_handle.abort();

    // Guard: license & Stripe HTTP clients always wrap Client::builder() in trusting_process_roots
    // and never silently fall back to unguarded Client::default().
    for (label, src) in [
        (
            "pg_license/routes.rs",
            include_str!("../src/pg_license/routes.rs"),
        ),
        ("billing.rs", include_str!("../src/billing.rs")),
    ] {
        assert!(
            src.contains("trusting_process_roots(reqwest::Client::builder())"),
            "{label} must wrap Client::builder() in trusting_process_roots"
        );
        assert!(
            !src.contains("reqwest::Client::builder()\n"),
            "{label} must not construct an unwrapped reqwest::Client::builder()"
        );
        assert!(
            !src.contains(".build()\n        .unwrap_or_default()"),
            "{label} must not fall back to unguarded Client::default()"
        );
    }
    for (label, src) in [
        (
            "marketplace_clients/mod.rs",
            include_str!("../src/marketplace_clients/mod.rs"),
        ),
        (
            "marketplace_clients/purchase_resolver.rs",
            include_str!("../src/marketplace_clients/purchase_resolver.rs"),
        ),
    ] {
        assert!(
            src.contains("marketplace_http_client("),
            "{label} must build its HTTP client via marketplace_http_client"
        );
        assert!(
            !src.contains("Client::builder()"),
            "{label} must not construct an unwrapped Client::builder()"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a4_t5_01_online_tokens_omit_instance_id_and_cannot_activate_offline() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (kp, _kid, ring) = make_keypair_and_ring()?;
    let kp = Arc::new(kp);
    let now = Utc::now();
    let _lic_id = insert_license(
        &pool,
        "online-only-key",
        "OnlineCo",
        now + ChronoDuration::days(30),
        Some(50),
    )
    .await?;

    let store = Arc::new(PgLicenseStore::new(pool.clone()));
    let provider = Arc::new(LicenseProvider::new(store.clone(), ring.clone()));
    let limiter = Arc::new(LicenseServerRateLimiter::new(
        Arc::new(LocalCacheBackend::new(128)),
        60,
    ));
    let ids = Identities::new();
    let admin = ids.master_admin()?;

    let server_app = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: store.clone(),
            provider: provider.clone(),
            signing_key: Some(kp.clone()),
            rate_limiter: limiter.clone(),
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    let client_app = build_pg_license_client_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: false,
            store: store.clone(),
            provider: provider.clone(),
            signing_key: None,
            rate_limiter: limiter,
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );

    let local_instance_id = store.ensure_instance_id().await?.to_string();

    // 1. /validate with caller-supplied instanceId returns an unbound online token.
    let (st, val_body) = send(
        &server_app,
        "POST",
        "/enterprise-license/validate",
        &[],
        Some(json!({
            "licenseKey": "online-only-key",
            "instanceId": local_instance_id,
            "host": "airgap.example.com",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let val_token = val_body["token"].as_str().ok_or("missing validate token")?;
    let (_, val_claims) = verify_license_token(val_token, &ring, Some(&local_instance_id))?;
    assert!(
        val_claims.instance_id.is_none(),
        "online /validate token must omit instanceId"
    );

    // 2. /report-user-count with caller-supplied instanceId also returns an unbound online token.
    let (st, rep_body) = send(
        &server_app,
        "POST",
        "/enterprise-license/report-user-count",
        &[],
        Some(json!({
            "licenseKey": "online-only-key",
            "instanceId": local_instance_id,
            "userCount": 3,
            "host": "airgap.example.com",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let rep_token = rep_body["token"].as_str().ok_or("missing report token")?;
    let (_, rep_claims) = verify_license_token(rep_token, &ring, Some(&local_instance_id))?;
    assert!(
        rep_claims.instance_id.is_none(),
        "online /report-user-count token must omit instanceId"
    );

    // 3. Attempting to activate either online token offline is refused by activate_offline_license_token.
    for tok in [val_token, rep_token] {
        let (st, err_body) = send(
            &client_app,
            "POST",
            "/global-config/license",
            &[admin],
            Some(json!({ "licenseToken": tok })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let msg = err_body["error"].as_str().unwrap_or_default();
        assert!(
            msg.contains("not bound to a OneUptime instance"),
            "unexpected offline refusal: {msg}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a4_t5_08_portal_links_denied_when_all_contacts_removed() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (kp, _kid, ring) = make_keypair_and_ring()?;
    let now = Utc::now();
    let lic_id = insert_license(
        &pool,
        "contacts-key-1",
        "ContactsCo",
        now + ChronoDuration::days(30),
        Some(20),
    )
    .await?;
    let store = Arc::new(PgLicenseStore::new(pool.clone()));
    let provider = Arc::new(LicenseProvider::new(store.clone(), ring));
    let limiter = Arc::new(LicenseServerRateLimiter::new(
        Arc::new(LocalCacheBackend::new(64)),
        60,
    ));
    let ids = Identities::new();
    let server_app = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: store.clone(),
            provider,
            signing_key: Some(Arc::new(kp)),
            rate_limiter: limiter,
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );

    // Issue a valid portal access link while buyer@cloud.test is a contact.
    let (portal_tok, _) = store
        .create_access_link(lic_id, "buyer@cloud.test", now)
        .await?;
    let (st, _) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/details",
        &[],
        Some(json!({ "token": portal_tok })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Remove ALL contacts from the license (email = NULL, otherContactEmails = NULL).
    sqlx::query(
        r#"UPDATE "EnterpriseLicense"
           SET email = NULL, "otherContactEmails" = NULL
           WHERE _id = $1"#,
    )
    .bind(lic_id)
    .execute(&pool)
    .await?;

    // Former contact's access link must now be denied (404), NOT allowed through!
    let (st, _) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/details",
        &[],
        Some(json!({ "token": portal_tok })),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn a4_t5_09_active_instance_ids_return_row_id_and_validate_preserves_legacy_count(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (kp, _kid, ring) = make_keypair_and_ring()?;
    let now = Utc::now();
    let lic_id = insert_license(
        &pool,
        "legacy-preserve-key",
        "LegacyCo",
        now + ChronoDuration::days(30),
        Some(100),
    )
    .await?;
    let store = Arc::new(PgLicenseStore::new(pool.clone()));
    let provider = Arc::new(LicenseProvider::new(store.clone(), ring));
    let limiter = Arc::new(LicenseServerRateLimiter::new(
        Arc::new(LocalCacheBackend::new(64)),
        60,
    ));
    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let server_app = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: store.clone(),
            provider,
            signing_key: Some(Arc::new(kp)),
            rate_limiter: limiter,
            captcha: CaptchaVerifier::new(false, None),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );

    // Seed a recent legacy (pre-instanceId) user count of 9.
    store.record_legacy_user_count(lic_id, 9, now).await?;
    let _ = store.reconcile_license_usage(lic_id, now).await?;

    // 1. A modern instance activates via /validate (has not reported user count yet):
    //    must NOT stamp lastReportedAt, and must preserve legacy currentUserCount = 9!
    let inst_uuid = Uuid::new_v4().to_string();
    let (st, val_body) = send(
        &server_app,
        "POST",
        "/enterprise-license/validate",
        &[],
        Some(json!({
            "licenseKey": "legacy-preserve-key",
            "instanceId": inst_uuid,
            "host": "new-node.legacy.test",
            "version": "18.8.0",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        val_body["currentUserCount"],
        json!(9),
        "/validate must not drop legacy effective user count to 0"
    );
    let instances = store.list_instances(lic_id).await?;
    assert_eq!(instances.len(), 1);
    assert!(
        instances[0].last_reported_at.is_none(),
        "/validate must leave lastReportedAt NULL on insert"
    );
    let row_id = instances[0].id;
    assert_ne!(row_id.to_string(), inst_uuid);

    // 2. When the instance actually reports usage via /report-user-count, lastReportedAt IS stamped.
    let (st, rep_body) = send(
        &server_app,
        "POST",
        "/enterprise-license/report-user-count",
        &[],
        Some(json!({
            "licenseKey": "legacy-preserve-key",
            "instanceId": inst_uuid,
            "userCount": 4,
            "userEmailHashes": ["h1", "h2", "h3", "h4"],
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rep_body["currentUserCount"], json!(4));
    let reported_ts = store.list_instances(lic_id).await?[0]
        .last_reported_at
        .ok_or("expected lastReportedAt after /report-user-count")?;

    // 3. Re-validating the same instance does NOT overwrite its lastReportedAt timestamp.
    let (st, _) = send(
        &server_app,
        "POST",
        "/enterprise-license/validate",
        &[],
        Some(json!({
            "licenseKey": "legacy-preserve-key",
            "instanceId": inst_uuid,
            "host": "renamed-node.legacy.test",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let after_revalidate = store.list_instances(lic_id).await?;
    assert_eq!(after_revalidate[0].last_reported_at, Some(reported_ts));
    assert_eq!(
        after_revalidate[0].host.as_deref(),
        Some("renamed-node.legacy.test")
    );

    // 4. GET /active-usage returns the row `_id` (not `instanceId`) in `activeInstanceIds`.
    let (st, active) = send(
        &server_app,
        "GET",
        &format!("/enterprise-license/{lic_id}/active-usage"),
        &[admin],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(active["activeInstanceIds"], json!([row_id.to_string()]));
    Ok(())
}

#[derive(Debug)]
struct GatedTestMailer {
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    sent: Mutex<Vec<String>>,
}

#[async_trait]
impl BillingMailer for GatedTestMailer {
    async fn send_template(
        &self,
        to_email: &str,
        _subject: &str,
        _template_name: &str,
        _vars: Map<String, Value>,
        _project_id: Option<Uuid>,
    ) -> Result<(), String> {
        self.started.notify_one();
        self.release.notified().await;
        self.sent.lock().push(to_email.to_string());
        Ok(())
    }
}

#[tokio::test]
async fn a4_t5_13_request_link_enforces_captcha_and_dispatches_async() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (kp, _kid, ring) = make_keypair_and_ring()?;
    let now = Utc::now();
    let lic_id = insert_license(
        &pool,
        "captcha-async-key",
        "CaptchaCo",
        now + ChronoDuration::days(30),
        Some(50),
    )
    .await?;

    // Local mock hCaptcha siteverify endpoint.
    let mock_captcha = Router::new().route(
        "/siteverify",
        post(|body: String| async move {
            let ok = body.contains("response=valid-captcha-token")
                && body.contains("secret=hcaptcha-test-secret");
            (StatusCode::OK, Json(json!({ "success": ok })))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let captcha_addr = listener.local_addr()?;
    let captcha_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_captcha).await;
    });

    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let gated_mailer = Arc::new(GatedTestMailer {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        sent: Mutex::new(Vec::new()),
    });

    let store = Arc::new(PgLicenseStore::new(pool.clone()));
    store.set_mailer(Some(gated_mailer.clone()), "https://oneuptime.test");
    let provider = Arc::new(LicenseProvider::new(store.clone(), ring.clone()));
    let limiter = Arc::new(LicenseServerRateLimiter::new(
        Arc::new(LocalCacheBackend::new(64)),
        60,
    ));
    let captcha = CaptchaVerifier::new(true, Some("hcaptcha-test-secret".to_string()))
        .with_verify_url(format!("http://{captcha_addr}/siteverify"));
    let ids = Identities::new();
    let server_app = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: store.clone(),
            provider: provider.clone(),
            signing_key: Some(Arc::new(kp)),
            rate_limiter: limiter.clone(),
            captcha: captcha.clone(),
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );

    // 1. Missing captchaToken -> 400 Bad Request, no email dispatched.
    let (st, err_missing) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/request-link",
        &[],
        Some(json!({ "email": "buyer@cloud.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(err_missing["error"]
        .as_str()
        .is_some_and(|s| s.contains("Captcha token is missing")));

    // 2. Invalid captchaToken -> 400 Bad Request, no email dispatched.
    let (st, err_bad) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/request-link",
        &[],
        Some(json!({ "email": "buyer@cloud.test", "captchaToken": "wrong-token" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(err_bad["error"]
        .as_str()
        .is_some_and(|s| s.contains("Captcha verification failed")));
    assert!(gated_mailer.sent.lock().is_empty());

    // 3. Valid captchaToken -> returns 200 OK IMMEDIATELY while mailer is blocked on `release`.
    let (st, ok_body) = send(
        &server_app,
        "POST",
        "/enterprise-license-page/request-link",
        &[],
        Some(json!({ "email": "buyer@cloud.test", "captchaToken": "valid-captcha-token" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(ok_body["message"].is_string());
    // Wait until the background task reaches the mailer, confirming it is still in-flight after HTTP 200.
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified()).await?;
    assert!(
        gated_mailer.sent.lock().is_empty(),
        "HTTP response returned before background email finished"
    );

    // Release the mailer and wait deterministically for the DB activity record.
    release.notify_one();
    let mut delivered = false;
    for _ in 0..100 {
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "EnterpriseLicenseActivity"
               WHERE "enterpriseLicenseId" = $1
                 AND "activityType" = $2
                 AND "deliveryStatus" = $3"#,
        )
        .bind(lic_id)
        .bind(ACTIVITY_PAGE_LINK_EMAIL)
        .bind(DELIVERY_SENT)
        .fetch_one(&pool)
        .await?;
        if count >= 1 {
            delivered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        delivered,
        "background task should have recorded sent activity"
    );
    assert_eq!(gated_mailer.sent.lock().as_slice(), ["buyer@cloud.test"]);

    // 4. Exercise background DB-error logging path cleanly via closed pool (100% coverage).
    let closed_store = Arc::new(PgLicenseStore::new(closed_pool().await));
    let closed_app = build_pg_license_server_router(
        Arc::new(PgLicenseApiState {
            is_billing_enabled: true,
            store: closed_store,
            provider,
            signing_key: None,
            rate_limiter: limiter,
            captcha,
            request_origins: RequestOriginReader::default(),
        }),
        ids.auth(),
    );
    let (st, _) = send(
        &closed_app,
        "POST",
        "/enterprise-license-page/request-link",
        &[],
        Some(json!({ "email": "err@cloud.test", "captchaToken": "valid-captcha-token" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    // Yield briefly so the background task hits the closed pool error branch cleanly.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    captcha_srv.abort();
    Ok(())
}

/// Anybody can ask for a link to a license's page with any address, so the email that brings it
/// says when, from where and with which device it was asked for (#18327).
#[tokio::test]
async fn a_link_asked_for_on_the_license_page_says_who_asked() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let expires_at = Utc::now() + ChronoDuration::days(30);
    let license = insert_license(&pool, "asked-key", "Acme", expires_at, Some(50)).await?;
    let store = Arc::new(PgLicenseStore::new(pool.clone()));
    let mailer = Arc::new(TestLicenseMailer::ok());
    store.set_mailer(Some(mailer.clone()), "https://oneuptime.test/");
    let env = EnvSource::from_pairs([
        ("TRUSTED_GEO_COUNTRY_HEADER", "x-place-country"),
        ("TRUSTED_GEO_CITY_HEADER", "x-place-city"),
    ]);
    let (_key, _key_id, ring) = make_keypair_and_ring()?;
    let counted_in = Arc::new(LocalCacheBackend::new(64));
    let state = PgLicenseApiState {
        is_billing_enabled: true,
        provider: Arc::new(LicenseProvider::new(store.clone(), ring)),
        store,
        signing_key: None,
        rate_limiter: Arc::new(LicenseServerRateLimiter::new(counted_in, 60)),
        captcha: CaptchaVerifier::new(false, None),
        request_origins: RequestOriginReader::from_env(&env),
    };
    let app = build_pg_license_server_router(Arc::new(state), Identities::new().auth());
    let browser = "Mozilla/5.0 (X11; Linux x86_64; rv:127.0) Gecko/20100101 Firefox/127.0";
    let (status, _) = send(
        &app,
        "POST",
        "/enterprise-license-page/request-link",
        &[
            ("x-forwarded-for", "198.51.100.7"),
            ("x-place-city", "Utrecht"),
            ("x-place-country", "NL"),
            ("user-agent", browser),
        ],
        Some(json!({ "email": "Buyer@Cloud.test" })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    wait_for_page_link_activities(&pool, license, 1).await?;

    let (template, vars) = mailer.last.lock().clone();
    // Every variable the template reads has a value.
    for name in [
        "companyName",
        "licensePageUrl",
        "linkValidDays",
        "requestedAt",
        "requestIpAddress",
        "requestLocation",
        "requestDevice",
    ] {
        let value = vars.get(name).and_then(Value::as_str);
        assert!(value.is_some_and(|value| !value.is_empty()), "{name}");
    }
    let email = render_email_template(&template, &Value::Object(vars))?;
    for said in [
        "license page for Acme.",
        "https://oneuptime.test/accounts/enterprise-license/",
        "The link works for 14 days.",
        "Requested at:",
        "198.51.100.7",
        "Utrecht, Netherlands",
        "Firefox 127 on Linux",
    ] {
        assert!(email.contains(said), "the email does not say {said}");
    }

    // The license's history says who asked and how the email went.
    let written: (Option<String>, Option<Value>, Option<String>) = sqlx::query_as(
        r#"SELECT "actorEmail", recipients, "deliveryStatus" FROM "EnterpriseLicenseActivity"
           WHERE "enterpriseLicenseId" = $1"#,
    )
    .bind(license)
    .fetch_one(&pool)
    .await?;
    let buyer = "buyer@cloud.test".to_string();
    let to = Some(json!([buyer]));
    assert_eq!(written, (Some(buyer), to, Some(DELIVERY_SENT.to_string())));
    Ok(())
}

/// Regression test for `#21477`: `PgLicenseStore::decrypt_column` honors
/// `ENCRYPTION_SECRET_PREVIOUS`, keeps legacy plaintext readable, and returns `None` instead of
/// raw ciphertext when stored license values cannot be decrypted (so license refresh never sends
/// raw ciphertext outbound).
#[tokio::test]
async fn pg_license_store_rejects_undecryptable_ciphertext_and_honors_previous_secret() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (_, _, ring) = make_keypair_and_ring()?;
    let ids = Identities::new();
    let admin = ids.master_admin()?;

    let current_secret = "license-current-secret-21477";
    let previous_secret = "license-previous-secret-21477";
    let wrong_secret = "license-unrelated-secret-21477";

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);
    let mock_server = Router::new().route(
        "/api/enterprise-license/validate",
        post(move || {
            let counter = Arc::clone(&hits_clone);
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "unexpected" })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_server).await;
    });
    let server_url = format!("http://{addr}");

    let store = Arc::new(PgLicenseStore::new(pool.clone()));
    store.configure_from_env(&EnvSource::from_pairs([
        ("ENTERPRISE_LICENSE_SERVER_URL", server_url.as_str()),
        ("ENVIRONMENT", "test"),
        ("ENCRYPTION_SECRET", current_secret),
        ("ENCRYPTION_SECRET_PREVIOUS", previous_secret),
        ("HOST", "selfhosted.example"),
        ("APP_VERSION", "18.8.0"),
    ]));

    // 1. Values encrypted with ENCRYPTION_SECRET_PREVIOUS decrypt cleanly across all readers.
    let prev_key =
        ou_crypto::encrypt_with_salt("rotated-license-key", previous_secret, b"lic-k-01");
    let prev_tok =
        ou_crypto::encrypt_with_salt("rotated-license-token", previous_secret, b"lic-k-02");
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "enterpriseLicenseKey" = $1, "enterpriseLicenseToken" = $2
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(&prev_key)
    .bind(&prev_tok)
    .execute(&pool)
    .await?;

    let (_, read_key, read_tok) = store.read_client_license().await?;
    assert_eq!(read_key.as_deref(), Some("rotated-license-key"));
    assert_eq!(read_tok.as_deref(), Some("rotated-license-token"));

    let resp_cfg = store
        .read_license_response_config()
        .await?
        .ok_or("missing GlobalConfig")?;
    assert_eq!(resp_cfg.license_key.as_deref(), Some("rotated-license-key"));
    assert_eq!(
        resp_cfg.license_token.as_deref(),
        Some("rotated-license-token")
    );

    let inputs = store.load_license_inputs_at(Utc::now()).await?;
    assert_eq!(inputs.db_token.as_deref(), Some("rotated-license-token"));

    // 2. Undecryptable ciphertext returns None everywhere and refresh never calls out to the server.
    // Deterministic salts so lenient wrong-key AES unpadding cannot randomly yield valid UTF-8.
    let wrong_key =
        ou_crypto::encrypt_with_salt("unreadable-license-key", wrong_secret, b"lic-k-03");
    let wrong_tok =
        ou_crypto::encrypt_with_salt("unreadable-license-token", wrong_secret, b"lic-k-04");
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "enterpriseLicenseKey" = $1, "enterpriseLicenseToken" = $2
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(&wrong_key)
    .bind(&wrong_tok)
    .execute(&pool)
    .await?;

    let (_, bad_key, bad_tok) = store.read_client_license().await?;
    assert_eq!(bad_key, None);
    assert_eq!(bad_tok, None);

    let bad_cfg = store
        .read_license_response_config()
        .await?
        .ok_or("missing GlobalConfig")?;
    assert_eq!(bad_cfg.license_key, None);
    assert_eq!(bad_cfg.license_token, None);

    let bad_inputs = store.load_license_inputs_at(Utc::now()).await?;
    assert_eq!(bad_inputs.db_token, None);

    let state = Arc::new(PgLicenseApiState {
        is_billing_enabled: false,
        store: store.clone(),
        provider: Arc::new(LicenseProvider::new(store.clone(), ring)),
        signing_key: None,
        rate_limiter: Arc::new(LicenseServerRateLimiter::new(
            Arc::new(LocalCacheBackend::new(64)),
            60,
        )),
        captcha: CaptchaVerifier::new(false, None),
        request_origins: RequestOriginReader::default(),
    });
    let app = build_pg_license_client_router(state, ids.auth());
    let (status, _) = send(
        &app,
        "POST",
        "/global-config/license/refresh",
        &[admin],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "refresh must not send undecryptable ciphertext to the license server"
    );

    // 3. Legacy plaintext values remain readable trimmed.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "enterpriseLicenseKey" = '  legacy-plain-key  ',
               "enterpriseLicenseToken" = '  legacy-plain-tok  '
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    let (_, plain_key, plain_tok) = store.read_client_license().await?;
    assert_eq!(plain_key.as_deref(), Some("legacy-plain-key"));
    assert_eq!(plain_tok.as_deref(), Some("legacy-plain-tok"));

    server_task.abort();
    Ok(())
}
