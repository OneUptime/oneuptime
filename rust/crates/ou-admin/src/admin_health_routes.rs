//! Core OneUptime Health routes served by `ou-admin` (#14023), matching
//! `packages/App/API/AdminHealth.ts` for every edition (Community & Enterprise):
//!
//! Behind the check of the cluster key (`ClusterKeyAuthorization::guard`):
//! - `POST /api/admin/health/support-bundle`
//! - `POST /api/admin/health/backup-run`
//! - `POST /api/admin/health/host-checks`
//! - `POST /api/admin/health/address-check`
//!
//! Master admin session OR Master API key (`require_master_admin_or_api_key`):
//! - `GET /api/admin/health/support-bundle`
//! - `GET /api/admin/health/clickhouse-capacity`
//! - `GET /api/admin/health/instance-health-logs`
//! - `GET /api/admin/health/logs`
//! - `GET /api/admin/health/migrations`
//! - `GET /api/admin/health/findings-history`
//!
//! Master admin session only (`require_master_admin_session`):
//! - `GET /api/admin/health/capacity`
//! - `GET /api/admin/health/capacity/plan`
//! - `GET /api/admin/health/fleet`
//! - `GET /api/admin/health/probe-replicas`
//! - `GET /api/admin/health/versions`
//! - `GET /api/admin/health/running-processes`
//! - `GET /api/admin/health/processes`
//! - `GET /api/admin/health/job-failures`
//! - `GET /api/admin/health/queue-failures`
//! - `POST /api/admin/health/queues/{queue_name}/failed-jobs/retry`
//! - `POST /api/admin/health/queues/{queue_name}/failed-jobs/discard`
//! - `GET /api/admin/health/delivery`
//! - `GET /api/admin/health/receiving`
//! - `GET /api/admin/health/network` & `POST /api/admin/health/network`
//! - `GET /api/admin/health/clickhouse-mutations`
//! - `GET /api/admin/health/postgres-lock-waits`
//! - `GET /api/admin/health/scheduled-jobs`
//! - `GET /api/admin/health/visitor-addresses`
//! - `POST /api/admin/health/actions/{kind}`

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use ou_wire::ExceptionCode;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::answers::{exception_answer, request_id};
use crate::delivery_ledger;
use crate::receiving_history;
use crate::scheduled_jobs::{scheduled_jobs_answer, ScheduledJobsUnread};
use crate::support_bundle_probes::{
    application_logs_filtered, clickhouse_stats, diagnostic_logs_filtered, FleetLogQuery,
    HttpLogsFilterParams,
};
use crate::telemetry_refusals::TelemetryIngestRefusalsFleet;
use crate::AdminState;

mod actions;
mod fleet_and_versions;
mod queues;
mod reports_and_checks;
#[cfg(test)]
mod tests;

pub(crate) use actions::handle_post_health_action;
pub use actions::{
    ADOPTION_REFUSED_UNCONNECTED, ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS,
    MIGRATIONS_APPLIED_BY_A_JOB,
};
pub(crate) use fleet_and_versions::{
    collect_versions, handle_get_clickhouse_mutations, handle_get_fleet, handle_get_probe_replicas,
    handle_get_versions,
};
pub(crate) use queues::{
    handle_get_job_failures, handle_get_queue_failures, handle_post_queue_failed_jobs_discard,
    handle_post_queue_failed_jobs_retry,
};
pub(crate) use reports_and_checks::{
    handle_post_address_check, handle_post_backup_run, handle_post_host_checks,
    handle_support_bundle,
};

const ALLOWED_HOST_CHECKS_INTERVALS: &[i64] = &[5, 10, 15, 30, 60, 120, 360, 720, 1440];
const ALLOWED_HOST_CHECK_TOOLS: &[&str] = &["npm-run-doctor", "diagnose-sh", "quickstart-doctor"];

fn json_ok(value: Value) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let body = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string());
    (StatusCode::OK, headers, body).into_response()
}

fn bad_data(headers: &HeaderMap, message: &str) -> Response {
    let req_id = request_id(headers);
    exception_answer(ExceptionCode::BadDataException, message, &req_id)
}

fn server_error(headers: &HeaderMap, message: &str) -> Response {
    let req_id = request_id(headers);
    exception_answer(ExceptionCode::GeneralException, message, &req_id)
}

fn install_kind_from_state(state: &AdminState) -> &'static str {
    // How the app says this server was installed, as OneUptime Health's answer names it.
    let install_kind = state.health_settings().install_kind;
    if install_kind != ou_config::setup::InstallKind::Unknown {
        return crate::health_catalogue::install_kind_name(install_kind);
    }
    "docker-compose"
}

fn parse_u64_json(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        .unwrap_or(0)
}

async fn pg_table_exists(pool: &PgPool, table_name: &str) -> bool {
    sqlx::query_scalar::<_, bool>(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM information_schema.tables
            WHERE table_schema = 'public' AND table_name = $1
        )
        "#,
    )
    .bind(table_name)
    .fetch_one(pool)
    .await
    .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// 1. ClickHouse Capacity (`GET /api/admin/health/clickhouse-capacity`)
// ---------------------------------------------------------------------------

async fn collect_clickhouse_capacity(state: &AdminState) -> Value {
    let ch = state.clickhouse_client().map(Arc::as_ref);
    let pool = state.postgres_pool();
    let cluster = &state.health_settings().clickhouse_cluster;
    clickhouse_stats(ch, pool, cluster, Utc::now()).await
}

pub(crate) async fn handle_get_clickhouse_capacity(State(state): State<AdminState>) -> Response {
    json_ok(collect_clickhouse_capacity(&state).await)
}

// ---------------------------------------------------------------------------
// 2. Migrations (`GET /api/admin/health/migrations`)
// ---------------------------------------------------------------------------

/// What the Migrations page reads, as the Node release answers it
/// (`getMigrationStatus`): see [`crate::migration_status`].
pub(crate) async fn collect_migrations(state: &AdminState) -> Value {
    crate::migration_status::collect_migration_status(state).await
}

pub(crate) async fn handle_get_migrations(State(state): State<AdminState>) -> Response {
    json_ok(collect_migrations(&state).await)
}

// ---------------------------------------------------------------------------
// 4. Instance Health Logs (`GET /api/admin/health/instance-health-logs`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct LimitQuery {
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DiagnosticLogsQuery {
    pub part: Option<String>,
    pub level: Option<String>,
    pub role: Option<String>,
    pub roles: Option<String>,
    pub service: Option<String>,
    pub replica: Option<String>,
    pub minutes: Option<i64>,
    pub search: Option<String>,
    pub limit: Option<usize>,
    pub before: Option<String>,
}

async fn collect_instance_health_logs(state: &AdminState, limit: i64) -> Value {
    let clamped = limit.clamp(1, 500);
    let Some(pool) = state.postgres_pool() else {
        return json!({ "logs": [] });
    };
    if !pg_table_exists(pool, "InstanceHealthLog").await {
        return json!({ "logs": [] });
    }
    let rows = sqlx::query(
        r#"
        SELECT "_id", "createdAt", "eventType", "status", "message",
               "messageTemplate", "messageValues", "completedAt", "nextCheckAt",
               "capacityBeforePercent"::float8 AS capacity_before,
               "capacityAfterPercent"::float8 AS capacity_after,
               "thresholdPercent", "targetPercent", "estimatedFreedBytes", "metadata"
        FROM "InstanceHealthLog"
        WHERE "deletedAt" IS NULL
        ORDER BY "createdAt" DESC
        LIMIT $1
        "#,
    )
    .bind(clamped)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let logs: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let id: Uuid = row.try_get("_id").unwrap_or_default();
            let created_at: DateTime<Utc> = row.try_get("createdAt").unwrap_or_else(|_| Utc::now());
            let completed_at: Option<DateTime<Utc>> = row.try_get("completedAt").ok().flatten();
            let next_check_at: Option<DateTime<Utc>> = row.try_get("nextCheckAt").ok().flatten();
            json!({
                "_id": id.to_string(),
                "id": id.to_string(),
                "createdAt": created_at.to_rfc3339(),
                "eventType": row.try_get::<String, _>("eventType").unwrap_or_default(),
                "status": row.try_get::<String, _>("status").unwrap_or_default(),
                "message": row.try_get::<String, _>("message").unwrap_or_default(),
                "messageTemplate": row.try_get::<Option<String>, _>("messageTemplate").ok().flatten(),
                "messageValues": row.try_get::<Option<Value>, _>("messageValues").ok().flatten(),
                "completedAt": completed_at.map(|t| t.to_rfc3339()),
                "nextCheckAt": next_check_at.map(|t| t.to_rfc3339()),
                "capacityBeforePercent": row.try_get::<Option<f64>, _>("capacity_before").ok().flatten(),
                "capacityAfterPercent": row.try_get::<Option<f64>, _>("capacity_after").ok().flatten(),
                "thresholdPercent": row.try_get::<Option<i32>, _>("thresholdPercent").ok().flatten(),
                "targetPercent": row.try_get::<Option<i32>, _>("targetPercent").ok().flatten(),
                "estimatedFreedBytes": row.try_get::<Option<i64>, _>("estimatedFreedBytes").ok().flatten(),
                "metadata": row.try_get::<Option<Value>, _>("metadata").ok().flatten(),
            })
        })
        .collect();

    json!({ "logs": logs })
}

pub(crate) async fn handle_get_instance_health_logs(
    State(state): State<AdminState>,
    Query(query): Query<LimitQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(100);
    json_ok(collect_instance_health_logs(&state, limit).await)
}

// ---------------------------------------------------------------------------
// 5. Diagnostic Logs (`GET /api/admin/health/logs`)
// ---------------------------------------------------------------------------

pub(crate) async fn handle_get_logs(
    State(state): State<AdminState>,
    Query(query): Query<DiagnosticLogsQuery>,
) -> Response {
    let now = Utc::now();
    let filter = FleetLogQuery::from_http_params(&HttpLogsFilterParams {
        level: query.level.as_deref(),
        role: query.role.as_deref(),
        roles: query.roles.as_deref(),
        service: query.service.as_deref(),
        replica: query.replica.as_deref(),
        minutes: query.minutes,
        search: query.search.as_deref(),
        limit: query.limit,
        before: query.before.as_deref(),
    });
    if query
        .part
        .as_deref()
        .is_some_and(|part| part.trim().eq_ignore_ascii_case("application"))
    {
        let application = application_logs_filtered(&state, now, &filter).await;
        return json_ok(json!({ "application": application }));
    }
    json_ok(diagnostic_logs_filtered(&state, now, &filter).await)
}

// ---------------------------------------------------------------------------
// 6. Findings History (`GET /api/admin/health/findings-history`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct DaysQuery {
    pub days: Option<i64>,
}

/// `?days=` (1 to 90, 30 by default) and `?timezone=` (an IANA zone, UTC
/// otherwise), read as Node reads them: as they are given.
#[derive(Debug, Deserialize)]
pub(crate) struct FindingsHistoryQuery {
    pub days: Option<String>,
    pub timezone: Option<String>,
}

/// The record of what needed attention, in Node's shape
/// (`readInstallationHealthHistory`).
pub(crate) async fn read_findings_history(
    state: &AdminState,
    days: i64,
    timezone: (String, ou_tz::Tz),
    with_actor_names: bool,
) -> Result<crate::health_history::HistoryAnswer, String> {
    let pool = state
        .postgres_pool()
        .ok_or_else(|| "PostgreSQL is not set up on this server".to_string())?;
    crate::health_history::read_history(pool, days, timezone, Utc::now(), with_actor_names)
        .await
        .map_err(|err| err.to_string())
}

/// What needed attention, and when (#12786): the record the Workers keep
/// every 5 minutes (`InstanceHealth:RecordFindings`) - each finding's
/// periods, each day's score, the stretches no check ran, and whether the
/// Workers still record - with what changed on the server in that time.
pub(crate) async fn handle_get_findings_history(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Query(query): Query<FindingsHistoryQuery>,
) -> Response {
    let days = crate::health_history::history_days(query.days.as_deref());
    let timezone = crate::health_history::history_timezone(query.timezone.as_deref());
    match read_findings_history(&state, days, timezone, true).await {
        Ok(answer) => match serde_json::to_value(&answer) {
            Ok(value) => json_ok(value),
            Err(err) => server_error(&headers, &err.to_string()),
        },
        Err(err) => server_error(&headers, &err),
    }
}

// ---------------------------------------------------------------------------
// 7. Running Processes (`running-processes`, `processes`)
// ---------------------------------------------------------------------------

/// Every OneUptime process that says it runs, as the Node release answers
/// it (`getFleetProcesses`): see [`crate::fleet_processes`].
pub(crate) async fn collect_running_processes(state: &AdminState) -> Value {
    crate::fleet_processes::collect_running_processes(state).await
}

pub(crate) async fn handle_get_running_processes(State(state): State<AdminState>) -> Response {
    json_ok(collect_running_processes(&state).await)
}

/// Every server process, with its release, its memory and its restarts,
/// and the boots that ended in the last day with how each ended, as the
/// Node release answered `GET /api/admin/health/processes`
/// ([`crate::process_registry`]): `{ processes }`, `null` while the cache cannot
/// be read, as each process reports to it. The settings' fingerprints are
/// compared on the server, and never sent.
pub(crate) async fn collect_processes(state: &AdminState) -> Value {
    read_process_fleet(state)
        .await
        .and_then(|fleet| {
            serde_json::to_value(crate::process_health::without_fingerprints(fleet)).ok()
        })
        .unwrap_or(Value::Null)
}

/// Every server process as the cache holds them, this process's own view taken
/// live (`ProcessRegistry.read`); `None` while the cache cannot be read.
pub(crate) async fn read_process_fleet(
    state: &AdminState,
) -> Option<crate::process_health::ProcessFleet> {
    let cache = state.cache_backend()?;
    let now = Utc::now();
    let own = crate::process_registry::running().map(|registry| registry.own_view(now));
    crate::process_registry::read_fleet(
        cache,
        state.process_registry_keys(),
        own,
        now,
        crate::health_catalogue::install_kind_name(state.health_settings().install_kind),
    )
    .await
    .map_err(|err| tracing::debug!("Could not read the server's processes: {err}"))
    .ok()
}

pub(crate) async fn handle_get_processes(State(state): State<AdminState>) -> Response {
    json_ok(json!({ "processes": collect_processes(&state).await }))
}

// ---------------------------------------------------------------------------
// 9. Capacity (`GET /api/admin/health/capacity`) & Capacity Plan (`GET /api/admin/health/capacity/plan`)
// ---------------------------------------------------------------------------

/// What this server is about to run out of (`getInstanceCapacityAnswer`,
/// #14868): each limit judged now, in the keys the Capacity page parses,
/// with its last 30 days and when it runs out.
pub(crate) async fn handle_get_capacity(State(state): State<AdminState>) -> Response {
    let answer = crate::instance_capacity_read::read_capacity_answer(&state).await;
    json_ok(
        serde_json::to_value(answer).unwrap_or_else(|_| json!({ "results": [], "checkedAt": "" })),
    )
}

/// The capacity plan (`getCapacityPlan`, #14868): which scale profile fits
/// what this server measures, each resource's fit and the changes to make,
/// in the keys the Capacity plan page parses.
pub(crate) async fn handle_get_capacity_plan(State(state): State<AdminState>) -> Response {
    let refusals = state
        .cache_backend()
        .map(|cache| TelemetryIngestRefusalsFleet::new(Arc::clone(cache)));
    let plan = crate::capacity_plan::read_capacity_plan(
        &crate::instance_capacity_read::CapacitySources::of(&state),
        refusals.as_ref(),
        &state.health_settings().plan_install,
    )
    .await;
    json_ok(serde_json::to_value(plan).unwrap_or_else(|_| json!({})))
}

// ---------------------------------------------------------------------------
// 11. Delivery (`GET /api/admin/health/delivery`) & Receiving (`GET /api/admin/health/receiving`)
// ---------------------------------------------------------------------------

/// How every project's notifications went in the last hour and the last 24
/// hours (`getDeliveryAnswer`), from what each sender counted in the cache:
/// nothing is said of delivery when it could not be read.
async fn collect_delivery(state: &AdminState) -> delivery_ledger::DeliveryAnswer {
    let now = Utc::now();
    let Some(ledger) = state.delivery_ledger() else {
        return delivery_ledger::unchecked_answer(now);
    };
    match ledger.read(now).await {
        Ok(read) => delivery_ledger::summarize(&read, now),
        Err(err) => {
            tracing::warn!("Could not read how notifications were delivered: {err}");
            delivery_ledger::unchecked_answer(now)
        }
    }
}

/// What the support bundle keeps of delivery (`getDeliveryBundle`): the same
/// answer, and each of the last 24 hours' counts by the hour, the oldest first.
pub(crate) async fn collect_delivery_bundle(state: &AdminState) -> Value {
    let now = Utc::now();
    let read = match state.delivery_ledger() {
        Some(ledger) => ledger.read(now).await.map_err(|err| {
            tracing::warn!("Could not read how notifications were delivered: {err}");
        }),
        None => Err(()),
    };
    let (answer, hours) = match read {
        Ok(read) => (
            delivery_ledger::summarize(&read, now),
            delivery_ledger::hour_buckets(&read, now),
        ),
        Err(()) => (delivery_ledger::unchecked_answer(now), Vec::new()),
    };
    let mut bundle = serde_json::to_value(answer).unwrap_or(Value::Null);
    if let Some(fields) = bundle.as_object_mut() {
        fields.insert(
            "hours".to_string(),
            serde_json::to_value(hours).unwrap_or_else(|_| json!([])),
        );
    }
    bundle
}

pub(crate) async fn handle_get_delivery(State(state): State<AdminState>) -> Response {
    json_ok(serde_json::to_value(collect_delivery(&state).await).unwrap_or(Value::Null))
}

/// When OneUptime was not receiving data in the last `days`, and the
/// telemetry it accepted and lost, or that its records could not be read.
pub(crate) async fn collect_receiving(state: &AdminState, days: i64) -> Value {
    let Some(pool) = state.postgres_pool() else {
        return receiving_history::unchecked_json(days);
    };
    match receiving_history::read_receiving_history(pool, days).await {
        Ok(history) => history.to_json(),
        Err(err) => {
            tracing::error!(error = %err, "Could not read when OneUptime was not receiving.");
            receiving_history::unchecked_json(days)
        }
    }
}

pub(crate) async fn handle_get_receiving(
    State(state): State<AdminState>,
    Query(query): Query<DaysQuery>,
) -> Response {
    json_ok(collect_receiving(&state, receiving_history::read_days(query.days)).await)
}

// ---------------------------------------------------------------------------
// 12. PostgreSQL Lock Waits (`GET /api/admin/health/postgres-lock-waits`)
// ---------------------------------------------------------------------------

/// The sessions that wait for a lock and those that hold it, the longest
/// waiting first (`getPostgresLockWaits`): not checked when they could not be
/// read, never none. A statement is shown cut, without the secrets it may hold.
pub(crate) async fn handle_get_postgres_lock_waits(State(state): State<AdminState>) -> Response {
    let unchecked = || json_ok(json!({ "checked": false, "waits": [] }));
    let Some(pool) = state.postgres_pool() else {
        return unchecked();
    };
    match read_postgres_lock_waits(pool).await {
        Ok(waits) => json_ok(json!({ "checked": true, "waits": waits })),
        Err(err) => {
            tracing::error!(error = %err, "Could not read PostgreSQL's lock waits.");
            unchecked()
        }
    }
}

async fn read_postgres_lock_waits(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT w.pid AS waiting_pid,
                  ROUND(EXTRACT(EPOCH FROM (now() - w.query_start)))::float8 AS waiting_seconds,
                  concat_ws(': ', w.wait_event_type, w.wait_event) AS wait_event,
                  LEFT(w.query, 300) AS waiting_query,
                  b.pid AS blocking_pid,
                  b.state AS blocking_state,
                  ROUND(EXTRACT(EPOCH FROM (now() - COALESCE(b.xact_start, b.query_start))))::float8 AS blocking_seconds,
                  LEFT(b.query, 300) AS blocking_query
           FROM pg_stat_activity w
           JOIN LATERAL unnest(pg_blocking_pids(w.pid)) AS blocker(pid) ON true
           JOIN pg_stat_activity b ON b.pid = blocker.pid
           WHERE w.pid <> pg_backend_pid()
           ORDER BY waiting_seconds DESC NULLS LAST
           LIMIT 20"#,
    )
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let text = |name: &str| -> Result<Option<String>, sqlx::Error> {
                Ok(row
                    .try_get::<Option<String>, _>(name)?
                    .filter(|text| !text.trim().is_empty()))
            };
            let statement = |name: &str| -> Result<Option<String>, sqlx::Error> {
                Ok(text(name)?.map(|query| ou_log_redaction::scrub_secrets_from_text(&query)))
            };
            Ok(json!({
                "waitingPid": row.try_get::<i32, _>("waiting_pid")?,
                "waitingSeconds": row.try_get::<Option<f64>, _>("waiting_seconds")?,
                "waitEvent": text("wait_event")?,
                "waitingQuery": statement("waiting_query")?,
                "blockingPid": row.try_get::<i32, _>("blocking_pid")?,
                "blockingState": text("blocking_state")?,
                "blockingSeconds": row.try_get::<Option<f64>, _>("blocking_seconds")?,
                "blockingQuery": statement("blocking_query")?,
            }))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 13. Scheduled Jobs (`GET /api/admin/health/scheduled-jobs`)
// ---------------------------------------------------------------------------

/// Every scheduled job with what its runs say of it, the worst first, or why
/// they could not be listed.
async fn collect_scheduled_jobs(state: &AdminState) -> Value {
    let now = Utc::now();
    let read = match state.scheduled_jobs() {
        Some(jobs) => jobs.read(now).await,
        None => Err(ScheduledJobsUnread::NoJobsHere),
    };
    if let Err(ScheduledJobsUnread::RecordsUnreadable(err)) = &read {
        tracing::error!(error = %err, "Could not read when the scheduled jobs last ran.");
    }
    scheduled_jobs_answer(&read, now)
}

pub(crate) async fn handle_get_scheduled_jobs(State(state): State<AdminState>) -> Response {
    json_ok(collect_scheduled_jobs(&state).await)
}

// ---------------------------------------------------------------------------
// 14. Visitor Addresses (`GET /api/admin/health/visitor-addresses`)
// ---------------------------------------------------------------------------

/// The private addresses several people signed in from in the last 30 days,
/// how many there are and the most shared of them (`getSharedVisitorAddresses`),
/// as the support bundle's `visitorAddresses` holds them.
pub(crate) async fn handle_get_visitor_addresses(
    State(state): State<AdminState>,
    headers: HeaderMap,
) -> Response {
    match crate::support_bundle::visitor_addresses(&state, Utc::now()).await {
        Ok(report) => json_ok(report),
        Err(err) => {
            tracing::error!("Could not read the visitor addresses: {err}");
            server_error(&headers, "The visitor addresses could not be read.")
        }
    }
}

// ---------------------------------------------------------------------------
// 15. Network (`GET /api/admin/health/network` & `POST /api/admin/health/network`)
// ---------------------------------------------------------------------------

/// How long each of the page's reads may take (`NETWORK_PAGE_READ_TIMEOUT_MS`):
/// one that takes longer is shown as not read, so the page answers within
/// seconds whatever is slow.
const NETWORK_PAGE_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// One of the page's reads, within [`NETWORK_PAGE_READ_TIMEOUT`] (`readWithin`):
/// `None` when it fails or takes longer, said in the log.
async fn read_within<T, E: std::fmt::Display>(
    read: impl std::future::Future<Output = Result<T, E>>,
    what: &str,
) -> Option<T> {
    match tokio::time::timeout(NETWORK_PAGE_READ_TIMEOUT, read).await {
        Ok(Ok(value)) => Some(value),
        Ok(Err(err)) => {
            tracing::error!("Network & domains could not read {what}: {err}");
            None
        }
        Err(_) => {
            tracing::warn!(
                "Network & domains: {what} took over {} ms to read, and is shown as not read.",
                NETWORK_PAGE_READ_TIMEOUT.as_millis()
            );
            None
        }
    }
}

/// The page around what the Network check found (`readNetworkPage`): the
/// address check this request ran (`address`), else the last one, HOST's
/// certificate, the visitor addresses and the custom domains, each within its
/// time; none runs a check.
pub(crate) async fn read_network_page(
    state: &AdminState,
    network: Option<crate::network_check::NetworkCheckResult>,
    address: Option<crate::address_check::AddressCheckResult>,
) -> crate::network_page::NetworkPageAnswer {
    use crate::network_page::{
        build, read_custom_domain_certificate_counts, read_custom_domain_counts, NetworkPageFacts,
        NetworkPageVisitors, VisitorAddress,
    };
    let now = Utc::now();
    let settings = state.health_settings();
    let tls = &settings.tls_certificates;
    let pool = state.postgres_pool();
    let cache = state.cache_backend().map(|cache| cache.as_ref());
    let unread = || async { Err::<(), String>("PostgreSQL is not attached".to_string()) };
    let (address, served, visitors, counts, certificates, issues) = tokio::join!(
        async {
            match address {
                Some(ran) => Some(ran),
                None => read_within(
                    async { Ok::<_, String>(state.address_check_store().read(now).await) },
                    "the last address check",
                )
                .await
                .flatten(),
            }
        },
        read_within(
            async {
                Ok::<_, String>(
                    crate::tls_certificates::check_served_certificate(tls, now, false).await,
                )
            },
            "the certificate people get at HOST",
        ),
        read_within(
            async {
                match pool {
                    Some(pool) => {
                        crate::shared_visitor_addresses::read_shared_visitor_addresses(pool, now)
                            .await
                            .map(Some)
                    }
                    None => Ok(None),
                }
            },
            "the visitor addresses",
        ),
        read_within(
            async {
                match pool {
                    Some(pool) => read_custom_domain_counts(pool)
                        .await
                        .map_err(|err| err.to_string()),
                    None => unread().await.map(|()| Default::default()),
                }
            },
            "the custom domains",
        ),
        read_within(
            async {
                match pool {
                    Some(pool) => read_custom_domain_certificate_counts(pool, cache, tls, now)
                        .await
                        .map_err(|err| err.to_string()),
                    None => unread().await.map(|()| Default::default()),
                }
            },
            "the custom domains' certificates",
        ),
        read_within(
            async {
                match pool {
                    Some(pool) => {
                        crate::tls_certificates::read_primary_host_tls_certificate_issues(
                            pool, cache, tls, now,
                        )
                        .await
                        .map_err(|err| err.to_string())
                    }
                    None => unread().await.map(|()| Vec::new()),
                }
            },
            "HOST's certificate",
        ),
    );
    let visitors = NetworkPageVisitors {
        trusted_proxy_hops: settings.trusted_proxy_hops,
        window_days: crate::shared_visitor_addresses::WINDOW_DAYS,
        shared_addresses: visitors.flatten().map(|addresses| {
            addresses
                .into_iter()
                .map(|entry| VisitorAddress {
                    address: entry.address,
                    people: entry.people,
                })
                .collect()
        }),
    };
    // HTTP_PROTOCOL://HOST, as the server is set up: the address people open
    // (`AddressCheck.targetOf`), when HOST is one.
    let public_address = crate::network_page::public_address_of(&state.ingress.host, tls.is_https);
    build(
        NetworkPageFacts {
            install_kind: Some(settings.install_kind),
            public_address,
            address,
            served_certificate: served.flatten(),
            visitors: Some(visitors),
            custom_domain_counts: counts,
            custom_domain_certificates: certificates,
            tls_certificate_issues: issues,
            network,
        },
        now,
    )
}

/// `{ result, page }`: what the Network check found, or null when none ran in
/// the last day, and Network & domains built around it - with the address
/// check this request ran, else the last one (`answerNetworkCheck`).
async fn network_answer(
    state: &AdminState,
    result: Option<crate::network_check::NetworkCheckResult>,
    address: Option<crate::address_check::AddressCheckResult>,
) -> Value {
    let page = read_network_page(state, result.clone(), address).await;
    json!({
        "result": result,
        "page": page,
    })
}

/// `GET /api/admin/health/network`: what the last check found, kept for a day,
/// never a new one - loading the Health page, the doctor and the support
/// bundle only read.
pub(crate) async fn handle_get_network(State(state): State<AdminState>) -> Response {
    let result = state.network_check_store().read(Utc::now()).await;
    json_ok(network_answer(&state, result, None).await)
}

/// An address check now, kept for a day; one under way in this process is
/// joined (`runAddressCheck`). `None` when this process cannot make one.
async fn run_address_check(state: &AdminState) -> Option<crate::address_check::AddressCheckResult> {
    let options = Arc::clone(state.address_check_options()?);
    Some(
        state
            .address_check_store()
            .run(async move { crate::address_check::run(&options).await })
            .await,
    )
}

/// Whether a POST asks for the address check too: Network & domains' Run again
/// (`asksForAddressCheck`).
fn asks_for_address_check(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|body| body.get("address").and_then(Value::as_bool))
        == Some(true)
}

/// `POST /api/admin/health/network`: a Network check now, of the hosts this
/// server's settings use, kept for a day (`runNetworkCheck`); with a body that
/// asks for it (`{ address: true }`), the address check beside it. One that
/// cannot run leaves the page reading the last one, so the Network check's
/// answer still comes.
pub(crate) async fn handle_post_network(
    State(state): State<AdminState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(source) = state.network_settings() else {
        return server_error(
            &headers,
            "The Network check cannot read this server's settings in this process.",
        );
    };
    let settings = match source.read().await {
        Ok(settings) => settings,
        Err(err) => {
            tracing::error!("The Network check could not read this server's settings: {err}");
            return server_error(
                &headers,
                "The Network check could not read this server's settings.",
            );
        }
    };
    let targets = crate::network_targets::build(&settings);
    let options = Arc::clone(state.network_check_options());
    let (result, address) = tokio::join!(
        state
            .network_check_store()
            .run(async move { crate::network_check::run(targets, &options).await }),
        async {
            if !asks_for_address_check(&body) {
                return None;
            }
            let ran = run_address_check(&state).await;
            if ran.is_none() {
                tracing::error!("Network & domains could not run the address check: this process cannot make it.");
            }
            ran
        }
    );
    json_ok(network_answer(&state, Some(result), address).await)
}
