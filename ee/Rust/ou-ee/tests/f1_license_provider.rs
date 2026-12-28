//! The cached license provider, seat arithmetic and the license server's
//! request limiter, pinned against `ee/Server/License/LicenseProvider.ts`,
//! `EnterpriseLicenseSeats.ts` and `LicenseServerRateLimit.ts`.

use async_trait::async_trait;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_ee::license::{
    classify_license, encode_ed25519_spki_pem, evaluate_seat_limit, issue_license_token,
    verify_license_token, EnterpriseFeature, InMemoryLicenseInputsLoader, LicenseInputs,
    LicenseInputsLoader, LicenseProvider, LicenseServerRateLimitBucket,
    LicenseServerRateLimitScope, LicenseServerRateLimiter, LicenseSnapshot, LicenseStatus,
    LicenseTokenClaims, LicenseTokenSource, LicenseVerification, ReportedInstanceUsage,
    TrustedLicenseKeyRing, LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER, LICENSE_TOKEN_MAX_LENGTH,
};
use ou_security::RateLimitDecision;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn trial_inputs(now: DateTime<Utc>) -> LicenseInputs {
    LicenseInputs {
        enterprise_edition_first_seen_at: Some(now),
        ..Default::default()
    }
}

fn snapshot(status: LicenseStatus, user_limit: Option<u64>) -> LicenseSnapshot {
    LicenseSnapshot {
        status,
        verification: LicenseVerification::Verified,
        source: LicenseTokenSource::Database,
        reason: None,
        message: None,
        company_name: None,
        user_limit,
        is_evaluation: false,
        features: BTreeSet::from([EnterpriseFeature::All]),
        expires_at: None,
        grace_ends_at: None,
        can_be_white_labelled: true,
        environment: None,
        valid_until_ms: 0,
    }
}

/// A loader that holds every load until the test lets it finish.
#[derive(Debug)]
struct HeldLoader {
    started: Notify,
    finish: Notify,
    inputs: LicenseInputs,
}

#[async_trait]
impl LicenseInputsLoader for HeldLoader {
    async fn load_inputs(&self) -> Result<LicenseInputs, String> {
        self.started.notify_one();
        self.finish.notified().await;
        Ok(self.inputs.clone())
    }
}

#[tokio::test]
async fn a_provider_that_cannot_load_its_inputs_says_so() -> TestResult {
    let now = Utc::now();
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default()));
    loader.set_result(Err("database down".to_string()));
    let provider = LicenseProvider::new(loader, TrustedLicenseKeyRing::empty());
    let snapshot = provider.get_snapshot(now).await;
    assert_eq!(snapshot.status, LicenseStatus::Missing);
    assert_eq!(snapshot.reason.as_deref(), Some("inputs-unavailable"));
    assert_eq!(
        format!("{provider:?}"),
        "LicenseProvider { has_marketplace_override: false, is_billing_enabled: false }"
    );
    Ok(())
}

#[tokio::test]
async fn inputs_loaded_across_an_invalidation_are_not_kept() -> TestResult {
    let now = Utc::now();
    let loader = Arc::new(HeldLoader {
        started: Notify::new(),
        finish: Notify::new(),
        inputs: trial_inputs(now),
    });
    let provider = Arc::new(LicenseProvider::new(
        Arc::clone(&loader) as Arc<dyn LicenseInputsLoader>,
        TrustedLicenseKeyRing::empty(),
    ));

    // The license changes while a read is loading: what that read loaded is
    // already stale, so it neither becomes the inputs nor the cached answer.
    let reader = tokio::spawn({
        let provider = Arc::clone(&provider);
        async move { provider.get_snapshot(now).await }
    });
    loader.started.notified().await;
    provider.invalidate();
    loader.finish.notify_one();
    let stale = reader.await?;
    assert_eq!(stale.reason.as_deref(), Some("inputs-unavailable"));

    // The next read loads afresh.
    loader.finish.notify_one();
    let fresh = provider.get_snapshot(now).await;
    assert_eq!(fresh.status, LicenseStatus::Trial);
    Ok(())
}

#[tokio::test]
async fn a_snapshot_is_reclassified_from_cached_inputs_once_it_lapses() -> TestResult {
    let now = Utc::now();
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(trial_inputs(now)));
    let provider = LicenseProvider::new(
        Arc::clone(&loader) as Arc<dyn LicenseInputsLoader>,
        TrustedLicenseKeyRing::empty(),
    );
    assert_eq!(
        provider.get_snapshot(now).await.status,
        LicenseStatus::Trial
    );

    // Past the snapshot's second but within the inputs' minute, the cached
    // inputs are classified again without another load.
    loader.set_result(Err("database down".to_string()));
    let later = provider
        .get_snapshot(now + ChronoDuration::seconds(2))
        .await;
    assert_eq!(later.status, LicenseStatus::Trial);
    Ok(())
}

#[tokio::test]
async fn a_marketplace_license_takes_over_when_it_ranks_higher() -> TestResult {
    let now = Utc::now();
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default()));
    let provider = LicenseProvider::new(loader, TrustedLicenseKeyRing::empty());
    assert!(
        !provider
            .can_configure_feature(EnterpriseFeature::Scim, now)
            .await
    );

    provider.set_marketplace_snapshot(Some(snapshot(LicenseStatus::Valid, None)));
    assert_eq!(
        format!("{provider:?}"),
        "LicenseProvider { has_marketplace_override: true, is_billing_enabled: false }"
    );
    assert_eq!(
        provider.get_snapshot(now).await.status,
        LicenseStatus::Valid
    );
    assert!(
        provider
            .is_feature_active(EnterpriseFeature::Scim, now)
            .await
    );
    assert!(
        provider
            .can_configure_feature(EnterpriseFeature::Scim, now)
            .await
    );
    assert!(provider.is_white_label_allowed(false, now).await);

    provider.set_marketplace_snapshot(None);
    assert_eq!(
        provider.get_snapshot(now).await.status,
        LicenseStatus::Missing
    );
    Ok(())
}

/// A page and an email ask whether they may show the installation's own name of the license held,
/// without waiting (#16862): the marketplace's license counts there as it does for whoever waits,
/// so a paid one, which carries no white label, ends that of a license token in its grace.
#[tokio::test]
async fn the_license_held_counts_the_marketplaces_as_the_one_awaited_does() -> TestResult {
    let now = Utc::now();
    let rng = aws_lc_rs::rand::SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "keygen")?;
    let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "from_pkcs8")?;
    let raw_pub: [u8; 32] = key_pair.public_key().as_ref().try_into()?;
    let (kid, token) = issue_license_token(
        &key_pair,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-1".to_string(),
            license_key: "key-1".to_string(),
            company_name: "Acme".to_string(),
            exp: (now - ChronoDuration::days(1)).timestamp(),
            iat: Some((now - ChronoDuration::days(30)).timestamp()),
            features: vec!["*".to_string()],
            user_limit: None,
            is_evaluation: false,
            can_be_white_labelled: Some(true),
            environment: None,
            instance_id: None,
        },
    )?;
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &encode_ed25519_spki_pem(&raw_pub))?;
    let inputs = LicenseInputs {
        db_token: Some(token),
        ..LicenseInputs::default()
    };
    let provider = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(inputs)),
        ring,
    ));
    let both = |at: DateTime<Utc>| {
        let provider = Arc::clone(&provider);
        async move {
            let held = provider.is_white_label_allowed_cached(false, at);
            (held, provider.is_white_label_allowed(false, at).await)
        }
    };
    let snapshot_in_grace = provider.get_snapshot(now).await;
    assert_eq!(snapshot_in_grace.status, LicenseStatus::Grace);
    assert_eq!(both(now).await, (true, true));

    provider.set_marketplace_snapshot(Some(LicenseSnapshot {
        can_be_white_labelled: false,
        ..snapshot(LicenseStatus::Valid, None)
    }));
    let _ = provider.get_snapshot(now).await;
    for seconds in [0, 2, 59] {
        assert_eq!(
            both(now + ChronoDuration::seconds(seconds)).await,
            (false, false),
            "{seconds}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn billing_enabled_bypasses_offline_license_feature_gates() -> TestResult {
    let now = Utc::now();
    // Expired self-hosted trial with no Ed25519 token: both active & configure fail closed when billing is off.
    let expired_inputs = LicenseInputs {
        enterprise_edition_first_seen_at: Some(now - ChronoDuration::days(60)),
        ..LicenseInputs::default()
    };
    let provider = LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(expired_inputs)),
        TrustedLicenseKeyRing::empty(),
    )
    .with_billing_enabled(true);

    assert!(provider.is_billing_enabled());
    assert!(
        provider
            .is_feature_active(EnterpriseFeature::Scim, now)
            .await
    );
    assert!(
        provider
            .can_configure_feature(EnterpriseFeature::InstanceHealth, now)
            .await
    );
    assert!(
        provider
            .can_configure_feature(EnterpriseFeature::Backups, now)
            .await
    );
    // Custom white-label branding remains forbidden in SaaS billing mode.
    assert!(!provider.is_white_label_allowed(true, now).await);

    provider.set_billing_enabled(false);
    assert!(!provider.is_billing_enabled());
    assert!(
        !provider
            .is_feature_active(EnterpriseFeature::Scim, now)
            .await
    );
    assert!(
        !provider
            .can_configure_feature(EnterpriseFeature::InstanceHealth, now)
            .await
    );
    Ok(())
}

#[test]
fn seats_held_elsewhere_count_only_when_this_instance_is_known() {
    let licensed = snapshot(LicenseStatus::Valid, Some(10));
    let usage =
        |instance_id: &str, user_count: Option<u64>, counted: Option<bool>| ReportedInstanceUsage {
            instance_id: instance_id.to_string(),
            user_count,
            is_counted_towards_usage: counted,
        };

    // This instance's own report is known: the others hold the rest.
    let known = evaluate_seat_limit(
        false,
        &licensed,
        "here",
        4,
        Some(9),
        &[usage("here", Some(3), None), usage("there", Some(6), None)],
    );
    assert_eq!(known.other_instance_seats, Some(6));
    assert_eq!(known.seats_in_use, 10);
    assert!(!known.has_seat_for_new_user);

    // Not reported yet, or not counted towards usage: the larger of the two
    // counts stands in, never their sum.
    for instances in [
        vec![usage("there", Some(6), None)],
        vec![usage("here", Some(3), Some(false))],
        vec![usage("here", None, Some(true))],
    ] {
        let unknown = evaluate_seat_limit(false, &licensed, "here", 4, Some(9), &instances);
        assert_eq!(unknown.other_instance_seats, None);
        assert_eq!(unknown.seats_in_use, 9);
        assert!(unknown.has_seat_for_new_user);
    }
    let alone = evaluate_seat_limit(false, &licensed, "here", 4, None, &[]);
    assert_eq!(alone.seats_in_use, 4);
}

/// A cache that is down.
struct DownCache;

#[async_trait]
impl CacheBackend for DownCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }
    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }
    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }
}

#[async_trait]
impl DistributedLock for DownCache {
    async fn acquire(&self, _key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }
    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }
}

#[tokio::test]
async fn the_limiter_counts_each_address_and_fails_open() -> TestResult {
    // The first refusal in a window is logged: every field of that line is computed.
    ou_testkit::trace_everything();
    let ip = Some("203.0.113.9");
    let limiter = LicenseServerRateLimiter::new(Arc::new(LocalCacheBackend::new(512)), 900);
    let validate = LicenseServerRateLimitBucket::Validate;
    assert_eq!(limiter.config(validate), validate.default_config());
    assert!(format!("{limiter:?}").starts_with("LicenseServerRateLimiter { configs: ["));
    // 120 requests per address a window, whichever key each names.
    for n in 0..120 {
        let key = format!("key-{n}");
        let decision = limiter.consume(validate, Some(&key), ip).await;
        assert_eq!(decision, RateLimitDecision::Allowed);
    }

    let refused = limiter.consume(validate, Some("one more"), ip).await;
    assert!(matches!(
        refused,
        RateLimitDecision::RateLimited {
            scope: LicenseServerRateLimitScope::Ip,
            is_first_rejection_in_window: true,
            ..
        }
    ));
    let refused_again = limiter.consume(validate, Some("two more"), ip).await;
    assert!(matches!(
        refused_again,
        RateLimitDecision::RateLimited {
            scope: LicenseServerRateLimitScope::Ip,
            is_first_rejection_in_window: false,
            ..
        }
    ));

    // With the cache down every request is let through, as Node lets it.
    let open = LicenseServerRateLimiter::new(Arc::new(DownCache), 900);
    for _ in 0..3 {
        let decision = open.consume(validate, Some("A"), ip).await;
        assert_eq!(decision, RateLimitDecision::CounterUnavailable);
    }
    Ok(())
}

#[test]
fn oversized_tokens_unbound_declarative_tokens_and_cloud_seats() -> TestResult {
    let now = Utc::now();
    let rng = aws_lc_rs::rand::SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "keygen")?;
    let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "from_pkcs8")?;
    let raw_pub: [u8; 32] = key_pair.public_key().as_ref().try_into()?;
    let pub_pem = encode_ed25519_spki_pem(&raw_pub);
    let (kid, token) = issue_license_token(
        &key_pair,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-1".to_string(),
            license_key: "key-1".to_string(),
            company_name: "Acme".to_string(),
            exp: (now + ChronoDuration::days(30)).timestamp(),
            iat: Some(now.timestamp()),
            features: vec!["*".to_string()],
            user_limit: Some(10),
            is_evaluation: false,
            can_be_white_labelled: None,
            environment: None,
            instance_id: None,
        },
    )?;
    let mut ring = TrustedLicenseKeyRing::empty();
    assert!(ring.insert_verified_pem("wrong-kid", &pub_pem).is_err());
    ring.insert_verified_pem(&kid, &pub_pem)?;

    let huge = "a".repeat(LICENSE_TOKEN_MAX_LENGTH + 1);
    assert!(verify_license_token(&huge, &ring, None).is_err());

    let snap = classify_license(
        &LicenseInputs {
            env_token: Some(token),
            instance_id: Some("inst-1".to_string()),
            ..LicenseInputs::default()
        },
        &ring,
        now,
    );
    assert_eq!(snap.status, LicenseStatus::Invalid);
    assert_eq!(snap.reason.as_deref(), Some("instance-mismatch"));

    let valid_snap = snapshot(LicenseStatus::Valid, Some(5));
    let seats = evaluate_seat_limit(true, &valid_snap, "inst-1", 99, None, &[]);
    assert!(!seats.enforced);
    assert!(seats.has_seat_for_new_user);
    Ok(())
}
