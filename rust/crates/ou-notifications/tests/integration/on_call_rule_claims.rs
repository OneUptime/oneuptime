//! Claims on a person's on-call log, and the claim kept in flight while its page is on
//! its way (Node's `OnCallRuleClaimsInFlight` and
//! `UserOnCallLogService.settleRuleClaimInFlight`).

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_notifications::rules::{
    OnCallRuleClaimInFlight, OnCallRuleClaimSettlement, OnCallRuleClaimStore,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The Redis key Node keeps log `log-1`'s claim in flight under.
const NODE_KEY_OF_LOG_1: &str = "on-call-rule-claims-in-flight-log-1";

fn t0() -> Result<DateTime<Utc>, chrono::ParseError> {
    "2026-06-01T10:00:00Z".parse()
}

fn in_flight(claim_key: &str, claimed_at: DateTime<Utc>, owed: bool) -> OnCallRuleClaimInFlight {
    OnCallRuleClaimInFlight {
        claim_key: claim_key.to_owned(),
        rule_id: "rule-1".to_owned(),
        claimed_at_ms: claimed_at.timestamp_millis(),
        owed,
    }
}

/// A Valkey that cannot be reached: every command fails.
#[derive(Debug)]
struct UnreachableCache;

#[async_trait::async_trait]
impl CacheBackend for UnreachableCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("connection refused".to_owned()))
    }

    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("connection refused".to_owned()))
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("connection refused".to_owned()))
    }
}

#[test]
fn a_delivery_is_claimed_once_per_log() -> TestResult {
    let t0 = t0()?;
    let store = OnCallRuleClaimStore::new(None);
    assert!(store.try_claim("log-1", "rule-1", t0));
    assert!(!store.try_claim("log-1", "rule-1", t0 + ChronoDuration::minutes(1)));
    assert!(store.try_claim("log-2", "rule-1", t0));
    assert_eq!(
        store.claims_map("log-1"),
        HashMap::from([("rule-1".to_owned(), t0.timestamp_millis())])
    );
    Ok(())
}

#[test]
fn a_claim_is_given_back_only_at_the_moment_it_was_taken() -> TestResult {
    let t0 = t0()?;
    let at = t0.timestamp_millis();
    let store = OnCallRuleClaimStore::new(None);
    assert!(!store.release_claim("log-1", "rule-1", at));

    assert!(store.try_claim("log-1", "rule-1", t0));
    assert!(!store.release_claim("log-1", "rule-1", at + 1));
    assert!(store.claim_keys("log-1").contains("rule-1"));

    assert!(store.release_claim("log-1", "rule-1", at));
    assert!(store.claim_keys("log-1").is_empty());
    Ok(())
}

#[test]
fn seeding_claims_never_overwrites_what_the_log_holds() -> TestResult {
    let t0 = t0()?;
    let store = OnCallRuleClaimStore::new(None);
    assert!(store.try_claim("merged-log", "rule-1", t0));
    store.seed_claims(
        "merged-log",
        &HashMap::from([("rule-1".to_owned(), 1), ("rule-2".to_owned(), 2)]),
    );
    assert_eq!(
        store.claims_map("merged-log"),
        HashMap::from([
            ("rule-1".to_owned(), t0.timestamp_millis()),
            ("rule-2".to_owned(), 2),
        ])
    );
    Ok(())
}

#[tokio::test]
async fn without_valkey_a_claim_in_flight_is_kept_in_process() -> TestResult {
    let store = OnCallRuleClaimStore::default();
    assert!(format!("{store:?}").contains("has_cache: false"));

    let claim = in_flight("rule-1", t0()?, false);
    store.keep_in_flight("log-1", claim.clone()).await;
    assert_eq!(store.read_in_flight("log-1").await, Some(claim));

    store.forget_in_flight("log-1").await;
    assert_eq!(store.read_in_flight("log-1").await, None);
    Ok(())
}

#[tokio::test]
async fn a_claim_in_flight_is_kept_in_valkey_as_node_keeps_it() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(100));
    let store = OnCallRuleClaimStore::new(Some(cache.clone()));
    store
        .keep_in_flight(
            "log-1",
            OnCallRuleClaimInFlight {
                claim_key: "rule-1:repeat:2".to_owned(),
                rule_id: "rule-1".to_owned(),
                claimed_at_ms: 1_780_000_000_000,
                owed: true,
            },
        )
        .await;

    let kept = cache
        .get(NODE_KEY_OF_LOG_1)
        .await?
        .ok_or("no claim under Node's key")?;
    assert_eq!(
        serde_json::from_str::<Value>(&kept)?,
        json!({
            "claimKey": "rule-1:repeat:2",
            "ruleId": "rule-1",
            "claimedAt": 1_780_000_000_000_i64,
            "owed": true,
        })
    );

    store.forget_in_flight("log-1").await;
    assert_eq!(cache.get(NODE_KEY_OF_LOG_1).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_claim_a_node_worker_kept_is_read() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(100));
    // The fallback's claim, which has no rule; `owed` read as false when absent.
    cache
        .set(
            NODE_KEY_OF_LOG_1,
            r#"{"claimKey":"__fallback__","ruleId":"","claimedAt":1780000000000}"#.to_owned(),
            Duration::from_secs(60),
        )
        .await?;
    let store = OnCallRuleClaimStore::new(Some(cache));
    assert_eq!(
        store.read_in_flight("log-1").await,
        Some(OnCallRuleClaimInFlight {
            claim_key: "__fallback__".to_owned(),
            rule_id: String::new(),
            claimed_at_ms: 1_780_000_000_000,
            owed: false,
        })
    );
    Ok(())
}

#[tokio::test]
async fn what_is_not_a_claim_is_not_read_as_one() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(100));
    let store = OnCallRuleClaimStore::new(Some(cache.clone()));
    for not_a_claim in [
        "not json",
        r#"{"claimKey":"","ruleId":"rule-1","claimedAt":1780000000000}"#,
        r#"{"claimKey":"rule-1","ruleId":"rule-1","claimedAt":0}"#,
        r#"{"claimKey":"rule-1","claimedAt":1780000000000}"#,
        // Keys spelled other than Node's.
        r#"{"claim_key":"rule-1","rule_id":"rule-1","claimed_at_ms":1780000000000,"owed":false}"#,
    ] {
        cache
            .set(
                NODE_KEY_OF_LOG_1,
                not_a_claim.to_owned(),
                Duration::from_secs(60),
            )
            .await?;
        assert_eq!(store.read_in_flight("log-1").await, None, "{not_a_claim}");
    }
    Ok(())
}

#[tokio::test]
async fn with_valkey_down_a_claim_in_flight_is_still_kept_in_process() -> TestResult {
    let store = OnCallRuleClaimStore::new(Some(Arc::new(UnreachableCache)));
    assert!(format!("{store:?}").contains("has_cache: true"));

    let claim = in_flight("rule-1", t0()?, false);
    store.keep_in_flight("log-1", claim.clone()).await;
    assert_eq!(store.read_in_flight("log-1").await, Some(claim));

    store.forget_in_flight("log-1").await;
    assert_eq!(store.read_in_flight("log-1").await, None);
    Ok(())
}

#[tokio::test]
async fn with_no_claim_in_flight_there_is_nothing_to_settle() -> TestResult {
    let store = OnCallRuleClaimStore::new(None);
    assert_eq!(
        store.settle_in_flight_claim("log-1", t0()?, false).await,
        OnCallRuleClaimSettlement::Settled
    );
    Ok(())
}

#[tokio::test]
async fn a_young_claim_kept_before_its_claim_is_taken_is_left_alone() -> TestResult {
    // A claim is kept in flight just BEFORE the log is claimed: another tick that
    // settles in between must leave it, or a crash after the claim would orphan it.
    let t0 = t0()?;
    let store = OnCallRuleClaimStore::new(None);
    store
        .keep_in_flight("log-1", in_flight("rule-1", t0, false))
        .await;
    assert_eq!(
        store
            .settle_in_flight_claim("log-1", t0 + ChronoDuration::seconds(30), false)
            .await,
        OnCallRuleClaimSettlement::NotYet
    );
    assert!(store.read_in_flight("log-1").await.is_some());

    // The claim is taken, and its process stops before the send: it is given back.
    assert!(store.try_claim("log-1", "rule-1", t0));
    assert_eq!(
        store
            .settle_in_flight_claim("log-1", t0 + ChronoDuration::minutes(3), false)
            .await,
        OnCallRuleClaimSettlement::GivenBack
    );
    assert!(store.claim_keys("log-1").is_empty());
    Ok(())
}

#[tokio::test]
async fn a_claim_whose_page_reached_no_sender_is_given_back_after_two_minutes() -> TestResult {
    let t0 = t0()?;
    let store = OnCallRuleClaimStore::new(None);
    assert!(store.try_claim("log-1", "rule-1", t0));
    store
        .keep_in_flight("log-1", in_flight("rule-1", t0, false))
        .await;
    assert_eq!(
        store
            .settle_in_flight_claim("log-1", t0 + ChronoDuration::minutes(2), false)
            .await,
        OnCallRuleClaimSettlement::GivenBack
    );
    assert!(store.claim_keys("log-1").is_empty());
    assert_eq!(store.read_in_flight("log-1").await, None);
    Ok(())
}

#[tokio::test]
async fn a_claim_whose_rule_wrote_a_notification_stands() -> TestResult {
    let t0 = t0()?;
    let store = OnCallRuleClaimStore::new(None);
    assert!(store.try_claim("log-1", "rule-1", t0));
    store
        .keep_in_flight("log-1", in_flight("rule-1", t0, false))
        .await;
    assert_eq!(
        store
            .settle_in_flight_claim("log-1", t0 + ChronoDuration::minutes(3), true)
            .await,
        OnCallRuleClaimSettlement::Settled
    );
    assert!(store.claim_keys("log-1").contains("rule-1"));
    assert_eq!(store.read_in_flight("log-1").await, None);
    Ok(())
}

#[tokio::test]
async fn a_claim_the_log_no_longer_holds_stands_as_it_is() -> TestResult {
    let t0 = t0()?;
    let store = OnCallRuleClaimStore::new(None);
    assert!(store.try_claim("log-1", "rule-1", t0));
    store
        .keep_in_flight("log-1", in_flight("rule-1", t0, false))
        .await;
    // Given back already, and taken again by a later tick.
    assert!(store.release_claim("log-1", "rule-1", t0.timestamp_millis()));
    let retaken_at = t0 + ChronoDuration::minutes(1);
    assert!(store.try_claim("log-1", "rule-1", retaken_at));

    assert_eq!(
        store
            .settle_in_flight_claim("log-1", t0 + ChronoDuration::minutes(5), false)
            .await,
        OnCallRuleClaimSettlement::Settled
    );
    assert_eq!(
        store.claims_map("log-1"),
        HashMap::from([("rule-1".to_owned(), retaken_at.timestamp_millis())])
    );
    assert_eq!(store.read_in_flight("log-1").await, None);
    Ok(())
}

#[tokio::test]
async fn a_claim_owed_back_is_given_back_at_once() -> TestResult {
    let t0 = t0()?;
    let store = OnCallRuleClaimStore::new(None);
    assert!(store.try_claim("log-1", "rule-1", t0));
    store
        .keep_in_flight("log-1", in_flight("rule-1", t0, true))
        .await;
    // Owed: no waiting, and no notification row is looked for.
    assert_eq!(
        store
            .settle_in_flight_claim("log-1", t0 + ChronoDuration::seconds(5), true)
            .await,
        OnCallRuleClaimSettlement::GivenBack
    );
    assert!(store.claim_keys("log-1").is_empty());
    Ok(())
}

#[tokio::test]
async fn an_owed_claim_the_log_does_not_hold_stands() -> TestResult {
    let t0 = t0()?;
    let store = OnCallRuleClaimStore::new(None);
    store
        .keep_in_flight("log-1", in_flight("rule-1", t0, true))
        .await;
    assert_eq!(
        store
            .settle_in_flight_claim("log-1", t0 + ChronoDuration::seconds(5), false)
            .await,
        OnCallRuleClaimSettlement::Settled
    );
    assert_eq!(store.read_in_flight("log-1").await, None);
    Ok(())
}
