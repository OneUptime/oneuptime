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
use super::azure_subscriptions;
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
use ou_workers::execution::JobDeadline;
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

/// When a read is over: a little before the job it runs in is stopped, and as soon as the server
/// stops.
#[derive(Debug, Clone)]
pub struct ReadEnd {
    at: Instant,
    job: JobDeadline,
}

impl ReadEnd {
    /// The end of a read that began at `started` in `job`.
    pub fn of_read(started: Instant, job: &JobDeadline) -> Self {
        Self {
            at: started + CLOUD_READ_DEADLINE,
            job: job.clone(),
        }
    }

    /// The end of a read that has `left`, whatever job it runs in.
    #[cfg(any(test, feature = "testkit"))]
    pub fn within(left: Duration) -> Self {
        Self {
            at: Instant::now() + left,
            job: JobDeadline::none(),
        }
    }

    /// Whether the server stops: what the read did not get to is left to the next one.
    pub fn has_stopped(&self) -> bool {
        self.job.has_passed()
    }

    /// What a lane may take: `max` at most, in what is left of the read. `None` when that is too
    /// little to start.
    pub fn budget(&self, max_requests: u32, max: Duration) -> Option<ReadBudget> {
        if self.has_stopped() {
            return None;
        }
        let duration = lane_duration(max, self.at, Instant::now())?;
        Some(ReadBudget::new(max_requests, duration).within(&self.job))
    }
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
    pub end: &'a ReadEnd,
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

/// What the last listing could not read, said by the reads that do not list too.
fn kept_warnings(ask: &LaneAsk<'_>, state: &Map<String, Value>) -> Vec<String> {
    match ask.provider {
        "azure" => azure_subscriptions::kept_warning(ask.settings, state)
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// Lists the connection's accounts when the inventory is due, and keeps what it found
/// (`runInventory`). `inventoryListedAt` moves on whether or not the listing finished: an
/// account too large to list within one budget is listed again in full next time rather than
/// every minute. A listing that found more resources than one read adds lists again on the next
/// read instead, until every one of them is there, and so does one that the server's stop ended.
/// A refused credential is the error: it fails the read; so does a failure to keep what was
/// listed.
pub async fn run_inventory(
    ask: &LaneAsk<'_>,
    state: &mut Map<String, Value>,
) -> Result<InventoryLaneOutcome, CloudError> {
    let budget = ask
        .end
        .budget(CLOUD_INVENTORY_MAX_REQUESTS, CLOUD_INVENTORY_MAX_DURATION)
        .filter(|_| is_inventory_due(state, ask.now));
    let Some(budget) = budget else {
        return Ok(InventoryLaneOutcome {
            warnings: kept_warnings(ask, state),
            ..InventoryLaneOutcome::default()
        });
    };
    let inventory = match read_inventory(ask, state, &budget).await {
        None => return Ok(InventoryLaneOutcome::default()),
        Some(Ok(inventory)) => inventory,
        Some(Err(error)) if is_refused_credential(&error) => return Err(error),
        Some(Err(error)) => {
            if !ask.end.has_stopped() {
                state.insert(INVENTORY_LISTED_AT.to_string(), Value::from(iso(ask.now)));
            }
            let mut warnings = vec![format!(
                "Could not list the account's resources: {}",
                error.message
            )];
            warnings.extend(kept_warnings(ask, state));
            return Ok(InventoryLaneOutcome {
                ran: true,
                warnings,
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
    if !ask.end.has_stopped() {
        state.insert(INVENTORY_LISTED_AT.to_string(), Value::from(iso(listed_at)));
    }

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
    use ou_workers::execution::DeadlineReason;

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
    fn a_read_ends_in_time_and_with_its_job() {
        let max = CLOUD_INVENTORY_MAX_DURATION;
        assert!(ReadEnd::within(Duration::from_secs(19))
            .budget(2, max)
            .is_none());
        let job = JobDeadline::none();
        let end = ReadEnd::of_read(Instant::now(), &job);
        let begun = end.budget(2, max);
        assert!(begun.as_ref().is_some_and(ReadBudget::take));
        assert!(!end.has_stopped());
        job.end(DeadlineReason::Shutdown("the server stops".to_string()));
        assert!(end.has_stopped());
        assert!(end.budget(2, max).is_none());
        assert!(begun.is_some_and(|budget| budget.is_spent()));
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

    #[tokio::test]
    async fn cloud_reads_lanes_inventory_guard_and_error_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let clouds = Clouds::local(
            "http://127.0.0.1:1",
            crate::cloud_savings::aws::AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "sec".into(),
                session_token: None,
            },
        )
        .map_err(|e| e.to_string())?;
        let settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "unknown".into(),
            config: Map::new(),
            secrets: Map::new(),
        };
        let now = Utc::now();

        // 1. Short deadline -> skipped
        let short_ask = LaneAsk {
            pool: &closed,
            clouds: &clouds,
            settings: &settings,
            provider: "aws",
            project_id: settings.project_id,
            connection_id: settings.connection_id,
            now,
            end: &ReadEnd::within(Duration::from_secs(5)),
        };
        assert!(
            !run_inventory(&short_ask, &mut Map::new())
                .await
                .map_err(|e| e.message)?
                .ran
        );

        // 2. Not due -> skipped
        let mut fresh_state =
            Map::from_iter([(INVENTORY_LISTED_AT.to_string(), Value::from(iso(now)))]);
        let long_ask = LaneAsk {
            end: &ReadEnd::within(Duration::from_secs(120)),
            ..short_ask
        };
        assert!(
            !run_inventory(&long_ask, &mut fresh_state)
                .await
                .map_err(|e| e.message)?
                .ran
        );

        // The server stops -> skipped, and due again on the next read
        let job = JobDeadline::none();
        job.end(DeadlineReason::Shutdown("the server stops".to_string()));
        let stopped_ask = LaneAsk {
            end: &ReadEnd::of_read(Instant::now(), &job),
            ..long_ask
        };
        let mut due_state = Map::new();
        assert!(
            !run_inventory(&stopped_ask, &mut due_state)
                .await
                .map_err(|e| e.message)?
                .ran
        );
        assert!(due_state.is_empty());

        // 3. Unsupported provider -> skipped
        let unknown_ask = LaneAsk {
            provider: "openstack",
            ..long_ask
        };
        assert!(
            !run_inventory(&unknown_ask, &mut Map::new())
                .await
                .map_err(|e| e.message)?
                .ran
        );

        // 4. Non-auth settings error on azure -> ran=true with warning and inventoryListedAt updated
        let az_ask = LaneAsk {
            provider: "azure",
            ..long_ask
        };
        let mut az_state = Map::new();
        let az_out = run_inventory(&az_ask, &mut az_state)
            .await
            .map_err(|e| e.message)?;
        assert!(az_out.ran);
        assert!(!az_out.warnings.is_empty());
        assert!(az_state.contains_key(INVENTORY_LISTED_AT));
        Ok(())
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

/// What a read says that could not tell whether the project's Cloud audit logs are on.
pub const AUDIT_LOGS_NOT_KNOWN_WARNING: &str =
    "OneUptime could not read from its own database whether Cloud audit logs are on, so no audit logs were kept as security events this time: they are read on the next read.";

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
    /// when turned off; an error when that could not be read.
    async fn find_enabled_source(&self, project_id: Uuid) -> Result<Option<Uuid>, String>;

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
#[cfg(any(test, feature = "testkit"))]
pub async fn run_changes(
    ask: &LaneAsk<'_>,
    sink: &ChangeSink<'_>,
    state: &mut Map<String, Value>,
) -> Result<ChangesLaneOutcome, CloudError> {
    run_changes_with_audit(ask, sink, None, state).await
}

/// `runChanges` with optional Cloud Audit Logs sink (`CloudAuditSecurityEvents`): when the
/// project's `cloud-audit` source is enabled, keeps raw audit records during the change read and
/// stores them as security events after the change events. When storing fails, or whether the
/// source is enabled could not be read, the change window cursors go back while written change IDs
/// remain remembered so the next read reads the same stretch again without duplicating change
/// events.
pub async fn run_changes_with_audit(
    ask: &LaneAsk<'_>,
    sink: &ChangeSink<'_>,
    audit: Option<&dyn CloudAuditSink>,
    state: &mut Map<String, Value>,
) -> Result<ChangesLaneOutcome, CloudError> {
    let budget = ask
        .end
        .budget(CLOUD_CHANGES_MAX_REQUESTS, CLOUD_CHANGES_MAX_DURATION);
    let Some(budget) = budget else {
        return Ok(ChangesLaneOutcome::default());
    };
    let snapshot = snapshot_window(state);
    // Security Events' Cloud audit logs: whether this read keeps its records.
    let (audit_source, is_audit_known) = match audit {
        Some(audit) => match audit.find_enabled_source(ask.project_id).await {
            Ok(source) => (source, true),
            Err(error) => {
                tracing::error!(
                    project_id = %ask.project_id,
                    connection_id = %ask.connection_id,
                    error = %error,
                    "Whether a project's Cloud audit logs are on could not be read; the stretch is read again on the next read"
                );
                (None, false)
            }
        },
        None => (None, true),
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
    let read_again = [
        outcome.unwritten.as_slice(),
        outcome.being_written.as_slice(),
    ]
    .concat();
    if !read_again.is_empty() {
        restore_window(state, &snapshot, Some(&read_again));
    }
    if !outcome.unwritten.is_empty() {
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
    if !is_audit_known {
        // As when they could not be stored: the next read takes this stretch again.
        restore_window(state, &snapshot, Some(&[]));
        warnings.push(AUDIT_LOGS_NOT_KNOWN_WARNING.to_string());
    }
    forget_stale_places(state, ask.now);
    Ok(ChangesLaneOutcome {
        ran: true,
        warnings,
        recorded: outcome.recorded,
        security_events_stored,
    })
}

#[cfg(test)]
mod changes_and_audit_lane_tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use serde_json::json;
    use tokio::net::TcpListener;

    #[derive(Debug)]
    struct StubAuditSink {
        source: Result<Option<Uuid>, String>,
        store_result: Result<CloudAuditStoreOutcome, String>,
    }

    #[async_trait]
    impl CloudAuditSink for StubAuditSink {
        async fn find_enabled_source(&self, _project_id: Uuid) -> Result<Option<Uuid>, String> {
            self.source.clone()
        }

        async fn store(
            &self,
            _request: StoreAuditRecords,
        ) -> Result<CloudAuditStoreOutcome, String> {
            self.store_result.clone()
        }
    }

    #[tokio::test]
    async fn run_changes_with_audit_covers_guards_providers_audit_ok_err_and_auth_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;

        let app = Router::new()
            .route(
                "/aws/sts/{region}/",
                any(|| async {
                    (
                        StatusCode::OK,
                        "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account><Arn>arn:aws:iam::111122223333:user/u</Arn><UserId>AIDA</UserId></GetCallerIdentityResult></GetCallerIdentityResponse>",
                    )
                }),
            )
            .route(
                "/aws/{service}/{region}/",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({
                            "Events": [{
                                "EventId": "ev-lane-1",
                                "EventName": "RunInstances",
                                "EventSource": "ec2.amazonaws.com",
                                "EventTime": 1797588389.0,
                                "Username": "alice",
                                "Resources": [],
                                "CloudTrailEvent": json!({
                                    "eventID": "ev-lane-1",
                                    "awsRegion": "us-east-1"
                                }).to_string()
                            }]
                        })
                        .to_string(),
                    )
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIA1234567890123456".into(),
                secret_access_key: "sec".into(),
                session_token: None,
            },
        )?;
        let aws_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "aws".into(),
            config: Map::from_iter([
                ("authMethod".into(), json!("aws-access-key")),
                ("regions".into(), json!("us-east-1")),
            ]),
            secrets: Map::from_iter([
                ("accessKeyId".into(), json!("AKIA1234567890123456")),
                ("secretAccessKey".into(), json!("sec")),
            ]),
        };
        let sink = ChangeSink {
            pool: &closed,
            claims: None,
            cache: None,
            clickhouse: None,
        };
        let now = Utc::now();

        // 1. Short deadline -> skipped
        let short_ask = LaneAsk {
            pool: &closed,
            clouds: &clouds,
            settings: &aws_settings,
            provider: "aws",
            project_id: aws_settings.project_id,
            connection_id: aws_settings.connection_id,
            now,
            end: &ReadEnd::within(Duration::from_secs(5)),
        };
        assert!(
            !run_changes(&short_ask, &sink, &mut Map::new())
                .await
                .map_err(|e| e.message)?
                .ran
        );

        // 2. Unsupported provider -> skipped
        let long_ask = LaneAsk {
            end: &ReadEnd::within(Duration::from_secs(120)),
            ..short_ask
        };
        let unknown_ask = LaneAsk {
            provider: "openstack",
            ..long_ask
        };
        assert!(
            !run_changes(&unknown_ask, &sink, &mut Map::new())
                .await
                .map_err(|e| e.message)?
                .ran
        );

        // 3. Azure & GCP missing creds -> non-auth CloudError -> ran=true + warning + window restored
        let bad_settings = ConnectionSettings {
            config: Map::new(),
            secrets: Map::new(),
            ..aws_settings.clone()
        };
        for prov in ["azure", "gcp"] {
            let ask = LaneAsk {
                provider: prov,
                settings: &bad_settings,
                ..long_ask
            };
            let out = run_changes(&ask, &sink, &mut Map::new())
                .await
                .map_err(|e| e.message)?;
            assert!(out.ran);
            assert!(!out.warnings.is_empty());
        }

        // 4. AWS read succeeds, audit sink Ok stores security events, and unwritten changes warning triggers (no ClickHouse/closed PG)
        let ok_audit = StubAuditSink {
            source: Ok(Some(Uuid::new_v4())),
            store_result: Ok(CloudAuditStoreOutcome {
                records_read: 1,
                events_found: 3,
                by_format: BTreeMap::new(),
            }),
        };
        let mut st1 = Map::new();
        let out_ok = run_changes_with_audit(&long_ask, &sink, Some(&ok_audit), &mut st1)
            .await
            .map_err(|e| e.message)?;
        assert!(out_ok.ran);
        assert_eq!(out_ok.security_events_stored, Some(3));

        // 5. Audit sink Err restores window and appends AUDIT_RECORDS_NOT_SAVED_WARNING
        let err_audit = StubAuditSink {
            source: Ok(Some(Uuid::new_v4())),
            store_result: Err("sink down".into()),
        };
        let mut st2 = Map::new();
        let out_err = run_changes_with_audit(&long_ask, &sink, Some(&err_audit), &mut st2)
            .await
            .map_err(|e| e.message)?;
        assert!(out_err.ran);
        assert!(out_err
            .warnings
            .iter()
            .any(|w| w.contains(AUDIT_RECORDS_NOT_SAVED_WARNING)));

        srv.abort();
        Ok(())
    }
}
