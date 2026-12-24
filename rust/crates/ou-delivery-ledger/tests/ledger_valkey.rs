//! What a sender counts lands in the server's cache under the Node release's
//! keys, and is read back as the Delivery page reads it (#12948): by the
//! minute and by the hour, the projects a failure affects apart, a reason kept
//! for a failure alone. The same with a Valkey and without one (#17579). Keys
//! of this test's own, taken out after.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use fred::interfaces::KeysInterface;
use ou_cache::testing::each_server_cache;
use ou_cache::{CacheBackend, ServerCache, ValkeyCacheBackend};
use ou_delivery_ledger::timing::{remember_run_page_start, take_run_page_start, PageStartMoment};
use ou_delivery_ledger::{
    count_delivery, count_not_sent, count_policy_run_not_started, install, installed,
    DeliveryChannel, DeliveryConfig, DeliveryDispatch, DeliveryLedger, DeliveryOutcome,
    DeliveryProvider, DeliveryReport, DeliveryStatus, LedgerKey, LedgerRead, LedgerRecord, HOUR_MS,
};
use ou_runtime::app_metrics::notification::PageStartKind;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Every key of the ledger under `prefix`, taken out of the Valkey the tests share.
async fn clean(
    cache: &dyn CacheBackend,
    ledger: &DeliveryLedger,
    now: DateTime<Utc>,
) -> TestResult {
    let now_ms = now.timestamp_millis();
    let this_hour = now_ms.div_euclid(HOUR_MS) * HOUR_MS;
    for back in 0..26 {
        let hour = this_hour - back * HOUR_MS;
        cache.delete(&ledger.minutes_key(hour)).await?;
        cache.delete(&ledger.hours_key(hour)).await?;
    }
    for channel in ou_delivery_ledger::NOTIFICATION_DELIVERY_CHANNELS {
        for config in DeliveryConfig::ALL {
            cache
                .delete(&ledger.failed_projects_key(channel, config))
                .await?;
        }
    }
    Ok(())
}

fn count_of(read: &LedgerRead, field: &str) -> u64 {
    read.hours
        .iter()
        .filter(|count| count.key.to_field() == field)
        .map(|count| count.count)
        .sum()
}

fn minute_count_of(read: &LedgerRead, field: &str) -> u64 {
    read.minutes
        .iter()
        .filter(|count| count.key.to_field() == field)
        .map(|count| count.count)
        .sum()
}

#[tokio::test]
async fn a_count_is_kept_by_the_minute_and_the_hour_and_its_project_apart() -> TestResult {
    for cache in each_server_cache().await? {
        counts_are_kept_apart(cache).await?;
    }
    Ok(())
}

async fn counts_are_kept_apart(cache: Arc<dyn ServerCache>) -> TestResult {
    let prefix = format!("ou-delivery-ledger-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&cache)).with_prefix(&prefix);
    let now = Utc::now();
    let failed = LedgerKey {
        channel: DeliveryChannel::Sms,
        config: DeliveryConfig::Project,
        is_on_call_page: true,
        outcome: DeliveryOutcome::Failed,
        reason: "twilio:21211".to_string(),
    };
    let project_a = Uuid::new_v4().to_string();
    let project_b = Uuid::new_v4().to_string();
    for project in [&project_a, &project_a, &project_b] {
        ledger
            .write(&LedgerRecord {
                key: failed.clone(),
                project_id: Some(project.clone()),
                at: Some(now),
            })
            .await?;
    }
    // Two hours ago: in the day, not in the last hour.
    ledger
        .write(&LedgerRecord {
            key: failed.clone(),
            project_id: Some(Uuid::new_v4().to_string()),
            at: Some(now - chrono::Duration::hours(2)),
        })
        .await?;
    // A message that went out keeps no reason and no project.
    ledger
        .write(&LedgerRecord {
            key: LedgerKey {
                outcome: DeliveryOutcome::Sent,
                ..failed.clone()
            },
            project_id: Some(Uuid::new_v4().to_string()),
            at: Some(now),
        })
        .await?;
    // A reason that is not a code kept is left out, the count kept.
    ledger
        .write(&LedgerRecord {
            key: LedgerKey {
                reason: "twilio:500".to_string(),
                ..failed.clone()
            },
            project_id: None,
            at: Some(now),
        })
        .await?;

    let read = ledger.read(now).await;
    clean(&cache, &ledger, now).await?;
    let read = read?;

    assert_eq!(
        minute_count_of(&read, "sms|project|1|failed|twilio:21211"),
        3
    );
    assert_eq!(count_of(&read, "sms|project|1|failed|twilio:21211"), 4);
    assert_eq!(count_of(&read, "sms|project|1|sent|"), 1);
    assert_eq!(count_of(&read, "sms|project|1|failed|"), 1);
    let projects = read
        .projects
        .iter()
        .find(|projects| {
            projects.channel == DeliveryChannel::Sms && projects.config == DeliveryConfig::Project
        })
        .ok_or("no projects read for SMS on a project's own settings")?;
    assert_eq!(projects.last_hour, 2);
    assert_eq!(projects.last_day, 3);
    // Every channel and settings is read, an on-call policy's run apart.
    assert_eq!(read.projects.len(), 24);
    assert!(read
        .projects
        .iter()
        .filter(|projects| projects.channel != DeliveryChannel::Sms)
        .all(|projects| projects.last_hour == 0 && projects.last_day == 0));
    Ok(())
}

#[tokio::test]
async fn what_the_senders_count_is_written_once_the_ledger_is_installed() -> TestResult {
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-delivery-ledger-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    install(ledger.clone());
    let project = Uuid::new_v4();

    let mut email = DeliveryDispatch::start(DeliveryChannel::Email).for_project(Some(project));
    email.set_failure_reason(Some("smtp:535".to_string()));
    email.end_as_sent(false);
    let mut push = DeliveryDispatch::start(DeliveryChannel::Push).on_call_page(true);
    push.mark_not_sent();
    push.end_as_sent(false);
    count_not_sent(DeliveryDispatch::start(DeliveryChannel::Webhook));
    count_delivery(DeliveryReport {
        channel: DeliveryChannel::Call,
        config: DeliveryConfig::Server,
        provider: DeliveryProvider::Twilio,
        is_on_call_page: true,
        status: DeliveryStatus::NotAnswered,
        time_to_status: None,
        failure_reason: None,
        project_id: None,
    });
    count_policy_run_not_started(Some(project.to_string()));

    // Counted without being waited for: read until all five are there.
    let mut read = LedgerRead::default();
    for _ in 0..50 {
        read = ledger.read(Utc::now()).await?;
        if read.hours.iter().map(|count| count.count).sum::<u64>() >= 5 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    clean(&valkey, &ledger, Utc::now()).await?;
    assert_eq!(count_of(&read, "email|server|0|failed|smtp:535"), 1);
    assert_eq!(count_of(&read, "push|server|1|not_sent|"), 1);
    assert_eq!(count_of(&read, "webhook|server|0|not_sent|"), 1);
    assert_eq!(count_of(&read, "call|server|1|not_answered|"), 1);
    assert_eq!(count_of(&read, "on_call_policy|server|1|not_started|"), 1);
    let email_projects = read
        .projects
        .iter()
        .find(|projects| {
            projects.channel == DeliveryChannel::Email && projects.config == DeliveryConfig::Server
        })
        .ok_or("no projects read for email")?;
    assert_eq!(email_projects.last_day, 1);
    Ok(())
}

#[tokio::test]
async fn pipelined_write_sets_ttl_and_prunes_stale_failed_projects() -> TestResult {
    for cache in each_server_cache().await? {
        stale_projects_are_forgotten(cache).await?;
    }
    Ok(())
}

async fn stale_projects_are_forgotten(cache: Arc<dyn ServerCache>) -> TestResult {
    let prefix = format!("ou-delivery-ledger-cluster-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&cache)).with_prefix(&prefix);
    let now = Utc::now();
    let stale_at = now - chrono::Duration::hours(25);
    let stale_project = Uuid::new_v4().to_string();
    let fresh_project = Uuid::new_v4().to_string();
    let failed_key = LedgerKey {
        channel: DeliveryChannel::Webhook,
        config: DeliveryConfig::Project,
        is_on_call_page: false,
        outcome: DeliveryOutcome::Failed,
        reason: "http:502".to_string(),
    };

    // Record an old failure (>24h ago), then a fresh failure which prunes the stale entry.
    ledger
        .write(&LedgerRecord {
            key: failed_key.clone(),
            project_id: Some(stale_project),
            at: Some(stale_at),
        })
        .await?;
    ledger
        .write(&LedgerRecord {
            key: failed_key,
            project_id: Some(fresh_project),
            at: Some(now),
        })
        .await?;

    let read = ledger.read(now).await?;
    let webhook_projects = read
        .projects
        .iter()
        .find(|p| p.channel == DeliveryChannel::Webhook && p.config == DeliveryConfig::Project)
        .ok_or("missing webhook project counts")?;
    assert_eq!(webhook_projects.last_hour, 1);
    assert_eq!(webhook_projects.last_day, 1);

    let Some(valkey) = cache.as_valkey() else {
        // How long each key is kept is asked of Valkey itself.
        return Ok(());
    };
    let now_hour = now.timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    let client = valkey.client();
    let min_ttl: i64 = client.ttl(ledger.minutes_key(now_hour)).await?;
    let hr_ttl: i64 = client.ttl(ledger.hours_key(now_hour)).await?;
    let zset_ttl: i64 = client
        .ttl(ledger.failed_projects_key(DeliveryChannel::Webhook, DeliveryConfig::Project))
        .await?;
    clean(valkey, &ledger, now).await?;
    clean(valkey, &ledger, stale_at).await?;

    assert!(min_ttl > 0, "minutes hash should have TTL set: {min_ttl}");
    assert!(hr_ttl > 0, "hours hash should have TTL set: {hr_ttl}");
    assert!(
        zset_ttl > 0,
        "failed projects zset should have TTL set: {zset_ttl}"
    );
    Ok(())
}

#[tokio::test]
async fn an_installed_ledger_is_read_and_a_page_s_start_is_taken_once() -> TestResult {
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-delivery-ledger-last-hour:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    install(ledger.clone());
    assert!(installed().is_some());

    let now = Utc::now();
    let key = LedgerKey {
        channel: DeliveryChannel::Email,
        config: DeliveryConfig::Server,
        is_on_call_page: false,
        outcome: DeliveryOutcome::Sent,
        reason: String::new(),
    };
    ledger
        .write(&LedgerRecord {
            key,
            project_id: None,
            at: Some(now),
        })
        .await?;

    let read = ledger.read(now).await;
    clean(&valkey, &ledger, now).await?;
    assert_eq!(
        read?
            .minutes
            .iter()
            .filter(|m| m.key.to_field() == "email|server|0|sent|")
            .map(|m| m.count)
            .sum::<u64>(),
        1
    );

    // Exercise atomic Valkey `take` path in `timing::take_run_page_start`.
    let run_id = format!("valkey-run-{}", Uuid::new_v4());
    let moment = PageStartMoment {
        started_at: now,
        start: PageStartKind::RecordCreated,
    };
    remember_run_page_start(valkey.as_ref(), &run_id, moment).await;
    let first = take_run_page_start(valkey.as_ref(), &run_id).await;
    let second = take_run_page_start(valkey.as_ref(), &run_id).await;
    assert_eq!(
        first.map(|m| (m.start, m.started_at.timestamp_millis())),
        Some((PageStartKind::RecordCreated, now.timestamp_millis()))
    );
    assert_eq!(second, None);

    // Exercise with_prefix and the read of an empty prefix.
    let no_colon = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix("ou-dl-no-colon");
    assert!(no_colon.minutes_key(0).starts_with("ou-dl-no-colon"));
    let empty_prefix = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix("");
    assert!(!empty_prefix.minutes_key(0).is_empty());
    let empty_read = DeliveryLedger::new(Arc::clone(&valkey))
        .with_prefix(&format!("ou-dl-empty:{}:", Uuid::new_v4()))
        .read(now)
        .await?;
    assert!(empty_read.minutes.is_empty() && empty_read.hours.is_empty());
    Ok(())
}
