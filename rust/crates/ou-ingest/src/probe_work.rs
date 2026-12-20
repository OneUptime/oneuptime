//! PostgreSQL-backed claim and lookup operations for all non-monitor probe work
//! routes (#14020):
//!
//! - Network device polling (`POST /probe/network-device/list`) with SNMP
//!   credential inheritance (`NetworkSnmpCredentialProfile`, inline columns,
//!   `NetworkSite` hierarchy) and `NetworkDeviceOidTemplate` merging;
//! - On-demand network device diagnostics (`POST /probe/network-device-diagnostic/list`);
//! - Network discovery scans (`POST /probe/discovery-scan/list`);
//! - Packet capture capability & claim/stop (`POST /probe/packet-capture/{capability,list}`);
//! - SNMPv3 trap receiver user sync & report storage (`POST /probe/snmp-trap/receiver`);
//! - Agentless collection & connection test claims:
//!   - Host (`POST /probe/host/work`)
//!   - VMware vCenter (`POST /probe/vmware/work`)
//!   - XCP-ng (`POST /probe/xcp-ng/work`)
//!   - Storage Array (`POST /probe/storage-array/work`)
//!   - OpenStack Cloud (`POST /probe/openstack/work`)
//!   - OpenStack Checks (`POST /probe/openstack/checks/work`)
//!   - Data Security (`POST /probe/data-security/work`)
//!   - Data Observability (`POST /probe/data-observability/work`)

use chrono::{DateTime, Utc};
use ou_model_hooks::packet_capture::{
    self, CompletionRecordResult, PacketCaptureDbError, SanitizedCapability,
};
use ou_model_hooks::xcp_ng_events;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::network_device_hydration::{build_snmp_monitor_config, SnmpCredentialCarrier};
use ou_monitor::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use ou_monitor::snmp_tables::{to_walk_requests, MAX_SNMP_TABLES};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// Maximum project IDs attached to one SNMPv3 credential's `signedBy` (`SnmpV3CredentialHolders.ts`).
const MAX_SNMP_V3_CREDENTIAL_HOLDER_PROJECTS: usize = 1000;
/// Maximum device IDs attached to one SNMPv3 credential's `signedBy`.
const MAX_SNMP_V3_CREDENTIAL_HOLDER_DEVICES: usize = 256;
/// Maximum site IDs attached to one SNMPv3 credential's `signedBy`.
const MAX_SNMP_V3_CREDENTIAL_HOLDER_SITES: usize = 64;

/// The most network devices one `/probe/network-device/list` call hands out,
/// and what a probe that asks for no number is handed, when
/// `NETWORK_DEVICE_POLL_FETCH_LIMIT` does not say (Node's `DEVICE_POLL_FETCH_LIMIT`).
pub const DEFAULT_NETWORK_DEVICE_POLL_FETCH_LIMIT: i64 = 250;

/// `NETWORK_DEVICE_POLL_FETCH_LIMIT`: a whole number of 1 or more, else
/// [`DEFAULT_NETWORK_DEVICE_POLL_FETCH_LIMIT`]; a value that is no such
/// number is a warning.
pub fn network_device_poll_fetch_limit(
    env: &ou_config::EnvSource,
    warnings: &mut Vec<ou_config::ConfigWarning>,
) -> i64 {
    env.parse_int(
        "NETWORK_DEVICE_POLL_FETCH_LIMIT",
        DEFAULT_NETWORK_DEVICE_POLL_FETCH_LIMIT,
        Some(1),
        None,
        warnings,
    )
}
/// Maximum diagnostics handed out per `/probe/network-device-diagnostic/list` call.
pub const MAX_NETWORK_DEVICE_DIAGNOSTIC_CLAIM: i64 = 5;
/// Maximum diagnostic pending age window (15 minutes).
const DIAGNOSTIC_CLAIM_WINDOW_MINUTES: i64 = 15;
/// Maximum excluded scan IDs accepted on `/probe/discovery-scan/list`.
pub const MAX_EXCLUDED_SCAN_IDS: usize = 128;
/// Maximum packet captures a probe runs concurrently (`PACKET_CAPTURE_PROBE_CONCURRENCY`).
pub const PACKET_CAPTURE_PROBE_CONCURRENCY: i64 = 2;
/// Maximum running packet capture IDs read from one `/probe/packet-capture/list` call
/// (`MAX_RUNNING_PACKET_CAPTURE_IDS_PER_REQUEST`).
pub const MAX_RUNNING_PACKET_CAPTURE_IDS: usize = 32;
/// A Pending capture older than this is left for the stale-capture sweep to fail, not handed
/// out (`PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES`).
pub const PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES: i64 = 5;
/// The longest capture (`HARD_MAX_PACKET_CAPTURE_LIMITS.maxDurationInSeconds`).
const PACKET_CAPTURE_MAX_DURATION_IN_SECONDS: i64 = 30 * 60;
/// The most packets a capture keeps (`HARD_MAX_PACKET_CAPTURE_LIMITS.maxPackets`).
const PACKET_CAPTURE_MAX_PACKETS: i64 = 1_000_000;
/// The largest capture file (`HARD_MAX_PACKET_CAPTURE_LIMITS.maxFileSizeInMB`).
const PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB: i64 = 25;
/// Message returned when a global probe reports packet capture capability.
pub const GLOBAL_PROBE_PACKET_CAPTURE_MESSAGE: &str = "Packet capture runs only on a project's own probes. This is a global probe, so its captures stay off.";
/// Default concurrency cap for agentless probe collection work claims.
const AGENTLESS_COLLECTION_CLAIM_CAP: i64 = 4;
/// Storage array collection claim cap (`STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY`).
const STORAGE_ARRAY_COLLECTION_CLAIM_CAP: i64 = 2;
/// Concurrency cap for agentless host collection work claims (`HOST_PROBE_COLLECTION_CONCURRENCY`).
const HOST_COLLECTION_CLAIM_CAP: i64 = 16;
/// Batch size for pending host connection tests (`HOST_PROBE_TEST_BATCH_SIZE`).
const HOST_TEST_BATCH_SIZE: i64 = 5;
/// Batch size for pending OpenStack connection tests (`OPENSTACK_PROBE_TEST_BATCH_SIZE`).
const OPENSTACK_TEST_BATCH_SIZE: i64 = 5;
/// Concurrency cap for OpenStack API checks (`OPENSTACK_PROBE_API_CHECK_CONCURRENCY`).
const OPENSTACK_API_CHECK_CLAIM_CAP: i64 = 16;
/// Concurrency cap for OpenStack lifecycle checks (`OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY`).
const OPENSTACK_LIFECYCLE_CHECK_CLAIM_CAP: i64 = 4;
/// Default batch size for pending agentless connection tests.
const AGENTLESS_TEST_BATCH_SIZE: i64 = 4;
/// Default batch size for data security / data observability store claims.
const DATA_STORE_CLAIM_LIMIT: i64 = 4;

fn active_statuses() -> Vec<String> {
    ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn parse_uuid(s: &str) -> Option<Uuid> {
    Uuid::parse_str(s.trim()).ok()
}

/// Parses bounded UUID lists (`runningHostIds`, `runningPacketCaptureIds`, etc.).
pub fn parse_uuid_list(value: Option<&Value>, max_len: usize) -> Vec<Uuid> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(Value::as_str)
        .filter_map(parse_uuid)
        .take(max_len)
        .collect()
}

/// Whether `id` is a UUID as OneUptime writes one: 8-4-4-4-12 hex digits
/// (`ObjectID.isValidUUID`).
pub(crate) fn is_canonical_uuid(id: &str) -> bool {
    id.len() == 36 && Uuid::try_parse(id).is_ok()
}

/// A capture's limit held to the hard maximum, or the hard maximum when it is missing or below
/// one (`toJob`'s `holdTo`).
fn hold_capture_limit(value: Option<i32>, hard_maximum: i64) -> i64 {
    match value.map(i64::from) {
        Some(limit) if limit >= 1 => limit.min(hard_maximum),
        _ => hard_maximum,
    }
}

/// A BPF expression as it is stored and run: trimmed, with runs of spaces made one
/// (`PacketCaptureFilterUtil.normalize`).
fn normalize_bpf_filter(expression: &str) -> String {
    expression
        .trim()
        .split(' ')
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A claimed capture as the probe runs it (`PacketCaptureService.toJob`): its limits held to
/// the hard maximums once more, and its file size in bytes - the probe's `PacketCaptureJob`.
pub fn packet_capture_job(
    id: Uuid,
    interface_name: Option<String>,
    bpf_filter: Option<String>,
    max_duration_in_seconds: Option<i32>,
    max_packets: Option<i32>,
    max_file_size_in_mb: Option<i32>,
) -> Value {
    json!({
        "id": id.to_string(),
        "interfaceName": interface_name.unwrap_or_default(),
        "bpfFilter": normalize_bpf_filter(bpf_filter.as_deref().unwrap_or_default()),
        "maxDurationInSeconds": hold_capture_limit(
            max_duration_in_seconds,
            PACKET_CAPTURE_MAX_DURATION_IN_SECONDS,
        ),
        "maxPackets": hold_capture_limit(max_packets, PACKET_CAPTURE_MAX_PACKETS),
        "maxFileSizeInBytes": hold_capture_limit(
            max_file_size_in_mb,
            PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB,
        ) * 1024
            * 1024,
    })
}

/// PostgreSQL-backed work claim store for non-monitor probe routes.
#[derive(Clone)]
pub struct PgProbeWorkStore {
    pool: PgPool,
    secrets: KeySecrets,
}

impl std::fmt::Debug for PgProbeWorkStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgProbeWorkStore").finish_non_exhaustive()
    }
}

impl PgProbeWorkStore {
    /// Creates a new work store over `pool` using `secrets` to reveal encrypted columns.
    pub fn new(pool: PgPool, secrets: KeySecrets) -> Self {
        Self { pool, secrets }
    }

    /// Returns the underlying PostgreSQL connection pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    fn reveal_opt(&self, raw: Option<String>) -> Option<String> {
        raw.and_then(|s| self.secrets.reveal(&s))
    }

    fn reveal_json_opt(&self, table: &str, column: &str, stored: Option<Value>) -> Option<Value> {
        stored.map(|stored| self.secrets.reveal_json(table, column, &stored))
    }

    // ------------------------------------------------------------------------
    // 1. Network Device Polling (`POST /probe/network-device/list`)
    // ------------------------------------------------------------------------

    /// Atomically claims up to `limit` due pollable `"NetworkDevice"` rows for `probe_id`,
    /// resolves SNMP credentials (device profile -> device inline -> site profile),
    /// merges same-project OID templates, and returns wire payloads for `ou-probe`.
    pub async fn claim_network_devices(
        &self,
        probe_id: &str,
        limit: i64,
        probe_supports_v3_context: bool,
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, bool), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), false));
        };
        // The caller holds it to NETWORK_DEVICE_POLL_FETCH_LIMIT.
        let clamped_limit = limit.max(1);

        let claimed_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"WITH "due" AS (
                 SELECT nd."_id",
                        GREATEST(1, COALESCE(nd."pollingIntervalInMinutes", 5)) AS "intervalMins"
                 FROM "NetworkDevice" nd
                 INNER JOIN "Project" p ON nd."projectId" = p."_id"
                 INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
                 WHERE nd."probeId" = $1
                   AND nd."nextPollAt" <= $2
                   AND nd."isPollingEnabled" = true
                   AND nd."deletedAt" IS NULL
                   AND nd."hostname" IS NOT NULL
                   AND (pr."isGlobalProbe" = true OR pr."projectId" = nd."projectId")
                   AND (nd."monitoringMethod" IS NULL OR nd."monitoringMethod" <> 'Monitor')
                   AND p."deletedAt" IS NULL
                   AND p."isBlocked" = false
                   AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($4::text[]))
                   AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($4::text[]))
                 ORDER BY nd."nextPollAt" ASC, nd."lastPolledAt" ASC NULLS FIRST
                 LIMIT $3
                 FOR NO KEY UPDATE OF nd SKIP LOCKED
               ),
               "updated" AS (
                 UPDATE "NetworkDevice" AS nd
                 SET "lastPolledAt" = $2,
                     "nextPollAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                     "updatedAt" = CURRENT_TIMESTAMP
                 FROM "due"
                 WHERE nd."_id" = "due"."_id"
                 RETURNING nd."_id"
               )
               SELECT "_id" FROM "updated""#,
        )
        .bind(probe_uuid)
        .bind(now)
        .bind(clamped_limit)
        .bind(active_statuses())
        .fetch_all(&self.pool)
        .await?;

        let is_full_batch = i64::try_from(claimed_ids.len()).unwrap_or(0) >= clamped_limit;
        if claimed_ids.is_empty() {
            return Ok((Vec::new(), false));
        }

        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "hostname", "siteId", "snmpCredentialProfileId",
                      "oidTemplateId", "snmpVersion", "snmpCommunityString", "snmpPort",
                      "snmpV3SecurityLevel", "snmpV3Username", "snmpV3AuthProtocol",
                      "snmpV3AuthKey", "snmpV3PrivProtocol", "snmpV3PrivKey",
                      "snmpV3Auth", "snmpV3ContextName", "walkInterfaces",
                      "collectEndpoints", "snmpOids", "snmpTables"
               FROM "NetworkDevice"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&claimed_ids)
        .fetch_all(&self.pool)
        .await?;

        let mut profile_ids: HashSet<Uuid> = HashSet::new();
        let mut site_ids: HashSet<Uuid> = HashSet::new();
        let mut template_ids: HashSet<Uuid> = HashSet::new();

        struct DeviceRow {
            id: Uuid,
            project_id: Uuid,
            hostname: String,
            site_id: Option<Uuid>,
            profile_id: Option<Uuid>,
            template_id: Option<Uuid>,
            context_name: Option<String>,
            walk_interfaces: bool,
            collect_endpoints: bool,
            snmp_oids: Vec<Value>,
            snmp_tables: Vec<Value>,
            carrier: SnmpCredentialCarrier,
        }

        let mut loaded = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(hostname) = row
                .try_get::<Option<String>, _>("hostname")?
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let profile_id: Option<Uuid> = row.try_get("snmpCredentialProfileId")?;
            let site_id: Option<Uuid> = row.try_get("siteId")?;
            let template_id: Option<Uuid> = row.try_get("oidTemplateId")?;
            if let Some(pid) = profile_id {
                profile_ids.insert(pid);
            }
            if let Some(sid) = site_id {
                site_ids.insert(sid);
            }
            if let Some(tid) = template_id {
                template_ids.insert(tid);
            }
            let carrier = SnmpCredentialCarrier {
                snmp_version: row.try_get("snmpVersion")?,
                snmp_community_string: self.reveal_opt(row.try_get("snmpCommunityString")?),
                snmp_port: row.try_get("snmpPort")?,
                snmp_v3_security_level: row.try_get("snmpV3SecurityLevel")?,
                snmp_v3_username: row.try_get("snmpV3Username")?,
                snmp_v3_auth_protocol: row.try_get("snmpV3AuthProtocol")?,
                snmp_v3_auth_key: self.reveal_opt(row.try_get("snmpV3AuthKey")?),
                snmp_v3_priv_protocol: row.try_get("snmpV3PrivProtocol")?,
                snmp_v3_priv_key: self.reveal_opt(row.try_get("snmpV3PrivKey")?),
                legacy_snmp_v3_auth: self.reveal_json_opt(
                    "NetworkDevice",
                    "snmpV3Auth",
                    row.try_get("snmpV3Auth")?,
                ),
            };
            let snmp_oids = row
                .try_get::<Option<Value>, _>("snmpOids")?
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            let snmp_tables = row
                .try_get::<Option<Value>, _>("snmpTables")?
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            loaded.push(DeviceRow {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                hostname,
                site_id,
                profile_id,
                template_id,
                context_name: row.try_get("snmpV3ContextName")?,
                walk_interfaces: row
                    .try_get::<Option<bool>, _>("walkInterfaces")?
                    .unwrap_or(true),
                collect_endpoints: row
                    .try_get::<Option<bool>, _>("collectEndpoints")?
                    .unwrap_or(false),
                snmp_oids,
                snmp_tables,
                carrier,
            });
        }

        let (sites, extra_profiles) = self.load_site_chain(&site_ids).await?;
        profile_ids.extend(extra_profiles);
        let profiles = self.load_snmp_profiles(&profile_ids).await?;
        let templates = self.load_oid_templates(&template_ids).await?;

        let mut devices = Vec::with_capacity(loaded.len());
        for d in loaded {
            let resolved = resolve_snmp_carrier(
                d.project_id,
                d.profile_id,
                &d.carrier,
                d.site_id,
                &sites,
                &profiles,
            );
            let has_context = d
                .context_name
                .as_deref()
                .is_some_and(|c| !c.trim().is_empty());
            let can_snmp = resolved
                .as_ref()
                .is_some_and(SnmpCredentialCarrier::has_usable_credentials)
                && (!has_context || probe_supports_v3_context);

            if let (true, Some(carrier)) = (can_snmp, resolved) {
                let mut oids = Vec::new();
                let mut merged_tables: Vec<Value> = Vec::new();
                let mut table_index_by_key: HashMap<String, usize> = HashMap::new();
                let mut push_table_defs = |defs: &[Value]| {
                    for def in defs {
                        let Some(key) = def
                            .get("key")
                            .and_then(Value::as_str)
                            .map(|k| k.trim().to_ascii_lowercase())
                            .filter(|k| !k.is_empty())
                        else {
                            continue;
                        };
                        if let Some(&pos) = table_index_by_key.get(&key) {
                            merged_tables[pos] = def.clone();
                        } else if merged_tables.len() < MAX_SNMP_TABLES {
                            table_index_by_key.insert(key, merged_tables.len());
                            merged_tables.push(def.clone());
                        }
                    }
                };
                if let Some(tid) = d.template_id {
                    if let Some((tpl_proj, tpl_oids, tpl_tables)) = templates.get(&tid) {
                        if *tpl_proj == d.project_id {
                            oids.extend(tpl_oids.iter().cloned());
                            push_table_defs(tpl_tables);
                        }
                    }
                }
                oids.extend(d.snmp_oids);
                push_table_defs(&d.snmp_tables);
                let walk_requests = to_walk_requests(&merged_tables);

                let mut snmp_monitor = build_snmp_monitor_config(
                    &d.hostname,
                    &carrier,
                    oids,
                    d.walk_interfaces,
                    d.context_name.as_deref(),
                );
                if let Some(obj) = snmp_monitor.as_object_mut() {
                    if !walk_requests.is_empty() {
                        obj.insert("tables".to_string(), Value::Array(walk_requests));
                    }
                    obj.insert(
                        "collectEndpoints".to_string(),
                        Value::Bool(d.collect_endpoints),
                    );
                }
                devices.push(json!({
                    "networkDeviceId": d.id.to_string(),
                    "hostname": d.hostname,
                    "pollMode": "snmp",
                    "collectEndpoints": d.collect_endpoints,
                    "collectTransceivers": d.walk_interfaces,
                    "snmpMonitor": snmp_monitor,
                }));
            } else {
                devices.push(json!({
                    "networkDeviceId": d.id.to_string(),
                    "hostname": d.hostname,
                    "pollMode": "ping",
                    "collectEndpoints": d.collect_endpoints,
                }));
            }
        }

        Ok((devices, is_full_batch))
    }

    /// Returns when the probe's next pollable network device comes due after `after`.
    pub async fn next_network_device_due_at(
        &self,
        probe_id: &str,
        after: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(None);
        };
        sqlx::query_scalar(
            r#"SELECT MIN(nd."nextPollAt")
               FROM "NetworkDevice" nd
               INNER JOIN "Project" p ON nd."projectId" = p."_id"
               INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
               WHERE nd."probeId" = $1
                 AND nd."nextPollAt" > $2
                 AND nd."isPollingEnabled" = true
                 AND nd."deletedAt" IS NULL
                 AND nd."hostname" IS NOT NULL
                 AND (pr."isGlobalProbe" = true OR pr."projectId" = nd."projectId")
                 AND (nd."monitoringMethod" IS NULL OR nd."monitoringMethod" <> 'Monitor')
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($3::text[]))
                 AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($3::text[]))"#,
        )
        .bind(probe_uuid)
        .bind(after)
        .bind(active_statuses())
        .fetch_one(&self.pool)
        .await
    }

    // ------------------------------------------------------------------------
    // 2. Network Device Diagnostics (`POST /probe/network-device-diagnostic/list`)
    // ------------------------------------------------------------------------

    /// Atomically claims up to `limit` pending diagnostics for `probe_id`.
    pub async fn claim_network_device_diagnostics(
        &self,
        probe_id: &str,
        limit: i64,
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(Vec::new());
        };
        let clamped_limit = limit.clamp(1, MAX_NETWORK_DEVICE_DIAGNOSTIC_CLAIM);
        let window_start = now - chrono::Duration::minutes(DIAGNOSTIC_CLAIM_WINDOW_MINUTES);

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
        .bind(probe_uuid)
        .bind(clamped_limit)
        .bind(window_start)
        .fetch_all(&self.pool)
        .await?;

        if rows.is_empty() {
            return Ok(Vec::new());
        }

        // Collect device IDs referenced by SNMP Walk diagnostics for credential hydration.
        let mut walk_device_ids: Vec<Uuid> = Vec::new();
        for row in &rows {
            let dtype: Option<String> = row.try_get("diagnosticType")?;
            if dtype
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("SNMP Walk"))
            {
                if let Some(did) = row.try_get::<Option<Uuid>, _>("networkDeviceId")? {
                    if !walk_device_ids.contains(&did) {
                        walk_device_ids.push(did);
                    }
                }
            }
        }
        let walk_configs = self.load_device_snmp_configs(&walk_device_ids).await?;

        let mut jobs = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let device_id: Option<Uuid> = row.try_get("networkDeviceId")?;
            let dtype: String = row
                .try_get::<Option<String>, _>("diagnosticType")?
                .unwrap_or_else(|| "Ping".to_string());
            let hostname: String = row
                .try_get::<Option<String>, _>("hostname")?
                .unwrap_or_default();
            let root_oid: Option<String> = row.try_get("snmpWalkRootOid")?;
            let after_oid: Option<String> = row.try_get("snmpWalkAfterOid")?;

            let mut job = json!({
                "id": id.to_string(),
                "networkDeviceDiagnosticId": id.to_string(),
                "networkDeviceId": device_id.map(|u| u.to_string()),
                "diagnosticType": dtype,
                "hostname": hostname,
                "pingPacketCount": 4,
                "pingTimeoutInMs": 5000,
                "tracerouteMaxHops": 30,
                "tracerouteTimeoutInMs": 3000,
            });
            if dtype.eq_ignore_ascii_case("SNMP Walk") {
                if let Some(did) = device_id {
                    if let Some((dev_proj, snmp_cfg)) = walk_configs.get(&did) {
                        if *dev_proj == project_id {
                            if let Some(obj) = job.as_object_mut() {
                                let mut walk = snmp_cfg.clone();
                                if let Some(wo) = walk.as_object_mut() {
                                    if let Some(ref r) = root_oid {
                                        wo.insert("rootOid".to_string(), Value::String(r.clone()));
                                    }
                                    if let Some(ref a) = after_oid {
                                        wo.insert("afterOid".to_string(), Value::String(a.clone()));
                                    }
                                }
                                obj.insert("snmpWalk".to_string(), walk);
                            }
                        }
                    }
                }
            }
            jobs.push(job);
        }

        Ok(jobs)
    }

    // ------------------------------------------------------------------------
    // 3. Discovery Scans (`POST /probe/discovery-scan/list`)
    // ------------------------------------------------------------------------

    /// Atomically claims up to 1 pending `"NetworkDeviceDiscoveryScan"` for `probe_id`,
    /// skipping any IDs in `exclude_scan_ids` and revealing encrypted SNMP credentials.
    pub async fn claim_discovery_scans(
        &self,
        probe_id: &str,
        exclude_scan_ids: &[Uuid],
    ) -> Result<Vec<Value>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(Vec::new());
        };

        let rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT s."_id", s."createdAt"
                 FROM "NetworkDeviceDiscoveryScan" s
                 WHERE s."probeId" = $1
                   AND s."status" = 'Pending'
                   AND s."deletedAt" IS NULL
                   AND NOT (s."_id" = ANY($2::uuid[]))
                 ORDER BY s."createdAt" ASC
                 LIMIT 1
                 FOR NO KEY UPDATE OF s SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "NetworkDeviceDiscoveryScan" AS s
                 SET "status" = 'In Progress',
                     "startedAt" = now(),
                     "statusMessage" = 'Discovery scan started by probe.',
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE s."_id" = "pending"."_id"
                 RETURNING s."_id", s."projectId", s."name", s."cidr",
                           s."isSnmpEnabled", s."isNetbiosLookupEnabled",
                           s."useShortDeviceNames", s."snmpConfigs", s."snmpVersion",
                           s."snmpCommunityString", s."snmpPort", s."snmpV3SecurityLevel",
                           s."snmpV3Username", s."snmpV3AuthProtocol", s."snmpV3AuthKey",
                           s."snmpV3PrivProtocol", s."snmpV3PrivKey", s."version"
               )
               SELECT * FROM "claimed""#,
        )
        .bind(probe_uuid)
        .bind(exclude_scan_ids)
        .fetch_all(&self.pool)
        .await?;

        let mut scans = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let snmp_configs = self.reveal_json_opt(
                "NetworkDeviceDiscoveryScan",
                "snmpConfigs",
                row.try_get("snmpConfigs")?,
            );

            scans.push(json!({
                "_id": id.to_string(),
                "id": id.to_string(),
                "projectId": project_id.to_string(),
                "name": row.try_get::<Option<String>, _>("name")?,
                "cidr": row.try_get::<Option<String>, _>("cidr")?,
                "isSnmpEnabled": row.try_get::<Option<bool>, _>("isSnmpEnabled")?.unwrap_or(false),
                "isNetbiosLookupEnabled": row.try_get::<Option<bool>, _>("isNetbiosLookupEnabled")?.unwrap_or(false),
                "useShortDeviceNames": row.try_get::<Option<bool>, _>("useShortDeviceNames")?.unwrap_or(false),
                "snmpConfigs": snmp_configs,
                "snmpVersion": row.try_get::<Option<String>, _>("snmpVersion")?,
                "snmpCommunityString": self.reveal_opt(row.try_get("snmpCommunityString")?),
                "snmpPort": row.try_get::<Option<i32>, _>("snmpPort")?,
                "snmpV3SecurityLevel": row.try_get::<Option<String>, _>("snmpV3SecurityLevel")?,
                "snmpV3Username": row.try_get::<Option<String>, _>("snmpV3Username")?,
                "snmpV3AuthProtocol": row.try_get::<Option<String>, _>("snmpV3AuthProtocol")?,
                "snmpV3AuthKey": self.reveal_opt(row.try_get("snmpV3AuthKey")?),
                "snmpV3PrivProtocol": row.try_get::<Option<String>, _>("snmpV3PrivProtocol")?,
                "snmpV3PrivKey": self.reveal_opt(row.try_get("snmpV3PrivKey")?),
                "version": row.try_get::<Option<i32>, _>("version")?.unwrap_or(1),
            }));
        }

        Ok(scans)
    }

    // ------------------------------------------------------------------------
    // 4. Packet Captures (`POST /probe/packet-capture/{capability,list}`)
    // ------------------------------------------------------------------------

    /// Persists a project probe's sanitized packet capture capability
    /// (`PacketCaptureService.recordProbeCapability`).
    /// Returns `Ok(false)` for global probes or probes without a project (which never capture).
    pub async fn record_packet_capture_capability(
        &self,
        probe_id: &str,
        is_global_probe: bool,
        capability: &SanitizedCapability,
    ) -> Result<bool, sqlx::Error> {
        if is_global_probe {
            return Ok(false);
        }
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(false);
        };
        packet_capture::record_probe_capability_pg(&self.pool, probe_uuid, capability).await
    }

    /// Marks a Running capture Failed for `probe_id` (`PacketCaptureService.recordFailure`).
    pub async fn record_packet_capture_failure(
        &self,
        probe_id: &str,
        capture_id: Uuid,
        status_message: &str,
    ) -> Result<bool, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(false);
        };
        packet_capture::record_failure_pg(&self.pool, probe_uuid, capture_id, status_message).await
    }

    /// Marks a Running capture Completed for `probe_id`, checking the pcap file, size limit,
    /// and trailing packet boundary (`PacketCaptureService.recordCompletion`).
    pub async fn record_packet_capture_completion(
        &self,
        probe_id: &str,
        capture_id: Uuid,
        pcap: Option<&[u8]>,
        end_reason: Option<&str>,
        status_message: Option<&str>,
    ) -> Result<CompletionRecordResult, PacketCaptureDbError> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(CompletionRecordResult::NotRunning);
        };
        packet_capture::record_completion_pg(
            &self.pool,
            probe_uuid,
            capture_id,
            pcap,
            end_reason,
            status_message,
        )
        .await
    }

    /// Hears from the captures a probe says it is running, and says which of them to stop
    /// (`PacketCaptureService.findCapturesToStop`): each one that is still this probe's and
    /// Running is marked as heard from - its `updatedAt`, which the stale-capture sweep reads -
    /// and the answer is every other one named: stopped from the dashboard, deleted, failed by
    /// the sweep, or never this probe's. The ids come back trimmed and lower-cased, once each.
    pub async fn find_packet_captures_to_stop(
        &self,
        probe_id: &str,
        running_ids: &[String],
    ) -> Result<Vec<String>, sqlx::Error> {
        let mut requested: Vec<String> = Vec::new();
        for id in running_ids {
            let id = id.trim().to_lowercase();
            if !requested.contains(&id) {
                requested.push(id);
            }
        }
        let valid: Vec<Uuid> = requested
            .iter()
            .filter(|id| is_canonical_uuid(id))
            .filter_map(|id| parse_uuid(id))
            .collect();

        let mut keep_running: HashSet<String> = HashSet::new();
        if let (false, Some(probe_uuid)) = (valid.is_empty(), parse_uuid(probe_id)) {
            let rows = sqlx::query(
                r#"UPDATE "PacketCapture"
                   SET "updatedAt" = now()
                   WHERE "_id" = ANY($1::uuid[])
                     AND "probeId" = $2
                     AND "status" = 'Running'
                     AND "deletedAt" IS NULL
                   RETURNING "_id", "stopRequestedAt""#,
            )
            .bind(&valid)
            .bind(probe_uuid)
            .fetch_all(&self.pool)
            .await?;
            for row in rows {
                let stop_requested_at: Option<DateTime<Utc>> = row.try_get("stopRequestedAt")?;
                if stop_requested_at.is_none() {
                    let id: Uuid = row.try_get("_id")?;
                    keep_running.insert(id.to_string());
                }
            }
        }

        Ok(requested
            .into_iter()
            .filter(|id| !keep_running.contains(id))
            .collect())
    }

    /// Hands a probe its Pending captures, oldest first, at most `limit`, and marks them
    /// Running (`PacketCaptureService.claimPendingForProbe`): one self-committing statement,
    /// locked `FOR NO KEY UPDATE SKIP LOCKED`, so two replicas of one probe never run the same
    /// capture. Captures older than the pickup window are left for the sweep to fail: whoever
    /// started one has been told it was not picked up. Never a global probe's.
    pub async fn claim_packet_captures(
        &self,
        probe_id: &str,
        is_global_probe: bool,
        limit: i64,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(Vec::new());
        };
        let clamped_limit = limit.clamp(0, PACKET_CAPTURE_PROBE_CONCURRENCY);
        if is_global_probe || clamped_limit == 0 {
            return Ok(Vec::new());
        }
        let pickup_window_start =
            Utc::now() - chrono::Duration::minutes(PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES);

        let rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT pc."_id", pc."interfaceName", pc."bpfFilter",
                        pc."maxDurationInSeconds", pc."maxPackets", pc."maxFileSizeInMB",
                        pc."createdAt"
                 FROM "PacketCapture" pc
                 INNER JOIN "Probe" pr ON pc."probeId" = pr."_id"
                 WHERE pc."probeId" = $1
                   AND pr."isGlobalProbe" = false
                   AND pr."projectId" = pc."projectId"
                   AND pc."status" = 'Pending'
                   AND pc."createdAt" >= $3
                   AND pc."deletedAt" IS NULL
                 ORDER BY pc."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF pc SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "PacketCapture" AS pc
                 SET "status" = 'Running',
                     "startedAt" = now(),
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE pc."_id" = "pending"."_id"
                 RETURNING pc."_id"
               )
               SELECT p."_id", p."interfaceName", p."bpfFilter", p."maxDurationInSeconds",
                      p."maxPackets", p."maxFileSizeInMB"
               FROM "pending" p
               INNER JOIN "claimed" c ON c."_id" = p."_id"
               ORDER BY p."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(clamped_limit)
        .bind(pickup_window_start)
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|row| -> Result<Value, sqlx::Error> {
                Ok(packet_capture_job(
                    row.try_get("_id")?,
                    row.try_get("interfaceName")?,
                    row.try_get("bpfFilter")?,
                    row.try_get("maxDurationInSeconds")?,
                    row.try_get("maxPackets")?,
                    row.try_get("maxFileSizeInMB")?,
                ))
            })
            .collect()
    }

    // ------------------------------------------------------------------------
    // 5. SNMP Trap Receiver (`POST /probe/snmp-trap/receiver`)
    // ------------------------------------------------------------------------

    /// Syncs a probe's SNMPv3 trap receiver report onto `"Probe"."snmpTrapReceiver"`
    /// and returns decrypted SNMPv3 users for devices and default sites assigned to `probe_id`.
    pub async fn sync_snmp_trap_receiver(
        &self,
        probe_id: &str,
        report: Option<&Value>,
    ) -> Result<(Vec<Value>, bool), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), false));
        };

        let mut is_report_kept = false;
        if let Some(rep) = report.filter(|v| v.is_object()) {
            let done = sqlx::query(
                r#"UPDATE "Probe"
                   SET "snmpTrapReceiver" = $2,
                       "updatedAt" = CURRENT_TIMESTAMP
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(probe_uuid)
            .bind(rep)
            .execute(&self.pool)
            .await?;
            is_report_kept = done.rows_affected() > 0;
        }

        let is_enabled = report
            .and_then(|r| r.get("isEnabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !is_enabled {
            return Ok((Vec::new(), is_report_kept));
        }

        // Load SNMPv3 credentials from devices assigned to this probe and credential profiles
        // linked to those devices or sites whose default probe is this probe.
        let device_rows = sqlx::query(
            r#"SELECT nd."_id", nd."projectId", nd."snmpVersion", nd."snmpV3Username",
                      nd."snmpV3SecurityLevel", nd."snmpV3AuthProtocol", nd."snmpV3AuthKey",
                      nd."snmpV3PrivProtocol", nd."snmpV3PrivKey", nd."snmpEngineId",
                      nd."snmpCredentialProfileId", nd."siteId"
               FROM "NetworkDevice" nd
               INNER JOIN "Project" p ON nd."projectId" = p."_id"
               INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
               WHERE nd."probeId" = $1
                 AND nd."deletedAt" IS NULL
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (pr."isGlobalProbe" = true OR pr."projectId" = nd."projectId")"#,
        )
        .bind(probe_uuid)
        .fetch_all(&self.pool)
        .await?;

        let site_profile_rows = sqlx::query(
            r#"SELECT ns."_id", ns."projectId", ns."snmpCredentialProfileId"
               FROM "NetworkSite" ns
               INNER JOIN "Project" p ON ns."projectId" = p."_id"
               INNER JOIN "Probe" pr ON ns."probeId" = pr."_id"
               WHERE ns."probeId" = $1
                 AND ns."snmpCredentialProfileId" IS NOT NULL
                 AND ns."deletedAt" IS NULL
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (pr."isGlobalProbe" = true OR pr."projectId" = ns."projectId")"#,
        )
        .bind(probe_uuid)
        .fetch_all(&self.pool)
        .await?;

        let mut profile_ids: HashSet<Uuid> = HashSet::new();
        let mut site_ids: HashSet<Uuid> = HashSet::new();
        let mut site_direct_profiles: Vec<(Uuid, Uuid, Uuid)> = Vec::new();
        for row in &site_profile_rows {
            if let Some(pid) = row.try_get::<Option<Uuid>, _>("snmpCredentialProfileId")? {
                let site_id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                profile_ids.insert(pid);
                site_direct_profiles.push((site_id, project_id, pid));
            }
        }
        for row in &device_rows {
            if let Some(pid) = row.try_get::<Option<Uuid>, _>("snmpCredentialProfileId")? {
                profile_ids.insert(pid);
            }
            if let Some(sid) = row.try_get::<Option<Uuid>, _>("siteId")? {
                site_ids.insert(sid);
            }
        }
        let (sites, extra_profiles) = self.load_site_chain(&site_ids).await?;
        profile_ids.extend(extra_profiles);
        let profiles = self.load_snmp_profiles(&profile_ids).await?;

        struct CollectedV3User {
            first_project_id: String,
            username: String,
            security_level: Option<String>,
            auth_protocol: Option<String>,
            auth_key: Option<String>,
            priv_protocol: Option<String>,
            priv_key: Option<String>,
            engine_id: Option<String>,
            project_ids: BTreeSet<String>,
            device_ids: BTreeSet<String>,
            site_ids: BTreeSet<String>,
        }

        type CredKey = (
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let mut index_by_cred: HashMap<CredKey, usize> = HashMap::new();
        let mut collected: Vec<CollectedV3User> = Vec::new();
        let mut record_holder = |project_id: Uuid,
                                 device_id: Option<Uuid>,
                                 holder_site_id: Option<Uuid>,
                                 carrier: &SnmpCredentialCarrier,
                                 engine_id: Option<String>| {
            let is_v3 = carrier
                .snmp_version
                .as_deref()
                .is_some_and(|v| v.eq_ignore_ascii_case("V3") || v == "3");
            if !is_v3 {
                return;
            }
            let Some(username) = carrier
                .snmp_v3_username
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            else {
                return;
            };
            let clean_engine_id = engine_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let key: CredKey = (
                username.to_string(),
                carrier.snmp_v3_security_level.clone(),
                carrier.snmp_v3_auth_protocol.clone(),
                carrier.snmp_v3_auth_key.clone(),
                carrier.snmp_v3_priv_protocol.clone(),
                carrier.snmp_v3_priv_key.clone(),
                clean_engine_id.clone(),
            );
            let proj_lower = project_id.to_string().to_ascii_lowercase();
            let entry = if let Some(&idx) = index_by_cred.get(&key) {
                &mut collected[idx]
            } else {
                let idx = collected.len();
                index_by_cred.insert(key, idx);
                collected.push(CollectedV3User {
                    first_project_id: proj_lower.clone(),
                    username: username.to_string(),
                    security_level: carrier.snmp_v3_security_level.clone(),
                    auth_protocol: carrier.snmp_v3_auth_protocol.clone(),
                    auth_key: carrier.snmp_v3_auth_key.clone(),
                    priv_protocol: carrier.snmp_v3_priv_protocol.clone(),
                    priv_key: carrier.snmp_v3_priv_key.clone(),
                    engine_id: clean_engine_id,
                    project_ids: BTreeSet::new(),
                    device_ids: BTreeSet::new(),
                    site_ids: BTreeSet::new(),
                });
                &mut collected[idx]
            };
            entry.project_ids.insert(proj_lower);
            if let Some(did) = device_id {
                entry
                    .device_ids
                    .insert(did.to_string().to_ascii_lowercase());
            }
            if let Some(sid) = holder_site_id {
                entry.site_ids.insert(sid.to_string().to_ascii_lowercase());
            }
        };

        for row in device_rows {
            let device_id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let profile_id: Option<Uuid> = row.try_get("snmpCredentialProfileId")?;
            let site_id: Option<Uuid> = row.try_get("siteId")?;
            let engine_id: Option<String> = row.try_get("snmpEngineId")?;
            let inline = SnmpCredentialCarrier {
                snmp_version: row.try_get("snmpVersion")?,
                snmp_community_string: None,
                snmp_port: None,
                snmp_v3_security_level: row.try_get("snmpV3SecurityLevel")?,
                snmp_v3_username: row.try_get("snmpV3Username")?,
                snmp_v3_auth_protocol: row.try_get("snmpV3AuthProtocol")?,
                snmp_v3_auth_key: self.reveal_opt(row.try_get("snmpV3AuthKey")?),
                snmp_v3_priv_protocol: row.try_get("snmpV3PrivProtocol")?,
                snmp_v3_priv_key: self.reveal_opt(row.try_get("snmpV3PrivKey")?),
                legacy_snmp_v3_auth: None,
            };
            if let Some(resolved) =
                resolve_snmp_carrier(project_id, profile_id, &inline, site_id, &sites, &profiles)
            {
                record_holder(project_id, Some(device_id), None, &resolved, engine_id);
            }
        }
        for (site_id, project_id, pid) in site_direct_profiles {
            if let Some((prof_proj, carrier)) = profiles.get(&pid) {
                if *prof_proj == project_id {
                    record_holder(project_id, None, Some(site_id), carrier, None);
                }
            }
        }

        let mut users: Vec<Value> = Vec::with_capacity(collected.len());
        for entry in collected {
            let mut obj = Map::new();
            obj.insert("username".to_string(), Value::String(entry.username));
            obj.insert(
                "projectId".to_string(),
                Value::String(entry.first_project_id),
            );
            if let Some(level) = entry.security_level {
                obj.insert("securityLevel".to_string(), Value::String(level));
            }
            if let Some(proto) = entry.auth_protocol {
                obj.insert("authProtocol".to_string(), Value::String(proto));
            }
            if let Some(k) = entry.auth_key {
                obj.insert("authKey".to_string(), Value::String(k));
            }
            if let Some(proto) = entry.priv_protocol {
                obj.insert("privProtocol".to_string(), Value::String(proto));
            }
            if let Some(k) = entry.priv_key {
                obj.insert("privKey".to_string(), Value::String(k));
            }
            if let Some(eid) = entry.engine_id {
                obj.insert("engineId".to_string(), Value::String(eid));
            }
            // Attach bounded `signedBy` credential holders (`SnmpV3CredentialHolders.ts`, #14428).
            if !entry.project_ids.is_empty()
                && entry.project_ids.len() <= MAX_SNMP_V3_CREDENTIAL_HOLDER_PROJECTS
            {
                let mut signed_by = Map::new();
                signed_by.insert(
                    "projectIds".to_string(),
                    Value::Array(entry.project_ids.into_iter().map(Value::String).collect()),
                );
                if !entry.device_ids.is_empty()
                    && entry.device_ids.len() <= MAX_SNMP_V3_CREDENTIAL_HOLDER_DEVICES
                {
                    signed_by.insert(
                        "deviceIds".to_string(),
                        Value::Array(entry.device_ids.into_iter().map(Value::String).collect()),
                    );
                }
                if !entry.site_ids.is_empty()
                    && entry.site_ids.len() <= MAX_SNMP_V3_CREDENTIAL_HOLDER_SITES
                {
                    signed_by.insert(
                        "siteIds".to_string(),
                        Value::Array(entry.site_ids.into_iter().map(Value::String).collect()),
                    );
                }
                obj.insert("signedBy".to_string(), Value::Object(signed_by));
            }
            users.push(Value::Object(obj));
        }

        Ok((users, is_report_kept))
    }

    // ------------------------------------------------------------------------
    // 6. Agentless Collection & Connection Test Work Claims
    //
    // A collection is claimed when it is due. One with no due time is claimed only while it was
    // never tried (it has no status): the rest are halted - the login was refused, and trying it
    // again could lock the account - or not a probe's any more, until an edit makes them due.
    //
    // A connection test is handed out once, and the secrets it carried for its probe are wiped
    // from its row by the same statement, so none waits in the table for a report.
    // ------------------------------------------------------------------------

    /// Claims due `"Host"` collections + pending `"HostConnectionTest"` rows (`POST /probe/host/work`).
    pub async fn claim_host_work(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let col_limit =
            (HOST_COLLECTION_CLAIM_CAP - i64::try_from(running_ids.len()).unwrap_or(0)).max(0);
        let mut collections = Vec::new();
        if col_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT h."_id",
                            GREATEST(1, COALESCE(h."collectionIntervalInMinutes", 5)) AS "intervalMins"
                     FROM "Host" h
                     INNER JOIN "Project" p ON h."projectId" = p."_id"
                     WHERE h."collectionProbeId" = $1
                       AND h."collectionMethod" = 'Probe'
                       AND (h."collectionStatus" IS NULL OR h."collectionStatus" <> ALL(ARRAY['AuthFailed', 'UntrustedIdentity', 'Paused']))
                       AND h."isArchived" = false
                       AND h."deletedAt" IS NULL
                       AND (h."nextCollectionAt" <= $2 OR (h."nextCollectionAt" IS NULL AND h."collectionStatus" IS NULL))
                       AND NOT (h."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY h."nextCollectionAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF h SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "Host" AS h
                     SET "lastCollectionAt" = $2,
                         "collectionClaimedAt" = $2,
                         "collectionClaimedByProbeId" = $1,
                         "nextCollectionAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE h."_id" = "due"."_id"
                     RETURNING h."_id", h."projectId", h."name", h."hostIdentifier", h."collectionAddress",
                               h."collectionPort", h."collectionProtocol", h."collectionUseTls",
                               h."collectionOptions", h."collectionSettingsVersion",
                               h."hostCredentialProfileId", h."trustedIdentityFingerprint",
                               "due"."intervalMins" AS "collectionIntervalInMinutes"
                   )
                   SELECT c.*,
                          cp."authMethod" AS "cpAuthMethod",
                          cp."username" AS "cpUsername",
                          cp."password" AS "cpPassword",
                          cp."sshPrivateKey" AS "cpSshPrivateKey",
                          cp."sshPassphrase" AS "cpSshPassphrase",
                          cp."winRmDomain" AS "cpWinRmDomain",
                          cp."snmpCommunity" AS "cpSnmpCommunity",
                          cp."snmpV3SecurityLevel" AS "cpSnmpV3SecurityLevel",
                          cp."snmpV3AuthProtocol" AS "cpSnmpV3AuthProtocol",
                          cp."snmpV3AuthKey" AS "cpSnmpV3AuthKey",
                          cp."snmpV3PrivProtocol" AS "cpSnmpV3PrivProtocol",
                          cp."snmpV3PrivKey" AS "cpSnmpV3PrivKey"
                   FROM "claimed" c
                   LEFT JOIN "HostCredentialProfile" cp
                     ON cp."_id" = c."hostCredentialProfileId"
                    AND cp."projectId" = c."projectId"
                    AND cp."deletedAt" IS NULL"#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(col_limit)
            .bind(running_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let name: Option<String> = row.try_get("name")?;
                let host_identifier: Option<String> = row.try_get("hostIdentifier")?;
                let protocol: Option<String> = row.try_get("collectionProtocol")?;
                let interval_mins: i32 = row.try_get("collectionIntervalInMinutes")?;
                let auth_method: Option<String> = row.try_get("cpAuthMethod")?;
                let username: Option<String> = row.try_get("cpUsername")?;
                let password = self.reveal_opt(row.try_get("cpPassword")?);
                let ssh_private_key = self.reveal_opt(row.try_get("cpSshPrivateKey")?);
                let ssh_passphrase = self.reveal_opt(row.try_get("cpSshPassphrase")?);
                let win_rm_domain: Option<String> = row.try_get("cpWinRmDomain")?;
                let snmp_community = self.reveal_opt(row.try_get("cpSnmpCommunity")?);
                let snmp_v3_security_level: Option<String> =
                    row.try_get("cpSnmpV3SecurityLevel")?;
                let snmp_v3_auth_protocol: Option<String> = row.try_get("cpSnmpV3AuthProtocol")?;
                let snmp_v3_auth_key = self.reveal_opt(row.try_get("cpSnmpV3AuthKey")?);
                let snmp_v3_priv_protocol: Option<String> = row.try_get("cpSnmpV3PrivProtocol")?;
                let snmp_v3_priv_key = self.reveal_opt(row.try_get("cpSnmpV3PrivKey")?);

                let credentials = json!({
                    "protocol": protocol,
                    "authMethod": auth_method,
                    "username": username,
                    "password": password,
                    "sshPrivateKey": ssh_private_key,
                    "sshPassphrase": ssh_passphrase,
                    "winRmDomain": win_rm_domain,
                    "snmpCommunity": snmp_community,
                    "snmpV3SecurityLevel": snmp_v3_security_level,
                    "snmpV3AuthProtocol": snmp_v3_auth_protocol,
                    "snmpV3AuthKey": snmp_v3_auth_key,
                    "snmpV3PrivProtocol": snmp_v3_priv_protocol,
                    "snmpV3PrivKey": snmp_v3_priv_key,
                });

                collections.push(json!({
                    "id": id.to_string(),
                    "hostId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": name,
                    "hostName": name.unwrap_or_default(),
                    "hostIdentifier": host_identifier,
                    "address": row.try_get::<Option<String>, _>("collectionAddress")?,
                    "port": row.try_get::<Option<i32>, _>("collectionPort")?,
                    "protocol": protocol,
                    "useTls": row.try_get::<Option<bool>, _>("collectionUseTls")?.unwrap_or(false),
                    "collectionIntervalInMinutes": interval_mins,
                    "options": row.try_get::<Option<Value>, _>("collectionOptions")?,
                    "settingsVersion": row.try_get::<Option<i32>, _>("collectionSettingsVersion")?,
                    "trustedIdentityFingerprint": row.try_get::<Option<String>, _>("trustedIdentityFingerprint")?,
                    "credentials": credentials,
                    "authMethod": auth_method,
                    "username": username,
                    "password": password,
                    "sshPrivateKey": ssh_private_key,
                    "sshPassphrase": ssh_passphrase,
                    "winRmDomain": win_rm_domain,
                    "snmpCommunity": snmp_community,
                    "snmpV3SecurityLevel": snmp_v3_security_level,
                    "snmpV3AuthProtocol": snmp_v3_auth_protocol,
                    "snmpV3AuthKey": snmp_v3_auth_key,
                    "snmpV3PrivProtocol": snmp_v3_priv_protocol,
                    "snmpV3PrivKey": snmp_v3_priv_key,
                }));
            }
        }

        let test_rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT t."_id", t."createdAt", t."password", t."sshPrivateKey",
                        t."sshPassphrase", t."snmpCommunity", t."snmpV3AuthKey", t."snmpV3PrivKey",
                        t."hostCredentialProfileId" IS NOT NULL
                          AND CONCAT(t."password", t."sshPrivateKey", t."snmpCommunity",
                                     t."snmpV3AuthKey", t."snmpV3PrivKey") = '' AS "usesProfile"
                 FROM "HostConnectionTest" t
                 WHERE t."probeId" = $1
                   AND t."status" = 'Pending'
                   AND t."deletedAt" IS NULL
                 ORDER BY t."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF t SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "HostConnectionTest" AS t
                 SET "status" = 'Running',
                     "startedAt" = now(),
                     "password" = NULL,
                     "sshPrivateKey" = NULL,
                     "sshPassphrase" = NULL,
                     "snmpCommunity" = NULL,
                     "snmpV3AuthKey" = NULL,
                     "snmpV3PrivKey" = NULL,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE t."_id" = "pending"."_id"
                 RETURNING t."_id", t."projectId", t."hostId", t."address", t."port",
                           t."protocol", t."useTls", t."authMethod", t."username",
                           t."winRmDomain", t."snmpV3SecurityLevel", t."snmpV3AuthProtocol",
                           t."snmpV3PrivProtocol", t."trustedIdentityFingerprint",
                           t."hostCredentialProfileId"
               )
               SELECT c."_id", c."projectId", c."hostId", c."address", c."port", c."protocol",
                      c."useTls", c."trustedIdentityFingerprint",
                      p."usesProfile" AND cp."_id" IS NULL AS "isProfileGone",
                      CASE WHEN p."usesProfile" THEN cp."authMethod" ELSE c."authMethod" END AS "authMethod",
                      CASE WHEN p."usesProfile" THEN cp."username" ELSE c."username" END AS "username",
                      CASE WHEN p."usesProfile" THEN cp."winRmDomain" ELSE c."winRmDomain" END AS "winRmDomain",
                      CASE WHEN p."usesProfile" THEN cp."snmpV3SecurityLevel" ELSE c."snmpV3SecurityLevel" END AS "snmpV3SecurityLevel",
                      CASE WHEN p."usesProfile" THEN cp."snmpV3AuthProtocol" ELSE c."snmpV3AuthProtocol" END AS "snmpV3AuthProtocol",
                      CASE WHEN p."usesProfile" THEN cp."snmpV3PrivProtocol" ELSE c."snmpV3PrivProtocol" END AS "snmpV3PrivProtocol",
                      CASE WHEN p."usesProfile" THEN cp."password" ELSE p."password" END AS "password",
                      CASE WHEN p."usesProfile" THEN cp."sshPrivateKey" ELSE p."sshPrivateKey" END AS "sshPrivateKey",
                      CASE WHEN p."usesProfile" THEN cp."sshPassphrase" ELSE p."sshPassphrase" END AS "sshPassphrase",
                      CASE WHEN p."usesProfile" THEN cp."snmpCommunity" ELSE p."snmpCommunity" END AS "snmpCommunity",
                      CASE WHEN p."usesProfile" THEN cp."snmpV3AuthKey" ELSE p."snmpV3AuthKey" END AS "snmpV3AuthKey",
                      CASE WHEN p."usesProfile" THEN cp."snmpV3PrivKey" ELSE p."snmpV3PrivKey" END AS "snmpV3PrivKey"
               FROM "claimed" c
               INNER JOIN "pending" p ON p."_id" = c."_id"
               LEFT JOIN "HostCredentialProfile" cp
                 ON cp."_id" = c."hostCredentialProfileId"
                AND cp."projectId" = c."projectId"
                AND cp."deletedAt" IS NULL
               ORDER BY p."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(HOST_TEST_BATCH_SIZE)
        .fetch_all(&self.pool)
        .await?;

        let mut tests = Vec::with_capacity(test_rows.len());
        for row in test_rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let host_id: Option<Uuid> = row.try_get("hostId")?;
            if row.try_get::<Option<bool>, _>("isProfileGone")? == Some(true) {
                self.fail_host_test_without_credentials(id).await?;
                continue;
            }
            let protocol: Option<String> = row.try_get("protocol")?;
            let auth_method: Option<String> = row.try_get("authMethod")?;
            let username: Option<String> = row.try_get("username")?;
            let password = self.reveal_opt(row.try_get("password")?);
            let ssh_private_key = self.reveal_opt(row.try_get("sshPrivateKey")?);
            let ssh_passphrase = self.reveal_opt(row.try_get("sshPassphrase")?);
            let win_rm_domain: Option<String> = row.try_get("winRmDomain")?;
            let snmp_community = self.reveal_opt(row.try_get("snmpCommunity")?);
            let snmp_v3_security_level: Option<String> = row.try_get("snmpV3SecurityLevel")?;
            let snmp_v3_auth_protocol: Option<String> = row.try_get("snmpV3AuthProtocol")?;
            let snmp_v3_auth_key = self.reveal_opt(row.try_get("snmpV3AuthKey")?);
            let snmp_v3_priv_protocol: Option<String> = row.try_get("snmpV3PrivProtocol")?;
            let snmp_v3_priv_key = self.reveal_opt(row.try_get("snmpV3PrivKey")?);

            let credentials = json!({
                "protocol": protocol,
                "authMethod": auth_method,
                "username": username,
                "password": password,
                "sshPrivateKey": ssh_private_key,
                "sshPassphrase": ssh_passphrase,
                "winRmDomain": win_rm_domain,
                "snmpCommunity": snmp_community,
                "snmpV3SecurityLevel": snmp_v3_security_level,
                "snmpV3AuthProtocol": snmp_v3_auth_protocol,
                "snmpV3AuthKey": snmp_v3_auth_key,
                "snmpV3PrivProtocol": snmp_v3_priv_protocol,
                "snmpV3PrivKey": snmp_v3_priv_key,
            });

            tests.push(json!({
                "id": id.to_string(),
                "hostConnectionTestId": id.to_string(),
                "projectId": project_id.to_string(),
                "hostId": host_id.map(|u| u.to_string()),
                "address": row.try_get::<Option<String>, _>("address")?,
                "port": row.try_get::<Option<i32>, _>("port")?,
                "protocol": protocol,
                "useTls": row.try_get::<Option<bool>, _>("useTls")?.unwrap_or(false),
                "credentials": credentials,
                "authMethod": auth_method,
                "username": username,
                "password": password,
                "sshPrivateKey": ssh_private_key,
                "sshPassphrase": ssh_passphrase,
                "winRmDomain": win_rm_domain,
                "snmpCommunity": snmp_community,
                "snmpV3SecurityLevel": snmp_v3_security_level,
                "snmpV3AuthProtocol": snmp_v3_auth_protocol,
                "snmpV3AuthKey": snmp_v3_auth_key,
                "snmpV3PrivProtocol": snmp_v3_priv_protocol,
                "snmpV3PrivKey": snmp_v3_priv_key,
                "trustedIdentityFingerprint": row.try_get::<Option<String>, _>("trustedIdentityFingerprint")?,
            }));
        }

        Ok((collections, tests))
    }

    /// Fails a host connection test whose credential profile was deleted since it was asked for:
    /// its probe would have nothing to log in with.
    async fn fail_host_test_without_credentials(&self, test: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "HostConnectionTest"
               SET "status" = 'Failed',
                   "errorCode" = 'AuthenticationFailed',
                   "errorMessage" = 'Credentials for this test are missing or the credential profile was deleted.',
                   "completedAt" = now(),
                   "updatedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(test)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Claims due `"VMwareVCenter"` collections + pending `"VMwareVCenterConnectionTest"` rows.
    pub async fn claim_vmware_work(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let col_limit =
            (AGENTLESS_COLLECTION_CLAIM_CAP - i64::try_from(running_ids.len()).unwrap_or(0)).max(0);
        let mut collections = Vec::new();
        if col_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT v."_id",
                            GREATEST(1, COALESCE(v."collectionIntervalInMinutes", 5)) AS "intervalMins"
                     FROM "VMwareVCenter" v
                     INNER JOIN "Project" p ON v."projectId" = p."_id"
                     WHERE v."collectionProbeId" = $1
                       AND v."collectionMethod" = 'Probe'
                       AND v."isArchived" = false
                       AND v."deletedAt" IS NULL
                       AND (v."nextCollectionAt" <= $2 OR (v."nextCollectionAt" IS NULL AND v."collectionStatus" IS NULL))
                       AND NOT (v."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY v."nextCollectionAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF v SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "VMwareVCenter" AS v
                     SET "lastCollectionAt" = $2,
                         "nextCollectionAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE v."_id" = "due"."_id"
                     RETURNING v."_id", v."projectId", v."name", v."vcenterUrl",
                               v."vcenterUsername", v."vcenterPassword",
                               v."trustedCertificateFingerprint", v."collectionSettingsVersion",
                               "due"."intervalMins" AS "collectionIntervalInMinutes"
                   )
                   SELECT * FROM "claimed""#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(col_limit)
            .bind(running_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let name: Option<String> = row.try_get("name")?;
                let username: Option<String> = row.try_get("vcenterUsername")?;
                let password: Option<String> = self.reveal_opt(row.try_get("vcenterPassword")?);
                let interval_mins: i32 = row.try_get("collectionIntervalInMinutes")?;
                collections.push(json!({
                    "id": id.to_string(),
                    "vmwareVCenterId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": name,
                    "vcenterName": name,
                    "vcenterUrl": row.try_get::<Option<String>, _>("vcenterUrl")?,
                    "username": username,
                    "vcenterUsername": username,
                    "password": password,
                    "vcenterPassword": password,
                    "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
                    "collectionIntervalInMinutes": interval_mins,
                    "settingsVersion": row.try_get::<Option<i32>, _>("collectionSettingsVersion")?,
                }));
            }
        }

        let test_rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT t."_id", t."createdAt", t."vcenterPassword"
                 FROM "VMwareVCenterConnectionTest" t
                 WHERE t."probeId" = $1
                   AND t."status" = 'Pending'
                   AND t."deletedAt" IS NULL
                 ORDER BY t."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF t SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "VMwareVCenterConnectionTest" AS t
                 SET "status" = 'Running',
                     "claimedAt" = now(),
                     "vcenterPassword" = NULL,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE t."_id" = "pending"."_id"
                 RETURNING t."_id", t."projectId", t."vmwareVCenterId", t."vcenterUrl",
                           t."vcenterUsername",
                           t."trustedCertificateFingerprint"
               )
               SELECT "claimed".*, "pending"."vcenterPassword"
               FROM "claimed"
               INNER JOIN "pending" ON "pending"."_id" = "claimed"."_id"
               ORDER BY "pending"."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(AGENTLESS_TEST_BATCH_SIZE)
        .fetch_all(&self.pool)
        .await?;

        let mut tests = Vec::with_capacity(test_rows.len());
        for row in test_rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let vc_id: Option<Uuid> = row.try_get("vmwareVCenterId")?;
            let username: Option<String> = row.try_get("vcenterUsername")?;
            let password: Option<String> = self.reveal_opt(row.try_get("vcenterPassword")?);
            tests.push(json!({
                "id": id.to_string(),
                "vmwareVCenterConnectionTestId": id.to_string(),
                "vmwareConnectionTestId": id.to_string(),
                "projectId": project_id.to_string(),
                "vmwareVCenterId": vc_id.map(|u| u.to_string()),
                "vcenterUrl": row.try_get::<Option<String>, _>("vcenterUrl")?,
                "username": username,
                "vcenterUsername": username,
                "password": password,
                "vcenterPassword": password,
                "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
            }));
        }

        Ok((collections, tests))
    }

    /// Claims due `"XcpNgConnection"` collections + pending `"XcpNgConnectionTest"` rows,
    /// attaching per-pool events cursor state (`events`) for Xen Orchestra connections with an
    /// API token and for XAPI connections (`XcpNgProbeEvents.attachEventsJobs`).
    pub async fn claim_xcp_ng_work(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        self.claim_xcp_ng_work_inner(probe_id, running_ids, now, true)
            .await
    }

    /// Claims only pending `"XcpNgConnectionTest"` rows (used when telemetry ingestion is
    /// disabled so collections are skipped while connection tests still run).
    pub async fn claim_xcp_ng_tests_only(
        &self,
        probe_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let (_, tests) = self
            .claim_xcp_ng_work_inner(probe_id, &[], now, false)
            .await?;
        Ok(tests)
    }

    async fn claim_xcp_ng_work_inner(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
        include_collections: bool,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let col_limit = if include_collections {
            (AGENTLESS_COLLECTION_CLAIM_CAP - i64::try_from(running_ids.len()).unwrap_or(0)).max(0)
        } else {
            0
        };
        let mut collections = Vec::new();
        let mut project_id_by_connection_id: HashMap<String, Uuid> = HashMap::new();
        if col_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT c."_id",
                            GREATEST(1, COALESCE(c."collectionIntervalInMinutes", 5)) AS "intervalMins"
                     FROM "XcpNgConnection" c
                     INNER JOIN "Project" p ON c."projectId" = p."_id"
                     WHERE c."collectionProbeId" = $1
                       AND c."deletedAt" IS NULL
                       AND (c."nextCollectionAt" <= $2 OR (c."nextCollectionAt" IS NULL AND c."collectionStatus" IS NULL))
                       AND NOT (c."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY c."nextCollectionAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF c SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "XcpNgConnection" AS c
                     SET "lastCollectionAt" = $2,
                         "nextCollectionAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE c."_id" = "due"."_id"
                     RETURNING c."_id", c."projectId", c."name", c."address", c."connectionType",
                               c."username", c."password", c."apiToken", c."openMetricsSecret",
                               c."trustedCertificateFingerprint", c."collectionSettingsVersion",
                               c."xapiPoolId", c."xapiMasterAddress", c."xapiPoolHosts",
                               c."messageWatermark", "due"."intervalMins" AS "collectionIntervalInMinutes"
                   )
                   SELECT * FROM "claimed""#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(col_limit)
            .bind(running_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let name: Option<String> = row.try_get("name")?;
                let address: Option<String> = row.try_get("address")?;
                let interval_mins: i32 = row.try_get("collectionIntervalInMinutes")?;
                project_id_by_connection_id.insert(id.to_string(), project_id);
                collections.push(json!({
                    "id": id.to_string(),
                    "xcpNgConnectionId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": name,
                    "connectionName": name.unwrap_or_default(),
                    "address": address,
                    "endpointUrl": address,
                    "connectionType": row.try_get::<Option<String>, _>("connectionType")?,
                    "collectionIntervalInMinutes": interval_mins,
                    "username": row.try_get::<Option<String>, _>("username")?,
                    "password": self.reveal_opt(row.try_get("password")?),
                    "apiToken": self.reveal_opt(row.try_get("apiToken")?),
                    "openMetricsSecret": self.reveal_opt(row.try_get("openMetricsSecret")?),
                    "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
                    "settingsVersion": row.try_get::<Option<i32>, _>("collectionSettingsVersion")?,
                    "xapiPoolId": row.try_get::<Option<String>, _>("xapiPoolId")?,
                    "xapiMasterAddress": row.try_get::<Option<String>, _>("xapiMasterAddress")?,
                    "xapiPoolHosts": row.try_get::<Option<Value>, _>("xapiPoolHosts")?,
                    "messageWatermark": row.try_get::<Option<Value>, _>("messageWatermark")?,
                }));
            }

            if !collections.is_empty() {
                xcp_ng_events::attach_events_jobs_pg(
                    &self.pool,
                    &mut collections,
                    &project_id_by_connection_id,
                    now,
                )
                .await;
            }
        }

        let test_rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT t."_id", t."createdAt", t."password", t."apiToken", t."openMetricsSecret"
                 FROM "XcpNgConnectionTest" t
                 WHERE t."probeId" = $1
                   AND t."status" = 'Pending'
                   AND t."deletedAt" IS NULL
                 ORDER BY t."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF t SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "XcpNgConnectionTest" AS t
                 SET "status" = 'Running',
                     "claimedAt" = now(),
                     "password" = NULL,
                     "apiToken" = NULL,
                     "openMetricsSecret" = NULL,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE t."_id" = "pending"."_id"
                 RETURNING t."_id", t."projectId", t."xcpNgConnectionId", t."address",
                           t."connectionType", t."username", t."trustedCertificateFingerprint"
               )
               SELECT "claimed".*, "pending"."password", "pending"."apiToken", "pending"."openMetricsSecret"
               FROM "claimed"
               INNER JOIN "pending" ON "pending"."_id" = "claimed"."_id"
               ORDER BY "pending"."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(AGENTLESS_TEST_BATCH_SIZE)
        .fetch_all(&self.pool)
        .await?;

        let mut tests = Vec::with_capacity(test_rows.len());
        for row in test_rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let conn_id: Option<Uuid> = row.try_get("xcpNgConnectionId")?;
            let address: Option<String> = row.try_get("address")?;
            tests.push(json!({
                "id": id.to_string(),
                "xcpNgConnectionTestId": id.to_string(),
                "projectId": project_id.to_string(),
                "xcpNgConnectionId": conn_id.map(|u| u.to_string()),
                "address": address,
                "endpointUrl": address,
                "connectionType": row.try_get::<Option<String>, _>("connectionType")?,
                "username": row.try_get::<Option<String>, _>("username")?,
                "password": self.reveal_opt(row.try_get("password")?),
                "apiToken": self.reveal_opt(row.try_get("apiToken")?),
                "openMetricsSecret": self.reveal_opt(row.try_get("openMetricsSecret")?),
                "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
            }));
        }

        Ok((collections, tests))
    }

    /// Claims due `"StorageArrayConnection"` collections + pending `"StorageArrayConnectionTest"` rows.
    pub async fn claim_storage_array_work(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let col_limit = (STORAGE_ARRAY_COLLECTION_CLAIM_CAP
            - i64::try_from(running_ids.len()).unwrap_or(0))
        .max(0);
        let mut collections = Vec::new();
        if col_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT s."_id",
                            GREATEST(1, COALESCE(s."collectionIntervalInMinutes", 5)) AS "intervalMins"
                     FROM "StorageArrayConnection" s
                     INNER JOIN "Project" p ON s."projectId" = p."_id"
                     WHERE s."collectionProbeId" = $1
                       AND s."deletedAt" IS NULL
                       AND (s."nextCollectionAt" <= $2 OR (s."nextCollectionAt" IS NULL AND s."collectionStatus" IS NULL))
                       AND NOT (s."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY s."nextCollectionAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF s SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "StorageArrayConnection" AS s
                     SET "lastCollectionAt" = $2,
                         "nextCollectionAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE s."_id" = "due"."_id"
                     RETURNING s."_id", s."projectId", s."name", s."address", s."storageSystem",
                               s."username", s."password", s."trustedCertificateFingerprint",
                               s."collectionIntervalInMinutes", s."collectionSettingsVersion"
                   )
                   SELECT * FROM "claimed""#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(col_limit)
            .bind(running_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let address: Option<String> = row.try_get("address")?;
                let name: Option<String> = row.try_get("name")?;
                let interval_mins: i32 = row
                    .try_get::<Option<i32>, _>("collectionIntervalInMinutes")?
                    .filter(|&v| v > 0)
                    .unwrap_or(5);
                collections.push(json!({
                    "id": id.to_string(),
                    "storageArrayConnectionId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": name,
                    "connectionName": name.as_deref().unwrap_or(""),
                    "address": address,
                    "managementUrl": address,
                    "storageSystem": row.try_get::<Option<String>, _>("storageSystem")?,
                    "username": row.try_get::<Option<String>, _>("username")?,
                    "password": self.reveal_opt(row.try_get("password")?),
                    "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
                    "collectionIntervalInMinutes": interval_mins,
                    "settingsVersion": row.try_get::<Option<i32>, _>("collectionSettingsVersion")?.unwrap_or(0),
                }));
            }
        }

        let test_rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT t."_id", t."createdAt", t."password"
                 FROM "StorageArrayConnectionTest" t
                 WHERE t."probeId" = $1
                   AND t."status" = 'Pending'
                   AND t."deletedAt" IS NULL
                 ORDER BY t."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF t SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "StorageArrayConnectionTest" AS t
                 SET "status" = 'Running',
                     "claimedAt" = now(),
                     "password" = NULL,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE t."_id" = "pending"."_id"
                 RETURNING t."_id", t."projectId", t."storageArrayConnectionId", t."address",
                           t."storageSystem", t."username",
                           t."trustedCertificateFingerprint"
               )
               SELECT "claimed".*, "pending"."password"
               FROM "claimed"
               INNER JOIN "pending" ON "pending"."_id" = "claimed"."_id"
               ORDER BY "pending"."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(AGENTLESS_TEST_BATCH_SIZE)
        .fetch_all(&self.pool)
        .await?;

        let mut tests = Vec::with_capacity(test_rows.len());
        for row in test_rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let conn_id: Option<Uuid> = row.try_get("storageArrayConnectionId")?;
            let address: Option<String> = row.try_get("address")?;
            tests.push(json!({
                "id": id.to_string(),
                "storageArrayConnectionTestId": id.to_string(),
                "projectId": project_id.to_string(),
                "storageArrayConnectionId": conn_id.map(|u| u.to_string()),
                "address": address,
                "managementUrl": address,
                "storageSystem": row.try_get::<Option<String>, _>("storageSystem")?,
                "username": row.try_get::<Option<String>, _>("username")?,
                "password": self.reveal_opt(row.try_get("password")?),
                "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
            }));
        }

        Ok((collections, tests))
    }

    /// Claims due `"OpenStackCloud"` collections + pending `"OpenStackCloudConnectionTest"` rows.
    pub async fn claim_openstack_work(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let col_limit =
            (AGENTLESS_COLLECTION_CLAIM_CAP - i64::try_from(running_ids.len()).unwrap_or(0)).max(0);
        let mut collections = Vec::new();
        if col_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT o."_id",
                            GREATEST(1, COALESCE(o."collectionIntervalInMinutes", 5)) AS "intervalMins"
                     FROM "OpenStackCloud" o
                     INNER JOIN "Project" p ON o."projectId" = p."_id"
                     WHERE o."collectionProbeId" = $1
                       AND o."collectionMethod" = 'Probe'
                       AND o."isArchived" = false
                       AND o."deletedAt" IS NULL
                       AND (o."nextCollectionAt" <= $2 OR (o."nextCollectionAt" IS NULL AND o."collectionStatus" IS NULL))
                       AND NOT (o."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY o."nextCollectionAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF o SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "OpenStackCloud" AS o
                     SET "lastCollectionAt" = $2,
                         "nextCollectionAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE o."_id" = "due"."_id"
                     RETURNING o."_id", o."projectId", o."name", o."authUrl",
                               o."credentialKind", o."applicationCredentialId",
                               o."keystoneUsername", o."credentialSecret",
                               o."userDomainName", o."projectName", o."projectDomainName",
                               o."endpointInterface", o."collectionRegions",
                               o."collectionOptions", o."instanceMetricsOptions",
                               o."trustedCertificateFingerprints",
                               o."collectionIntervalInMinutes", o."collectionSettingsVersion"
                   )
                   SELECT * FROM "claimed""#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(col_limit)
            .bind(running_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let name: Option<String> = row.try_get("name")?;
                let credential_kind: Option<String> = row.try_get("credentialKind")?;
                let app_cred_id: Option<String> = row.try_get("applicationCredentialId")?;
                let keystone_username: Option<String> = row.try_get("keystoneUsername")?;
                let credential_secret = self.reveal_opt(row.try_get("credentialSecret")?);
                let user_domain_name: Option<String> = row.try_get("userDomainName")?;
                let project_name: Option<String> = row.try_get("projectName")?;
                let project_domain_name: Option<String> = row.try_get("projectDomainName")?;
                let credential = build_openstack_credential(
                    credential_kind.as_deref(),
                    app_cred_id.as_deref(),
                    keystone_username.as_deref(),
                    credential_secret.as_deref(),
                    user_domain_name.as_deref(),
                    project_name.as_deref(),
                    project_domain_name.as_deref(),
                );
                let endpoint_interface = row
                    .try_get::<Option<String>, _>("endpointInterface")?
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "public".to_string());
                let collection_regions: Option<Value> = row.try_get("collectionRegions")?;
                let regions = collection_regions
                    .clone()
                    .filter(Value::is_array)
                    .unwrap_or_else(|| json!([]));
                let collection_options: Option<Value> = row.try_get("collectionOptions")?;
                let instance_metrics_options: Option<Value> =
                    row.try_get("instanceMetricsOptions")?;
                let options = merge_openstack_job_options(
                    collection_options.as_ref(),
                    instance_metrics_options.as_ref(),
                );
                let fingerprints = row
                    .try_get::<Option<Value>, _>("trustedCertificateFingerprints")?
                    .filter(Value::is_array)
                    .unwrap_or_else(|| json!([]));
                let interval_mins = row
                    .try_get::<Option<i32>, _>("collectionIntervalInMinutes")?
                    .filter(|v| *v >= 1)
                    .unwrap_or(5);
                let settings_version = row
                    .try_get::<Option<i32>, _>("collectionSettingsVersion")?
                    .unwrap_or(0);
                let mut item = json!({
                    "id": id.to_string(),
                    "openStackCloudId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": name,
                    "cloudName": name.as_deref().unwrap_or(""),
                    "authUrl": row.try_get::<Option<String>, _>("authUrl")?,
                    "credentialKind": credential_kind,
                    "applicationCredentialId": app_cred_id,
                    "keystoneUsername": keystone_username,
                    "credentialSecret": credential_secret,
                    "userDomainName": user_domain_name,
                    "projectName": project_name,
                    "projectDomainName": project_domain_name,
                    "endpointInterface": endpoint_interface,
                    "collectionRegions": collection_regions,
                    "regions": regions,
                    "collectionOptions": collection_options,
                    "trustedCertificateFingerprints": fingerprints,
                    "collectionIntervalInMinutes": interval_mins,
                    "settingsVersion": settings_version,
                });
                if let Some(cred) = credential {
                    item["credential"] = cred;
                }
                if let Some(opts) = options {
                    item["options"] = opts;
                }
                collections.push(item);
            }
        }

        let test_rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT t."_id", t."createdAt", t."credentialSecret"
                 FROM "OpenStackCloudConnectionTest" t
                 WHERE t."probeId" = $1
                   AND t."status" = 'Pending'
                   AND t."deletedAt" IS NULL
                 ORDER BY t."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF t SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "OpenStackCloudConnectionTest" AS t
                 SET "status" = 'Running',
                     "claimedAt" = now(),
                     "credentialSecret" = NULL,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE t."_id" = "pending"."_id"
                 RETURNING t."_id", t."projectId", t."openStackCloudId", t."authUrl",
                           t."credentialKind", t."applicationCredentialId",
                           t."keystoneUsername",
                           t."userDomainName", t."projectName", t."projectDomainName",
                           t."endpointInterface", t."collectionRegions",
                           t."trustedCertificateFingerprints"
               )
               SELECT "claimed".*, "pending"."credentialSecret"
               FROM "claimed"
               INNER JOIN "pending" ON "pending"."_id" = "claimed"."_id"
               ORDER BY "pending"."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(OPENSTACK_TEST_BATCH_SIZE)
        .fetch_all(&self.pool)
        .await?;

        let mut tests = Vec::with_capacity(test_rows.len());
        for row in test_rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let cloud_id: Option<Uuid> = row.try_get("openStackCloudId")?;
            let credential_kind: Option<String> = row.try_get("credentialKind")?;
            let app_cred_id: Option<String> = row.try_get("applicationCredentialId")?;
            let keystone_username: Option<String> = row.try_get("keystoneUsername")?;
            let credential_secret = self.reveal_opt(row.try_get("credentialSecret")?);
            let user_domain_name: Option<String> = row.try_get("userDomainName")?;
            let project_name: Option<String> = row.try_get("projectName")?;
            let project_domain_name: Option<String> = row.try_get("projectDomainName")?;
            let credential = build_openstack_credential(
                credential_kind.as_deref(),
                app_cred_id.as_deref(),
                keystone_username.as_deref(),
                credential_secret.as_deref(),
                user_domain_name.as_deref(),
                project_name.as_deref(),
                project_domain_name.as_deref(),
            );
            let endpoint_interface = row
                .try_get::<Option<String>, _>("endpointInterface")?
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "public".to_string());
            let collection_regions: Option<Value> = row.try_get("collectionRegions")?;
            let regions = collection_regions
                .clone()
                .filter(Value::is_array)
                .unwrap_or_else(|| json!([]));
            let fingerprints = row
                .try_get::<Option<Value>, _>("trustedCertificateFingerprints")?
                .filter(Value::is_array)
                .unwrap_or_else(|| json!([]));
            let mut item = json!({
                "id": id.to_string(),
                "openStackCloudConnectionTestId": id.to_string(),
                "openStackConnectionTestId": id.to_string(),
                "projectId": project_id.to_string(),
                "openStackCloudId": cloud_id.map(|u| u.to_string()),
                "authUrl": row.try_get::<Option<String>, _>("authUrl")?,
                "credentialKind": credential_kind,
                "applicationCredentialId": app_cred_id,
                "keystoneUsername": keystone_username,
                "credentialSecret": credential_secret,
                "userDomainName": user_domain_name,
                "projectName": project_name,
                "projectDomainName": project_domain_name,
                "endpointInterface": endpoint_interface,
                "collectionRegions": collection_regions,
                "regions": regions,
                "trustedCertificateFingerprints": fingerprints,
            });
            if let Some(cred) = credential {
                item["credential"] = cred;
            }
            tests.push(item);
        }

        Ok((collections, tests))
    }

    /// Claims due OpenStack API checks and lifecycle checks (`POST /probe/openstack/checks/work`).
    pub async fn claim_openstack_checks_work(
        &self,
        probe_id: &str,
        running_api_ids: &[Uuid],
        running_lifecycle_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };

        let api_limit = (OPENSTACK_API_CHECK_CLAIM_CAP
            - i64::try_from(running_api_ids.len()).unwrap_or(0))
        .max(0);
        let mut api_checks = Vec::new();
        if api_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT c."_id",
                            GREATEST(1, COALESCE(c."apiCheckIntervalInMinutes", 5)) AS "intervalMins",
                            cloud."name" AS "cloudName",
                            COALESCE(NULLIF(c."authUrl", ''), cloud."authUrl") AS "effectiveAuthUrl",
                            COALESCE(NULLIF(c."endpointInterface", ''), cloud."endpointInterface") AS "effectiveEndpointInterface",
                            COALESCE(c."regions", cloud."collectionRegions") AS "effectiveRegions",
                            COALESCE(c."trustedCertificateFingerprints", cloud."trustedCertificateFingerprints") AS "effectiveFingerprints",
                            cloud."credentialKind" AS "cloudCredentialKind",
                            cloud."applicationCredentialId" AS "cloudApplicationCredentialId",
                            cloud."keystoneUsername" AS "cloudKeystoneUsername",
                            cloud."credentialSecret" AS "cloudCredentialSecret",
                            cloud."userDomainName" AS "cloudUserDomainName",
                            cloud."projectName" AS "cloudProjectName",
                            cloud."projectDomainName" AS "cloudProjectDomainName",
                            (c."probeId" IS NULL OR c."probeId" = cloud."collectionProbeId") AS "sameProbeAsCloud"
                     FROM "OpenStackCloudCheck" c
                     INNER JOIN "OpenStackCloud" cloud ON c."openStackCloudId" = cloud."_id"
                     INNER JOIN "Project" p ON c."projectId" = p."_id"
                     WHERE (c."probeId" = $1 OR (c."probeId" IS NULL AND cloud."collectionProbeId" = $1))
                       AND c."isApiCheckEnabled" = true
                       AND c."deletedAt" IS NULL
                       AND cloud."deletedAt" IS NULL
                       AND (c."nextApiCheckAt" IS NULL OR c."nextApiCheckAt" <= $2)
                       AND NOT (c."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY c."nextApiCheckAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF c SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "OpenStackCloudCheck" AS c
                     SET "lastApiCheckAt" = $2,
                         "nextApiCheckAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE c."_id" = "due"."_id"
                     RETURNING c."_id", c."projectId", c."openStackCloudId",
                               c."credentialKind", c."applicationCredentialId",
                               c."keystoneUsername", c."credentialSecret",
                               c."userDomainName", c."credentialProjectName",
                               c."credentialProjectDomainName", c."settingsVersion"
                   )
                   SELECT "claimed".*,
                          "due"."intervalMins",
                          "due"."cloudName",
                          "due"."effectiveAuthUrl",
                          "due"."effectiveEndpointInterface",
                          "due"."effectiveRegions",
                          "due"."effectiveFingerprints",
                          "due"."cloudCredentialKind",
                          "due"."cloudApplicationCredentialId",
                          "due"."cloudKeystoneUsername",
                          "due"."cloudCredentialSecret",
                          "due"."cloudUserDomainName",
                          "due"."cloudProjectName",
                          "due"."cloudProjectDomainName",
                          "due"."sameProbeAsCloud"
                   FROM "claimed"
                   INNER JOIN "due" ON "due"."_id" = "claimed"."_id""#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(api_limit)
            .bind(running_api_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let cloud_id: Uuid = row.try_get("openStackCloudId")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let own_secret = self.reveal_opt(row.try_get("credentialSecret")?);
                let same_probe: bool = row.try_get("sameProbeAsCloud")?;
                let use_own = own_secret.is_some();
                let (
                    credential_kind,
                    app_cred_id,
                    keystone_username,
                    credential_secret,
                    user_domain_name,
                    project_name,
                    project_domain_name,
                ) = if use_own || !same_probe {
                    (
                        row.try_get::<Option<String>, _>("credentialKind")?,
                        row.try_get::<Option<String>, _>("applicationCredentialId")?,
                        row.try_get::<Option<String>, _>("keystoneUsername")?,
                        own_secret,
                        row.try_get::<Option<String>, _>("userDomainName")?,
                        row.try_get::<Option<String>, _>("credentialProjectName")?,
                        row.try_get::<Option<String>, _>("credentialProjectDomainName")?,
                    )
                } else {
                    (
                        row.try_get::<Option<String>, _>("cloudCredentialKind")?,
                        row.try_get::<Option<String>, _>("cloudApplicationCredentialId")?,
                        row.try_get::<Option<String>, _>("cloudKeystoneUsername")?,
                        self.reveal_opt(row.try_get("cloudCredentialSecret")?),
                        row.try_get::<Option<String>, _>("cloudUserDomainName")?,
                        row.try_get::<Option<String>, _>("cloudProjectName")?,
                        row.try_get::<Option<String>, _>("cloudProjectDomainName")?,
                    )
                };
                let credential = build_openstack_credential(
                    credential_kind.as_deref(),
                    app_cred_id.as_deref(),
                    keystone_username.as_deref(),
                    credential_secret.as_deref(),
                    user_domain_name.as_deref(),
                    project_name.as_deref(),
                    project_domain_name.as_deref(),
                );
                let endpoint_interface = row
                    .try_get::<Option<String>, _>("effectiveEndpointInterface")?
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "public".to_string());
                let regions = row
                    .try_get::<Option<Value>, _>("effectiveRegions")?
                    .filter(Value::is_array)
                    .unwrap_or_else(|| json!([]));
                let fingerprints = row
                    .try_get::<Option<Value>, _>("effectiveFingerprints")?
                    .filter(Value::is_array)
                    .unwrap_or_else(|| json!([]));
                let interval_mins: i32 = row.try_get("intervalMins")?;
                let cloud_name: Option<String> = row.try_get("cloudName")?;
                let settings_version = row
                    .try_get::<Option<i32>, _>("settingsVersion")?
                    .unwrap_or(0);
                let mut item = json!({
                    "id": id.to_string(),
                    "openStackCloudCheckId": id.to_string(),
                    "openStackCloudId": cloud_id.to_string(),
                    "projectId": project_id.to_string(),
                    "cloudName": cloud_name.as_deref().unwrap_or(""),
                    "authUrl": row.try_get::<Option<String>, _>("effectiveAuthUrl")?,
                    "credentialKind": credential_kind,
                    "applicationCredentialId": app_cred_id,
                    "keystoneUsername": keystone_username,
                    "credentialSecret": credential_secret,
                    "userDomainName": user_domain_name,
                    "projectName": project_name,
                    "projectDomainName": project_domain_name,
                    "endpointInterface": endpoint_interface,
                    "regions": regions,
                    "trustedCertificateFingerprints": fingerprints,
                    "settingsVersion": settings_version,
                    "intervalInMinutes": interval_mins,
                });
                if let Some(cred) = credential {
                    item["credential"] = cred;
                }
                api_checks.push(item);
            }
        }

        let lc_limit = (OPENSTACK_LIFECYCLE_CHECK_CLAIM_CAP
            - i64::try_from(running_lifecycle_ids.len()).unwrap_or(0))
        .max(0);
        let mut lifecycle_checks = Vec::new();
        if lc_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT c."_id",
                            GREATEST(5, COALESCE(c."lifecycleCheckIntervalInMinutes", 60)) AS "intervalMins",
                            cloud."name" AS "cloudName",
                            COALESCE(NULLIF(c."authUrl", ''), cloud."authUrl") AS "effectiveAuthUrl",
                            COALESCE(NULLIF(c."endpointInterface", ''), cloud."endpointInterface") AS "effectiveEndpointInterface",
                            COALESCE(c."regions", cloud."collectionRegions") AS "effectiveRegions",
                            COALESCE(c."trustedCertificateFingerprints", cloud."trustedCertificateFingerprints") AS "effectiveFingerprints"
                     FROM "OpenStackCloudCheck" c
                     INNER JOIN "OpenStackCloud" cloud ON c."openStackCloudId" = cloud."_id"
                     INNER JOIN "Project" p ON c."projectId" = p."_id"
                     WHERE (c."probeId" = $1 OR (c."probeId" IS NULL AND cloud."collectionProbeId" = $1))
                       AND (c."isLifecycleCheckEnabled" = true OR c."isSweepPending" = true)
                       AND c."deletedAt" IS NULL
                       AND cloud."deletedAt" IS NULL
                       AND (
                         c."nextLifecycleCheckAt" IS NULL
                         OR c."nextLifecycleCheckAt" <= $2
                         OR c."lifecycleRunRequestedAt" IS NOT NULL
                       )
                       AND NOT (c."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY c."lifecycleRunRequestedAt" ASC NULLS LAST, c."nextLifecycleCheckAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF c SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "OpenStackCloudCheck" AS c
                     SET "lastLifecycleCheckAt" = $2,
                         "nextLifecycleCheckAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "lifecycleRunRequestedAt" = NULL,
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE c."_id" = "due"."_id"
                     RETURNING c."_id", c."projectId", c."openStackCloudId",
                               c."credentialKind", c."applicationCredentialId",
                               c."keystoneUsername", c."credentialSecret",
                               c."userDomainName", c."credentialProjectName",
                               c."credentialProjectDomainName", c."lifecycleProjectName",
                               c."pinnedLifecycleProjectId", c."lifecycleCheckOptions",
                               c."osProfilerKey", c."isLifecycleCheckEnabled",
                               c."settingsVersion"
                   )
                   SELECT "claimed".*,
                          "due"."intervalMins",
                          "due"."cloudName",
                          "due"."effectiveAuthUrl",
                          "due"."effectiveEndpointInterface",
                          "due"."effectiveRegions",
                          "due"."effectiveFingerprints"
                   FROM "claimed"
                   INNER JOIN "due" ON "due"."_id" = "claimed"."_id""#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(lc_limit)
            .bind(running_lifecycle_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let cloud_id: Uuid = row.try_get("openStackCloudId")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let credential_kind: Option<String> = row.try_get("credentialKind")?;
                let app_cred_id: Option<String> = row.try_get("applicationCredentialId")?;
                let keystone_username: Option<String> = row.try_get("keystoneUsername")?;
                let credential_secret = self.reveal_opt(row.try_get("credentialSecret")?);
                let user_domain_name: Option<String> = row.try_get("userDomainName")?;
                let cred_project_name: Option<String> = row.try_get("credentialProjectName")?;
                let cred_project_domain: Option<String> =
                    row.try_get("credentialProjectDomainName")?;
                let lifecycle_project_name: Option<String> = row.try_get("lifecycleProjectName")?;
                let credential = build_openstack_credential(
                    credential_kind.as_deref(),
                    app_cred_id.as_deref(),
                    keystone_username.as_deref(),
                    credential_secret.as_deref(),
                    user_domain_name.as_deref(),
                    cred_project_name
                        .as_deref()
                        .or(lifecycle_project_name.as_deref()),
                    cred_project_domain.as_deref(),
                );
                let endpoint_interface = row
                    .try_get::<Option<String>, _>("effectiveEndpointInterface")?
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "public".to_string());
                let regions = row
                    .try_get::<Option<Value>, _>("effectiveRegions")?
                    .filter(Value::is_array)
                    .unwrap_or_else(|| json!([]));
                let fingerprints = row
                    .try_get::<Option<Value>, _>("effectiveFingerprints")?
                    .filter(Value::is_array)
                    .unwrap_or_else(|| json!([]));
                let interval_mins: i32 = row.try_get("intervalMins")?;
                let cloud_name: Option<String> = row.try_get("cloudName")?;
                let pinned_project_id: Option<String> = row.try_get("pinnedLifecycleProjectId")?;
                let lifecycle_check_options: Option<Value> =
                    row.try_get("lifecycleCheckOptions")?;
                let options = lifecycle_check_options
                    .clone()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let os_profiler_key = self.reveal_opt(row.try_get("osProfilerKey")?);
                let is_lifecycle_enabled: bool = row.try_get("isLifecycleCheckEnabled")?;
                let settings_version = row
                    .try_get::<Option<i32>, _>("settingsVersion")?
                    .unwrap_or(0);
                let mut item = json!({
                    "id": id.to_string(),
                    "openStackCloudCheckId": id.to_string(),
                    "openStackCloudId": cloud_id.to_string(),
                    "projectId": project_id.to_string(),
                    "cloudName": cloud_name.as_deref().unwrap_or(""),
                    "authUrl": row.try_get::<Option<String>, _>("effectiveAuthUrl")?,
                    "credentialKind": credential_kind,
                    "applicationCredentialId": app_cred_id,
                    "keystoneUsername": keystone_username,
                    "credentialSecret": credential_secret,
                    "userDomainName": user_domain_name,
                    "lifecycleProjectName": lifecycle_project_name,
                    "expectedProjectName": lifecycle_project_name.as_deref().unwrap_or(""),
                    "pinnedLifecycleProjectId": pinned_project_id,
                    "lifecycleCheckOptions": lifecycle_check_options,
                    "options": options,
                    "osProfilerKey": os_profiler_key,
                    "endpointInterface": endpoint_interface,
                    "regions": regions,
                    "trustedCertificateFingerprints": fingerprints,
                    "settingsVersion": settings_version,
                    "intervalInMinutes": interval_mins,
                    "checkKey": openstack_check_key(id),
                });
                if let Some(cred) = credential {
                    item["credential"] = cred;
                }
                if let Some(ref pinned) = pinned_project_id {
                    if !pinned.trim().is_empty() {
                        item["pinnedProjectId"] = json!(pinned);
                    }
                }
                if !is_lifecycle_enabled {
                    item["isSweepOnly"] = json!(true);
                }
                lifecycle_checks.push(item);
            }
        }

        Ok((api_checks, lifecycle_checks))
    }

    /// Claims due self-managed `"DataStore"` rows for Data Security scanning
    /// (`POST /probe/data-security/work`), matching Node's `DataSecurity.ts::buildStoreWork`
    /// and `DataSecurityProbeClaim.ts`. Never sends raw connection strings — only
    /// `probeConnectionVariable` alongside project limits, custom data types,
    /// disabled types, allowed values, HMAC fingerprint key, model resume cursor,
    /// and proving shadow drafts.
    pub async fn claim_data_security_work(
        &self,
        probe_id: &str,
        now: DateTime<Utc>,
        reads_search_clusters: bool,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(Vec::new());
        };
        let claimable_kinds = data_security_claimable_kinds(reads_search_clusters);
        let rows = sqlx::query(
            r#"WITH "due" AS (
                 SELECT ds."_id"
                 FROM "DataStore" ds
                 INNER JOIN "Project" p ON ds."projectId" = p."_id"
                 INNER JOIN "Probe" pr ON ds."scanProbeId" = pr."_id"
                 LEFT JOIN "DataSecuritySetting" s
                   ON s."projectId" = ds."projectId" AND s."deletedAt" IS NULL
                 WHERE ds."scanProbeId" = $1
                   AND ds."isContentScanEnabled" = true
                   AND ds."isArchived" = false
                   AND ds."deletedAt" IS NULL
                   AND ds."kind" = ANY($5::text[])
                   AND ds."probeConnectionVariable" IS NOT NULL
                   AND ds."probeConnectionVariable" <> ''
                   AND COALESCE(s."isContentScanEnabled", true) = true
                   AND pr."isGlobalProbe" = false
                   AND pr."projectId" = ds."projectId"
                   AND pr."deletedAt" IS NULL
                   AND (ds."nextContentScanAt" IS NULL OR ds."nextContentScanAt" <= $2)
                   AND p."deletedAt" IS NULL
                   AND p."isBlocked" = false
                   AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($4::text[]))
                   AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($4::text[]))
                 ORDER BY ds."nextContentScanAt" ASC NULLS FIRST
                 LIMIT $3
                 FOR NO KEY UPDATE OF ds SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "DataStore" AS ds
                 SET "nextContentScanAt" = $2 + INTERVAL '60 minutes',
                     "updatedAt" = CURRENT_TIMESTAMP
                 FROM "due"
                 WHERE ds."_id" = "due"."_id"
                 RETURNING ds."_id", ds."projectId", ds."name", ds."kind",
                           ds."probeConnectionVariable", ds."scanExclusions",
                           ds."contentScanState", ds."watchedTables", ds."watchedPaths"
               )
               SELECT * FROM "claimed""#,
        )
        .bind(probe_uuid)
        .bind(now)
        .bind(DATA_STORE_CLAIM_LIMIT)
        .bind(active_statuses())
        .bind(&claimable_kinds)
        .fetch_all(&self.pool)
        .await?;

        let mut stores = Vec::with_capacity(rows.len());
        let mut settings_cache: HashMap<Uuid, DataSecurityProjectConfig> = HashMap::new();

        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let kind: Option<String> = row.try_get("kind")?;
            let Some(engine) = data_security_engine_of_kind(kind.as_deref()) else {
                continue;
            };
            let scan_exclusions: Option<Value> = row.try_get("scanExclusions")?;
            let exclusions: Vec<String> = scan_exclusions
                .as_ref()
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let content_scan_state: Option<Value> = row.try_get("contentScanState")?;
            let model_resume_at = read_model_resume_at(content_scan_state.as_ref());

            if let Entry::Vacant(entry) = settings_cache.entry(project_id) {
                let loaded = self.load_data_security_project_config(project_id).await?;
                entry.insert(loaded);
            }
            let Some(cfg) = settings_cache.get(&project_id) else {
                continue;
            };
            let shadow_data_types = cfg.shadow_drafts_for_store(id);

            let mut item = json!({
                "dataStoreId": id.to_string(),
                "projectId": project_id.to_string(),
                "name": row.try_get::<Option<String>, _>("name")?,
                "kind": kind.unwrap_or_default(),
                "engine": engine,
                "probeConnectionVariable": row.try_get::<Option<String>, _>("probeConnectionVariable")?,
                "limits": {
                    "maxRowsPerTable": cfg.max_rows_per_table,
                    "maxTables": cfg.max_tables,
                    "maxBytesTotal": cfg.max_bytes_total,
                    "timeLimitInSeconds": DATA_SECURITY_PROBE_SCAN_TIME_LIMIT_SECS,
                },
                "exclusions": exclusions,
                "scanExclusions": scan_exclusions,
                "customDataTypes": cfg.custom_data_types,
                "disabledDataTypeIds": cfg.disabled_data_type_ids,
                "allowedValues": cfg.allowed_values,
                "fingerprintKey": self.secrets.derive_data_security_fingerprint_key(project_id),
                "findNamesAndAddresses": cfg.find_names_and_addresses,
                "shadowDataTypes": shadow_data_types,
                "watchedTables": row.try_get::<Option<Value>, _>("watchedTables")?,
                "watchedPaths": row.try_get::<Option<String>, _>("watchedPaths")?,
            });
            if let Some(resume_at) = model_resume_at {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("modelResumeAt".to_string(), Value::String(resume_at));
                }
            }
            stores.push(item);
        }

        Ok(stores)
    }

    /// Returns the soonest `nextContentScanAt > after` for scannable stores on `probe_id`
    /// (`DataSecurityProbeClaim.getNextContentScanDueAt`).
    pub async fn next_data_security_due_at(
        &self,
        probe_id: &str,
        after: DateTime<Utc>,
        reads_search_clusters: bool,
    ) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(None);
        };
        let claimable_kinds = data_security_claimable_kinds(reads_search_clusters);
        sqlx::query_scalar(
            r#"SELECT MIN(ds."nextContentScanAt")
               FROM "DataStore" ds
               INNER JOIN "Project" p ON ds."projectId" = p."_id"
               INNER JOIN "Probe" pr ON ds."scanProbeId" = pr."_id"
               LEFT JOIN "DataSecuritySetting" s
                 ON s."projectId" = ds."projectId" AND s."deletedAt" IS NULL
               WHERE ds."scanProbeId" = $1
                 AND ds."isContentScanEnabled" = true
                 AND ds."isArchived" = false
                 AND ds."deletedAt" IS NULL
                 AND ds."kind" = ANY($4::text[])
                 AND ds."probeConnectionVariable" IS NOT NULL
                 AND ds."probeConnectionVariable" <> ''
                 AND COALESCE(s."isContentScanEnabled", true) = true
                 AND pr."isGlobalProbe" = false
                 AND pr."projectId" = ds."projectId"
                 AND pr."deletedAt" IS NULL
                 AND ds."nextContentScanAt" > $2
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($3::text[]))
                 AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($3::text[]))"#,
        )
        .bind(probe_uuid)
        .bind(after)
        .bind(active_statuses())
        .bind(&claimable_kinds)
        .fetch_one(&self.pool)
        .await
    }

    async fn load_data_security_project_config(
        &self,
        project_id: Uuid,
    ) -> Result<DataSecurityProjectConfig, sqlx::Error> {
        let setting = sqlx::query(
            r#"SELECT "maxRowsPerTable", "maxTablesPerScan", "maxBytesPerScan",
                      "disabledDataTypeIds", "allowedValues", "isModelScanEnabled"
               FROM "DataSecuritySetting"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;

        let read_positive = |col: &str, fallback: i64| -> Result<i64, sqlx::Error> {
            let v = match &setting {
                Some(row) => row.try_get::<Option<i32>, _>(col)?.map(i64::from),
                None => None,
            };
            Ok(v.filter(|n| *n > 0).unwrap_or(fallback))
        };
        let read_string_list = |col: &str| -> Result<Vec<String>, sqlx::Error> {
            let v = match &setting {
                Some(row) => row.try_get::<Option<Value>, _>(col)?,
                None => None,
            };
            Ok(v.and_then(|val| val.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default())
        };

        let max_rows_per_table = read_positive("maxRowsPerTable", 1_000)?;
        let max_tables = read_positive("maxTablesPerScan", 200)?;
        let max_bytes_total = read_positive("maxBytesPerScan", 50 * 1024 * 1024)?;
        let disabled_data_type_ids = read_string_list("disabledDataTypeIds")?;
        let allowed_values = read_string_list("allowedValues")?;
        let find_names_and_addresses = match &setting {
            Some(row) => row.try_get::<Option<bool>, _>("isModelScanEnabled")? != Some(false),
            None => true,
        };

        let custom_rows = sqlx::query(
            r#"SELECT "_id", "pattern", "ignoreCase", "keywords",
                      "requiresKeyword", "nameHints", "validator"
               FROM "DataSecurityCustomDataType"
               WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT 200"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;

        let mut custom_data_types = Vec::with_capacity(custom_rows.len());
        for row in custom_rows {
            let row_id: Uuid = row.try_get("_id")?;
            let pattern: Option<String> = row.try_get("pattern")?;
            let ignore_case = row
                .try_get::<Option<bool>, _>("ignoreCase")?
                .unwrap_or(false);
            let keywords: Vec<String> = row
                .try_get::<Option<Value>, _>("keywords")?
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let requires_keyword = row
                .try_get::<Option<bool>, _>("requiresKeyword")?
                .unwrap_or(false);
            let name_hints: Vec<String> = row
                .try_get::<Option<Value>, _>("nameHints")?
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let validator = row
                .try_get::<Option<String>, _>("validator")?
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "None".to_string());
            let mut def = json!({
                "dataTypeId": format!("custom:{row_id}"),
                "ignoreCase": ignore_case,
                "keywords": keywords,
                "requiresKeyword": requires_keyword,
                "nameHints": name_hints,
                "validator": validator,
            });
            if let Some(pat) = pattern.filter(|s| !s.is_empty()) {
                if let Some(obj) = def.as_object_mut() {
                    obj.insert("pattern".to_string(), Value::String(pat));
                }
            }
            custom_data_types.push(def);
        }

        // Proving AI data-type proposals run in shadow on the stores in their group (#10371).
        let proving_rows = sqlx::query(
            r#"SELECT "_id", "plan"
               FROM "DataSecurityAiProposal"
               WHERE "projectId" = $1
                 AND "kind" = 'AddDataType'
                 AND "status" = 'Proving'
                 AND "deletedAt" IS NULL
               LIMIT 20"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;

        let mut proving_proposals = Vec::with_capacity(proving_rows.len());
        for row in proving_rows {
            let proposal_id: Uuid = row.try_get("_id")?;
            let plan: Option<Value> = row.try_get("plan")?;
            if let Some(plan) = plan {
                proving_proposals.push((proposal_id, plan));
            }
        }

        Ok(DataSecurityProjectConfig {
            max_rows_per_table,
            max_tables,
            max_bytes_total,
            disabled_data_type_ids,
            allowed_values,
            find_names_and_addresses,
            custom_data_types,
            proving_proposals,
        })
    }

    /// Claims due self-managed `"DataStore"` rows for Data Observability table-health
    /// collection (`POST /probe/data-observability/work`).
    pub async fn claim_data_observability_work(
        &self,
        probe_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"WITH "due" AS (
                 SELECT ds."_id"
                 FROM "DataStore" ds
                 INNER JOIN "Project" p ON ds."projectId" = p."_id"
                 WHERE ds."scanProbeId" = $1
                   AND ds."isTableHealthEnabled" = true
                   AND ds."isArchived" = false
                   AND ds."deletedAt" IS NULL
                   AND ds."probeConnectionVariable" IS NOT NULL
                   AND (ds."nextTableHealthCollectionAt" IS NULL OR ds."nextTableHealthCollectionAt" <= $2)
                   AND p."deletedAt" IS NULL
                   AND p."isBlocked" = false
                   AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($4::text[]))
                   AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($4::text[]))
                 ORDER BY ds."nextTableHealthCollectionAt" ASC NULLS FIRST
                 LIMIT $3
                 FOR NO KEY UPDATE OF ds SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "DataStore" AS ds
                 SET "tableHealthAttemptedAt" = $2,
                     "nextTableHealthCollectionAt" = $2 + INTERVAL '15 minutes',
                     "updatedAt" = CURRENT_TIMESTAMP
                 FROM "due"
                 WHERE ds."_id" = "due"."_id"
                 RETURNING ds."_id", ds."projectId", ds."name", ds."kind",
                           ds."probeConnectionVariable", ds."tableHealthDatabaseName",
                           ds."tableHealthTarget", ds."watchedTables"
               )
               SELECT * FROM "claimed""#,
        )
        .bind(probe_uuid)
        .bind(now)
        .bind(DATA_STORE_CLAIM_LIMIT)
        .bind(active_statuses())
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|row| -> Result<Value, sqlx::Error> {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                Ok(json!({
                    "dataStoreId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": row.try_get::<Option<String>, _>("name")?,
                    "kind": row.try_get::<Option<String>, _>("kind")?,
                    "probeConnectionVariable": row.try_get::<Option<String>, _>("probeConnectionVariable")?,
                    "databaseName": row.try_get::<Option<String>, _>("tableHealthDatabaseName")?,
                    "target": row.try_get::<Option<Value>, _>("tableHealthTarget")?,
                    "watchedTables": row.try_get::<Option<Value>, _>("watchedTables")?,
                }))
            })
            .collect()
    }

    // ------------------------------------------------------------------------
    // Shared SNMP Hydration Helpers (same-project profile & site hierarchy)
    // ------------------------------------------------------------------------

    async fn load_site_chain(
        &self,
        initial: &HashSet<Uuid>,
    ) -> Result<
        (
            HashMap<Uuid, (Uuid, Option<Uuid>, Option<Uuid>)>,
            HashSet<Uuid>,
        ),
        sqlx::Error,
    > {
        let mut sites: HashMap<Uuid, (Uuid, Option<Uuid>, Option<Uuid>)> = HashMap::new();
        let mut profile_ids: HashSet<Uuid> = HashSet::new();
        let mut frontier: Vec<Uuid> = initial.iter().copied().collect();
        for _ in 0..8 {
            if frontier.is_empty() {
                break;
            }
            let rows = sqlx::query(
                r#"SELECT "_id", "projectId", "parentSiteId", "snmpCredentialProfileId"
                   FROM "NetworkSite"
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(&frontier)
            .fetch_all(&self.pool)
            .await?;
            let mut next = Vec::new();
            for row in rows {
                let sid: Uuid = row.try_get("_id")?;
                let proj: Uuid = row.try_get("projectId")?;
                let parent: Option<Uuid> = row.try_get("parentSiteId")?;
                let prof: Option<Uuid> = row.try_get("snmpCredentialProfileId")?;
                if let Some(pid) = prof {
                    profile_ids.insert(pid);
                }
                if let Some(p) = parent {
                    if !sites.contains_key(&p) && !next.contains(&p) {
                        next.push(p);
                    }
                }
                sites.insert(sid, (proj, parent, prof));
            }
            frontier = next;
        }
        Ok((sites, profile_ids))
    }

    async fn load_snmp_profiles(
        &self,
        ids: &HashSet<Uuid>,
    ) -> Result<HashMap<Uuid, (Uuid, SnmpCredentialCarrier)>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let id_vec: Vec<Uuid> = ids.iter().copied().collect();
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "snmpVersion", "snmpCommunityString", "snmpPort",
                      "snmpV3SecurityLevel", "snmpV3Username", "snmpV3AuthProtocol",
                      "snmpV3AuthKey", "snmpV3PrivProtocol", "snmpV3PrivKey"
               FROM "NetworkSnmpCredentialProfile"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&id_vec)
        .fetch_all(&self.pool)
        .await?;
        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let carrier = SnmpCredentialCarrier {
                snmp_version: row.try_get("snmpVersion")?,
                snmp_community_string: self.reveal_opt(row.try_get("snmpCommunityString")?),
                snmp_port: row.try_get("snmpPort")?,
                snmp_v3_security_level: row.try_get("snmpV3SecurityLevel")?,
                snmp_v3_username: row.try_get("snmpV3Username")?,
                snmp_v3_auth_protocol: row.try_get("snmpV3AuthProtocol")?,
                snmp_v3_auth_key: self.reveal_opt(row.try_get("snmpV3AuthKey")?),
                snmp_v3_priv_protocol: row.try_get("snmpV3PrivProtocol")?,
                snmp_v3_priv_key: self.reveal_opt(row.try_get("snmpV3PrivKey")?),
                legacy_snmp_v3_auth: None,
            };
            out.insert(id, (project_id, carrier));
        }
        Ok(out)
    }

    async fn load_oid_templates(
        &self,
        ids: &HashSet<Uuid>,
    ) -> Result<HashMap<Uuid, (Uuid, Vec<Value>, Vec<Value>)>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let id_vec: Vec<Uuid> = ids.iter().copied().collect();
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "oids", "tables"
               FROM "NetworkDeviceOidTemplate"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&id_vec)
        .fetch_all(&self.pool)
        .await?;
        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let oids = row
                .try_get::<Option<Value>, _>("oids")?
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            let tables = row
                .try_get::<Option<Value>, _>("tables")?
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            out.insert(id, (project_id, oids, tables));
        }
        Ok(out)
    }

    async fn load_device_snmp_configs(
        &self,
        device_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (Uuid, Value)>, sqlx::Error> {
        if device_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "hostname", "siteId", "snmpCredentialProfileId",
                      "snmpVersion", "snmpCommunityString", "snmpPort",
                      "snmpV3SecurityLevel", "snmpV3Username", "snmpV3AuthProtocol",
                      "snmpV3AuthKey", "snmpV3PrivProtocol", "snmpV3PrivKey",
                      "snmpV3Auth", "snmpV3ContextName"
               FROM "NetworkDevice"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(device_ids)
        .fetch_all(&self.pool)
        .await?;

        let mut profile_ids = HashSet::new();
        let mut site_ids = HashSet::new();
        let mut entries = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let hostname: String = row
                .try_get::<Option<String>, _>("hostname")?
                .unwrap_or_default();
            let profile_id: Option<Uuid> = row.try_get("snmpCredentialProfileId")?;
            let site_id: Option<Uuid> = row.try_get("siteId")?;
            if let Some(pid) = profile_id {
                profile_ids.insert(pid);
            }
            if let Some(sid) = site_id {
                site_ids.insert(sid);
            }
            let carrier = SnmpCredentialCarrier {
                snmp_version: row.try_get("snmpVersion")?,
                snmp_community_string: self.reveal_opt(row.try_get("snmpCommunityString")?),
                snmp_port: row.try_get("snmpPort")?,
                snmp_v3_security_level: row.try_get("snmpV3SecurityLevel")?,
                snmp_v3_username: row.try_get("snmpV3Username")?,
                snmp_v3_auth_protocol: row.try_get("snmpV3AuthProtocol")?,
                snmp_v3_auth_key: self.reveal_opt(row.try_get("snmpV3AuthKey")?),
                snmp_v3_priv_protocol: row.try_get("snmpV3PrivProtocol")?,
                snmp_v3_priv_key: self.reveal_opt(row.try_get("snmpV3PrivKey")?),
                legacy_snmp_v3_auth: self.reveal_json_opt(
                    "NetworkDevice",
                    "snmpV3Auth",
                    row.try_get("snmpV3Auth")?,
                ),
            };
            let ctx: Option<String> = row.try_get("snmpV3ContextName")?;
            entries.push((id, project_id, hostname, site_id, profile_id, carrier, ctx));
        }

        let (sites, extra) = self.load_site_chain(&site_ids).await?;
        profile_ids.extend(extra);
        let profiles = self.load_snmp_profiles(&profile_ids).await?;

        let mut out = HashMap::new();
        for (id, project_id, hostname, site_id, profile_id, carrier, ctx) in entries {
            if let Some(resolved) =
                resolve_snmp_carrier(project_id, profile_id, &carrier, site_id, &sites, &profiles)
            {
                if resolved.has_usable_credentials() {
                    let cfg = build_snmp_monitor_config(
                        &hostname,
                        &resolved,
                        Vec::new(),
                        false,
                        ctx.as_deref(),
                    );
                    out.insert(id, (project_id, cfg));
                }
            }
        }
        Ok(out)
    }
}

fn resolve_snmp_carrier(
    project_id: Uuid,
    profile_id: Option<Uuid>,
    inline: &SnmpCredentialCarrier,
    site_id: Option<Uuid>,
    sites: &HashMap<Uuid, (Uuid, Option<Uuid>, Option<Uuid>)>,
    profiles: &HashMap<Uuid, (Uuid, SnmpCredentialCarrier)>,
) -> Option<SnmpCredentialCarrier> {
    // 1. Device's own credential profile (must belong to same project).
    if let Some(pid) = profile_id {
        if let Some((prof_proj, carrier)) = profiles.get(&pid) {
            if *prof_proj == project_id && carrier.has_usable_credentials() {
                return Some(carrier.clone());
            }
        }
    }
    // 2. Device's own inline SNMP columns.
    if inline.has_usable_credentials() {
        return Some(inline.clone());
    }
    // 3. Site hierarchy profile (same project, bounded depth).
    let mut current = site_id;
    let mut visited = HashSet::new();
    while let Some(sid) = current {
        if !visited.insert(sid) {
            break;
        }
        let Some(&(site_proj, parent, site_prof)) = sites.get(&sid) else {
            break;
        };
        if site_proj != project_id {
            break;
        }
        if let Some(pid) = site_prof {
            if let Some((prof_proj, carrier)) = profiles.get(&pid) {
                if *prof_proj == project_id && carrier.has_usable_credentials() {
                    return Some(carrier.clone());
                }
            }
        }
        current = parent;
    }
    None
}

/// Default scan time limit per store sent to the probe
/// (`DATA_SECURITY_PROBE_SCAN_TIME_LIMIT_IN_SECONDS`).
const DATA_SECURITY_PROBE_SCAN_TIME_LIMIT_SECS: i64 = 600;
/// Maximum `model.resumeAt` length kept in `DataStore.contentScanState` (`MAX_RESUME_NAME_LENGTH`).
const DATA_SECURITY_MAX_MODEL_RESUME_LEN: usize = 512;

struct DataSecurityProjectConfig {
    max_rows_per_table: i64,
    max_tables: i64,
    max_bytes_total: i64,
    disabled_data_type_ids: Vec<String>,
    allowed_values: Vec<String>,
    find_names_and_addresses: bool,
    custom_data_types: Vec<Value>,
    proving_proposals: Vec<(Uuid, Value)>,
}

impl DataSecurityProjectConfig {
    fn shadow_drafts_for_store(&self, store_id: Uuid) -> Vec<Value> {
        let store_id_lower = store_id.to_string().to_ascii_lowercase();
        let mut drafts = Vec::new();
        for (proposal_id, plan) in &self.proving_proposals {
            let belongs_to_store =
                plan.get("fields")
                    .and_then(Value::as_array)
                    .is_some_and(|fields| {
                        fields.iter().any(|field| {
                            field
                                .get("dataStoreId")
                                .and_then(Value::as_str)
                                .is_some_and(|id| id.eq_ignore_ascii_case(&store_id_lower))
                        })
                    });
            if !belongs_to_store {
                continue;
            }
            for variant in ["draft", "narrowed"] {
                let Some(draft_obj) = plan.get(variant).and_then(Value::as_object) else {
                    continue;
                };
                let Some(definition) = shadow_draft_definition(draft_obj) else {
                    continue;
                };
                drafts.push(json!({
                    "key": format!("{proposal_id}:{variant}"),
                    "definition": definition,
                }));
            }
        }
        drafts
    }
}

fn shadow_draft_definition(draft: &Map<String, Value>) -> Option<Value> {
    let pattern = draft
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let ignore_case = draft
        .get("ignoreCase")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let keywords: Vec<String> = draft
        .get("keywords")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let requires_keyword = draft
        .get("requiresKeyword")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let name_hints: Vec<String> = draft
        .get("nameHints")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let validator = draft
        .get("validator")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("None");
    Some(json!({
        "pattern": pattern,
        "ignoreCase": ignore_case,
        "keywords": keywords,
        "requiresKeyword": requires_keyword,
        "nameHints": name_hints,
        "validator": validator,
    }))
}

fn data_security_claimable_kinds(reads_search_clusters: bool) -> Vec<String> {
    let mut kinds = vec![
        "Postgres".to_string(),
        "PostgreSQL".to_string(),
        "MySQL".to_string(),
        "MariaDB".to_string(),
        "SQLServer".to_string(),
        "SQL Server".to_string(),
        "MSSQL".to_string(),
    ];
    if reads_search_clusters {
        kinds.push("Elasticsearch".to_string());
        kinds.push("OpenSearch".to_string());
    }
    kinds
}

fn data_security_engine_of_kind(kind: Option<&str>) -> Option<&'static str> {
    match kind.map(str::trim) {
        Some("Postgres" | "PostgreSQL") => Some("postgresql"),
        Some("MySQL" | "MariaDB") => Some("mysql"),
        Some("SQLServer" | "SQL Server" | "MSSQL") => Some("sqlserver"),
        Some("Elasticsearch" | "OpenSearch") => Some("search"),
        _ => None,
    }
}

fn read_model_resume_at(state: Option<&Value>) -> Option<String> {
    let resume = state?
        .get("model")?
        .as_object()?
        .get("resumeAt")?
        .as_str()?;
    if resume.is_empty() || resume.len() > DATA_SECURITY_MAX_MODEL_RESUME_LEN {
        return None;
    }
    Some(resume.to_string())
}

/// Builds Node's structured `OpenStackCredential` object from stored columns
/// (`OpenStackProbeCollectionStore.readCredential`).
fn build_openstack_credential(
    credential_kind: Option<&str>,
    application_credential_id: Option<&str>,
    keystone_username: Option<&str>,
    credential_secret: Option<&str>,
    user_domain_name: Option<&str>,
    project_name: Option<&str>,
    project_domain_name: Option<&str>,
) -> Option<Value> {
    let secret = credential_secret.filter(|s| !s.is_empty())?;
    let kind = credential_kind?.trim();
    if kind.eq_ignore_ascii_case("applicationCredential") {
        let id = application_credential_id
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        return Some(json!({
            "kind": "applicationCredential",
            "id": id,
            "secret": secret,
        }));
    }
    if kind.eq_ignore_ascii_case("password") {
        let username = keystone_username.map(str::trim).filter(|s| !s.is_empty())?;
        let project = project_name.map(str::trim).filter(|s| !s.is_empty())?;
        let user_domain = user_domain_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Default");
        let project_domain = project_domain_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Default");
        return Some(json!({
            "kind": "password",
            "username": username,
            "password": secret,
            "userDomainName": user_domain,
            "projectName": project,
            "projectDomainName": project_domain,
        }));
    }
    None
}

/// Merges `collectionOptions` with `instanceMetricsOptions` (`mode` -> `instanceSeriesMode`,
/// `projectIds` -> `keptProjectIds`) matching `OpenStackProbeCollectionStore.getJobOptions`.
fn merge_openstack_job_options(
    collection_options: Option<&Value>,
    instance_metrics_options: Option<&Value>,
) -> Option<Value> {
    let mut map = collection_options
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(inst) = instance_metrics_options.and_then(Value::as_object) {
        if let Some(mode) = inst.get("mode").and_then(Value::as_str) {
            if !mode.trim().is_empty() {
                map.insert("instanceSeriesMode".to_string(), json!(mode));
            }
        }
        if let Some(ids) = inst.get("projectIds").and_then(Value::as_array) {
            map.insert("keptProjectIds".to_string(), Value::Array(ids.clone()));
        }
    }
    (!map.is_empty()).then_some(Value::Object(map))
}

/// Twelve hex characters of SHA-256 of the lowercase check ID (`getOpenStackCheckKey`).
fn openstack_check_key(check_id: Uuid) -> String {
    let digest = Sha256::digest(check_id.to_string().to_ascii_lowercase().as_bytes());
    let full = hex::encode(digest);
    full.chars().take(12).collect()
}
