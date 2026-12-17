//! The automatic half of network device auto import rules (issue #3378), as Node's
//! `NetworkDeviceDiscovery:ProcessAutoImportRules` sweeps it
//! (`NetworkDeviceAutoImportRuleEngineService.processCompletedScan`).
//!
//! The probe's report of a scan's hosts clears the scan's `autoImportProcessedAt` marker; every
//! minute this hands each such scan - finished, or still sweeping (issue #3599) - to the
//! project's rules, and stamps the marker behind a compare-and-set on the run state it read, so
//! hosts that landed meanwhile are processed by the next tick. A scan whose claimed run has not
//! reported yet holds the run before's hosts and imports nothing; a project with no import rule
//! stamps its results without importing, so they never mass-import when a first rule is
//! written; a result older than [`MAX_RESULT_AGE_IN_HOURS`] is stamped with a warning (Run Now
//! imports old results deliberately).
//!
//! What a host imports under is [`crate::network_rule_matching::evaluate_auto_import_host`]: exclusion
//! rules veto whatever the host answered, an import rule takes a ping-only host only when it
//! opted in, and a rule with no condition matches nothing.

use crate::infra_jobs::discovery_scans::DISCOVERY_SCAN_STARTED_MESSAGE;
use crate::network_parity::run_discovery_import_job;
use crate::network_rule_matching::{
    evaluate_auto_import_host, AutoImportHostEvaluation, AutoImportRuleCandidate,
    DiscoveredHostFacts,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of the job.
pub const PROCESS_AUTO_IMPORT_RULES: &str = "NetworkDeviceDiscovery:ProcessAutoImportRules";

/// The oldest result the sweep imports from on its own (`MAX_RESULT_AGE_IN_HOURS`).
pub const MAX_RESULT_AGE_IN_HOURS: i64 = 24;

/// Scans one sweep reads (`LIMIT_MAX`).
const MAX_SCANS_PER_SWEEP: i64 = 10_000;

/// An enabled rule of a project, as the engine reads it (`loadEnabledRules`).
#[derive(Debug, Clone)]
struct EnabledRule {
    candidate: AutoImportRuleCandidate,
    monitor_template_id: Option<Uuid>,
    polling_interval_in_minutes: Option<i32>,
}

async fn enabled_rules(pool: &PgPool, project_id: Uuid) -> Result<Vec<EnabledRule>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "criteria", "ipMatchTarget", "sysNamePattern", "sysDescrPattern",
                  "sysObjectIdPattern", "includePingOnlyHosts", "isExclusion",
                  "monitorTemplateId", "pollingIntervalInMinutes"
           FROM "NetworkDeviceAutoImportRule"
           WHERE "projectId" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(EnabledRule {
                candidate: AutoImportRuleCandidate {
                    criteria: row.try_get("criteria")?,
                    ip_match_target: row.try_get("ipMatchTarget")?,
                    sys_name_pattern: row.try_get("sysNamePattern")?,
                    sys_descr_pattern: row.try_get("sysDescrPattern")?,
                    sys_object_id_pattern: row.try_get("sysObjectIdPattern")?,
                    include_ping_only_hosts: row.try_get("includePingOnlyHosts")?,
                    is_exclusion: row.try_get("isExclusion")?,
                },
                monitor_template_id: row.try_get("monitorTemplateId")?,
                polling_interval_in_minutes: row.try_get("pollingIntervalInMinutes")?,
            })
        })
        .collect()
}

/// A scan as the engine reads it, with the run state its stamp compares against.
#[derive(Debug, Clone)]
struct ScanRun {
    id: Uuid,
    project_id: Uuid,
    probe_id: Option<Uuid>,
    status: Option<String>,
    status_message: Option<String>,
    completed_at: Option<DateTime<Utc>>,
    version: i32,
    responded_host_count: Option<i32>,
    hosts: Vec<Value>,
}

impl ScanRun {
    fn is_waiting_for_first_report(&self) -> bool {
        self.status.as_deref() == Some("In Progress")
            && self.status_message.as_deref() == Some(DISCOVERY_SCAN_STARTED_MESSAGE)
    }

    fn is_too_old(&self, now: DateTime<Utc>) -> bool {
        self.completed_at
            .is_some_and(|at| at < now - Duration::hours(MAX_RESULT_AGE_IN_HOURS))
    }
}

/// The scan, read afresh: one whose run finished or is sweeping, and whose results are not
/// processed yet.
async fn read_scan(pool: &PgPool, scan_id: Uuid) -> Result<Option<ScanRun>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "probeId", "status", "statusMessage", "completedAt",
                  "version", "respondedHostCount", "discoveredDevices"
           FROM "NetworkDeviceDiscoveryScan"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
             AND "status" IN ('Completed', 'In Progress')
             AND "autoImportProcessedAt" IS NULL"#,
    )
    .bind(scan_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let hosts: Option<Value> = row.try_get("discoveredDevices")?;
    Ok(Some(ScanRun {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        probe_id: row.try_get("probeId")?,
        status: row.try_get("status")?,
        status_message: row.try_get("statusMessage")?,
        completed_at: row.try_get("completedAt")?,
        version: row.try_get("version")?,
        responded_host_count: row.try_get("respondedHostCount")?,
        hosts: hosts
            .and_then(|hosts| hosts.as_array().cloned())
            .unwrap_or_default(),
    }))
}

/// Marks the scan's results processed, only while its run state is what this pass read
/// (`stampScan`): results that landed meanwhile keep the marker clear for the next tick.
async fn stamp_scan(
    pool: &PgPool,
    scan: &ScanRun,
    waiting_for_first_report: bool,
) -> Result<bool, sqlx::Error> {
    let stamped = sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan"
           SET "autoImportProcessedAt" = now(), "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1
             AND "status" IS NOT DISTINCT FROM $2
             AND "completedAt" IS NOT DISTINCT FROM $3
             AND "version" = $4
             AND "respondedHostCount" IS NOT DISTINCT FROM $5
             AND (NOT $6 OR "statusMessage" = $7)"#,
    )
    .bind(scan.id)
    .bind(&scan.status)
    .bind(scan.completed_at)
    .bind(scan.version)
    .bind(scan.responded_host_count)
    .bind(waiting_for_first_report)
    .bind(DISCOVERY_SCAN_STARTED_MESSAGE)
    .execute(pool)
    .await?;
    Ok(stamped.rows_affected() > 0)
}

/// What one scan's pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanPass {
    /// Hosts an import rule matched and no exclusion vetoed, over the rules.
    pub hosts_imported: u64,
    /// Hosts an exclusion vetoed.
    pub hosts_excluded: u64,
    /// Imports run.
    pub imports: u64,
}

/// One scan through the project's rules (`processCompletedScan`): `None` when there was
/// nothing to do.
pub async fn process_scan(
    pool: &PgPool,
    scan_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<ScanPass>, sqlx::Error> {
    let Some(scan) = read_scan(pool, scan_id).await? else {
        return Ok(None);
    };
    if scan.is_waiting_for_first_report() {
        stamp_scan(pool, &scan, true).await?;
        return Ok(None);
    }
    let rules = enabled_rules(pool, scan.project_id).await?;
    if !rules.iter().any(|rule| !rule.candidate.is_exclusion) {
        // Nothing can import: these results are retired so they never accumulate.
        stamp_scan(pool, &scan, false).await?;
        return Ok(None);
    }
    if scan.is_too_old(now) {
        tracing::warn!(
            "Auto-import: scan {} completed more than {MAX_RESULT_AGE_IN_HOURS} hours ago; stamping it processed without importing. Use the rule's Run Now to import old results deliberately.",
            scan.id
        );
        stamp_scan(pool, &scan, false).await?;
        return Ok(None);
    }
    let candidates: Vec<AutoImportRuleCandidate> =
        rules.iter().map(|rule| rule.candidate.clone()).collect();
    let mut by_rule: Vec<Vec<Value>> = vec![Vec::new(); rules.len()];
    let mut pass = ScanPass::default();
    for host in &scan.hosts {
        match evaluate_auto_import_host(&candidates, &DiscoveredHostFacts::of(host)) {
            AutoImportHostEvaluation::Excluded(_) => pass.hosts_excluded += 1,
            AutoImportHostEvaluation::NotMatched => {}
            AutoImportHostEvaluation::Imported(matched) => {
                pass.hosts_imported += 1;
                for index in matched {
                    if let Some(hosts) = by_rule.get_mut(index) {
                        hosts.push(host.clone());
                    }
                }
            }
        }
    }
    for (rule, hosts) in rules.iter().zip(by_rule) {
        if hosts.is_empty() {
            continue;
        }
        let import_id = Uuid::new_v4();
        let total = hosts.len();
        let settings = json!({
            "source": "scan",
            "alerting": if rule.monitor_template_id.is_some() { "MonitorTemplate" } else { "None" },
            "monitorTemplateId": rule.monitor_template_id.map(|id| id.to_string()),
            "probeId": scan.probe_id.map(|id| id.to_string()),
            "pollingIntervalInMinutes": rule.polling_interval_in_minutes.unwrap_or(5),
        });
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryImport" (
                   "_id", "projectId", "networkDeviceDiscoveryScanId", "status",
                   "settings", "hosts", "results", "progress",
                   "resumeCount", "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, 'Queued', $4, $5, '{}'::jsonb, $6, 0, 1, 'System', now(), now())"#,
        )
        .bind(import_id)
        .bind(scan.project_id)
        .bind(scan.id)
        .bind(&settings)
        .bind(Value::Array(hosts))
        .bind(json!({ "total": total, "processed": 0 }))
        .execute(pool)
        .await?;
        pass.imports += 1;
        if let Err(err) = run_discovery_import_job(pool, import_id).await {
            tracing::error!(
                "Auto-import: the import of scan {}'s hosts failed: {err}",
                scan.id
            );
        }
    }
    stamp_scan(pool, &scan, false).await?;
    Ok(Some(pass))
}

/// What a sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutoImportSweep {
    /// Scans reached.
    pub reached: u64,
    /// Scans whose pass failed: tried again next tick.
    pub failed: u64,
    /// Hosts imported, over the scans.
    pub hosts_imported: u64,
}

/// One sweep: every scan with unprocessed results, the oldest result first, stopping between
/// scans once the deadline passes.
pub async fn sweep(
    pool: &PgPool,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<(AutoImportSweep, Option<String>), sqlx::Error> {
    let scans: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkDeviceDiscoveryScan"
           WHERE "deletedAt" IS NULL
             AND "status" IN ('Completed', 'In Progress')
             AND "autoImportProcessedAt" IS NULL
           ORDER BY "completedAt" ASC NULLS LAST, "_id" ASC
           LIMIT $1"#,
    )
    .bind(MAX_SCANS_PER_SWEEP)
    .fetch_all(pool)
    .await?;
    let mut sweep = AutoImportSweep::default();
    let mut first_error = None;
    for scan_id in &scans {
        if deadline.has_passed() {
            tracing::debug!(
                "NetworkDeviceDiscovery:ProcessAutoImportRules - the run's deadline has passed; stopping after {} of {} scan(s). The next tick resumes the other {}.",
                sweep.reached,
                scans.len(),
                scans.len() as u64 - sweep.reached
            );
            break;
        }
        sweep.reached += 1;
        match process_scan(pool, *scan_id, now).await {
            Ok(Some(pass)) => sweep.hosts_imported += pass.hosts_imported,
            Ok(None) => {}
            Err(err) => {
                // One bad scan never aborts the sweep: it keeps its marker for the next tick.
                tracing::error!(
                    "NetworkDeviceDiscovery:ProcessAutoImportRules - Error processing scan {scan_id}: {err}"
                );
                if first_error.is_none() {
                    first_error = Some(err.to_string());
                }
                sweep.failed += 1;
            }
        }
    }
    Ok((sweep, first_error))
}

#[derive(Debug)]
struct ProcessAutoImportRules {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for ProcessAutoImportRules {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (sweep, first_error) = sweep(&self.deps.pool, &ctx.deadline, Utc::now())
            .await
            .map_err(failed)?;
        // A run in which a scan failed ends as failed, once every other scan was worked on.
        ctx.report.partial(
            "discovery scans",
            sweep.failed,
            sweep.reached - sweep.failed,
            first_error,
        );
        Ok(JobExecutionResult {
            records_processed: sweep.reached,
            summary: format!(
                "Processed {} discovery scan(s) against their project's auto import rules; {} host(s) imported, {} scan(s) failed.",
                sweep.reached, sweep.hosts_imported, sweep.failed
            ),
        })
    }
}

/// Puts `NetworkDeviceDiscovery:ProcessAutoImportRules` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        PROCESS_AUTO_IMPORT_RULES,
        Arc::new(ProcessAutoImportRules { deps: deps.clone() }),
    );
}
