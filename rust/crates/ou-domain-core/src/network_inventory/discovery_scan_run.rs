//! Running a discovery scan again, now: the route behind "Run Again", for a person and for an API
//! key (`NetworkDeviceDiscoveryScanService.runAgain`). The same scan is queued for its probe, and
//! its last results stay until the first report of the new run.
//!
//! What it refuses with are sentences that the Dashboard has in every language
//! (`DiscoveryScanRun.ts`).

use super::*;
use crate::network_parity::HOSTED_PROBE_RUNS_NO_SCAN;
use crate::probe_pending_work::{self, feature};

const DISCOVERY_SCAN: &str = "NetworkDeviceDiscoveryScan";

/// The audit log says who asked for a run, and when, although only OneUptime writes these columns.
const RUN_COLUMNS: &[&str] = &["status", "runRequestedAt"];

const NO_SUCH_SCAN: &str = "This scan no longer exists. Refresh the list to see the latest scans.";
const MAY_NOT_RUN_IT: &str =
    "You may not edit this project's discovery scans, so you cannot run one.";
const IS_QUEUED: &str = "This scan is already queued to run. It starts when its probe picks it up.";
const IS_RUNNING: &str = "This scan is already running. Run it again once this run finishes.";
const PROBE_IS_GONE: &str =
    "This scan's probe no longer exists, so the scan cannot run. Pick another probe in Edit.";

/// The scan's probe: its name, how it is connected, whether it is a global one, and its project.
type ProbeOfScan = (Option<String>, Option<String>, Option<bool>, Option<Uuid>);

/// Queued for a probe that is away, the scan would wait with its last results out of reach.
fn probe_is_away(name: Option<&str>) -> String {
    let name = name.map(str::trim).filter(|name| !name.is_empty());
    let named = name.map(|name| format!(", {name},")).unwrap_or_default();
    format!("This scan's probe{named} is not connected to OneUptime, so the scan cannot run now. Start the probe, or pick another probe in Edit.")
}

/// `POST /network-device-discovery-scan/{scanId}/run`.
pub(super) async fn network_discovery_scan_run(
    State(state): State<Arc<CoreDomainState>>,
    Path(scan_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let scan_id = parse_uuid(&scan_id, "Invalid scanId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_server_product_is_on(&state, ProductKey::Network).await?;
    // Running a scan edits it, enforced per-record via PgService (#16547).
    let update = DatabaseRequestType::Update;
    check_model_permissions(&NETWORK_DEVICE_DISCOVERY_SCAN, &props, update)?;
    rbac::assert_caller_may_update_row(
        &state,
        DISCOVERY_SCAN,
        &scan_id,
        &project_id,
        &props,
        NO_SUCH_SCAN,
        MAY_NOT_RUN_IT,
    )
    .await?;

    let asked_at = now_of(&state);
    if let (Some(pool), Ok(scan), Ok(project)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&scan_id),
        Uuid::parse_str(&project_id),
    ) {
        let run = AskedRun {
            scan,
            project,
            asked_at,
            is_billing_enabled: state.config.billing_enabled,
            // An API key is no person.
            asked_by: props
                .user_id
                .as_deref()
                .and_then(|user| Uuid::parse_str(user.trim()).ok()),
        };
        let record = (DISCOVERY_SCAN, scan_id.as_str(), project_id.as_str());
        let probe = told_to_audit_log(&state, &props, record, RUN_COLUMNS, run.queue(pool)).await?;
        // The probe hears of the run within seconds, not at its next look.
        if let Some(cache) = state.cache.as_deref() {
            let probe = probe.to_string();
            probe_pending_work::mark_pending(cache, &probe, feature::DISCOVERY_SCANS).await;
        }
    }

    Ok(Json(json!({
        "projectId": project_id,
        "scanId": scan_id,
        "status": "Pending",
        "runRequestedAt": asked_at.to_rfc3339_opts(SecondsFormat::Millis, true),
    })))
}

/// A run that somebody asked for.
struct AskedRun {
    scan: Uuid,
    project: Uuid,
    asked_at: DateTime<Utc>,
    is_billing_enabled: bool,
    asked_by: Option<Uuid>,
}

impl AskedRun {
    /// Queues the scan and returns the ID of its probe, or says why it cannot run now. The scan is
    /// locked from the look at it to the write, so when two ask at the same moment, one queues it
    /// and the other hears that it is queued.
    async fn queue(self, pool: &PgPool) -> Result<Uuid, DomainError> {
        let mut transaction = pool.begin().await.map_err(failed)?;
        let scan: Option<(String, Uuid)> = sqlx::query_as(
            r#"SELECT "status", "probeId" FROM "NetworkDeviceDiscoveryScan"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               FOR UPDATE"#,
        )
        .bind(self.scan)
        .bind(self.project)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(failed)?;
        let Some((status, probe)) = scan else {
            return Err(DomainError::NotFound(NO_SUCH_SCAN.to_string()));
        };
        match status.as_str() {
            "Completed" | "Failed" => {}
            "Pending" => return Err(DomainError::BadData(IS_QUEUED.to_string())),
            _ => return Err(DomainError::BadData(IS_RUNNING.to_string())),
        }

        let seen: Option<ProbeOfScan> = sqlx::query_as(
            r#"SELECT "name", "connectionStatus", "isGlobalProbe", "projectId" FROM "Probe"
               WHERE "_id" = $1 AND ("projectId" IS NULL OR "projectId" = $2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(probe)
        .bind(self.project)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(failed)?;
        let Some((name, connection, is_global, project)) = seen else {
            return Err(DomainError::BadData(PROBE_IS_GONE.to_string()));
        };
        if infra_inventory::is_hosted_probe(is_global, project, self.is_billing_enabled) {
            return Err(DomainError::BadData(HOSTED_PROBE_RUNS_NO_SCAN.to_string()));
        }
        if connection.as_deref() != Some("connected") {
            return Err(DomainError::BadData(probe_is_away(name.as_deref())));
        }

        // A scan that repeats gets its next time from the end of this run.
        sqlx::query(
            r#"UPDATE "NetworkDeviceDiscoveryScan"
               SET "status" = 'Pending',
                   "statusMessage" = NULL,
                   "startedAt" = NULL,
                   "completedAt" = NULL,
                   "nextScanAt" = NULL,
                   "runRequestedAt" = $2,
                   "runRequestedByUserId" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(self.scan)
        .bind(self.asked_at)
        .bind(self.asked_by)
        .execute(&mut *transaction)
        .await
        .map_err(failed)?;
        transaction.commit().await.map_err(failed)?;
        Ok(probe)
    }
}

fn failed(error: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("Failed queueing discovery scan: {error}"))
}
