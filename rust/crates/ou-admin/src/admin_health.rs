//! `GET /api/admin/health`, `GET /api/admin/health/doctor`, and
//! `POST /api/admin/health/doctor` (behind `clusterkey`):
//! instance health summary exposing PostgreSQL, ClickHouse, Valkey,
//! migrations, durable queue backlog (`ou_jobs`), worker leases, probe fleet
//! connectivity, host/process system metrics, and doctor-compatible findings
//! (`Scripts/Install/ServerFindings.js` and `ou-ops` quickstart doctor).

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde::Serialize;
use uuid::Uuid;

use crate::health_findings::{
    ClickHouseHealthStatus, DetailedHealthFinding, InstallationHealthReport,
    InstallationHealthSelfHeartbeat, MigrationHealthStatus, OverallHealthStatus,
    PostgresHealthStatus, ProbeFleetHealthStatus, QueueHealthStatus, ValkeyHealthStatus,
    WorkerHealthStatus,
};
use crate::status_health::{InstallationHealthLevel, StatusHealth};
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

/// A check that could not run during health evaluation (`UncheckedChecks.js`).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UncheckedHealthCheck {
    pub check: String,
    pub title: String,
    pub sentence: String,
}

/// Wire representation of a health finding carrying both the structured fields
/// (`id`, `level`, `component`, `message`) and the Node doctor fields
/// (`title`, `sentence`, `fixSentence`, `adminPath`, `guidePath`, `details`).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DoctorHealthFinding {
    pub id: String,
    pub level: InstallationHealthLevel,
    pub component: String,
    pub message: String,
    pub title: String,
    pub sentence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_sentence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admin_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guide_path: Option<String>,
    pub details: Vec<String>,
}

impl From<DetailedHealthFinding> for DoctorHealthFinding {
    fn from(finding: DetailedHealthFinding) -> Self {
        let (title, admin_path, fix_sentence) = match finding.component.as_str() {
            "postgres" => (
                "PostgreSQL",
                Some("/admin/health/postgres"),
                Some("Check PostgreSQL connectivity and logs, then run doctor again."),
            ),
            "clickhouse" => (
                "ClickHouse",
                Some("/admin/health/clickhouse"),
                Some("Check ClickHouse connectivity and disk usage under ClickHouse."),
            ),
            "valkey" => (
                "Valkey",
                Some("/admin/health/redis"),
                Some("Check Valkey connectivity and memory under Valkey."),
            ),
            "migrations" => (
                "Migrations",
                Some("/admin/health/migrations"),
                Some("Inspect pending or failed migrations under Migrations."),
            ),
            "queues" => (
                "Background queues",
                Some("/admin/health/queues"),
                Some("Inspect queued and failed jobs under Background Queues."),
            ),
            "workers" => (
                "Workers",
                Some("/admin/health/processes"),
                Some("Check worker processes and leases under Processes."),
            ),
            "probes" => (
                "Global probes",
                Some("/admin/health/fleet"),
                Some("Check global probe connectivity under Global Probes."),
            ),
            "heartbeat" => (
                "Outside heartbeat",
                Some("/admin/settings/self-monitoring"),
                Some("Check SELF_HEARTBEAT_URL and outbound network connectivity under Self-Monitoring."),
            ),
            other => (other, None, None),
        };
        let title = title.to_string();
        let sentence = finding.message.clone();
        Self {
            id: finding.id,
            level: finding.level,
            component: finding.component,
            message: finding.message,
            title,
            sentence,
            fix_sentence: fix_sentence.map(str::to_string),
            admin_path: admin_path.map(str::to_string),
            guide_path: Some("/docs/self-hosted/oneuptime-health".to_string()),
            details: Vec::new(),
        }
    }
}

/// Complete JSON response returned by `GET /api/admin/health`,
/// `GET /api/admin/health/doctor`, and `POST /api/admin/health/doctor`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminHealthSummary {
    /// Overall status: `"healthy"`, `"degraded"`, or `"unhealthy"`.
    pub status: OverallHealthStatus,
    /// Status string mirrored on external `/status/health` (`"ok"`, `"degraded"`, `"unknown"`).
    pub status_health: StatusHealth,
    /// Timestamp when health was evaluated.
    pub checked_at: chrono::DateTime<Utc>,
    /// All active installation health findings (compatible with `ServerFindings.js` and `ou-ops`).
    pub findings: Vec<DoctorHealthFinding>,
    /// Names of checks evaluated on this run.
    pub checked: Vec<String>,
    /// Checks that could not run (empty when all checks completed).
    pub unchecked: Vec<UncheckedHealthCheck>,
    /// Per-call proof token included on `POST /api/admin/health/doctor` so the host
    /// doctor can verify it reached this installation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address_proof: Option<String>,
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
    /// External self-heartbeat snapshot, when `SELF_HEARTBEAT_URL` is configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_heartbeat: Option<InstallationHealthSelfHeartbeat>,
    /// Host / process system metrics.
    pub system: SystemMetricsSummary,
}

fn read_linux_rss_bytes() -> Option<u64> {
    let raw = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = raw.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages.saturating_mul(4096))
}

pub(crate) fn collect_system_metrics(state: &AdminState) -> SystemMetricsSummary {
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
    build_admin_health_summary_with_proof(state, false).await
}

/// Computes [`AdminHealthSummary`], optionally attaching a fresh `addressProof`
/// token (used by `POST /api/admin/health/doctor`).
pub async fn build_admin_health_summary_with_proof(
    state: &AdminState,
    with_address_proof: bool,
) -> AdminHealthSummary {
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
            self_heartbeat: None,
        },
    };

    let mut checked = vec![
        "postgres".to_string(),
        "migrations".to_string(),
        "queues".to_string(),
        "workers".to_string(),
        "probes".to_string(),
    ];
    let mut unchecked = Vec::new();

    if report.clickhouse.configured {
        checked.push("clickhouse".to_string());
    } else {
        unchecked.push(UncheckedHealthCheck {
            check: "clickhouse".to_string(),
            title: "ClickHouse".to_string(),
            sentence: "ClickHouse is not configured on this server.".to_string(),
        });
    }

    if report.valkey.configured {
        checked.push("valkey".to_string());
    } else {
        unchecked.push(UncheckedHealthCheck {
            check: "valkey".to_string(),
            title: "Valkey".to_string(),
            sentence: "Valkey is not configured on this server.".to_string(),
        });
    }

    let address_proof = if with_address_proof {
        Some(Uuid::new_v4().simple().to_string())
    } else {
        None
    };

    AdminHealthSummary {
        status: report.status,
        status_health: report.status_health,
        checked_at: report.checked_at,
        findings: report
            .findings
            .into_iter()
            .map(DoctorHealthFinding::from)
            .collect(),
        checked,
        unchecked,
        address_proof,
        postgres: report.postgres,
        clickhouse: report.clickhouse,
        valkey: report.valkey,
        migrations: report.migrations,
        queues: report.queues,
        workers: report.workers,
        probes: report.probes,
        self_heartbeat: report.self_heartbeat,
        system: collect_system_metrics(state),
    }
}

fn json_no_store_response(summary: &AdminHealthSummary) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let body = serde_json::to_string(summary).unwrap_or_else(|_| "{}".to_string());
    (StatusCode::OK, headers, body).into_response()
}

/// `GET /api/admin/health` and `GET /api/admin/health/doctor`.
pub(crate) async fn handle_get_health(State(state): State<AdminState>) -> Response {
    let summary = build_admin_health_summary(&state).await;
    json_no_store_response(&summary)
}

/// `POST /api/admin/health/doctor` behind `clusterkey` (`Scripts/Install/Doctor.js`,
/// `QuickstartDoctor.js`, `HelmChart/Public/diagnose.sh`, and `ou-ops` quickstart doctor).
pub(crate) async fn handle_post_doctor(State(state): State<AdminState>) -> Response {
    let summary = build_admin_health_summary_with_proof(&state, true).await;
    json_no_store_response(&summary)
}
