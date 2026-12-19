//! The live updates finding behind the proxy the last address check named
//! (#15383, the Node release's `liveUpdatesLongPollingFindings`): an App
//! server keeps what its check found in Valkey, and OneUptime Health - on any
//! App server, or the Workers' record of it - says that proxy's fix when a day
//! of live updates connections had no WebSocket.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_admin::address_check::{AddressCheckProxy, AddressCheckResult, AddressCheckStore};
use ou_admin::health_findings::PgInstallationHealthFindings;
use ou_admin::realtime_connections::{
    RealtimeConnectionCounts, RealtimeConnectionsKeys, RealtimeTransport,
};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use uuid::Uuid;

use crate::support::TestResult;

/// What a check that named `proxy` found, `hours_ago`.
fn checked(proxy: AddressCheckProxy, hours_ago: i64) -> AddressCheckResult {
    AddressCheckResult {
        checked_at: (Utc::now() - chrono::Duration::hours(hours_ago)).to_rfc3339(),
        address: "https://oneuptime.example.test".to_string(),
        proxy: Some(proxy),
        server: Some("nginx/1.27.3".to_string()),
        proxy_headers: vec!["x-forwarded-for".to_string()],
        forwarded_for_count: Some(1),
        steps: Vec::new(),
    }
}

/// The fix the long-polling finding says, as OneUptime Health reads it now.
async fn long_polling_fix(evaluator: PgInstallationHealthFindings) -> Result<String, String> {
    let report = evaluator.evaluate_detailed().await;
    report
        .findings
        .iter()
        .find(|finding| finding.id == "live-updates-long-polling-only")
        .and_then(|finding| finding.fix_sentence.clone())
        .ok_or_else(|| {
            let ids: Vec<&str> = report.findings.iter().map(|f| f.id.as_str()).collect();
            format!("no long-polling finding with a fix: {ids:?}")
        })
}

/// A day of long-polling behind Nginx: the fix is Nginx's, read from the check
/// another App server kept; once that check is more than a day old, the fix
/// for any proxy again. Keys of this test's own in the Valkey every test
/// shares, taken out after.
#[tokio::test]
async fn a_day_of_long_polling_says_the_fix_of_the_proxy_the_last_address_check_named() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let cache = Arc::clone(&valkey) as Arc<dyn CacheBackend>;
    let prefix = format!("ou-admin-test:{}:", Uuid::new_v4());
    let keys = RealtimeConnectionsKeys::prefixed(&prefix);
    let check_key = format!("{prefix}address-check-last");

    // A day of live updates connections, every one on long-polling.
    let counts = Arc::new(
        RealtimeConnectionCounts::new(Arc::clone(&valkey))
            .with_keys(keys.clone())
            .with_flush_every(Duration::from_secs(60)),
    );
    for _ in 0..12 {
        counts.record_connection(RealtimeTransport::Polling);
    }
    counts.flush().await;
    valkey
        .set(
            &keys.since,
            (Utc::now() - chrono::Duration::hours(25)).to_rfc3339(),
            Duration::from_secs(600),
        )
        .await?;

    // Health as another process reads it: Valkey only, none of its own.
    let evaluate = || {
        PgInstallationHealthFindings::new(pool.clone())
            .with_cache(Arc::clone(&cache))
            .with_realtime_connections_keys(keys.clone())
            .with_address_check_store(
                AddressCheckStore::new(Some(Arc::clone(&cache))).with_key(&check_key),
            )
    };
    let for_any_proxy = long_polling_fix(evaluate()).await?;
    assert!(
        for_any_proxy.starts_with(
            "Have the proxy pass on the Upgrade and Connection headers for /realtime/"
        ),
        "{for_any_proxy}"
    );

    // An App server's address check named Nginx, and kept what it found.
    let app_server = AddressCheckStore::new(Some(Arc::clone(&cache))).with_key(&check_key);
    app_server.save(&checked(AddressCheckProxy::Nginx, 0)).await;
    assert_eq!(
        long_polling_fix(evaluate()).await?,
        "In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection \"upgrade\"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx."
    );

    // A check more than a day old names no proxy any more.
    app_server
        .save(&checked(AddressCheckProxy::Nginx, 25))
        .await;
    assert_eq!(long_polling_fix(evaluate()).await?, for_any_proxy);

    let at = Utc::now().timestamp_millis();
    valkey.delete(&keys.transports_window(at)).await?;
    valkey.delete(&keys.errors_window(at)).await?;
    valkey.delete(&keys.since).await?;
    valkey.delete(&check_key).await?;
    Ok(())
}
