//! What a probe says of its trap receiver every 30 seconds, and for whom it is kept
//! (`SnmpTrapReceiverReports.ts`).
//!
//! A project's own probe keeps all of it, each refused trap with the devices it came from. A
//! global probe serves many projects, and a refused trap names the address and the user name of
//! one of them. So the probe keeps only what belongs to no project, and each project's refused
//! traps are kept for that project alone (`GlobalProbeSnmpTrapReport`), as it would see them.

use super::snmp_trap_users::{AddressedDevice, DNS_BUDGET};
use super::{active_statuses, parse_uuid, PgProbeWorkStore};
use crate::probe_heartbeat::VALKEY_FAST_TIMEOUT;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use fred::prelude::Client as ValkeyClient;
use ou_cache::{valkey_hash_delete, valkey_hash_entries, valkey_hash_set_with_expiry};
use ou_config::js;
use ou_monitor::device_names::resolve_hostnames;
use ou_monitor::snmp_trap_routing::{
    canonicalize_ip_or_host, displayable_engine_id, displayable_user_name, POLLED_ADDRESS_SQL,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;
use uuid::Uuid;

/// What a probe is told that sends no report.
pub(crate) const INVALID_TRAP_RECEIVER_REPORT_MESSAGE: &str =
    "snmpTrapReceiver must be an object with isEnabled true or false";
/// The most refused traps a report names (`MAX_REPORTED_SNMP_TRAP_REFUSALS`), and the most
/// devices one of them names (`MAX_SNMP_TRAP_REFUSAL_DEVICES`).
const MAX_REFUSALS: usize = 50;
const MAX_DEVICES_OF_REFUSAL: usize = 25;
/// The most users a probe takes (`MAX_SNMP_TRAP_RECEIVER_USERS`).
const MAX_USERS: u64 = 5000;
/// The ports a probe opens beside the one for traps: far fewer.
const MAX_CLOSED_PORTS: usize = 20;
/// Why a trap is refused (`SnmpTrapRefusalReason`).
const REASONS: [&str; 6] = [
    UNKNOWN_USER,
    "unknownEngineId",
    "wrongDigest",
    "decryptionError",
    "notInTimeWindow",
    "unsupportedSecurityLevel",
];
const UNKNOWN_USER: &str = "unknownUser";
/// The reasons that say that some project gave the probe a user of that name.
const REASONS_OF_A_KNOWN_USER: [&str; 4] = [
    "wrongDigest",
    "decryptionError",
    "notInTimeWindow",
    "unsupportedSecurityLevel",
];
/// How long the report of one of a probe's replicas counts, how long they are kept after the
/// last of them, and how many are read (`SnmpTrapReceiverReplicaReports.ts`).
const REPLICA_COUNTS_FOR: TimeDelta = TimeDelta::minutes(2);
const REPLICAS_KEPT_FOR: Duration = Duration::from_secs(600);
const MAX_REPLICAS: usize = 100;
/// The most devices that the refused traps of one report are looked up among.
const MAX_DEVICES: i64 = 10_000;

/// A report, with nothing in it but what a report can hold.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TrapReceiverReport {
    pub(crate) is_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    listen_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    engine_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_received_at: Option<String>,
    refusals: Vec<Refusal>,
    /// The ports of the probe's other receivers that are not open.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    closed_ports: Vec<ClosedPort>,
}

/// The SNMPv3 traps refused for one reason, of one address and one user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Refusal {
    source_address: String,
    reason: &'static str,
    user_name: String,
    count: u64,
    first_seen_at: String,
    last_seen_at: String,
    /// The devices it came from: found here, never taken from a probe.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    device_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClosedPort {
    receiver: &'static str,
    protocol: &'static str,
    port: u64,
    listen_error: String,
}

impl TrapReceiverReport {
    /// Reads what a probe sent (`sanitizeReport`). None when it is no report.
    pub(crate) fn read(sent: &Value) -> Option<Self> {
        let is_enabled = sent.get("isEnabled")?.as_bool()?;
        let closed_ports = entries(&sent["closedPorts"])
            .filter_map(ClosedPort::read)
            .take(MAX_CLOSED_PORTS)
            .collect();
        if !is_enabled {
            return Some(Self {
                closed_ports,
                ..Self::default()
            });
        }
        let mut refusals: Vec<Refusal> = entries(&sent["refusals"])
            .filter_map(Refusal::read)
            .take(MAX_REFUSALS)
            .collect();
        refusals.sort_by(|one, other| other.last_seen_at.cmp(&one.last_seen_at));
        Some(Self {
            is_enabled,
            port: port(&sent["port"]),
            listen_error: listen_error(&sent["listenError"]),
            engine_id: sent["engineId"].as_str().and_then(displayable_engine_id),
            user_count: sent["userCount"]
                .as_u64()
                .filter(|count| *count <= MAX_USERS),
            last_received_at: iso_date(&sent["lastReceivedAt"]),
            refusals,
            closed_ports,
        })
    }

    /// The probe's report: this one of a replica, with the latest of its other replicas. Each
    /// trap reaches one replica, so that each says only what it saw. Without Valkey, or from a
    /// probe that does not say which replica it is, this one stands for the probe.
    pub(crate) async fn with_other_replicas(
        self,
        valkey: Option<&ValkeyClient>,
        probe_id: &str,
        replica: Option<&str>,
        now: DateTime<Utc>,
    ) -> Self {
        let (Some(valkey), Some(replica)) = (valkey, replica) else {
            return self;
        };
        let kept = self.keep_as_replica(valkey, probe_id, replica, now);
        match tokio::time::timeout(VALKEY_FAST_TIMEOUT, kept).await {
            Ok(Ok(others)) => Self::merged(std::iter::once(self).chain(others).collect()),
            Ok(Err(error)) => {
                tracing::warn!("Could not keep the SNMP trap receiver report of a replica of probe {probe_id} beside its other replicas'; the replica's own report is kept as the probe's. {error}");
                self
            }
            Err(_) => {
                tracing::warn!("Could not keep the SNMP trap receiver report of a replica of probe {probe_id} beside its other replicas'; the replica's own report is kept as the probe's. Valkey did not answer in time.");
                self
            }
        }
    }

    /// Keeps this report as the one of `replica`, and reads those of the others, the most recent
    /// first.
    async fn keep_as_replica(
        &self,
        valkey: &ValkeyClient,
        probe_id: &str,
        replica: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<Self>, ou_cache::CacheError> {
        let key = format!("snmp-trap-receiver-replica-reports:{probe_id}");
        let now = now.timestamp_millis();
        let kept = json!({ "at": now, "report": self }).to_string();
        valkey_hash_set_with_expiry(valkey, &key, replica, &kept, REPLICAS_KEPT_FOR).await?;
        let mut others = Vec::new();
        let mut gone = Vec::new();
        for (other, kept) in valkey_hash_entries(valkey, &key).await? {
            if other == replica {
                continue;
            }
            match read_replica(&kept, now) {
                Some(kept) => others.push(kept),
                None => gone.push(other),
            }
        }
        valkey_hash_delete(valkey, &key, &gone).await?;
        others.sort_by_key(|(at, _)| Reverse(*at));
        others.truncate(MAX_REPLICAS - 1);
        Ok(others.into_iter().map(|(_, report)| report).collect())
    }

    /// The reports of a probe's replicas as one, the most recent first (`mergeReports`).
    fn merged(reports: Vec<Self>) -> Self {
        let mut closed_ports: Vec<ClosedPort> = Vec::new();
        for port in reports.iter().flat_map(|report| &report.closed_ports) {
            if !closed_ports.iter().any(|known| known.is_the_port_of(port)) {
                closed_ports.push(port.clone());
            }
        }
        let on: Vec<Self> = reports
            .into_iter()
            .filter(|report| report.is_enabled)
            .collect();
        Self {
            is_enabled: !on.is_empty(),
            port: on.iter().find_map(|report| report.port),
            listen_error: on.iter().find_map(|report| report.listen_error.clone()),
            engine_id: on.iter().find_map(|report| report.engine_id.clone()),
            user_count: on.iter().find_map(|report| report.user_count),
            last_received_at: on
                .iter()
                .filter_map(|report| report.last_received_at.clone())
                .max(),
            refusals: together(on.into_iter().flat_map(|report| report.refusals)),
            closed_ports,
        }
    }

    /// What of a global probe's report belongs to no project (`toSharedReport`).
    fn shared(&self) -> Self {
        Self {
            user_count: None,
            last_received_at: None,
            refusals: Vec::new(),
            ..self.clone()
        }
    }
}

impl Refusal {
    fn read(sent: &Value) -> Option<Self> {
        let address = sent["sourceAddress"].as_str()?.trim();
        address.parse::<IpAddr>().ok()?;
        let reason = sent["reason"].as_str()?;
        Some(Self {
            source_address: canonicalize_ip_or_host(address),
            reason: REASONS.into_iter().find(|known| *known == reason)?,
            user_name: displayable_user_name(sent["userName"].as_str().unwrap_or_default()),
            count: sent["count"].as_u64().filter(|count| *count >= 1)?,
            first_seen_at: iso_date(&sent["firstSeenAt"])?,
            last_seen_at: iso_date(&sent["lastSeenAt"])?,
            device_ids: Vec::new(),
        })
    }
}

impl ClosedPort {
    fn read(sent: &Value) -> Option<Self> {
        let one_of = |key: &str, names: [&'static str; 2]| {
            let sent = sent[key].as_str()?;
            names.into_iter().find(|name| *name == sent)
        };
        Some(Self {
            receiver: one_of("receiver", ["syslog", "flows"])?,
            protocol: one_of("protocol", ["udp", "tcp"])?,
            port: port(&sent["port"])?,
            listen_error: listen_error(&sent["listenError"])?,
        })
    }

    fn is_the_port_of(&self, other: &Self) -> bool {
        (self.receiver, self.protocol, self.port) == (other.receiver, other.protocol, other.port)
    }
}

/// The ID that a probe's replica gave itself when it started (`sanitizeInstanceId`).
pub(crate) fn replica_id(sent: &Value) -> Option<&str> {
    let id = js::trim(sent.as_str()?);
    let is_one = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
    ((1..=64).contains(&id.len()) && id.bytes().all(is_one)).then_some(id)
}

/// The report of another replica and when it was made, in milliseconds, while it counts. A clock
/// far ahead of this one is as wrong as one far behind.
fn read_replica(kept: &str, now: i64) -> Option<(i64, TrapReceiverReport)> {
    let kept: Value = serde_json::from_str(kept).ok()?;
    let at = kept["at"].as_i64()?;
    let counts = (now - at).abs() <= REPLICA_COUNTS_FOR.num_milliseconds();
    TrapReceiverReport::read(&kept["report"])
        .filter(|_| counts)
        .map(|report| (at, report))
}

fn entries(sent: &Value) -> impl Iterator<Item = &Value> {
    sent.as_array().into_iter().flatten()
}

fn port(sent: &Value) -> Option<u64> {
    sent.as_u64().filter(|port| (1..=65_535).contains(port))
}

/// Why a port could not be opened, as the system names it: EACCES, EADDRINUSE.
fn listen_error(sent: &Value) -> Option<String> {
    let name = sent.as_str()?;
    let rest = name.strip_prefix('E')?;
    let is_name = (2..=30).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_uppercase());
    is_name.then(|| name.to_string())
}

fn iso_date(sent: &Value) -> Option<String> {
    let at = DateTime::parse_from_rfc3339(sent.as_str()?).ok()?;
    Some(at.to_utc().to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Refused traps with those of one address, reason and user as one, the most recent first.
fn together(refusals: impl IntoIterator<Item = Refusal>) -> Vec<Refusal> {
    let mut places = HashMap::new();
    let mut all: Vec<Refusal> = Vec::new();
    for refusal in refusals {
        let what = (
            refusal.source_address.clone(),
            refusal.reason,
            refusal.user_name.clone(),
        );
        match places.entry(what) {
            Entry::Vacant(place) => {
                place.insert(all.len());
                all.push(refusal);
            }
            Entry::Occupied(place) => {
                if let Some(known) = all.get_mut(*place.get()) {
                    known.count = known.count.saturating_add(refusal.count);
                    let first = &mut known.first_seen_at;
                    *first = refusal.first_seen_at.min(std::mem::take(first));
                    let last = &mut known.last_seen_at;
                    *last = refusal.last_seen_at.max(std::mem::take(last));
                }
            }
        }
    }
    all.sort_by(|one, other| other.last_seen_at.cmp(&one.last_seen_at));
    all.truncate(MAX_REFUSALS);
    all
}

/// The devices at each address (`SnmpTrapRefusalShares.ts`).
struct DevicesAt<'a>(HashMap<String, Vec<&'a AddressedDevice>>);

impl<'a> DevicesAt<'a> {
    fn new(devices: &'a [AddressedDevice], resolved: &HashMap<String, Vec<String>>) -> Self {
        let mut at: HashMap<String, Vec<&AddressedDevice>> = HashMap::new();
        for device in devices {
            for address in device.addresses(resolved) {
                at.entry(address).or_default().push(device);
            }
        }
        Self(at)
    }

    fn of(&self, refusal: &Refusal) -> &[&'a AddressedDevice] {
        self.0
            .get(&refusal.source_address)
            .map_or(&[], Vec::as_slice)
    }

    /// A refused trap with the devices it came from.
    fn named(&self, refusal: &Refusal) -> Refusal {
        let mut device_ids: Vec<Uuid> = self.of(refusal).iter().map(|device| device.id).collect();
        device_ids.sort_unstable();
        device_ids.truncate(MAX_DEVICES_OF_REFUSAL);
        Refusal {
            device_ids,
            ..refusal.clone()
        }
    }

    /// Each project's share of a global probe's refused traps: those from an address that only
    /// its devices have. A reason that says that the probe knows the user is told only to a
    /// project that gave it a user of that name; to another it would say that some project did.
    fn shares(
        &self,
        refusals: &[Refusal],
        user_names: &HashSet<(Uuid, String)>,
    ) -> BTreeMap<Uuid, Vec<Refusal>> {
        let mut shares: BTreeMap<Uuid, Vec<Refusal>> = BTreeMap::new();
        for refusal in refusals {
            let mut projects = self.of(refusal).iter().map(|device| device.project_id);
            let Some(project) = projects
                .next()
                .filter(|first| projects.all(|id| id == *first))
            else {
                continue;
            };
            let mut refusal = self.named(refusal);
            if REASONS_OF_A_KNOWN_USER.contains(&refusal.reason)
                && !user_names.contains(&(project, refusal.user_name.clone()))
            {
                refusal.reason = UNKNOWN_USER;
            }
            shares.entry(project).or_default().push(refusal);
        }
        for share in shares.values_mut() {
            *share = together(std::mem::take(share));
        }
        shares
    }
}

/// The name of each user, as a refused trap shows it, with each project that gave the probe one.
fn user_names_of_projects(users: &[Value]) -> HashSet<(Uuid, String)> {
    let mut names = HashSet::new();
    for user in users {
        let name = displayable_user_name(user["userName"].as_str().unwrap_or_default());
        for project in entries(&user["heldBy"]["projectIds"]) {
            if let Some(project) = project.as_str().and_then(parse_uuid) {
                names.insert((project, name.clone()));
            }
        }
    }
    names
}

impl PgProbeWorkStore {
    /// Keeps a probe's report, once it changed. `users` are those the probe is given. Whether the
    /// probe keeps reports at all: one that was deleted does not.
    pub(super) async fn keep_trap_receiver_report(
        &self,
        probe_id: Uuid,
        report: &TrapReceiverReport,
        users: &[Value],
    ) -> Result<bool, sqlx::Error> {
        let devices = self.devices_of_refusals(probe_id, &report.refusals).await?;
        let names = devices.iter().filter_map(AddressedDevice::dns_name);
        let resolved = resolve_hostnames(names, DNS_BUDGET).await;
        let devices_at = DevicesAt::new(&devices, &resolved);
        let mut whole = report.clone();
        for refusal in &mut whole.refusals {
            *refusal = devices_at.named(refusal);
        }
        let (is_kept, is_global): (bool, bool) = sqlx::query_as(
            r#"WITH "probe" AS (
                 SELECT "_id", "isGlobalProbe" IS TRUE AS "isGlobal",
                        CASE WHEN "isGlobalProbe" THEN $3::jsonb ELSE $2::jsonb END AS "kept"
                 FROM "Probe"
                 WHERE "_id" = $1
                   AND ("isGlobalProbe" OR "projectId" IS NOT NULL)
                   AND "deletedAt" IS NULL
               ),
               "written" AS (
                 UPDATE "Probe"
                 SET "snmpTrapReceiver" = "probe"."kept"
                 FROM "probe"
                 WHERE "Probe"."_id" = "probe"."_id"
                   AND "Probe"."snmpTrapReceiver" IS DISTINCT FROM "probe"."kept"
               )
               SELECT COUNT(*) > 0, COALESCE(BOOL_OR("isGlobal"), false) FROM "probe""#,
        )
        .bind(probe_id)
        .bind(json!(whole))
        .bind(json!(report.shared()))
        .fetch_one(&self.pool)
        .await?;
        if is_global {
            let shares = devices_at.shares(&report.refusals, &user_names_of_projects(users));
            self.keep_shares(probe_id, &shares).await?;
        }
        Ok(is_kept)
    }

    /// Writes each project's share that changed, and removes those of the other projects: what a
    /// project reads of a global probe's refused traps is the whole of its share
    /// (`GlobalProbeSnmpTrapReportService.recordShares`).
    async fn keep_shares(
        &self,
        probe_id: Uuid,
        shares: &BTreeMap<Uuid, Vec<Refusal>>,
    ) -> Result<(), sqlx::Error> {
        let projects: Vec<Uuid> = shares.keys().copied().collect();
        let refusals: Vec<Value> = shares.values().map(|share| json!(share)).collect();
        sqlx::query(
            r#"WITH "removed" AS (
                 DELETE FROM "GlobalProbeSnmpTrapReport"
                 WHERE "probeId" = $1 AND "projectId" <> ALL($2)
               )
               INSERT INTO "GlobalProbeSnmpTrapReport" ("projectId", "probeId", "refusals", "version",
                   "createdByActorType")
               SELECT "share"."projectId", $1, "share"."refusals", 0, 'System'
               FROM UNNEST($2::uuid[], $3::jsonb[]) AS "share"("projectId", "refusals")
               ON CONFLICT ("projectId", "probeId") DO UPDATE
               SET "refusals" = EXCLUDED."refusals", "updatedAt" = now(),
                   "version" = "GlobalProbeSnmpTrapReport"."version" + 1
               WHERE "GlobalProbeSnmpTrapReport"."refusals" IS DISTINCT FROM EXCLUDED."refusals""#,
        )
        .bind(probe_id)
        .bind(projects)
        .bind(refusals)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The probe's devices that refused traps may have come from: those that have one of their
    /// addresses, and those added by a name, which may lead to one.
    async fn devices_of_refusals(
        &self,
        probe_id: Uuid,
        refusals: &[Refusal],
    ) -> Result<Vec<AddressedDevice>, sqlx::Error> {
        if refusals.is_empty() {
            return Ok(Vec::new());
        }
        let sources = refusals
            .iter()
            .map(|refusal| refusal.source_address.as_str());
        let sources: HashSet<&str> = sources.collect();
        let anywhere: Vec<String> = sources.iter().map(|source| format!("%{source}%")).collect();
        let sources: Vec<&str> = sources.into_iter().collect();
        // An IPv6 address has many spellings: those are compared when they are read.
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT nd."_id", nd."projectId", nd."hostname", nd."otherAddresses",
                      {POLLED_ADDRESS_SQL} AS "polledAddress"
               FROM "NetworkDevice" nd
               INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
               INNER JOIN "Project" p ON nd."projectId" = p."_id"
               CROSS JOIN LATERAL
                 (SELECT btrim(nd."hostname") !~ '^[0-9.]*$' AND strpos(nd."hostname", ':') = 0)
                 AS "host"("isName")
               WHERE nd."probeId" = $1
                 AND nd."deletedAt" IS NULL
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
                 AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))
                 AND (pr."isGlobalProbe" = true OR pr."projectId" = nd."projectId")
                 AND ("host"."isName"
                      OR btrim(nd."hostname") = ANY($3::text[])
                      OR strpos(nd."hostname", ':') > 0
                      OR nd."otherAddresses" LIKE ANY($4::text[])
                      OR strpos(nd."otherAddresses", ':') > 0)
               ORDER BY "host"."isName", nd."_id"
               LIMIT $5"#
        )))
        .bind(probe_id)
        .bind(active_statuses())
        .bind(sources)
        .bind(anywhere)
        .bind(MAX_DEVICES)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(AddressedDevice::of_row).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reports of a probe's replicas, and what the server of Node 18.8.0 made of them.
    const NODE_REPORTS: &str = include_str!("../../tests/fixtures/snmp_trap_receiver_reports.json");

    #[test]
    fn a_report_is_read_combined_and_split_as_node_did() -> Result<(), Box<dyn std::error::Error>> {
        let cases: Vec<Value> = serde_json::from_str(NODE_REPORTS)?;
        assert!(!cases.is_empty());
        for (number, case) in cases.iter().enumerate() {
            let read: Vec<Option<TrapReceiverReport>> = entries(&case["sent"])
                .map(TrapReceiverReport::read)
                .collect();
            assert_eq!(json!(read), case["read"], "{number}");
            let probe = TrapReceiverReport::merged(read.into_iter().flatten().collect());
            assert_eq!(json!(probe.shared()), case["shared"], "{number}");

            let devices: Vec<AddressedDevice> = entries(&case["devices"])
                .map(|device| {
                    let text = |key: &str| device[key].as_str().unwrap_or_default();
                    AddressedDevice {
                        id: text("id").parse().unwrap_or_default(),
                        project_id: text("projectId").parse().unwrap_or_default(),
                        hostname: canonicalize_ip_or_host(text("hostname")),
                        other_addresses: Some(text("otherAddresses").to_string()),
                        polled_address: None,
                    }
                })
                .collect();
            let devices_at = DevicesAt::new(&devices, &HashMap::new());
            let refusals: Vec<Refusal> = probe
                .refusals
                .iter()
                .map(|refusal| devices_at.named(refusal))
                .collect();
            assert_eq!(json!(refusals), case["whole"]["refusals"], "{number}");
            let users: Vec<Value> = entries(&case["users"]).cloned().collect();
            let shares = devices_at.shares(&probe.refusals, &user_names_of_projects(&users));
            assert_eq!(json!(shares), case["shares"], "{number}");
        }
        Ok(())
    }

    /// An IPv4 address that came as an IPv6 one is that of its device, which Node did not find.
    #[test]
    fn a_refused_trap_names_the_address_its_device_has() {
        let sent = json!({
            "sourceAddress": "::ffff:192.0.2.5", "reason": UNKNOWN_USER, "userName": "", "count": 1,
            "firstSeenAt": "2026-12-24T09:00:00.000Z", "lastSeenAt": "2026-12-24T10:00:00.000Z",
        });
        let address = Refusal::read(&sent).map(|refusal| refusal.source_address);
        assert_eq!(address.as_deref(), Some("192.0.2.5"));
    }

    /// The ports of the other receivers, which Node's probe did not report: also of a probe whose
    /// trap receiver is off, and of every replica.
    #[test]
    fn a_report_names_the_ports_that_are_not_open() {
        let closed = |receiver: &str, protocol: &str, port: u64, listen_error: &str| {
            json!({
                "receiver": receiver, "protocol": protocol, "port": port,
                "listenError": listen_error,
            })
        };
        let syslog = closed("syslog", "udp", 514, "EACCES");
        let flows = closed("flows", "udp", 2055, "EADDRINUSE");
        let one = json!({ "isEnabled": false, "refusals": [], "closedPorts": [
            syslog,
            closed("mail", "tcp", 25, "EACCES"),
            closed("syslog", "sctp", 514, "EACCES"),
            closed("syslog", "tcp", 0, "EACCES"),
            closed("syslog", "tcp", 514, "no"),
        ]});
        let other = json!({ "isEnabled": true, "refusals": [], "closedPorts": [
            closed("syslog", "udp", 514, "EADDRINUSE"),
            flows,
        ]});
        let reports = [&one, &other].map(TrapReceiverReport::read);
        assert_eq!(
            json!(reports[0]),
            json!({
                "isEnabled": false, "refusals": [], "closedPorts": [syslog],
            })
        );
        let probe = TrapReceiverReport::merged(reports.into_iter().flatten().collect());
        let expected = json!({
            "isEnabled": true, "refusals": [], "closedPorts": [syslog, flows],
        });
        assert_eq!(json!(probe), expected);
        assert_eq!(json!(probe.shared()), expected);
    }

    #[test]
    fn a_replica_is_known_by_the_id_it_gave_itself() {
        let long = "a".repeat(64);
        for (sent, id) in [
            (
                json!(" probe-7f9c.example_1 "),
                Some("probe-7f9c.example_1"),
            ),
            (json!(long), Some(long.as_str())),
            (json!(format!("{long}a")), None),
            (json!("a:b"), None),
            (json!("  "), None),
            (json!(7), None),
        ] {
            assert_eq!(replica_id(&sent), id, "{sent}");
        }
    }

    /// The report of a replica that is gone, or whose clock is wrong, does not count.
    #[test]
    fn a_report_of_another_replica_counts_for_two_minutes() {
        let now = 1_798_113_600_000_i64;
        let kept = |at: i64| {
            json!({ "at": at, "report": { "isEnabled": true, "refusals": [] } }).to_string()
        };
        assert!(read_replica(&kept(now - 120_000), now).is_some_and(|(_, one)| one.is_enabled));
        for gone in [
            kept(now - 120_001),
            kept(now + 120_001),
            "{".into(),
            "{}".into(),
        ] {
            assert_eq!(read_replica(&gone, now), None, "{gone}");
        }
    }
}
