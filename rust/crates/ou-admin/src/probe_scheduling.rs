//! `GET /metrics/probe-scheduling` (#10819, `App/API/Metrics.ts` &
//! `Common/Server/Utils/Probe/ProbeSchedulingFleetMetrics.ts`):
//! unauthenticated JSON fleet scheduling metrics combining live PostgreSQL
//! `"Probe"` & `"MonitorProbe"` scheduling state with Valkey replica snapshots.

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row as _};

use crate::AdminState;

/// Valkey cache key storing serialized probe scheduling snapshots (`PROBE_SCHEDULING_METRICS_KEY`).
pub const PROBE_SCHEDULING_METRICS_KEY: &str = "probe-scheduling-metrics";

/// One replica's anonymized view, matching Node's `ProbeSchedulingReplicaView`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSchedulingReplicaView {
    /// Work-lane queue depth.
    pub queue_depth: u64,
    /// Work-lane currently running requests.
    pub running: u64,
    /// Work-lane concurrency slots.
    pub slots: u64,
    /// Work-lane P95 slot wait in milliseconds.
    pub slot_wait_p95_ms: f64,
    /// Refused probe requests in the last minute.
    pub refused_last_minute: u64,
    /// Reconnect hints issued in the last minute.
    pub reconnects_asked_last_minute: u64,
    /// Monitor-test lane queue depth.
    pub monitor_test_queue_depth: u64,
    /// Monitors handed out by this replica in the last minute.
    pub monitors_handed_out_last_minute: u64,
    /// P95 dispatch lag in seconds.
    pub dispatch_lag_p95_seconds: f64,
}

/// Fleet-wide probe scheduling view matching Node's `ProbeSchedulingFleetView`
/// plus live PostgreSQL `"Probe"` and `"MonitorProbe"` counts.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSchedulingFleetView {
    /// Number of reporting app replicas.
    pub replicas_reporting: u64,
    /// Whether Valkey fleet metrics were readable.
    pub fleet_wide: bool,
    /// Measurement window in seconds (60).
    pub window_seconds: u64,
    /// Combined work-lane queue depth (Valkey replicas + overdue enabled `MonitorProbe` rows).
    pub queue_depth: u64,
    /// Currently running probe work requests.
    pub running: u64,
    /// Total probe work slots across reporting replicas.
    pub slots: u64,
    /// Worst-replica P95 slot wait in milliseconds.
    pub slot_wait_p95_ms: f64,
    /// Worst-replica max slot wait in milliseconds.
    pub slot_wait_max_ms: f64,
    /// Total probe refusals per minute across all lanes.
    pub refusals_per_minute: u64,
    /// Total reconnect hints issued per minute across all lanes.
    pub reconnects_asked_per_minute: u64,
    /// Monitor test lane queue depth.
    pub monitor_test_queue_depth: u64,
    /// Monitor test lane slots.
    pub monitor_test_slots: u64,
    /// Monitor test lane refusals per minute.
    pub monitor_test_refusals_per_minute: u64,
    /// Monitor test lane reconnects per minute.
    pub monitor_test_reconnects_asked_per_minute: u64,
    /// Isolated `/monitor/list` lane queue depth.
    pub monitor_list_queue_depth: u64,
    /// Isolated `/monitor/list` lane slots.
    pub monitor_list_slots: u64,
    /// Isolated `/monitor/list` lane refusals per minute.
    pub monitor_list_refusals_per_minute: u64,
    /// Isolated `/monitor/list` lane reconnects per minute.
    pub monitor_list_reconnects_asked_per_minute: u64,
    /// Isolated `/probe/network-device/list` lane queue depth.
    pub network_devices_queue_depth: u64,
    /// Isolated `/probe/network-device/list` lane slots.
    pub network_devices_slots: u64,
    /// Isolated `/probe/network-device/list` lane refusals per minute.
    pub network_devices_refusals_per_minute: u64,
    /// Isolated `/probe/network-device/list` lane reconnects per minute.
    pub network_devices_reconnects_asked_per_minute: u64,
    /// Monitors pinged/handed out in the last minute.
    pub monitors_handed_out_per_minute: u64,
    /// Median dispatch lag in seconds for overdue enabled monitor-probes.
    pub dispatch_lag_p50_seconds: f64,
    /// P95 dispatch lag in seconds for overdue enabled monitor-probes.
    pub dispatch_lag_p95_seconds: f64,
    /// Max dispatch lag in seconds for overdue enabled monitor-probes.
    pub dispatch_lag_max_seconds: f64,
    /// Monitors handed out at least one full interval late (or probes with `checksLateSince`).
    pub monitors_late_by_an_interval_per_minute: u64,
    /// Test monitor runs handed out per minute.
    pub monitor_tests_handed_out_per_minute: u64,
    /// P95 monitor test wait in seconds.
    pub monitor_test_wait_p95_seconds: f64,
    /// Max monitor test wait in seconds.
    pub monitor_test_wait_max_seconds: f64,
    /// Per-replica anonymized breakdown.
    pub replicas: Vec<ProbeSchedulingReplicaView>,
    /// Live total non-deleted `"Probe"` count.
    pub probes_total: u64,
    /// Live connected `"Probe"` count.
    pub probes_connected: u64,
    /// Live enabled `"MonitorProbe"` count.
    pub monitor_probes_enabled: u64,
    /// Live overdue enabled `"MonitorProbe"` count (`nextPingAt <= NOW()`).
    pub overdue_monitor_probes: u64,
}

impl Default for ProbeSchedulingFleetView {
    fn default() -> Self {
        Self {
            replicas_reporting: 1,
            fleet_wide: false,
            window_seconds: 60,
            queue_depth: 0,
            running: 0,
            slots: 0,
            slot_wait_p95_ms: 0.0,
            slot_wait_max_ms: 0.0,
            refusals_per_minute: 0,
            reconnects_asked_per_minute: 0,
            monitor_test_queue_depth: 0,
            monitor_test_slots: 0,
            monitor_test_refusals_per_minute: 0,
            monitor_test_reconnects_asked_per_minute: 0,
            monitor_list_queue_depth: 0,
            monitor_list_slots: 0,
            monitor_list_refusals_per_minute: 0,
            monitor_list_reconnects_asked_per_minute: 0,
            network_devices_queue_depth: 0,
            network_devices_slots: 0,
            network_devices_refusals_per_minute: 0,
            network_devices_reconnects_asked_per_minute: 0,
            monitors_handed_out_per_minute: 0,
            dispatch_lag_p50_seconds: 0.0,
            dispatch_lag_p95_seconds: 0.0,
            dispatch_lag_max_seconds: 0.0,
            monitors_late_by_an_interval_per_minute: 0,
            monitor_tests_handed_out_per_minute: 0,
            monitor_test_wait_p95_seconds: 0.0,
            monitor_test_wait_max_seconds: 0.0,
            replicas: Vec::new(),
            probes_total: 0,
            probes_connected: 0,
            monitor_probes_enabled: 0,
            overdue_monitor_probes: 0,
        }
    }
}

fn round2(val: f64) -> f64 {
    if !val.is_finite() || val < 0.0 {
        return 0.0;
    }
    (val * 100.0).round() / 100.0
}

fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((sorted.len() as f64) * p).ceil().max(1.0) as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    round2(sorted[idx])
}

async fn apply_postgres_metrics(pool: &PgPool, view: &mut ProbeSchedulingFleetView) {
    if let Ok(Some(row)) = sqlx::query(
        r#"
        SELECT
            COUNT(*) AS total_probes,
            COUNT(*) FILTER (WHERE LOWER(COALESCE("connectionStatus", '')) = 'connected') AS connected_probes,
            COUNT(*) FILTER (WHERE "checksLateSince" IS NOT NULL) AS late_probes
        FROM "Probe"
        WHERE "deletedAt" IS NULL
        "#,
    )
    .fetch_optional(pool)
    .await
    {
        view.probes_total =
            u64::try_from(row.try_get::<i64, _>("total_probes").unwrap_or(0).max(0)).unwrap_or(0);
        view.probes_connected =
            u64::try_from(row.try_get::<i64, _>("connected_probes").unwrap_or(0).max(0))
                .unwrap_or(0);
        let late_probes =
            u64::try_from(row.try_get::<i64, _>("late_probes").unwrap_or(0).max(0)).unwrap_or(0);
        view.monitors_late_by_an_interval_per_minute = view
            .monitors_late_by_an_interval_per_minute
            .saturating_add(late_probes);
    }

    if let Ok(Some(row)) = sqlx::query(
        r#"
        SELECT
            COUNT(*) FILTER (WHERE "isEnabled" = true) AS enabled_cnt,
            COUNT(*) FILTER (WHERE "isEnabled" = true AND "nextPingAt" IS NOT NULL AND "nextPingAt" <= NOW()) AS overdue_cnt,
            COUNT(*) FILTER (WHERE "isEnabled" = true AND "lastPingAt" >= NOW() - INTERVAL '1 minute') AS recent_pings_cnt
        FROM "MonitorProbe"
        WHERE "deletedAt" IS NULL
        "#,
    )
    .fetch_optional(pool)
    .await
    {
        let enabled =
            u64::try_from(row.try_get::<i64, _>("enabled_cnt").unwrap_or(0).max(0)).unwrap_or(0);
        let overdue =
            u64::try_from(row.try_get::<i64, _>("overdue_cnt").unwrap_or(0).max(0)).unwrap_or(0);
        let recent_pings =
            u64::try_from(row.try_get::<i64, _>("recent_pings_cnt").unwrap_or(0).max(0))
                .unwrap_or(0);
        view.monitor_probes_enabled = enabled;
        view.overdue_monitor_probes = overdue;
        view.queue_depth = view.queue_depth.saturating_add(overdue);
        view.monitors_handed_out_per_minute = view
            .monitors_handed_out_per_minute
            .saturating_add(recent_pings);
    }

    if let Ok(lags) = sqlx::query_scalar::<_, f64>(
        r#"
        SELECT EXTRACT(EPOCH FROM (NOW() - "nextPingAt"))::double precision AS lag_secs
        FROM "MonitorProbe"
        WHERE "deletedAt" IS NULL
          AND "isEnabled" = true
          AND "nextPingAt" IS NOT NULL
          AND "nextPingAt" <= NOW()
        ORDER BY lag_secs ASC
        LIMIT 2000
        "#,
    )
    .fetch_all(pool)
    .await
    {
        if !lags.is_empty() {
            let mut clean: Vec<f64> = lags
                .into_iter()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .collect();
            clean.sort_by(|a, b| a.total_cmp(b));
            if let Some(&max_lag) = clean.last() {
                view.dispatch_lag_p50_seconds = view
                    .dispatch_lag_p50_seconds
                    .max(percentile_sorted(&clean, 0.50));
                view.dispatch_lag_p95_seconds = view
                    .dispatch_lag_p95_seconds
                    .max(percentile_sorted(&clean, 0.95));
                view.dispatch_lag_max_seconds = view.dispatch_lag_max_seconds.max(round2(max_lag));
            }
        }
    }
}

fn merge_valkey_replica_json(view: &mut ProbeSchedulingFleetView, raw: &str) {
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    let replicas_val = match parsed {
        Value::Array(arr) => arr,
        Value::Object(ref map) => {
            if let Some(Value::Array(arr)) = map.get("replicas") {
                arr.clone()
            } else {
                map.values().cloned().collect()
            }
        }
        _ => return,
    };

    let mut count = 0u64;
    for entry in replicas_val {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let u64_f = |k: &str| obj.get(k).and_then(Value::as_u64).unwrap_or(0);
        let f64_f = |k: &str| obj.get(k).and_then(Value::as_f64).unwrap_or(0.0);

        let rv = ProbeSchedulingReplicaView {
            queue_depth: u64_f("queueDepth"),
            running: u64_f("running"),
            slots: u64_f("slots"),
            slot_wait_p95_ms: round2(f64_f("slotWaitP95Ms")),
            refused_last_minute: u64_f("refusedLastMinute"),
            reconnects_asked_last_minute: u64_f("reconnectsAskedLastMinute"),
            monitor_test_queue_depth: u64_f("monitorTestQueueDepth"),
            monitors_handed_out_last_minute: u64_f("monitorsHandedOutLastMinute"),
            dispatch_lag_p95_seconds: round2(f64_f("dispatchLagP95Seconds")),
        };
        view.queue_depth = view.queue_depth.saturating_add(rv.queue_depth);
        view.running = view.running.saturating_add(rv.running);
        view.slots = view.slots.saturating_add(rv.slots);
        view.slot_wait_p95_ms = view.slot_wait_p95_ms.max(rv.slot_wait_p95_ms);
        view.slot_wait_max_ms = view.slot_wait_max_ms.max(round2(f64_f("slotWaitMaxMs")));
        view.refusals_per_minute = view
            .refusals_per_minute
            .saturating_add(rv.refused_last_minute);
        view.reconnects_asked_per_minute = view
            .reconnects_asked_per_minute
            .saturating_add(rv.reconnects_asked_last_minute);
        view.monitor_test_queue_depth = view
            .monitor_test_queue_depth
            .saturating_add(rv.monitor_test_queue_depth);
        view.monitors_handed_out_per_minute = view
            .monitors_handed_out_per_minute
            .saturating_add(rv.monitors_handed_out_last_minute);
        view.dispatch_lag_p95_seconds = view
            .dispatch_lag_p95_seconds
            .max(rv.dispatch_lag_p95_seconds);
        view.replicas.push(rv);
        count = count.saturating_add(1);
    }
    if count > 0 {
        view.replicas_reporting = count;
    }
}

/// Computes live [`ProbeSchedulingFleetView`] from PostgreSQL `"Probe"`/`"MonitorProbe"`
/// and Valkey (when configured).
pub async fn collect_probe_scheduling_metrics(state: &AdminState) -> ProbeSchedulingFleetView {
    let mut view = ProbeSchedulingFleetView::default();

    if let Some(cache) = state.cache_backend() {
        let key = state.probe_scheduling_cache_key();
        match cache.get(key).await {
            Ok(Some(raw)) => {
                view.fleet_wide = true;
                merge_valkey_replica_json(&mut view, &raw);
            }
            Ok(None) => {
                view.fleet_wide = true;
            }
            Err(_) => {
                view.fleet_wide = false;
            }
        }
    }

    if let Some(pool) = state.postgres_pool() {
        apply_postgres_metrics(pool, &mut view).await;
    }

    view
}

/// `GET /metrics/probe-scheduling`.
pub(crate) async fn handle(State(state): State<AdminState>) -> Response {
    let view = collect_probe_scheduling_metrics(&state).await;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let body = serde_json::to_string(&view).unwrap_or_else(|_| "{}".to_string());
    (StatusCode::OK, headers, body).into_response()
}
