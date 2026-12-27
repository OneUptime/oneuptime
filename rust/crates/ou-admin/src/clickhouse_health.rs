//! ClickHouse's health, as OneUptime Health judges it (#14399): the check
//! `clickhouse-health`, read as the Node release's `getClickhouseDoctorHealth`
//! and `ClickhouseReplicationReader.ts` read it, and judged as
//! `clickhouseHealthFindings` did:
//!
//! - inserts held back, as the processes that write telemetry mark in Valkey;
//! - mutations that failed, and the partition with the most active parts;
//! - tables that went read-only, the Keeper ClickHouse cannot reach, and the
//!   inserts it could not pass on to its shards;
//! - telemetry kept past its retention, read from every replica's
//!   `system.parts` (`crate::clickhouse_retention`);
//! - the inserts ClickHouse refused, by their reason, as the processes that
//!   made them keep them in Valkey (`crate::clickhouse_insert_refusals`),
//!   read beside the rest, whether ClickHouse answers or not.
//!
//! Each query fails alone: what it feeds is not judged, and the check says
//! what could not be read and why.

use std::fmt::Display;

use ou_cache::CacheBackend;
use ou_config::setup::InstallKind;
use ou_db_ch::ClickHouseClient;
use ou_log_redaction::scrub_secrets_from_message;
use serde::Deserialize;
use serde_json::Value;

use crate::clickhouse_insert_refusals::CLICKHOUSE_INSERTS_REFUSED;
use crate::clickhouse_retention::{
    format_tables, read_retention_backlog, retention_commands, RetentionBacklog,
    RETENTION_NOT_APPLIED,
};
use crate::health_catalogue::{catalogue, finding, format_bytes, FindingBuilder, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check's `InstallationHealthCheck`.
pub const CLICKHOUSE_HEALTH_CHECK: &str = "clickhouse-health";

/// The findings the check can find, by kind.
pub const CLICKHOUSE_HEALTH_FINDINGS: [&str; 8] = [
    "clickhouse-insert-backpressure",
    "clickhouse-failed-mutations",
    "clickhouse-too-many-parts",
    "clickhouse-replicas-read-only",
    "clickhouse-keeper-unreachable",
    "clickhouse-distribution-queue",
    CLICKHOUSE_INSERTS_REFUSED,
    RETENTION_NOT_APPLIED,
];

/// The mark a process leaves in Valkey while ClickHouse refuses its inserts
/// (`TELEMETRY_INSERT_BACKPRESSURE_KEY`).
pub const INSERT_BACKPRESSURE_KEY: &str = "oneuptime:telemetry:clickhouse-insert-backpressure";

/// `CLICKHOUSE_FAILED_MUTATIONS_FIX_COUNT`.
const FAILED_MUTATIONS_FIX_COUNT: u64 = 5;
/// `CLICKHOUSE_PARTITION_PARTS_WARN_LIMIT` and `CLICKHOUSE_PARTITION_PARTS_FIX_LIMIT`.
const PARTS_WARN_LIMIT: u64 = 150;
const PARTS_FIX_LIMIT: u64 = 250;
/// How many read-only tables the finding names (`MAX_READ_ONLY_TABLE_NAMES`).
const MAX_TABLE_NAMES: usize = 5;
/// How long each query may run.
const QUERY_SECONDS: u64 = 5;

/// The replicated tables of OneUptime's database, across its replicas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClickhouseReplicas {
    /// How many there are.
    pub tables: u64,
    /// How many are read-only: ClickHouse refuses every insert into one.
    pub read_only: u64,
    /// How many lost their session with Keeper.
    pub session_expired: u64,
    /// The first of the read-only ones.
    pub read_only_names: Vec<String>,
}

/// Inserts into distributed tables not passed on to their shards yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DistributionQueue {
    /// The files whose tries failed.
    pub failing_files: u64,
    /// The most tries any of them failed.
    pub max_errors: u64,
    /// The table they are for.
    pub table: Option<String>,
}

/// ClickHouse's sessions with Keeper.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeeperSessions {
    /// How many it has.
    pub sessions: u64,
    /// How many of them expired.
    pub expired: u64,
    /// Keeper did not answer ClickHouse at all.
    pub is_unreachable: bool,
}

/// The partition with the most active parts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartsOfPartition {
    /// Its table.
    pub table: String,
    /// The partition.
    pub partition: String,
    /// Its active parts.
    pub parts: u64,
}

/// ClickHouse's health, as it was read (`ClickhouseDoctorHealthSnapshot`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClickhouseHealthSnapshot {
    /// The processes that write telemetry are held back.
    pub is_insert_backpressure_active: bool,
    /// Mutations whose last try failed.
    pub failed_mutations: Option<u64>,
    /// The partition with the most active parts.
    pub most_parts: Option<PartsOfPartition>,
    /// The replicated tables.
    pub replicas: Option<ClickhouseReplicas>,
    /// The distributed insert queue.
    pub distribution_queue: Option<DistributionQueue>,
    /// The sessions with Keeper.
    pub keeper: Option<KeeperSessions>,
    /// The telemetry kept past its retention; `None` where it was not read,
    /// or the cluster could not be asked.
    pub retention: Option<RetentionBacklog>,
    /// What could not be read, each with why.
    pub unread: Vec<String>,
}

/// A count ClickHouse answered as a number or a text.
fn count(value: &Value) -> u64 {
    let parsed = match value {
        Value::String(text) => text.parse::<f64>().ok(),
        other => other.as_f64(),
    };
    parsed.filter(|count| *count > 0.0).unwrap_or(0.0) as u64
}

/// A table's name as a finding shows it: letters, digits, `_` and the dot
/// between its database and itself (`readClickhouseTableName`).
fn table_name(text: &str) -> Option<String> {
    let is_name = !text.is_empty()
        && text.len() <= 200
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'));
    is_name.then(|| text.to_string())
}

fn literal(text: &str) -> String {
    ou_db_ch::escape_clickhouse_string(text)
}

#[derive(Deserialize)]
struct Failed {
    failed: Value,
}

#[derive(Deserialize)]
struct Parts {
    table: String,
    partition: String,
    parts: Value,
}

#[derive(Deserialize)]
struct Replicas {
    tables: Value,
    read_only: Value,
    session_expired: Value,
    #[serde(default)]
    read_only_tables: Vec<String>,
}

#[derive(Deserialize)]
struct Queue {
    failing_files: Value,
    max_errors: Value,
    #[serde(default)]
    failing_table: String,
}

#[derive(Deserialize)]
struct Sessions {
    sessions: Value,
    expired: Value,
}

/// The first row of `sql`.
async fn first_row<T: for<'de> Deserialize<'de>>(
    client: &ClickHouseClient,
    sql: &str,
) -> Result<Option<T>, String> {
    Ok(client
        .query_readonly_json_rows::<T>(sql, QUERY_SECONDS)
        .await
        .map_err(|err| err.to_string())?
        .into_iter()
        .next())
}

/// The first row of a system table read on every replica of `cluster` that
/// answers, or on the one asked where the cluster cannot be read
/// (`queryClickhouseAcrossReplicas`).
async fn first_row_across_replicas<T: for<'de> Deserialize<'de>>(
    client: &ClickHouseClient,
    cluster: &str,
    system_table: &str,
    sql_of: impl Fn(&str) -> String,
) -> Result<Option<T>, String> {
    // No setting of its own: a read-only query may change none, and one that
    // tried was refused every time, so only the replica asked was read. A
    // replica that does not answer fails the read across them, as in Node.
    let across = format!("clusterAllReplicas('{}', {system_table})", literal(cluster));
    match first_row(client, &sql_of(&across)).await {
        Ok(row) => Ok(row),
        Err(err) => {
            tracing::debug!(error = %err, system_table, "Reading a ClickHouse system table on the replica asked alone.");
            first_row(client, &sql_of(system_table)).await
        }
    }
}

async fn read_replicas(
    client: &ClickHouseClient,
    cluster: &str,
) -> Result<ClickhouseReplicas, String> {
    let database = literal(client.database());
    let row = first_row_across_replicas::<Replicas>(client, cluster, "system.replicas", |source| {
        format!(
            "SELECT uniqExact(database, table) AS tables, \
             uniqExactIf((database, table), is_readonly) AS read_only, \
             uniqExactIf((database, table), is_session_expired) AS session_expired, \
             arraySort(groupUniqArrayIf(concat(database, '.', table), is_readonly)) AS read_only_tables \
             FROM {source} WHERE database = '{database}'"
        )
    })
    .await?;
    Ok(
        row.map_or_else(ClickhouseReplicas::default, |row| ClickhouseReplicas {
            tables: count(&row.tables),
            read_only: count(&row.read_only),
            session_expired: count(&row.session_expired),
            read_only_names: row
                .read_only_tables
                .iter()
                .filter_map(|name| table_name(name))
                .take(MAX_TABLE_NAMES)
                .collect(),
        }),
    )
}

async fn read_distribution_queue(
    client: &ClickHouseClient,
    cluster: &str,
) -> Result<DistributionQueue, String> {
    let database = literal(client.database());
    let row = first_row_across_replicas::<Queue>(
        client,
        cluster,
        "system.distribution_queue",
        |source| {
            format!(
                "SELECT sumIf(data_files, error_count > 0) AS failing_files, \
                 max(error_count) AS max_errors, argMax(table, error_count) AS failing_table \
                 FROM {source} WHERE database = '{database}'"
            )
        },
    )
    .await?;
    Ok(row.map_or_else(DistributionQueue::default, |row| {
        let max_errors = count(&row.max_errors);
        DistributionQueue {
            failing_files: count(&row.failing_files),
            max_errors,
            table: table_name(&row.failing_table).filter(|_| max_errors > 0),
        }
    }))
}

/// Whether ClickHouse answered that it cannot reach Keeper: KEEPER_EXCEPTION
/// or NO_ZOOKEEPER (`CLICKHOUSE_KEEPER_ERROR_CODES`).
fn is_keeper_error(error: &str) -> bool {
    ["Code: 999", "Code: 225", "KEEPER_EXCEPTION", "NO_ZOOKEEPER"]
        .iter()
        .any(|word| error.contains(word))
}

async fn read_keeper(client: &ClickHouseClient) -> Result<KeeperSessions, String> {
    let read = first_row::<Sessions>(
        client,
        "SELECT count() AS sessions, countIf(is_expired) AS expired FROM system.zookeeper_connection",
    )
    .await;
    match read {
        Ok(row) => Ok(
            row.map_or_else(KeeperSessions::default, |row| KeeperSessions {
                sessions: count(&row.sessions),
                expired: count(&row.expired),
                is_unreachable: false,
            }),
        ),
        Err(err) if is_keeper_error(&err) => Ok(KeeperSessions {
            is_unreachable: true,
            ..KeeperSessions::default()
        }),
        Err(err) => Err(err),
    }
}

/// Reads ClickHouse's health (`getClickhouseDoctorHealth`): each query fails
/// alone, and what it would have read is said in `unread`.
pub async fn read_clickhouse_health(
    client: &ClickHouseClient,
    cluster: &str,
    cache: Option<&dyn CacheBackend>,
) -> ClickhouseHealthSnapshot {
    let database = literal(client.database());
    let parts_sql = format!(
        "SELECT table, partition, count() AS parts FROM system.parts \
         WHERE active AND database = '{database}' \
         GROUP BY table, partition ORDER BY parts DESC LIMIT 1"
    );
    let (failed, parts, replicas, queue, keeper, backpressure, retention) = tokio::join!(
        first_row::<Failed>(
            client,
            "SELECT countIf(latest_fail_reason != '') AS failed FROM system.mutations",
        ),
        first_row::<Parts>(client, &parts_sql),
        read_replicas(client, cluster),
        read_distribution_queue(client, cluster),
        read_keeper(client),
        async {
            match cache {
                Some(cache) => cache.get(INSERT_BACKPRESSURE_KEY).await,
                None => Ok(None),
            }
        },
        // One read of system.parts; unread is unknown, never "on time" (#12779).
        read_retention_backlog(client, cluster, chrono::Utc::now()),
    );
    let mut unread = Vec::new();
    ClickhouseHealthSnapshot {
        is_insert_backpressure_active: read_or_say(
            backpressure,
            "the inserts held back",
            &mut unread,
        )
        .flatten()
        .is_some(),
        failed_mutations: read_or_say(failed, "the failed mutations", &mut unread)
            .map(|row| row.map_or(0, |row| count(&row.failed))),
        most_parts: read_or_say(parts, "the active parts", &mut unread)
            .flatten()
            .map(|row| PartsOfPartition {
                table: row.table,
                partition: row.partition,
                parts: count(&row.parts),
            }),
        replicas: read_or_say(replicas, "the replicated tables", &mut unread),
        distribution_queue: read_or_say(queue, "the distributed insert queue", &mut unread),
        keeper: read_or_say(keeper, "the Keeper session", &mut unread),
        retention: read_or_say(retention, "the telemetry past its retention", &mut unread)
            .flatten(),
        unread,
    }
}

/// What was read, or why it was not, kept in `unread`.
fn read_or_say<T, E: Display>(
    read: Result<T, E>,
    what: &str,
    unread: &mut Vec<String>,
) -> Option<T> {
    read.map_err(|err| {
        unread.push(format!(
            "{what}: {}",
            scrub_secrets_from_message(&err.to_string())
        ));
    })
    .ok()
}

impl ClickhouseHealthSnapshot {
    /// ClickHouse cannot reach Keeper: it says so, a session expired, or it
    /// has none while a table is replicated (`isClickhouseKeeperUnreachable`).
    fn is_keeper_unreachable(&self) -> bool {
        self.keeper.as_ref().is_some_and(|keeper| {
            keeper.is_unreachable
                || keeper.expired > 0
                || (keeper.sessions == 0
                    && self
                        .replicas
                        .as_ref()
                        .is_some_and(|replicas| replicas.tables > 0))
        })
    }
}

/// Every finding of ClickHouse's health in `snapshot`.
pub fn clickhouse_health_findings(
    snapshot: &ClickhouseHealthSnapshot,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let of = |id: &str, is_fix: bool| {
        finding(
            id,
            if is_fix {
                InstallationHealthLevel::Fix
            } else {
                InstallationHealthLevel::Warn
            },
            install_kind,
        )
        .admin_path(catalogue.admin_path("clickhouse"))
    };
    let mut findings: Vec<FindingBuilder> = Vec::new();
    if snapshot.is_insert_backpressure_active {
        findings.push(of("clickhouse-insert-backpressure", true));
    }
    if let Some(failed) = snapshot.failed_mutations.filter(|failed| *failed > 0) {
        findings.push(
            of(
                "clickhouse-failed-mutations",
                failed >= FAILED_MUTATIONS_FIX_COUNT,
            )
            .value("count", failed.to_string()),
        );
    }
    if let Some(most) = snapshot
        .most_parts
        .as_ref()
        .filter(|most| most.parts >= PARTS_WARN_LIMIT)
    {
        let named = |name: &str| {
            if name.is_empty() {
                "unknown".to_string()
            } else {
                name.to_string()
            }
        };
        findings.push(
            of("clickhouse-too-many-parts", most.parts >= PARTS_FIX_LIMIT)
                .value("partition", named(&most.partition))
                .value("table", named(&most.table))
                .value("parts", most.parts.to_string()),
        );
    }
    if let Some(replicas) = snapshot
        .replicas
        .as_ref()
        .filter(|replicas| replicas.read_only > 0)
    {
        let names = replicas.read_only_names.join(", ");
        let tables = if names.is_empty() {
            "…".to_string()
        } else if replicas.read_only > replicas.read_only_names.len() as u64 {
            format!("{names}, …")
        } else {
            names
        };
        let mut built = of("clickhouse-replicas-read-only", true)
            .value("tables", tables)
            .plural(
                "readOnly",
                catalogue.plural("clickhouseReadOnlyTables", replicas.read_only),
            );
        if replicas.session_expired > 0 {
            built = built.words(catalogue.sentence("clickhouseReadOnlySessionExpired"));
        }
        findings.push(built);
    }
    if snapshot.is_keeper_unreachable() {
        findings.push(of("clickhouse-keeper-unreachable", true));
    }
    if let Some(queue) = snapshot
        .distribution_queue
        .as_ref()
        .filter(|queue| queue.failing_files > 0)
    {
        findings.push(
            of("clickhouse-distribution-queue", false)
                .value(
                    "table",
                    queue.table.clone().unwrap_or_else(|| "unknown".to_string()),
                )
                .value("errors", queue.max_errors.to_string())
                .plural(
                    "files",
                    catalogue.plural("clickhouseQueuedFiles", queue.failing_files),
                ),
        );
    }
    // Telemetry kept past its retention: what retention should have freed (#12779).
    if let Some((retention, (materialize, drop))) = snapshot
        .retention
        .as_ref()
        .filter(|retention| retention.bytes > 0.0)
        .and_then(|retention| Some((retention, retention_commands(retention)?)))
    {
        let bytes = |bytes: f64| format_bytes(bytes.clamp(0.0, 9_007_199_254_740_991.0) as u64);
        findings.push(
            of(RETENTION_NOT_APPLIED, false)
                .value("bytes", bytes(retention.bytes))
                .value("tables", format_tables(retention, bytes))
                .value("drop", drop)
                .value("materialize", materialize)
                .guide_path(catalogue.guide("clickhouseRetention")),
        );
    }
    findings.into_iter().map(FindingBuilder::build).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: InstallKind = InstallKind::Kubernetes;

    fn found(snapshot: &ClickhouseHealthSnapshot) -> Vec<(String, InstallationHealthLevel)> {
        clickhouse_health_findings(snapshot, KIND)
            .into_iter()
            .map(|finding| {
                for text in [
                    Some(finding.sentence.as_str()),
                    finding.fix_sentence.as_deref(),
                ] {
                    assert!(
                        text.is_some_and(|text| !text.is_empty() && !text.contains("{{")),
                        "{finding:?}"
                    );
                }
                (finding.id, finding.level)
            })
            .collect()
    }

    #[test]
    fn a_healthy_clickhouse_has_nothing_to_say() {
        let healthy = ClickhouseHealthSnapshot {
            failed_mutations: Some(0),
            most_parts: Some(PartsOfPartition {
                table: "LogItemV3".to_string(),
                partition: "20261217".to_string(),
                parts: 149,
            }),
            replicas: Some(ClickhouseReplicas {
                tables: 12,
                ..ClickhouseReplicas::default()
            }),
            distribution_queue: Some(DistributionQueue::default()),
            keeper: Some(KeeperSessions {
                sessions: 1,
                ..KeeperSessions::default()
            }),
            ..ClickhouseHealthSnapshot::default()
        };
        assert!(found(&healthy).is_empty());
        // Unread says nothing: the check says what it could not read.
        assert!(found(&ClickhouseHealthSnapshot::default()).is_empty());
    }

    #[test]
    fn what_stops_telemetry_from_being_saved_is_said() {
        use InstallationHealthLevel::{Fix, Warn};
        let parts = |parts: u64| ClickhouseHealthSnapshot {
            most_parts: Some(PartsOfPartition {
                table: "LogItemV3".to_string(),
                partition: String::new(),
                parts,
            }),
            ..ClickhouseHealthSnapshot::default()
        };
        assert_eq!(
            found(&parts(150)),
            [("clickhouse-too-many-parts".to_string(), Warn)]
        );
        assert_eq!(
            found(&parts(250)),
            [("clickhouse-too-many-parts".to_string(), Fix)]
        );
        let broken = ClickhouseHealthSnapshot {
            is_insert_backpressure_active: true,
            failed_mutations: Some(5),
            replicas: Some(ClickhouseReplicas {
                tables: 9,
                read_only: 7,
                session_expired: 0,
                read_only_names: vec!["oneuptime.LogItemV3".to_string()],
            }),
            distribution_queue: Some(DistributionQueue {
                failing_files: 3,
                max_errors: 40,
                table: Some("SpanItemV3".to_string()),
            }),
            keeper: Some(KeeperSessions::default()),
            ..ClickhouseHealthSnapshot::default()
        };
        assert_eq!(
            found(&broken),
            [
                ("clickhouse-insert-backpressure".to_string(), Fix),
                ("clickhouse-failed-mutations".to_string(), Fix),
                ("clickhouse-replicas-read-only".to_string(), Fix),
                ("clickhouse-keeper-unreachable".to_string(), Fix),
                ("clickhouse-distribution-queue".to_string(), Warn),
            ]
        );
        let named = clickhouse_health_findings(&broken, KIND);
        assert!(named[2].sentence.contains("(oneuptime.LogItemV3, …)"));
        assert!(named[4].sentence.contains("SpanItemV3"));
        for id in CLICKHOUSE_HEALTH_FINDINGS {
            assert!(catalogue().findings.contains_key(id), "{id}");
        }

        // Its tables lost their session with Keeper, or Keeper refused ClickHouse.
        let expired = ClickhouseHealthSnapshot {
            replicas: Some(ClickhouseReplicas {
                tables: 1,
                read_only: 1,
                session_expired: 1,
                read_only_names: Vec::new(),
            }),
            keeper: Some(KeeperSessions {
                is_unreachable: true,
                ..KeeperSessions::default()
            }),
            failed_mutations: Some(1),
            ..ClickhouseHealthSnapshot::default()
        };
        let said = clickhouse_health_findings(&expired, KIND);
        assert_eq!(said[0].level, Warn);
        assert_eq!(
            said[1].words,
            catalogue().sentence("clickhouseReadOnlySessionExpired")
        );
        assert_eq!(said[2].id, "clickhouse-keeper-unreachable");
        assert!(is_keeper_error("Code: 999. DB::Exception: Session expired"));
        assert!(!is_keeper_error("Code: 60. DB::Exception: no table"));
        assert_eq!(table_name("a b"), None);
        assert_eq!(count(&Value::String("12".to_string())), 12);
        assert_eq!(count(&Value::Null), 0);
    }

    #[test]
    fn telemetry_kept_past_its_retention_is_worth_a_look_with_what_frees_it() {
        use crate::clickhouse_retention::RetentionBacklogTable;
        let backlog = RetentionBacklog {
            bytes: 202_000_000_000.0,
            tables: vec![RetentionBacklogTable {
                table: "LogItemV3Local".to_string(),
                bytes: 202_000_000_000.0,
                partitions: 6,
                oldest_partition_id: "20261112".to_string(),
                newest_partition_id: "20261117".to_string(),
            }],
            table_count: 2,
            database: "oneuptime".to_string(),
            cluster: "oneuptime".to_string(),
        };
        let snapshot = ClickhouseHealthSnapshot {
            retention: Some(backlog),
            ..ClickhouseHealthSnapshot::default()
        };
        assert_eq!(
            found(&snapshot),
            vec![(
                RETENTION_NOT_APPLIED.to_string(),
                InstallationHealthLevel::Warn
            )]
        );
        let said = clickhouse_health_findings(&snapshot, KIND);
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0].id, RETENTION_NOT_APPLIED);
        assert_eq!(said[0].level, InstallationHealthLevel::Warn);
        assert!(
            said[0].sentence.starts_with("ClickHouse still keeps 202"),
            "{}",
            said[0].sentence
        );
        assert!(said[0]
            .sentence
            .contains("in these tables and partitions: Log 202"));
        assert!(said[0].sentence.contains(", 2026-11-12 – 2026-11-17; …."));
        assert!(said[0].fix_sentence.as_deref().is_some_and(|fix| fix.contains(
            "ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112'"
        )));
        // Nothing past: nothing said.
        let none = RetentionBacklog {
            bytes: 0.0,
            tables: Vec::new(),
            table_count: 0,
            database: "oneuptime".to_string(),
            cluster: "oneuptime".to_string(),
        };
        assert!(found(&ClickhouseHealthSnapshot {
            retention: Some(none),
            ..ClickhouseHealthSnapshot::default()
        })
        .is_empty());
    }
}
