//! Migration timestamp comparison, shipped migration baseline, and migration health facts.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;

use crate::clickhouse_schema::ClickhouseSchema;
use crate::upgrade_health::Upgrade;

/// A migration's timestamp: its row's, else the digits that end its name
/// (`timestampOf`).
pub(crate) fn migration_timestamp(name: &str, row_timestamp: Option<i64>) -> Option<i64> {
    if let Some(timestamp) = row_timestamp.filter(|t| *t > 0) {
        return Some(timestamp);
    }
    let digits: String = name
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    (digits.len() >= 10)
        .then(|| digits.parse::<i64>().ok())
        .flatten()
        .filter(|t| *t > 0)
}

/// The newest of `names` by the digits that end each
/// (`newestSchemaMigrationTimestamp`); `None` when none ends with a time.
pub(crate) fn newest_migration_timestamp<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> Option<i64> {
    names
        .into_iter()
        .filter_map(|name| migration_timestamp(name, None))
        .max()
}

/// The schema migrations `applied` (name, row timestamp) that a newer
/// release applied: unknown to this release, and later than the newest it
/// knows; oldest first (`readSchemaMigrationsAhead`). None when this
/// release's names carry no time.
pub(crate) fn schema_migrations_ahead(
    known: &BTreeSet<String>,
    applied: &[(String, Option<i64>)],
) -> Vec<String> {
    let Some(newest) = newest_migration_timestamp(known.iter().map(String::as_str)) else {
        return Vec::new();
    };
    let mut ahead: Vec<(i64, &str)> = applied
        .iter()
        .filter(|(name, _)| !name.is_empty() && !known.contains(name.as_str()))
        .filter_map(|(name, timestamp)| {
            migration_timestamp(name, *timestamp)
                .filter(|t| *t > newest)
                .map(|t| (t, name.as_str()))
        })
        .collect();
    // A stable sort, as the Node release's: equal times keep the rows' order.
    ahead.sort_by_key(|(timestamp, _)| *timestamp);
    ahead
        .into_iter()
        .map(|(_, name)| name.to_string())
        .collect()
}

/// A version a `MigratedBy` record can name: known, and on one line
/// (`isRecordedVersion`, and the record's `(.+)$`, which no line ends).
pub(super) fn is_recorded_version(version: &str) -> bool {
    let trimmed = ou_config::js::trim(version);
    !trimmed.is_empty()
        && !trimmed.eq_ignore_ascii_case("unknown")
        && !version.contains(['\r', '\n', '\u{2028}', '\u{2029}'])
}

/// The newest release ahead of this one that recorded migrating this
/// database, and when it first did (`readMigratedByAhead`): of the executed
/// `DataMigrations` records `MigratedBy:<its newest schema migration>:<version>`
/// whose migration is later than `newest_known`, the latest; the first of
/// those written at one millisecond.
pub(crate) fn migrated_by_ahead<'a>(
    rows: impl IntoIterator<Item = (&'a str, Option<DateTime<Utc>>)>,
    newest_known: i64,
) -> Option<(String, DateTime<Utc>)> {
    let mut latest: Option<(String, DateTime<Utc>)> = None;
    for (name, executed_at) in rows {
        let Some((timestamp, version)) = name
            .strip_prefix("MigratedBy:")
            .and_then(|rest| rest.split_once(':'))
        else {
            continue;
        };
        let is_timestamp = timestamp.len() >= 10 && timestamp.bytes().all(|b| b.is_ascii_digit());
        let Some(at) =
            executed_at.and_then(|at| DateTime::from_timestamp_millis(at.timestamp_millis()))
        else {
            continue;
        };
        if !is_timestamp
            || version.is_empty()
            || !is_recorded_version(version)
            || !timestamp.parse::<i64>().is_ok_and(|t| t > newest_known)
        {
            continue;
        }
        if latest.as_ref().is_none_or(|(_, latest_at)| at > *latest_at) {
            latest = Some((ou_config::js::trim(version).to_string(), at));
        }
    }
    latest
}

/// The install whose steps a migration finding's fix names, and the values
/// it fills them with (`MigrationFixOn`): this install's, unless it runs on
/// Kubernetes with no migrate Job it can name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationFixOn {
    /// The install kind whose fix to name, or this server's when `None`.
    pub install_kind: Option<InstallKind>,
    /// `release`, `namespace` and `chartVersion` on Kubernetes.
    pub values: Vec<(String, String)>,
}

/// The chart's migrate Job, when the app does not run the migrations at boot
/// (`getMigrateJob`): its Helm release and namespace, when they read as
/// Kubernetes names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrateJob {
    /// `HELM_RELEASE_NAME`.
    pub release: Option<String>,
    /// `POD_NAMESPACE`.
    pub namespace: Option<String>,
}

impl MigrateJob {
    /// The migrate Job `RUN_DATABASE_MIGRATIONS_ON_BOOT=false` says runs the
    /// migrations, as `env` names it; `None` when the app runs them.
    pub fn from_env(env: &ou_config::EnvSource) -> Option<Self> {
        if env.get("RUN_DATABASE_MIGRATIONS_ON_BOOT") != Some("false") {
            return None;
        }
        Some(Self {
            release: kubernetes_name(env.get("HELM_RELEASE_NAME")),
            namespace: kubernetes_name(env.get("POD_NAMESPACE")),
        })
    }
}

/// A Kubernetes object name, or nothing (`readKubernetesName`).
pub(crate) fn kubernetes_name(value: Option<&str>) -> Option<String> {
    let name = value.unwrap_or_default().trim();
    let bytes = name.as_bytes();
    let is_edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let is_name = !bytes.is_empty()
        && bytes.len() <= 253
        && bytes.first().copied().is_some_and(is_edge)
        && bytes.last().copied().is_some_and(is_edge)
        && bytes.iter().all(|&b| is_edge(b) || b == b'-' || b == b'.');
    is_name.then(|| name.to_string())
}

/// Whose fix a migration finding names (`getMigrationFixOn`).
pub fn migration_fix_on(
    install_kind: InstallKind,
    migrate_job: Option<&MigrateJob>,
    version: &str,
) -> MigrationFixOn {
    if install_kind != InstallKind::Kubernetes {
        return MigrationFixOn {
            install_kind: Some(install_kind),
            values: Vec::new(),
        };
    }
    let Some(job) = migrate_job else {
        return MigrationFixOn {
            install_kind: Some(InstallKind::Unknown),
            values: Vec::new(),
        };
    };
    let or = |value: Option<&String>, unknown: &str| {
        value.map_or_else(|| unknown.to_string(), Clone::clone)
    };
    MigrationFixOn {
        install_kind: Some(InstallKind::Kubernetes),
        values: vec![
            ("release".to_string(), or(job.release.as_ref(), "<release>")),
            (
                "namespace".to_string(),
                or(job.namespace.as_ref(), "<namespace>"),
            ),
            (
                "chartVersion".to_string(),
                if version.is_empty() {
                    "<chart version>".to_string()
                } else {
                    version.to_string()
                },
            ),
        ],
    }
}

/// The TypeORM migrations this release's baseline holds: what a database
/// this release migrated has applied (`ou_db_pg::Baseline`).
pub(super) fn baseline_migrations() -> Option<Arc<ShippedMigrations>> {
    static KNOWN: OnceLock<Option<Arc<ShippedMigrations>>> = OnceLock::new();
    KNOWN
        .get_or_init(|| match crate::migration_status::read_shipped_migrations() {
            Ok((schema, data)) => Some(Arc::new(ShippedMigrations { schema, data })),
            Err(err) => {
                tracing::error!(error = %err, "The migrations this release holds could not be read: OneUptime Health says its migrations check did not run.");
                None
            }
        })
        .clone()
}

/// The migrations a release ships: its schema migrations, by their time, and
/// its data migrations, in the order they run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShippedMigrations {
    /// The schema migrations (`SchemaMigrationList.getNames`).
    pub schema: Vec<String>,
    /// The data migrations, in the order they run.
    pub data: Vec<String>,
}

/// What a time no one recorded reads as (`formatTime(null)`).
pub(super) const UNKNOWN_DATE: &str = "an unknown date";

/// The latest failed attempt of a migration that is still pending
/// (`getPendingMigrationFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMigrationFailure {
    /// The migration.
    pub name: String,
    /// Its error, or that none was recorded.
    pub reason: String,
    /// When it was tried, when that is known.
    pub at: Option<DateTime<Utc>>,
}

/// Schema migrations a newer release applied (`MigrationsAhead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationsAhead {
    /// How many this release does not know.
    pub count: u64,
    /// The newer release that recorded migrating the database, and when.
    pub migrated_by: Option<(String, DateTime<Utc>)>,
}

/// What OneUptime Health reads of the Migrations page's answer
/// (`getInstallationHealthFacts`' migrations, and the startup migrations
/// that failed).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationFacts {
    /// The schema and data migrations the database has not applied, of the
    /// runners PostgreSQL answered for.
    pub pending: u64,
    /// The latest failure of a pending migration: the schema migrations'
    /// first, then the data migrations'.
    pub failure: Option<PendingMigrationFailure>,
    /// The latest startup migration that failed and has not run since.
    pub startup_failure: Option<PendingMigrationFailure>,
    /// Schema migrations a newer release applied, when there are some.
    pub ahead: Option<MigrationsAhead>,
    /// An upgrade to a newer release that has not finished.
    pub upgrade: Option<Upgrade>,
    /// What the latest ClickHouse schema sync found, with the data
    /// migrations left that may change it.
    pub clickhouse_schema: Option<ClickhouseSchema>,
    /// The runners whose status could not be read, and why.
    pub unread: Vec<String>,
}

impl MigrationFacts {
    /// The facts of `answer`, as `GET /api/admin/health/migrations` answers it.
    pub fn read(answer: &serde_json::Value) -> Self {
        let postgres = answer.get("postgres");
        let data = answer.get("dataMigrations");
        let mut unread = Vec::new();
        for (status, runner) in [(postgres, "schema migrations"), (data, "data migrations")] {
            if let Some(error) = status
                .and_then(|status| status.get("error"))
                .and_then(serde_json::Value::as_str)
            {
                unread.push(format!("{error} ({runner})"));
            }
        }
        let ahead = postgres
            .filter(|status| is_connected(status))
            .and_then(|status| status.get("migrationsAhead"))
            .and_then(serde_json::Value::as_array)
            .map(|names| u64::try_from(names.len()).unwrap_or(0))
            .filter(|count| *count > 0)
            .map(|count| MigrationsAhead {
                count,
                migrated_by: data.and_then(|status| status.get("migratedBy")).and_then(
                    |recorded| {
                        let version = recorded.get("version")?.as_str()?;
                        let at = recorded.get("at")?.as_str()?;
                        let at = DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&Utc);
                        is_recorded_version(version)
                            .then(|| (ou_config::js::trim(version).to_string(), at))
                    },
                ),
            });
        let startup_failure = answer
            .get("startupMigrations")
            .and_then(|startup| startup.get("recentFailures"))
            .and_then(serde_json::Value::as_array)
            .and_then(|failures| {
                failures.iter().find_map(|row| {
                    let name = row.get("migrationName")?.as_str()?.trim();
                    (!name.is_empty()).then(|| failure_of(row, name))
                })
            });
        Self {
            pending: pending_of(postgres) + pending_of(data),
            failure: pending_failure_of(postgres).or_else(|| pending_failure_of(data)),
            startup_failure,
            ahead,
            upgrade: answer.get("upgrade").and_then(Upgrade::read),
            clickhouse_schema: answer
                .get("clickhouseSchema")
                .and_then(|sync| ClickhouseSchema::read(sync, pending_of(data))),
            unread,
        }
    }
}

/// Whether a runner's status was read from PostgreSQL.
pub(super) fn is_connected(status: &serde_json::Value) -> bool {
    status.get("connected").and_then(serde_json::Value::as_bool) == Some(true)
}

/// The pending migrations of a runner PostgreSQL answered for (`pendingOf`).
pub(super) fn pending_of(status: Option<&serde_json::Value>) -> u64 {
    status
        .filter(|status| is_connected(status))
        .and_then(|status| status.get("totalPending"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}

/// The latest failed attempt of one of the runner's pending migrations
/// (`getPendingMigrationFailure`).
pub(super) fn pending_failure_of(
    status: Option<&serde_json::Value>,
) -> Option<PendingMigrationFailure> {
    let status = status?;
    let pending: BTreeSet<&str> = status
        .get("pendingMigrations")
        .and_then(serde_json::Value::as_array)
        .map(|names| names.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    status
        .get("recentFailures")
        .and_then(serde_json::Value::as_array)?
        .iter()
        .find_map(|row| {
            let name = row.get("migrationName")?.as_str()?;
            (!name.is_empty() && pending.contains(name)).then(|| failure_of(row, name))
        })
}

/// A failed attempt of `name`, as a finding names it: its error, or that none
/// was recorded, and when it was tried.
pub(super) fn failure_of(row: &serde_json::Value, name: &str) -> PendingMigrationFailure {
    let reason = row
        .get("errorMessage")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .unwrap_or(crate::migration_status::UPGRADE_NO_ERROR_RECORDED);
    PendingMigrationFailure {
        name: name.to_string(),
        reason: reason.to_string(),
        at: row
            .get("attemptedAt")
            .and_then(serde_json::Value::as_str)
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc)),
    }
}
