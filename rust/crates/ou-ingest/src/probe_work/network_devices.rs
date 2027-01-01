//! The network devices a probe is handed to poll (`POST /probe/network-device/list`, Node's
//! `NetworkDevicePoll.ts`).
//!
//! A server is upgraded before its probes, so a device is described in the words that the probes
//! of release 18 read, and a probe that would report something untrue of a device is not handed
//! it ([`DevicePollCapabilities`]).

use super::{active_statuses, parse_uuid, PgProbeWorkStore};
use chrono::{DateTime, Utc};
use ou_db_pg::{one_of_many, StoredJson};
use ou_domain_core::claim_set_aside::{
    claim_set_aside_statement, run_set_aside_rounds, ClaimRowSource, ClaimSetAside, SetAsideCounts,
    SET_ASIDE_FOR_MINUTES, SET_ASIDE_PER_CLAIM, SET_ASIDE_SPREAD_IN_MINUTES,
};
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::network_device_hydration::{
    build_snmp_monitor_config, InheritedSnmpCredentials, SnmpCredentialCarrier, SnmpDevice,
};
use ou_monitor::probe_step_gate::{is_capability_declared, probe_capability};
use ou_monitor::snmp_oid_list::oids_to_poll;
use ou_monitor::snmp_tables::{tables_to_walk, to_walk_requests};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// What a probe can do with a network device, as it says itself in `probeCapabilities`.
#[derive(Debug, Clone, Copy)]
pub struct DevicePollCapabilities {
    /// It reports a device that it only pinged. A probe that cannot reads a device without
    /// credentials over SNMP with the community `public`, and says that it is down.
    pub pings_devices: bool,
    /// It reads a device in an SNMPv3 context. A probe that cannot reads the default context
    /// instead, which can be another logical switch.
    pub reads_snmp_v3_contexts: bool,
}

impl DevicePollCapabilities {
    /// Reads them from the body of a probe's request.
    pub fn from_request(body: &Value) -> Self {
        Self {
            pings_devices: is_capability_declared(body, probe_capability::NETWORK_DEVICE_PING),
            reads_snmp_v3_contexts: is_capability_declared(body, probe_capability::SNMP_V3_CONTEXT),
        }
    }
}

/// What one request for network devices claimed.
#[derive(Debug, Default)]
pub struct ClaimedNetworkDevices {
    /// The devices the probe is handed.
    pub devices: Vec<Value>,
    /// How many were due and claimed, also those the probe is not handed.
    pub claimed: usize,
    /// Whether the claim filled its limit, so more devices may be due.
    pub is_full_batch: bool,
}

/// A device that is due for a poll.
struct DueDevice {
    snmp: SnmpDevice,
    template_id: Option<Uuid>,
    walk_interfaces: bool,
    collect_endpoints: bool,
    oids: Vec<Value>,
    tables: Vec<Value>,
}

impl DueDevice {
    fn from_row(row: &PgRow, secrets: &KeySecrets) -> Result<Self, sqlx::Error> {
        Ok(Self {
            snmp: SnmpDevice::from_row(row, secrets)?,
            template_id: row.try_get("oidTemplateId")?,
            walk_interfaces: row
                .try_get::<Option<bool>, _>("walkInterfaces")?
                .unwrap_or(true),
            collect_endpoints: row
                .try_get::<Option<bool>, _>("collectEndpoints")?
                .unwrap_or(false),
            oids: list_of(row.try_get("snmpOids")?),
            tables: list_of(row.try_get("snmpTables")?),
        })
    }
}

/// An OID Collection Template: what every device linked to it is asked for.
struct OidTemplate {
    project_id: Uuid,
    oids: Vec<Value>,
    tables: Vec<Value>,
}

impl OidTemplate {
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            project_id: row.try_get("projectId")?,
            oids: list_of(row.try_get("oids")?),
            tables: list_of(row.try_get("tables")?),
        })
    }
}

/// How many claimed devices are not handed out as they are configured, and why.
#[derive(Debug, Default)]
struct HeldBack {
    /// Their credential profile or their template could not be read.
    unreadable: usize,
    /// They can only be pinged, which the probe cannot report.
    ping_only: usize,
    /// They are pinged, not read: the probe does not know SNMPv3 contexts.
    in_context: usize,
}

impl HeldBack {
    fn report(&self, probe_id: Uuid) {
        if self.unreadable > 0 {
            tracing::warn!(
                probe_id = %probe_id,
                "{} network device(s) are left for their next poll, because their SNMP credential profile or OID Collection Template could not be read: polled without it they would be reported as failing.",
                self.unreadable
            );
        }
        if self.in_context > 0 {
            tracing::warn!(
                probe_id = %probe_id,
                "This probe's version does not know SNMPv3 contexts, so {} network device(s) that are read in one are only pinged: it would read the device's default context instead, which can be another logical switch. Update the probe to the latest version.",
                self.in_context
            );
        }
        if self.ping_only > 0 {
            tracing::warn!(
                probe_id = %probe_id,
                "This probe's version cannot poll a network device without SNMP credentials, so {} device(s) were not handed to it: it would read them with the community \"public\" and report them as down. They stay Pending until the probe is updated to the latest version.",
                self.ping_only
            );
        }
    }
}

impl PgProbeWorkStore {
    /// Claims up to `limit` network devices of `probe_id` that are due for a poll, and describes
    /// each to the probe: to ping only, or to ping and to read over SNMP with the credentials
    /// and the OIDs that count for it now.
    pub async fn claim_network_devices(
        &self,
        probe_id: &str,
        limit: i64,
        capabilities: DevicePollCapabilities,
        now: DateTime<Utc>,
    ) -> Result<ClaimedNetworkDevices, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(ClaimedNetworkDevices::default());
        };
        // The caller holds it to NETWORK_DEVICE_POLL_FETCH_LIMIT.
        let limit = limit.max(1);
        let claimed_ids = self.claim_due_device_ids(probe_uuid, limit, now).await?;
        self.set_aside_unclaimable_devices(probe_uuid, now).await;
        if claimed_ids.is_empty() {
            return Ok(ClaimedNetworkDevices::default());
        }
        let due = self.load_due_devices(&claimed_ids).await?;
        // The claim is made, so a lookup that fails leaves out the devices that need it, not all.
        let inherited = found_or_reported(
            InheritedSnmpCredentials::load(
                &self.pool,
                &self.secrets,
                due.iter().map(|device| &device.snmp),
            )
            .await,
        );
        let templates = found_or_reported(self.load_oid_templates(&due).await);

        let mut devices = Vec::with_capacity(due.len());
        let mut held_back = HeldBack::default();
        for device in &due {
            if device.snmp.hostname.is_empty() {
                continue;
            }
            let own = &device.snmp.own_credentials;
            let credentials = match &inherited {
                Some(inherited) => inherited.credentials_of(&device.snmp),
                None if device.snmp.inherits_credentials() => {
                    held_back.unreadable += 1;
                    continue;
                }
                None => own.has_usable_credentials().then(|| own.clone()),
            };
            let readable = credentials.filter(|credentials| {
                let context = device.snmp.snmp_v3_context_name.as_deref();
                let is_readable = capabilities.reads_snmp_v3_contexts
                    || credentials.snmp_v3_context(context).is_none();
                held_back.in_context += usize::from(!is_readable);
                is_readable
            });
            let Some(credentials) = readable else {
                if capabilities.pings_devices {
                    devices.push(device_to_ping(device));
                } else {
                    held_back.ping_only += 1;
                }
                continue;
            };
            let is_unreadable = |id: Uuid| match &templates {
                Some(templates) => matches!(templates.get(&id), Some(None)),
                None => true,
            };
            if device.template_id.is_some_and(is_unreadable) {
                held_back.unreadable += 1;
                continue;
            }
            let template = device
                .template_id
                .and_then(|id| templates.as_ref()?.get(&id)?.as_ref())
                .filter(|template| template.project_id == device.snmp.project_id);
            devices.push(device_to_read(device, &credentials, template));
        }
        held_back.report(probe_uuid);

        Ok(ClaimedNetworkDevices {
            devices,
            claimed: claimed_ids.len(),
            is_full_batch: i64::try_from(claimed_ids.len()).unwrap_or(i64::MAX) >= limit,
        })
    }

    /// Takes the devices that are due, and sets when each is due again: its interval after
    /// `now`, less half a minute, as a probe asks once a minute and may be a little early or late
    /// (`getPollScheduleStart`). When a device was polled last is for its result to say.
    async fn claim_due_device_ids(
        &self,
        probe_id: Uuid,
        limit: i64,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            r#"WITH "due" AS (
                 SELECT nd."_id"
                 FROM "NetworkDevice" nd
                 INNER JOIN "Project" p ON nd."projectId" = p."_id"
                 INNER JOIN "Probe" pr ON nd."probeId" = pr."_id" AND pr."deletedAt" IS NULL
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
                 ORDER BY nd."nextPollAt" ASC
                 LIMIT $3
                 FOR NO KEY UPDATE OF nd SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "NetworkDevice" AS nd
                 SET "nextPollAt" = $2 - INTERVAL '30 seconds'
                       + GREATEST(COALESCE(NULLIF(nd."pollingIntervalInMinutes", 0), 5), 1)
                         * INTERVAL '1 minute'
                 FROM "due"
                 WHERE nd."_id" = "due"."_id"
                 RETURNING nd."_id"
               )
               SELECT "_id" FROM "claimed""#,
        )
        .bind(probe_id)
        .bind(now)
        .bind(limit)
        .bind(active_statuses())
        .fetch_all(&self.pool)
        .await
    }

    /// Sets aside stepped-over unpollable due network devices (`NetworkDeviceService.setAsideUnpollable`,
    /// issue #7918). Never alters devices whose `nextPollAt` is `NULL`.
    async fn set_aside_unclaimable_devices(&self, probe_id: Uuid, now: DateTime<Utc>) {
        let sources = [ClaimRowSource {
            from: r#""NetworkDevice" nd"#,
            where_sql: r#"nd."probeId" = $1"#,
        }];
        let sql = claim_set_aside_statement(&ClaimSetAside {
            table: "NetworkDevice",
            alias: "nd",
            due_column: "nextPollAt",
            sources: &sources,
            joins: r#"LEFT JOIN "Project" p ON nd."projectId" = p."_id"
        LEFT JOIN "Probe" pr ON nd."probeId" = pr."_id""#,
            is_probes_row: r#"nd."probeId" = $1"#,
            claimable: r#"nd."isPollingEnabled" = true
          AND nd."deletedAt" IS NULL
          AND nd."hostname" IS NOT NULL
          AND pr."_id" IS NOT NULL
          AND (pr."isGlobalProbe" = true OR pr."projectId" = nd."projectId")
          AND (nd."monitoringMethod" IS NULL OR nd."monitoringMethod" <> 'Monitor')
          AND p."_id" IS NOT NULL
          AND p."deletedAt" IS NULL
          AND p."isBlocked" = false
          AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($6::text[]))
          AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($6::text[]))"#,
            make_unscheduled_due_when: None,
        });
        let statuses = active_statuses();
        run_set_aside_rounds("claim_network_devices", probe_id, || {
            let sql = sql.clone();
            let statuses = statuses.clone();
            async move {
                let (set_aside, made_due): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                    .bind(probe_id)
                    .bind(now)
                    .bind(SET_ASIDE_PER_CLAIM)
                    .bind(SET_ASIDE_FOR_MINUTES)
                    .bind(SET_ASIDE_SPREAD_IN_MINUTES)
                    .bind(&statuses)
                    .fetch_one(&self.pool)
                    .await?;
                Ok(SetAsideCounts {
                    set_aside,
                    made_due,
                })
            }
        })
        .await;
    }

    /// Reads the devices `ids`. One whose row cannot be read is left out: the others may be other
    /// projects'.
    async fn load_due_devices(&self, ids: &[Uuid]) -> Result<Vec<DueDevice>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "hostname", "siteId", "snmpCredentialProfileId",
                      "snmpVersion", "snmpCommunityString", "snmpPort",
                      "snmpV3SecurityLevel", "snmpV3Username", "snmpV3AuthProtocol",
                      "snmpV3AuthKey", "snmpV3PrivProtocol", "snmpV3PrivKey",
                      "snmpV3Auth", "snmpV3ContextName", "oidTemplateId", "walkInterfaces",
                      "collectEndpoints", "snmpOids", "snmpTables"
               FROM "NetworkDevice"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        let due = rows.iter().filter_map(|row| {
            let read = DueDevice::from_row(row, &self.secrets);
            one_of_many("network device", row.try_get("_id").ok(), read)
        });
        Ok(due.collect())
    }

    /// Reads the OID Collection Templates that `devices` are linked to, by id. One whose row
    /// cannot be read is there without what it holds.
    async fn load_oid_templates(
        &self,
        devices: &[DueDevice],
    ) -> Result<HashMap<Uuid, Option<OidTemplate>>, sqlx::Error> {
        let ids: HashSet<Uuid> = devices
            .iter()
            .filter_map(|device| device.template_id)
            .collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids: Vec<Uuid> = ids.into_iter().collect();
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "oids", "tables"
               FROM "NetworkDeviceOidTemplate"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let id = row.try_get("_id")?;
                let read = OidTemplate::from_row(row);
                Ok((id, one_of_many("OID Collection Template", Some(id), read)))
            })
            .collect()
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
               INNER JOIN "Probe" pr ON nd."probeId" = pr."_id" AND pr."deletedAt" IS NULL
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
}

/// What a lookup found, or `None` when it failed, which is logged.
fn found_or_reported<T>(looked_up: Result<T, sqlx::Error>) -> Option<T> {
    looked_up
        .map_err(|err| {
            tracing::error!(error = %err, "could not read what the claimed network devices are to be read with");
        })
        .ok()
}

fn list_of(stored: Option<StoredJson>) -> Vec<Value> {
    match stored {
        Some(StoredJson(Value::Array(entries))) => entries,
        _ => Vec::new(),
    }
}

/// A device without credentials the probe could read it with.
fn device_to_ping(device: &DueDevice) -> Value {
    json!({
        "networkDeviceId": device.snmp.id.to_string(),
        "projectId": device.snmp.project_id.to_string(),
        "hostname": device.snmp.hostname,
        "pollMode": "ping",
        "collectEndpoints": device.collect_endpoints,
    })
}

/// A device the probe pings and reads over SNMP with `credentials`.
fn device_to_read(
    device: &DueDevice,
    credentials: &SnmpCredentialCarrier,
    template: Option<&OidTemplate>,
) -> Value {
    let to_poll = oids_to_poll(
        template
            .map(|template| template.oids.as_slice())
            .unwrap_or_default(),
        &device.oids,
        device.walk_interfaces,
    );
    if to_poll.left_out > 0 {
        tracing::warn!(
            network_device_id = %device.snmp.id,
            "{} OID(s) of a network device are not polled: with those of its OID Collection Template it has more than one device may have.",
            to_poll.left_out
        );
    }
    let mut snmp_monitor = build_snmp_monitor_config(
        &device.snmp,
        credentials,
        to_poll.oids,
        device.walk_interfaces,
    );
    let tables = tables_to_walk(
        template
            .map(|template| template.tables.as_slice())
            .unwrap_or_default(),
        &device.tables,
    );
    if tables.left_out > 0 {
        tracing::warn!(
            network_device_id = %device.snmp.id,
            "{} SNMP table(s) of a network device are not walked: with those of its OID Collection Template it has more than one device may have.",
            tables.left_out
        );
    }
    let tables = to_walk_requests(&tables.tables);
    if let (false, Some(config)) = (tables.is_empty(), snmp_monitor.as_object_mut()) {
        config.insert("tables".to_string(), Value::Array(tables));
    }
    json!({
        "networkDeviceId": device.snmp.id.to_string(),
        "projectId": device.snmp.project_id.to_string(),
        "hostname": device.snmp.hostname,
        "pollMode": "snmp",
        "collectEndpoints": device.collect_endpoints,
        // The optics are found through the ports they sit in.
        "collectTransceivers": device.walk_interfaces,
        "snmpMonitor": snmp_monitor,
    })
}
