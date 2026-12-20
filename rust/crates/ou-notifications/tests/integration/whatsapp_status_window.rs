//! Whether Meta is asked to send a WhatsApp status again (`503`) when no log has its
//! message's id yet, as Node's `App/FeatureSet/Notification/API/WhatsApp.ts` decides:
//! the status happened at most 10 minutes ago (`isRecentStatus`) and a message is on
//! its way to Meta, sent less than 5 minutes ago and not answered yet
//! (`isSendOnItsWay`).

use async_trait::async_trait;
use chrono::Utc;
use http::StatusCode;
use ou_cache::{
    CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease, ValkeyCacheBackend,
};
use ou_notifications::messaging_push::{
    WHATSAPP_SENDS_ON_THEIR_WAY_KEY, WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS,
    WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS,
};
use ou_notifications::{whatsapp_unknown_id_http_status, WhatsAppSending, WhatsAppSendsOnTheirWay};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_status_up_to_ten_minutes_old_is_asked_for_again_while_a_send_is_on_its_way() {
    for age in [0, 299, 300, 301, 599, 600] {
        assert_eq!(
            whatsapp_unknown_id_http_status(age, WhatsAppSending::OnItsWay),
            StatusCode::SERVICE_UNAVAILABLE,
            "{age}s old"
        );
    }
}

#[test]
fn an_older_status_is_not_asked_for_again() {
    for age in [601, 3_600, 86_400] {
        assert_eq!(
            whatsapp_unknown_id_http_status(age, WhatsAppSending::OnItsWay),
            StatusCode::OK,
            "{age}s old"
        );
    }
}

#[test]
fn a_status_ahead_of_the_clock_is_recent() {
    assert_eq!(
        whatsapp_unknown_id_http_status(-30, WhatsAppSending::OnItsWay),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[test]
fn nothing_is_asked_for_again_while_no_message_is_on_its_way() {
    // Every status up to 10 minutes old was asked for again: another app's message,
    // or one this process never sent, had Meta send its statuses for 10 minutes.
    for age in [-30, 0, 299, 600] {
        assert_eq!(
            whatsapp_unknown_id_http_status(age, WhatsAppSending::NoneOnItsWay),
            StatusCode::OK,
            "{age}s old"
        );
    }
}

/// Now, in milliseconds since the epoch.
fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

const WINDOW_MS: i64 = WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS * 1000;

#[tokio::test]
async fn a_send_is_on_its_way_until_it_is_finished() {
    let sends = WhatsAppSendsOnTheirWay::default();
    // Shown by the key it is kept under.
    assert!(format!("{sends:?}").contains(WHATSAPP_SENDS_ON_THEIR_WAY_KEY));
    assert_eq!(sends.at(now_ms()).await, WhatsAppSending::NoneOnItsWay);

    let first = sends.start().await;
    let second = sends.start().await;
    assert_eq!(sends.at(now_ms()).await, WhatsAppSending::OnItsWay);
    sends.finish(first).await;
    assert_eq!(sends.at(now_ms()).await, WhatsAppSending::OnItsWay);
    sends.finish(second).await;
    assert_eq!(sends.at(now_ms()).await, WhatsAppSending::NoneOnItsWay);
}

#[tokio::test]
async fn a_send_counts_as_on_its_way_for_five_minutes_from_its_start() {
    let sends = WhatsAppSendsOnTheirWay::default();
    let before = now_ms();
    let _on_its_way = sends.start().await;
    let after = now_ms();

    // Node: a log created after now - SEND_ON_ITS_WAY_FOR_MS.
    assert_eq!(sends.at(before).await, WhatsAppSending::OnItsWay);
    assert_eq!(
        sends.at(before + WINDOW_MS - 1).await,
        WhatsAppSending::OnItsWay
    );
    assert_eq!(
        sends.at(after + WINDOW_MS).await,
        WhatsAppSending::NoneOnItsWay
    );
}

#[tokio::test]
async fn a_send_that_never_finished_stops_counting_and_is_forgotten() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(100));
    let sends = WhatsAppSendsOnTheirWay::new(
        Arc::clone(&cache) as Arc<dyn CacheBackend>,
        Arc::clone(&cache) as Arc<dyn DistributedLock>,
        "replica:",
    );
    let key = format!("replica:{WHATSAPP_SENDS_ON_THEIR_WAY_KEY}");
    let six_minutes_ago = now_ms() - 6 * 60 * 1000;
    cache
        .set(
            &key,
            json!({ "crashed": six_minutes_ago, "odd": "x" }).to_string(),
            Duration::from_secs(60),
        )
        .await?;
    assert_eq!(sends.at(now_ms()).await, WhatsAppSending::NoneOnItsWay);

    let send = sends.start().await;
    let stored: Value = serde_json::from_str(&cache.get(&key).await?.unwrap_or_default())?;
    assert_eq!(stored.as_object().map(|sends| sends.len()), Some(1));
    sends.finish(send).await;
    assert_eq!(cache.get(&key).await?, None);

    // What is not a map of sends is none.
    cache
        .set(&key, "not json".to_owned(), Duration::from_secs(60))
        .await?;
    assert_eq!(sends.at(now_ms()).await, WhatsAppSending::NoneOnItsWay);
    Ok(())
}

/// A cache that answers nothing, and a lock that is never free.
struct Unreachable;

#[async_trait]
impl CacheBackend for Unreachable {
    async fn get(&self, _: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("unreachable".to_owned()))
    }
    async fn set(&self, _: &str, _: String, _: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("unreachable".to_owned()))
    }
    async fn delete(&self, _: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("unreachable".to_owned()))
    }
}

#[async_trait]
impl DistributedLock for Unreachable {
    async fn acquire(&self, _: &str, _: Duration) -> Result<Option<LockLease>, CacheError> {
        Ok(None)
    }
    async fn release(&self, _: &LockLease) -> Result<bool, CacheError> {
        Ok(false)
    }
}

#[tokio::test]
async fn a_cache_that_cannot_be_read_holds_up_no_send_and_asks_for_statuses_again() {
    let unreachable = Arc::new(Unreachable);
    let sends = WhatsAppSendsOnTheirWay::new(
        Arc::clone(&unreachable) as Arc<dyn CacheBackend>,
        unreachable,
        "",
    );

    let send = sends.start().await;
    sends.finish(send).await;
    // It cannot tell, so a status with no message yet is asked for again.
    assert_eq!(sends.at(now_ms()).await, WhatsAppSending::OnItsWay);
}

/// The Valkey to test against, or `None` (after saying so) when there is none to use.
fn valkey_url(test: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
    match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => Ok(Some(url)),
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") => Err(format!(
            "{test}: OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1"
        )
        .into()),
        _ => {
            println!("skipped {test}: set OU_TEST_VALKEY_URL to run it against a real Valkey");
            Ok(None)
        }
    }
}

#[tokio::test]
async fn every_replica_sees_a_send_another_has_on_its_way() -> TestResult {
    let Some(url) = valkey_url("every_replica_sees_a_send_another_has_on_its_way")? else {
        return Ok(());
    };
    // Two replicas, each with its own connection, under a prefix of this run's own.
    let prefix = format!("ou-notifications-test:{}:", uuid::Uuid::new_v4().simple());
    let replica = |valkey: ValkeyCacheBackend| {
        let valkey = Arc::new(valkey);
        WhatsAppSendsOnTheirWay::new(
            Arc::clone(&valkey) as Arc<dyn CacheBackend>,
            valkey,
            &prefix,
        )
    };
    let connect = || timeout(Duration::from_secs(10), ValkeyCacheBackend::connect(&url));
    let sending = replica(connect().await??);
    let receiving = replica(connect().await??);

    assert_eq!(receiving.at(now_ms()).await, WhatsAppSending::NoneOnItsWay);
    let send = timeout(Duration::from_secs(10), sending.start()).await?;
    assert_eq!(receiving.at(now_ms()).await, WhatsAppSending::OnItsWay);
    timeout(Duration::from_secs(10), sending.finish(send)).await?;
    assert_eq!(receiving.at(now_ms()).await, WhatsAppSending::NoneOnItsWay);

    // The last send finished took the key with it; nothing of this test is left.
    let cleanup = connect().await??;
    let key = format!("{prefix}{WHATSAPP_SENDS_ON_THEIR_WAY_KEY}");
    assert_eq!(cleanup.get(&key).await?, None);
    cleanup.delete(&key).await?;
    cleanup.delete(&format!("{key}:lock")).await?;
    Ok(())
}

#[test]
fn windows_are_nodes() {
    // STATUS_SENT_AGAIN_WITHIN_MS and SEND_ON_ITS_WAY_FOR_MS.
    assert_eq!(WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS, 10 * 60);
    assert_eq!(WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS, 5 * 60);
}
