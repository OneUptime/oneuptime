//! `GET /metrics/probe-scheduling` (#10819, `App/API/Metrics.ts` &
//! `Common/Server/Utils/Probe/ProbeSchedulingFleetMetrics.ts`): every App replica's
//! probe scheduling view, added up as Node adds them up. Each replica that serves probes
//! writes its view into the `probe-scheduling-metrics` hash every ten seconds; a read
//! adds up the views written in the last 30 seconds, a replica that stopped dropping out.
//! Queue depths, slots and counts are summed; waits and lateness are the worst replica's.
//!
//! `queueDepth`, which KEDA scales the App on, is the requests waiting for a slot in the
//! work, monitor-list and network-devices lanes, as Node's is. The live `"Probe"` and
//! `"MonitorProbe"` counts, the checks due now among them (`overdueMonitorProbes`), are
//! added beside Node's fields.

use axum::extract::State;
use axum::response::Response;
use ou_cache::{CacheBackend, CacheStructures};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row as _};

use crate::answers::json_ok;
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
    /// Requests waiting for a slot in the work, monitor-list and network-devices lanes.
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
    /// Monitors handed out per minute.
    pub monitors_handed_out_per_minute: u64,
    /// Median dispatch lag in seconds (the worst replica's).
    pub dispatch_lag_p50_seconds: f64,
    /// P95 dispatch lag in seconds (the worst replica's).
    pub dispatch_lag_p95_seconds: f64,
    /// Max dispatch lag in seconds (the worst replica's).
    pub dispatch_lag_max_seconds: f64,
    /// Monitors handed out at least one full interval late, per minute.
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

/// Cached PostgreSQL probe/monitor-probe counts kept briefly in memory so unauthenticated
/// scrapes of `/metrics/probe-scheduling` cannot amplify load onto PostgreSQL.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ProbeSchedulingPgCounts {
    pub(crate) probes_total: u64,
    pub(crate) probes_connected: u64,
    pub(crate) monitor_probes_enabled: u64,
    pub(crate) overdue_monitor_probes: u64,
}

const PROBE_SCHEDULING_PG_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(10);

async fn apply_postgres_metrics(
    pool: &PgPool,
    cache: &parking_lot::Mutex<Option<(std::time::Instant, ProbeSchedulingPgCounts)>>,
    view: &mut ProbeSchedulingFleetView,
) {
    let now = std::time::Instant::now();
    if let Some((fetched_at, counts)) = *cache.lock() {
        if now.saturating_duration_since(fetched_at) < PROBE_SCHEDULING_PG_CACHE_TTL {
            view.probes_total = counts.probes_total;
            view.probes_connected = counts.probes_connected;
            view.monitor_probes_enabled = counts.monitor_probes_enabled;
            view.overdue_monitor_probes = counts.overdue_monitor_probes;
            return;
        }
    }

    let mut counts = ProbeSchedulingPgCounts::default();
    if let Ok(Some(row)) = sqlx::query(
        r#"
        SELECT
            COUNT(*) AS total_probes,
            COUNT(*) FILTER (WHERE LOWER(COALESCE("connectionStatus", '')) = 'connected') AS connected_probes
        FROM "Probe"
        WHERE "deletedAt" IS NULL
        "#,
    )
    .fetch_optional(pool)
    .await
    {
        counts.probes_total =
            u64::try_from(row.try_get::<i64, _>("total_probes").unwrap_or(0).max(0)).unwrap_or(0);
        counts.probes_connected =
            u64::try_from(row.try_get::<i64, _>("connected_probes").unwrap_or(0).max(0))
                .unwrap_or(0);
    }

    if let Ok(Some(row)) = sqlx::query(
        r#"
        SELECT
            COUNT(*) FILTER (WHERE "isEnabled" = true) AS enabled_cnt,
            COUNT(*) FILTER (WHERE "isEnabled" = true AND "nextPingAt" IS NOT NULL AND "nextPingAt" <= NOW()) AS overdue_cnt
        FROM "MonitorProbe"
        WHERE "deletedAt" IS NULL
        "#,
    )
    .fetch_optional(pool)
    .await
    {
        counts.monitor_probes_enabled =
            u64::try_from(row.try_get::<i64, _>("enabled_cnt").unwrap_or(0).max(0)).unwrap_or(0);
        counts.overdue_monitor_probes =
            u64::try_from(row.try_get::<i64, _>("overdue_cnt").unwrap_or(0).max(0)).unwrap_or(0);
    }

    *cache.lock() = Some((std::time::Instant::now(), counts));
    view.probes_total = counts.probes_total;
    view.probes_connected = counts.probes_connected;
    view.monitor_probes_enabled = counts.monitor_probes_enabled;
    view.overdue_monitor_probes = counts.overdue_monitor_probes;
}

/// A replica's view of one lane: what it holds and what it refused.
#[derive(Debug, Clone, Copy, Default)]
struct LaneView {
    running: f64,
    waiting: f64,
    slots: f64,
    slot_wait_p95_ms: f64,
    slot_wait_max_ms: f64,
    refused: f64,
    reconnects_asked: f64,
}

fn number(value: Option<&Value>) -> f64 {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
}

fn lane_view(view: &Value, lane: &str) -> LaneView {
    let Some(lane) = view.get("lanes").and_then(|lanes| lanes.get(lane)) else {
        return LaneView::default();
    };
    LaneView {
        running: number(lane.get("running")),
        waiting: number(lane.get("waiting")),
        slots: number(lane.get("maxConcurrentRequests")),
        slot_wait_p95_ms: number(lane.pointer("/slotWaitMs/p95")),
        slot_wait_max_ms: number(lane.pointer("/slotWaitMs/max")),
        refused: number(lane.get("refused")),
        reconnects_asked: number(lane.get("reconnectsAsked")),
    }
}

fn whole(value: f64) -> u64 {
    if value.is_finite() && value > 0.0 {
        value.round() as u64
    } else {
        0
    }
}

/// Adds up the replicas' views as Node does (`aggregateProbeScheduling`): counts summed,
/// per minute whatever the window, waits and lateness the worst replica's.
pub fn aggregate_probe_scheduling(views: &[Value], fleet_wide: bool) -> ProbeSchedulingFleetView {
    let window_seconds = views
        .first()
        .and_then(|view| view.get("windowSeconds"))
        .and_then(Value::as_u64)
        .filter(|seconds| *seconds > 0)
        .unwrap_or(60);
    let per_minute = 60.0 / window_seconds.max(1) as f64;
    let mut out = ProbeSchedulingFleetView {
        replicas_reporting: views.len() as u64,
        fleet_wide,
        window_seconds,
        ..ProbeSchedulingFleetView::default()
    };
    let mut refusals = 0.0;
    let mut reconnects = 0.0;
    let mut test_refusals = 0.0;
    let mut test_reconnects = 0.0;
    let mut list_refusals = 0.0;
    let mut list_reconnects = 0.0;
    let mut device_refusals = 0.0;
    let mut device_reconnects = 0.0;
    let mut handed_out = 0.0;
    let mut late_by_an_interval = 0.0;
    let mut tests_handed_out = 0.0;
    for view in views {
        let work = lane_view(view, "work");
        let list = lane_view(view, "monitor-list");
        let devices = lane_view(view, "network-devices");
        let tests = lane_view(view, "monitor-tests");
        let queue_depth = work.waiting + list.waiting + devices.waiting;
        let running = work.running + list.running + devices.running;
        let slot_wait_p95 = work
            .slot_wait_p95_ms
            .max(list.slot_wait_p95_ms)
            .max(devices.slot_wait_p95_ms);
        let slot_wait_max = work
            .slot_wait_max_ms
            .max(list.slot_wait_max_ms)
            .max(devices.slot_wait_max_ms);
        let refused = work.refused + list.refused + devices.refused + tests.refused;
        let asked_to_reconnect = work.reconnects_asked
            + list.reconnects_asked
            + devices.reconnects_asked
            + tests.reconnects_asked;
        let monitors_handed_out = number(view.get("monitorsHandedOut"));
        out.queue_depth += whole(queue_depth);
        out.running += whole(running);
        out.slots += whole(work.slots);
        out.slot_wait_p95_ms = out.slot_wait_p95_ms.max(slot_wait_p95);
        out.slot_wait_max_ms = out.slot_wait_max_ms.max(slot_wait_max);
        refusals += refused * per_minute;
        reconnects += asked_to_reconnect * per_minute;
        out.monitor_test_queue_depth += whole(tests.waiting);
        out.monitor_test_slots += whole(tests.slots);
        test_refusals += tests.refused * per_minute;
        test_reconnects += tests.reconnects_asked * per_minute;
        out.monitor_list_queue_depth += whole(list.waiting);
        out.monitor_list_slots += whole(list.slots);
        list_refusals += list.refused * per_minute;
        list_reconnects += list.reconnects_asked * per_minute;
        out.network_devices_queue_depth += whole(devices.waiting);
        out.network_devices_slots += whole(devices.slots);
        device_refusals += devices.refused * per_minute;
        device_reconnects += devices.reconnects_asked * per_minute;
        handed_out += monitors_handed_out * per_minute;
        out.dispatch_lag_p50_seconds = out
            .dispatch_lag_p50_seconds
            .max(number(view.pointer("/dispatchLagSeconds/p50")));
        out.dispatch_lag_p95_seconds = out
            .dispatch_lag_p95_seconds
            .max(number(view.pointer("/dispatchLagSeconds/p95")));
        out.dispatch_lag_max_seconds = out
            .dispatch_lag_max_seconds
            .max(number(view.pointer("/dispatchLagSeconds/max")));
        late_by_an_interval += number(view.get("monitorsLateByAnInterval")) * per_minute;
        tests_handed_out += number(view.get("monitorTestsHandedOut")) * per_minute;
        out.monitor_test_wait_p95_seconds = out
            .monitor_test_wait_p95_seconds
            .max(number(view.pointer("/monitorTestWaitSeconds/p95")));
        out.monitor_test_wait_max_seconds = out
            .monitor_test_wait_max_seconds
            .max(number(view.pointer("/monitorTestWaitSeconds/max")));
        out.replicas.push(ProbeSchedulingReplicaView {
            queue_depth: whole(queue_depth),
            running: whole(running),
            slots: whole(work.slots),
            slot_wait_p95_ms: round2(slot_wait_p95),
            refused_last_minute: whole(refused),
            reconnects_asked_last_minute: whole(asked_to_reconnect),
            monitor_test_queue_depth: whole(tests.waiting),
            monitors_handed_out_last_minute: whole(monitors_handed_out),
            dispatch_lag_p95_seconds: round2(number(view.pointer("/dispatchLagSeconds/p95"))),
        });
    }
    out.slot_wait_p95_ms = round2(out.slot_wait_p95_ms);
    out.slot_wait_max_ms = round2(out.slot_wait_max_ms);
    out.refusals_per_minute = whole(refusals);
    out.reconnects_asked_per_minute = whole(reconnects);
    out.monitor_test_refusals_per_minute = whole(test_refusals);
    out.monitor_test_reconnects_asked_per_minute = whole(test_reconnects);
    out.monitor_list_refusals_per_minute = whole(list_refusals);
    out.monitor_list_reconnects_asked_per_minute = whole(list_reconnects);
    out.network_devices_refusals_per_minute = whole(device_refusals);
    out.network_devices_reconnects_asked_per_minute = whole(device_reconnects);
    out.monitors_handed_out_per_minute = whole(handed_out);
    out.dispatch_lag_p50_seconds = round2(out.dispatch_lag_p50_seconds);
    out.dispatch_lag_p95_seconds = round2(out.dispatch_lag_p95_seconds);
    out.dispatch_lag_max_seconds = round2(out.dispatch_lag_max_seconds);
    out.monitors_late_by_an_interval_per_minute = whole(late_by_an_interval);
    out.monitor_tests_handed_out_per_minute = whole(tests_handed_out);
    out.monitor_test_wait_p95_seconds = round2(out.monitor_test_wait_p95_seconds);
    out.monitor_test_wait_max_seconds = round2(out.monitor_test_wait_max_seconds);
    // The busiest replica first.
    out.replicas
        .sort_by_key(|replica| std::cmp::Reverse(replica.queue_depth));
    out
}

/// Whether a value counts in JavaScript's sense: present, and not `null`, `false`, `0` or "".
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// A view as an App replica writes it (`isSnapshot`): anything else is dropped.
fn is_scheduling_view(view: &Value) -> bool {
    view.get("at").is_some_and(Value::is_number)
        && view.get("replica").is_some_and(Value::is_string)
        && view.get("lanes").is_some_and(Value::is_object)
        && is_truthy(view.get("dispatchLagSeconds"))
        && is_truthy(view.get("monitorTestWaitSeconds"))
}

/// A view written longer ago than this is a replica's that stopped (`STALE_AFTER_MS`).
const STALE_AFTER_MS: i64 = 30_000;

/// The views of the hash at `key` written in the last 30 seconds, and the fields that
/// held anything else, which are taken out (`readSnapshots`). `None` when the hash cannot
/// be read.
pub(crate) async fn read_views(
    cache: &dyn CacheBackend,
    key: &str,
    now_ms: i64,
) -> Option<Vec<Value>> {
    let entries = cache.hash_entries(key).await.ok()?;
    let mut views = Vec::with_capacity(entries.len());
    let mut stale = Vec::new();
    for (field, raw) in entries {
        match serde_json::from_str::<Value>(&raw) {
            Ok(view)
                if is_scheduling_view(&view)
                    && view
                        .get("at")
                        .and_then(Value::as_i64)
                        .is_some_and(|at| now_ms - at <= STALE_AFTER_MS) =>
            {
                views.push(view)
            }
            _ => stale.push(field),
        }
    }
    // Dropped at the next read if this fails.
    let _ = cache.hash_delete(key, &stale).await;
    Some(views)
}

/// Computes the fleet view: every App replica's view from the hash, added up, and the live
/// `"Probe"` and `"MonitorProbe"` counts. `fleetWide` is false when the hash cannot be read.
pub async fn collect_probe_scheduling_metrics(state: &AdminState) -> ProbeSchedulingFleetView {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let read = match state.cache_backend() {
        Some(cache) => read_views(cache.as_ref(), state.probe_scheduling_cache_key(), now_ms).await,
        None => None,
    };
    let (views, fleet_wide) = match read {
        Some(views) => (views, true),
        None => (Vec::new(), false),
    };
    let mut view = aggregate_probe_scheduling(&views, fleet_wide);
    if let Some(pool) = state.postgres_pool() {
        apply_postgres_metrics(pool, &state.probe_scheduling_pg_cache, &mut view).await;
    }
    view
}

/// `GET /metrics/probe-scheduling`.
pub(crate) async fn handle(State(state): State<AdminState>) -> Response {
    json_ok(collect_probe_scheduling_metrics(&state).await)
}
