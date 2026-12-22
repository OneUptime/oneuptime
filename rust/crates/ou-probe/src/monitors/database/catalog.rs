//! The Database monitor's built-in catalog queries, as `DatabaseHealthQueries.ts` lists them:
//! per engine, the probe query whose failure alone takes the monitor offline, then the
//! queries of each metric group with the columns they turn into metrics. The SQL is the TS
//! probe's, word for word; that file's notes say how each statement was checked against a
//! live server, and why the gates below exist.

use crate::monitors::sql::SqlDatabaseType;

/// The groups a step may enable (`DatabaseMetricGroup`), in the order the TS probe lists
/// them (`DEFAULT_DATABASE_METRIC_GROUPS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MetricGroup {
    Connections,
    Activity,
    Throughput,
    Locks,
    Storage,
    Replication,
    Maintenance,
}

impl MetricGroup {
    /// Every group, in their order.
    pub(crate) const ALL: [MetricGroup; 7] = [
        MetricGroup::Connections,
        MetricGroup::Activity,
        MetricGroup::Throughput,
        MetricGroup::Locks,
        MetricGroup::Storage,
        MetricGroup::Replication,
        MetricGroup::Maintenance,
    ];

    /// The group's name on the wire.
    pub(crate) fn name(self) -> &'static str {
        match self {
            MetricGroup::Connections => "Connections",
            MetricGroup::Activity => "Activity",
            MetricGroup::Throughput => "Throughput",
            MetricGroup::Locks => "Locks",
            MetricGroup::Storage => "Storage",
            MetricGroup::Replication => "Replication",
            MetricGroup::Maintenance => "Maintenance",
        }
    }
}

/// The metrics the catalog reports (`MonitorMetricType`).
pub(crate) mod metric {
    pub(crate) const DATABASE_UPTIME_SECONDS: &str = "oneuptime.monitor.database.uptime.seconds";
    pub(crate) const DATABASE_CONNECTIONS_TOTAL: &str =
        "oneuptime.monitor.database.connections.total";
    pub(crate) const DATABASE_CONNECTIONS_ACTIVE: &str =
        "oneuptime.monitor.database.connections.active";
    pub(crate) const DATABASE_CONNECTIONS_MAX: &str = "oneuptime.monitor.database.connections.max";
    pub(crate) const DATABASE_CONNECTIONS_IDLE_IN_TRANSACTION: &str =
        "oneuptime.monitor.database.connections.idle.in.transaction";
    pub(crate) const DATABASE_CONNECTIONS_ABORTED_TOTAL: &str =
        "oneuptime.monitor.database.connections.aborted.total";
    pub(crate) const DATABASE_LONGEST_QUERY_SECONDS: &str =
        "oneuptime.monitor.database.query.longest.seconds";
    pub(crate) const DATABASE_LONGEST_TRANSACTION_SECONDS: &str =
        "oneuptime.monitor.database.transaction.longest.seconds";
    pub(crate) const DATABASE_OPEN_TRANSACTIONS: &str =
        "oneuptime.monitor.database.transaction.open.count";
    pub(crate) const DATABASE_SESSIONS_BLOCKED: &str =
        "oneuptime.monitor.database.sessions.blocked";
    pub(crate) const DATABASE_LOCKS_WAITING: &str = "oneuptime.monitor.database.locks.waiting";
    pub(crate) const DATABASE_DEADLOCKS_TOTAL: &str = "oneuptime.monitor.database.deadlocks.total";
    pub(crate) const DATABASE_TABLE_LOCKS_WAITED_TOTAL: &str =
        "oneuptime.monitor.database.table.locks.waited.total";
    pub(crate) const DATABASE_TRANSACTIONS_TOTAL: &str =
        "oneuptime.monitor.database.transactions.total";
    pub(crate) const DATABASE_QUERIES_TOTAL: &str = "oneuptime.monitor.database.queries.total";
    pub(crate) const DATABASE_SLOW_QUERIES_TOTAL: &str =
        "oneuptime.monitor.database.queries.slow.total";
    pub(crate) const DATABASE_DISK_READS_TOTAL: &str =
        "oneuptime.monitor.database.disk.reads.total";
    pub(crate) const DATABASE_DISK_WRITES_TOTAL: &str =
        "oneuptime.monitor.database.disk.writes.total";
    pub(crate) const DATABASE_IO_READ_TIME_MS: &str = "oneuptime.monitor.database.io.read.time.ms";
    pub(crate) const DATABASE_IO_WRITE_TIME_MS: &str =
        "oneuptime.monitor.database.io.write.time.ms";
    pub(crate) const DATABASE_PAGE_LIFE_EXPECTANCY_SECONDS: &str =
        "oneuptime.monitor.database.page.life.expectancy.seconds";
    pub(crate) const DATABASE_MEMORY_GRANTS_PENDING: &str =
        "oneuptime.monitor.database.memory.grants.pending";
    pub(crate) const DATABASE_SIZE_BYTES: &str = "oneuptime.monitor.database.size.bytes";
    pub(crate) const DATABASE_TEMP_BYTES_TOTAL: &str =
        "oneuptime.monitor.database.temp.bytes.total";
    pub(crate) const DATABASE_TEMP_DISK_TABLES_TOTAL: &str =
        "oneuptime.monitor.database.temp.disk.tables.total";
    pub(crate) const DATABASE_LOG_SPACE_USED_PERCENT: &str =
        "oneuptime.monitor.database.log.space.used.percent";
    pub(crate) const DATABASE_TEMP_DB_FREE_BYTES: &str =
        "oneuptime.monitor.database.tempdb.free.bytes";
    pub(crate) const DATABASE_REPLICA_COUNT: &str = "oneuptime.monitor.database.replica.count";
    pub(crate) const DATABASE_REPLICATION_LAG_SECONDS: &str =
        "oneuptime.monitor.database.replication.lag.seconds";
    pub(crate) const DATABASE_REPLICATION_LAG_BYTES: &str =
        "oneuptime.monitor.database.replication.lag.bytes";
    pub(crate) const DATABASE_IS_IN_RECOVERY: &str = "oneuptime.monitor.database.is.in.recovery";
    pub(crate) const DATABASE_REPLICATION_SLOTS_INACTIVE: &str =
        "oneuptime.monitor.database.replication.slots.inactive";
    pub(crate) const DATABASE_TRANSACTION_ID_USED_PERCENT: &str =
        "oneuptime.monitor.database.transaction.id.used.percent";
    pub(crate) const DATABASE_DEAD_TUPLES: &str = "oneuptime.monitor.database.dead.tuples";
    pub(crate) const DATABASE_TABLES_NEVER_AUTOVACUUMED: &str =
        "oneuptime.monitor.database.tables.never.autovacuumed";
    pub(crate) const DATABASE_CHECKPOINTS_REQUESTED_TOTAL: &str =
        "oneuptime.monitor.database.checkpoints.requested.total";
    pub(crate) const DATABASE_CHECKPOINTS_TIMED_TOTAL: &str =
        "oneuptime.monitor.database.checkpoints.timed.total";
    pub(crate) const DATABASE_CONNECTIONS_USED_PERCENT: &str =
        "oneuptime.monitor.database.connections.used.percent";
    pub(crate) const DATABASE_CACHE_HIT_PERCENT: &str =
        "oneuptime.monitor.database.cache.hit.percent";
    pub(crate) const DATABASE_ROLLBACK_PERCENT: &str =
        "oneuptime.monitor.database.rollback.percent";
    pub(crate) const DATABASE_METRIC_GROUPS_FAILED: &str =
        "oneuptime.monitor.database.metric.groups.failed";
}

/// How a returned column becomes a metric (`DatabaseQueryColumnMapping`). The column is
/// matched without regard to case.
#[derive(Debug)]
pub(crate) struct ColumnMapping {
    pub(crate) column: &'static str,
    pub(crate) metric: &'static str,
    /// What the value is multiplied by, where the engine's unit is not the metric's.
    pub(crate) multiplier: Option<f64>,
}

/// A catalog query (`DatabaseHealthQuery`).
#[derive(Debug)]
pub(crate) struct HealthQuery {
    /// Named in the logs.
    pub(crate) id: &'static str,
    pub(crate) group: MetricGroup,
    pub(crate) sql: &'static str,
    pub(crate) column_mappings: &'static [ColumnMapping],
    /// PostgreSQL: the query reads other sessions' rows, which a role without `pg_monitor`
    /// silently does not see, so it runs only for a role the probe query found has them.
    pub(crate) requires_postgres_stats_access: bool,
    /// The grant that fixes a permission failure, shown to the operator.
    pub(crate) remediation: Option<&'static str>,
    /// SQL Server: the grant to show instead on an Azure SQL Database.
    pub(crate) remediation_on_azure_sql_database: Option<&'static str>,
    /// SQL Server: the editions (`SERVERPROPERTY('EngineEdition')`) without the query's view,
    /// where it is skipped.
    pub(crate) skip_on_sql_server_engine_editions: &'static [f64],
    /// The server versions (PostgreSQL's `server_version_num`) the query runs on.
    pub(crate) min_server_version_num: Option<f64>,
    pub(crate) max_server_version_num: Option<f64>,
    /// PostgreSQL: run only on a standby (`true`) or only on a primary (`false`).
    pub(crate) run_only_when_in_recovery: Option<bool>,
}

/// What a query sets nothing for.
pub(super) const QUERY: HealthQuery = HealthQuery {
    id: "",
    group: MetricGroup::Connections,
    sql: "",
    column_mappings: &[],
    requires_postgres_stats_access: false,
    remediation: None,
    remediation_on_azure_sql_database: None,
    skip_on_sql_server_engine_editions: &[],
    min_server_version_num: None,
    max_server_version_num: None,
    run_only_when_in_recovery: None,
};

const PG_MONITOR_GRANT: &str = r"GRANT pg_monitor TO <monitoring_user>;";
const SQL_SERVER_MONITORING_REMEDIATION: &str =
    r"GRANT VIEW SERVER STATE TO [<monitoring_login>]; -- run in master";
const AZURE_SQL_DATABASE_MONITORING_REMEDIATION: &str = r"-- In the monitored database:
GRANT VIEW DATABASE STATE TO [<monitoring_user>];
-- Basic, S0, S1, elastic pools, or if that is not enough: in master, for the login:
ALTER SERVER ROLE ##MS_ServerStateReader## ADD MEMBER [<monitoring_login>];";

/// The engine's catalog (`getDatabaseHealthQueries`).
pub(crate) fn health_queries(engine: SqlDatabaseType) -> &'static [HealthQuery] {
    match engine {
        SqlDatabaseType::PostgreSql => POSTGRES_QUERIES,
        SqlDatabaseType::MySql => MYSQL_QUERIES,
        SqlDatabaseType::MicrosoftSqlServer => SQL_SERVER_QUERIES,
    }
}

/// The statement that proves the database answers and times the check (`getProbeQuery`).
pub(crate) fn probe_query(engine: SqlDatabaseType) -> &'static str {
    match engine {
        SqlDatabaseType::PostgreSql => {
            r"SELECT current_setting('server_version_num')::int AS server_version_num, pg_is_in_recovery() AS is_in_recovery, version() AS engine_version, (pg_has_role(current_user,'pg_monitor','member') OR pg_has_role(current_user,'pg_read_all_stats','member') OR COALESCE((SELECT rolsuper FROM pg_roles WHERE rolname = current_user), false)) AS has_stats_access"
        }
        SqlDatabaseType::MySql => r"SELECT VERSION() AS engine_version",
        SqlDatabaseType::MicrosoftSqlServer => {
            r"SELECT CAST(SERVERPROPERTY('ProductVersion') AS NVARCHAR(128)) AS engine_version, CAST(SERVERPROPERTY('EngineEdition') AS INT) AS engine_edition"
        }
    }
}

static POSTGRES_QUERIES: &[HealthQuery] = &[
    HealthQuery {
        id: "pg-connections",
        group: MetricGroup::Connections,
        sql: r"SELECT
  (SELECT count(*) FROM pg_stat_activity WHERE backend_type = 'client backend')::bigint AS connections_total,
  (SELECT count(*) FROM pg_stat_activity WHERE state = 'active')::bigint AS connections_active,
  (SELECT count(*) FROM pg_stat_activity WHERE state = 'idle in transaction')::bigint AS connections_idle_in_transaction,
  (SELECT setting::bigint FROM pg_settings WHERE name = 'max_connections') AS connections_max,
  EXTRACT(EPOCH FROM (now() - pg_postmaster_start_time()))::float8 AS uptime_seconds",
        column_mappings: &[
            ColumnMapping {
                column: "connections_total",
                metric: metric::DATABASE_CONNECTIONS_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "connections_active",
                metric: metric::DATABASE_CONNECTIONS_ACTIVE,
                multiplier: None,
            },
            ColumnMapping {
                column: "connections_idle_in_transaction",
                metric: metric::DATABASE_CONNECTIONS_IDLE_IN_TRANSACTION,
                multiplier: None,
            },
            ColumnMapping {
                column: "connections_max",
                metric: metric::DATABASE_CONNECTIONS_MAX,
                multiplier: None,
            },
            ColumnMapping {
                column: "uptime_seconds",
                metric: metric::DATABASE_UPTIME_SECONDS,
                multiplier: None,
            },
        ],
        requires_postgres_stats_access: true,
        remediation: Some(
            r"GRANT pg_monitor TO <monitoring_user>; -- without it pg_stat_activity shows only this session and connection counts read as 1",
        ),
        ..QUERY
    },
    HealthQuery {
        id: "pg-activity-age",
        group: MetricGroup::Activity,
        sql: r"SELECT
  COALESCE(EXTRACT(EPOCH FROM max(now() - query_start) FILTER (WHERE state = 'active')), 0)::float8 AS longest_query_seconds,
  COALESCE(EXTRACT(EPOCH FROM max(now() - xact_start)), 0)::float8 AS longest_transaction_seconds
FROM pg_stat_activity
WHERE backend_type = 'client backend' AND pid <> pg_backend_pid()",
        column_mappings: &[
            ColumnMapping {
                column: "longest_query_seconds",
                metric: metric::DATABASE_LONGEST_QUERY_SECONDS,
                multiplier: None,
            },
            ColumnMapping {
                column: "longest_transaction_seconds",
                metric: metric::DATABASE_LONGEST_TRANSACTION_SECONDS,
                multiplier: None,
            },
        ],
        requires_postgres_stats_access: true,
        remediation: Some(PG_MONITOR_GRANT),
        ..QUERY
    },
    HealthQuery {
        id: "pg-database-stats",
        group: MetricGroup::Throughput,
        sql: r"SELECT
  xact_commit::bigint,
  xact_rollback::bigint,
  blks_read::bigint,
  blks_hit::bigint,
  blk_read_time::float8,
  blk_write_time::float8
FROM pg_stat_database WHERE datname = current_database()",
        column_mappings: &[
            ColumnMapping {
                column: "blks_read",
                metric: metric::DATABASE_DISK_READS_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "blk_read_time",
                metric: metric::DATABASE_IO_READ_TIME_MS,
                multiplier: None,
            },
            ColumnMapping {
                column: "blk_write_time",
                metric: metric::DATABASE_IO_WRITE_TIME_MS,
                multiplier: None,
            },
        ],
        ..QUERY
    },
    HealthQuery {
        id: "pg-storage",
        group: MetricGroup::Storage,
        sql: r"SELECT
  pg_database_size(current_database())::bigint AS database_size_bytes,
  (SELECT temp_bytes FROM pg_stat_database WHERE datname = current_database())::bigint AS temp_bytes",
        column_mappings: &[
            ColumnMapping {
                column: "database_size_bytes",
                metric: metric::DATABASE_SIZE_BYTES,
                multiplier: None,
            },
            ColumnMapping {
                column: "temp_bytes",
                metric: metric::DATABASE_TEMP_BYTES_TOTAL,
                multiplier: None,
            },
        ],
        ..QUERY
    },
    HealthQuery {
        id: "pg-locks",
        group: MetricGroup::Locks,
        sql: r"SELECT
  (SELECT count(*) FROM pg_locks WHERE NOT granted)::bigint AS locks_waiting,
  (SELECT count(*) FROM pg_stat_activity WHERE cardinality(pg_blocking_pids(pid)) > 0)::bigint AS blocked_sessions,
  (SELECT deadlocks FROM pg_stat_database WHERE datname = current_database())::bigint AS deadlocks_total",
        column_mappings: &[
            ColumnMapping {
                column: "locks_waiting",
                metric: metric::DATABASE_LOCKS_WAITING,
                multiplier: None,
            },
            ColumnMapping {
                column: "blocked_sessions",
                metric: metric::DATABASE_SESSIONS_BLOCKED,
                multiplier: None,
            },
            ColumnMapping {
                column: "deadlocks_total",
                metric: metric::DATABASE_DEADLOCKS_TOTAL,
                multiplier: None,
            },
        ],
        requires_postgres_stats_access: true,
        remediation: Some(PG_MONITOR_GRANT),
        ..QUERY
    },
    HealthQuery {
        id: "pg-replication-primary",
        group: MetricGroup::Replication,
        sql: r"SELECT
  count(*)::bigint AS replica_count,
  COALESCE(max(pg_wal_lsn_diff(sent_lsn, replay_lsn)), 0)::float8 AS replication_lag_bytes,
  COALESCE(max(EXTRACT(EPOCH FROM replay_lag)), 0)::float8 AS replication_lag_seconds
FROM pg_stat_replication",
        column_mappings: &[
            ColumnMapping {
                column: "replica_count",
                metric: metric::DATABASE_REPLICA_COUNT,
                multiplier: None,
            },
            ColumnMapping {
                column: "replication_lag_bytes",
                metric: metric::DATABASE_REPLICATION_LAG_BYTES,
                multiplier: None,
            },
            ColumnMapping {
                column: "replication_lag_seconds",
                metric: metric::DATABASE_REPLICATION_LAG_SECONDS,
                multiplier: None,
            },
        ],
        remediation: Some(PG_MONITOR_GRANT),
        run_only_when_in_recovery: Some(false),
        ..QUERY
    },
    HealthQuery {
        id: "pg-replication-standby",
        group: MetricGroup::Replication,
        sql: r"SELECT
  1::bigint AS is_in_recovery,
  COALESCE(EXTRACT(EPOCH FROM now() - pg_last_xact_replay_timestamp()), 0)::float8 AS replication_lag_seconds",
        column_mappings: &[
            ColumnMapping {
                column: "is_in_recovery",
                metric: metric::DATABASE_IS_IN_RECOVERY,
                multiplier: None,
            },
            ColumnMapping {
                column: "replication_lag_seconds",
                metric: metric::DATABASE_REPLICATION_LAG_SECONDS,
                multiplier: None,
            },
        ],
        run_only_when_in_recovery: Some(true),
        ..QUERY
    },
    HealthQuery {
        id: "pg-replication-slots",
        group: MetricGroup::Replication,
        sql: r"SELECT count(*) FILTER (WHERE NOT active)::bigint AS inactive_slots
FROM pg_replication_slots",
        column_mappings: &[ColumnMapping {
            column: "inactive_slots",
            metric: metric::DATABASE_REPLICATION_SLOTS_INACTIVE,
            multiplier: None,
        }],
        remediation: Some(PG_MONITOR_GRANT),
        ..QUERY
    },
    HealthQuery {
        id: "pg-wraparound",
        group: MetricGroup::Maintenance,
        sql: r"SELECT (max(age(datfrozenxid))::float8 / 2147483648.0 * 100.0)::float8 AS transaction_id_used_percent
FROM pg_database",
        column_mappings: &[ColumnMapping {
            column: "transaction_id_used_percent",
            metric: metric::DATABASE_TRANSACTION_ID_USED_PERCENT,
            multiplier: None,
        }],
        ..QUERY
    },
    HealthQuery {
        id: "pg-vacuum",
        group: MetricGroup::Maintenance,
        sql: r"SELECT
  COALESCE(sum(n_dead_tup), 0)::bigint AS dead_tuples,
  count(*) FILTER (WHERE last_autovacuum IS NULL AND n_dead_tup > 0)::bigint AS tables_never_autovacuumed
FROM pg_stat_user_tables",
        column_mappings: &[
            ColumnMapping {
                column: "dead_tuples",
                metric: metric::DATABASE_DEAD_TUPLES,
                multiplier: None,
            },
            ColumnMapping {
                column: "tables_never_autovacuumed",
                metric: metric::DATABASE_TABLES_NEVER_AUTOVACUUMED,
                multiplier: None,
            },
        ],
        ..QUERY
    },
    HealthQuery {
        id: "pg-checkpoints-legacy",
        group: MetricGroup::Maintenance,
        sql: r"SELECT checkpoints_timed::bigint, checkpoints_req::bigint FROM pg_stat_bgwriter",
        column_mappings: &[
            ColumnMapping {
                column: "checkpoints_timed",
                metric: metric::DATABASE_CHECKPOINTS_TIMED_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "checkpoints_req",
                metric: metric::DATABASE_CHECKPOINTS_REQUESTED_TOTAL,
                multiplier: None,
            },
        ],
        max_server_version_num: Some(169999.0),
        ..QUERY
    },
    HealthQuery {
        id: "pg-checkpoints-modern",
        group: MetricGroup::Maintenance,
        sql: r"SELECT num_timed::bigint AS checkpoints_timed, num_requested::bigint AS checkpoints_req FROM pg_stat_checkpointer",
        column_mappings: &[
            ColumnMapping {
                column: "checkpoints_timed",
                metric: metric::DATABASE_CHECKPOINTS_TIMED_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "checkpoints_req",
                metric: metric::DATABASE_CHECKPOINTS_REQUESTED_TOTAL,
                multiplier: None,
            },
        ],
        min_server_version_num: Some(170000.0),
        ..QUERY
    },
];

static MYSQL_QUERIES: &[HealthQuery] = &[
    HealthQuery {
        id: "mysql-status",
        group: MetricGroup::Connections,
        sql: r"SELECT
  MAX(IF(VARIABLE_NAME='Threads_connected',VARIABLE_VALUE,NULL)) AS connections_total,
  MAX(IF(VARIABLE_NAME='Threads_running',VARIABLE_VALUE,NULL)) AS connections_active,
  MAX(IF(VARIABLE_NAME='Aborted_connects',VARIABLE_VALUE,NULL)) AS aborted_connects,
  MAX(IF(VARIABLE_NAME='Uptime',VARIABLE_VALUE,NULL)) AS uptime_seconds
FROM performance_schema.global_status",
        column_mappings: &[
            ColumnMapping {
                column: "connections_total",
                metric: metric::DATABASE_CONNECTIONS_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "connections_active",
                metric: metric::DATABASE_CONNECTIONS_ACTIVE,
                multiplier: None,
            },
            ColumnMapping {
                column: "aborted_connects",
                metric: metric::DATABASE_CONNECTIONS_ABORTED_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "uptime_seconds",
                metric: metric::DATABASE_UPTIME_SECONDS,
                multiplier: None,
            },
        ],
        remediation: Some(
            r"performance_schema must be enabled (performance_schema = ON in my.cnf)",
        ),
        ..QUERY
    },
    HealthQuery {
        id: "mysql-max-connections",
        group: MetricGroup::Connections,
        sql: r"SELECT VARIABLE_VALUE AS connections_max
FROM performance_schema.global_variables WHERE VARIABLE_NAME='max_connections'",
        column_mappings: &[ColumnMapping {
            column: "connections_max",
            metric: metric::DATABASE_CONNECTIONS_MAX,
            multiplier: None,
        }],
        ..QUERY
    },
    HealthQuery {
        id: "mysql-throughput",
        group: MetricGroup::Throughput,
        sql: r"SELECT
  MAX(IF(VARIABLE_NAME='Queries',VARIABLE_VALUE,NULL)) AS queries_total,
  MAX(IF(VARIABLE_NAME='Slow_queries',VARIABLE_VALUE,NULL)) AS slow_queries_total,
  MAX(IF(VARIABLE_NAME='Innodb_buffer_pool_read_requests',VARIABLE_VALUE,NULL)) AS bp_read_requests,
  MAX(IF(VARIABLE_NAME='Innodb_buffer_pool_reads',VARIABLE_VALUE,NULL)) AS bp_disk_reads,
  MAX(IF(VARIABLE_NAME='Innodb_data_reads',VARIABLE_VALUE,NULL)) AS disk_reads_total,
  MAX(IF(VARIABLE_NAME='Innodb_data_writes',VARIABLE_VALUE,NULL)) AS disk_writes_total
FROM performance_schema.global_status",
        column_mappings: &[
            ColumnMapping {
                column: "queries_total",
                metric: metric::DATABASE_QUERIES_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "slow_queries_total",
                metric: metric::DATABASE_SLOW_QUERIES_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "disk_reads_total",
                metric: metric::DATABASE_DISK_READS_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "disk_writes_total",
                metric: metric::DATABASE_DISK_WRITES_TOTAL,
                multiplier: None,
            },
        ],
        ..QUERY
    },
    HealthQuery {
        id: "mysql-locks",
        group: MetricGroup::Locks,
        sql: r"SELECT
  MAX(IF(VARIABLE_NAME='Innodb_row_lock_current_waits',VARIABLE_VALUE,NULL)) AS locks_waiting,
  MAX(IF(VARIABLE_NAME='Table_locks_waited',VARIABLE_VALUE,NULL)) AS table_locks_waited_total
FROM performance_schema.global_status",
        column_mappings: &[
            ColumnMapping {
                column: "locks_waiting",
                metric: metric::DATABASE_LOCKS_WAITING,
                multiplier: None,
            },
            ColumnMapping {
                column: "table_locks_waited_total",
                metric: metric::DATABASE_TABLE_LOCKS_WAITED_TOTAL,
                multiplier: None,
            },
        ],
        ..QUERY
    },
    HealthQuery {
        id: "mysql-blocked",
        group: MetricGroup::Locks,
        sql: r"SELECT COUNT(*) AS blocked_sessions FROM performance_schema.data_lock_waits",
        column_mappings: &[ColumnMapping {
            column: "blocked_sessions",
            metric: metric::DATABASE_SESSIONS_BLOCKED,
            multiplier: None,
        }],
        remediation: Some(
            r"performance_schema must be enabled, and the monitoring user needs SELECT on performance_schema.*",
        ),
        ..QUERY
    },
    HealthQuery {
        id: "mysql-transactions",
        group: MetricGroup::Activity,
        sql: r"SELECT
  COUNT(*) AS open_transactions,
  COALESCE(MAX(TIMESTAMPDIFF(SECOND, trx_started, NOW())), 0) AS longest_transaction_seconds,
  COALESCE(MAX(TIMESTAMPDIFF(SECOND, trx_started, NOW())), 0) AS longest_query_seconds
FROM information_schema.INNODB_TRX",
        column_mappings: &[
            ColumnMapping {
                column: "open_transactions",
                metric: metric::DATABASE_OPEN_TRANSACTIONS,
                multiplier: None,
            },
            ColumnMapping {
                column: "longest_transaction_seconds",
                metric: metric::DATABASE_LONGEST_TRANSACTION_SECONDS,
                multiplier: None,
            },
            ColumnMapping {
                column: "longest_query_seconds",
                metric: metric::DATABASE_LONGEST_QUERY_SECONDS,
                multiplier: None,
            },
        ],
        remediation: Some(r"GRANT PROCESS ON *.* TO '<monitoring_user>'@'%';"),
        ..QUERY
    },
    HealthQuery {
        id: "mysql-replication",
        group: MetricGroup::Replication,
        sql: r"SHOW REPLICA STATUS",
        column_mappings: &[ColumnMapping {
            column: "Seconds_Behind_Source",
            metric: metric::DATABASE_REPLICATION_LAG_SECONDS,
            multiplier: None,
        }],
        remediation: Some(r"GRANT REPLICATION CLIENT ON *.* TO '<monitoring_user>'@'%';"),
        ..QUERY
    },
    HealthQuery {
        id: "mysql-storage",
        group: MetricGroup::Storage,
        sql: r"SELECT
  (SELECT COALESCE(SUM(data_length + index_length), 0)
     FROM information_schema.TABLES
    WHERE table_schema = DATABASE()) AS database_size_bytes,
  (SELECT VARIABLE_VALUE FROM performance_schema.global_status
    WHERE VARIABLE_NAME = 'Created_tmp_disk_tables') AS temp_disk_tables_total",
        column_mappings: &[
            ColumnMapping {
                column: "database_size_bytes",
                metric: metric::DATABASE_SIZE_BYTES,
                multiplier: None,
            },
            ColumnMapping {
                column: "temp_disk_tables_total",
                metric: metric::DATABASE_TEMP_DISK_TABLES_TOTAL,
                multiplier: None,
            },
        ],
        ..QUERY
    },
];

static SQL_SERVER_QUERIES: &[HealthQuery] = &[
    HealthQuery {
        id: "mssql-sessions",
        group: MetricGroup::Connections,
        sql: r"SELECT
 (SELECT COUNT(*) FROM sys.dm_exec_sessions WHERE is_user_process = 1) AS connections_total,
 (SELECT COUNT(*) FROM sys.dm_exec_requests r
    JOIN sys.dm_exec_sessions s ON r.session_id = s.session_id
   WHERE s.is_user_process = 1 AND r.session_id <> @@SPID) AS connections_active,
 (SELECT DATEDIFF(SECOND, sqlserver_start_time, GETDATE()) FROM sys.dm_os_sys_info) AS uptime_seconds",
        column_mappings: &[
            ColumnMapping {
                column: "connections_total",
                metric: metric::DATABASE_CONNECTIONS_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "connections_active",
                metric: metric::DATABASE_CONNECTIONS_ACTIVE,
                multiplier: None,
            },
            ColumnMapping {
                column: "uptime_seconds",
                metric: metric::DATABASE_UPTIME_SECONDS,
                multiplier: None,
            },
        ],
        remediation: Some(SQL_SERVER_MONITORING_REMEDIATION),
        remediation_on_azure_sql_database: Some(AZURE_SQL_DATABASE_MONITORING_REMEDIATION),
        ..QUERY
    },
    HealthQuery {
        id: "mssql-activity",
        group: MetricGroup::Activity,
        sql: r"SELECT
 (SELECT ISNULL(MAX(DATEDIFF(SECOND, r.start_time, GETDATE())), 0)
    FROM sys.dm_exec_requests r
    JOIN sys.dm_exec_sessions s ON r.session_id = s.session_id
   WHERE s.is_user_process = 1 AND r.session_id <> @@SPID) AS longest_query_seconds,
 (SELECT ISNULL(MAX(DATEDIFF(SECOND, t.transaction_begin_time, GETDATE())), 0)
    FROM sys.dm_tran_active_transactions t
    JOIN sys.dm_tran_session_transactions st ON t.transaction_id = st.transaction_id) AS longest_transaction_seconds",
        column_mappings: &[
            ColumnMapping {
                column: "longest_query_seconds",
                metric: metric::DATABASE_LONGEST_QUERY_SECONDS,
                multiplier: None,
            },
            ColumnMapping {
                column: "longest_transaction_seconds",
                metric: metric::DATABASE_LONGEST_TRANSACTION_SECONDS,
                multiplier: None,
            },
        ],
        remediation: Some(SQL_SERVER_MONITORING_REMEDIATION),
        remediation_on_azure_sql_database: Some(AZURE_SQL_DATABASE_MONITORING_REMEDIATION),
        ..QUERY
    },
    HealthQuery {
        id: "mssql-perf-counters",
        group: MetricGroup::Throughput,
        sql: r"SELECT
 MAX(CASE WHEN RTRIM(counter_name)='Page life expectancy' THEN cntr_value END) AS page_life_expectancy,
 MAX(CASE WHEN RTRIM(counter_name)='Batch Requests/sec' THEN cntr_value END) AS queries_total,
 MAX(CASE WHEN RTRIM(counter_name)='Buffer cache hit ratio' THEN cntr_value END) AS buffer_cache_hit_ratio_raw,
 MAX(CASE WHEN RTRIM(counter_name)='Buffer cache hit ratio base' THEN cntr_value END) AS buffer_cache_hit_ratio_base,
 MAX(CASE WHEN RTRIM(counter_name)='Transactions/sec' AND RTRIM(instance_name)='_Total' THEN cntr_value END) AS transactions_total,
 MAX(CASE WHEN RTRIM(counter_name)='Memory Grants Pending' THEN cntr_value END) AS memory_grants_pending
FROM sys.dm_os_performance_counters",
        column_mappings: &[
            ColumnMapping {
                column: "page_life_expectancy",
                metric: metric::DATABASE_PAGE_LIFE_EXPECTANCY_SECONDS,
                multiplier: None,
            },
            ColumnMapping {
                column: "queries_total",
                metric: metric::DATABASE_QUERIES_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "transactions_total",
                metric: metric::DATABASE_TRANSACTIONS_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "memory_grants_pending",
                metric: metric::DATABASE_MEMORY_GRANTS_PENDING,
                multiplier: None,
            },
        ],
        remediation: Some(SQL_SERVER_MONITORING_REMEDIATION),
        remediation_on_azure_sql_database: Some(AZURE_SQL_DATABASE_MONITORING_REMEDIATION),
        ..QUERY
    },
    HealthQuery {
        id: "mssql-blocking",
        group: MetricGroup::Locks,
        sql: r"SELECT
 (SELECT COUNT(*) FROM sys.dm_exec_requests WHERE blocking_session_id <> 0) AS blocked_sessions,
 (SELECT COUNT(*) FROM sys.dm_os_waiting_tasks WHERE blocking_session_id IS NOT NULL) AS locks_waiting,
 (SELECT MAX(CASE WHEN RTRIM(counter_name)='Number of Deadlocks/sec' AND RTRIM(instance_name)='_Total' THEN cntr_value END)
    FROM sys.dm_os_performance_counters) AS deadlocks_total",
        column_mappings: &[
            ColumnMapping {
                column: "blocked_sessions",
                metric: metric::DATABASE_SESSIONS_BLOCKED,
                multiplier: None,
            },
            ColumnMapping {
                column: "locks_waiting",
                metric: metric::DATABASE_LOCKS_WAITING,
                multiplier: None,
            },
            ColumnMapping {
                column: "deadlocks_total",
                metric: metric::DATABASE_DEADLOCKS_TOTAL,
                multiplier: None,
            },
        ],
        remediation: Some(SQL_SERVER_MONITORING_REMEDIATION),
        remediation_on_azure_sql_database: Some(AZURE_SQL_DATABASE_MONITORING_REMEDIATION),
        ..QUERY
    },
    HealthQuery {
        id: "mssql-io",
        group: MetricGroup::Throughput,
        sql: r"SELECT
 SUM(io_stall_read_ms) AS io_read_time_ms,
 SUM(io_stall_write_ms) AS io_write_time_ms,
 SUM(num_of_reads) AS disk_reads_total,
 SUM(num_of_writes) AS disk_writes_total
FROM sys.dm_io_virtual_file_stats(NULL, NULL)",
        column_mappings: &[
            ColumnMapping {
                column: "io_read_time_ms",
                metric: metric::DATABASE_IO_READ_TIME_MS,
                multiplier: None,
            },
            ColumnMapping {
                column: "io_write_time_ms",
                metric: metric::DATABASE_IO_WRITE_TIME_MS,
                multiplier: None,
            },
            ColumnMapping {
                column: "disk_reads_total",
                metric: metric::DATABASE_DISK_READS_TOTAL,
                multiplier: None,
            },
            ColumnMapping {
                column: "disk_writes_total",
                metric: metric::DATABASE_DISK_WRITES_TOTAL,
                multiplier: None,
            },
        ],
        remediation: Some(SQL_SERVER_MONITORING_REMEDIATION),
        remediation_on_azure_sql_database: Some(AZURE_SQL_DATABASE_MONITORING_REMEDIATION),
        ..QUERY
    },
    HealthQuery {
        id: "mssql-storage-size",
        group: MetricGroup::Storage,
        sql: r"SELECT SUM(CAST(size AS BIGINT)) * 8 * 1024 AS database_size_bytes FROM sys.database_files",
        column_mappings: &[ColumnMapping {
            column: "database_size_bytes",
            metric: metric::DATABASE_SIZE_BYTES,
            multiplier: None,
        }],
        ..QUERY
    },
    HealthQuery {
        id: "mssql-storage-log",
        group: MetricGroup::Storage,
        sql: r"SELECT TOP 1 used_log_space_in_percent AS log_space_used_percent FROM sys.dm_db_log_space_usage",
        column_mappings: &[ColumnMapping {
            column: "log_space_used_percent",
            metric: metric::DATABASE_LOG_SPACE_USED_PERCENT,
            multiplier: None,
        }],
        remediation: Some(SQL_SERVER_MONITORING_REMEDIATION),
        remediation_on_azure_sql_database: Some(AZURE_SQL_DATABASE_MONITORING_REMEDIATION),
        ..QUERY
    },
    HealthQuery {
        id: "mssql-storage-tempdb",
        group: MetricGroup::Storage,
        sql: r"SELECT SUM(unallocated_extent_page_count) * 8 * 1024 AS tempdb_free_bytes FROM tempdb.sys.dm_db_file_space_usage",
        column_mappings: &[ColumnMapping {
            column: "tempdb_free_bytes",
            metric: metric::DATABASE_TEMP_DB_FREE_BYTES,
            multiplier: None,
        }],
        remediation: Some(SQL_SERVER_MONITORING_REMEDIATION),
        remediation_on_azure_sql_database: Some(AZURE_SQL_DATABASE_MONITORING_REMEDIATION),
        ..QUERY
    },
    HealthQuery {
        id: "mssql-replication",
        group: MetricGroup::Replication,
        sql: r"SELECT
 COUNT(*) AS replica_count,
 ISNULL(MAX(log_send_queue_size), 0) AS log_send_queue_kb,
 ISNULL(MAX(redo_queue_size), 0) AS redo_queue_kb
FROM sys.dm_hadr_database_replica_states",
        column_mappings: &[
            ColumnMapping {
                column: "replica_count",
                metric: metric::DATABASE_REPLICA_COUNT,
                multiplier: None,
            },
            ColumnMapping {
                column: "log_send_queue_kb",
                metric: metric::DATABASE_REPLICATION_LAG_BYTES,
                multiplier: Some(1024.0),
            },
        ],
        remediation: Some(SQL_SERVER_MONITORING_REMEDIATION),
        skip_on_sql_server_engine_editions: &[5.0],
        ..QUERY
    },
];
