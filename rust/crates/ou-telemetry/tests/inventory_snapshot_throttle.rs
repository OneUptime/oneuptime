//! The inventories' snapshot throttle against a live Valkey: two ingest processes
//! share each row's claim, as Node's `IngestSnapshotThrottle` did through
//! `ingest-snapshot-throttle-<namespace>:<entity>`.

use fred::prelude::KeysInterface;
use ou_cache::ValkeyCacheBackend;
use ou_telemetry::inventory::snapshot_throttle::{SnapshotThrottle, SNAPSHOT_THROTTLE_NAMESPACE};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn processes_sharing_valkey_write_a_row_once_per_window_unless_it_changed() -> TestResult {
    let url = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?);
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    // Two processes: each its own memory, one Valkey.
    let first = SnapshotThrottle::new(60_000, Some(Arc::clone(&valkey)));
    let second = SnapshotThrottle::new(60_000, Some(Arc::clone(&valkey)));
    let host = Uuid::new_v4().to_string();
    let rows = vec![(format!("{host}:web"), "a"), (format!("{host}:db"), "a")];
    let keys: Vec<String> = rows
        .iter()
        .map(|(entity, _)| format!("{SNAPSHOT_THROTTLE_NAMESPACE}-docker-container:{entity}"))
        .collect();

    let written = first
        .filter_due(
            "docker-container",
            rows.clone(),
            |r| r.0.clone(),
            |r| r.1.to_string(),
        )
        .await;
    assert_eq!(written.due.len(), 2, "the first process claims both rows");
    written.commit();
    let stored: Option<String> = valkey.client().get(&keys[0]).await?;
    assert_eq!(
        stored.as_deref(),
        Some("a"),
        "the claim holds the fingerprint"
    );

    let skipped = second
        .filter_due(
            "docker-container",
            rows.clone(),
            |r| r.0.clone(),
            |r| r.1.to_string(),
        )
        .await;
    assert!(
        skipped.due.is_empty(),
        "the second process leaves claimed rows out"
    );

    // A changed identity is written at once, by whichever process sees it.
    let changed = second
        .filter_due(
            "docker-container",
            vec![(format!("{host}:web"), "b")],
            |r| r.0.clone(),
            |r| r.1.to_string(),
        )
        .await;
    assert_eq!(changed.due.len(), 1);

    // A failed write lets go of its claim: the row is due again for everyone.
    changed.release().await;
    let gone: Option<String> = valkey.client().get(&keys[0]).await?;
    assert_eq!(gone, None);
    let retried = first
        .filter_due(
            "docker-container",
            vec![(format!("{host}:web"), "b")],
            |r| r.0.clone(),
            |r| r.1.to_string(),
        )
        .await;
    assert_eq!(retried.due.len(), 1);

    for key in &keys {
        let _: i64 = valkey.client().del(key).await?;
    }
    Ok(())
}
