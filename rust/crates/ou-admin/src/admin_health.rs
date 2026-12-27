//! `GET /api/admin/health`, `GET /api/admin/health/doctor`, and
//! `POST /api/admin/health/doctor` (behind `clusterkey`): OneUptime Health's
//! answer, as the Admin Dashboard (`InstallationHealthUtil.parseAnswer`),
//! `npm run doctor` (`Scripts/Install/ServerFindings.js`) and `oneuptime
//! doctor` (`ou-ops`) read it - `InstallationHealthAnswer`: the findings in
//! the catalogue's words, the checks that ran and those that did not, the
//! version, the products, whether scheduled backups are on, and how this
//! server was installed (#14399). Beside it, what this server read of each
//! datastore, its queues and itself, for its own pages.

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{SecondsFormat, Utc};
use ou_db_pg::node_takeover::left_in_valkey;
use ou_db_pg::server_products::{
    parse_server_products_settings, parse_server_products_starting_value, preset_of,
    server_products_off, switchable_products, ProductKey, ServerProductOffReason,
    TELEMETRY_INGESTION_PRODUCTS,
};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row as _};
use std::collections::HashMap;

use crate::health_catalogue::{catalogue, install_kind_name, HealthFinding, HealthUnchecked};
use crate::health_findings::{
    ClickHouseHealthStatus, InstallationHealthReport, InstallationHealthSelfHeartbeat,
    MigrationHealthStatus, OverallHealthStatus, PostgresHealthStatus, ProbeFleetHealthStatus,
    QueueHealthStatus, ValkeyHealthStatus, WorkerHealthStatus,
};
use crate::status_health::StatusHealth;
use crate::stored_answer::answer_for_reader;
use crate::{AdminState, HealthSettings};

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

/// The release this server runs, and the newest one the update check found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthVersion {
    /// The release this server runs.
    pub current: String,
    /// The newest release the update check found, if it ran.
    pub latest: Option<String>,
    /// Whether `latest` is newer than `current` (`VersionUtil.isUpdateAvailable`).
    pub is_update_available: bool,
    /// `DISABLE_UPDATE_CHECK`.
    pub is_update_check_disabled: bool,
}

/// OneUptime Health's answer (`InstallationHealthAnswer`), and what this
/// server read on the way.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminHealthSummary {
    /// What OneUptime Health found, in its catalogue's words.
    pub findings: Vec<HealthFinding>,
    /// The checks that ran (`InstallationHealthCheck`).
    pub checked: Vec<String>,
    /// The checks that did not run, and why: those this release does not make among them.
    pub unchecked: Vec<HealthUnchecked>,
    /// The release this server runs, and the newest one.
    pub version: HealthVersion,
    /// The products this server switches off (`InstallationHealthProducts`), or
    /// null when they could not be read.
    pub products: Option<Value>,
    /// The heartbeat to whoever watches this server from outside, when one is set up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_heartbeat: Option<InstallationHealthSelfHeartbeat>,
    /// What the card says of each report of the scheduled doctors (`hostChecks`), when
    /// OneUptime Health says any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_checks: Option<Value>,
    /// Whether the Enterprise Edition's scheduled backups are on.
    pub are_scheduled_backups_on: bool,
    /// What only the Valkey of the release before this server may still hold, `values` and
    /// `queues`: an update turns it off once that is nothing. Null when it cannot be read.
    pub left_in_valkey: Option<Vec<&'static str>>,
    /// What `POST /api/admin/health/doctor` answers the doctor with, so it can
    /// tell it reached this server; null elsewhere.
    pub address_proof: Option<String>,
    /// When the checks finished.
    pub checked_at: String,
    /// How this server was installed (`ServerInstallKind`).
    pub install_kind: &'static str,
    /// Overall status: `"healthy"`, `"degraded"`, or `"unhealthy"`.
    pub status: OverallHealthStatus,
    /// What `GET /status/health` says (`"ok"`, `"degraded"`, `"unknown"`).
    pub status_health: StatusHealth,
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
    /// Host / process system metrics of the process that checked: none in
    /// the answer the Workers keep.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<SystemMetricsSummary>,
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

/// What this server read of `GlobalConfig` for its answer.
#[derive(Debug, Default)]
struct GlobalConfigFacts {
    latest_release_version: Option<String>,
    server_products: Option<Value>,
}

async fn read_global_config(pool: &PgPool) -> Option<GlobalConfigFacts> {
    let row = sqlx::query(
        r#"SELECT "latestReleaseVersion", "serverProducts" FROM "GlobalConfig"
           WHERE "deletedAt" IS NULL ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await
    .ok()?;
    Some(match row {
        Some(row) => GlobalConfigFacts {
            latest_release_version: row
                .try_get::<Option<String>, _>("latestReleaseVersion")
                .ok()
                .flatten()
                .map(|version| version.trim().to_string())
                .filter(|version| !version.is_empty()),
            server_products: row
                .try_get::<Option<Value>, _>("serverProducts")
                .ok()
                .flatten(),
        },
        None => GlobalConfigFacts::default(),
    })
}

/// The Enterprise Edition's scheduled backups are on: a backup setting is
/// saved and not switched off (`EnterpriseBackupSchedule.isOn`).
async fn are_scheduled_backups_on(pool: Option<&PgPool>, settings: &HealthSettings) -> bool {
    if settings.is_enterprise_edition != Some(true) {
        return false;
    }
    let Some(pool) = pool else {
        return false;
    };
    let setting: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "isEnabled" FROM "BackupSetting" WHERE "deletedAt" IS NULL LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    setting.is_some_and(|is_enabled| is_enabled != Some(false))
}

/// A product as the answer names it: its key and its title.
fn product_of(product: ProductKey) -> Value {
    json!({ "product": product.as_str(), "title": product.title() })
}

/// The products this server switches off, as a terminal reads them
/// (`InstallationHealthUtil.getProducts` of `ServerProducts.getAnswer`).
fn products_answer(saved: Option<&Value>, starting_value: &str, is_stopped: bool) -> Value {
    let starting = parse_server_products_starting_value(starting_value);
    let saved = parse_server_products_settings(saved);
    let switched_off: Vec<ProductKey> = saved
        .as_ref()
        .map_or_else(|| starting.off.clone(), |settings| settings.off.clone());
    let off = server_products_off(saved.as_ref(), &starting.off, is_stopped);
    let switchable: Vec<ProductKey> = switchable_products().collect();
    let switched_off: Vec<ProductKey> = switchable
        .iter()
        .copied()
        .filter(|product| switched_off.contains(product))
        .collect();
    let preset = preset_of(&switched_off).map(|preset| preset.as_str());
    let catalogue = catalogue();
    json!({
        "switchableCount": switchable.len(),
        "onCount": switchable.len().saturating_sub(switched_off.len()),
        "preset": preset,
        "presetTitle": preset.and_then(|preset| catalogue.preset_title(preset)),
        "source": if saved.is_some() { "saved" } else { "starting-value" },
        "switchedOff": switched_off.iter().copied().map(product_of).collect::<Vec<_>>(),
        "unknownNames": starting.unknown_names,
        "isTelemetryIngestionStopped": is_stopped,
        "offByIngestion": ProductKey::ALL
            .iter()
            .copied()
            .filter(|product| off.get(product) == Some(&ServerProductOffReason::TelemetryIngestionStopped))
            .map(product_of)
            .collect::<Vec<_>>(),
        "shouldSuggestStoppingIngestion": !is_stopped
            && TELEMETRY_INGESTION_PRODUCTS.iter().all(|product| off.contains_key(product)),
    })
}

/// A version's numbers and whether it is a prerelease (`VersionUtil.parse`).
fn parse_version(value: &str) -> Option<((u64, u64, u64), bool)> {
    let value = value.trim();
    let value = value
        .strip_prefix('v')
        .or_else(|| value.strip_prefix('V'))
        .unwrap_or(value);
    let head = value.split_once('+').map_or(value, |(head, _)| head);
    let (core, prerelease) = match head.split_once('-') {
        Some((core, prerelease)) => (core, !prerelease.is_empty()),
        None => (head, false),
    };
    let mut parts = core.split('.');
    let mut number = || -> Option<u64> {
        let part = parts.next()?;
        (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    };
    let numbers = (number()?, number()?, number()?);
    parts.next().is_none().then_some((numbers, prerelease))
}

/// Whether `latest` is a release newer than `current`: never a prerelease,
/// and never when either is not a version (`VersionUtil.isUpdateAvailable`).
pub fn is_update_available(current: &str, latest: &str) -> bool {
    let (Some((latest, latest_pre)), Some((current, current_pre))) =
        (parse_version(latest), parse_version(current))
    else {
        return false;
    };
    if latest_pre {
        return false;
    }
    match latest.cmp(&current) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => current_pre,
    }
}

/// Computes [`AdminHealthSummary`], with a fresh `addressProof` for
/// `POST /api/admin/health/doctor`.
pub async fn build_admin_health_summary_with_proof(
    state: &AdminState,
    with_address_proof: bool,
) -> AdminHealthSummary {
    let report = match state.health_evaluator() {
        Some(evaluator) => evaluator.evaluate_detailed().await,
        None => unread_report(),
    };
    // One this installation answers, as the address check's is.
    let address_proof = state
        .address_check_options()
        .filter(|_| with_address_proof)
        .map(|check| (check.create_proof)(Utc::now()));
    answer_of_report(
        report,
        AnswerFacts {
            pool: state.postgres_pool(),
            settings: state.health_settings(),
            app_version: state.app_version(),
        },
        address_proof,
        Some(collect_system_metrics(state)),
    )
    .await
}

/// What OneUptime Health's answer says beside its checks: the server's
/// settings and release, and what it reads of PostgreSQL.
#[derive(Debug, Clone, Copy)]
pub struct AnswerFacts<'a> {
    /// PostgreSQL, for the newest release found and the products switched off.
    pub pool: Option<&'a PgPool>,
    /// What OneUptime Health reads of the server's settings.
    pub settings: &'a HealthSettings,
    /// The release this server runs.
    pub app_version: &'a str,
}

/// OneUptime Health's answer of `report` (`InstallationHealthUtil.getAnswer`),
/// as the Admin Dashboard and the doctors read it: what the Workers keep, and
/// what a live check serves, with `address_proof` for the doctor's POST and
/// `system`, what the process that checked reads of itself.
pub async fn answer_of_report(
    report: InstallationHealthReport,
    facts: AnswerFacts<'_>,
    address_proof: Option<String>,
    system: Option<SystemMetricsSummary>,
) -> AdminHealthSummary {
    let settings = facts.settings;
    let config = match facts.pool {
        Some(pool) if report.postgres.reachable => read_global_config(pool).await,
        _ => None,
    };
    let current = facts.app_version.to_string();
    let latest = config
        .as_ref()
        .and_then(|config| config.latest_release_version.clone());
    let products = config.as_ref().map(|config| {
        products_answer(
            config.server_products.as_ref(),
            &settings.server_products,
            settings.is_telemetry_ingestion_stopped,
        )
    });
    let are_scheduled_backups_on = are_scheduled_backups_on(facts.pool, settings).await;
    let left_in_valkey = match facts.pool {
        Some(pool) if report.postgres.reachable => left_in_valkey(pool).await.ok(),
        _ => None,
    };

    AdminHealthSummary {
        findings: report.findings,
        checked: report.checked,
        unchecked: report.unchecked,
        version: HealthVersion {
            is_update_available: latest
                .as_deref()
                .is_some_and(|latest| is_update_available(&current, latest)),
            current,
            latest,
            is_update_check_disabled: settings.is_update_check_disabled,
        },
        products,
        self_heartbeat: report.self_heartbeat,
        host_checks: report.host_checks,
        are_scheduled_backups_on,
        left_in_valkey,
        address_proof,
        checked_at: report
            .checked_at
            .to_rfc3339_opts(SecondsFormat::Millis, true),
        install_kind: install_kind_name(settings.install_kind),
        status: report.status,
        status_health: report.status_health,
        postgres: report.postgres,
        clickhouse: report.clickhouse,
        valkey: report.valkey,
        migrations: report.migrations,
        queues: report.queues,
        workers: report.workers,
        probes: report.probes,
        system,
    }
}

/// The answer of a server with no PostgreSQL attached: nothing could be checked.
fn unread_report() -> InstallationHealthReport {
    use crate::health_catalogue::{unchecked, UncheckedReason};
    InstallationHealthReport {
        status: OverallHealthStatus::Degraded,
        status_health: StatusHealth::Unknown,
        checked_at: Utc::now(),
        findings: Vec::new(),
        checked: Vec::new(),
        unchecked: catalogue()
            .checks
            .iter()
            .map(|entry| {
                unchecked(
                    &entry.check,
                    &UncheckedReason::NotMade("this server has no PostgreSQL to read".to_string()),
                )
            })
            .collect(),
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
        migrations: MigrationHealthStatus::default(),
        queues: QueueHealthStatus::default(),
        workers: WorkerHealthStatus::default(),
        probes: ProbeFleetHealthStatus::default(),
        self_heartbeat: None,
        host_checks: None,
    }
}

fn json_no_store_response(summary: &AdminHealthSummary) -> Response {
    json_no_store_body(serde_json::to_string(summary).unwrap_or_else(|_| "{}".to_string()))
}

fn json_no_store_value(answer: &Value) -> Response {
    json_no_store_body(answer.to_string())
}

fn json_no_store_body(body: String) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (StatusCode::OK, headers, body).into_response()
}

/// `GET /api/admin/health`: OneUptime Health's answer, checked now.
pub(crate) async fn handle_get_health(State(state): State<AdminState>) -> Response {
    let summary = build_admin_health_summary(&state).await;
    json_no_store_response(&summary)
}

/// `GET /api/admin/health/doctor`, the Admin Dashboard's: the answer the
/// Workers kept while it is younger than 5 minutes, and with `?live=true`
/// one checked again, unless an answer is only seconds old (#12786,
/// `getInstallationHealthAnswerForReader`). A live answer is kept for the
/// next reader.
pub(crate) async fn handle_get_doctor(
    State(state): State<AdminState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let is_live_asked = query.get("live").map(String::as_str) == Some("true");
    let opened_at = query.get("openedAt").cloned();
    let live_state = state.clone();
    let answer = answer_for_reader(
        state.cache_backend().cloned(),
        state.live_answers(),
        is_live_asked,
        Utc::now(),
        move || async move {
            let summary = build_admin_health_summary(&live_state).await;
            serde_json::to_value(&summary).unwrap_or(Value::Null)
        },
    )
    .await;
    // Where the Admin Dashboard that asks was opened, against HOST and
    // HTTP_PROTOCOL (#12777): the kept answer was checked for no one browser.
    let settings = state.health_settings();
    let protocol = if settings.tls_certificates.is_https {
        "https"
    } else {
        "http"
    };
    let mismatch = opened_at.as_deref().and_then(|opened_at| {
        crate::opened_address::address_mismatch(opened_at, &state.ingress.host, protocol)
    });
    let answer = match mismatch {
        Some(mismatch) => crate::opened_address::with_address_mismatch(
            answer,
            &crate::opened_address::address_mismatch_finding(&mismatch, settings.install_kind),
        ),
        None => answer,
    };
    json_no_store_value(&answer)
}

/// `POST /api/admin/health/doctor` behind `clusterkey` (`Scripts/Install/Doctor.js`,
/// `QuickstartDoctor.js`, `HelmChart/Public/diagnose.sh`, and `ou-ops` quickstart doctor).
pub(crate) async fn handle_post_doctor(State(state): State<AdminState>) -> Response {
    let mut summary = build_admin_health_summary_with_proof(&state, true).await;
    // The doctors that ask check the host and the cluster themselves: what the scheduled doctor
    // reported of them is left out, or they would say it twice (`withoutReportedChecks`,
    // #12820). That its reports stopped is kept: only the server knows.
    summary
        .findings
        .retain(|found| !crate::host_checks::is_reported_check_id(&found.id));
    json_no_store_response(&summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_release_is_an_update_and_a_prerelease_never_is() {
        assert!(is_update_available("18.8.0", "18.9.0"));
        assert!(is_update_available("18.8.0", "v19.0.0"));
        assert!(is_update_available("18.8.0-rc.1", "18.8.0"));
        assert!(!is_update_available("18.8.0", "18.8.0"));
        assert!(!is_update_available("18.9.0", "18.8.0"));
        assert!(!is_update_available("18.8.0", "18.9.0-rc.1"));
        assert!(!is_update_available("18.8.0", "not a version"));
        assert!(!is_update_available("unknown", "18.9.0"));
    }

    #[test]
    fn the_products_read_as_a_terminal_reads_them() {
        let everything = products_answer(None, "", false);
        assert_eq!(everything["source"], "starting-value");
        assert_eq!(everything["preset"], "everything");
        assert_eq!(everything["presetTitle"], "Everything");
        assert_eq!(everything["switchedOff"], json!([]));
        assert_eq!(everything["switchableCount"], everything["onCount"]);

        let saved = json!({ "off": ["logs", "users", "not-a-product"] });
        let answer = products_answer(Some(&saved), "monitors", true);
        assert_eq!(answer["source"], "saved");
        assert_eq!(
            answer["switchedOff"],
            json!([{ "product": "logs", "title": "Logs" }])
        );
        assert_eq!(answer["isTelemetryIngestionStopped"], true);
        assert!(answer["offByIngestion"]
            .as_array()
            .is_some_and(|off| off.iter().any(|p| p["product"] == "traces")));
        assert_eq!(answer["shouldSuggestStoppingIngestion"], false);

        let typo = products_answer(None, "monitors,not-a-thing", false);
        assert_eq!(typo["unknownNames"], json!(["not-a-thing"]));
    }

    /// An answer of every kind of finding this release words, held in
    /// `tests/fixtures/health_answer.json`, which
    /// `Common/Tests/Types/InstallationHealth/RustHealthAnswer.test.ts` reads
    /// with the Admin Dashboard's own parser: a change to the answer's shape
    /// fails here until the file is written again
    /// (`UPDATE_HEALTH_ANSWER_FIXTURE=1 cargo nextest run -p ou-admin --lib`),
    /// and there if the page would drop what it says.
    #[test]
    fn the_answer_is_held_to_what_the_admin_dashboard_reads(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use crate::health_catalogue::{
            finding, unchecked, HealthAction, UncheckedReason, NOT_MADE_BY_THIS_RELEASE,
        };
        use crate::status_health::InstallationHealthLevel;
        use ou_config::setup::InstallKind;
        use std::collections::BTreeMap;

        let at =
            chrono::DateTime::parse_from_rfc3339("2026-12-16T09:30:00.000Z")?.with_timezone(&Utc);
        let catalogue = catalogue();
        let mut report = unread_report();
        report.checked_at = at;
        report.findings = vec![
            finding(
                "postgres",
                InstallationHealthLevel::Fix,
                InstallKind::Unknown,
            )
            .admin_path(catalogue.admin_path("postgres"))
            .build(),
            finding(
                "clickhouse-disk",
                InstallationHealthLevel::Warn,
                InstallKind::DockerCompose,
            )
            .fix(&catalogue.clickhouse_disk_fix_of(InstallKind::DockerCompose))
            .value("disk", "default")
            .value("free", "9.5\u{A0}GB")
            .value("total", "100\u{A0}GB")
            .admin_path(catalogue.admin_path("clickhouse"))
            .action(HealthAction::new(
                "enable-clickhouse-pruning",
                BTreeMap::new(),
            ))
            .build(),
            finding(
                "no-queue-workers",
                InstallationHealthLevel::Fix,
                InstallKind::DockerCompose,
            )
            .words(catalogue.word("noQueueWorkers.paging"))
            .value("queues", "WorkerCritical, Worker")
            .admin_path(catalogue.admin_path("queues"))
            .guide_path(catalogue.guide("queueWorkers"))
            .build(),
            finding(
                "scheduled-jobs-overdue",
                InstallationHealthLevel::Warn,
                InstallKind::DockerCompose,
            )
            .value("queue", "Worker")
            .plural("jobs", catalogue.plural("scheduledJobs", 3))
            .admin_path(catalogue.admin_path("queues"))
            .guide_path(catalogue.guide("queueWorkers"))
            .build(),
            finding(
                "background-jobs-failing",
                InstallationHealthLevel::Warn,
                InstallKind::Unknown,
            )
            .words(catalogue.word("backgroundJobsFailing.several"))
            .value("queue", "Worker")
            .value("queues", "WorkerNotifications")
            .value("job", "Monitor:CheckSsl")
            .value("reason", "connect ECONNREFUSED")
            .plural("failures", catalogue.plural("queueJobFailures", 12))
            .admin_path(catalogue.admin_path("queues"))
            .guide_path(catalogue.guide("backgroundJobsFailing"))
            .action(HealthAction::new(
                "retry-failed-jobs",
                BTreeMap::from([("queue".to_string(), "Worker".to_string())]),
            ))
            .build(),
            finding(
                "migrations-pending",
                InstallationHealthLevel::Warn,
                InstallKind::Kubernetes,
            )
            .value("count", "2")
            .admin_path(catalogue.admin_path("migrations"))
            .guide_path(catalogue.guide("runMigrationsAgain"))
            .build(),
            finding(
                "database-newer-than-app",
                InstallationHealthLevel::Warn,
                InstallKind::Unknown,
            )
            .plural("migrations", catalogue.plural("migrations", 1))
            .admin_path(catalogue.admin_path("migrations"))
            .guide_path(catalogue.guide("upgrading"))
            .build(),
            finding(
                "global-probe-disconnected-6a0f4c2e-0000-4000-8000-000000000001",
                InstallationHealthLevel::Fix,
                InstallKind::Unknown,
            )
            .value("probe", "Europe")
            .time("time", at)
            .plural(
                "unchecked",
                catalogue.plural("monitorsCheckedByNoOtherProbe", 4),
            )
            .plural(
                "fewer",
                catalogue.plural("monitorsCheckedFromFewerProbes", 1),
            )
            .admin_path(catalogue.admin_path("globalProbes"))
            .build(),
            finding(
                "self-heartbeat-not-taken",
                InstallationHealthLevel::Warn,
                InstallKind::Kubernetes,
            )
            .words(catalogue.sentence("selfHeartbeatRefused"))
            .value("status", "503")
            .time("time", at)
            .guide_path(catalogue.guide("selfHeartbeatOnKubernetes"))
            .build(),
        ];
        // What the scheduled doctor reported from the host: a kind of its findings, and that
        // its reports stopped.
        let host_facts = crate::host_checks::host_checks_facts(
            &crate::host_checks::read_state(Some(&json!({
                "host": {
                    "source": "host",
                    "receivedAt": "2026-12-16T08:45:00.000Z",
                    "checkedAt": "2026-12-16T08:44:40.000Z",
                    "everyMinutes": 15,
                    "findings": [{
                        "id": "container-restarting",
                        "level": "fix",
                        "component": "app",
                        "title": "Restarted 4 times in the last hour",
                        "fix": "Read the app's logs: docker compose logs app.",
                    }],
                    "skipped": [{ "id": "disk-space", "title": "df could not run." }],
                },
            }))),
            at,
        );
        report
            .findings
            .extend(crate::host_checks::host_check_findings(
                &host_facts,
                InstallKind::DockerCompose,
            ));
        report.checked = vec!["postgres".to_string(), "queues".to_string()];
        report.unchecked = vec![
            unchecked("migrations", &UncheckedReason::DatastoreDown("postgres")),
            unchecked(
                "tls-certificates",
                &UncheckedReason::NotMade(NOT_MADE_BY_THIS_RELEASE.to_string()),
            ),
        ];
        let summary = AdminHealthSummary {
            findings: report.findings,
            checked: report.checked,
            unchecked: report.unchecked,
            version: HealthVersion {
                current: "18.8.0".to_string(),
                latest: Some("18.9.0".to_string()),
                is_update_available: true,
                is_update_check_disabled: false,
            },
            products: Some(products_answer(None, "", false)),
            self_heartbeat: None,
            host_checks: Some(crate::host_checks::host_checks_lines(&host_facts)),
            are_scheduled_backups_on: false,
            left_in_valkey: Some(Vec::new()),
            address_proof: None,
            checked_at: at.to_rfc3339_opts(SecondsFormat::Millis, true),
            install_kind: "docker-compose",
            status: report.status,
            status_health: report.status_health,
            postgres: report.postgres,
            clickhouse: report.clickhouse,
            valkey: report.valkey,
            migrations: report.migrations,
            queues: report.queues,
            workers: report.workers,
            probes: report.probes,
            system: Some(SystemMetricsSummary {
                host: "oneuptime.example.com".to_string(),
                pid: 1,
                uptime_seconds: 1,
                cpu_count: 1,
                rss_bytes: None,
            }),
        };
        let mut answer = serde_json::to_value(&summary)?;
        // This server's own readings are its pages', not OneUptime Health's answer.
        if let Some(fields) = answer.as_object_mut() {
            for key in [
                "status",
                "statusHealth",
                "postgres",
                "clickhouse",
                "valkey",
                "migrations",
                "queues",
                "workers",
                "probes",
                "system",
            ] {
                fields.remove(key);
            }
        }
        let text = format!("{}\n", serde_json::to_string_pretty(&answer)?);
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/health_answer.json"
        );
        if std::env::var("UPDATE_HEALTH_ANSWER_FIXTURE").as_deref() == Ok("1") {
            std::fs::write(path, &text)?;
        }
        assert_eq!(std::fs::read_to_string(path)?, text);
        Ok(())
    }
}
