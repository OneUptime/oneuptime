//! What a probe reports of the discovery scan it runs (`POST /probe/discovery-scan/result`,
//! Node's `ProbeIngest/DiscoveryScan.ts`).

use super::{parse_uuid, PgProbeWorkStore};
use ou_domain_core::infra_jobs::discovery_scans::{
    DISCOVERY_SCAN_STARTED_MESSAGE, MINIMUM_RESCAN_INTERVAL_IN_MINUTES,
};
use serde_json::Value;

/// The characters `statusMessage` holds.
const MAX_STATUS_MESSAGE_LENGTH: usize = 500;

impl PgProbeWorkStore {
    /// Keeps a report of a scan's run: what the sweep has found so far (`isPartial`), or its
    /// end. Returns the `result` the probe is answered, `None` when no scan of this probe is
    /// meant.
    ///
    /// Written while the probe waits: it asks for its next scan right after, and the end of one
    /// run must never be taken for the end of the next.
    pub async fn record_discovery_scan_report(
        &self,
        probe_id: &str,
        report: &Value,
    ) -> Result<Option<&'static str>, sqlx::Error> {
        let scan_id = report.get("scanId").and_then(Value::as_str);
        let (Some(scan_id), Some(probe_id)) = (scan_id.and_then(parse_uuid), parse_uuid(probe_id))
        else {
            return Ok(None);
        };
        let ends_as = if report.get("isPartial") == Some(&Value::Bool(true)) {
            None
        } else if report.get("success") == Some(&Value::Bool(false)) {
            Some("Failed")
        } else {
            Some("Completed")
        };
        // A run that worked has found what it says, if only nothing. Any other report without a
        // list says nothing of the hosts, and those the run has reported before stay.
        let hosts = match report.get("discoveredDevices") {
            Some(Value::Array(hosts)) => Some(hosts.as_slice()),
            _ => (ends_as == Some("Completed")).then_some(&[][..]),
        };
        let count = |is_counted: fn(&Value) -> bool| {
            let hosts = hosts?.iter().filter(|host| is_counted(host));
            i64::try_from(hosts.count()).ok()
        };
        let scanned = report.get("scannedHostCount").and_then(Value::as_i64);
        let message = report.get("statusMessage").and_then(Value::as_str);
        let message = message.filter(|text| !text.is_empty()).map(|text| {
            text.chars()
                .take(MAX_STATUS_MESSAGE_LENGTH)
                .collect::<String>()
        });

        // Until the first report of a run, which the claim's message tells, the scan shows what
        // the run before has found. A report of progress alone brings no hosts to import, so it
        // leaves what tells the import rules of new ones.
        let written = sqlx::query(
            r#"UPDATE "NetworkDeviceDiscoveryScan"
               SET "discoveredDevices" = COALESCE($3, CASE WHEN "statusMessage" IS DISTINCT FROM $4 THEN "discoveredDevices" END),
                   "respondedHostCount" = COALESCE(CASE WHEN "isSnmpEnabled" THEN $5::int4 ELSE $6 END,
                                                   CASE WHEN "statusMessage" IS DISTINCT FROM $4 THEN "respondedHostCount" END),
                   "scannedHostCount" = COALESCE($7, CASE WHEN "statusMessage" IS DISTINCT FROM $4 THEN "scannedHostCount" END),
                   "statusMessage" = COALESCE($8, NULLIF("statusMessage", $4)),
                   "autoImportProcessedAt" = CASE WHEN $3 IS NULL AND $9 IS NULL THEN "autoImportProcessedAt" END,
                   "status" = COALESCE($9, "status"),
                   "completedAt" = CASE WHEN $9 IS NULL THEN "completedAt" ELSE NOW() END,
                   "nextScanAt" = CASE WHEN $9 IS NOT NULL AND "isRecurring" AND "rescanIntervalInMinutes" > 0
                                       THEN NOW() + GREATEST("rescanIntervalInMinutes", $10) * INTERVAL '1 minute'
                                       ELSE "nextScanAt" END,
                   "updatedAt" = NOW(),
                   "version" = "version" + CASE WHEN $3 IS NULL AND $9 IS NULL THEN 0 ELSE 1 END
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "deletedAt" IS NULL
                 AND ("status" = 'In Progress' OR ($9::text IS NOT NULL AND "status" <> 'Pending'))"#,
        )
        .bind(scan_id)
        .bind(probe_id)
        .bind(hosts.map(sqlx::types::Json))
        .bind(DISCOVERY_SCAN_STARTED_MESSAGE)
        .bind(count(|host| host.get("snmpReachable") != Some(&Value::Bool(false))))
        .bind(count(|_| true))
        .bind(scanned)
        .bind(message)
        .bind(ends_as)
        .bind(MINIMUM_RESCAN_INTERVAL_IN_MINUTES)
        .execute(self.pool())
        .await?;
        if written.rows_affected() > 0 {
            return Ok(Some(if ends_as.is_none() { "partial" } else { "ok" }));
        }

        // A scan that waits to run again, or that ended before this progress of it came.
        let is_of_probe: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "NetworkDeviceDiscoveryScan"
                              WHERE "_id" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL)"#,
        )
        .bind(scan_id)
        .bind(probe_id)
        .fetch_one(self.pool())
        .await?;
        Ok(is_of_probe.then_some("discarded"))
    }
}
