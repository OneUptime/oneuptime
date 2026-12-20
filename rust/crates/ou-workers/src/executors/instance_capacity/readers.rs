//! Valkey, queue, PostgreSQL, ClickHouse, and probe capacity readers.

use super::*;
use crate::executors::support::ExecutorDeps;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::interfaces::ClientLike;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

// ============================================================================
// Capacity Readers (6 Checks)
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

pub(super) fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn format_percent(p: f64) -> String {
    format!("{:.0}%", p.clamp(0.0, 100.0))
}

pub(super) fn format_duration_ms(ms: f64) -> String {
    let secs = (ms / 1000.0).round().max(0.0) as u64;
    if secs >= 3600 {
        let hrs = secs / 3600;
        let mins = (secs % 3600) / 60;
        if mins == 0 {
            format!("{hrs}h")
        } else {
            format!("{hrs}h {mins}m")
        }
    } else if secs >= 60 {
        let mins = secs / 60;
        format!("{mins}m")
    } else {
        format!("{secs}s")
    }
}

pub(super) fn unknown_eval(kind: CapacityCheckKind, is_not_applicable: bool) -> CapacityEvaluation {
    CapacityEvaluation {
        kind,
        is_enabled: true,
        is_not_applicable,
        state: CapacityState::Unknown,
        is_critical: false,
        observed_percent: None,
        threshold_percent: None,
        subject: format!("{} capacity", kind.title()),
        measure: "Unable to read current capacity.".to_string(),
        forecast: None,
        limit_summary: String::new(),
        remediation: kind.default_remediation().to_string(),
        metadata: json!({ "state": "unknown", "isNotApplicable": is_not_applicable }),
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
    if max_bytes == 0 {
        return CapacityEvaluation {
            kind: CapacityCheckKind::ValkeyMemory,
            is_enabled: true,
            is_not_applicable: false,
            state: CapacityState::NearLimit,
            is_critical: false,
            observed_percent: None,
            threshold_percent: Some(70),
            subject: format!("ACTION REQUIRED: {name} has no memory limit"),
            measure: format!(
                "{name} is using {} with maxmemory set to 0 (unlimited).",
                format_bytes(used_bytes)
            ),
            forecast: None,
            limit_summary: "Valkey has no configured maxmemory limit and can grow until the host runs out of RAM.".to_string(),
            remediation: CapacityCheckKind::ValkeyMemory.default_remediation().to_string(),
            metadata: json!({
                "state": "near-limit",
                "usedBytes": used_bytes,
                "maxBytes": 0,
                "name": name,
            }),
        };
    }

    let percent = ((used_bytes as f64) / (max_bytes as f64)) * 100.0;
    let is_near = if was_near_limit {
        percent >= 60.0
    } else {
        percent >= 70.0
    };
    let is_critical = percent >= 85.0 || (refuse_percent > 0.0 && percent >= refuse_percent);
    let state = if is_near {
        CapacityState::NearLimit
    } else {
        CapacityState::Healthy
    };
    let pct_str = format_percent(percent);

    CapacityEvaluation {
        kind: CapacityCheckKind::ValkeyMemory,
        is_enabled: true,
        is_not_applicable: false,
        state,
        is_critical: is_near && is_critical,
        observed_percent: Some(percent),
        threshold_percent: Some(70),
        subject: format!("ACTION REQUIRED: {name} is near its memory limit ({pct_str} used)"),
        measure: format!(
            "{name} is using {} of {} ({pct_str}).",
            format_bytes(used_bytes),
            format_bytes(max_bytes)
        ),
        forecast: None,
        limit_summary: format!(
            "Memory warning triggers at 70% and critical at 85% (refuse threshold {:.0}%).",
            refuse_percent
        ),
        remediation: CapacityCheckKind::ValkeyMemory
            .default_remediation()
            .to_string(),
        metadata: json!({
            "state": state,
            "usedBytes": used_bytes,
            "maxBytes": max_bytes,
            "percent": percent,
            "name": name,
        }),
    }
}

pub(super) async fn read_valkey_memory_capacity(
    deps: &ExecutorDeps,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let Some(ref valkey) = deps.valkey else {
        return (
            unknown_eval(CapacityCheckKind::ValkeyMemory, false),
            Vec::new(),
        );
    };
    let refuse_percent = deps
        .env
        .get_non_empty("TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(85.0);

    let info_res: Result<Result<String, _>, _> =
        tokio::time::timeout(READ_TIMEOUT, valkey.client().info::<String>(None)).await;
    let Ok(Ok(info_str)) = info_res else {
        return (
            unknown_eval(CapacityCheckKind::ValkeyMemory, false),
            Vec::new(),
        );
    };
    let Some((used_bytes, max_bytes)) = parse_valkey_info_memory(&info_str) else {
        return (
            unknown_eval(CapacityCheckKind::ValkeyMemory, false),
            Vec::new(),
        );
    };

    let sample = CapacitySampleReading {
        check: CapacityCheckKind::ValkeyMemory.check_slug(),
        scope: "valkey".to_string(),
        value: used_bytes as f64,
        limit: (max_bytes > 0).then_some(max_bytes as f64),
    };
    let eval = evaluate_valkey_memory_reading(
        "Valkey",
        used_bytes,
        max_bytes,
        refuse_percent,
        was_near_limit,
    );
    (eval, vec![sample])
}

pub(super) fn queue_thresholds_ms(queue: &str) -> (f64, f64) {
    match queue {
        "WorkerCritical"
        | "MonitorIngest"
        | "TelemetryMonitorEvaluation"
        | "RecordCreatedFollowUp" => (120_000.0, 30_000.0), // 2m / 30s
        "WorkerNotifications" => (300_000.0, 60_000.0), // 5m / 1m
        _ => (QUEUE_DEFAULT_NEAR_MS, 120_000.0),        // 10m / 2m
    }
}

pub(super) async fn read_queue_backlog_capacity(
    deps: &ExecutorDeps,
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
        return (
            unknown_eval(CapacityCheckKind::QueueBacklog, false),
            Vec::new(),
        );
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
    let mut worst_near: Option<(&'static str, f64, f64, bool)> = None;
    let mut longest: (&'static str, f64, f64) =
        (INSTANCE_CAPACITY_QUEUES[0], 0.0, QUEUE_DEFAULT_NEAR_MS);

    for queue in INSTANCE_CAPACITY_QUEUES {
        let wait_ms = wait_by_queue.get(queue).copied().unwrap_or(0.0);
        let (near_ms, healthy_below_ms) = queue_thresholds_ms(queue);
        samples.push(CapacitySampleReading {
            check: CapacityCheckKind::QueueBacklog.check_slug(),
            scope: queue.to_string(),
            value: wait_ms,
            limit: Some(QUEUE_DEFAULT_NEAR_MS),
        });

        if wait_ms > longest.1 {
            longest = (queue, wait_ms, near_ms);
        }
        let is_near = if was_near_limit {
            wait_ms >= healthy_below_ms
        } else {
            wait_ms >= near_ms
        };
        if is_near {
            let is_crit = wait_ms >= QUEUE_CRITICAL_FIX_MS;
            let ratio = wait_ms / near_ms;
            let replace = match worst_near {
                None => true,
                Some((_, prev_wait, prev_near, prev_crit)) => {
                    (is_crit && !prev_crit)
                        || (is_crit == prev_crit && ratio > prev_wait / prev_near)
                }
            };
            if replace {
                worst_near = Some((queue, wait_ms, near_ms, is_crit));
            }
        }
    }

    let eval = if let Some((queue, wait_ms, near_ms, is_critical)) = worst_near {
        let dur_str = format_duration_ms(wait_ms);
        let pct = ((wait_ms / near_ms) * 100.0).min(999.0);
        CapacityEvaluation {
            kind: CapacityCheckKind::QueueBacklog,
            is_enabled: true,
            is_not_applicable: false,
            state: CapacityState::NearLimit,
            is_critical,
            observed_percent: Some(pct),
            threshold_percent: Some(100),
            subject: format!(
                "ACTION REQUIRED: Background jobs are falling behind (the {queue} queue's oldest job has waited {dur_str})"
            ),
            measure: format!(
                "The oldest waiting job on queue {queue} has waited {dur_str}."
            ),
            forecast: None,
            limit_summary: format!(
                "Warning threshold for {queue} is {} (critical at 1h).",
                format_duration_ms(near_ms)
            ),
            remediation: CapacityCheckKind::QueueBacklog
                .default_remediation()
                .to_string(),
            metadata: json!({
                "state": "near-limit",
                "queue": queue,
                "oldestWaitingMs": wait_ms,
                "nearLimitMs": near_ms,
            }),
        }
    } else {
        CapacityEvaluation {
            kind: CapacityCheckKind::QueueBacklog,
            is_enabled: true,
            is_not_applicable: false,
            state: CapacityState::Healthy,
            is_critical: false,
            observed_percent: Some(((longest.1 / longest.2) * 100.0).min(100.0)),
            threshold_percent: Some(100),
            subject: "Background jobs capacity".to_string(),
            measure: format!(
                "Longest ready job wait is {} on {}.",
                format_duration_ms(longest.1),
                longest.0
            ),
            forecast: None,
            limit_summary: "All monitored queues are draining within thresholds.".to_string(),
            remediation: CapacityCheckKind::QueueBacklog
                .default_remediation()
                .to_string(),
            metadata: json!({
                "state": "healthy",
                "queue": longest.0,
                "oldestWaitingMs": longest.1,
            }),
        }
    };

    (eval, samples)
}

pub(super) async fn read_postgres_connections_capacity(
    deps: &ExecutorDeps,
    was_near_limit: bool,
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

    let Ok(Ok(row)) = tokio::time::timeout(READ_TIMEOUT, query_fut).await else {
        return (
            unknown_eval(CapacityCheckKind::PostgresConnections, false),
            Vec::new(),
        );
    };

    let max_conn: i32 = row.try_get("max_connections").unwrap_or(0);
    let reserved: i32 = row.try_get("reserved_connections").unwrap_or(0);
    let backends: i64 = row.try_get("backends").unwrap_or(0);
    if max_conn <= 0 {
        return (
            unknown_eval(CapacityCheckKind::PostgresConnections, false),
            Vec::new(),
        );
    }

    let usable = i64::from((max_conn - reserved).max(1));
    let percent = ((backends.max(0) as f64) / (usable as f64)) * 100.0;
    let is_near = if was_near_limit {
        percent >= 70.0
    } else {
        percent >= 80.0
    };
    let is_critical = percent >= 90.0;
    let state = if is_near {
        CapacityState::NearLimit
    } else {
        CapacityState::Healthy
    };
    let pct_str = format_percent(percent);

    let sample = CapacitySampleReading {
        check: CapacityCheckKind::PostgresConnections.check_slug(),
        scope: "postgres".to_string(),
        value: backends.max(0) as f64,
        limit: Some(usable as f64),
    };

    let eval = CapacityEvaluation {
        kind: CapacityCheckKind::PostgresConnections,
        is_enabled: true,
        is_not_applicable: false,
        state,
        is_critical: is_near && is_critical,
        observed_percent: Some(percent),
        threshold_percent: Some(80),
        subject: format!(
            "ACTION REQUIRED: PostgreSQL is near its connection limit ({pct_str} in use)"
        ),
        measure: format!(
            "{backends} of {usable} usable PostgreSQL connections are in use ({pct_str})."
        ),
        forecast: None,
        limit_summary: format!(
            "max_connections is {max_conn} ({reserved} reserved); warning at 80%, critical at 90%."
        ),
        remediation: CapacityCheckKind::PostgresConnections
            .default_remediation()
            .to_string(),
        metadata: json!({
            "state": state,
            "backends": backends,
            "usableConnections": usable,
            "maxConnections": max_conn,
            "percent": percent,
        }),
    };

    (eval, vec![sample])
}

pub(super) async fn read_postgres_disk_capacity(
    deps: &ExecutorDeps,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let Some(total_bytes) = deps
        .env
        .get_non_empty("POSTGRES_VOLUME_SIZE_BYTES")
        .and_then(|raw| parse_byte_quantity(&raw))
    else {
        return (
            unknown_eval(CapacityCheckKind::PostgresDisk, true),
            Vec::new(),
        );
    };

    let db_size_fut = sqlx::query_scalar::<_, i64>(
        r#"SELECT COALESCE(sum(pg_database_size(oid)), 0)::bigint
           FROM pg_database
           WHERE has_database_privilege(oid, 'CONNECT')"#,
    )
    .fetch_one(&deps.pool);
    let Ok(Ok(db_bytes_i64)) = tokio::time::timeout(READ_TIMEOUT, db_size_fut).await else {
        return (
            unknown_eval(CapacityCheckKind::PostgresDisk, false),
            Vec::new(),
        );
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
        .min(total_bytes);
    let percent = ((used_bytes as f64) / (total_bytes as f64)) * 100.0;
    let is_near = if was_near_limit {
        percent >= 75.0
    } else {
        percent >= 80.0
    };
    let is_critical = percent >= 90.0;
    let state = if is_near {
        CapacityState::NearLimit
    } else {
        CapacityState::Healthy
    };
    let pct_str = format_percent(percent);

    let subject = if is_critical {
        format!("ACTION REQUIRED: PostgreSQL's disk is almost full ({pct_str} used)")
    } else {
        format!("ACTION REQUIRED: PostgreSQL's disk is near its limit ({pct_str} used)")
    };

    let sample = CapacitySampleReading {
        check: CapacityCheckKind::PostgresDisk.check_slug(),
        scope: "postgres-volume".to_string(),
        value: used_bytes as f64,
        limit: Some(total_bytes as f64),
    };

    let eval = CapacityEvaluation {
        kind: CapacityCheckKind::PostgresDisk,
        is_enabled: true,
        is_not_applicable: false,
        state,
        is_critical: is_near && is_critical,
        observed_percent: Some(percent),
        threshold_percent: Some(80),
        subject,
        measure: format!(
            "PostgreSQL is using {} of {} ({pct_str}).",
            format_bytes(used_bytes),
            format_bytes(total_bytes)
        ),
        forecast: None,
        limit_summary: "Warning triggers at 80% disk usage and critical at 90%.".to_string(),
        remediation: CapacityCheckKind::PostgresDisk
            .default_remediation()
            .to_string(),
        metadata: json!({
            "state": state,
            "usedBytes": used_bytes,
            "totalBytes": total_bytes,
            "percent": percent,
        }),
    };

    (eval, vec![sample])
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

pub(super) async fn read_clickhouse_disk_capacity(
    deps: &ExecutorDeps,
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
    if !is_enabled {
        let mut ev = unknown_eval(CapacityCheckKind::ClickHouseDisk, false);
        ev.is_enabled = false;
        return (ev, Vec::new());
    }

    let Some(ref ch) = deps.clickhouse else {
        return (
            unknown_eval(CapacityCheckKind::ClickHouseDisk, false),
            Vec::new(),
        );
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
        return (
            unknown_eval(CapacityCheckKind::ClickHouseDisk, false),
            Vec::new(),
        );
    };
    if disks.is_empty() {
        return (
            unknown_eval(CapacityCheckKind::ClickHouseDisk, false),
            Vec::new(),
        );
    }

    // Load 14-day sample history for fallback growth forecast (bounded so an anomalous
    // sample backlog cannot pull an unbounded result set).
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

    let near_pct = f64::from(near_threshold_i32);
    let healthy_below = f64::from((near_threshold_i32 - 5).max(1));
    let critical_pct = f64::from(near_threshold_i32.max(90));

    let mut samples = Vec::with_capacity(disks.len());
    let mut best_choice: Option<(u8, f64, CapacityEvaluation)> = None;

    for disk in disks {
        let used_bytes = disk
            .total_space
            .saturating_sub(disk.free_space)
            .min(disk.total_space);
        let percent = ((used_bytes as f64) / (disk.total_space as f64)) * 100.0;
        let scope = [disk.host.trim(), disk.disk_name.trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !scope.is_empty() && scope.len() <= 500 {
            samples.push(CapacitySampleReading {
                check: CapacityCheckKind::ClickHouseDisk.check_slug(),
                scope: scope.clone(),
                value: used_bytes as f64,
                limit: Some(disk.total_space as f64),
            });
        }

        let days_left = history_by_scope.get(&scope).and_then(|pts| {
            forecast_days_until_full(pts, used_bytes as f64, disk.total_space as f64)
        });

        let pct_near = if was_near_limit {
            percent >= healthy_below
        } else {
            percent >= near_pct
        };
        let forecast_near =
            days_left.is_some_and(|d| if was_near_limit { d < 21.0 } else { d < 14.0 });
        let is_near = pct_near || forecast_near;
        let is_critical = percent >= critical_pct || days_left.is_some_and(|d| d < 3.0);
        let level: u8 = if is_near && is_critical {
            2
        } else if is_near {
            1
        } else {
            0
        };

        let pct_str = format_percent(percent);
        let forecast_text = days_left.map(|d| {
            let rounded = d.round().max(0.0) as u64;
            if rounded == 0 {
                "Estimated to fill in less than 1 day at current growth.".to_string()
            } else if rounded == 1 {
                "Estimated to fill in about 1 day at current growth.".to_string()
            } else {
                format!("Estimated to fill in about {rounded} days at current growth.")
            }
        });

        let subject = if forecast_near && percent < critical_pct {
            let days_str = match days_left.map(|d| d.round().max(1.0) as u64) {
                Some(1) => "1 day".to_string(),
                Some(d) => format!("{d} days"),
                None => "under 14 days".to_string(),
            };
            format!("ACTION REQUIRED: ClickHouse's disk fills in about {days_str} ({pct_str} used)")
        } else if is_critical {
            format!("ACTION REQUIRED: ClickHouse's disk is almost full ({pct_str} used)")
        } else {
            format!("ACTION REQUIRED: ClickHouse's disk is near its limit ({pct_str} used)")
        };

        let ev = CapacityEvaluation {
            kind: CapacityCheckKind::ClickHouseDisk,
            is_enabled: true,
            is_not_applicable: false,
            state: if is_near {
                CapacityState::NearLimit
            } else {
                CapacityState::Healthy
            },
            is_critical: is_near && is_critical,
            observed_percent: Some(percent),
            threshold_percent: Some(near_threshold_i32),
            subject,
            measure: format!(
                "ClickHouse disk {} is using {} of {} ({pct_str}).",
                scope,
                format_bytes(used_bytes),
                format_bytes(disk.total_space)
            ),
            forecast: forecast_text,
            limit_summary: format!(
                "Warning triggers at {near_threshold_i32}% (or <14 days forecast); critical at {:.0}% (or <3 days).",
                critical_pct
            ),
            remediation: CapacityCheckKind::ClickHouseDisk
                .default_remediation()
                .to_string(),
            metadata: json!({
                "state": if is_near { "near-limit" } else { "healthy" },
                "scope": scope,
                "usedBytes": used_bytes,
                "totalBytes": disk.total_space,
                "percent": percent,
                "daysUntilFull": days_left,
            }),
        };

        let replace = match best_choice {
            None => true,
            Some((prev_lvl, prev_pct, _)) => {
                level > prev_lvl || (level == prev_lvl && percent > prev_pct)
            }
        };
        if replace {
            best_choice = Some((level, percent, ev));
        }
    }

    match best_choice {
        Some((_, _, ev)) => (ev, samples),
        None => (
            unknown_eval(CapacityCheckKind::ClickHouseDisk, false),
            samples,
        ),
    }
}

pub(super) async fn read_probe_backlog_capacity(
    deps: &ExecutorDeps,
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
        return (
            unknown_eval(CapacityCheckKind::ProbeBacklog, false),
            Vec::new(),
        );
    };

    if probe_rows.is_empty() {
        return (
            unknown_eval(CapacityCheckKind::ProbeBacklog, true),
            Vec::new(),
        );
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
                .unwrap_or_else(|| id.to_string());
            connected_ids.push(id);
            names_by_id.insert(id, name);
        }
    }

    if connected_ids.is_empty() {
        // Global probes exist but none are connected -> hold state (Unknown, not applicable = false).
        return (
            unknown_eval(CapacityCheckKind::ProbeBacklog, false),
            Vec::new(),
        );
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
        return (
            unknown_eval(CapacityCheckKind::ProbeBacklog, false),
            Vec::new(),
        );
    };

    let mut samples = Vec::new();
    let mut total_monitors: i64 = 0;
    let mut worst: Option<(Uuid, String, i32, i32, f64, bool)> = None;

    for row in count_rows {
        let Ok(pid) = row.try_get::<Uuid, _>("probeId") else {
            continue;
        };
        let monitors: i32 = row.try_get("monitors").unwrap_or(0);
        let late: i32 = row.try_get("late").unwrap_or(0);
        total_monitors += i64::from(monitors.max(0));

        if monitors > 0 {
            let ten_pct = ((f64::from(monitors) * 0.10).ceil() as i32).max(10);
            samples.push(CapacitySampleReading {
                check: CapacityCheckKind::ProbeBacklog.check_slug(),
                scope: pid.to_string(),
                value: f64::from(late.min(monitors).max(0)),
                limit: Some(f64::from(ten_pct)),
            });

            let pct = (f64::from(late.max(0)) / f64::from(monitors)) * 100.0;
            let is_near = if was_near_limit {
                pct >= 2.0
            } else {
                pct >= 10.0 && late >= 10
            };
            let name = names_by_id
                .get(&pid)
                .cloned()
                .unwrap_or_else(|| pid.to_string());
            let replace = match worst {
                None => true,
                Some((_, _, _, _, prev_pct, prev_near)) => {
                    (is_near && !prev_near) || (is_near == prev_near && pct > prev_pct)
                }
            };
            if replace {
                worst = Some((pid, name, monitors, late, pct, is_near));
            }
        }
    }

    if total_monitors == 0 {
        return (
            CapacityEvaluation {
                kind: CapacityCheckKind::ProbeBacklog,
                is_enabled: true,
                is_not_applicable: false,
                state: CapacityState::Healthy,
                is_critical: false,
                observed_percent: Some(0.0),
                threshold_percent: Some(10),
                subject: "Global probes capacity".to_string(),
                measure: "No global probe has a monitor to check yet.".to_string(),
                forecast: None,
                limit_summary:
                    "Warning triggers when at least 10% and 10 monitors are >5 minutes late."
                        .to_string(),
                remediation: CapacityCheckKind::ProbeBacklog
                    .default_remediation()
                    .to_string(),
                metadata: json!({ "state": "healthy", "connectedProbes": connected_ids.len(), "monitors": 0 }),
            },
            samples,
        );
    }

    let eval = if let Some((pid, name, monitors, late, pct, is_near)) = worst {
        let pct_str = format_percent(pct);
        CapacityEvaluation {
            kind: CapacityCheckKind::ProbeBacklog,
            is_enabled: true,
            is_not_applicable: false,
            state: if is_near {
                CapacityState::NearLimit
            } else {
                CapacityState::Healthy
            },
            is_critical: false, // Probe backlog never escalates to critical.
            observed_percent: Some(pct),
            threshold_percent: Some(10),
            subject: format!(
                "ACTION REQUIRED: Global probe {name} is falling behind its monitors ({pct_str} late)"
            ),
            measure: format!(
                "Global probe {name} has {late} of {monitors} monitors late by more than 5 minutes ({pct_str})."
            ),
            forecast: None,
            limit_summary: "Warning triggers at >= 10% late (min 10 monitors) and clears below 2%.".to_string(),
            remediation: CapacityCheckKind::ProbeBacklog
                .default_remediation()
                .to_string(),
            metadata: json!({
                "state": if is_near { "near-limit" } else { "healthy" },
                "probeId": pid.to_string(),
                "probeName": name,
                "monitors": monitors,
                "late": late,
                "percent": pct,
            }),
        }
    } else {
        unknown_eval(CapacityCheckKind::ProbeBacklog, false)
    };

    (eval, samples)
}
