//! A change to a sensitive store, as a security event (Node's
//! `Server/Utils/DataSecurity/DataSecurityChangeSignals.ts` at `9d77202ce4e`, which no job of
//! Node's called).
//!
//! The cloud's activity log reaches OneUptime as change events: "alice ran s3:PutBucketPolicy on
//! orders-exports", one of thousands a day. Data Security knows which stores hold Confidential or
//! Restricted data, so a change of who can reach one of those, of its encryption or of its
//! snapshots is written into Security Events too ([`event`]), where the rule library's Data
//! Security rules find it: a bucket made public, a snapshot shared, a database exported,
//! protection removed.
//!
//! - Changes are read by when they reached OneUptime, minutes late, and a day back each time
//!   ([`reads`]): a store may be found sensitive, or its snapshot be known, only after the change.
//! - Each is written once, by the log's own id of it, however often it is read
//!   (`security_event_store_once`), and stamped with when it is written, its own time beside it.
//! - A change that only took accounts off who may restore a snapshot shared nothing and is left
//!   out. One OneUptime made itself says so and names the response on the store's timeline that
//!   made it; it is written all the same, and the rules judge it as any other.
//! - The words are the cloud's - an operation, a name - and are data wherever they are read.

mod event;
mod reads;

use super::exposure::changes::{PostureChange, StoreChangeMatcher};
use super::exposure::snapshots::is_about_a_snapshot;
use super::risk::Sensitivity;
use crate::security_event_rows::{
    build_security_event_row, insert_security_event_rows_sync, telemetry_service_from_name,
};
use crate::security_event_store_once::{store_new, SharedRecordGroup};
use crate::threat_intel::enricher::enrich_normalized_events;
use chrono::{DateTime, Duration, Timelike, Utc};
use event::{is_only_removing_snapshot_access, store_change_event, SignalStore, PRODUCT_NAME};
use ou_db_ch::ClickHouseClient;
use ou_security::normalized_event::NormalizedEvent;
use ou_security::telemetry_signals::SECURITY_TELEMETRY_VENDOR_NAME;
use ou_security_rules::real_time;
use ou_workers::ExecutorDeps;
use reads::{
    read_changed_projects, read_changes, read_response_of, read_snapshot_makings, read_stores,
};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

/// How far back a run reads (`POSTURE_CHANGE_MAX_LOOKBACK_IN_HOURS`).
const LOOK_BACK: Duration = Duration::hours(24);
/// How long after a change arrived its project is looked at in every run.
const RECENT: Duration = Duration::minutes(15);
/// How often the schedule looks: its first run of an hour takes the projects of the whole
/// [`LOOK_BACK`], for what a later read of the stores found.
const EVERY_MINUTES: u32 = 5;
/// The service the events are filed under (`DATA_SECURITY_SIGNAL_SERVICE_NAME`).
const SERVICE_NAME: &str = "OneUptime Data Security";
const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";

/// What a run did with a project's changes (`DataSecurityChangeSignalsResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct RecordedChanges {
    /// The changes of a store's protection that were read.
    pub(super) read: usize,
    /// Of them, the ones of a store Data Security knows.
    pub(super) matched: usize,
    /// The events that were written now.
    pub(super) recorded: usize,
}

/// The projects whose changes are to be recorded at `now`.
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub(super) async fn projects_to_record(
    clickhouse: &ClickHouseClient,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, String> {
    read_changed_projects(clickhouse, now - look_back_at(now)).await
}

/// How far back the schedule looks for changed projects at `now`.
fn look_back_at(now: DateTime<Utc>) -> Duration {
    if now.minute() < EVERY_MINUTES {
        LOOK_BACK
    } else {
        RECENT
    }
}

/// Writes a security event for each change to a sensitive store of the project that arrived in
/// the last day and has none yet (`recordPostureChangeSignals`).
///
/// # Errors
///
/// When the changes or the stores cannot be read, or the events not be written: the next run
/// reads them again.
pub(super) async fn record_store_changes(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
) -> Result<RecordedChanges, String> {
    let now = Utc::now();
    let since = now - LOOK_BACK;
    let changes = read_changes(clickhouse, project_id, since).await?;
    let mut recorded = RecordedChanges {
        read: changes.len(),
        ..RecordedChanges::default()
    };
    if changes.is_empty() {
        return Ok(recorded);
    }
    let stores = read_stores(&deps.pool, project_id)
        .await
        .map_err(|error| format!("The project's stores could not be read: {error}"))?;
    let mut matcher = StoreChangeMatcher::new(stores.iter().map(|store| &store.place));
    if changes
        .iter()
        .any(|change| is_about_a_snapshot(&change.operation))
    {
        matcher.learn_snapshots(&read_snapshot_makings(clickhouse, project_id, since).await?);
    }
    let by_id: HashMap<&str, &SignalStore> = stores
        .iter()
        .map(|store| (store.place.id.as_str(), store))
        .collect();
    let mut told: Vec<(&PostureChange, &SignalStore)> = Vec::new();
    for change in &changes {
        let Some(store) = matcher.store_of(change).and_then(|id| by_id.get(id)) else {
            continue;
        };
        recorded.matched += 1;
        if store.sensitivity >= Sensitivity::Confidential
            && !is_only_removing_snapshot_access(change)
        {
            told.push((change, store));
        }
    }
    let mut events = Vec::with_capacity(told.len());
    for (change, store) in told {
        let response = read_response_of(&deps.pool, project_id, change, store).await;
        events.push(store_change_event(change, store, response.as_ref(), now));
    }
    if !events.is_empty() {
        recorded.recorded = store_events(deps, clickhouse, project_id, events).await?;
    }
    Ok(recorded)
}

/// Stores the events the project does not hold yet under Data Security's own service, and has
/// its real-time rules look at them (`storeDataSecurityEvents`): how many there were.
async fn store_events(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    events: Vec<NormalizedEvent>,
) -> Result<usize, String> {
    let cluster = deps
        .env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string());
    let events = SharedRecordGroup {
        vendor_name: SECURITY_TELEMETRY_VENDOR_NAME.to_string(),
        product_name: PRODUCT_NAME.to_string(),
        events,
    };
    let mut rows: Vec<Value> = Vec::new();
    let written = &mut rows;
    let stored = store_new(
        clickhouse,
        &cluster,
        deps.valkey.as_deref(),
        project_id,
        events,
        |mut fresh| async move {
            let service = telemetry_service_from_name(&deps.pool, project_id, SERVICE_NAME).await?;
            enrich_normalized_events(clickhouse, project_id, &mut fresh).await;
            let now = Utc::now();
            *written = fresh
                .iter()
                .map(|event| build_security_event_row(event, project_id, &service, now))
                .collect();
            // Seen by the next run, before the lock is released.
            insert_security_event_rows_sync(clickhouse, written).await
        },
    )
    .await?;
    real_time::screen(&deps.pool, project_id, &rows).await;
    Ok(stored.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_run_of_an_hour_looks_a_day_back_and_the_others_a_little_further_than_the_last_run() {
        let midnight = DateTime::<Utc>::UNIX_EPOCH;
        let looked: Vec<Duration> = (0..60 / EVERY_MINUTES)
            .map(|run| look_back_at(midnight + Duration::minutes(i64::from(run * EVERY_MINUTES))))
            .collect();
        assert_eq!(looked[0], Duration::hours(24));
        assert!(looked[1..]
            .iter()
            .all(|back| *back > Duration::minutes(2 * i64::from(EVERY_MINUTES))));
        assert!(looked[1..].iter().all(|back| *back < Duration::hours(1)));
        // A run that starts late still looks a day back.
        let late = midnight + Duration::seconds(59);
        assert_eq!(look_back_at(late), Duration::hours(24));
    }
}
