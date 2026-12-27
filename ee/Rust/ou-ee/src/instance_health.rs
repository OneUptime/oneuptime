//! The Enterprise PostgreSQL and Valkey health notifications
//! (`ee/Server/Workers/InstanceHealth/{EvaluatePostgresHealth,PostgresHealth,
//! EvaluateRedisHealth,RedisHealth}.ts`): every five minutes, for each check
//! the master admins switched on in Admin Dashboard › Settings, the instance
//! is measured, and a notification is opened - the master admins emailed -
//! when it breaches, and resolved when it clears or is switched off, written
//! to `InstanceHealthLog` as Node's `evaluateInstanceHealthNotification`
//! writes it, with the helpers core's ClickHouse and capacity checks use
//! (`ou_workers::executors::instance_capacity`).
//!
//! PostgreSQL: storage against the configured limit (WAL included),
//! connections against `max_connections`, transaction-ID wraparound, and
//! replication slots that hold or lost WAL. Valkey: memory against
//! `maxmemory`, connections against `maxclients` and rejected ones, evicted
//! keys, and failed persistence.

use crate::admin_health::{logged, read_valkey_info_snapshot, ValkeyInfoSnapshot};
use crate::license::EnterpriseFeature;
use crate::pg_billing::BillingMailer;
use crate::workers::EnterpriseJobContext;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::interfaces::KeysInterface;
use fred::types::Expiration;
use ou_cache::ValkeyCacheBackend;
use ou_config::EnvSource;
use ou_notifications::email_templates::SafeHtml;
use ou_workers::executors::instance_capacity::{
    insert_health_log, load_master_admins, read_latest_health_log, LatestHealthLog,
};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

/// The PostgreSQL health job.
pub const POSTGRES_HEALTH_JOB: &str = "InstanceHealth:EvaluatePostgresHealth";
/// The Valkey health job.
pub const REDIS_HEALTH_JOB: &str = "InstanceHealth:EvaluateRedisHealth";
/// The lease one worker holds while it evaluates PostgreSQL (`InstanceHealthLock`).
pub const POSTGRES_HEALTH_LEASE_KEY: &str =
    "instance-health-job-lease-oneuptime:instance-health:postgres";
/// The lease one worker holds while it evaluates Valkey.
pub const REDIS_HEALTH_LEASE_KEY: &str =
    "instance-health-job-lease-oneuptime:instance-health:redis";
/// Where the Valkey check keeps the counters it measures evictions and
/// rejected connections against (`COUNTER_SAMPLE_KEY`).
pub const REDIS_COUNTER_SAMPLE_KEY: &str = "oneuptime-instance-health-redis-sample";
const LEASE_TTL: Duration = Duration::from_secs(20 * 60);
const COUNTER_SAMPLE_TTL_SECONDS: i64 = 60 * 60;
const COUNTER_WINDOW_SECONDS: f64 = 30.0 * 60.0;
const RETRY_COOLDOWN_MINUTES: i64 = 60;
const WRAPAROUND_CEILING: f64 = 2_147_483_648.0;
const GIGABYTE: f64 = 1024.0 * 1024.0 * 1024.0;

/// Event types the PostgreSQL checks write.
pub const POSTGRES_STORAGE_EVENT: &str = "PostgresStorageNotification";
/// See [`POSTGRES_STORAGE_EVENT`].
pub const POSTGRES_CONNECTION_EVENT: &str = "PostgresConnectionSaturationNotification";
/// See [`POSTGRES_STORAGE_EVENT`].
pub const POSTGRES_WRAPAROUND_EVENT: &str = "PostgresWraparoundNotification";
/// See [`POSTGRES_STORAGE_EVENT`].
pub const POSTGRES_REPLICATION_SLOT_EVENT: &str = "PostgresReplicationSlotNotification";
/// Event types the Valkey checks write.
pub const REDIS_MEMORY_EVENT: &str = "RedisMemoryNotification";
/// See [`REDIS_MEMORY_EVENT`].
pub const REDIS_CONNECTION_EVENT: &str = "RedisConnectionSaturationNotification";
/// See [`REDIS_MEMORY_EVENT`].
pub const REDIS_EVICTION_EVENT: &str = "RedisKeyEvictionNotification";
/// See [`REDIS_MEMORY_EVENT`].
pub const REDIS_PERSISTENCE_EVENT: &str = "RedisPersistenceFailureNotification";

// ---------------------------------------------------------------------------
// Words
// ---------------------------------------------------------------------------

/// Node's `bytesToReadable`.
pub fn bytes_to_readable(bytes: f64) -> String {
    if !bytes.is_finite() || bytes <= 0.0 {
        return "0 B".to_string();
    }
    let units = ["B", "KB", "MB", "GB", "TB", "PB"];
    let exponent = ((bytes.ln() / 1024f64.ln()).floor() as usize).min(units.len() - 1);
    let scaled = bytes / 1024f64.powi(exponent as i32);
    let decimals = if scaled >= 10.0 || exponent == 0 {
        0
    } else {
        1
    };
    format!("{scaled:.decimals$} {}", units[exponent])
}

/// A count as JavaScript writes it: whole numbers without a fraction.
pub fn number_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// A whole number as `toLocaleString` writes it in English: `1,234,567`.
pub fn thousands(value: f64) -> String {
    let digits = format!("{}", value.abs().round() as u64);
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if value < 0.0 {
        format!("-{out}")
    } else {
        out
    }
}

fn percent(value: f64) -> String {
    format!("{value:.2}")
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

/// What one check found (`InstanceHealthCheckResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct HealthCheck {
    /// Whether the notification should be open.
    pub is_breaching: bool,
    /// Whether the email says it is critical.
    pub is_critical: bool,
    /// The email's subject.
    pub subject: String,
    /// The email's badge.
    pub badge_text: String,
    /// The email's `title: text` rows (at most six are sent).
    pub details: Vec<(String, String)>,
    /// What the master admins should do.
    pub remediation: String,
    /// The log message of an opened notification.
    pub breach_message: String,
    /// The log message of a resolved one.
    pub resolved_message: String,
    /// The measured share, when the check has one.
    pub observed_percent: Option<f64>,
    /// The share it is compared with.
    pub threshold_percent: Option<i32>,
    /// The log entry's metadata.
    pub metadata: Value,
}

fn detail(title: &str, text: impl Into<String>) -> (String, String) {
    (title.to_string(), text.into())
}

/// Node's `notApplicable`: a check that no longer applies, which resolves an
/// open notification.
pub fn not_applicable(subject: String, resolved_message: &str, snapshot: Value) -> HealthCheck {
    HealthCheck {
        is_breaching: false,
        is_critical: false,
        subject,
        badge_text: "Not Applicable".to_string(),
        details: Vec::new(),
        remediation: String::new(),
        breach_message: resolved_message.to_string(),
        resolved_message: resolved_message.to_string(),
        observed_percent: None,
        threshold_percent: None,
        metadata: json!({ "resolutionDetail": "CheckNoLongerApplicable", "snapshot": snapshot }),
    }
}

fn with_host(subject: &str, host: &str) -> String {
    if host.is_empty() {
        subject.to_string()
    } else {
        format!("{subject} on {host}")
    }
}

/// One replication slot as the PostgreSQL check reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplicationSlot {
    /// `slot_name`.
    pub slot_name: String,
    /// `physical` or `logical`.
    pub slot_type: String,
    /// Whether a consumer is attached.
    pub is_active: bool,
    /// `reserved`, `extended`, `unreserved`, `lost` or `unknown`.
    pub wal_status: String,
    /// WAL it holds back, `None` on a standby.
    pub retained_wal_in_bytes: Option<f64>,
}

/// What the PostgreSQL check reads (`PostgresHealthSnapshot`); a probe that
/// fails leaves its part `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PostgresHealthSnapshot {
    /// `pg_database_size(current_database())`.
    pub database_size_in_bytes: Option<f64>,
    /// The size of `pg_wal` (needs `pg_monitor`).
    pub wal_size_in_bytes: Option<f64>,
    /// `max_connections`.
    pub max_connections: Option<f64>,
    /// `max_connections` less the slots reserved for superusers.
    pub usable_connections: Option<f64>,
    /// Backends connected to any database.
    pub client_backends: Option<f64>,
    /// `client_backends` as a share of `usable_connections`.
    pub connection_utilization_percent: Option<f64>,
    /// The oldest database's transaction-ID age.
    pub transaction_id_age: Option<f64>,
    /// The oldest database's multixact age.
    pub multi_xact_id_age: Option<f64>,
    /// The larger of the two.
    pub max_transaction_id_age: Option<f64>,
    /// `max_transaction_id_age` as a share of the wraparound ceiling.
    pub wraparound_utilization_percent: Option<f64>,
    /// The replication slots, `None` when they could not be read.
    pub replication_slots: Option<Vec<ReplicationSlot>>,
    /// Whether this PostgreSQL is a standby.
    pub is_in_recovery: bool,
}

impl PostgresHealthSnapshot {
    /// The snapshot as Node serialized it into a log entry's metadata.
    pub fn to_json(&self) -> Value {
        json!({
            "databaseSizeInBytes": self.database_size_in_bytes,
            "walSizeInBytes": self.wal_size_in_bytes,
            "maxConnections": self.max_connections,
            "usableConnections": self.usable_connections,
            "clientBackends": self.client_backends,
            "connectionUtilizationPercent": self.connection_utilization_percent,
            "transactionIdAge": self.transaction_id_age,
            "multiXactIdAge": self.multi_xact_id_age,
            "maxTransactionIdAge": self.max_transaction_id_age,
            "wraparoundUtilizationPercent": self.wraparound_utilization_percent,
            "replicationSlots": self.replication_slots.as_ref().map(|slots| slots
                .iter()
                .map(|slot| json!({
                    "slotName": slot.slot_name,
                    "slotType": slot.slot_type,
                    "isActive": slot.is_active,
                    "walStatus": slot.wal_status,
                    "retainedWalInBytes": slot.retained_wal_in_bytes,
                }))
                .collect::<Vec<_>>()),
            "isInRecovery": self.is_in_recovery,
        })
    }
}

/// Node's `buildPostgresStorageCheck`.
pub fn postgres_storage_check(
    snapshot: &PostgresHealthSnapshot,
    storage_limit_in_gb: Option<i32>,
    threshold: i32,
    host: &str,
) -> Option<HealthCheck> {
    let database = snapshot.database_size_in_bytes?;
    let Some(limit_in_gb) = storage_limit_in_gb.filter(|limit| *limit > 0) else {
        return Some(not_applicable(
            with_host("PostgreSQL storage notification no longer applies", host),
            "The PostgreSQL storage notification was resolved because no storage limit is configured.",
            snapshot.to_json(),
        ));
    };
    let limit = f64::from(limit_in_gb) * GIGABYTE;
    let measured = database + snapshot.wal_size_in_bytes.unwrap_or(0.0);
    let utilization = measured / limit * 100.0;
    let used = percent(utilization);
    let is_critical = utilization >= 90.0;
    Some(HealthCheck {
        is_breaching: utilization >= f64::from(threshold),
        is_critical,
        subject: with_host(&format!("ACTION REQUIRED: PostgreSQL is {used}% full"), host),
        badge_text: if is_critical { "Storage Critical" } else { "Storage Warning" }.to_string(),
        details: vec![
            detail("Storage Used: ", format!("{used}% of the configured limit")),
            detail("Notification Threshold: ", format!("{threshold}%")),
            detail("Database Size: ", bytes_to_readable(database)),
            detail(
                "WAL Size: ",
                snapshot
                    .wal_size_in_bytes
                    .map_or("not measured (needs pg_monitor)".to_string(), bytes_to_readable),
            ),
            detail("Storage Limit: ", bytes_to_readable(limit)),
            detail("Remaining Against Limit: ", bytes_to_readable((limit - measured).max(0.0))),
        ],
        remediation: "When the volume backing PostgreSQL fills, writes fail and OneUptime stops recording incidents, monitors and alerts. Add storage, lower your retention settings, or check the largest tables on the PostgreSQL health page. If WAL is the bulk of it, look for an inactive replication slot holding it.".to_string(),
        breach_message: format!("PostgreSQL storage reached {used}% of its {limit_in_gb} GB limit, meeting the {threshold}% notification threshold."),
        resolved_message: format!("PostgreSQL storage returned to {used}% of its {limit_in_gb} GB limit, below the {threshold}% notification threshold."),
        observed_percent: Some(utilization),
        threshold_percent: Some(threshold),
        metadata: json!({ "storageLimitInBytes": limit, "snapshot": snapshot.to_json() }),
    })
}

/// Node's `buildPostgresConnectionCheck`.
pub fn postgres_connection_check(
    snapshot: &PostgresHealthSnapshot,
    threshold: i32,
    host: &str,
) -> Option<HealthCheck> {
    let utilization = snapshot.connection_utilization_percent?;
    let used = percent(utilization);
    let is_critical = utilization >= 95.0;
    let count = |value: Option<f64>| value.map_or("null".to_string(), number_text);
    Some(HealthCheck {
        is_breaching: utilization >= f64::from(threshold),
        is_critical,
        subject: with_host(&format!("ACTION REQUIRED: PostgreSQL connections are {used}% of max_connections"), host),
        badge_text: if is_critical { "Connections Critical" } else { "Connections Warning" }.to_string(),
        details: vec![
            detail("Connections Used: ", format!("{used}% of the connections ordinary clients may use")),
            detail("Notification Threshold: ", format!("{threshold}%")),
            detail("Client Backends: ", format!("{} of {}", count(snapshot.client_backends), count(snapshot.usable_connections))),
            detail("max_connections: ", format!("{} (minus slots reserved for superusers)", count(snapshot.max_connections))),
            detail("Role: ", if snapshot.is_in_recovery { "standby" } else { "primary" }),
        ],
        remediation: "PostgreSQL refuses new connections once max_connections is reached, which takes the whole instance down rather than degrading it. Raise max_connections, put a connection pooler in front of PostgreSQL, or find the client holding connections open.".to_string(),
        breach_message: format!("PostgreSQL connections reached {used}% of max_connections, meeting the {threshold}% notification threshold."),
        resolved_message: format!("PostgreSQL connections returned to {used}% of max_connections, below the {threshold}% notification threshold."),
        observed_percent: Some(utilization),
        threshold_percent: Some(threshold),
        metadata: json!({ "snapshot": snapshot.to_json() }),
    })
}

/// Node's `buildPostgresWraparoundCheck`.
pub fn postgres_wraparound_check(
    snapshot: &PostgresHealthSnapshot,
    threshold: i32,
    host: &str,
) -> Option<HealthCheck> {
    let utilization = snapshot.wraparound_utilization_percent?;
    snapshot.max_transaction_id_age?;
    let used = percent(utilization);
    let is_critical = utilization >= 75.0;
    let age = |value: Option<f64>| value.map_or("unknown".to_string(), thousands);
    Some(HealthCheck {
        is_breaching: utilization >= f64::from(threshold),
        is_critical,
        subject: with_host(&format!("ACTION REQUIRED: PostgreSQL transaction-ID age is {used}% of the wraparound limit"), host),
        badge_text: if is_critical { "Wraparound Critical" } else { "Wraparound Warning" }.to_string(),
        details: vec![
            detail("Wraparound Headroom Used: ", format!("{used}%")),
            detail("Notification Threshold: ", format!("{threshold}%")),
            detail("Transaction ID Age: ", age(snapshot.transaction_id_age)),
            detail("Multixact ID Age: ", age(snapshot.multi_xact_id_age)),
            detail("Wraparound Ceiling: ", thousands(WRAPAROUND_CEILING)),
        ],
        remediation: "PostgreSQL refuses all writes once transaction-ID or multixact age reaches the wraparound ceiling, and recovering from that needs a single-user-mode VACUUM with the instance offline. Something is holding autovacuum back — usually a long-running transaction, an abandoned prepared transaction, or an inactive replication slot. Clear it and let autovacuum freeze the oldest tables.".to_string(),
        breach_message: format!("PostgreSQL transaction-ID age reached {used}% of the wraparound ceiling, meeting the {threshold}% notification threshold."),
        resolved_message: format!("PostgreSQL transaction-ID age returned to {used}% of the wraparound ceiling, below the {threshold}% notification threshold."),
        observed_percent: Some(utilization),
        threshold_percent: Some(threshold),
        metadata: json!({ "snapshot": snapshot.to_json() }),
    })
}

/// Node's `buildPostgresReplicationSlotCheck`.
pub fn postgres_replication_slot_check(
    snapshot: &PostgresHealthSnapshot,
    retained_wal_limit_in_gb: i32,
    host: &str,
) -> Option<HealthCheck> {
    let slots = snapshot.replication_slots.as_ref()?;
    if slots.is_empty() {
        return Some(not_applicable(
            with_host("PostgreSQL has no replication slots", host),
            "The PostgreSQL replication slot notification was resolved because this instance no longer has any replication slots.",
            snapshot.to_json(),
        ));
    }
    let limit = f64::from(retained_wal_limit_in_gb) * GIGABYTE;
    let lost = slots
        .iter()
        .filter(|slot| slot.wal_status == "lost")
        .count();
    let breaching = slots
        .iter()
        .filter(|slot| {
            slot.retained_wal_in_bytes
                .is_some_and(|retained| retained >= limit)
                || slot.wal_status == "unreserved"
                || slot.wal_status == "lost"
        })
        .count();
    let worst = slots.iter().fold(0.0f64, |worst, slot| {
        worst.max(slot.retained_wal_in_bytes.unwrap_or(0.0))
    });
    let has_lost = lost > 0;
    let listed = slots
        .iter()
        .map(|slot| {
            format!(
                "{} ({}, {}, {})",
                slot.slot_name,
                if slot.is_active { "active" } else { "inactive" },
                slot.wal_status,
                slot.retained_wal_in_bytes
                    .map_or("unknown".to_string(), bytes_to_readable)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    Some(HealthCheck {
        is_breaching: breaching > 0,
        is_critical: has_lost,
        subject: with_host(
            if has_lost {
                "ACTION REQUIRED: A PostgreSQL replication slot has lost its WAL"
            } else {
                "ACTION REQUIRED: A PostgreSQL replication slot is retaining WAL"
            },
            host,
        ),
        badge_text: if has_lost { "Slot Lost WAL" } else { "WAL Retention Warning" }.to_string(),
        details: vec![
            detail("Slots Needing Attention: ", format!("{breaching} of {}", slots.len())),
            detail("Most WAL Retained: ", if worst > 0.0 { bytes_to_readable(worst) } else { "unknown".to_string() }),
            detail("Retained WAL Limit: ", bytes_to_readable(limit)),
            detail("Slots: ", listed),
        ],
        remediation: if has_lost {
            "PostgreSQL has already discarded the WAL these slots needed, so the replicas behind them can no longer catch up and have to be rebuilt from a fresh base backup. Freeing disk space will not recover them. Once the replicas are rebuilt, or if they are no longer wanted, drop the stale slots with pg_drop_replication_slot. Raising max_slot_wal_keep_size will stop it happening again."
        } else {
            "An inactive replication slot holds WAL forever and will eventually fill the PostgreSQL volume. Restart the consumer that owns the slot, or drop the slot with pg_drop_replication_slot if it is no longer needed."
        }
        .to_string(),
        breach_message: if has_lost {
            format!("{lost} PostgreSQL replication slot(s) have lost the WAL they needed and their replicas must be rebuilt. {breaching} of {} slot(s) need attention in total.", slots.len())
        } else {
            format!("{breaching} PostgreSQL replication slot(s) need attention. The largest is retaining {} of WAL against a {retained_wal_limit_in_gb} GB limit.", bytes_to_readable(worst))
        },
        resolved_message: "PostgreSQL replication slots are healthy again and retained WAL is back within the configured limit.".to_string(),
        observed_percent: None,
        threshold_percent: None,
        metadata: json!({ "retainedWalLimitInBytes": limit, "snapshot": snapshot.to_json() }),
    })
}

/// What the Valkey checks read (`RedisHealthSnapshot`): `INFO`, and how
/// evictions and rejected connections grew since the counters were last kept.
#[derive(Debug, Clone, PartialEq)]
pub struct ValkeyHealthSnapshot {
    /// Valkey's `INFO`.
    pub info: ValkeyInfoSnapshot,
    /// Keys evicted in the counter window, `None` without a baseline or after a restart.
    pub evicted_keys_delta: Option<f64>,
    /// Connections rejected in the counter window.
    pub rejected_connections_delta: Option<f64>,
    /// The counter window's length.
    pub counter_window_in_seconds: Option<f64>,
}

impl ValkeyHealthSnapshot {
    /// The snapshot as Node serialized it into a log entry's metadata.
    pub fn to_json(&self) -> Value {
        let mut snapshot = self.info.to_json();
        snapshot["evictedKeysDelta"] = json!(self.evicted_keys_delta);
        snapshot["rejectedConnectionsDelta"] = json!(self.rejected_connections_delta);
        snapshot["counterWindowInSeconds"] = json!(self.counter_window_in_seconds);
        snapshot
    }

    fn window(&self) -> String {
        let Some(seconds) = self.counter_window_in_seconds else {
            return "the last check".to_string();
        };
        let minutes = (seconds / 60.0).round().max(1.0);
        format!(
            "the last {} minute{}",
            number_text(minutes),
            if minutes == 1.0 { "" } else { "s" }
        )
    }
}

/// Node's `buildRedisMemoryCheck`.
pub fn valkey_memory_check(
    snapshot: &ValkeyHealthSnapshot,
    threshold: i32,
    host: &str,
) -> HealthCheck {
    let info = &snapshot.info;
    let Some(utilization) = info.memory_utilization_percent else {
        return not_applicable(
            with_host("Valkey memory notification no longer applies", host),
            "The Valkey memory notification was resolved because Valkey has no maxmemory limit configured.",
            snapshot.to_json(),
        );
    };
    let used = percent(utilization);
    let is_critical = utilization >= 95.0;
    let policy = &info.max_memory_policy;
    HealthCheck {
        is_breaching: utilization >= f64::from(threshold),
        is_critical,
        subject: with_host(
            &format!("ACTION REQUIRED: Valkey memory is {used}% full"),
            host,
        ),
        badge_text: if is_critical {
            "Memory Critical"
        } else {
            "Memory Warning"
        }
        .to_string(),
        details: vec![
            detail("Memory Used: ", format!("{used}% of maxmemory")),
            detail("Notification Threshold: ", format!("{threshold}%")),
            detail(
                "Memory Usage: ",
                format!(
                    "{} used of {}",
                    bytes_to_readable(info.used_memory_in_bytes),
                    bytes_to_readable(info.max_memory_in_bytes)
                ),
            ),
            detail("Eviction Policy: ", policy.clone()),
            detail("Connected Clients: ", number_text(info.connected_clients)),
        ],
        remediation: if policy == "noeviction" {
            "The maxmemory policy is noeviction, so once Valkey reaches its limit it will reject writes outright and writes to the cache will start failing. Raise maxmemory or give the Valkey host more memory.".to_string()
        } else {
            format!("Once Valkey reaches maxmemory it will start evicting keys under the {policy} policy, which silently drops cached data. Raise maxmemory, give the Valkey host more memory, or reduce what OneUptime caches.")
        },
        breach_message: format!(
            "Valkey memory reached {used}%, meeting the {threshold}% notification threshold."
        ),
        resolved_message: format!(
            "Valkey memory returned to {used}%, below the {threshold}% notification threshold."
        ),
        observed_percent: Some(utilization),
        threshold_percent: Some(threshold),
        metadata: json!({ "snapshot": snapshot.to_json() }),
    }
}

/// Node's `buildRedisConnectionCheck`.
pub fn valkey_connection_check(
    snapshot: &ValkeyHealthSnapshot,
    threshold: i32,
    host: &str,
) -> Option<HealthCheck> {
    let info = &snapshot.info;
    let utilization = info.client_utilization_percent;
    let rejected = snapshot.rejected_connections_delta;
    if utilization.is_none() && rejected.is_none() {
        return None;
    }
    let has_rejections = rejected.unwrap_or(0.0) > 0.0;
    let over = utilization.is_some_and(|share| share >= f64::from(threshold));
    let is_critical = has_rejections || utilization.is_some_and(|share| share >= 95.0);
    let used = utilization.map_or("unknown".to_string(), percent);
    let window = snapshot.window();
    let connected = number_text(info.connected_clients);
    Some(HealthCheck {
        is_breaching: over || has_rejections,
        is_critical,
        subject: with_host(
            &if has_rejections {
                "ACTION REQUIRED: Valkey is rejecting client connections".to_string()
            } else {
                format!("ACTION REQUIRED: Valkey connections are {used}% of maxclients")
            },
            host,
        ),
        badge_text: if is_critical { "Connections Critical" } else { "Connections Warning" }.to_string(),
        details: vec![
            detail(
                "Connections Used: ",
                if utilization.is_none() {
                    format!("{connected} connected (maxclients unknown)")
                } else {
                    format!("{used}% of maxclients")
                },
            ),
            detail("Notification Threshold: ", format!("{threshold}%")),
            detail(
                "Connected Clients: ",
                info.max_clients
                    .map_or(connected.clone(), |max| format!("{connected} of {}", number_text(max))),
            ),
            detail("Blocked Clients: ", number_text(info.blocked_clients)),
            (format!("Rejected In {window}: "), rejected.map_or("unknown".to_string(), number_text)),
        ],
        remediation: "Valkey refuses new connections once maxclients is reached, which stalls every OneUptime process that needs the cache. Raise maxclients, or find the client that is leaking connections and stop it.".to_string(),
        breach_message: if has_rejections {
            format!(
                "Valkey rejected {} client connection(s) in {window}, with connections at {used}% of maxclients.",
                rejected.map_or("0".to_string(), number_text)
            )
        } else {
            format!("Valkey connections reached {used}% of maxclients, meeting the {threshold}% notification threshold.")
        },
        resolved_message: if utilization.is_none() {
            "Valkey is no longer rejecting client connections.".to_string()
        } else {
            format!("Valkey connections returned to {used}% of maxclients with no rejected connections, below the {threshold}% notification threshold.")
        },
        observed_percent: utilization,
        threshold_percent: Some(threshold),
        metadata: json!({ "snapshot": snapshot.to_json() }),
    })
}

/// Node's `buildRedisEvictionCheck`.
pub fn valkey_eviction_check(snapshot: &ValkeyHealthSnapshot, host: &str) -> Option<HealthCheck> {
    let evicted = snapshot.evicted_keys_delta?;
    let info = &snapshot.info;
    let window = snapshot.window();
    Some(HealthCheck {
        is_breaching: evicted > 0.0,
        is_critical: true,
        subject: with_host("ACTION REQUIRED: Valkey is evicting keys", host),
        badge_text: "Data Loss".to_string(),
        details: vec![
            (format!("Keys Evicted In {window}: "), number_text(evicted)),
            detail("Keys Evicted Since Restart: ", number_text(info.evicted_keys)),
            detail("Eviction Policy: ", info.max_memory_policy.clone()),
            detail("Memory Usage: ", format!("{} used of {}", bytes_to_readable(info.used_memory_in_bytes), bytes_to_readable(info.max_memory_in_bytes))),
        ],
        remediation: "Valkey reached its memory limit and discarded keys to make room. Cached data is lost without warning when this happens. Raise maxmemory, give the Valkey host more memory, or reduce what OneUptime caches.".to_string(),
        breach_message: format!(
            "Valkey evicted {} key(s) in {window} because it reached its memory limit under the {} policy.",
            number_text(evicted),
            info.max_memory_policy
        ),
        resolved_message: "Valkey has stopped evicting keys.".to_string(),
        observed_percent: None,
        threshold_percent: None,
        metadata: json!({ "snapshot": snapshot.to_json() }),
    })
}

fn status_failed(status: &str) -> bool {
    status != "ok" && status != "unknown"
}

/// Node's `buildRedisPersistenceCheck`.
pub fn valkey_persistence_check(snapshot: &ValkeyHealthSnapshot, host: &str) -> HealthCheck {
    let info = &snapshot.info;
    let mut failures = Vec::new();
    if status_failed(&info.rdb_last_bgsave_status) {
        failures.push(format!(
            "the last RDB snapshot reported \"{}\"",
            info.rdb_last_bgsave_status
        ));
    }
    if info.is_aof_enabled && status_failed(&info.aof_last_write_status) {
        failures.push(format!(
            "the last AOF write reported \"{}\"",
            info.aof_last_write_status
        ));
    }
    if info.is_aof_enabled && status_failed(&info.aof_last_bgrewrite_status) {
        failures.push(format!(
            "the last AOF rewrite reported \"{}\"",
            info.aof_last_bgrewrite_status
        ));
    }
    HealthCheck {
        is_breaching: !failures.is_empty(),
        is_critical: true,
        subject: with_host("ACTION REQUIRED: Valkey cannot persist to disk", host),
        badge_text: "Persistence Failing".to_string(),
        details: vec![
            detail("Last RDB Snapshot: ", info.rdb_last_bgsave_status.clone()),
            detail("AOF Enabled: ", if info.is_aof_enabled { "Yes" } else { "No" }),
            detail("Last AOF Write: ", info.aof_last_write_status.clone()),
            detail("Last AOF Rewrite: ", info.aof_last_bgrewrite_status.clone()),
            detail("Memory Usage: ", bytes_to_readable(info.used_memory_in_bytes)),
        ],
        remediation: "Valkey is serving from memory but cannot write to disk, so everything since the last successful write is lost if it restarts. The usual causes are a full disk on the Valkey host or a permissions problem on its data directory.".to_string(),
        breach_message: format!("Valkey persistence is failing: {}.", failures.join(", ")),
        resolved_message: "Valkey persistence is healthy again.".to_string(),
        observed_percent: None,
        threshold_percent: None,
        metadata: json!({ "snapshot": snapshot.to_json() }),
    }
}

// ---------------------------------------------------------------------------
// Reading the instance
// ---------------------------------------------------------------------------

async fn pg_number(pool: &PgPool, sql: &'static str) -> Option<f64> {
    sqlx::query_scalar::<_, Option<f64>>(sql)
        .fetch_one(pool)
        .await
        .ok()
        .flatten()
}

const POSTGRES_CONNECTIONS_SQL: &str = r#"SELECT
             (SELECT setting::int FROM pg_settings WHERE name = 'max_connections')::float8 AS max_connections,
             (COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'superuser_reserved_connections'), 0)
               + COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'reserved_connections'), 0))::float8
               AS reserved_connections,
             (SELECT COALESCE(sum(numbackends), 0) FROM pg_stat_database)::float8 AS backends"#;

const POSTGRES_WRAPAROUND_SQL: &str = r#"SELECT max(age(datfrozenxid))::float8 AS max_xid_age,
                  max(mxid_age(datminmxid))::float8 AS max_mxid_age
           FROM pg_database"#;

/// What the connections probe answered.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ConnectionFigures {
    /// `max_connections`.
    max: Option<f64>,
    /// The connections reserved for superusers and for roles granted them.
    reserved: f64,
    /// Every database's backends.
    backends: Option<f64>,
}

impl ConnectionFigures {
    fn of(row: &PgRow) -> Self {
        Self {
            max: row.try_get("max_connections").unwrap_or(None),
            reserved: row
                .try_get::<Option<f64>, _>("reserved_connections")
                .unwrap_or(None)
                .unwrap_or(0.0),
            backends: row.try_get("backends").unwrap_or(None),
        }
    }
}

/// What the wraparound probe answered: the oldest transaction and multixact
/// IDs' ages.
#[derive(Debug, Clone, Copy, PartialEq)]
struct WraparoundFigures {
    xid: Option<f64>,
    mxid: Option<f64>,
}

impl WraparoundFigures {
    fn of(row: &PgRow) -> Self {
        Self {
            xid: row.try_get("max_xid_age").unwrap_or(None),
            mxid: row.try_get("max_mxid_age").unwrap_or(None),
        }
    }
}

/// The connection figures, from their probe's answer when it answered.
fn fill_connections(snapshot: &mut PostgresHealthSnapshot, figures: Option<ConnectionFigures>) {
    let Some(ConnectionFigures {
        max,
        reserved,
        backends,
    }) = figures
    else {
        return;
    };
    let usable = max.map(|max| (max - reserved.max(0.0)).max(1.0));
    snapshot.max_connections = max;
    snapshot.usable_connections = usable;
    snapshot.client_backends = backends;
    snapshot.connection_utilization_percent = usable
        .zip(backends)
        .map(|(usable, backends)| backends / usable * 100.0);
}

/// The transaction-ID ages, from their probe's answer when it answered.
fn fill_wraparound(snapshot: &mut PostgresHealthSnapshot, figures: Option<WraparoundFigures>) {
    let Some(WraparoundFigures { xid, mxid }) = figures else {
        return;
    };
    let max_age =
        (xid.is_some() || mxid.is_some()).then(|| xid.unwrap_or(0.0).max(mxid.unwrap_or(0.0)));
    snapshot.transaction_id_age = xid;
    snapshot.multi_xact_id_age = mxid;
    snapshot.max_transaction_id_age = max_age;
    snapshot.wraparound_utilization_percent = max_age.map(|age| age / WRAPAROUND_CEILING * 100.0);
}

/// Node's `getPostgresHealthSnapshot`: `None` when PostgreSQL does not
/// answer; otherwise each probe on its own, a failed one leaving its part out.
pub async fn read_postgres_health_snapshot(pool: &PgPool) -> Option<PostgresHealthSnapshot> {
    let is_in_recovery = sqlx::query_scalar::<_, bool>("SELECT pg_is_in_recovery()")
        .fetch_one(pool)
        .await
        .ok()?;
    let mut snapshot = PostgresHealthSnapshot {
        is_in_recovery,
        database_size_in_bytes: pg_number(
            pool,
            "SELECT pg_database_size(current_database())::float8",
        )
        .await,
        wal_size_in_bytes: pg_number(
            pool,
            "SELECT COALESCE(sum(size), 0)::float8 FROM pg_ls_waldir()",
        )
        .await,
        ..PostgresHealthSnapshot::default()
    };
    let connections = sqlx::query(POSTGRES_CONNECTIONS_SQL)
        .fetch_one(pool)
        .await
        .ok();
    fill_connections(
        &mut snapshot,
        connections.as_ref().map(ConnectionFigures::of),
    );
    let wraparound = sqlx::query(POSTGRES_WRAPAROUND_SQL)
        .fetch_one(pool)
        .await
        .ok();
    fill_wraparound(
        &mut snapshot,
        wraparound.as_ref().map(WraparoundFigures::of),
    );
    snapshot.replication_slots = sqlx::query_scalar::<_, Value>(
        r#"SELECT COALESCE(json_agg(json_build_object(
                  'slotName', slot_name::text,
                  'slotType', slot_type,
                  'isActive', active,
                  'walStatus', COALESCE(wal_status, 'unknown'),
                  'retainedWalInBytes', (CASE WHEN pg_is_in_recovery() THEN NULL
                        ELSE pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) END)::float8
                ) ORDER BY slot_name ASC), '[]'::json)
           FROM pg_replication_slots"#,
    )
    .fetch_one(pool)
    .await
    .ok()
    .map(|slots| parse_replication_slots(&slots));
    Some(snapshot)
}

/// The replication slots as the slot probe answers them (a JSON array).
pub fn parse_replication_slots(slots: &Value) -> Vec<ReplicationSlot> {
    let text = |slot: &Value, field: &str, fallback: &str| {
        slot.get(field)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(fallback)
            .to_string()
    };
    slots
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|slot| ReplicationSlot {
            slot_name: text(slot, "slotName", ""),
            slot_type: text(slot, "slotType", "unknown"),
            is_active: slot
                .get("isActive")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            wal_status: text(slot, "walStatus", "unknown"),
            retained_wal_in_bytes: slot.get("retainedWalInBytes").and_then(Value::as_f64),
        })
        .collect()
}

/// The counters the Valkey check measures growth against (`RedisCounterSample`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CounterSample {
    /// `evicted_keys`.
    pub evicted_keys: f64,
    /// `rejected_connections`.
    pub rejected_connections: f64,
    /// `uptime_in_seconds`.
    pub uptime_in_seconds: f64,
}

impl CounterSample {
    fn of(info: &ValkeyInfoSnapshot) -> Self {
        Self {
            evicted_keys: info.evicted_keys,
            rejected_connections: info.rejected_connections,
            uptime_in_seconds: info.uptime_in_seconds,
        }
    }

    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            evicted_keys: value.get("evictedKeys")?.as_f64()?,
            rejected_connections: value.get("rejectedConnections")?.as_f64()?,
            uptime_in_seconds: value.get("uptimeInSeconds")?.as_f64()?,
        })
    }

    fn to_json(self) -> Value {
        json!({
            "evictedKeys": self.evicted_keys,
            "rejectedConnections": self.rejected_connections,
            "uptimeInSeconds": self.uptime_in_seconds,
        })
    }
}

/// Node's `readCounterSamples`: the kept `{ older, newer }` pair, or a single
/// sample an older release kept.
pub fn parse_counter_samples(raw: &str) -> Option<(CounterSample, CounterSample)> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    if let (Some(older), Some(newer)) = (
        parsed.get("older").and_then(CounterSample::parse),
        parsed.get("newer").and_then(CounterSample::parse),
    ) {
        return Some((older, newer));
    }
    CounterSample::parse(&parsed).map(|legacy| (legacy, legacy))
}

/// Node's `readRedisHealthSnapshot`: Valkey's `INFO` and the growth of its
/// eviction and rejection counters since the kept sample, which is rolled
/// forward every 30 minutes (and on a restart) and kept for an hour.
pub async fn read_valkey_health_snapshot(
    valkey: &ValkeyCacheBackend,
    sample_key: &str,
) -> Result<ValkeyHealthSnapshot, String> {
    let info = read_valkey_info_snapshot(valkey).await?;
    let client = valkey.client();
    let raw: Option<String> = client.get(sample_key).await.unwrap_or(None);
    let previous = raw.as_deref().and_then(parse_counter_samples);
    let current = CounterSample::of(&info);
    let did_restart =
        previous.is_some_and(|(older, _)| older.uptime_in_seconds > info.uptime_in_seconds);
    let wants_roll = match previous {
        None => true,
        Some((_, newer)) => {
            did_restart
                || info.uptime_in_seconds - newer.uptime_in_seconds >= COUNTER_WINDOW_SECONDS
        }
    };
    let older = match previous {
        Some((_, newer)) if !did_restart => newer,
        _ => current,
    };
    let stored = json!({ "older": older.to_json(), "newer": current.to_json() }).to_string();
    let rolled = wants_roll
        && client
            .set::<(), _, _>(
                sample_key,
                stored,
                Some(Expiration::EX(COUNTER_SAMPLE_TTL_SECONDS)),
                None,
                false,
            )
            .await
            .is_ok();
    if !rolled {
        let _ = client
            .expire::<(), _>(sample_key, COUNTER_SAMPLE_TTL_SECONDS, None)
            .await;
    }
    let baseline = previous.map(|(older, _)| older);
    let delta = |now: f64, before: f64| (!did_restart && now >= before).then_some(now - before);
    Ok(ValkeyHealthSnapshot {
        counter_window_in_seconds: baseline
            .map(|base| info.uptime_in_seconds - base.uptime_in_seconds),
        evicted_keys_delta: baseline.and_then(|base| delta(info.evicted_keys, base.evicted_keys)),
        rejected_connections_delta: baseline
            .and_then(|base| delta(info.rejected_connections, base.rejected_connections)),
        info,
    })
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// The PostgreSQL notifications' switches and thresholds (`GlobalConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostgresHealthSettings {
    /// `postgresStorageNotificationEnabled`.
    pub storage_enabled: bool,
    /// `postgresStorageLimitInGb`.
    pub storage_limit_in_gb: Option<i32>,
    /// `postgresStorageNotificationThresholdPercent`.
    pub storage_threshold: i32,
    /// `postgresConnectionNotificationEnabled`.
    pub connection_enabled: bool,
    /// `postgresConnectionNotificationThresholdPercent`.
    pub connection_threshold: i32,
    /// `postgresWraparoundNotificationEnabled`.
    pub wraparound_enabled: bool,
    /// `postgresWraparoundNotificationThresholdPercent`.
    pub wraparound_threshold: i32,
    /// `postgresReplicationSlotNotificationEnabled`.
    pub replication_slot_enabled: bool,
    /// `postgresRetainedWalLimitInGb`.
    pub retained_wal_limit_in_gb: i32,
}

/// The Valkey notifications' switches and thresholds (`GlobalConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedisHealthSettings {
    /// `redisMemoryNotificationEnabled`.
    pub memory_enabled: bool,
    /// `redisMemoryNotificationThresholdPercent`.
    pub memory_threshold: i32,
    /// `redisConnectionNotificationEnabled`.
    pub connection_enabled: bool,
    /// `redisConnectionNotificationThresholdPercent`.
    pub connection_threshold: i32,
    /// `redisKeyEvictionNotificationEnabled`.
    pub eviction_enabled: bool,
    /// `redisPersistenceFailureNotificationEnabled`.
    pub persistence_enabled: bool,
}

async fn global_config(pool: &PgPool) -> Result<Option<PgRow>, sqlx::Error> {
    sqlx::query(
        r#"SELECT "postgresStorageNotificationEnabled", "postgresStorageLimitInGb",
                  "postgresStorageNotificationThresholdPercent", "postgresConnectionNotificationEnabled",
                  "postgresConnectionNotificationThresholdPercent", "postgresWraparoundNotificationEnabled",
                  "postgresWraparoundNotificationThresholdPercent", "postgresReplicationSlotNotificationEnabled",
                  "postgresRetainedWalLimitInGb", "redisMemoryNotificationEnabled",
                  "redisMemoryNotificationThresholdPercent", "redisConnectionNotificationEnabled",
                  "redisConnectionNotificationThresholdPercent", "redisKeyEvictionNotificationEnabled",
                  "redisPersistenceFailureNotificationEnabled"
           FROM "GlobalConfig" WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await
}

fn flag(row: Option<&PgRow>, column: &str) -> bool {
    row.and_then(|row| row.try_get::<Option<bool>, _>(column).ok().flatten())
        .unwrap_or(false)
}

fn int(row: Option<&PgRow>, column: &str) -> Option<i32> {
    row.and_then(|row| row.try_get::<Option<i32>, _>(column).ok().flatten())
}

/// Node's `getPostgresHealthSettings`.
pub async fn read_postgres_health_settings(
    pool: &PgPool,
) -> Result<PostgresHealthSettings, sqlx::Error> {
    let row = global_config(pool).await?;
    let row = row.as_ref();
    Ok(PostgresHealthSettings {
        storage_enabled: flag(row, "postgresStorageNotificationEnabled"),
        storage_limit_in_gb: int(row, "postgresStorageLimitInGb"),
        storage_threshold: int(row, "postgresStorageNotificationThresholdPercent").unwrap_or(80),
        connection_enabled: flag(row, "postgresConnectionNotificationEnabled"),
        connection_threshold: int(row, "postgresConnectionNotificationThresholdPercent")
            .unwrap_or(80),
        wraparound_enabled: flag(row, "postgresWraparoundNotificationEnabled"),
        wraparound_threshold: int(row, "postgresWraparoundNotificationThresholdPercent")
            .unwrap_or(50),
        replication_slot_enabled: flag(row, "postgresReplicationSlotNotificationEnabled"),
        retained_wal_limit_in_gb: int(row, "postgresRetainedWalLimitInGb").unwrap_or(10),
    })
}

/// Node's `getRedisHealthSettings`.
pub async fn read_redis_health_settings(pool: &PgPool) -> Result<RedisHealthSettings, sqlx::Error> {
    let row = global_config(pool).await?;
    let row = row.as_ref();
    Ok(RedisHealthSettings {
        memory_enabled: flag(row, "redisMemoryNotificationEnabled"),
        memory_threshold: int(row, "redisMemoryNotificationThresholdPercent").unwrap_or(80),
        connection_enabled: flag(row, "redisConnectionNotificationEnabled"),
        connection_threshold: int(row, "redisConnectionNotificationThresholdPercent").unwrap_or(80),
        eviction_enabled: flag(row, "redisKeyEvictionNotificationEnabled"),
        persistence_enabled: flag(row, "redisPersistenceFailureNotificationEnabled"),
    })
}

// ---------------------------------------------------------------------------
// The notification state machine
// ---------------------------------------------------------------------------

/// Where one check's notification is written and how its email reads.
#[derive(Debug, Clone)]
pub struct HealthNotification {
    /// The `InstanceHealthLog` event type.
    pub event_type: &'static str,
    /// The email template (`PostgresHealthWarning.hbs`, `RedisHealthWarning.hbs`).
    pub template: &'static str,
    /// The Admin Dashboard page the email links to.
    pub health_route: &'static str,
    /// The link's button.
    pub button_text: &'static str,
    /// Whether the master admins switched the check on.
    pub is_enabled: bool,
    /// What the check found; `None` when it could not tell.
    pub check: Option<HealthCheck>,
    /// The capacity notification that tells the master admins of the same
    /// breach, so this one is opened without an email while that one is open.
    pub told_elsewhere_by: Option<&'static str>,
}

/// What [`evaluate_notification`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationOutcome {
    /// Nothing changed.
    Unchanged,
    /// The check was switched off and its open notification resolved.
    Disabled,
    /// Opened without an email: another notification told the admins.
    ToldElsewhere,
    /// Opened, and emailed to the master admins (`succeeded` delivered).
    Notified {
        /// Emails delivered.
        succeeded: u64,
        /// Emails that failed.
        failed: u64,
    },
    /// The condition cleared and the notification was resolved.
    Resolved,
}

/// Who the notifications are written for: the instance's PostgreSQL, the
/// mailer that emails the master admins, and the host the emails name.
#[derive(Debug)]
pub struct HealthNotifier<'a> {
    /// The instance's PostgreSQL.
    pub pool: &'a PgPool,
    /// The transactional mailer; without one no email can be delivered.
    pub mailer: Option<&'a dyn BillingMailer>,
    /// `HOST`, empty when unset.
    pub host: String,
    /// `HTTP_PROTOCOL`.
    pub protocol: &'static str,
}

impl<'a> HealthNotifier<'a> {
    /// A notifier reading `HOST` and `HTTP_PROTOCOL` from `env`.
    pub fn new(pool: &'a PgPool, mailer: Option<&'a dyn BillingMailer>, env: &EnvSource) -> Self {
        Self {
            pool,
            mailer,
            host: env.get_non_empty("HOST").unwrap_or_default(),
            protocol: env.http_protocol(),
        }
    }

    fn health_page_link(&self, notification: &HealthNotification) -> Option<String> {
        (!self.host.is_empty()).then(|| {
            format!(
                "{}://{}/admin{}",
                self.protocol,
                self.host.trim_end_matches('/'),
                notification.health_route
            )
        })
    }

    fn email_vars(
        &self,
        notification: &HealthNotification,
        check: &HealthCheck,
    ) -> Map<String, Value> {
        let base = if self.host.is_empty() {
            String::new()
        } else {
            format!("{}://{}", self.protocol, self.host.trim_end_matches('/'))
        };
        let link = self.health_page_link(notification).unwrap_or_default();
        let mut vars = Map::new();
        vars.insert("subject".to_string(), json!(check.subject));
        vars.insert(
            "badgeType".to_string(),
            json!(if check.is_critical {
                "critical"
            } else {
                "warning"
            }),
        );
        vars.insert("badgeText".to_string(), json!(check.badge_text));
        vars.insert("oneuptimeHost".to_string(), json!(self.host));
        vars.insert("homeURL".to_string(), json!(base));
        vars.insert("healthPageLink".to_string(), json!(link));
        vars.insert(
            "healthPageButtonText".to_string(),
            json!(notification.button_text),
        );
        vars.insert("remediation".to_string(), json!(check.remediation));
        for (index, (title, text)) in check.details.iter().take(6).enumerate() {
            vars.insert(format!("detail{}Title", index + 1), json!(title));
            vars.insert(format!("detail{}Text", index + 1), json!(text));
        }
        vars
    }

    fn resolved_subject(&self, notification: &HealthNotification) -> String {
        let datastore = if notification.health_route == "/health/redis" {
            "Valkey"
        } else {
            "PostgreSQL"
        };
        with_host(
            &format!("RESOLVED: {datastore} health warning cleared"),
            &self.host,
        )
    }

    fn resolved_body(&self, notification: &HealthNotification, check: &HealthCheck) -> SafeHtml {
        let mut body = SafeHtml::new().text(&check.resolved_message);
        if let Some(link) = self.health_page_link(notification) {
            body = body
                .lit("<br/><br/><a href=\"")
                .text(&link)
                .lit("\">")
                .text(notification.button_text)
                .lit("</a>");
        }
        body
    }

    /// Node's `sendInstanceHealthNotificationToMasterAdmins`: `(attempted, succeeded, failed)`.
    pub(crate) async fn tell_master_admins(
        &self,
        notification: &HealthNotification,
        check: &HealthCheck,
    ) -> (u64, u64, u64) {
        let vars = self.email_vars(notification, check);
        let (mut attempted, mut succeeded, mut failed) = (0, 0, 0);
        for (_, email, _) in load_master_admins(self.pool).await {
            attempted += 1;
            let sent = match self.mailer {
                Some(mailer) => {
                    mailer
                        .send_template(
                            &email,
                            &check.subject,
                            notification.template,
                            vars.clone(),
                            None,
                        )
                        .await
                }
                None => Err("no mailer is configured".to_string()),
            };
            match sent {
                Ok(()) => succeeded += 1,
                Err(err) => {
                    failed += 1;
                    tracing::error!("InstanceHealth: failed to email a warning: {err}");
                }
            }
        }
        (attempted, succeeded, failed)
    }

    /// Emails every active master admin that a previously emailed health warning cleared.
    async fn tell_master_admins_resolved(
        &self,
        notification: &HealthNotification,
        check: &HealthCheck,
    ) -> (u64, u64, u64) {
        let subject = self.resolved_subject(notification);
        let body = self.resolved_body(notification, check);
        let (mut attempted, mut succeeded, mut failed) = (0, 0, 0);
        for (_, email, _) in load_master_admins(self.pool).await {
            attempted += 1;
            let sent = match self.mailer {
                Some(mailer) => {
                    mailer
                        .send_simple_message(&email, &subject, &body, None)
                        .await
                }
                None => Err("no mailer is configured".to_string()),
            };
            match sent {
                Ok(()) => succeeded += 1,
                Err(err) => {
                    failed += 1;
                    tracing::error!("InstanceHealth: failed to email a resolved notice: {err}");
                }
            }
        }
        (attempted, succeeded, failed)
    }
}

fn notified_as_critical(log: &LatestHealthLog) -> Option<bool> {
    log.metadata
        .get("notifiedAsCritical")
        .and_then(Value::as_bool)
}

fn merged(metadata: &Value, additions: Value) -> Value {
    let mut out = metadata.as_object().cloned().unwrap_or_default();
    if let Value::Object(extra) = additions {
        out.extend(extra);
    }
    Value::Object(out)
}

async fn is_told_elsewhere(pool: &PgPool, partner: Option<&str>) -> bool {
    let Some(partner) = partner else {
        return false;
    };
    read_latest_health_log(pool, partner)
        .await
        .ok()
        .flatten()
        .is_some_and(|log| log.is_active() && !log.told_elsewhere())
}

/// What a notification resolved by switching it off says, and the words
/// (`INSTANCE_HEALTH_NOTIFICATION_WORDS.disabled`) it is translated by.
const DISABLED_MESSAGE: &str =
    "This instance-health notification state was resolved because the notification was disabled.";

/// Evaluates an Enterprise instance-health notification: resolves an open
/// notification when switched off; holds when the check could not tell; holds
/// a failed or pending delivery through its cooldown; opens and emails a
/// breach; re-emails master admins when an active warning escalates to
/// critical; and resolves a cleared breach, emailing master admins when it
/// was previously emailed here.
pub async fn evaluate_notification(
    notifier: &HealthNotifier<'_>,
    notification: &HealthNotification,
    now: DateTime<Utc>,
) -> Result<NotificationOutcome, sqlx::Error> {
    let pool = notifier.pool;
    let latest: Option<LatestHealthLog> =
        read_latest_health_log(pool, notification.event_type).await?;
    let is_active = latest.as_ref().is_some_and(LatestHealthLog::is_active);
    let is_retryable = latest
        .as_ref()
        .is_some_and(LatestHealthLog::is_retryable_failure);
    let is_pending = latest
        .as_ref()
        .is_some_and(LatestHealthLog::is_pending_delivery);
    let is_open = is_active || is_retryable || is_pending;

    if !notification.is_enabled {
        if !is_open {
            return Ok(NotificationOutcome::Unchanged);
        }
        let id = insert_health_log(
            pool,
            notification.event_type,
            "Resolved",
            DISABLED_MESSAGE,
            Some(now),
            None,
            None,
            None,
            None,
            json!({ "resolutionReason": "NotificationsDisabled" }),
        )
        .await?;
        // Its words, as Node keeps them, so the log reads in its reader's language.
        sqlx::query(
            r#"UPDATE "InstanceHealthLog" SET "messageTemplate" = $2, "messageValues" = '{}'::jsonb WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(DISABLED_MESSAGE)
        .execute(pool)
        .await?;
        return Ok(NotificationOutcome::Disabled);
    }
    let Some(check) = &notification.check else {
        return Ok(NotificationOutcome::Unchanged);
    };
    let cooling_down = latest
        .as_ref()
        .and_then(|log| log.next_check_at)
        .is_some_and(|next| next > now);
    if (is_retryable || is_pending) && cooling_down && check.is_breaching {
        return Ok(NotificationOutcome::Unchanged);
    }
    if check.is_breaching
        && !is_active
        && is_told_elsewhere(pool, notification.told_elsewhere_by).await
    {
        insert_health_log(
            pool,
            notification.event_type,
            "NotificationActive",
            &format!(
                "{} Not emailed: another notification already told the master admins of it.",
                check.breach_message
            ),
            None,
            None,
            check.observed_percent,
            None,
            check.threshold_percent,
            merged(&check.metadata, json!({ "toldElsewhere": true })),
        )
        .await?;
        return Ok(NotificationOutcome::ToldElsewhere);
    }
    let is_escalation = is_active
        && check.is_breaching
        && check.is_critical
        && latest
            .as_ref()
            .is_some_and(|log| !log.told_elsewhere() && notified_as_critical(log) == Some(false));
    if check.is_breaching && (!is_active || is_escalation) {
        // What the email says: an outage notification says what it did not (`told_by_email`).
        let metadata = merged(
            &check.metadata,
            json!({ "notifiedAsCritical": check.is_critical }),
        );
        let pending_message = if is_escalation {
            format!(
                "{} It is critical now, so the master admins are told again. Notification delivery is pending.",
                check.breach_message
            )
        } else {
            format!("{} Notification delivery is pending.", check.breach_message)
        };
        let id = insert_health_log(
            pool,
            notification.event_type,
            "Running",
            &pending_message,
            None,
            Some(now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES)),
            check.observed_percent,
            None,
            check.threshold_percent,
            metadata.clone(),
        )
        .await?;
        let (attempted, succeeded, failed) = notifier.tell_master_admins(notification, check).await;
        let delivered = succeeded > 0;
        let message = if delivered {
            format!(
                "{} Notification email delivery: {succeeded} succeeded, {failed} failed.",
                check.breach_message
            )
        } else {
            format!(
                "{} No notification email was delivered; retrying after a cooldown.",
                check.breach_message
            )
        };
        sqlx::query(
            r#"UPDATE "InstanceHealthLog"
               SET "status" = $2, "message" = $3, "completedAt" = $4, "nextCheckAt" = $5,
                   "metadata" = $6, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(if delivered { "NotificationActive" } else { "Failed" })
        .bind(message)
        .bind((!delivered).then_some(now))
        .bind((!delivered).then(|| now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES)))
        .bind(merged(
            &metadata,
            json!({ "notificationDelivery": { "attempted": attempted, "succeeded": succeeded, "failed": failed } }),
        ))
        .execute(pool)
        .await?;
        return Ok(NotificationOutcome::Notified { succeeded, failed });
    }
    if !check.is_breaching && is_open {
        let mut metadata = merged(
            &check.metadata,
            json!({ "resolutionReason": "ConditionCleared" }),
        );
        let resolved_id = insert_health_log(
            pool,
            notification.event_type,
            "Resolved",
            &check.resolved_message,
            Some(now),
            None,
            None,
            check.observed_percent,
            check.threshold_percent,
            metadata.clone(),
        )
        .await?;
        if is_active && latest.as_ref().is_some_and(|log| !log.told_elsewhere()) {
            let (attempted, succeeded, failed) = notifier
                .tell_master_admins_resolved(notification, check)
                .await;
            metadata = merged(
                &metadata,
                json!({
                    "resolvedEmailDelivery": {
                        "attempted": attempted,
                        "succeeded": succeeded,
                        "failed": failed
                    },
                    "resolvedEmailDelivered": succeeded > 0
                }),
            );
            sqlx::query(
                r#"UPDATE "InstanceHealthLog"
                   SET "metadata" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(resolved_id)
            .bind(&metadata)
            .execute(pool)
            .await?;
        }
        return Ok(NotificationOutcome::Resolved);
    }
    Ok(NotificationOutcome::Unchanged)
}

// ---------------------------------------------------------------------------
// The jobs
// ---------------------------------------------------------------------------

fn postgres_notification(
    event_type: &'static str,
    is_enabled: bool,
    check: Option<HealthCheck>,
    told_elsewhere_by: Option<&'static str>,
) -> HealthNotification {
    HealthNotification {
        event_type,
        template: "PostgresHealthWarning.hbs",
        health_route: "/health/postgres",
        button_text: "View PostgreSQL Health",
        is_enabled,
        check,
        told_elsewhere_by,
    }
}

fn redis_notification(
    event_type: &'static str,
    is_enabled: bool,
    check: Option<HealthCheck>,
    told_elsewhere_by: Option<&'static str>,
) -> HealthNotification {
    HealthNotification {
        event_type,
        template: "RedisHealthWarning.hbs",
        health_route: "/health/redis",
        button_text: "View Valkey Health",
        is_enabled,
        check,
        told_elsewhere_by,
    }
}

async fn evaluate_all(
    notifier: &HealthNotifier<'_>,
    notifications: &[HealthNotification],
    now: DateTime<Utc>,
) -> Result<Vec<(&'static str, NotificationOutcome)>, sqlx::Error> {
    let mut outcomes = Vec::with_capacity(notifications.len());
    for notification in notifications {
        outcomes.push((
            notification.event_type,
            evaluate_notification(notifier, notification, now).await?,
        ));
    }
    Ok(outcomes)
}

/// Node's `evaluatePostgresHealth`: the switched-on PostgreSQL checks, read
/// from one snapshot (none when every check is off), each through
/// [`evaluate_notification`].
pub async fn evaluate_postgres_health(
    notifier: &HealthNotifier<'_>,
    now: DateTime<Utc>,
) -> Result<Vec<(&'static str, NotificationOutcome)>, sqlx::Error> {
    let settings = read_postgres_health_settings(notifier.pool).await?;
    let any = settings.storage_enabled
        || settings.connection_enabled
        || settings.wraparound_enabled
        || settings.replication_slot_enabled;
    let snapshot = if any {
        read_postgres_health_snapshot(notifier.pool).await
    } else {
        None
    };
    let host = notifier.host.as_str();
    let check = |build: &dyn Fn(&PostgresHealthSnapshot) -> Option<HealthCheck>| {
        snapshot.as_ref().and_then(build)
    };
    let notifications = [
        postgres_notification(
            POSTGRES_STORAGE_EVENT,
            settings.storage_enabled,
            check(&|s| {
                postgres_storage_check(
                    s,
                    settings.storage_limit_in_gb,
                    settings.storage_threshold,
                    host,
                )
            }),
            Some("PostgresDiskCapacityNotification"),
        ),
        postgres_notification(
            POSTGRES_CONNECTION_EVENT,
            settings.connection_enabled,
            check(&|s| postgres_connection_check(s, settings.connection_threshold, host)),
            Some("PostgresConnectionCapacityNotification"),
        ),
        postgres_notification(
            POSTGRES_WRAPAROUND_EVENT,
            settings.wraparound_enabled,
            check(&|s| postgres_wraparound_check(s, settings.wraparound_threshold, host)),
            None,
        ),
        postgres_notification(
            POSTGRES_REPLICATION_SLOT_EVENT,
            settings.replication_slot_enabled,
            check(&|s| postgres_replication_slot_check(s, settings.retained_wal_limit_in_gb, host)),
            None,
        ),
    ];
    evaluate_all(notifier, &notifications, now).await
}

/// Node's `evaluateRedisHealth`: the switched-on Valkey checks, read from one
/// snapshot (none when every check is off, or this instance has no Valkey or
/// it does not answer), each through [`evaluate_notification`].
pub async fn evaluate_redis_health(
    notifier: &HealthNotifier<'_>,
    valkey: Option<&ValkeyCacheBackend>,
    sample_key: &str,
    now: DateTime<Utc>,
) -> Result<Vec<(&'static str, NotificationOutcome)>, sqlx::Error> {
    let settings = read_redis_health_settings(notifier.pool).await?;
    let any = settings.memory_enabled
        || settings.connection_enabled
        || settings.eviction_enabled
        || settings.persistence_enabled;
    let snapshot = match valkey.filter(|_| any) {
        Some(valkey) => logged(
            read_valkey_health_snapshot(valkey, sample_key).await,
            "Valkey health",
        ),
        None => None,
    };
    let host = notifier.host.as_str();
    let snapshot = snapshot.as_ref();
    let notifications = [
        redis_notification(
            REDIS_MEMORY_EVENT,
            settings.memory_enabled,
            snapshot.map(|s| valkey_memory_check(s, settings.memory_threshold, host)),
            Some("ValkeyCapacityNotification"),
        ),
        redis_notification(
            REDIS_CONNECTION_EVENT,
            settings.connection_enabled,
            snapshot.and_then(|s| valkey_connection_check(s, settings.connection_threshold, host)),
            None,
        ),
        redis_notification(
            REDIS_EVICTION_EVENT,
            settings.eviction_enabled,
            snapshot.and_then(|s| valkey_eviction_check(s, host)),
            None,
        ),
        redis_notification(
            REDIS_PERSISTENCE_EVENT,
            settings.persistence_enabled,
            snapshot.map(|s| valkey_persistence_check(s, host)),
            None,
        ),
    ];
    evaluate_all(notifier, &notifications, now).await
}

fn summarize(job: &str, outcomes: &[(&'static str, NotificationOutcome)]) -> (u64, String) {
    let changed: Vec<String> = outcomes
        .iter()
        .filter(|(_, outcome)| *outcome != NotificationOutcome::Unchanged)
        .map(|(event, outcome)| format!("{event}: {outcome:?}"))
        .collect();
    let summary = if changed.is_empty() {
        format!(
            "{job}: evaluated {} check(s); nothing changed",
            outcomes.len()
        )
    } else {
        format!(
            "{job}: evaluated {} check(s); {}",
            outcomes.len(),
            changed.join("; ")
        )
    };
    (changed.len() as u64, summary)
}

/// Runs one of the two jobs as Node's `run…WithLock` does: skipped without
/// an Enterprise license that includes instance health, and by every worker
/// but the one holding its lease.
pub async fn run_instance_health_job(
    ctx: &EnterpriseJobContext,
    job: &str,
    now: DateTime<Utc>,
) -> Result<(u64, String), String> {
    if !crate::server::is_billing_enabled(&ctx.env)
        && !ctx
            .license
            .is_feature_active(EnterpriseFeature::InstanceHealth, now)
            .await
    {
        return Ok((0, format!("{job}: skipped. Instance health needs a OneUptime Enterprise license that includes it.")));
    }
    let lease_key = if job == POSTGRES_HEALTH_JOB {
        POSTGRES_HEALTH_LEASE_KEY
    } else {
        REDIS_HEALTH_LEASE_KEY
    };
    let acquired = ctx.lock.acquire(lease_key, LEASE_TTL).await;
    let Some(lease) = acquired.map_err(|err| err.to_string())? else {
        return Ok((
            0,
            format!("{job}: skipped. Another worker is evaluating it."),
        ));
    };
    let notifier = HealthNotifier::new(&ctx.pool, ctx.billing_mailer.as_deref(), &ctx.env);
    let outcomes = if job == POSTGRES_HEALTH_JOB {
        evaluate_postgres_health(&notifier, now).await
    } else {
        let valkey = ctx.cache.as_deref().and_then(|cache| cache.as_valkey());
        evaluate_redis_health(&notifier, valkey, REDIS_COUNTER_SAMPLE_KEY, now).await
    };
    let _ = ctx.lock.release(&lease).await;
    outcomes
        .map(|outcomes| summarize(job, &outcomes))
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn info() -> ValkeyInfoSnapshot {
        ValkeyInfoSnapshot {
            used_memory_in_bytes: 900.0,
            max_memory_in_bytes: 1000.0,
            max_memory_policy: "allkeys-lru".to_string(),
            memory_utilization_percent: Some(90.0),
            connected_clients: 90.0,
            max_clients: Some(100.0),
            client_utilization_percent: Some(90.0),
            blocked_clients: 1.0,
            evicted_keys: 12.0,
            rejected_connections: 0.0,
            rdb_last_bgsave_status: "ok".to_string(),
            is_aof_enabled: false,
            aof_last_write_status: "ok".to_string(),
            aof_last_bgrewrite_status: "ok".to_string(),
            uptime_in_seconds: 5000.0,
            run_id: "run".to_string(),
        }
    }

    fn valkey(info: ValkeyInfoSnapshot) -> ValkeyHealthSnapshot {
        ValkeyHealthSnapshot {
            info,
            evicted_keys_delta: None,
            rejected_connections_delta: None,
            counter_window_in_seconds: None,
        }
    }

    fn postgres() -> PostgresHealthSnapshot {
        PostgresHealthSnapshot {
            database_size_in_bytes: Some(8.0 * GIGABYTE),
            wal_size_in_bytes: Some(GIGABYTE),
            max_connections: Some(100.0),
            usable_connections: Some(97.0),
            client_backends: Some(96.0),
            connection_utilization_percent: Some(96.0 / 97.0 * 100.0),
            transaction_id_age: Some(1_700_000_000.0),
            multi_xact_id_age: None,
            max_transaction_id_age: Some(1_700_000_000.0),
            wraparound_utilization_percent: Some(1_700_000_000.0 / WRAPAROUND_CEILING * 100.0),
            replication_slots: Some(Vec::new()),
            is_in_recovery: false,
        }
    }

    fn slot(name: &str, active: bool, status: &str, retained: Option<f64>) -> ReplicationSlot {
        ReplicationSlot {
            slot_name: name.to_string(),
            slot_type: "physical".to_string(),
            is_active: active,
            wal_status: status.to_string(),
            retained_wal_in_bytes: retained,
        }
    }

    #[test]
    fn a_probe_that_did_not_answer_leaves_its_figures_out() {
        let mut snapshot = postgres();
        fill_connections(&mut snapshot, None);
        fill_wraparound(&mut snapshot, None);
        assert_eq!(snapshot.max_connections, Some(100.0));
        assert_eq!(snapshot.max_transaction_id_age, Some(1_700_000_000.0));
    }

    #[test]
    fn a_probe_that_answered_gives_its_figures_and_their_shares() {
        let mut snapshot = PostgresHealthSnapshot::default();
        fill_connections(
            &mut snapshot,
            Some(ConnectionFigures {
                max: Some(100.0),
                reserved: 3.0,
                backends: Some(48.5),
            }),
        );
        assert_eq!(snapshot.max_connections, Some(100.0));
        assert_eq!(snapshot.usable_connections, Some(97.0));
        assert_eq!(snapshot.client_backends, Some(48.5));
        assert_eq!(snapshot.connection_utilization_percent, Some(50.0));
        // More reserved than there are connections still leaves one to share.
        fill_connections(
            &mut snapshot,
            Some(ConnectionFigures {
                max: Some(3.0),
                reserved: 5.0,
                backends: None,
            }),
        );
        assert_eq!(snapshot.usable_connections, Some(1.0));
        assert_eq!(snapshot.connection_utilization_percent, None);

        fill_wraparound(
            &mut snapshot,
            Some(WraparoundFigures {
                xid: Some(1_000_000.0),
                mxid: Some(21_474_836.48),
            }),
        );
        assert_eq!(snapshot.transaction_id_age, Some(1_000_000.0));
        assert_eq!(snapshot.multi_xact_id_age, Some(21_474_836.48));
        assert_eq!(snapshot.max_transaction_id_age, Some(21_474_836.48));
        assert_eq!(
            snapshot.wraparound_utilization_percent,
            Some(21_474_836.48 / WRAPAROUND_CEILING * 100.0)
        );
        fill_wraparound(
            &mut snapshot,
            Some(WraparoundFigures {
                xid: None,
                mxid: None,
            }),
        );
        assert_eq!(snapshot.max_transaction_id_age, None);
        assert_eq!(snapshot.wraparound_utilization_percent, None);
    }

    #[test]
    fn words_are_written_as_node_writes_them() {
        assert_eq!(bytes_to_readable(0.0), "0 B");
        assert_eq!(bytes_to_readable(-5.0), "0 B");
        assert_eq!(bytes_to_readable(f64::NAN), "0 B");
        assert_eq!(bytes_to_readable(512.0), "512 B");
        assert_eq!(bytes_to_readable(1536.0), "1.5 KB");
        assert_eq!(bytes_to_readable(10.0 * 1024.0), "10 KB");
        assert_eq!(bytes_to_readable(5.0 * 1024f64.powi(6)), "5120 PB");
        assert_eq!(number_text(3.0), "3");
        assert_eq!(number_text(2.5), "2.5");
        assert_eq!(number_text(1e16), "10000000000000000");
        assert_eq!(thousands(0.0), "0");
        assert_eq!(thousands(999.0), "999");
        assert_eq!(thousands(1_234_567.0), "1,234,567");
        assert_eq!(thousands(-1234.0), "-1,234");
        assert_eq!(percent(12.345), "12.35");
        assert_eq!(with_host("Subject", ""), "Subject");
        assert_eq!(
            with_host("Subject", "oneuptime.test"),
            "Subject on oneuptime.test"
        );
    }

    #[test]
    fn postgres_storage_is_measured_against_its_limit_wal_included() -> TestResult {
        let snapshot = postgres();
        let check = postgres_storage_check(&snapshot, Some(10), 80, "host.test").ok_or("check")?;
        assert!(check.is_breaching && check.is_critical);
        assert_eq!(
            check.subject,
            "ACTION REQUIRED: PostgreSQL is 90.00% full on host.test"
        );
        assert_eq!(check.badge_text, "Storage Critical");
        assert_eq!(check.details[3].1, "1.0 GB");
        assert_eq!(check.details[5].1, "1.0 GB");
        assert_eq!(
            check.metadata["storageLimitInBytes"],
            json!(10.0 * GIGABYTE)
        );
        assert_eq!(check.threshold_percent, Some(80));
        let mut light = postgres();
        light.wal_size_in_bytes = None;
        let check = postgres_storage_check(&light, Some(10), 85, "").ok_or("check")?;
        assert!(!check.is_breaching && !check.is_critical);
        assert_eq!(check.badge_text, "Storage Warning");
        assert_eq!(check.details[3].1, "not measured (needs pg_monitor)");
        assert!(check.resolved_message.contains("80.00% of its 10 GB limit"));
        let unlimited = postgres_storage_check(&snapshot, None, 80, "").ok_or("check")?;
        assert_eq!(unlimited.badge_text, "Not Applicable");
        assert_eq!(
            unlimited.metadata["resolutionDetail"],
            "CheckNoLongerApplicable"
        );
        assert!(postgres_storage_check(&snapshot, Some(0), 80, "").is_some_and(|c| !c.is_breaching));
        let unread = PostgresHealthSnapshot::default();
        assert!(postgres_storage_check(&unread, Some(10), 80, "").is_none());
        Ok(())
    }

    #[test]
    fn postgres_connections_and_wraparound_are_shares_of_their_ceilings() -> TestResult {
        let snapshot = postgres();
        let check = postgres_connection_check(&snapshot, 80, "").ok_or("check")?;
        assert!(check.is_breaching && check.is_critical);
        assert_eq!(check.badge_text, "Connections Critical");
        assert_eq!(check.details[2].1, "96 of 97");
        assert_eq!(check.details[4].1, "primary");
        let mut standby = postgres();
        standby.is_in_recovery = true;
        standby.connection_utilization_percent = Some(50.0);
        standby.client_backends = None;
        let check = postgres_connection_check(&standby, 80, "").ok_or("check")?;
        assert!(!check.is_breaching && !check.is_critical);
        assert_eq!(check.badge_text, "Connections Warning");
        assert_eq!(check.details[2].1, "null of 97");
        assert_eq!(check.details[4].1, "standby");
        assert!(postgres_connection_check(&PostgresHealthSnapshot::default(), 80, "").is_none());

        let check = postgres_wraparound_check(&snapshot, 50, "").ok_or("check")?;
        assert!(check.is_breaching && check.is_critical);
        assert_eq!(check.badge_text, "Wraparound Critical");
        assert_eq!(check.details[2].1, "1,700,000,000");
        assert_eq!(check.details[3].1, "unknown");
        assert_eq!(check.details[4].1, "2,147,483,648");
        let mut young = postgres();
        young.wraparound_utilization_percent = Some(10.0);
        let check = postgres_wraparound_check(&young, 50, "").ok_or("check")?;
        assert!(!check.is_breaching && !check.is_critical);
        assert_eq!(check.badge_text, "Wraparound Warning");
        young.max_transaction_id_age = None;
        assert!(postgres_wraparound_check(&young, 50, "").is_none());
        assert!(postgres_wraparound_check(&PostgresHealthSnapshot::default(), 50, "").is_none());
        Ok(())
    }

    #[test]
    fn replication_slots_that_hold_or_lost_wal_breach() -> TestResult {
        let mut snapshot = postgres();
        let empty = postgres_replication_slot_check(&snapshot, 10, "").ok_or("check")?;
        assert_eq!(empty.badge_text, "Not Applicable");
        snapshot.replication_slots = Some(vec![
            slot("alpha", true, "reserved", Some(1024.0)),
            slot("beta", false, "extended", Some(11.0 * GIGABYTE)),
            slot("gamma", false, "unreserved", None),
        ]);
        let holding = postgres_replication_slot_check(&snapshot, 10, "").ok_or("check")?;
        assert!(holding.is_breaching && !holding.is_critical);
        assert_eq!(holding.badge_text, "WAL Retention Warning");
        assert_eq!(holding.details[0].1, "2 of 3");
        assert_eq!(holding.details[1].1, "11 GB");
        assert_eq!(
            holding.details[3].1,
            "alpha (active, reserved, 1.0 KB), beta (inactive, extended, 11 GB), gamma (inactive, unreserved, unknown)"
        );
        assert!(holding
            .remediation
            .starts_with("An inactive replication slot"));
        assert!(holding
            .breach_message
            .contains("retaining 11 GB of WAL against a 10 GB limit"));
        snapshot.replication_slots = Some(vec![slot("lost", false, "lost", None)]);
        let lost = postgres_replication_slot_check(&snapshot, 10, "").ok_or("check")?;
        assert!(lost.is_breaching && lost.is_critical);
        assert_eq!(lost.badge_text, "Slot Lost WAL");
        assert_eq!(lost.details[1].1, "unknown");
        assert!(lost
            .remediation
            .starts_with("PostgreSQL has already discarded"));
        assert!(lost
            .breach_message
            .starts_with("1 PostgreSQL replication slot(s) have lost"));
        snapshot.replication_slots = Some(vec![slot("fine", true, "reserved", Some(10.0))]);
        let fine = postgres_replication_slot_check(&snapshot, 10, "").ok_or("check")?;
        assert!(!fine.is_breaching);
        snapshot.replication_slots = None;
        assert!(postgres_replication_slot_check(&snapshot, 10, "").is_none());
        Ok(())
    }

    #[test]
    fn replication_slots_are_read_from_the_probe_answer() {
        let slots = parse_replication_slots(&json!([
            { "slotName": "a", "slotType": "logical", "isActive": true, "walStatus": "reserved", "retainedWalInBytes": 42.0 },
            { "slotName": "", "slotType": null, "isActive": null, "walStatus": null, "retainedWalInBytes": null },
        ]));
        assert_eq!(
            slots[0],
            slot("a", true, "reserved", Some(42.0)).with_type("logical")
        );
        assert_eq!(slots[1].slot_type, "unknown");
        assert_eq!(slots[1].wal_status, "unknown");
        assert!(!slots[1].is_active);
        assert!(parse_replication_slots(&json!(null)).is_empty());
        let snapshot = PostgresHealthSnapshot {
            replication_slots: Some(slots),
            ..postgres()
        };
        assert_eq!(
            snapshot.to_json()["replicationSlots"][0]["slotType"],
            "logical"
        );
        assert_eq!(
            PostgresHealthSnapshot::default().to_json()["replicationSlots"],
            Value::Null
        );
    }

    impl ReplicationSlot {
        fn with_type(mut self, kind: &str) -> Self {
            self.slot_type = kind.to_string();
            self
        }
    }

    #[test]
    fn valkey_memory_is_a_share_of_maxmemory() {
        let check = valkey_memory_check(&valkey(info()), 80, "");
        assert!(check.is_breaching && !check.is_critical);
        assert_eq!(check.badge_text, "Memory Warning");
        assert!(check.remediation.contains("allkeys-lru"));
        let mut full = info();
        full.memory_utilization_percent = Some(97.0);
        full.max_memory_policy = "noeviction".to_string();
        let check = valkey_memory_check(&valkey(full), 80, "");
        assert!(check.is_critical);
        assert_eq!(check.badge_text, "Memory Critical");
        assert!(check
            .remediation
            .starts_with("The maxmemory policy is noeviction"));
        let mut unlimited = info();
        unlimited.memory_utilization_percent = None;
        assert_eq!(
            valkey_memory_check(&valkey(unlimited), 80, "").badge_text,
            "Not Applicable"
        );
    }

    #[test]
    fn valkey_connections_breach_on_saturation_or_rejections() -> TestResult {
        let check = valkey_connection_check(&valkey(info()), 80, "").ok_or("check")?;
        assert!(check.is_breaching && !check.is_critical);
        assert_eq!(check.badge_text, "Connections Warning");
        assert_eq!(check.details[0].1, "90.00% of maxclients");
        assert_eq!(check.details[2].1, "90 of 100");
        assert_eq!(
            check.details[4],
            (
                "Rejected In the last check: ".to_string(),
                "unknown".to_string()
            )
        );
        assert!(check
            .breach_message
            .starts_with("Valkey connections reached 90.00%"));
        let mut rejecting = valkey(info());
        rejecting.info.client_utilization_percent = None;
        rejecting.info.max_clients = None;
        rejecting.rejected_connections_delta = Some(3.0);
        rejecting.counter_window_in_seconds = Some(1800.0);
        let check = valkey_connection_check(&rejecting, 80, "").ok_or("check")?;
        assert!(check.is_breaching && check.is_critical);
        assert_eq!(
            check.subject,
            "ACTION REQUIRED: Valkey is rejecting client connections"
        );
        assert_eq!(check.badge_text, "Connections Critical");
        assert_eq!(check.details[0].1, "90 connected (maxclients unknown)");
        assert_eq!(check.details[2].1, "90");
        assert_eq!(check.details[4].0, "Rejected In the last 30 minutes: ");
        assert!(check
            .breach_message
            .starts_with("Valkey rejected 3 client connection(s)"));
        assert_eq!(
            check.resolved_message,
            "Valkey is no longer rejecting client connections."
        );
        let mut quiet = valkey(info());
        quiet.info.client_utilization_percent = Some(10.0);
        quiet.rejected_connections_delta = Some(0.0);
        quiet.counter_window_in_seconds = Some(30.0);
        let check = valkey_connection_check(&quiet, 80, "").ok_or("check")?;
        assert!(!check.is_breaching);
        assert_eq!(check.details[4].0, "Rejected In the last 1 minute: ");
        assert!(check
            .resolved_message
            .contains("10.00% of maxclients with no rejected"));
        let mut unknown = valkey(info());
        unknown.info.client_utilization_percent = None;
        assert!(valkey_connection_check(&unknown, 80, "").is_none());
        Ok(())
    }

    #[test]
    fn valkey_evictions_and_persistence_failures_breach() -> TestResult {
        assert!(valkey_eviction_check(&valkey(info()), "").is_none());
        let mut evicting = valkey(info());
        evicting.evicted_keys_delta = Some(5.0);
        let check = valkey_eviction_check(&evicting, "").ok_or("check")?;
        assert!(check.is_breaching && check.is_critical);
        assert!(check
            .breach_message
            .contains("evicted 5 key(s) in the last check"));
        evicting.evicted_keys_delta = Some(0.0);
        assert!(valkey_eviction_check(&evicting, "").is_some_and(|c| !c.is_breaching));

        let healthy = valkey_persistence_check(&valkey(info()), "");
        assert!(!healthy.is_breaching);
        assert_eq!(healthy.details[1].1, "No");
        let mut failing = info();
        failing.rdb_last_bgsave_status = "err".to_string();
        failing.is_aof_enabled = true;
        failing.aof_last_write_status = "err".to_string();
        failing.aof_last_bgrewrite_status = "err".to_string();
        let check = valkey_persistence_check(&valkey(failing), "");
        assert!(check.is_breaching);
        assert_eq!(check.details[1].1, "Yes");
        assert_eq!(
            check.breach_message,
            "Valkey persistence is failing: the last RDB snapshot reported \"err\", the last AOF write reported \"err\", the last AOF rewrite reported \"err\"."
        );
        assert!(!status_failed("unknown"));
        Ok(())
    }

    #[test]
    fn counter_samples_are_read_as_pairs_or_a_legacy_single() -> TestResult {
        let sample = json!({ "evictedKeys": 1, "rejectedConnections": 2, "uptimeInSeconds": 3 });
        let pair = json!({ "older": sample, "newer": { "evictedKeys": 4, "rejectedConnections": 5, "uptimeInSeconds": 6 } });
        let (older, newer) = parse_counter_samples(&pair.to_string()).ok_or("pair")?;
        assert_eq!(older.uptime_in_seconds, 3.0);
        assert_eq!(newer.evicted_keys, 4.0);
        assert_eq!(CounterSample::parse(&newer.to_json()), Some(newer));
        let (legacy_older, legacy_newer) =
            parse_counter_samples(&sample.to_string()).ok_or("legacy")?;
        assert_eq!(legacy_older, legacy_newer);
        assert!(parse_counter_samples("not json").is_none());
        assert!(parse_counter_samples("{\"older\": {}}").is_none());
        assert_eq!(CounterSample::of(&info()).evicted_keys, 12.0);
        let snapshot = ValkeyHealthSnapshot {
            evicted_keys_delta: Some(1.0),
            ..valkey(info())
        };
        assert_eq!(snapshot.to_json()["evictedKeysDelta"], json!(1.0));
        assert_eq!(snapshot.to_json()["usedMemoryInBytes"], json!(900));
        Ok(())
    }

    #[test]
    fn notifications_merge_metadata_and_summarize_what_changed() {
        assert_eq!(merged(&json!(null), json!({ "a": 1 })), json!({ "a": 1 }));
        assert_eq!(merged(&json!({ "a": 1 }), json!(null)), json!({ "a": 1 }));
        assert_eq!(
            summarize(
                "Job",
                &[(POSTGRES_STORAGE_EVENT, NotificationOutcome::Unchanged)]
            ),
            (0, "Job: evaluated 1 check(s); nothing changed".to_string())
        );
        let (changed, summary) = summarize(
            "Job",
            &[(
                REDIS_MEMORY_EVENT,
                NotificationOutcome::Notified {
                    succeeded: 1,
                    failed: 0,
                },
            )],
        );
        assert_eq!(changed, 1);
        assert!(summary.contains("RedisMemoryNotification: Notified"));
    }

    #[tokio::test]
    async fn emails_name_the_host_and_link_its_health_page() {
        let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
        let check = valkey_memory_check(&valkey(info()), 80, "");
        let notification = redis_notification(REDIS_MEMORY_EVENT, true, Some(check.clone()), None);
        let env =
            EnvSource::from_pairs([("HOST", "status.example.com/"), ("HTTP_PROTOCOL", "https")]);
        let notifier = HealthNotifier::new(&pool, None, &env);
        let vars = notifier.email_vars(&notification, &check);
        assert_eq!(
            vars["healthPageLink"],
            "https://status.example.com/admin/health/redis"
        );
        assert_eq!(vars["homeURL"], "https://status.example.com");
        assert_eq!(vars["badgeType"], "warning");
        assert_eq!(vars["detail5Title"], "Connected Clients: ");
        assert!(!vars.contains_key("detail6Title"));
        let plain = HealthNotifier::new(
            &pool,
            None,
            &EnvSource::from_pairs([("HTTP_PROTOCOL", "gopher")]),
        );
        assert_eq!(plain.protocol, "http");
        let critical = HealthCheck {
            is_critical: true,
            ..check
        };
        let vars = plain.email_vars(&notification, &critical);
        assert_eq!(vars["healthPageLink"], "");
        assert_eq!(vars["homeURL"], "");
        assert_eq!(vars["badgeType"], "critical");
        assert!(format!("{plain:?}").contains("HealthNotifier"));
        let pg = postgres_notification(POSTGRES_WRAPAROUND_EVENT, false, None, None);
        assert_eq!(pg.template, "PostgresHealthWarning.hbs");
    }
}
