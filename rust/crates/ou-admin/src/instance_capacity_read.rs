//! What the capacity checks read, for OneUptime Health > Capacity (#14868,
//! Node's `readInstanceCapacityFacts`, `readLatestCapacityLogs` and
//! `readInstanceCapacityTrends`), and the answer of
//! `GET /api/admin/health/capacity` made from it
//! ([`read_capacity_answer`]).
//!
//! Each part is read on its own, within ten seconds: one that fails or
//! takes longer is read as could-not-be-read, its check Unknown, and the
//! others still are. The page only reads, so it takes the facts without the
//! instance health log when that cannot be read: the hysteresis of a value
//! between its two lines is all it loses.
//!
//! What this release does not read, which the Node release did: a Queue
//! Valkey (its jobs are in PostgreSQL), whether the
//! telemetry writers turned inserts away (each counts its own refusals, at
//! `/metrics/telemetry-writer-shed-rate`), and the critical queues a critical
//! worker itself takes (those an app leaves to critical workers are read).
//! Behind PgBouncer (`DATABASE_POOLER=pgbouncer` or `DATABASE_HOST=pgbouncer`),
//! PgBouncer's pools are read from its `"pgbouncer"` console database over the
//! Simple Query protocol (`crate::pgbouncer_pools`).
//! ClickHouse's disks are forecast from their partitions first
//! (`crate::clickhouse_growth`), and from hourly samples otherwise.

use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::ClickHouseClient;
use serde::Deserialize;
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::clickhouse_growth::{
    disk_outlooks, read_clickhouse_disk_forecast_reads, ClickhouseDiskForecastInput,
};
use crate::instance_capacity::{
    answer, clickhouse_disk_scope, CapacityAnswer, CapacityCheck, CapacityFacts, CapacityValkey,
    ClickhouseDiskReading, ClickhouseDiskSettings, NearLimitBefore, PostgresDiskReading,
    PostgresReading, ProbeReading, QueueJobsRunBy, QueueReading, TrendPoint, ValkeyReading,
    CAPACITY_QUEUES, PROBE_MONITOR_LATE_AFTER_MS, TREND_DAYS, TREND_POINT_MS,
};
use crate::postgres_health;
use crate::valkey_health::ValkeyInfo;
use crate::{AdminState, HealthSettings};

/// How long one part may take to read (`READ_TIMEOUT_MS`).
pub const READ_TIMEOUT: Duration = Duration::from_secs(10);

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// The oldest job each queue's workers have yet to take, by queue: what the
/// Workers' `InstanceHealth:EvaluateInstanceCapacity` reads too.
pub const QUEUE_WAITS_SQL: &str = r#"SELECT "queue",
       GREATEST(0.0, EXTRACT(EPOCH FROM ($1 - MIN("available_at")))::float8 * 1000.0) AS oldest_ms
  FROM "ou_jobs"
 WHERE "status" = 'queued'
   AND "available_at" <= $1
   AND "queue" = ANY($2::text[])
 GROUP BY "queue""#;

/// The connected global probes' monitors that are active, and how many of
/// them are late (`MonitorProbeService.countMonitorProbesLate`): what the
/// Workers' capacity job reads too. `$1` the probes, `$2` late before,
/// `$3` the subscription states a project still runs its monitors in.
pub const PROBE_BACKLOG_SQL: &str = r#"SELECT pr."probeId" AS "probeId", c."monitors", c."late"
  FROM unnest($1::uuid[]) AS pr("probeId")
  CROSS JOIN LATERAL (
    SELECT COUNT(*)::int AS "monitors",
           (COUNT(*) FILTER (WHERE mp."nextPingAt" <= $2))::int AS "late"
      FROM "MonitorProbe" mp
      INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
      INNER JOIN "Project" p ON mp."projectId" = p."_id"
     WHERE mp."probeId" = pr."probeId"
       AND mp."isEnabled" = TRUE
       AND mp."deletedAt" IS NULL
       AND COALESCE(m."isArchived", FALSE) = FALSE
       AND COALESCE(m."disableActiveMonitoring", FALSE) = FALSE
       AND COALESCE(m."disableActiveMonitoringBecauseOfManualIncident", FALSE) = FALSE
       AND COALESCE(m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE) = FALSE
       AND m."deletedAt" IS NULL
       AND p."deletedAt" IS NULL
       AND COALESCE(p."isBlocked", FALSE) = FALSE
       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($3::text[]))
       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($3::text[]))
  ) c"#;

/// A global probe as read: its id, name and connection status.
type ProbeRow = (Uuid, Option<String>, Option<String>);

/// A sample as read: its check, scope, value, limit and when it was taken.
type SampleRow = (String, String, f64, Option<f64>, DateTime<Utc>);

/// The subscription states a project's monitors still run in.
pub const ACTIVE_SUBSCRIPTION_STATES: [&str; 3] = ["active", "trialing", "past_due"];

/// Runs `read` within [`READ_TIMEOUT`], saying what could not be read.
async fn within<T, E: std::fmt::Display>(
    what: &str,
    read: impl Future<Output = Result<T, E>>,
) -> Option<T> {
    match tokio::time::timeout(READ_TIMEOUT, read).await {
        Ok(Ok(value)) => Some(value),
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "InstanceCapacity: could not read {what}.");
            None
        }
        Err(_) => {
            tracing::warn!("InstanceCapacity: {what} took over 10 seconds to read.");
            None
        }
    }
}

/// The memory of the server's Valkey (`readValkeyMemory`): one reading,
/// unread when it does not answer, so the check never calls a Valkey it
/// could not see healthy. This release keeps its jobs in PostgreSQL, so
/// there is no Queue Valkey.
pub async fn read_valkey_memory(valkey: &ValkeyCacheBackend) -> Vec<ValkeyReading> {
    let info = within("Valkey's memory", valkey.info_section("memory"))
        .await
        .map(|info| ValkeyInfo::parse(&info));
    let as_bytes = |value: Option<u64>| value.map(|value| value as f64);
    vec![ValkeyReading {
        instance: CapacityValkey::Valkey,
        used_bytes: info.as_ref().and_then(|info| as_bytes(info.used_memory)),
        max_bytes: info.as_ref().and_then(|info| as_bytes(info.max_memory)),
    }]
}

/// How long each queue's oldest waiting job has waited (`readQueueWaits`):
/// 0 for a queue with none waiting; every queue unread when the jobs could
/// not be read.
pub async fn read_queue_waits(pool: &PgPool, now: DateTime<Utc>) -> Vec<QueueReading> {
    let queues: Vec<String> = CAPACITY_QUEUES
        .iter()
        .map(|queue| (*queue).to_string())
        .collect();
    let rows = within(
        "the background jobs' queues",
        sqlx::query(QUEUE_WAITS_SQL)
            .bind(now)
            .bind(&queues)
            .fetch_all(pool),
    )
    .await;
    let waited: Option<HashMap<String, f64>> = rows.map(|rows| {
        rows.into_iter()
            .filter_map(|row| {
                Some((
                    row.try_get::<String, _>("queue").ok()?,
                    row.try_get::<f64, _>("oldest_ms").ok()?.max(0.0),
                ))
            })
            .collect()
    });
    queues
        .into_iter()
        .map(|queue| QueueReading {
            oldest_waiting_ms: waited
                .as_ref()
                .map(|waited| waited.get(&queue).copied().unwrap_or(0.0)),
            queue,
        })
        .collect()
}

/// PostgreSQL's connections in use against what OneUptime's role can open
/// (`readPostgresConnections`): every role's backends, against
/// `max_connections` less the reserved slots.
pub async fn read_postgres_connections(pool: &PgPool) -> Option<PostgresReading> {
    let (in_use, max) = within(
        "PostgreSQL's connections",
        postgres_health::read_connection_counts(pool),
    )
    .await?;
    let (in_use, max) = (in_use?, max?);
    (in_use >= 0.0 && max > 0.0).then_some(PostgresReading { in_use, max })
}

/// PostgreSQL's disk (`readPostgresDisk`): the size of its volume, as the
/// install tells it, and what its databases and WAL take of it. A size not
/// told is nothing to measure; none: PostgreSQL could not be read. WAL a
/// role may not read counts as none.
pub async fn read_postgres_disk(
    pool: &PgPool,
    volume: Option<postgres_health::PostgresVolume>,
) -> Option<PostgresDiskReading> {
    let Some(volume) = volume else {
        return Some(PostgresDiskReading {
            total_bytes: None,
            used_bytes: None,
            source: None,
        });
    };
    let databases: f64 = within(
        "PostgreSQL's databases",
        sqlx::query_scalar::<_, Option<f64>>(postgres_health::DATABASES_SIZE_SQL).fetch_one(pool),
    )
    .await?
    .unwrap_or(0.0);
    let wal: f64 = within(
        "PostgreSQL's WAL",
        sqlx::query_scalar::<_, Option<f64>>(postgres_health::WAL_SIZE_SQL).fetch_one(pool),
    )
    .await
    .flatten()
    .unwrap_or(0.0);
    Some(PostgresDiskReading {
        total_bytes: Some(volume.size_bytes as f64),
        used_bytes: Some(databases.max(0.0) + wal.max(0.0)),
        source: Some(volume.source),
    })
}

#[derive(Debug, Deserialize)]
struct DiskRow {
    #[serde(default)]
    host: String,
    #[serde(default)]
    disk_name: String,
    #[serde(deserialize_with = "number")]
    free_space: f64,
    #[serde(deserialize_with = "number")]
    total_space: f64,
}

/// A ClickHouse number, which JSON gives as a string for 64-bit integers.
fn number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Number(number) => Ok(number.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(text) => text.trim().parse().map_err(serde::de::Error::custom),
        _ => Err(serde::de::Error::custom("not a number")),
    }
}

/// The ClickHouse SQL of the writable local disks of `source`.
fn disks_sql(source: &str) -> String {
    format!(
        "SELECT hostName() AS host, name AS disk_name, free_space, total_space FROM {source} \
         WHERE total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0 \
         ORDER BY host ASC, disk_name ASC"
    )
}

/// ClickHouse's writable local disks, every shard's and replica's
/// (`readClickhouseDisks`), or none when ClickHouse could not be read:
/// never an empty answer for a ClickHouse that did not answer. A replica
/// that does not answer fails the read, as in Node. Where the cluster is
/// not set up, the server asked is read alone.
pub async fn read_clickhouse_disks(
    client: &ClickHouseClient,
    cluster: &str,
) -> Option<Vec<ClickhouseDiskReading>> {
    let across = format!(
        "clusterAllReplicas({}, system.disks)",
        ou_db_ch::quote_clickhouse_string(cluster)
    );
    let rows = match tokio::time::timeout(
        READ_TIMEOUT,
        client.query_readonly_json_rows::<DiskRow>(&disks_sql(&across), 10),
    )
    .await
    {
        Ok(Ok(rows)) => Some(rows),
        Ok(Err(err)) if err.to_string().to_lowercase().contains("cluster") => {
            tracing::debug!(error = %err, "InstanceCapacity: reading ClickHouse's disks on the server asked alone.");
            within(
                "ClickHouse's disks",
                client.query_readonly_json_rows::<DiskRow>(&disks_sql("system.disks"), 10),
            )
            .await
        }
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "InstanceCapacity: could not read ClickHouse's disks.");
            None
        }
        Err(_) => {
            tracing::warn!("InstanceCapacity: ClickHouse's disks took over 10 seconds to read.");
            None
        }
    }?;
    Some(
        rows.into_iter()
            .map(|row| ClickhouseDiskReading {
                used_bytes: (row.total_space - row.free_space).max(0.0),
                total_bytes: row.total_space,
                host: row.host,
                disk_name: row.disk_name,
                forecast: None,
            })
            .collect(),
    )
}

/// What the ClickHouse page sets for its disk (`readClickhouseDiskSettings`):
/// on unless turned off, from 80% unless set; a setting that could not be
/// read is its default.
pub async fn read_clickhouse_disk_settings(pool: &PgPool) -> ClickhouseDiskSettings {
    let row: Option<(Option<bool>, Option<f64>)> = within(
        "the ClickHouse capacity settings",
        sqlx::query_as(
            r#"SELECT "clickhouseCapacityNotificationEnabled",
                      "clickhouseCapacityNotificationThresholdPercent"::float8
                 FROM "GlobalConfig"
                WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(pool),
    )
    .await
    .flatten();
    let (is_on, percent) = row.unwrap_or((None, None));
    ClickhouseDiskSettings {
        is_notification_on: is_on.unwrap_or(true),
        near_limit_percent: percent
            .unwrap_or(crate::instance_capacity::CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT),
    }
}

/// The connected global probes, each with its monitors and how many are
/// late, and whether the server has a global probe at all
/// (`readGlobalProbeBacklog`); none of either when they could not be read.
pub async fn read_global_probe_backlog(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> (Option<Vec<ProbeReading>>, Option<bool>) {
    let probes: Option<Vec<ProbeRow>> = within(
        "the global probes",
        sqlx::query_as(
            r#"SELECT "_id", "name", "connectionStatus" FROM "Probe"
                WHERE "deletedAt" IS NULL AND "isGlobalProbe" = TRUE"#,
        )
        .fetch_all(pool),
    )
    .await;
    let Some(probes) = probes else {
        return (None, None);
    };
    let connected: Vec<(Uuid, String)> = probes
        .iter()
        .filter(|(_, _, status)| status.as_deref() == Some("connected"))
        .map(|(id, name, _)| (*id, name.as_deref().unwrap_or_default().trim().to_string()))
        .collect();
    let has_global_probes = Some(!probes.is_empty());
    if connected.is_empty() {
        return (Some(Vec::new()), has_global_probes);
    }
    let ids: Vec<Uuid> = connected.iter().map(|(id, _)| *id).collect();
    let states: Vec<String> = ACTIVE_SUBSCRIPTION_STATES
        .iter()
        .map(|state| (*state).to_string())
        .collect();
    let late_before = now - chrono::Duration::milliseconds(PROBE_MONITOR_LATE_AFTER_MS);
    let counts: Option<Vec<(Uuid, i32, i32)>> = within(
        "how far behind the global probes are",
        sqlx::query_as(PROBE_BACKLOG_SQL)
            .bind(&ids)
            .bind(late_before)
            .bind(&states)
            .fetch_all(pool),
    )
    .await;
    let Some(counts) = counts else {
        return (None, None);
    };
    let by_probe: HashMap<Uuid, (i32, i32)> = counts
        .into_iter()
        .map(|(id, monitors, late)| (id, (monitors, late)))
        .collect();
    let readings = connected
        .into_iter()
        .map(|(id, name)| {
            let (monitors, late) = by_probe.get(&id).copied().unwrap_or((0, 0));
            ProbeReading {
                probe_id: id.to_string(),
                probe_name: name,
                monitors: f64::from(monitors),
                late: f64::from(late),
            }
        })
        .collect();
    (Some(readings), has_global_probes)
}

/// Whether each check's notification is open (`getNearLimitBefore`): told,
/// or being told - its email pending or waiting out a failed delivery's
/// cooldown. None when the instance health log could not be read.
pub async fn read_near_limit_before(pool: &PgPool) -> Option<NearLimitBefore> {
    let types: Vec<String> = CapacityCheck::ALL
        .iter()
        .map(|check| check.event_type().to_string())
        .collect();
    let rows: Vec<(String, Option<String>)> = within(
        "the instance health log",
        sqlx::query_as(
            r#"SELECT DISTINCT ON ("eventType") "eventType", "status"
                 FROM "InstanceHealthLog"
                WHERE "eventType" = ANY($1::text[]) AND "deletedAt" IS NULL
                ORDER BY "eventType", "createdAt" DESC"#,
        )
        .bind(&types)
        .fetch_all(pool),
    )
    .await?;
    let open: HashMap<String, bool> = rows
        .into_iter()
        .map(|(event_type, status)| {
            let is_open = matches!(
                status.as_deref(),
                Some("NotificationActive" | "Running" | "Failed")
            );
            (event_type, is_open)
        })
        .collect();
    Some(
        CapacityCheck::ALL
            .iter()
            .map(|check| {
                (
                    *check,
                    open.get(check.event_type()).copied().unwrap_or(false),
                )
            })
            .collect(),
    )
}

/// Each series' trend over the last 30 days: the last sample of each six
/// hours, oldest first, keyed by series (`readInstanceCapacityTrends`).
/// Empty when they could not be read: a page still says how close each
/// limit is now.
pub async fn read_trends(pool: &PgPool, now: DateTime<Utc>) -> HashMap<String, Vec<TrendPoint>> {
    let from = now - chrono::Duration::days(TREND_DAYS);
    let rows: Option<Vec<SampleRow>> = within(
        "the capacity samples",
        sqlx::query_as(
            r#"SELECT DISTINCT ON ("check", "scope", floor(extract(epoch FROM "sampledAt") * 1000 / $3))
                      "check", "scope", "value"::float8, "limit"::float8, "sampledAt"
                 FROM "InstanceCapacitySample"
                WHERE "sampledAt" >= $1 AND "sampledAt" <= $2 AND "deletedAt" IS NULL
                ORDER BY "check", "scope", floor(extract(epoch FROM "sampledAt") * 1000 / $3), "sampledAt" DESC"#,
        )
        .bind(from)
        .bind(now)
        .bind(TREND_POINT_MS as f64)
        .fetch_all(pool),
    )
    .await;
    let mut trends: HashMap<String, Vec<TrendPoint>> = HashMap::new();
    for (check, scope, value, limit, sampled_at) in rows.unwrap_or_default() {
        if !value.is_finite() {
            continue;
        }
        trends
            .entry(crate::instance_capacity::series_key(&check, &scope))
            .or_default()
            .push(TrendPoint {
                time: sampled_at.timestamp_millis(),
                value,
                limit: limit.filter(|limit| limit.is_finite()),
            });
    }
    for points in trends.values_mut() {
        points.sort_by_key(|point| point.time);
    }
    trends
}

/// Who runs the background jobs (`readQueueJobsRunBy`): workers apart from
/// the app on a worker process, or where the app takes no queue's jobs.
pub fn queue_jobs_run_by(app_role: &str, are_queue_workers_off: bool) -> QueueJobsRunBy {
    if app_role.trim().eq_ignore_ascii_case("worker") || are_queue_workers_off {
        QueueJobsRunBy::Workers
    } else {
        QueueJobsRunBy::App
    }
}

/// What the capacity checks read from: the Admin Dashboard's datastores, or
/// the Workers' (the weekly digest reads the same answer).
#[derive(Clone, Copy)]
pub struct CapacitySources<'a> {
    pub pool: Option<&'a PgPool>,
    pub valkey: Option<&'a ValkeyCacheBackend>,
    pub clickhouse: Option<&'a ClickHouseClient>,
    pub settings: &'a HealthSettings,
}

impl std::fmt::Debug for CapacitySources<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapacitySources")
            .field("pool", &self.pool.is_some())
            .field("valkey", &self.valkey.is_some())
            .field("clickhouse", &self.clickhouse.is_some())
            .field("settings", self.settings)
            .finish()
    }
}

impl<'a> CapacitySources<'a> {
    /// The Admin Dashboard's datastores and settings.
    pub fn of(state: &'a AdminState) -> Self {
        Self {
            pool: state.postgres_pool(),
            valkey: state.cache_backend().and_then(|cache| cache.as_valkey()),
            clickhouse: state.clickhouse_client().map(AsRef::as_ref),
            settings: state.health_settings(),
        }
    }
}

/// Everything the capacity checks read, each part on its own
/// (`readInstanceCapacityFacts`).
pub async fn read_capacity_facts(
    sources: &CapacitySources<'_>,
    now: DateTime<Utc>,
) -> CapacityFacts {
    let CapacitySources {
        pool,
        valkey,
        clickhouse,
        settings,
    } = *sources;
    let (
        valkey,
        queues,
        postgres,
        pgbouncer,
        postgres_disk,
        clickhouse_disks,
        clickhouse_disk_forecast_reads,
        clickhouse_disk_settings,
        probes,
    ) = tokio::join!(
        async {
            match valkey {
                Some(valkey) => read_valkey_memory(valkey).await,
                None => Vec::new(),
            }
        },
        async {
            match pool {
                Some(pool) => read_queue_waits(pool, now).await,
                None => Vec::new(),
            }
        },
        async {
            match pool {
                Some(pool) => read_postgres_connections(pool).await,
                None => None,
            }
        },
        async {
            if !settings.postgres_health.is_behind_pgbouncer {
                return None;
            }
            Some(match pool {
                Some(pool) => crate::pgbouncer_pools::read_pgbouncer_pools_from_pool(pool).await,
                None => None,
            })
        },
        async {
            match pool {
                Some(pool) => read_postgres_disk(pool, settings.postgres_health.volume).await,
                None => None,
            }
        },
        async {
            match clickhouse {
                Some(client) => read_clickhouse_disks(client, &settings.clickhouse_cluster).await,
                None => None,
            }
        },
        async {
            match clickhouse {
                Some(client) => Some(
                    read_clickhouse_disk_forecast_reads(
                        client,
                        &settings.clickhouse_cluster,
                        pool,
                        now,
                        None,
                    )
                    .await,
                ),
                None => None,
            }
        },
        async {
            match pool {
                Some(pool) => Some(read_clickhouse_disk_settings(pool).await),
                None => None,
            }
        },
        async {
            match pool {
                Some(pool) => read_global_probe_backlog(pool, now).await,
                None => (None, None),
            }
        },
    );
    let clickhouse_disks = clickhouse_disks.map(|mut disks| {
        if let Some(reads) = clickhouse_disk_forecast_reads.as_ref() {
            let inputs: Vec<ClickhouseDiskForecastInput> = disks
                .iter()
                .map(|disk| ClickhouseDiskForecastInput {
                    host: disk.host.clone(),
                    disk_name: disk.disk_name.clone(),
                    used_in_bytes: disk.used_bytes,
                    total_in_bytes: disk.total_bytes,
                })
                .collect();
            let outlooks = disk_outlooks(&inputs, reads, now);
            for disk in &mut disks {
                let scope = clickhouse_disk_scope(&disk.host, &disk.disk_name);
                if let Some(outlook) = outlooks.get(&scope) {
                    disk.forecast = Some(outlook.forecast.clone());
                }
            }
        }
        disks
    });
    CapacityFacts {
        is_without_valkey: sources.valkey.is_none(),
        valkey,
        queues,
        postgres,
        pgbouncer,
        postgres_disk,
        clickhouse_disks,
        clickhouse_disk_settings,
        probes: probes.0,
        has_global_probes: probes.1,
        // Each telemetry writer counts its own refusals; Node's reader said
        // none when it could not read them.
        is_telemetry_writer_shedding: false,
        valkey_refuse_percent: settings.telemetry_refused_from_percent as f64,
        install_kind: Some(settings.install_kind),
        queue_jobs_run_by: Some(queue_jobs_run_by(
            &settings.app_role,
            settings.are_queue_workers_off,
        )),
        critical_worker_queues: settings.critical_worker_queues.clone(),
    }
}

/// The answer of `GET /api/admin/health/capacity`
/// (`getInstanceCapacityAnswer`): each limit judged now, with its last 30
/// days and when it runs out.
pub async fn read_capacity_answer(state: &AdminState) -> CapacityAnswer {
    read_capacity_answer_from(&CapacitySources::of(state)).await
}

/// The same answer, read from `sources`.
pub async fn read_capacity_answer_from(sources: &CapacitySources<'_>) -> CapacityAnswer {
    let now = Utc::now();
    let pool = sources.pool;
    let (facts, before, trends) = tokio::join!(
        read_capacity_facts(sources, now),
        async {
            match pool {
                Some(pool) => read_near_limit_before(pool).await,
                None => None,
            }
        },
        async {
            match pool {
                Some(pool) => read_trends(pool, now).await,
                None => HashMap::new(),
            }
        },
    );
    if before.is_none() {
        tracing::warn!("InstanceCapacity: the instance health log could not be read, so the capacity checks are judged without it.");
    }
    answer(&facts, &before.unwrap_or_default(), &trends, now)
}
