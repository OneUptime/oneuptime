//! The live updates connections (#14998, the Node release's
//! `realtime-connections` check, #12776, #12976): what the App servers count
//! in Valkey, read by OneUptime Health.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_admin::health_findings::PgInstallationHealthFindings;
use ou_admin::realtime_connections::{
    RealtimeConnectionCounts, RealtimeConnectionErrorKind, RealtimeConnectionsKeys,
    RealtimeTransport, REALTIME_CONNECTIONS_CHECK,
};
use ou_admin::status_health::InstallationHealthLevel;
use ou_cache::{CacheBackend, CacheStructures, ValkeyCacheBackend};
use uuid::Uuid;

use crate::support::TestResult;

fn ids(report: &ou_admin::health_findings::InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
}

/// Two App servers count what their realtime servers refused: most of the
/// last hour's are WebSocket requests a proxy took the Upgrade header off.
/// OneUptime Health says so, with the proxy's fix; and once a day of
/// connections has had no WebSocket, that a proxy blocks WebSockets.
#[tokio::test]
async fn many_refused_connections_and_a_day_of_long_polling_are_said() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let without = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    let not_made = without
        .unchecked
        .iter()
        .find(|entry| entry.check == REALTIME_CONNECTIONS_CHECK)
        .ok_or("the check is said as not made")?;
    assert_eq!(
        not_made.sentence,
        "Could not be checked: Valkey is not set up on this server"
    );

    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let keys = RealtimeConnectionsKeys::prefixed(&format!("ou-admin-test:{}:", Uuid::new_v4()));
    let evaluate = || {
        PgInstallationHealthFindings::new(pool.clone())
            .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
            .with_realtime_connections_keys(keys.clone())
    };
    let report = evaluate().evaluate_detailed().await;
    assert!(
        report
            .checked
            .iter()
            .any(|checked| checked == REALTIME_CONNECTIONS_CHECK),
        "{:?}",
        report.unchecked
    );
    assert!(!ids(&report)
        .iter()
        .any(|id| id.contains("live-updates") || id.starts_with("realtime-connection")));

    for (app, refused) in [("app-0", 70), ("app-1", 40)] {
        let counts = Arc::new(
            RealtimeConnectionCounts::new(Arc::clone(&valkey))
                .with_keys(keys.clone())
                .with_flush_every(Duration::from_secs(60)),
        );
        for _ in 0..refused {
            counts.record_refusal(RealtimeConnectionErrorKind::UpgradeNotForwarded);
        }
        counts.record_refusal(RealtimeConnectionErrorKind::Other);
        for _ in 0..6 {
            counts.record_connection(RealtimeTransport::Polling);
        }
        counts.flush().await;
        assert_eq!(counts.pending_count(), 0, "{app}'s counts are written");
    }
    // The App servers have counted for more than a day.
    valkey
        .set(
            &keys.since,
            (Utc::now() - chrono::Duration::hours(25)).to_rfc3339(),
            Duration::from_secs(600),
        )
        .await?;

    let report = evaluate().evaluate_detailed().await;
    let refused = report
        .findings
        .iter()
        .find(|finding| finding.id == "realtime-connection-errors")
        .ok_or_else(|| format!("the refused connections: {:?}", ids(&report)))?;
    assert_eq!(refused.level, InstallationHealthLevel::Warn);
    assert_eq!(
        refused.sentence,
        "112 live updates connections to /realtime/ failed in the last hour, most of them WebSocket requests that reached OneUptime without their Upgrade header: a proxy in front of OneUptime does not forward WebSocket connections, so browsers fall back to long-polling."
    );
    let polling = report
        .findings
        .iter()
        .find(|finding| finding.id == "live-updates-long-polling-only")
        .ok_or_else(|| format!("the long-polling: {:?}", ids(&report)))?;
    assert!(polling
        .sentence
        .contains("none of the 12 live updates connections"));

    let at = Utc::now().timestamp_millis();
    valkey.delete(&keys.errors_window(at)).await?;
    valkey.delete(&keys.transports_window(at)).await?;
    valkey.delete(&keys.since).await?;
    Ok(())
}

/// A connection counted twice was one that the cache had taken in a write that failed after it.
#[tokio::test]
async fn a_connection_is_counted_once_when_the_cache_fails_half_way() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let keys = RealtimeConnectionsKeys::prefixed(&format!("ou-admin-test:{}:", Uuid::new_v4()));
    let counts = Arc::new(
        RealtimeConnectionCounts::new(Arc::clone(&valkey))
            .with_keys(keys.clone())
            .with_flush_every(Duration::from_secs(600)),
    );
    for _ in 0..3 {
        counts.record_refusal(RealtimeConnectionErrorKind::BadRequest);
        counts.record_connection(RealtimeTransport::Polling);
        counts.record_connection(RealtimeTransport::WebSocket);
    }
    // The hours of the transports hold something that nothing can be added to.
    let at = Utc::now().timestamp_millis();
    let hours = [0, 3_600_000].map(|later| keys.transports_window(at + later));
    for hour in &hours {
        let kept_for = Duration::from_secs(600);
        valkey.set(hour, "no hash".to_string(), kept_for).await?;
    }
    counts.flush().await;
    assert_eq!(counts.pending_count(), 6, "the transports' alone are left");

    for hour in &hours {
        valkey.delete(hour).await?;
    }
    counts.record_connection(RealtimeTransport::Polling);
    counts.flush().await;
    assert_eq!(counts.pending_count(), 0);
    let mut written = BTreeMap::new();
    let refused = [0, 300_000].map(|later| keys.errors_window(at + later));
    for window in refused.iter().chain(&hours) {
        for (field, count) in valkey.hash_entries(window).await? {
            *written.entry(field).or_insert(0) += count.parse::<i64>()?;
        }
        valkey.delete(window).await?;
    }
    valkey.delete(&keys.since).await?;
    let expected = [("bad-request", 3), ("polling", 4), ("websocket", 3)];
    let expected = expected.map(|(field, count)| (field.to_string(), count));
    assert_eq!(written, BTreeMap::from(expected));
    Ok(())
}
