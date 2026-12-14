//! `GET /api/admin/health` (and `/api/admin/health/doctor`):
//! master-admin instance health summary exposing PostgreSQL, ClickHouse, Valkey,
//! migrations, durable queue backlog (`ou_jobs`), worker leases, probe fleet
//! connectivity, and host/process system metrics.

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde::Serialize;

use crate::health_findings::{
    ClickHouseHealthStatus, InstallationHealthReport, MigrationHealthStatus, OverallHealthStatus,
    PostgresHealthStatus, ProbeFleetHealthStatus, QueueHealthStatus, ValkeyHealthStatus,
    WorkerHealthStatus,
};
use crate::status_health::StatusHealth;
use crate::AdminState;

/// Safe process & host metrics snapshot (no `unsafe` code).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemMetricsSummary {
    /// Configured `HOST` of this OneUptime installation.
    pub host: String,
    /// Current process ID.
    pub pid: u32,
    /// Seconds since this [`AdminState`] initialized.
    pub uptime_seconds: u64,
    /// Logical CPU count reported by the OS.
    pub cpu_count: usize,
    /// Resident memory in bytes read from `/proc/self/statm` on Linux, when available.
    pub rss_bytes: Option<u64>,
}

/// Complete JSON response returned by `GET /api/admin/health`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminHealthSummary {
    /// Overall status: `"healthy"`, `"degraded"`, or `"unhealthy"`.
    pub status: OverallHealthStatus,
    /// Status string mirrored on external `/status/health` (`"ok"`, `"degraded"`, `"unknown"`).
    pub status_health: StatusHealth,
    /// Timestamp when health was evaluated.
    pub checked_at: chrono::DateTime<Utc>,
    /// All active installation health findings.
    pub findings: Vec<crate::health_findings::DetailedHealthFinding>,
    /// PostgreSQL health snapshot.
    pub postgres: PostgresHealthStatus,
    /// ClickHouse health snapshot.
    pub clickhouse: ClickHouseHealthStatus,
    /// Valkey health snapshot.
    pub valkey: ValkeyHealthStatus,
    /// Migration status snapshot.
    pub migrations: MigrationHealthStatus,
    /// Background queue backlog snapshot.
    pub queues: QueueHealthStatus,
    /// Worker lease snapshot.
    pub workers: WorkerHealthStatus,
    /// Probe fleet snapshot.
    pub probes: ProbeFleetHealthStatus,
    /// Host / process system metrics.
    pub system: SystemMetricsSummary,
}

fn read_linux_rss_bytes() -> Option<u64> {
    let raw = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = raw.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages.saturating_mul(4096))
}

fn collect_system_metrics(state: &AdminState) -> SystemMetricsSummary {
    let cpu_count = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    SystemMetricsSummary {
        host: state.ingress.host.to_string(),
        pid: std::process::id(),
        uptime_seconds: state.uptime_seconds(),
        cpu_count,
        rss_bytes: read_linux_rss_bytes(),
    }
}

/// Computes the complete [`AdminHealthSummary`] for `state`.
pub async fn build_admin_health_summary(state: &AdminState) -> AdminHealthSummary {
    let report = match state.health_evaluator() {
        Some(evaluator) => evaluator.evaluate_detailed().await,
        None => InstallationHealthReport {
            status: OverallHealthStatus::Degraded,
            status_health: StatusHealth::Unknown,
            checked_at: Utc::now(),
            findings: Vec::new(),
            postgres: PostgresHealthStatus {
                reachable: false,
                latency_ms: 0,
                active_connections: None,
                server_version: None,
                error: Some("PostgreSQL pool not attached".to_string()),
            },
            clickhouse: ClickHouseHealthStatus {
                configured: false,
                reachable: false,
                latency_ms: None,
                disks: Vec::new(),
                error: None,
            },
            valkey: ValkeyHealthStatus {
                configured: false,
                reachable: false,
                latency_ms: None,
                error: None,
            },
            migrations: MigrationHealthStatus {
                table_present: false,
                applied_count: 0,
                latest_migration: None,
                last_migrated_version: None,
            },
            queues: QueueHealthStatus::default(),
            workers: WorkerHealthStatus::default(),
            probes: ProbeFleetHealthStatus::default(),
        },
    };

    AdminHealthSummary {
        status: report.status,
        status_health: report.status_health,
        checked_at: report.checked_at,
        findings: report.findings,
        postgres: report.postgres,
        clickhouse: report.clickhouse,
        valkey: report.valkey,
        migrations: report.migrations,
        queues: report.queues,
        workers: report.workers,
        probes: report.probes,
        system: collect_system_metrics(state),
    }
}

/// `GET /api/admin/health` and `GET /api/admin/health/doctor`.
pub(crate) async fn handle_get_health(State(state): State<AdminState>) -> Response {
    let summary = build_admin_health_summary(&state).await;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let body = serde_json::to_string(&summary).unwrap_or_else(|_| "{}".to_string());
    (StatusCode::OK, headers, body).into_response()
}
