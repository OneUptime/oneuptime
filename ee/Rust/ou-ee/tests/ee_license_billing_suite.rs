//! Exhaustive integration & security tests for `ou_ee::license` and `ou_ee::billing` (`#13753`).

#[path = "support/identity.rs"]
mod identity;

use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::Identities;
use ou_cache::{CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_ee::billing::{
    build_billing_router, sign_stripe_webhook_payload, verify_stripe_webhook_signature,
    BillingApiState, BillingError, BillingProvider, StripeBillingProvider, SubscriptionItemSpec,
    BILLING_WORKER_JOBS, MAX_TRIAL_LENGTH_IN_DAYS, PINNED_STRIPE_VERSION,
    RETIRED_LICENSED_METERED_PRICE_IDS,
};
use ou_ee::license::{
    build_license_client_router, build_license_server_router, classify_license,
    compute_ed25519_jwk_thumbprint, encode_ed25519_spki_pem, evaluate_seat_limit,
    gated_feature_for_column, gated_feature_for_table, issue_license_token, parse_ed25519_spki_pem,
    pick_better_license, verify_license_token, EnterpriseFeature, InMemoryLicenseInputsLoader,
    LicenseApiState, LicenseEnvironment, LicenseError, LicenseInputs, LicenseProvider,
    LicenseServerRateLimitBucket, LicenseServerRateLimitScope, LicenseServerRateLimiter,
    LicenseSnapshot, LicenseStatus, LicenseTokenClaims, LicenseTokenSource, LicenseVerification,
    ManagedLicenseRecord, ReportedInstanceUsage, TrustedLicenseKeyRing, GRACE_PERIOD_DAYS,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER, LICENSE_TOKEN_MAX_LENGTH,
    MAX_INSTANCES_PER_LICENSE, PRODUCTION_LICENSE_KEY_ID, PRODUCTION_LICENSE_PUBLIC_KEY_PEM,
    TRIAL_PERIOD_DAYS,
};
use ou_security::RateLimitDecision;
use parking_lot::RwLock;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct FailingCacheBackend;

#[async_trait]
impl CacheBackend for FailingCacheBackend {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("valkey down".to_string()))
    }
    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("valkey down".to_string()))
    }
    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("valkey down".to_string()))
    }
}

#[async_trait]
impl DistributedLock for FailingCacheBackend {
    async fn acquire(&self, _key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        Err(CacheError::Backend("valkey down".to_string()))
    }
    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Err(CacheError::Backend("valkey down".to_string()))
    }
}

fn gen_test_keypair_and_ring(
) -> Result<(Ed25519KeyPair, String, TrustedLicenseKeyRing), Box<dyn std::error::Error>> {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "pkcs8 gen failed")?;
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "kp load failed")?;
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let pem = encode_ed25519_spki_pem(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pem)?;
    Ok((kp, kid, ring))
}

fn sample_claims(exp: i64, instance_id: Option<String>, wl: Option<bool>) -> LicenseTokenClaims {
    LicenseTokenClaims {
        iss: LICENSE_TOKEN_ISSUER.to_string(),
        aud: LICENSE_TOKEN_AUDIENCE.to_string(),
        sub: "lic-1".to_string(),
        license_key: "KEY-ABC-123".to_string(),
        company_name: "Acme Corp".to_string(),
        user_limit: Some(10),
        is_evaluation: false,
        features: vec!["*".to_string()],
        exp,
        iat: Some(exp - 3600),
        instance_id,
        environment: Some(LicenseEnvironment::Production),
        can_be_white_labelled: wl,
    }
}

#[tokio::test]
async fn license_token_crypto_boundaries_declarative_seats_and_rate_limit() -> TestResult {
    // 1. Production key ring & RFC 7638 thumbprint validation
    let prod_ring = TrustedLicenseKeyRing::production()?;
    assert!(prod_ring.get(PRODUCTION_LICENSE_KEY_ID).is_some());
    let raw_prod = parse_ed25519_spki_pem(PRODUCTION_LICENSE_PUBLIC_KEY_PEM)?;
    assert_eq!(
        compute_ed25519_jwk_thumbprint(&raw_prod),
        PRODUCTION_LICENSE_KEY_ID
    );
    // Reject private key PEM & mismatched thumbprint & bad DER
    assert!(parse_ed25519_spki_pem(concat!(
        "-----BEGIN ",
        "PRIVATE KEY-----\nAAAA\n-----END ",
        "PRIVATE KEY-----"
    ))
    .is_err());
    assert!(parse_ed25519_spki_pem("not a pem").is_err());
    let mut bad_ring = TrustedLicenseKeyRing::empty();
    assert!(bad_ring
        .insert_verified_pem("wrong-kid", PRODUCTION_LICENSE_PUBLIC_KEY_PEM)
        .is_err());

    // 2. Feature enum & retired "sso" rejection + gated tables/columns
    assert!(EnterpriseFeature::parse("sso").is_none());
    for feat in [
        EnterpriseFeature::All,
        EnterpriseFeature::Scim,
        EnterpriseFeature::TeamCompliance,
        EnterpriseFeature::AuditLogs,
        EnterpriseFeature::InstanceHealth,
        EnterpriseFeature::TelemetryRetention,
        EnterpriseFeature::CustomRoles,
        EnterpriseFeature::IpAllowlists,
        EnterpriseFeature::StatusPageBranding,
        EnterpriseFeature::StatusPageAccessControls,
        EnterpriseFeature::Backups,
        EnterpriseFeature::CustomNotificationChannels,
        EnterpriseFeature::SessionLength,
        EnterpriseFeature::HelpAndSupport,
    ] {
        assert_eq!(EnterpriseFeature::parse(feat.as_str()), Some(feat));
    }
    assert_eq!(
        gated_feature_for_table("ProjectSCIM"),
        Some(EnterpriseFeature::Scim)
    );
    assert_eq!(
        gated_feature_for_table("BackupRun"),
        Some(EnterpriseFeature::Backups)
    );
    assert_eq!(gated_feature_for_table("Incident"), None);
    assert_eq!(
        gated_feature_for_column("StatusPage", "ipWhitelist", false),
        Some(EnterpriseFeature::IpAllowlists)
    );
    assert_eq!(
        gated_feature_for_column("StatusPage", "ipWhitelist", true),
        None
    );
    assert_eq!(
        gated_feature_for_column("GlobalConfig", "sessionLengthInMinutes", false),
        Some(EnterpriseFeature::SessionLength)
    );
    assert_eq!(
        gated_feature_for_column("StatusPage", "hidePoweredByOneUptimeBranding", false),
        Some(EnterpriseFeature::StatusPageBranding)
    );
    assert_eq!(
        gated_feature_for_column("Project", "telemetryRetentionConfig", false),
        Some(EnterpriseFeature::TelemetryRetention)
    );

    // 3. Issue, verify, and attack Ed25519 compact JWS tokens
    let (kp, kid, ring) = gen_test_keypair_and_ring()?;
    let now = Utc::now();
    let inst_id = Uuid::new_v4().to_string();
    let (issued_kid, valid_tok) = issue_license_token(
        &kp,
        sample_claims(
            (now + ChronoDuration::days(10)).timestamp(),
            Some(inst_id.clone()),
            Some(true),
        ),
    )?;
    assert_eq!(issued_kid, kid);
    let (ver_kid, claims) = verify_license_token(&valid_tok, &ring, Some(&inst_id))?;
    assert_eq!(ver_kid, kid);
    assert_eq!(claims.can_be_white_labelled, Some(true));

    // Standard non-WL token MUST NOT serialize canBeWhiteLabelled=false
    let (_, std_tok) = issue_license_token(
        &kp,
        sample_claims(
            (now + ChronoDuration::days(10)).timestamp(),
            None,
            Some(false),
        ),
    )?;
    let pay_seg = std_tok.split('.').nth(1).ok_or("payload seg")?;
    let pay_str = String::from_utf8(BASE64_URL.decode(pay_seg.as_bytes())?)?;
    assert!(!pay_str.contains("canBeWhiteLabelled"));

    // Reject oversized token (> 4096), bad segment count, non-canonical base64url, forbidden headers, tampered sig, wrong instanceId
    assert!(matches!(
        verify_license_token(&"a".repeat(LICENSE_TOKEN_MAX_LENGTH + 1), &ring, None),
        Err(LicenseError::MalformedToken(_))
    ));
    assert!(matches!(
        verify_license_token("a.b", &ring, None),
        Err(LicenseError::MalformedToken(_))
    ));
    assert!(matches!(
        verify_license_token("a.b.c.d", &ring, None),
        Err(LicenseError::MalformedToken(_))
    ));
    // Non-canonical trailing bit on header ("AA" vs "AB" for 1-byte decode)
    assert!(matches!(
        verify_license_token("AB.AA.AA", &ring, None),
        Err(LicenseError::MalformedToken(_))
    ));
    // Forbidden JWS header `jku`
    let bad_hdr = BASE64_URL.encode(br#"{"alg":"EdDSA","kid":"x","jku":"https://evil"}"#);
    let fake_sig = BASE64_URL.encode([0u8; 64]);
    assert!(matches!(
        verify_license_token(&format!("{bad_hdr}.{pay_seg}.{fake_sig}"), &ring, None),
        Err(LicenseError::InvalidHeader(_))
    ));
    // Tampered signature
    let mut tampered = valid_tok.clone();
    let last = tampered.pop().unwrap_or('A');
    tampered.push(if last == 'A' { 'B' } else { 'A' });
    assert!(verify_license_token(&tampered, &ring, Some(&inst_id)).is_err());
    // Instance mismatch
    assert_eq!(
        verify_license_token(&valid_tok, &ring, Some("other-instance")),
        Err(LicenseError::InstanceMismatch)
    );

    // 4. Millisecond-exact expiry & 30d grace & 14d trial transitions + declarative file precedence
    let exp_time =
        chrono::DateTime::from_timestamp((now + ChronoDuration::seconds(10)).timestamp(), 0)
            .ok_or("exp timestamp")?;
    let (_, bound_tok) = issue_license_token(
        &kp,
        sample_claims(exp_time.timestamp(), Some(inst_id.clone()), Some(true)),
    )?;
    let dir = tempdir()?;
    let tok_file = dir.path().join("license.jwt");
    std::fs::write(&tok_file, format!("  {bound_tok}\n"))?;
    let file_inputs = LicenseInputs {
        instance_id: Some(inst_id.clone()),
        token_file_path: Some(tok_file.to_string_lossy().to_string()),
        ..Default::default()
    };
    let s_valid = classify_license(
        &file_inputs,
        &ring,
        exp_time - ChronoDuration::milliseconds(1),
    );
    assert_eq!(s_valid.status, LicenseStatus::Valid);
    assert_eq!(s_valid.source, LicenseTokenSource::File);
    assert!(s_valid.is_white_label_allowed(false));
    assert!(!s_valid.is_white_label_allowed(true));

    // +1s past exp -> Grace; at exp + 30d -> still Grace (inclusive); +1s past 30d -> Expired
    let s_grace = classify_license(&file_inputs, &ring, exp_time + ChronoDuration::seconds(1));
    assert_eq!(s_grace.status, LicenseStatus::Grace);
    assert!(s_grace.is_white_label_allowed(false));
    let s_grace_end = classify_license(
        &file_inputs,
        &ring,
        exp_time + ChronoDuration::days(GRACE_PERIOD_DAYS),
    );
    assert_eq!(s_grace_end.status, LicenseStatus::Grace);
    let s_expired = classify_license(
        &file_inputs,
        &ring,
        exp_time + ChronoDuration::days(GRACE_PERIOD_DAYS) + ChronoDuration::seconds(1),
    );
    assert_eq!(s_expired.status, LicenseStatus::Expired);
    assert!(!s_expired.is_white_label_allowed(false));

    // Declarative file read error -> fail-closed Invalid / declarative-read-error
    let missing_file_inputs = LicenseInputs {
        instance_id: Some(inst_id.clone()),
        token_file_path: Some(dir.path().join("nope.jwt").to_string_lossy().to_string()),
        ..Default::default()
    };
    let s_err = classify_license(&missing_file_inputs, &ring, now);
    assert_eq!(s_err.status, LicenseStatus::Invalid);
    assert_eq!(s_err.reason.as_deref(), Some("declarative-read-error"));

    // Unbound declarative env token -> Invalid / instance-mismatch!
    let unbound_env = LicenseInputs {
        instance_id: Some(inst_id.clone()),
        env_token: Some(std_tok.clone()),
        ..Default::default()
    };
    let s_unbound = classify_license(&unbound_env, &ring, now);
    assert_eq!(s_unbound.status, LicenseStatus::Invalid);
    assert_eq!(s_unbound.reason.as_deref(), Some("instance-mismatch"));

    // Legacy unverified DB token acceptance + missing expiry fallback
    let legacy_inputs = LicenseInputs {
        db_token: Some(format!(
            "{}.{}.{}",
            BASE64_URL.encode(br#"{"alg":"HS256","kid":"legacy"}"#),
            pay_seg,
            fake_sig
        )),
        accept_unverified_legacy: true,
        db_legacy_expires_at: Some(now + ChronoDuration::days(5)),
        ..Default::default()
    };
    let s_legacy = classify_license(&legacy_inputs, &ring, now);
    assert_eq!(s_legacy.status, LicenseStatus::Valid);
    assert_eq!(s_legacy.verification, LicenseVerification::UnverifiedLegacy);
    assert!(!s_legacy.is_white_label_allowed(false));

    let legacy_no_exp = LicenseInputs {
        db_legacy_expires_at: None,
        ..legacy_inputs
    };
    let s_legacy_missing = classify_license(&legacy_no_exp, &ring, now);
    assert_eq!(s_legacy_missing.status, LicenseStatus::Missing);
    assert_eq!(
        s_legacy_missing.reason.as_deref(),
        Some("unverified-without-expiry-unlicensed")
    );

    // 14-day Trial window & post-trial Missing (fail-open vs fail-closed)
    let trial_inputs = LicenseInputs {
        enterprise_edition_first_seen_at: Some(now - ChronoDuration::days(5)),
        ..Default::default()
    };
    let s_trial = classify_license(&trial_inputs, &ring, now);
    assert_eq!(s_trial.status, LicenseStatus::Trial);
    assert!(s_trial.can_configure_feature(EnterpriseFeature::Scim));
    assert!(!s_trial.is_white_label_allowed(false));
    let s_post_trial = classify_license(
        &trial_inputs,
        &ring,
        now + ChronoDuration::days(TRIAL_PERIOD_DAYS),
    );
    assert_eq!(s_post_trial.status, LicenseStatus::Missing);
    assert!(!s_post_trial.is_feature_active(EnterpriseFeature::Scim));
    // Unknown missing (no grace_ends_at) fails OPEN for runtime is_feature_active, CLOSED for config!
    let s_unknown = classify_license(&LicenseInputs::default(), &ring, now);
    assert!(s_unknown.is_feature_active(EnterpriseFeature::Scim));
    assert!(!s_unknown.can_configure_feature(EnterpriseFeature::Scim));

    // LicenseProvider caching + DB failure keeps last-good inputs + marketplace pick_better tie-break
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(file_inputs));
    let provider = LicenseProvider::new(loader.clone(), ring);
    let snap1 = provider.get_snapshot(now).await;
    assert_eq!(snap1.status, LicenseStatus::Valid);
    loader.set_result(Err("postgres down".to_string()));
    let snap2 = provider
        .get_snapshot(now + ChronoDuration::seconds(65))
        .await;
    // Retained last good inputs (did NOT drop to missing!)
    assert_ne!(snap2.status, LicenseStatus::Missing);

    let mkt_same_rank = LicenseSnapshot {
        can_be_white_labelled: false,
        ..snap1.clone()
    };
    let picked = pick_better_license(snap1.clone(), mkt_same_rank);
    assert!(picked.can_be_white_labelled); // Tie keeps signed token!

    // 5. Under-enforcing seat arithmetic
    let seats_decomposed = evaluate_seat_limit(
        false,
        &snap1,
        "inst-a",
        4,
        Some(10),
        &[
            ReportedInstanceUsage {
                instance_id: "inst-a".to_string(),
                user_count: Some(5),
                is_counted_towards_usage: Some(true),
            },
            ReportedInstanceUsage {
                instance_id: "inst-b".to_string(),
                user_count: Some(5),
                is_counted_towards_usage: Some(true),
            },
        ],
    );
    assert!(seats_decomposed.enforced);
    assert_eq!(seats_decomposed.other_instance_seats, Some(5));
    assert_eq!(seats_decomposed.seats_in_use, 9);
    assert!(seats_decomposed.has_seat_for_new_user);

    let seats_billing = evaluate_seat_limit(true, &snap1, "inst-a", 99, Some(99), &[]);
    assert!(!seats_billing.enforced);
    assert!(seats_billing.has_seat_for_new_user);

    // 6. Rate limiter (30 requests per key and address, fail-open on Valkey outage)
    let rl = LicenseServerRateLimiter::new(Arc::new(LocalCacheBackend::new(1024)), 900);
    let validate = LicenseServerRateLimitBucket::Validate;
    let ip = Some("198.51.100.1");
    for _ in 0..30 {
        assert_eq!(
            rl.consume(validate, Some("K1"), ip).await,
            RateLimitDecision::Allowed
        );
    }
    assert!(matches!(
        rl.consume(validate, Some("K1"), ip).await,
        RateLimitDecision::RateLimited {
            scope: LicenseServerRateLimitScope::LicenseKey,
            ..
        }
    ));

    let rl_down = LicenseServerRateLimiter::new(Arc::new(FailingCacheBackend), 900);
    assert_eq!(
        rl_down.consume(validate, Some("K1"), ip).await,
        RateLimitDecision::CounterUnavailable
    );

    Ok(())
}

#[tokio::test]
async fn license_client_and_server_http_routes_and_stripe_billing() -> TestResult {
    let (kp, _kid, ring) = gen_test_keypair_and_ring()?;
    let now = Utc::now();
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default()));
    let provider = Arc::new(LicenseProvider::new(loader, ring));

    // Self-hosted License Client routes
    let client_state = Arc::new(LicenseApiState {
        is_billing_enabled: false,
        provider: Arc::clone(&provider),
        signing_key: None,
        rate_limiter: Arc::new(LicenseServerRateLimiter::new(
            Arc::new(LocalCacheBackend::new(256)),
            900,
        )),
        licenses: RwLock::new(HashMap::new()),
        client_stored_key: RwLock::new(None),
        client_stored_token: RwLock::new(None),
    });
    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let client_app = build_license_client_router(client_state, ids.auth());
    // Refused without a master admin's session
    assert_eq!(
        client_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/global-config/license")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"licenseKey":"K1"}"#))?
            )
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    // Both key and token -> 400
    assert_eq!(
        client_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/global-config/license")
                    .header(admin.0, admin.1)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"licenseKey":"K1","licenseToken":"T1"}"#))?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/global-config/license")
                    .header(admin.0, admin.1)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"licenseKey":"K1"}"#))?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client_app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/global-config/license/refresh")
                    .header(admin.0, admin.1)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    // Cloud License Server & Customer Portal routes
    let portal_tok = "portal-secret-token-xyz";
    let portal_hash = LicenseServerRateLimiter::hash_key(portal_tok);
    let mut licenses = HashMap::new();
    licenses.insert(
        "lic-1".to_string(),
        ManagedLicenseRecord {
            id: "lic-1".to_string(),
            license_key: "LIVE-KEY-1".to_string(),
            company_name: "Acme".to_string(),
            user_limit: Some(50),
            is_evaluation: false,
            features: vec!["*".to_string()],
            expires_at: now + ChronoDuration::days(30),
            can_be_white_labelled: true,
            instances: BTreeMap::new(),
            portal_tokens: HashMap::from([(portal_hash, false)]),
            activity_log: Vec::new(),
        },
    );
    let srv_state = Arc::new(LicenseApiState {
        is_billing_enabled: true,
        provider,
        signing_key: Some(Arc::new(kp)),
        rate_limiter: Arc::new(LicenseServerRateLimiter::new(
            Arc::new(LocalCacheBackend::new(1024)),
            900,
        )),
        licenses: RwLock::new(licenses),
        client_stored_key: RwLock::new(None),
        client_stored_token: RwLock::new(None),
    });
    let srv_app = build_license_server_router(Arc::clone(&srv_state), ids.auth());

    // Validate -> issues token, NEVER echoes canBeWhiteLabelled in JSON!
    let inst1 = Uuid::new_v4().to_string();
    let val_resp = srv_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/enterprise-license/validate")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"licenseKey": "LIVE-KEY-1", "instanceId": inst1}).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(val_resp.status(), StatusCode::OK);
    let val_text = String::from_utf8(val_resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(!val_text.contains("canBeWhiteLabelled"));
    assert!(val_text.contains("licenseToken"));

    // Report user count deduplicating email hashes + active-usage strips userEmailHashes!
    let inst2 = Uuid::new_v4().to_string();
    let rep1 = srv_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/enterprise-license/report-user-count")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "licenseKey": "LIVE-KEY-1",
                        "instanceId": inst1,
                        "userCount": 2,
                        "userEmailHashes": ["h1", "h2"]
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(rep1.status(), StatusCode::OK);
    let rep2 = srv_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/enterprise-license/report-user-count")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "licenseKey": "LIVE-KEY-1",
                        "instanceId": inst2,
                        "userCount": 2,
                        "userEmailHashes": ["h2", "h3"]
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    let rep2_json: serde_json::Value =
        serde_json::from_slice(&rep2.into_body().collect().await?.to_bytes())?;
    assert_eq!(rep2_json["aggregatedUserCount"], 3); // Deduplicated {h1, h2, h3}!

    let usage_resp = srv_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/enterprise-license/lic-1/active-usage")
                .header(admin.0, admin.1)
                .body(Body::empty())?,
        )
        .await?;
    let usage_text =
        String::from_utf8(usage_resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(!usage_text.contains("userEmailHashes"));

    // Offline token, email, portal details/key/offline-token/request-link, revoke-page-links
    assert_eq!(
        srv_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/enterprise-license/lic-1/offline-token")
                    .header(admin.0, admin.1)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"instanceId": inst1}).to_string()))?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        srv_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/enterprise-license/lic-1/send-license-email")
                    .header(admin.0, admin.1)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    for (uri, payload) in [
        (
            "/enterprise-license-page/details",
            json!({"token": portal_tok}),
        ),
        (
            "/enterprise-license-page/license-key",
            json!({"token": portal_tok}),
        ),
        (
            "/enterprise-license-page/offline-token",
            json!({"token": portal_tok, "instanceId": inst1}),
        ),
        (
            "/enterprise-license-page/request-link",
            json!({"email": "anyone@acme.com"}),
        ),
    ] {
        let resp = srv_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(payload.to_string()))?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::OK, "portal {uri} failed");
        assert_eq!(
            resp.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
    }
    // Revoke links -> portal details immediately returns uniform 404!
    let rev = srv_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/enterprise-license/lic-1/revoke-page-links")
                .header(admin.0, admin.1)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(rev.status(), StatusCode::OK);
    assert_eq!(
        srv_app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/enterprise-license-page/details")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"token": portal_tok}).to_string()))?
            )
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    let _ = MAX_INSTANCES_PER_LICENSE;

    // Stripe Billing: mock Stripe HTTP server verifying Stripe-Version, 429 retries, cancel retries, SCA error, webhooks!
    assert_eq!(BILLING_WORKER_JOBS.len(), 7);
    let bal_attempts = Arc::new(AtomicUsize::new(0));
    let cancel_attempts = Arc::new(AtomicUsize::new(0));
    let mock_stripe = Router::new()
        .route(
            "/customers",
            post(|headers: axum::http::HeaderMap| async move {
                assert_eq!(
                    headers.get("stripe-version").and_then(|v| v.to_str().ok()),
                    Some(PINNED_STRIPE_VERSION)
                );
                (StatusCode::OK, axum::Json(json!({"id": "cus_123"})))
            }),
        )
        .route(
            "/customers/{id}",
            get({
                let bal_attempts = Arc::clone(&bal_attempts);
                move || {
                    let bal_attempts = Arc::clone(&bal_attempts);
                    async move {
                        if bal_attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                            return (
                                StatusCode::TOO_MANY_REQUESTS,
                                [(header::RETRY_AFTER, "0")],
                                axum::Json(json!({"error": "rate_limited"})),
                            );
                        }
                        (
                            StatusCode::OK,
                            [(header::RETRY_AFTER, "0")],
                            axum::Json(json!({"id": "cus_123", "balance": -2500})),
                        )
                    }
                }
            }),
        )
        .route(
            "/subscriptions",
            post(|| async {
                (
                    StatusCode::OK,
                    axum::Json(json!({
                        "id": "sub_1",
                        "customer": "cus_123",
                        "status": "trialing",
                        "items": {"data": [{"id": "si_1", "price": {"id": "price_growth"}, "quantity": 5}]}
                    })),
                )
            }),
        )
        .route(
            "/subscriptions/{id}",
            post(|| async {
                (
                    StatusCode::OK,
                    axum::Json(json!({
                        "id": "sub_1",
                        "customer": "cus_123",
                        "status": "active",
                        "items": {"data": [{"id": "si_1", "price": {"id": "price_scale"}, "quantity": 10}]}
                    })),
                )
            })
            .delete({
                let cancel_attempts = Arc::clone(&cancel_attempts);
                move || {
                    let cancel_attempts = Arc::clone(&cancel_attempts);
                    async move {
                        if cancel_attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                            return StatusCode::INTERNAL_SERVER_ERROR;
                        }
                        StatusCode::OK
                    }
                }
            }),
        )
        .route(
            "/subscription_items/{id}/usage_records",
            post(|headers: axum::http::HeaderMap| async move {
                assert!(headers.contains_key("idempotency-key"));
                (StatusCode::OK, axum::Json(json!({"id": "mbur_1"})))
            }),
        )
        .route(
            "/invoices/{id}/pay",
            post(|axum::extract::Path(id): axum::extract::Path<String>| async move {
                if id == "in_sca" {
                    return (
                        StatusCode::PAYMENT_REQUIRED,
                        axum::Json(json!({
                            "error": {
                                "code": "invoice_payment_intent_requires_action",
                                "payment_intent": {"client_secret": "pi_sec_123"}
                            }
                        })),
                    );
                }
                (
                    StatusCode::OK,
                    axum::Json(json!({"id": id, "status": "paid"})),
                )
            }),
        );

    let ln = TcpListener::bind("127.0.0.1:0").await?;
    let addr = ln.local_addr()?;
    let srv_task = tokio::spawn(async move {
        let _ = axum::serve(ln, mock_stripe).await;
    });

    let stripe = Arc::new(
        StripeBillingProvider::new("sk_test_fake", Some(format!("http://{addr}")))?
            .with_retry_scale_ms(1),
    );
    assert_eq!(
        stripe.create_customer("a@acme.com", "Acme").await?,
        "cus_123"
    );
    let sub = stripe
        .subscribe_to_plan("cus_123", "price_growth", 5, Some(14))
        .await?;
    assert_eq!(sub.id, "sub_1");
    let _ = stripe
        .subscribe_to_metered_plan("cus_123", "price_metered")
        .await?;
    let items_with_retired = vec![
        SubscriptionItemSpec {
            item_id: "si_ret".to_string(),
            price_id: RETIRED_LICENSED_METERED_PRICE_IDS[0].to_string(),
            quantity: None,
        },
        SubscriptionItemSpec {
            item_id: "si_1".to_string(),
            price_id: "price_growth".to_string(),
            quantity: Some(5),
        },
    ];
    let _ = stripe
        .change_plan("sub_1", &items_with_retired, "price_scale")
        .await?;
    // Negotiated deal protection: skips update when price ID doesn't match!
    assert!(
        !stripe
            .change_quantity("sub_1", &items_with_retired, "price_other", 10)
            .await?
    );
    assert!(
        stripe
            .change_quantity("sub_1", &items_with_retired, "price_growth", 10)
            .await?
    );
    stripe
        .add_or_update_metered_pricing("si_1", 42, "report-uuid-1")
        .await?;
    assert!(stripe
        .add_or_update_metered_pricing("si_1", 42, "")
        .await
        .is_err());
    assert_eq!(stripe.pay_invoice("in_ok").await?.status, "paid");
    assert!(matches!(
        stripe.pay_invoice("in_sca").await,
        Err(BillingError::RequiresAction {
            payment_intent_client_secret: Some(_)
        })
    ));
    let extended = stripe.extend_trial("sub_1", 9999, 1_700_000_000).await?;
    assert_eq!(
        extended,
        1_700_000_000 + (MAX_TRIAL_LENGTH_IN_DAYS as i64) * 86_400
    );
    stripe.cancel_subscription("sub_1").await?;
    assert_eq!(cancel_attempts.load(Ordering::Relaxed), 2);
    assert_eq!(stripe.get_customer_balance("cus_123").await?, -2500);
    assert_eq!(bal_attempts.load(Ordering::Relaxed), 2);

    // Webhook HMAC verification + Billing router
    let wh_secret = "whsec_test_secret_123";
    let raw_evt = br#"{"id":"evt_1","type":"payment_method.attached","data":{}}"#;
    let now_ts = Utc::now().timestamp();
    let good_sig = sign_stripe_webhook_payload(raw_evt, wh_secret, now_ts)?;
    assert_eq!(
        verify_stripe_webhook_signature(raw_evt, &good_sig, wh_secret, now_ts)?,
        now_ts
    );
    assert!(verify_stripe_webhook_signature(raw_evt, &good_sig, wh_secret, now_ts + 400).is_err());
    assert!(verify_stripe_webhook_signature(b"tampered", &good_sig, wh_secret, now_ts).is_err());

    let project = "5d0f2a6c-3b1e-4c7d-9a8f-0e1d2c3b4a59";
    let bill_state = Arc::new(BillingApiState {
        is_billing_enabled: true,
        webhook_secret: wh_secret.to_string(),
        provider: stripe,
        payg_allowed: RwLock::new(HashMap::from([(project.to_string(), true)])),
        project_customers: RwLock::new(HashMap::from([(
            project.to_string(),
            "cus_123".to_string(),
        )])),
        handled_events: RwLock::new(Vec::new()),
    });
    let ids = Identities::new();
    ids.known_project(project);
    let (member_header, member_token) = ids.member(project, &["ProjectMember"])?;
    let (viewer_header, viewer_token) = ids.member(project, &["BillingViewer"])?;
    let bill_app = build_billing_router(Arc::clone(&bill_state), ids.auth());
    assert_eq!(
        bill_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/billing/webhook")
                    .header("stripe-signature", &good_sig)
                    .body(Body::from(raw_evt.as_slice()))?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(bill_state.handled_events.read().len(), 1);
    assert_eq!(
        bill_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/billing/pay-as-you-go-status")
                    .header(member_header, member_token)
                    .header("tenantid", project)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        bill_app
            .oneshot(
                Request::builder()
                    .uri("/billing/customer-balance")
                    .header(viewer_header, viewer_token)
                    .header("tenantid", project)
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    srv_task.abort();
    Ok(())
}
