//! Valkey, queue, PostgreSQL/PgBouncer, ClickHouse, and probe capacity readers.

use super::words;
use super::*;
use crate::executors::support::ExecutorDeps;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use fred::interfaces::ClientLike;
use ou_admin::instance_capacity::{
    clickhouse_disk_scope, evaluate_clickhouse_disk, evaluate_pgbouncer, evaluate_postgres,
    evaluate_postgres_disk, evaluate_probes, evaluate_queues, evaluate_valkey, is_critical,
    probe_near_limit_late_monitors, CapacityCheck, CapacityForecast, CapacityResult,
    CapacitySetting, CapacityState as AdminCapacityState, CapacityValkey, ClickhouseDiskReading,
    ClickhouseDiskSettings, ForecastBasis, Growth, PostgresDiskReading, PostgresReading,
    ProbeReading, QueueJobsRunBy, QueueReading, ValkeyReading, CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT,
    POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT, POSTGRES_DISK_NEAR_LIMIT_PERCENT,
    PROBE_BACKLOG_NEAR_LIMIT_PERCENT, VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
};
use ou_admin::instance_capacity_read::queue_jobs_run_by;
use ou_admin::pgbouncer_pools::{
    is_postgres_behind_pgbouncer, read_pgbouncer_pools_with_options, PGBOUNCER_READ_INTERVAL,
    PGBOUNCER_READ_TIMEOUT,
};
use ou_admin::HealthSettings;
use ou_i18n::ServerTranslator;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

// ============================================================================
// Pure Helpers & Canonical Evaluation Builder
// ============================================================================

/// Parses a byte quantity from raw digits or Kubernetes-style suffixes (`25Gi`, `25G`, `500Mi`, `1Ti`).
pub fn parse_byte_quantity(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<u64>() {
        return (n > 0).then_some(n);
    }
    let idx = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let num_part = s[..idx].trim();
    let unit_part = s[idx..].trim();
    let val: f64 = num_part.parse().ok()?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    let mult: f64 = match unit_part {
        "" | "B" | "b" => 1.0,
        "Ki" | "KiB" => 1024.0,
        "Mi" | "MiB" => 1024.0 * 1024.0,
        "Gi" | "GiB" => 1024.0 * 1024.0 * 1024.0,
        "Ti" | "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "K" | "k" | "KB" => 1_000.0,
        "M" | "MB" => 1_000_000.0,
        "G" | "GB" => 1_000_000_000.0,
        "T" | "TB" => 1_000_000_000_000.0,
        _ => return None,
    };
    let bytes = (val * mult).round();
    if !bytes.is_finite() || bytes < 1.0 || bytes > (u64::MAX as f64) {
        return None;
    }
    Some(bytes as u64)
}

/// Parses `used_memory` and `maxmemory` from Valkey/Redis `INFO` output.
pub fn parse_valkey_info_memory(info: &str) -> Option<(u64, u64)> {
    let mut used: Option<u64> = None;
    let mut max: Option<u64> = None;
    for line in info.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("used_memory:") {
            used = rest.trim().parse::<u64>().ok();
        } else if let Some(rest) = trimmed.strip_prefix("maxmemory:") {
            max = rest.trim().parse::<u64>().ok();
        }
    }
    Some((used?, max.unwrap_or(0)))
}

fn map_check_kind(check: CapacityCheck) -> CapacityCheckKind {
    match check {
        CapacityCheck::ValkeyMemory => CapacityCheckKind::ValkeyMemory,
        CapacityCheck::QueueBacklog => CapacityCheckKind::QueueBacklog,
        CapacityCheck::PostgresConnections => CapacityCheckKind::PostgresConnections,
        CapacityCheck::PostgresDisk => CapacityCheckKind::PostgresDisk,
        CapacityCheck::ClickhouseDisk => CapacityCheckKind::ClickHouseDisk,
        CapacityCheck::ProbeBacklog => CapacityCheckKind::ProbeBacklog,
    }
}

fn map_capacity_state(state: AdminCapacityState) -> CapacityState {
    match state {
        AdminCapacityState::Healthy => CapacityState::Healthy,
        AdminCapacityState::NearLimit => CapacityState::NearLimit,
        AdminCapacityState::Unknown => CapacityState::Unknown,
    }
}

fn observed_percent_of(result: &CapacityResult) -> Option<f64> {
    if let Some(valkey) = &result.valkey {
        return valkey.percent;
    }
    if let Some(postgres) = &result.postgres {
        return Some(postgres.percent);
    }
    if let Some(disk) = &result.postgres_disk {
        return Some(disk.percent);
    }
    if let Some(disk) = &result.clickhouse_disk {
        return Some(disk.percent);
    }
    if let Some(probe) = &result.probe {
        return Some(probe.percent);
    }
    None
}

fn threshold_percent_of(result: &CapacityResult) -> Option<i32> {
    match result.check {
        CapacityCheck::ValkeyMemory => Some(VALKEY_MEMORY_NEAR_LIMIT_PERCENT as i32),
        CapacityCheck::PostgresConnections => {
            if result.setting == CapacitySetting::PgBouncerPools {
                None
            } else {
                Some(POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT as i32)
            }
        }
        CapacityCheck::PostgresDisk => Some(POSTGRES_DISK_NEAR_LIMIT_PERCENT as i32),
        CapacityCheck::ClickhouseDisk => Some(
            result
                .near_limit_percent
                .unwrap_or(CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT)
                .round() as i32,
        ),
        CapacityCheck::ProbeBacklog => Some(PROBE_BACKLOG_NEAR_LIMIT_PERCENT as i32),
        CapacityCheck::QueueBacklog => None,
    }
}

fn with_install_context(mut result: CapacityResult, settings: &HealthSettings) -> CapacityResult {
    result.install_kind = Some(settings.install_kind);
    if result.setting == CapacitySetting::Workers {
        let run_by = match result.queue.as_ref() {
            Some(queue) if settings.critical_worker_queues.contains(&queue.queue) => {
                QueueJobsRunBy::CriticalWorkers
            }
            _ => queue_jobs_run_by(&settings.app_role, settings.are_queue_workers_off),
        };
        result.queue_jobs_run_by = Some(run_by);
    }
    result
}

/// Converts a canonical [`CapacityResult`] into a [`CapacityEvaluation`] with
/// English record strings populated from [`words`] so log entries and fallback
/// texts match Node verbatim.
pub(super) fn evaluation_from_result(
    result: CapacityResult,
    is_enabled: bool,
    now: DateTime<Utc>,
) -> CapacityEvaluation {
    let english_words = words::render_capacity_words(&result, now, "en", false);
    let english_plain = ServerTranslator::plain(Some("en"));
    let subject = words::capacity_subject(&result, "", &english_plain, false);
    let metadata = serde_json::to_value(&result).unwrap_or_else(|_| json!({}));
    CapacityEvaluation {
        kind: map_check_kind(result.check),
        is_enabled,
        is_not_applicable: result.is_not_applicable,
        state: map_capacity_state(result.state),
        is_critical: is_critical(&result),
        observed_percent: observed_percent_of(&result),
        threshold_percent: threshold_percent_of(&result),
        subject,
        measure: english_words.measure,
        forecast: english_words.forecast,
        limit_summary: english_words.limits.join(" "),
        remediation: english_words.setting,
        metadata,
        result,
    }
}

/// Pure Valkey memory evaluator (`>= 70%` near / `< 60%` healthy / `>= 85%` or refuse percent critical; `max == 0` -> NearLimit warning).
pub fn evaluate_valkey_memory_reading(
    name: &str,
    used_bytes: u64,
    max_bytes: u64,
    refuse_percent: f64,
    was_near_limit: bool,
) -> CapacityEvaluation {
    let instance = if name.eq_ignore_ascii_case("Queue Valkey") {
        CapacityValkey::QueueValkey
    } else {
        CapacityValkey::Valkey
    };
    let reading = ValkeyReading {
        instance,
        used_bytes: Some(used_bytes as f64),
        max_bytes: Some(max_bytes as f64),
    };
    let result = evaluate_valkey(&[reading], refuse_percent, was_near_limit);
    evaluation_from_result(result, true, Utc::now())
}

// ============================================================================
// Capacity Readers (6 Checks)
// ============================================================================

pub(super) async fn read_valkey_memory_capacity(
    deps: &ExecutorDeps,
    settings: &HealthSettings,
    now: DateTime<Utc>,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let refuse_percent = settings.telemetry_refused_from_percent as f64;
    let Some(ref valkey) = deps.valkey else {
        let result = with_install_context(
            evaluate_valkey(&[], refuse_percent, was_near_limit),
            settings,
        );
        return (evaluation_from_result(result, true, now), Vec::new());
    };

    let info_res: Result<Result<String, _>, _> =
        tokio::time::timeout(READ_TIMEOUT, valkey.client().info::<String>(None)).await;
    let Ok(Ok(info_str)) = info_res else {
        let result = with_install_context(
            evaluate_valkey(&[], refuse_percent, was_near_limit),
            settings,
        );
        return (evaluation_from_result(result, true, now), Vec::new());
    };
    let Some((used_bytes, max_bytes)) = parse_valkey_info_memory(&info_str) else {
        let result = with_install_context(
            evaluate_valkey(&[], refuse_percent, was_near_limit),
            settings,
        );
        return (evaluation_from_result(result, true, now), Vec::new());
    };

    let sample = CapacitySampleReading {
        check: CapacityCheckKind::ValkeyMemory.check_slug(),
        scope: "valkey".to_string(),
        value: used_bytes as f64,
        limit: (max_bytes > 0).then_some(max_bytes as f64),
    };
    let reading = ValkeyReading {
        instance: CapacityValkey::Valkey,
        used_bytes: Some(used_bytes as f64),
        max_bytes: Some(max_bytes as f64),
    };
    let result = with_install_context(
        evaluate_valkey(&[reading], refuse_percent, was_near_limit),
        settings,
    );
    (evaluation_from_result(result, true, now), vec![sample])
}

pub(super) async fn read_queue_backlog_capacity(
    deps: &ExecutorDeps,
    settings: &HealthSettings,
    now: DateTime<Utc>,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let queues_vec: Vec<String> = INSTANCE_CAPACITY_QUEUES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let query_fut = sqlx::query(
        r#"SELECT "queue",
                  GREATEST(0.0, EXTRACT(EPOCH FROM ($1 - MIN("available_at")))::float8 * 1000.0) AS oldest_ms
           FROM "ou_jobs"
           WHERE "status" = 'queued'
             AND "available_at" <= $1
             AND "queue" = ANY($2::text[])
           GROUP BY "queue""#,
    )
    .bind(now)
    .bind(&queues_vec)
    .fetch_all(&deps.pool);

    let Ok(Ok(rows)) = tokio::time::timeout(READ_TIMEOUT, query_fut).await else {
        let result = with_install_context(evaluate_queues(&[], false, was_near_limit), settings);
        return (evaluation_from_result(result, true, now), Vec::new());
    };

    let mut wait_by_queue: HashMap<String, f64> = HashMap::new();
    for row in rows {
        if let (Ok(q), Ok(ms)) = (
            row.try_get::<String, _>("queue"),
            row.try_get::<f64, _>("oldest_ms"),
        ) {
            wait_by_queue.insert(q, ms.max(0.0));
        }
    }

    let mut samples = Vec::with_capacity(INSTANCE_CAPACITY_QUEUES.len());
    let mut readings = Vec::with_capacity(INSTANCE_CAPACITY_QUEUES.len());
    for queue in INSTANCE_CAPACITY_QUEUES {
        let wait_ms = wait_by_queue.get(queue).copied().unwrap_or(0.0);
        samples.push(CapacitySampleReading {
            check: CapacityCheckKind::QueueBacklog.check_slug(),
            scope: queue.to_string(),
            value: wait_ms,
            limit: Some(QUEUE_DEFAULT_NEAR_MS),
        });
        readings.push(QueueReading {
            queue: queue.to_string(),
            oldest_waiting_ms: Some(wait_ms),
        });
    }

    let result = with_install_context(evaluate_queues(&readings, false, was_near_limit), settings);
    (evaluation_from_result(result, true, now), samples)
}

async fn read_pgbouncer_for_deps(
    deps: &ExecutorDeps,
    interval: Duration,
) -> Option<ou_admin::pgbouncer_pools::PgBouncerReading> {
    let mut base = (*deps.pool.connect_options()).clone();
    if let Some(host) = deps.env.get_non_empty("DATABASE_HOST") {
        base = base.host(&host);
    }
    if let Some(port) = deps
        .env
        .get_non_empty("DATABASE_PORT")
        .and_then(|raw| raw.parse::<u16>().ok())
    {
        base = base.port(port);
    }
    let app_database = deps
        .env
        .get_non_empty("DATABASE_NAME")
        .or_else(|| base.get_database().map(ToString::to_string))
        .unwrap_or_else(|| "oneuptimedb".to_string());
    let app_username = deps
        .env
        .get_non_empty("DATABASE_USERNAME")
        .unwrap_or_else(|| base.get_username().to_string());
    read_pgbouncer_pools_with_options(
        &base,
        &app_database,
        &app_username,
        interval,
        PGBOUNCER_READ_TIMEOUT,
    )
    .await
}

pub(super) async fn read_postgres_connections_capacity(
    deps: &ExecutorDeps,
    settings: &HealthSettings,
    now: DateTime<Utc>,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    read_postgres_connections_capacity_with_pgbouncer_interval(
        deps,
        settings,
        now,
        was_near_limit,
        PGBOUNCER_READ_INTERVAL,
    )
    .await
}

pub(super) async fn read_postgres_connections_capacity_with_pgbouncer_interval(
    deps: &ExecutorDeps,
    settings: &HealthSettings,
    now: DateTime<Utc>,
    was_near_limit: bool,
    pgbouncer_interval: Duration,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let query_fut = sqlx::query(
        r#"SELECT
              (SELECT setting::int FROM pg_settings WHERE name = 'max_connections') AS max_connections,
              COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'superuser_reserved_connections'), 0)
                + COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'reserved_connections'), 0)
                AS reserved_connections,
              (SELECT COALESCE(sum(numbackends), 0) FROM pg_stat_database)::bigint AS backends"#,
    )
    .fetch_one(&deps.pool);

    let pg_reading = match tokio::time::timeout(READ_TIMEOUT, query_fut).await {
        Ok(Ok(row)) => {
            let max_conn: i32 = row.try_get("max_connections").unwrap_or(0);
            let reserved: i32 = row.try_get("reserved_connections").unwrap_or(0);
            let backends: i64 = row.try_get("backends").unwrap_or(0);
            if max_conn > 0 {
                let usable = i64::from((max_conn - reserved).max(1));
                Some(PostgresReading {
                    in_use: backends.max(0) as f64,
                    max: usable as f64,
                })
            } else {
                None
            }
        }
        _ => None,
    };

    let samples = pg_reading
        .map(|reading| {
            vec![CapacitySampleReading {
                check: CapacityCheckKind::PostgresConnections.check_slug(),
                scope: "postgres".to_string(),
                value: reading.in_use,
                limit: Some(reading.max),
            }]
        })
        .unwrap_or_default();

    // Behind PgBouncer (`#12913`): judge by PgBouncer's waiting clients and
    // wait times, never by PostgreSQL's own connection count.
    if is_postgres_behind_pgbouncer(&deps.env) {
        let pgbouncer = read_pgbouncer_for_deps(deps, pgbouncer_interval).await;
        let result = with_install_context(
            evaluate_pgbouncer(pgbouncer.as_ref(), was_near_limit),
            settings,
        );
        return (evaluation_from_result(result, true, now), samples);
    }

    let result = with_install_context(evaluate_postgres(pg_reading, was_near_limit), settings);
    (evaluation_from_result(result, true, now), samples)
}

pub(super) async fn read_postgres_disk_capacity(
    deps: &ExecutorDeps,
    settings: &HealthSettings,
    now: DateTime<Utc>,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let Some(volume) = settings.postgres_health.volume else {
        let result = with_install_context(
            evaluate_postgres_disk(
                Some(PostgresDiskReading {
                    total_bytes: None,
                    used_bytes: None,
                    source: None,
                }),
                was_near_limit,
            ),
            settings,
        );
        return (evaluation_from_result(result, true, now), Vec::new());
    };

    let db_size_fut = sqlx::query_scalar::<_, i64>(
        r#"SELECT COALESCE(sum(pg_database_size(oid)), 0)::bigint
           FROM pg_database
           WHERE has_database_privilege(oid, 'CONNECT')"#,
    )
    .fetch_one(&deps.pool);
    let Ok(Ok(db_bytes_i64)) = tokio::time::timeout(READ_TIMEOUT, db_size_fut).await else {
        let result = with_install_context(evaluate_postgres_disk(None, was_near_limit), settings);
        return (evaluation_from_result(result, true, now), Vec::new());
    };

    // WAL size is best-effort (non-superuser roles may lack permission to pg_ls_waldir).
    let wal_fut = sqlx::query_scalar::<_, i64>(
        r#"SELECT COALESCE(sum(size), 0)::bigint FROM pg_ls_waldir()"#,
    )
    .fetch_one(&deps.pool);
    let wal_bytes_u64 = match tokio::time::timeout(READ_TIMEOUT, wal_fut).await {
        Ok(Ok(n)) if n > 0 => n as u64,
        _ => 0u64,
    };

    let used_bytes = (db_bytes_i64.max(0) as u64)
        .saturating_add(wal_bytes_u64)
        .min(volume.size_bytes);
    let sample = CapacitySampleReading {
        check: CapacityCheckKind::PostgresDisk.check_slug(),
        scope: "postgres-volume".to_string(),
        value: used_bytes as f64,
        limit: Some(volume.size_bytes as f64),
    };
    let reading = PostgresDiskReading {
        total_bytes: Some(volume.size_bytes as f64),
        used_bytes: Some(used_bytes as f64),
        source: Some(volume.source),
    };
    let result = with_install_context(
        evaluate_postgres_disk(Some(reading), was_near_limit),
        settings,
    );
    (evaluation_from_result(result, true, now), vec![sample])
}

#[derive(Debug, Deserialize)]
pub(super) struct ClickHouseDiskRow {
    pub(super) host: String,
    pub(super) disk_name: String,
    pub(super) free_space: u64,
    pub(super) total_space: u64,
}

/// Computes median daily change and estimated days until full from recent `(sampled_at, value)` points.
pub fn forecast_days_until_full(
    points: &[(DateTime<Utc>, f64)],
    current_value: f64,
    capacity: f64,
) -> Option<f64> {
    if capacity <= 0.0 {
        return None;
    }
    if current_value >= capacity {
        return Some(0.0);
    }
    let mut by_day: BTreeMap<chrono::NaiveDate, (DateTime<Utc>, f64)> = BTreeMap::new();
    for &(ts, val) in points {
        let day = ts.date_naive();
        match by_day.get(&day) {
            Some(&(prev_ts, _)) if prev_ts > ts => {}
            _ => {
                by_day.insert(day, (ts, val));
            }
        }
    }
    let daily: Vec<(chrono::NaiveDate, f64)> = by_day
        .into_iter()
        .map(|(day, (_, val))| (day, val))
        .collect();
    if daily.len() < FORECAST_MIN_CHANGES + 1 {
        return None;
    }
    let mut changes: Vec<f64> = Vec::new();
    for win in daily.windows(2) {
        let days_diff = (win[1].0 - win[0].0).num_days();
        if days_diff > 0 {
            changes.push((win[1].1 - win[0].1) / (days_diff as f64));
        }
    }
    if changes.len() < FORECAST_MIN_CHANGES {
        return None;
    }
    changes.sort_by(|a, b| a.total_cmp(b));
    let mid = changes.len() / 2;
    let median = if changes.len() % 2 == 1 {
        changes[mid]
    } else {
        (changes[mid - 1] + changes[mid]) / 2.0
    };
    if median <= 0.0 {
        return None;
    }
    let days = (capacity - current_value) / median;
    if !days.is_finite() || days > 365.0 {
        return None;
    }
    Some(days.max(0.0))
}

fn sample_growth_forecast(
    points: &[(DateTime<Utc>, f64)],
    used_bytes: f64,
    total_bytes: f64,
    now: DateTime<Utc>,
) -> Option<CapacityForecast> {
    let days = forecast_days_until_full(points, used_bytes, total_bytes)?;
    let full_at = (now + ChronoDuration::milliseconds((days * 86_400_000.0).round() as i64))
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let per_day = if days > 0.0 {
        Some((total_bytes - used_bytes).max(0.0) / days)
    } else {
        None
    };
    Some(CapacityForecast {
        growth: if days <= 0.0 {
            Growth::Full
        } else {
            Growth::Days(days)
        },
        per_day,
        basis: Some(ForecastBasis::Samples),
        full_at: Some(full_at),
        settles_at: None,
    })
}

pub(super) async fn read_clickhouse_disk_capacity(
    deps: &ExecutorDeps,
    settings: &HealthSettings,
    now: DateTime<Utc>,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    // 1. Read GlobalConfig ClickHouse notification settings.
    let cfg_row: Option<(Option<bool>, Option<i32>)> = sqlx::query_as(
        r#"SELECT "clickhouseCapacityNotificationEnabled",
                  "clickhouseCapacityNotificationThresholdPercent"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(&deps.pool)
    .await
    .ok()
    .flatten();

    let (is_enabled, near_threshold_i32) = match cfg_row {
        Some((enabled, thresh)) => (enabled.unwrap_or(true), thresh.unwrap_or(80).clamp(1, 100)),
        None => (true, 80),
    };
    let disk_settings = ClickhouseDiskSettings {
        is_notification_on: is_enabled,
        near_limit_percent: f64::from(near_threshold_i32),
    };
    if !is_enabled {
        let result = with_install_context(
            evaluate_clickhouse_disk(
                None,
                Some(disk_settings),
                Some(settings.install_kind),
                was_near_limit,
            ),
            settings,
        );
        return (evaluation_from_result(result, false, now), Vec::new());
    }

    let Some(ref ch) = deps.clickhouse else {
        let result = with_install_context(
            evaluate_clickhouse_disk(
                None,
                Some(disk_settings),
                Some(settings.install_kind),
                was_near_limit,
            ),
            settings,
        );
        return (evaluation_from_result(result, true, now), Vec::new());
    };

    let sql = "SELECT hostName() AS host, name AS disk_name, free_space, total_space \
               FROM system.disks \
               WHERE total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0 \
               ORDER BY host ASC, disk_name ASC";

    let Ok(Ok(disks)) = tokio::time::timeout(
        READ_TIMEOUT,
        ch.query_readonly_json_rows::<ClickHouseDiskRow>(sql, 10),
    )
    .await
    else {
        let result = with_install_context(
            evaluate_clickhouse_disk(
                None,
                Some(disk_settings),
                Some(settings.install_kind),
                was_near_limit,
            ),
            settings,
        );
        return (evaluation_from_result(result, true, now), Vec::new());
    };
    if disks.is_empty() {
        let result = with_install_context(
            evaluate_clickhouse_disk(
                Some(&[]),
                Some(disk_settings),
                Some(settings.install_kind),
                was_near_limit,
            ),
            settings,
        );
        return (evaluation_from_result(result, true, now), Vec::new());
    }

    let history_rows: Vec<(String, f64, DateTime<Utc>)> = match sqlx::query_as(
        r#"SELECT "scope", "value"::float8, "sampledAt"
           FROM "InstanceCapacitySample"
           WHERE "deletedAt" IS NULL
             AND "check" = 'clickhouse-disk'
             AND "sampledAt" >= $1
           ORDER BY "sampledAt" DESC
           LIMIT 5000"#,
    )
    .bind(now - ChronoDuration::days(FORECAST_HISTORY_DAYS))
    .fetch_all(&deps.pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "Failed to load ClickHouse disk sample history for growth forecast"
            );
            Vec::new()
        }
    };

    let mut history_by_scope: HashMap<String, Vec<(DateTime<Utc>, f64)>> = HashMap::new();
    for (scope, val, ts) in history_rows {
        history_by_scope.entry(scope).or_default().push((ts, val));
    }

    let mut samples = Vec::with_capacity(disks.len());
    let mut readings = Vec::with_capacity(disks.len());
    for disk in disks {
        let used_bytes = disk
            .total_space
            .saturating_sub(disk.free_space)
            .min(disk.total_space);
        let scope = clickhouse_disk_scope(disk.host.trim(), disk.disk_name.trim());
        if !scope.is_empty() && scope.len() <= 500 {
            samples.push(CapacitySampleReading {
                check: CapacityCheckKind::ClickHouseDisk.check_slug(),
                scope: scope.clone(),
                value: used_bytes as f64,
                limit: Some(disk.total_space as f64),
            });
        }
        let forecast = history_by_scope.get(&scope).and_then(|pts| {
            sample_growth_forecast(pts, used_bytes as f64, disk.total_space as f64, now)
        });
        readings.push(ClickhouseDiskReading {
            host: disk.host,
            disk_name: disk.disk_name,
            used_bytes: used_bytes as f64,
            total_bytes: disk.total_space as f64,
            forecast,
        });
    }

    let result = with_install_context(
        evaluate_clickhouse_disk(
            Some(&readings),
            Some(disk_settings),
            Some(settings.install_kind),
            was_near_limit,
        ),
        settings,
    );
    (evaluation_from_result(result, true, now), samples)
}

pub(super) async fn read_probe_backlog_capacity(
    deps: &ExecutorDeps,
    settings: &HealthSettings,
    now: DateTime<Utc>,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let probes_fut = sqlx::query(
        r#"SELECT "_id", "name", "connectionStatus"
           FROM "Probe"
           WHERE "deletedAt" IS NULL AND "isGlobalProbe" = TRUE"#,
    )
    .fetch_all(&deps.pool);

    let Ok(Ok(probe_rows)) = tokio::time::timeout(READ_TIMEOUT, probes_fut).await else {
        let result = with_install_context(evaluate_probes(None, None, was_near_limit), settings);
        return (evaluation_from_result(result, true, now), Vec::new());
    };

    if probe_rows.is_empty() {
        let result = with_install_context(
            evaluate_probes(Some(&[]), Some(false), was_near_limit),
            settings,
        );
        return (evaluation_from_result(result, true, now), Vec::new());
    }

    let mut connected_ids: Vec<Uuid> = Vec::new();
    let mut names_by_id: HashMap<Uuid, String> = HashMap::new();
    for row in probe_rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let status: Option<String> = row.try_get("connectionStatus").ok().flatten();
        if status.as_deref() == Some("connected") {
            let name: String = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            connected_ids.push(id);
            names_by_id.insert(id, name);
        }
    }

    if connected_ids.is_empty() {
        let result = with_install_context(
            evaluate_probes(Some(&[]), Some(true), was_near_limit),
            settings,
        );
        return (evaluation_from_result(result, true, now), Vec::new());
    }

    let late_before = now - ChronoDuration::minutes(5);
    let active_subs: Vec<String> = vec![
        "active".to_string(),
        "trialing".to_string(),
        "past_due".to_string(),
    ];

    let counts_fut = sqlx::query(
        r#"SELECT pr."probeId" AS "probeId", c."monitors", c."late"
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
           ) AS c"#,
    )
    .bind(&connected_ids)
    .bind(late_before)
    .bind(&active_subs)
    .fetch_all(&deps.pool);

    let Ok(Ok(count_rows)) = tokio::time::timeout(READ_TIMEOUT, counts_fut).await else {
        let result = with_install_context(evaluate_probes(None, None, was_near_limit), settings);
        return (evaluation_from_result(result, true, now), Vec::new());
    };

    let mut counts_by_id: HashMap<Uuid, (i32, i32)> = HashMap::new();
    for row in count_rows {
        let Ok(pid) = row.try_get::<Uuid, _>("probeId") else {
            continue;
        };
        let monitors: i32 = row.try_get("monitors").unwrap_or(0);
        let late: i32 = row.try_get("late").unwrap_or(0);
        counts_by_id.insert(pid, (monitors.max(0), late.max(0)));
    }

    let mut samples = Vec::new();
    let mut readings = Vec::with_capacity(connected_ids.len());
    for pid in connected_ids {
        let (monitors, late) = counts_by_id.get(&pid).copied().unwrap_or((0, 0));
        if monitors > 0 {
            let monitors_f = f64::from(monitors);
            let late_f = f64::from(late.min(monitors));
            samples.push(CapacitySampleReading {
                check: CapacityCheckKind::ProbeBacklog.check_slug(),
                scope: pid.to_string(),
                value: late_f,
                limit: Some(probe_near_limit_late_monitors(monitors_f)),
            });
        }
        readings.push(ProbeReading {
            probe_id: pid.to_string(),
            probe_name: names_by_id.remove(&pid).unwrap_or_default(),
            monitors: f64::from(monitors),
            late: f64::from(late),
        });
    }

    let result = with_install_context(
        evaluate_probes(Some(&readings), Some(true), was_near_limit),
        settings,
    );
    (evaluation_from_result(result, true, now), samples)
}
