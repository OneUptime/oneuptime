//! The diagnostics somebody asked for on a network device's page, as its probe is handed them
//! (`POST /probe/network-device-diagnostic/list`, Node's `NetworkDeviceDiagnostic.ts`): a ping, a
//! traceroute, or an SNMP walk with the device's credentials.
//!
//! One that the probe cannot run is settled as Failed with its reason at once, because somebody
//! waits for the answer.

use super::{parse_uuid, PgProbeWorkStore};
use chrono::{DateTime, Utc};
use ou_domain_core::probe_work_hooks::diagnostics::{
    resolve_walk_start, DIAGNOSTIC_TYPES, SNMP_WALK, SNMP_WALK_CONTEXT_PROBE_UPGRADE_MESSAGE,
    SNMP_WALK_CREDENTIALS_UNREADABLE_MESSAGE, SNMP_WALK_NO_CREDENTIALS_MESSAGE,
    SNMP_WALK_PROBE_UPGRADE_MESSAGE,
};
use ou_monitor::network_device_hydration::{
    build_snmp_monitor_config, load_snmp_devices, InheritedSnmpCredentials, SnmpCredentialCarrier,
    SnmpDevice,
};
use ou_monitor::probe_step_gate::{is_capability_declared, probe_capability};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;

/// The most diagnostics one request is handed (`NETWORK_DEVICE_DIAGNOSTIC_CLAIM_LIMIT`).
pub const MAX_NETWORK_DEVICE_DIAGNOSTIC_CLAIM: i64 = 20;
/// A diagnostic that waited longer than this is not run any more: whoever asked has left the
/// page (`NETWORK_DEVICE_DIAGNOSTIC_CLAIM_WINDOW_IN_MINUTES`).
const CLAIM_WINDOW_IN_MINUTES: i64 = 10;

const PING_PACKET_COUNT: u32 = 5;
const PING_TIMEOUT_IN_MS: u32 = 5_000;
const TRACEROUTE_MAX_HOPS: u32 = 30;
const TRACEROUTE_TIMEOUT_IN_MS: u32 = 30_000;

/// Where a walk stops and offers to go on: a page a person can read (`SNMP_WALK_MAX_OIDS`).
const WALK_MAX_OIDS: u32 = 1_000;
/// The time a whole walk may take (`SNMP_WALK_TIME_BUDGET_IN_MS`).
const WALK_TIME_BUDGET_IN_MS: u32 = 45_000;
/// How long the probe waits for the answer to one request (`SNMP_WALK_REQUEST_TIMEOUT_IN_MS`).
const WALK_REQUEST_TIMEOUT_IN_MS: u32 = 5_000;
/// How many OIDs one request asks for (`SNMP_WALK_MAX_REPETITIONS`).
const WALK_MAX_REPETITIONS: u32 = 25;
/// Keeps a walk to about fifty requests a second (`SNMP_WALK_PAUSE_BETWEEN_REQUESTS_IN_MS`).
const WALK_PAUSE_BETWEEN_REQUESTS_IN_MS: u32 = 20;

/// What a probe can do with a diagnostic, as it says itself in `probeCapabilities`.
#[derive(Debug, Clone, Copy)]
pub struct DiagnosticCapabilities {
    pub walks_snmp: bool,
    /// It walks a device in an SNMPv3 context. A probe that cannot walks the default context.
    pub reads_snmp_v3_contexts: bool,
}

impl DiagnosticCapabilities {
    /// Reads them from the body of a probe's request.
    pub fn from_request(body: &Value) -> Self {
        Self {
            walks_snmp: is_capability_declared(body, probe_capability::SNMP_WALK),
            reads_snmp_v3_contexts: is_capability_declared(body, probe_capability::SNMP_V3_CONTEXT),
        }
    }
}

/// What one request for diagnostics claimed.
#[derive(Debug, Default)]
pub struct ClaimedDiagnostics {
    /// The diagnostics the probe is handed, oldest first.
    pub jobs: Vec<Value>,
    /// How many were claimed, also those that were settled as Failed.
    pub claimed: usize,
}

struct Diagnostic {
    id: Uuid,
    project_id: Uuid,
    device_id: Uuid,
    diagnostic_type: String,
    /// The address the person was looking at when they asked.
    hostname: String,
    walk_root_oid: Option<String>,
    walk_after_oid: Option<String>,
}

/// The devices a batch's walks are for, and what they may inherit credentials from.
struct WalkedDevices {
    devices: HashMap<Uuid, SnmpDevice>,
    /// `None` when it could not be read.
    inherited: Option<InheritedSnmpCredentials>,
}

impl PgProbeWorkStore {
    /// Claims up to `limit` diagnostics that wait for `probe_id`. One the probe cannot run is
    /// settled as Failed and not handed out.
    pub async fn claim_network_device_diagnostics(
        &self,
        probe_id: &str,
        limit: i64,
        capabilities: DiagnosticCapabilities,
        now: DateTime<Utc>,
    ) -> Result<ClaimedDiagnostics, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(ClaimedDiagnostics::default());
        };
        let claimed = self.claim_diagnostics(probe_uuid, limit, now).await?;
        let walked = self.load_walked_devices(&claimed, capabilities).await;

        let mut jobs = Vec::with_capacity(claimed.len());
        for diagnostic in &claimed {
            match job_of(diagnostic, walked.as_ref(), capabilities) {
                Ok(job) => jobs.push(job),
                Err(reason) => {
                    self.settle_as_failed(diagnostic.id, probe_uuid, &reason)
                        .await;
                }
            }
        }
        Ok(ClaimedDiagnostics {
            jobs,
            claimed: claimed.len(),
        })
    }

    async fn claim_diagnostics(
        &self,
        probe_id: Uuid,
        limit: i64,
        now: DateTime<Utc>,
    ) -> Result<Vec<Diagnostic>, sqlx::Error> {
        let window_start = now - chrono::Duration::minutes(CLAIM_WINDOW_IN_MINUTES);
        let rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT d."_id", d."createdAt"
                 FROM "NetworkDeviceDiagnostic" d
                 WHERE d."probeId" = $1
                   AND d."status" = 'Pending'
                   AND d."createdAt" >= $3
                   AND d."deletedAt" IS NULL
                 ORDER BY d."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF d SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "NetworkDeviceDiagnostic" AS d
                 SET "status" = 'In Progress',
                     "startedAt" = now(),
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE d."_id" = "pending"."_id"
                 RETURNING d."_id", d."projectId", d."networkDeviceId", d."diagnosticType",
                           d."hostname", d."snmpWalkRootOid", d."snmpWalkAfterOid"
               )
               SELECT c.*
               FROM "pending" p
               INNER JOIN "claimed" c ON c."_id" = p."_id"
               ORDER BY p."createdAt" ASC"#,
        )
        .bind(probe_id)
        .bind(limit.clamp(1, MAX_NETWORK_DEVICE_DIAGNOSTIC_CLAIM))
        .bind(window_start)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(Diagnostic {
                    id: row.try_get("_id")?,
                    project_id: row.try_get("projectId")?,
                    device_id: row.try_get("networkDeviceId")?,
                    diagnostic_type: row.try_get("diagnosticType")?,
                    hostname: row
                        .try_get::<Option<String>, _>("hostname")?
                        .map(|hostname| hostname.trim().to_string())
                        .unwrap_or_default(),
                    walk_root_oid: row.try_get("snmpWalkRootOid")?,
                    walk_after_oid: row.try_get("snmpWalkAfterOid")?,
                })
            })
            .collect()
    }

    /// Reads the devices that the walks among `claimed` are for, or `None` when they cannot be
    /// read: the claim is made, so the other diagnostics still go to the probe.
    async fn load_walked_devices(
        &self,
        claimed: &[Diagnostic],
        capabilities: DiagnosticCapabilities,
    ) -> Option<WalkedDevices> {
        let ids: Vec<Uuid> = claimed
            .iter()
            .filter(|diagnostic| capabilities.walks_snmp && diagnostic.diagnostic_type == SNMP_WALK)
            .map(|diagnostic| diagnostic.device_id)
            .collect();
        if ids.is_empty() {
            return None;
        }
        let failed = |err: sqlx::Error| {
            tracing::error!(error = %err, "could not read the SNMP credentials of the devices to walk");
        };
        let devices = load_snmp_devices(&self.pool, &self.secrets, &ids)
            .await
            .map_err(failed)
            .ok()?;
        let inherited = InheritedSnmpCredentials::load(&self.pool, &self.secrets, devices.values())
            .await
            .map_err(failed)
            .ok();
        Some(WalkedDevices { devices, inherited })
    }

    /// Settles a claimed diagnostic that the probe is not handed. When that fails it stays
    /// In Progress, and the rest of the batch still goes to the probe.
    async fn settle_as_failed(&self, id: Uuid, probe_id: Uuid, reason: &str) {
        tracing::warn!(diagnostic_id = %id, probe_id = %probe_id, reason, "a network device diagnostic was not handed to its probe");
        let settled = sqlx::query(
            r#"UPDATE "NetworkDeviceDiagnostic"
               SET "status" = 'Failed',
                   "statusMessage" = $3,
                   "completedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "deletedAt" IS NULL
                 AND "status" <> 'Completed'"#,
        )
        .bind(id)
        .bind(probe_id)
        .bind(reason)
        .execute(&self.pool)
        .await;
        if let Err(err) = settled {
            tracing::error!(diagnostic_id = %id, error = %err, "could not mark a network device diagnostic as Failed");
        }
    }
}

/// What the probe is told of `diagnostic`, or why it cannot be run.
fn job_of(
    diagnostic: &Diagnostic,
    walked: Option<&WalkedDevices>,
    capabilities: DiagnosticCapabilities,
) -> Result<Value, String> {
    if diagnostic.hostname.is_empty() {
        return Err("This device has no hostname or IP address to reach.".to_string());
    }
    let mut job = json!({
        "id": diagnostic.id.to_string(),
        "projectId": diagnostic.project_id.to_string(),
        "networkDeviceId": diagnostic.device_id.to_string(),
        "diagnosticType": diagnostic.diagnostic_type,
        "hostname": diagnostic.hostname,
    });
    match diagnostic.diagnostic_type.as_str() {
        "Ping" => {
            job["timeoutInMs"] = json!(PING_TIMEOUT_IN_MS);
            job["packetCount"] = json!(PING_PACKET_COUNT);
        }
        "Traceroute" => {
            job["timeoutInMs"] = json!(TRACEROUTE_TIMEOUT_IN_MS);
            job["maxHops"] = json!(TRACEROUTE_MAX_HOPS);
        }
        SNMP_WALK => {
            if !capabilities.walks_snmp {
                return Err(SNMP_WALK_PROBE_UPGRADE_MESSAGE.to_string());
            }
            let (snmp_monitor, snmp_walk) = walk_of(diagnostic, walked, capabilities)?;
            job["timeoutInMs"] = json!(WALK_TIME_BUDGET_IN_MS);
            job["snmpMonitor"] = snmp_monitor;
            job["snmpWalk"] = snmp_walk;
        }
        other => {
            return Err(format!(
                "Unsupported diagnostic type \"{other}\". Expected one of: {}.",
                DIAGNOSTIC_TYPES.join(", ")
            ));
        }
    }
    Ok(job)
}

/// What a walk is made with, and where it goes and stops: `snmpMonitor` and `snmpWalk`.
fn walk_of(
    diagnostic: &Diagnostic,
    walked: Option<&WalkedDevices>,
    capabilities: DiagnosticCapabilities,
) -> Result<(Value, Value), &'static str> {
    let walked = walked.ok_or(SNMP_WALK_CREDENTIALS_UNREADABLE_MESSAGE)?;
    let device = walked
        .devices
        .get(&diagnostic.device_id)
        .filter(|device| device.project_id == diagnostic.project_id)
        .ok_or("This device no longer exists.")?;
    let credentials: SnmpCredentialCarrier = match &walked.inherited {
        Some(inherited) => inherited.credentials_of(device),
        None if device.inherits_credentials() => {
            return Err(SNMP_WALK_CREDENTIALS_UNREADABLE_MESSAGE);
        }
        None => Some(device.own_credentials.clone())
            .filter(SnmpCredentialCarrier::has_usable_credentials),
    }
    .ok_or(SNMP_WALK_NO_CREDENTIALS_MESSAGE)?;

    let context = credentials.snmp_v3_context(device.snmp_v3_context_name.as_deref());
    if context.is_some() && !capabilities.reads_snmp_v3_contexts {
        return Err(SNMP_WALK_CONTEXT_PROBE_UPGRADE_MESSAGE);
    }
    let start = resolve_walk_start(
        diagnostic.walk_root_oid.clone().map(Value::String).as_ref(),
        diagnostic
            .walk_after_oid
            .clone()
            .map(Value::String)
            .as_ref(),
    )?;

    let mut snmp_monitor = build_snmp_monitor_config(
        &diagnostic.hostname,
        &credentials,
        Vec::new(),
        false,
        context,
    );
    snmp_monitor["timeout"] = json!(WALK_REQUEST_TIMEOUT_IN_MS);
    let mut snmp_walk = json!({
        "rootOid": start.root_oid,
        "maxOids": WALK_MAX_OIDS,
        "timeBudgetInMs": WALK_TIME_BUDGET_IN_MS,
        "requestTimeoutInMs": WALK_REQUEST_TIMEOUT_IN_MS,
        "maxRepetitions": WALK_MAX_REPETITIONS,
        "pauseBetweenRequestsInMs": WALK_PAUSE_BETWEEN_REQUESTS_IN_MS,
    });
    if let Some(after_oid) = start.after_oid {
        snmp_walk["afterOid"] = json!(after_oid);
    }
    Ok((snmp_monitor, snmp_walk))
}
