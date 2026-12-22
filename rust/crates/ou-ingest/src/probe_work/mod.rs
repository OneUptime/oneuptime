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
}

mod collections;
mod data_and_snmp;

use data_and_snmp::*;
