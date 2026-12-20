//! What a read does besides reading metrics (Node's `CloudConnectionLanes`): on a slower beat,
//! and each with a budget of its own so it never starves the metrics, it lists every resource of
//! the connection's accounts (the inventory, every [`CLOUD_INVENTORY_INTERVAL_MINUTES`]),
//! keeping their tags, properties, relationships and endpoints - and, while a first listing
//! still has resources to add, again on the next read, a minute later, until all are there.
//!
//! A lane's failure is a warning on the read, never its failure - except a credential that is
//! refused, which fails the read the way the metrics would.
//!
//! After the inventory, on every read, it keeps what changed in the accounts since the last read
//! as change events ([`run_changes`]): CloudTrail and AWS Health ([`super::aws_changes`]), the
//! Azure Activity Log ([`super::azure_changes`]), Google Cloud's audit log and Service Health
//! ([`super::gcp_changes`]), each change written once ([`super::changes`]) from where the last
//! read stopped ([`super::change_window`]).
//!
//! Inventories read here: an AWS account's from Cloud Control and its services' own lists
//! ([`super::aws_inventory`]), an Azure connection's subscriptions ([`super::azure_inventory`])
//! and a Google Cloud connection's projects ([`super::gcp_inventory`]).

use super::aws_changes::{self, CloudAuditRecord};
use super::aws_inventory;
use super::azure_changes;
use super::azure_inventory;
use super::change_window::{forget_stale_places, restore_window, snapshot_window};
use super::changes::{record, ChangeSink};
use super::gcp_changes;
use super::gcp_inventory;
use super::inventory::{accounts_listed_in_full, InventoryAccount, InventoryResult};
use super::resource_sync::{sync_inventory, SyncResult};
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How often the inventory lists every resource (`CLOUD_INVENTORY_INTERVAL_MS`).
pub const CLOUD_INVENTORY_INTERVAL_MINUTES: i64 = 30;
/// How soon a listing with resources left to add lists again: on the next read, a minute on
/// (`CLOUD_INVENTORY_CONTINUE_MS`), so a first listing of thousands is done in minutes.
pub const CLOUD_INVENTORY_CONTINUE_MINUTES: i64 = 1;
/// Calls one listing makes at most (`CLOUD_INVENTORY_MAX_REQUESTS`).
pub const CLOUD_INVENTORY_MAX_REQUESTS: u32 = 1500;
/// How long one listing takes at most (`CLOUD_INVENTORY_MAX_DURATION_MS`).
pub const CLOUD_INVENTORY_MAX_DURATION: Duration = Duration::from_secs(3 * 60);
/// A lane starts only with at least this long left before the read's deadline
/// (`CLOUD_LANE_MIN_TIME_MS`); with less, it stays due and runs on the next read.
pub const CLOUD_LANE_MIN_TIME: Duration = Duration::from_secs(20);
/// A read is over this long after it starts, a little inside the job's own timeout
/// (`CLOUD_READ_DEADLINE_MS`), so its slower lanes stop before the job is stopped under them.
pub const CLOUD_READ_DEADLINE: Duration = Duration::from_secs(8 * 60 + 30);

/// What a listing that stopped at its limit says.
pub const INVENTORY_STOPPED_WARNING: &str = "The inventory stopped at its limit for this read: what it listed is kept, and it lists the rest next time.";
/// What a listing with more resources than one read adds says.
pub const INVENTORY_HAS_MORE_WARNING: &str =
    "The accounts have more resources than one read adds: the next read adds the rest.";

/// The state key of when the inventory last listed (`inventoryListedAt`).
const INVENTORY_LISTED_AT: &str = "inventoryListedAt";

/// How long a lane may run (`getLaneDurationMs`): its own limit, or what is left before the
/// read's deadline when that is sooner - none when too little is left to start.
pub fn lane_duration(max: Duration, deadline: Instant, now: Instant) -> Option<Duration> {
    let left = deadline.saturating_duration_since(now);
    (left >= CLOUD_LANE_MIN_TIME).then(|| max.min(left))
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Whether `iso` is at least `age` before `now`, or no time at all (`isOlderThan`).
fn is_older_than(iso: Option<&str>, age: ChronoDuration, now: DateTime<Utc>) -> bool {
    iso.and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .is_none_or(|time| now - time.with_timezone(&Utc) >= age)
}

/// Whether the inventory lists on this read (`isInventoryDue`).
pub fn is_inventory_due(state: &Map<String, Value>, now: DateTime<Utc>) -> bool {
    is_older_than(
        state.get(INVENTORY_LISTED_AT).and_then(Value::as_str),
        ChronoDuration::minutes(CLOUD_INVENTORY_INTERVAL_MINUTES),
        now,
    )
}

/// What the inventory lane did (`CloudInventoryLaneOutcome`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InventoryLaneOutcome {
    /// Whether it ran on this read.
    pub ran: bool,
    /// What it could not do.
    pub warnings: Vec<String>,
    /// The accounts it reached, with their names.
    pub accounts: Vec<InventoryAccount>,
    /// The accounts it listed in full: their Last Listed At moves on.
    pub listed_in_full: Vec<String>,
    /// What the connection holds after it, when it ran.
    pub synced: Option<SyncResult>,
}

/// What a lane is asked with.
#[derive(Debug, Clone, Copy)]
pub struct LaneAsk<'a> {
    /// The database.
    pub pool: &'a PgPool,
    /// The clouds' clients and endpoints.
    pub clouds: &'a Clouds,
    /// The connection's decrypted settings.
    pub settings: &'a ConnectionSettings,
    /// `aws`, `azure` or `gcp`.
    pub provider: &'a str,
    /// The connection's project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
    /// When the read started: whether the lane is due, and what it records.
    pub now: DateTime<Utc>,
    /// When the read must be over.
    pub deadline: Instant,
}

fn is_refused_credential(error: &CloudError) -> bool {
    error.kind == FailureKind::Authentication
}

/// The connector's `readInventory`, for the clouds whose inventory is read here.
async fn read_inventory(
    ask: &LaneAsk<'_>,
    state: &mut Map<String, Value>,
    budget: &ReadBudget,
) -> Option<Result<InventoryResult, CloudError>> {
    match ask.provider {
        "azure" => {
            Some(azure_inventory::read_inventory(ask.clouds, ask.settings, state, budget).await)
        }
        "gcp" => Some(
            gcp_inventory::read_inventory(ask.clouds, ask.settings, state, ask.now, budget).await,
        ),
        "aws" => Some(
            aws_inventory::read_inventory(ask.clouds, ask.settings, state, ask.now, budget).await,
        ),
        _ => None,
    }
}

/// Lists the connection's accounts when the inventory is due, and keeps what it found
/// (`runInventory`). `inventoryListedAt` moves on whether or not the listing finished: an
/// account too large to list within one budget is listed again in full next time rather than
/// every minute. A listing that found more resources than one read adds lists again on the next
/// read instead, until every one of them is there. A refused credential is the error: it fails
/// the read; so does a failure to keep what was listed.
pub async fn run_inventory(
    ask: &LaneAsk<'_>,
    state: &mut Map<String, Value>,
) -> Result<InventoryLaneOutcome, CloudError> {
    let Some(duration) = lane_duration(CLOUD_INVENTORY_MAX_DURATION, ask.deadline, Instant::now())
    else {
        return Ok(InventoryLaneOutcome::default());
    };
    if !is_inventory_due(state, ask.now) {
        return Ok(InventoryLaneOutcome::default());
    }
    let budget = ReadBudget::new(CLOUD_INVENTORY_MAX_REQUESTS, duration);
    let inventory = match read_inventory(ask, state, &budget).await {
        None => return Ok(InventoryLaneOutcome::default()),
        Some(Ok(inventory)) => inventory,
        Some(Err(error)) if is_refused_credential(&error) => return Err(error),
        Some(Err(error)) => {
            state.insert(INVENTORY_LISTED_AT.to_string(), Value::from(iso(ask.now)));
            return Ok(InventoryLaneOutcome {
                ran: true,
                warnings: vec![format!(
                    "Could not list the account's resources: {}",
                    error.message
                )],
                ..InventoryLaneOutcome::default()
            });
        }
    };

    // What was listed to its last page holds even when the listing as a whole stopped part way:
    // each entry names only the types and Regions that got there.
    let synced = sync_inventory(
        ask.pool,
        ask.project_id,
        ask.connection_id,
        &inventory.items,
        &inventory.completely_listed,
        ask.now,
    )
    .await
    .map_err(|error| {
        let mut failure =
            CloudError::settings(format!("The listed resources could not be kept: {error}"));
        failure.kind = FailureKind::Other;
        failure
    })?;

    // Resources left to add: the next read lists again, a minute from now.
    let listed_at = if synced.has_more {
        ask.now - ChronoDuration::minutes(CLOUD_INVENTORY_INTERVAL_MINUTES)
            + ChronoDuration::minutes(CLOUD_INVENTORY_CONTINUE_MINUTES)
    } else {
        ask.now
    };
    state.insert(INVENTORY_LISTED_AT.to_string(), Value::from(iso(listed_at)));

    let mut warnings = inventory.warnings.clone();
    if !inventory.complete {
        warnings.push(INVENTORY_STOPPED_WARNING.to_string());
    }
    if synced.has_more {
        warnings.push(INVENTORY_HAS_MORE_WARNING.to_string());
    }
    Ok(InventoryLaneOutcome {
        ran: true,
        warnings,
        listed_in_full: accounts_listed_in_full(&inventory),
        accounts: inventory.accounts,
        synced: Some(synced),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lane_runs_only_with_twenty_seconds_left() {
        let now = Instant::now();
        assert_eq!(
            lane_duration(
                CLOUD_INVENTORY_MAX_DURATION,
                now + Duration::from_secs(600),
                now
            ),
            Some(CLOUD_INVENTORY_MAX_DURATION)
        );
        assert_eq!(
            lane_duration(
                CLOUD_INVENTORY_MAX_DURATION,
                now + Duration::from_secs(60),
                now
            ),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            lane_duration(
                CLOUD_INVENTORY_MAX_DURATION,
                now + Duration::from_secs(19),
                now
            ),
            None
        );
    }

    #[test]
    fn the_inventory_lists_every_half_hour() {
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:00:00.000Z")
            .map(|time| time.with_timezone(&Utc))
            .unwrap_or_default();
        let mut state = Map::new();
        assert!(is_inventory_due(&state, now));
        state.insert(
            INVENTORY_LISTED_AT.to_string(),
            Value::from("2026-12-18T09:31:00.000Z"),
        );
        assert!(!is_inventory_due(&state, now));
        state.insert(
            INVENTORY_LISTED_AT.to_string(),
            Value::from("2026-12-18T09:30:00.000Z"),
        );
        assert!(is_inventory_due(&state, now));
        state.insert(INVENTORY_LISTED_AT.to_string(), Value::from("not a time"));
        assert!(is_inventory_due(&state, now));
    }
}

/// What reading the accounts' changes and health events may take, each read
/// (`CLOUD_CHANGES_MAX_REQUESTS`, `CLOUD_CHANGES_MAX_DURATION_MS`).
pub const CLOUD_CHANGES_MAX_REQUESTS: u32 = 300;
pub const CLOUD_CHANGES_MAX_DURATION: Duration = Duration::from_secs(90);

/// `CHANGES_NOT_SAVED_WARNING`.
pub const CHANGES_NOT_SAVED_WARNING: &str =
    "Some changes could not be saved this time: they are read again on the next read.";

/// `AUDIT_RECORDS_NOT_SAVED_WARNING`.
pub const AUDIT_RECORDS_NOT_SAVED_WARNING: &str =
    "The audit logs could not be kept as security events this time: they are read again on the next read.";

/// What a read asks its audit sink to store (`CloudAuditSecurityEvents.store`).
#[derive(Debug, Clone)]
pub struct StoreAuditRecords {
    /// The project owning the connection and telemetry source.
    pub project_id: Uuid,
    /// `"aws"`, `"azure"`, or `"gcp"`.
    pub provider: String,
    /// The cloud connection that brought the records in.
    pub connection_id: Option<Uuid>,
    /// The project's enabled `cloud-audit` `SecurityTelemetrySource` ID.
    pub source_id: Uuid,
    /// The raw audit records collected during the change read.
    pub records: Vec<CloudAuditRecord>,
    /// When the events are stored (stamped on the rows so scheduled rules see them).
    pub now: DateTime<Utc>,
}

/// What storing a read's audit records found (`CloudAuditStoreOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudAuditStoreOutcome {
    /// Records the read brought in.
    pub records_read: usize,
    /// Security events stored (the rest were not security events or already stored).
    pub events_found: usize,
    /// Stored events counted by `SecurityLogFormat` value.
    pub by_format: BTreeMap<String, usize>,
}

/// Where a cloud account's audit records go while the project's Cloud audit logs are on
/// (`CloudAuditSecurityEvents`, implemented by `ou-domain-platform`).
#[async_trait]
pub trait CloudAuditSink: Send + Sync + std::fmt::Debug {
    /// Returns the ID of the project's enabled `cloud-audit` `SecurityTelemetrySource`, or `None`
    /// when turned off or unreadable.
    async fn find_enabled_source(&self, project_id: Uuid) -> Option<Uuid>;

    /// Stores a read's audit records as security events and updates the source's scan status.
    async fn store(&self, request: StoreAuditRecords) -> Result<CloudAuditStoreOutcome, String>;
}

/// What the changes lane did (`CloudChangesLaneOutcome`).
#[derive(Debug, Default)]
pub struct ChangesLaneOutcome {
    pub ran: bool,
    pub warnings: Vec<String>,
    /// The change events written.
    pub recorded: usize,
    /// Security events stored from the cloud account's audit records, when Cloud audit logs were on.
    pub security_events_stored: Option<usize>,
}

/// `runChanges`: what changed in the connection's accounts since the last read, kept as change
/// events.
pub async fn run_changes(
    ask: &LaneAsk<'_>,
    sink: &ChangeSink<'_>,
    state: &mut Map<String, Value>,
) -> Result<ChangesLaneOutcome, CloudError> {
    run_changes_with_audit(ask, sink, None, state).await
}

/// `runChanges` with optional Cloud Audit Logs sink (`CloudAuditSecurityEvents`): when the
/// project's `cloud-audit` source is enabled, keeps raw audit records during the change read and
/// stores them as security events after the change events. When storing fails, the change window
/// cursors go back while written change IDs remain remembered so the next read reads the same
/// stretch again without duplicating change events.
pub async fn run_changes_with_audit(
    ask: &LaneAsk<'_>,
    sink: &ChangeSink<'_>,
    audit: Option<&dyn CloudAuditSink>,
    state: &mut Map<String, Value>,
) -> Result<ChangesLaneOutcome, CloudError> {
    let Some(duration) = lane_duration(CLOUD_CHANGES_MAX_DURATION, ask.deadline, Instant::now())
    else {
        return Ok(ChangesLaneOutcome::default());
    };
    let budget = ReadBudget::new(CLOUD_CHANGES_MAX_REQUESTS, duration);
    let snapshot = snapshot_window(state);
    // Security Events' Cloud audit logs: whether this read keeps its records.
    let audit_source = match audit {
        Some(audit) => audit.find_enabled_source(ask.project_id).await,
        None => None,
    };
    let keep_audit_records = audit_source.is_some();
    let read = match ask.provider {
        "aws" => {
            aws_changes::read_changes(
                ask.clouds,
                ask.settings,
                state,
                ask.now,
                &budget,
                keep_audit_records,
            )
            .await
        }
        "azure" => {
            azure_changes::read_changes(
                ask.clouds,
                ask.settings,
                state,
                ask.now,
                &budget,
                keep_audit_records,
            )
            .await
        }
        "gcp" => {
            gcp_changes::read_changes(
                ask.clouds,
                ask.settings,
                state,
                ask.now,
                &budget,
                keep_audit_records,
            )
            .await
        }
        _ => return Ok(ChangesLaneOutcome::default()),
    };
    let result = match read {
        Ok(result) => result,
        Err(error) => {
            // Nothing this read brought in was written: it is read again.
            restore_window(state, &snapshot, None);
            if is_refused_credential(&error) {
                return Err(error);
            }
            return Ok(ChangesLaneOutcome {
                ran: true,
                warnings: vec![format!("Could not read what changed: {}", error.message)],
                recorded: 0,
                security_events_stored: None,
            });
        }
    };
    let outcome = record(sink, ask.project_id, ask.provider, &result.changes, ask.now).await;
    let mut warnings = result.warnings;
    if !outcome.unwritten.is_empty() {
        restore_window(state, &snapshot, Some(&outcome.unwritten));
        warnings.push(CHANGES_NOT_SAVED_WARNING.to_string());
    }
    let mut security_events_stored = None;
    if let (Some(audit), Some(source_id)) = (audit, audit_source) {
        match audit
            .store(StoreAuditRecords {
                project_id: ask.project_id,
                provider: ask.provider.to_string(),
                connection_id: Some(ask.connection_id),
                source_id,
                records: result.audit_records,
                // Stamped as they are stored, so a scheduled rule reads them.
                now: Utc::now(),
            })
            .await
        {
            Ok(stored) => {
                security_events_stored = Some(stored.events_found);
            }
            Err(error) => {
                // Read the same stretch again: the changes written stay seen and are not written
                // twice, and the records already stored are found stored.
                restore_window(state, &snapshot, Some(&[]));
                warnings.push(format!("{AUDIT_RECORDS_NOT_SAVED_WARNING} {error}"));
            }
        }
    }
    forget_stale_places(state, ask.now);
    Ok(ChangesLaneOutcome {
        ran: true,
        warnings,
        recorded: outcome.recorded,
        security_events_stored,
    })
}
