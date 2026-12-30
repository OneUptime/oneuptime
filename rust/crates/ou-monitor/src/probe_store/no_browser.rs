//! The synthetic monitors that a probe without a browser leaves unchecked (#16934).
//!
//! A synthetic monitor is checked in a browser. A probe whose browser runner is missing, or does
//! not answer, says so when it checks in and asks for no synthetic monitor, so a monitor that no
//! other probe checks would keep the status it last had, with nothing to say that nobody looks.

use super::{
    active_statuses, parse_id, probeable_sql, PgProbeStore, ProbeStoreError, SYNTHETIC_MONITOR,
};
use chrono::{DateTime, Duration, Utc};
pub use ou_workers::executors::monitors::{checked_again_job, no_probe_can_check_job};
use uuid::Uuid;

/// How long a probe has to run without a browser, and a check to wait for it, before nobody is
/// said to check its monitor: longer than a browser runner takes to start again.
pub const NO_BROWSER_AFTER_MINUTES: i64 = 5;

/// Monitors one check-in of a probe names, at most: its next one names the next of them.
const NAMED_PER_CHECK_IN: i64 = 500;

impl PgProbeStore {
    /// The synthetic monitors that wait for the probe `probe_id`, which has no browser for
    /// `reason`, that no other probe checks meanwhile, and that do not say `reason` yet
    /// (`Monitor.noProbeCanCheckReason`). Of several probes without a browser the reason of the
    /// first stays, so that two of them do not take turns.
    pub async fn monitors_without_a_browser(
        &self,
        probe_id: &str,
        reason: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, ProbeStoreError> {
        let Some(probe) = parse_id(probe_id) else {
            return Ok(Vec::new());
        };
        let statement = format!(
            r#"SELECT m."_id"
               FROM "MonitorProbe" mp
               INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
               INNER JOIN "Project" p ON mp."projectId" = p."_id"
               WHERE mp."probeId" = $1
                 AND mp."isEnabled" = true
                 AND mp."nextPingAt" <= $2
                 AND m."monitorType" = $4
                 AND m."noProbeCanCheckReason" IS DISTINCT FROM $5
                 AND {}
                 AND NOT EXISTS (
                   SELECT 1
                   FROM "MonitorProbe" other
                   INNER JOIN "Probe" op ON op."_id" = other."probeId"
                   WHERE other."monitorId" = m."_id"
                     AND other."probeId" <> $1
                     AND other."isEnabled" = true
                     AND other."deletedAt" IS NULL
                     AND op."deletedAt" IS NULL
                     AND op."connectionStatus" IS DISTINCT FROM 'disconnected'
                     AND (
                       COALESCE(other."nextPingAt" > $2, true)
                       OR (m."noProbeCanCheckReason" IS NOT NULL AND other."probeId" < $1)
                     )
                 )
               ORDER BY mp."nextPingAt" ASC
               LIMIT $6"#,
            probeable_sql("$3")
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(statement))
            .bind(probe)
            .bind(now - Duration::minutes(NO_BROWSER_AFTER_MINUTES))
            .bind(active_statuses())
            .bind(SYNTHETIC_MONITOR)
            .bind(reason)
            .bind(NAMED_PER_CHECK_IN)
            .fetch_all(&self.pool)
            .await?)
    }
}
