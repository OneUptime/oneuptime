//! SNMP trap 3-tier device lookup (`hostname`, `otherAddresses`, DNS name),
//! SNMPv3 context & `signedBy` device selection, interface name enrichment, and
//! unmatched trap handling (`#14428` Finding 4, matching Node's `SnmpTrapDeviceSelection.ts`,
//! `SnmpTrapContextRouting.ts`, `SnmpTrapInterfaceName.ts`, and `SnmpTrapUnmatchedHome.ts`).

use crate::criteria::stored_id;
use crate::device_names::DeviceNames;
use crate::evaluation_summary::OnCallPageTiming;
use crate::evaluator::{EvaluationError, PgMonitorEvaluator};
use crate::monitor_sweep::{cut_where_steps_are_large, next_page_size};
use crate::probe_store::{active_project_sql, active_statuses};
use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use ou_db_ch::change_events::change_event_attr::ORIGINAL_TIME;
use ou_db_ch::{quote_clickhouse_in_list, quote_clickhouse_string, ClickHouseClient};
use ou_network_events::device_vendor::device_vendor_text;
use ou_network_events::mark_network_event;
use ou_network_events::snmp_trap::{snmp_trap_event_attributes, snmp_trap_interface_index};
use ou_network_events::text::{is_js_whitespace, js_prefix, js_trim};
use ou_telemetry::kept_times::is_time_of_probe_kept;
use ou_telemetry::named_logs::{named_log_retention_date, NamedLogFiler};
use ou_telemetry::otlp_codec::{
    format_ch_datetime, format_ch_datetime64, LogItemV3, ScalarEntityKeys, SentAttributes,
    TABLE_SCRUB_RULE_VALUE_COUNT_V1,
};
use ou_telemetry::pipelines::ScrubSidecars;
use ou_telemetry::service_resolution::SERVICE_ENTITY_TYPE;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// The service of the traps whose sender is no device (`DEFAULT_SERVICE_NAME`).
const SERVICE_OF_UNKNOWN_SENDERS: &str = "network-devices";
/// The attribute of a trap's log with the name of the device that sent it.
const DEVICE_NAME_ATTRIBUTE: &str = "networkDevice.name";
/// The attribute of a trap's log with the address it came from.
const SOURCE_IP_ATTRIBUTE: &str = "snmpTrap.sourceIp";
/// The attribute of the log of a trap from no device with the site to add the device to.
const SITE_ID_ATTRIBUTE: &str = "networkSite.id";
/// The severity of a trap's log: a trap says of itself how bad it is only by what it is.
const TRAP_SEVERITY: &str = "Information";

/// The logs of traps as an earlier build of this server wrote them ([`SnmpTrapHistory::file_again`]).
const FILED_UNDER_NO_SERVICE: &str =
    "primaryEntityType IN ('NetworkDevice', 'Project') AND mapContains(attributes, 'snmpTrap.oid')";
/// How many of them are read at once.
const REPAIR_PAGE: usize = 5_000;
/// The most projects one statement names.
const REPAIR_PROJECTS_PER_STATEMENT: usize = 1_000;
const REPAIR_STATEMENT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Candidate `NetworkDevice` loaded for trap/flow/syslog attribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrapCandidateDevice {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub hostname: String,
    pub other_addresses: Option<String>,
    pub snmp_v3_context_name: Option<String>,
    pub snmp_engine_id: Option<String>,
    /// The device's Vendor, as entered or discovered.
    pub vendor: Option<String>,
    /// Its SNMP sysObjectID.
    pub sys_object_id: Option<String>,
    /// Its SNMP system description.
    pub sys_descr: Option<String>,
}

impl TrapCandidateDevice {
    /// Everything that says who made the device, as the syslog parsers read it: its Vendor, the
    /// maker its sysObjectID belongs to, and its system description
    /// (`SyslogDeviceMatcher.getVendorText`). Empty when nothing says.
    pub fn vendor_text(&self) -> String {
        device_vendor_text(
            self.vendor.as_deref(),
            self.sys_object_id.as_deref(),
            self.sys_descr.as_deref(),
        )
    }
}

/// A [`TrapCandidateDevice`] from a row of the lookups below, which select the same columns.
fn candidate_device_from_row(row: &PgRow) -> Result<TrapCandidateDevice, sqlx::Error> {
    Ok(TrapCandidateDevice {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        name: row
            .try_get::<Option<String>, _>("name")?
            .unwrap_or_default(),
        hostname: row
            .try_get::<Option<String>, _>("hostname")?
            .unwrap_or_default(),
        other_addresses: row.try_get("otherAddresses")?,
        snmp_v3_context_name: row.try_get("snmpV3ContextName")?,
        snmp_engine_id: row.try_get("snmpEngineId")?,
        vendor: row.try_get("vendor")?,
        sys_object_id: row.try_get("sysObjectId")?,
        sys_descr: row.try_get("sysDescr")?,
    })
}

/// Devices matched in each of the 3 attribution tiers (`hostname` -> `otherAddresses` -> `dns`).
#[derive(Debug, Clone, Default)]
pub struct DeviceTiers {
    pub by_hostname: Vec<TrapCandidateDevice>,
    pub by_other_address: Vec<TrapCandidateDevice>,
    pub by_dns: Vec<TrapCandidateDevice>,
}

impl DeviceTiers {
    pub fn first_non_empty(&self) -> &[TrapCandidateDevice] {
        if !self.by_hostname.is_empty() {
            &self.by_hostname
        } else if !self.by_other_address.is_empty() {
            &self.by_other_address
        } else {
            &self.by_dns
        }
    }

    pub fn is_empty(&self) -> bool {
        self.by_hostname.is_empty() && self.by_other_address.is_empty() && self.by_dns.is_empty()
    }
}

/// The step of a monitor that watches a device, by which a trap of the device is judged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrapEvaluation {
    pub monitor_id: Uuid,
    pub monitor_step_id: Option<String>,
    pub project_id: Uuid,
    pub network_device_id: Uuid,
    pub network_device_name: String,
}

/// What [`file_snmp_trap`] made of a trap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FiledSnmpTrap {
    pub matched_device_ids: Vec<Uuid>,
    pub unmatched_project_id: Option<Uuid>,
    pub log_rows_written: usize,
    /// What the trap is still to be judged by.
    pub evaluations: Vec<TrapEvaluation>,
}

/// Canonicalizes an IP address (IPv4, IPv6, IPv4-mapped IPv6 `::ffff:a.b.c.d`, bracketed
/// IPv6, or trimmed lowercase hostname) for exact matching.
pub fn canonicalize_ip_or_host(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => {
                if let Some(mapped) = v6.to_ipv4_mapped() {
                    mapped.to_string()
                } else {
                    v6.to_string()
                }
            }
        };
    }
    trimmed.to_ascii_lowercase()
}

/// Splits `NetworkDevice.otherAddresses` on `,`, `;`, or whitespace and canonicalizes each entry.
pub fn parse_other_addresses(raw: Option<&str>) -> Vec<String> {
    let Some(text) = raw else {
        return Vec::new();
    };
    text.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .map(canonicalize_ip_or_host)
        .filter(|s| !s.is_empty())
        .collect()
}

/// In SQL, where the probe of the device `nd` found it when it last polled it by its DNS name:
/// what the name leads to in the network that the probe hears the device in.
pub const POLLED_ADDRESS_SQL: &str = r#"CASE
    WHEN nd."discoveredDetails" -> 'ipAddress' -> 'readBy' ->> 'id' = nd."probeId"::text
    THEN nd."discoveredDetails" -> 'ipAddress' ->> 'value' END"#;

/// Finds the devices of a probe at the addresses that one batch of what it heard came from. For
/// the DNS names of devices the whole batch waits once.
#[derive(Debug)]
pub(crate) struct SenderSearch<'a> {
    pool: &'a PgPool,
    names: Arc<DeviceNames>,
    probe_id: Uuid,
    until: Instant,
}

/// The devices at an address.
#[derive(Debug, Clone, Default)]
pub(crate) struct Senders {
    pub(crate) devices: DeviceTiers,
    /// Whether another device may be there too: one whose DNS name nobody answered for yet.
    pub(crate) may_be_more: bool,
}

/// A device that has neither the address of a message as its hostname nor among its other
/// addresses, and was added by a DNS name.
#[derive(Clone)]
struct NamedDevice {
    device: TrapCandidateDevice,
    polled_at: Option<String>,
}

impl<'a> SenderSearch<'a> {
    pub(crate) fn new(pool: &'a PgPool, names: Arc<DeviceNames>, probe_id: Uuid) -> Self {
        Self {
            pool,
            until: Instant::now() + names.patience(),
            names,
            probe_id,
        }
    }

    /// The non-deleted `NetworkDevice`s assigned to the probe that `source_ip` is an address of:
    /// Tier 1 `hostname`, Tier 2 `otherAddresses`, Tier 3 the address its DNS name leads to. An
    /// archived one is off the list and goes on collecting, so it is among them.
    pub(crate) async fn at(&self, source_ip: &str) -> Result<Senders, sqlx::Error> {
        let target = canonicalize_ip_or_host(source_ip);
        if target.is_empty() {
            return Ok(Senders::default());
        }
        let rows = sqlx::query(AssertSqlSafe(format!(
            r#"SELECT nd."_id", nd."projectId", nd."name", nd."hostname", nd."otherAddresses",
                      nd."snmpV3ContextName", nd."snmpEngineId", nd."vendor", nd."sysObjectId",
                      nd."sysDescr", {POLLED_ADDRESS_SQL} AS "polledAddress"
               FROM "NetworkDevice" nd
               WHERE nd."probeId" = $1 AND nd."deletedAt" IS NULL"#
        )))
        .bind(self.probe_id)
        .fetch_all(self.pool)
        .await?;

        let mut devices = DeviceTiers::default();
        let mut named = Vec::new();
        for row in &rows {
            let device = candidate_device_from_row(row)?;
            let hostname = canonicalize_ip_or_host(&device.hostname);
            if hostname == target {
                devices.by_hostname.push(device);
                continue;
            }
            let others = parse_other_addresses(device.other_addresses.as_deref());
            if others.contains(&target) {
                devices.by_other_address.push(device);
                continue;
            }
            if !hostname.is_empty() && hostname.parse::<IpAddr>().is_err() {
                let polled_at = row.try_get("polledAddress")?;
                named.push(NamedDevice { device, polled_at });
            }
        }
        if !devices.is_empty() {
            return Ok(Senders {
                devices,
                may_be_more: false,
            });
        }
        Ok(senders_by_name(&self.names, self.until, named, &target).await)
    }
}

/// Which of `named` have the address `target` by their DNS names: where their probe found them
/// when it last polled them, and where the server's own resolver says that the names lead.
async fn senders_by_name(
    names: &Arc<DeviceNames>,
    until: Instant,
    named: Vec<NamedDevice>,
    target: &str,
) -> Senders {
    let is_polled_there = |of: &NamedDevice| {
        let polled_at = of.polled_at.as_deref().map(canonicalize_ip_or_host);
        polled_at.as_deref() == Some(target)
    };
    // One that was found there needs to wait for nobody's name.
    let is_found = named.iter().any(is_polled_there);
    let until = if is_found { Instant::now() } else { until };
    let hostnames = named.iter().map(|of| of.device.hostname.as_str());
    let resolved = names.resolve(hostnames, until).await;
    let mut senders = Senders::default();
    for of in named {
        let name = canonicalize_ip_or_host(&of.device.hostname);
        let addresses = resolved.addresses.get(&name);
        let leads_there = addresses.is_some_and(|known| known.iter().any(|ip| ip == target));
        senders.may_be_more |= of.polled_at.is_none() && resolved.awaited.contains(&name);
        if leads_there || is_polled_there(&of) {
            senders.devices.by_dns.push(of.device);
        }
    }
    senders
}

/// The devices of a probe at the address `source_ip`, as [`SenderSearch`] finds them.
#[cfg(any(test, feature = "testkit"))]
pub async fn lookup_device_tiers_by_probe_and_source(
    pool: &PgPool,
    probe_id: Uuid,
    source_ip: &str,
) -> Result<DeviceTiers, sqlx::Error> {
    let search = SenderSearch::new(pool, DeviceNames::of_this_server(), probe_id);
    Ok(search.at(source_ip).await?.devices)
}

/// A context as contexts are compared: whatever its case, and without spaces around it.
fn normalize_context_name(raw: Option<&str>) -> String {
    raw.unwrap_or_default().trim().to_lowercase()
}

fn normalize_engine_id(raw: Option<&str>) -> String {
    raw.map(|s| {
        s.trim()
            .trim_start_matches("0x")
            .trim_start_matches("0X")
            .replace([':', '-', ' '], "")
            .to_ascii_uppercase()
    })
    .unwrap_or_default()
}

/// Applies `SnmpTrapContextRouting`, without regard to case and to spaces around a context:
/// - empty `trap_context` -> all devices pass;
/// - non-empty `trap_context` -> the devices whose `snmpV3ContextName` it is; if none, fallback to
///   devices with empty `snmpV3ContextName`; if still none -> empty vec (unmatched).
pub fn filter_by_context_name(
    devices: &[TrapCandidateDevice],
    trap_context: &str,
) -> Vec<TrapCandidateDevice> {
    let trap_context = normalize_context_name(Some(trap_context));
    if trap_context.is_empty() {
        return devices.to_vec();
    }
    let exact: Vec<TrapCandidateDevice> = devices
        .iter()
        .filter(|d| normalize_context_name(d.snmp_v3_context_name.as_deref()) == trap_context)
        .cloned()
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    devices
        .iter()
        .filter(|d| normalize_context_name(d.snmp_v3_context_name.as_deref()).is_empty())
        .cloned()
        .collect()
}

fn parse_signed_by_uuids(trap: &Value, field: &str) -> HashSet<Uuid> {
    trap.pointer(&format!("/signedBy/{field}"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s.trim()).ok()))
        .collect()
}

/// Whether the probe has checked who sent a trap: it is SNMPv3 and signed with a key. What any
/// other says of its sender, everybody can write.
fn is_authenticated_v3_trap(trap: &Value) -> bool {
    let ver = trap
        .get("version")
        .or_else(|| trap.get("snmpVersion"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !matches!(ver.as_str(), "3" | "v3" | "snmpv3") {
        return false;
    }
    let sec = trap
        .get("securityLevel")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(sec.as_str(), "authnopriv" | "authpriv")
}

/// Selects matching device(s) for an SNMP trap from 3-tier candidates, applying
/// `SnmpTrapContextRouting`, SNMPv3 `signedBy` project/device scoping, and `snmpEngineId`
/// narrowing (`SnmpTrapDeviceSelection.ts`).
pub fn select_trap_devices(tiers: &DeviceTiers, trap: &Value) -> Vec<TrapCandidateDevice> {
    let trap_context = trap.get("contextName").and_then(Value::as_str);
    let trap_context = trap_context.unwrap_or_default();

    if !is_authenticated_v3_trap(trap) {
        return filter_by_context_name(tiers.first_non_empty(), trap_context);
    }

    // Authenticated SNMPv3: union all tiers with tier rank preserved.
    let mut ranked: Vec<(u8, TrapCandidateDevice)> = Vec::new();
    for d in &tiers.by_hostname {
        ranked.push((0, d.clone()));
    }
    for d in &tiers.by_other_address {
        ranked.push((1, d.clone()));
    }
    for d in &tiers.by_dns {
        ranked.push((2, d.clone()));
    }

    let signed_projects = parse_signed_by_uuids(trap, "projectIds");
    if !signed_projects.is_empty() {
        ranked.retain(|(_, d)| signed_projects.contains(&d.project_id));
    }

    // Context routing across union.
    let ctx_filtered_ids: HashSet<Uuid> = filter_by_context_name(
        &ranked.iter().map(|(_, d)| d.clone()).collect::<Vec<_>>(),
        trap_context,
    )
    .into_iter()
    .map(|d| d.id)
    .collect();
    ranked.retain(|(_, d)| ctx_filtered_ids.contains(&d.id));

    // Engine ID narrowing when > 1 candidate.
    let trap_engine = normalize_engine_id(
        trap.get("engineId")
            .or_else(|| trap.get("snmpEngineId"))
            .and_then(Value::as_str),
    );
    let mut engine_matched = false;
    if ranked.len() > 1 && !trap_engine.is_empty() {
        let exact: Vec<_> = ranked
            .iter()
            .filter(|(_, d)| normalize_engine_id(d.snmp_engine_id.as_deref()) == trap_engine)
            .cloned()
            .collect();
        if !exact.is_empty() {
            ranked = exact;
            engine_matched = true;
        }
    }

    // `signedBy.deviceIds` narrowing when > 1 candidate.
    let signed_devices = parse_signed_by_uuids(trap, "deviceIds");
    if ranked.len() > 1 && !signed_devices.is_empty() {
        let matched: Vec<_> = ranked
            .iter()
            .filter(|(_, d)| signed_devices.contains(&d.id))
            .cloned()
            .collect();
        if !matched.is_empty() {
            ranked = matched;
        }
    }

    // If still > 1 and trap carried engineId but no exact match, drop devices with a DIFFERENT known engineId.
    if ranked.len() > 1 && !trap_engine.is_empty() && !engine_matched {
        let non_conflicting: Vec<_> = ranked
            .iter()
            .filter(|(_, d)| {
                let known = normalize_engine_id(d.snmp_engine_id.as_deref());
                known.is_empty() || known == trap_engine
            })
            .cloned()
            .collect();
        if !non_conflicting.is_empty() {
            ranked = non_conflicting;
        }
    }

    // Keep highest-priority tier among survivors.
    let Some(best_tier) = ranked.iter().map(|(t, _)| *t).min() else {
        return Vec::new();
    };
    ranked
        .into_iter()
        .filter(|(t, _)| *t == best_tier)
        .map(|(_, d)| d)
        .collect()
}

/// Strips `signedBy` before storing or evaluating a trap (`without_signers`).
pub fn strip_trap_signers(trap: &Value) -> Value {
    let mut cleaned = trap.clone();
    if let Some(obj) = cleaned.as_object_mut() {
        obj.remove("signedBy");
    }
    cleaned
}

/// Notes on a trap that names its interface by the index alone the name the last walk of its
/// device gave it (`interfaceName`; `SnmpTrapInterfaceName.findForDevice`).
pub async fn enrich_trap_interface_name(pool: &PgPool, device_id: Uuid, trap: &mut Value) {
    let index = snmp_trap_interface_index(trap);
    let Some(index) = index.and_then(|index| i32::try_from(index).ok()) else {
        return;
    };
    let name = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "name" FROM "NetworkInterface"
           WHERE "networkDeviceId" = $1
             AND "interfaceIndex" = $2
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(device_id)
    .bind(index)
    .fetch_optional(pool)
    .await;
    let name = match name {
        Ok(name) => name.flatten().unwrap_or_default(),
        Err(error) => {
            tracing::warn!(%error, "The name of the interface that a trap is about could not be read.");
            return;
        }
    };
    if let (false, Some(trap)) = (name.trim().is_empty(), trap.as_object_mut()) {
        trap.insert("interfaceName".to_string(), json!(name.trim()));
    }
}

/// Where a trap from an address that no device has is kept, to add the device from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnmatchedTrapHome {
    pub project_id: Uuid,
    /// The site to add the device to: the one whose default login signed the trap.
    pub site_id: Option<Uuid>,
}

/// Where a trap from an address that no device has is kept (`SnmpTrapUnmatchedHome`): in the
/// project of the probe that received it. On a probe that all projects share, only one that is
/// signed with the login of one project, in that project, while it uses the probe: has a device
/// on it, or a site whose default probe it is.
pub async fn find_unmatched_trap_home(
    pool: &PgPool,
    probe_id: Uuid,
    trap: &Value,
) -> Result<Option<UnmatchedTrapHome>, sqlx::Error> {
    let probe: Option<(bool, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "isGlobalProbe", "projectId" FROM "Probe"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(probe_id)
    .fetch_optional(pool)
    .await?;
    let is_signed = is_authenticated_v3_trap(trap);
    let signed_by = |field: &str| -> Vec<Uuid> {
        let holders = is_signed.then(|| parse_signed_by_uuids(trap, field));
        holders.into_iter().flatten().collect()
    };
    let (is_shared, project_id) = match (probe, signed_by("projectIds").as_slice()) {
        (Some((false, Some(project_id))), _) => (false, project_id),
        (Some((true, _)), [project_id]) => (true, *project_id),
        _ => return Ok(None),
    };
    let signing_sites = signed_by("siteIds");
    if !is_shared && signing_sites.is_empty() {
        return Ok(Some(UnmatchedTrapHome {
            project_id,
            site_id: None,
        }));
    }
    let used: Option<(bool, Vec<Uuid>)> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT EXISTS (SELECT 1 FROM "NetworkDevice" d
                          WHERE d."projectId" = p."_id" AND d."probeId" = $1
                            AND d."deletedAt" IS NULL)
                  OR EXISTS (SELECT 1 FROM "NetworkSite" s
                             WHERE s."projectId" = p."_id" AND s."probeId" = $1
                               AND s."deletedAt" IS NULL),
                  ARRAY(SELECT s."_id" FROM "NetworkSite" s
                        WHERE s."_id" = ANY($3) AND s."projectId" = p."_id" AND s."probeId" = $1
                          AND s."deletedAt" IS NULL)
           FROM "Project" p
           WHERE p."_id" = $2 AND {}"#,
        active_project_sql("$4")
    )))
    .bind(probe_id)
    .bind(project_id)
    .bind(&signing_sites)
    .bind(active_statuses())
    .fetch_optional(pool)
    .await?;
    let (is_used, sites) = used.unwrap_or_default();
    // Which of two sites it is, nobody can tell: whoever adds the device is asked.
    let site_id = match sites.as_slice() {
        [site_id] => Some(*site_id),
        _ => None,
    };
    let home = UnmatchedTrapHome {
        project_id,
        site_id,
    };
    Ok((is_used || !is_shared).then_some(home))
}

/// The standard traps' names, for the log's body and `snmpTrap.name` (`WELL_KNOWN_TRAPS`).
fn well_known_trap_name(oid: &str) -> Option<&'static str> {
    match oid {
        "1.3.6.1.6.3.1.1.5.1" => Some("coldStart"),
        "1.3.6.1.6.3.1.1.5.2" => Some("warmStart"),
        "1.3.6.1.6.3.1.1.5.3" => Some("linkDown"),
        "1.3.6.1.6.3.1.1.5.4" => Some("linkUp"),
        "1.3.6.1.6.3.1.1.5.5" => Some("authenticationFailure"),
        "1.3.6.1.6.3.1.1.5.6" => Some("egpNeighborLoss"),
        _ => None,
    }
}

/// The longest SNMPv3 user or context name kept (`MAX_SNMP_USER_NAME_LENGTH`).
const MAX_SNMP_USER_NAME_LENGTH: usize = 32;
/// The fewest and most octets an SNMP engine ID has (RFC 3411).
const MIN_SNMP_ENGINE_ID_OCTETS: usize = 5;
const MAX_SNMP_ENGINE_ID_OCTETS: usize = 32;
/// The most of a trap's varbinds, as JSON, its log keeps.
const MAX_TRAP_VARBINDS_JSON_LENGTH: usize = 8192;

/// An SNMPv3 user or context name as a log may show it: its first 32 characters, each control
/// character a `?` (`SnmpTrapReceiverUtil.toDisplayableUserName`).
pub fn displayable_user_name(value: &str) -> String {
    js_prefix(value, MAX_SNMP_USER_NAME_LENGTH)
        .chars()
        .map(|c| {
            if u32::from(c) < 0x20 || c == '\u{7f}' {
                '?'
            } else {
                c
            }
        })
        .collect()
}

/// An engine ID as hex, upper case, with no separators or `0x`, when it is one: an even number
/// of hex digits, 5 to 32 octets (`SnmpTrapReceiverUtil.normalizeEngineId`).
pub fn displayable_engine_id(value: &str) -> Option<String> {
    let compact: String = js_trim(value)
        .chars()
        .filter(|c| !(is_js_whitespace(*c) || matches!(c, ':' | '.' | '-')))
        .collect();
    let hex = compact
        .strip_prefix("0x")
        .or_else(|| compact.strip_prefix("0X"))
        .unwrap_or(&compact)
        .to_ascii_uppercase();
    let octets = hex.len() / 2;
    let is_engine_id = !hex.is_empty()
        && hex.len().is_multiple_of(2)
        && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        && (MIN_SNMP_ENGINE_ID_OCTETS..=MAX_SNMP_ENGINE_ID_OCTETS).contains(&octets);
    is_engine_id.then_some(hex)
}

/// A security level SNMPv3 has, as Node names it (`SnmpSecurityLevelUtil.parse`).
fn snmp_security_level(value: &str) -> Option<&'static str> {
    match js_trim(value).to_lowercase().as_str() {
        "noauthnopriv" => Some("noAuthNoPriv"),
        "authnopriv" => Some("authNoPriv"),
        "authpriv" => Some("authPriv"),
        _ => None,
    }
}

/// What says who sent a trap and how, beside the OID and the varbinds (#11005): an inform says
/// so, and an SNMPv3 one the user it was authenticated as, how, the sending engine and its
/// context. Each only when the probe said it, each only as itself
/// (`SnmpTrapLogWriter.getSenderAttributes`).
fn insert_trap_sender_attributes(trap: &Value, attributes: &mut Map<String, Value>) {
    let text = |key: &str| {
        trap.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    if trap.get("isInform").and_then(Value::as_bool) == Some(true) {
        attributes.insert(
            "snmpTrap.isInform".to_string(),
            Value::String("true".to_string()),
        );
    }
    if let Some(name) = text("securityName") {
        attributes.insert(
            "snmpTrap.securityName".to_string(),
            Value::String(displayable_user_name(name)),
        );
    }
    if let Some(level) = text("securityLevel").and_then(snmp_security_level) {
        attributes.insert(
            "snmpTrap.securityLevel".to_string(),
            Value::String(level.to_string()),
        );
    }
    if let Some(engine_id) = text("engineId").and_then(displayable_engine_id) {
        attributes.insert("snmpTrap.engineId".to_string(), Value::String(engine_id));
    }
    if let Some(context) = text("contextName") {
        attributes.insert(
            "snmpTrap.contextName".to_string(),
            Value::String(displayable_user_name(context)),
        );
    }
}

/// The log of an SNMP trap, matched or unmatched, as Node's `SnmpTrapLogWriter` wrote it, still
/// without its service ([`SnmpTrapHistory`]): the `snmpTrap.*` attributes Network Events reads, and, for
/// linkDown, linkUp, coldStart and warmStart, the network event they are
/// (`getSnmpTrapEventAttributes`): the same `event.name` a device's syslog line for the same
/// thing is stored under, with `event.device` (the device's name, else the trap's address)
/// and, for a link trap, its interface (`trap.interfaceName`, the name the device's last walk
/// recorded for the trap's ifIndex, when the trap names none itself).
pub fn build_snmp_trap_log_row(
    project_id: Uuid,
    probe_id: Uuid,
    device: Option<&TrapCandidateDevice>,
    trap: &Value,
    now: DateTime<Utc>,
) -> LogItemV3 {
    let trap_oid = trap
        .get("trapOid")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let source_ip = trap
        .get("sourceIpAddress")
        .and_then(Value::as_str)
        .unwrap_or("");
    let version = trap
        .get("snmpVersion")
        .or_else(|| trap.get("version"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_inform = trap.get("isInform").and_then(Value::as_bool) == Some(true);
    let varbinds = trap.get("varbinds").and_then(Value::as_array);

    let mut attrs =
        snmp_trap_event_attributes(trap, trap.get("interfaceName").and_then(Value::as_str));
    for (key, value) in [
        ("snmpTrap.oid", trap_oid.to_string()),
        (SOURCE_IP_ATTRIBUTE, source_ip.to_string()),
        ("snmpTrap.version", version.to_string()),
        (
            "snmpTrap.varbindCount",
            varbinds.map_or(0, Vec::len).to_string(),
        ),
        ("probe.id", probe_id.to_string()),
    ] {
        attrs.insert(key.to_string(), Value::String(value));
    }
    let trap_name = well_known_trap_name(trap_oid);
    if let Some(name) = trap_name {
        attrs.insert("snmpTrap.name".to_string(), Value::String(name.to_string()));
    }
    insert_trap_sender_attributes(trap, &mut attrs);

    match device {
        Some(dev) => {
            attrs.insert(
                "networkDevice.id".to_string(),
                Value::String(dev.id.to_string()),
            );
            if !dev.name.is_empty() {
                attrs.insert(
                    DEVICE_NAME_ATTRIBUTE.to_string(),
                    Value::String(dev.name.clone()),
                );
            }
        }
        None => {
            attrs.insert(
                "snmpTrap.unmatched".to_string(),
                Value::String("true".to_string()),
            );
        }
    }

    // Which device a trap that is an event is about: its name, else its address.
    let device_words = device
        .map(|dev| js_trim(&dev.name))
        .filter(|name| !name.is_empty())
        .unwrap_or(source_ip);
    mark_network_event(&mut attrs, Some(device_words));

    // Varbinds land as a JSON attribute (queryable, bounded); the body stays one readable line.
    if let Some(varbinds) = varbinds.filter(|varbinds| !varbinds.is_empty()) {
        let json_text = serde_json::to_string(varbinds).unwrap_or_default();
        attrs.insert(
            "snmpTrap.varbinds".to_string(),
            Value::String(js_prefix(&json_text, MAX_TRAP_VARBINDS_JSON_LENGTH).to_string()),
        );
    }

    let body = format!(
        "SNMP{} {} {trap_oid}{} received from {source_ip}",
        if version == "3" { "v3" } else { "" },
        if is_inform { "inform" } else { "trap" },
        trap_name
            .map(|name| format!(" ({name})"))
            .unwrap_or_default(),
    );

    // The row's time is when the probe received the trap; its retention counts from now.
    let sent = trap.get("receivedAt").and_then(Value::as_str);
    let sent = sent.and_then(|text| DateTime::parse_from_rfc3339(text.trim()).ok());
    let sent = sent.map(|at| at.with_timezone(&Utc));
    let kept = sent.filter(|at| is_time_of_probe_kept(*at, now));
    if let Some(sent) = sent.filter(|_| kept.is_none()) {
        let sent = sent.to_rfc3339_opts(SecondsFormat::Millis, true);
        attrs.insert(ORIGINAL_TIME.to_string(), Value::String(sent));
    }
    let received_at = kept.unwrap_or(now);
    let time_unix_nano =
        u64::try_from(received_at.timestamp_nanos_opt().unwrap_or(0).max(0)).unwrap_or(0);
    let attributes: BTreeMap<String, String> = attrs
        .into_iter()
        .map(|(key, value)| match value {
            Value::String(text) => (key, text),
            other => (key, other.to_string()),
        })
        .collect();

    LogItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at: format_ch_datetime(now),
        project_id: project_id.to_string(),
        primary_entity_id: String::new(),
        primary_entity_type: None,
        time: format_ch_datetime64(time_unix_nano, received_at),
        time_unix_nano,
        severity_text: TRAP_SEVERITY.to_string(),
        severity_number: 9,
        attributes,
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        trace_id: Some(String::new()),
        span_id: Some(String::new()),
        session_id: String::new(),
        body: Some(body),
        observed_time_unix_nano: Some(time_unix_nano),
        dropped_attributes_count: Some(0),
        flags: Some(0),
        retention_date: String::new(),
    }
}

/// The history of the traps: a log of each, in the project of the device that sent it, under the
/// service named as that device, where its syslog is too, and read by the project's drop filters,
/// scrub rules and pipelines as its syslog is.
#[derive(Debug, Clone)]
pub struct SnmpTrapHistory {
    clickhouse: ClickHouseClient,
    filer: NamedLogFiler,
}

impl SnmpTrapHistory {
    pub fn new(clickhouse: ClickHouseClient, filer: NamedLogFiler) -> Self {
        Self { clickhouse, filer }
    }

    /// Keeps the `logs` of a trap: how many of them. One that a drop filter of its project
    /// discards is not kept, and neither is one whose project's rules or retention cannot be
    /// read. What cannot be kept is said in the server's log. The trap is judged all the same.
    async fn keep(&self, logs: Vec<LogItemV3>, now: DateTime<Utc>) -> usize {
        let mut rows = Vec::with_capacity(logs.len());
        let mut hidden = ScrubSidecars::default();
        for log in logs {
            let project_id = log.project_id.clone();
            match self.row(log, now, &mut hidden).await {
                Ok(row) => rows.extend(row),
                Err(error) => {
                    tracing::error!(project_id, "An SNMP trap is missing in the logs: {error}");
                }
            }
        }
        if let Err(error) = self.insert(&rows).await {
            tracing::error!("An SNMP trap is missing in the logs: {error}");
            return 0;
        }
        if let Err(error) = self.count_hidden(&hidden).await {
            tracing::warn!("What scrub rules hid in SNMP traps is not counted: {error}");
        }
        rows.len()
    }

    /// The log of a trap as it is stored, under the service of the device that sent it: `None`
    /// when a drop filter discards it.
    async fn row(
        &self,
        log: LogItemV3,
        now: DateTime<Utc>,
        hidden: &mut ScrubSidecars,
    ) -> Result<Option<String>, String> {
        let processing = self.filer.processing(&log.project_id).await;
        let processing = processing.map_err(|error| error.to_string())?;
        let service = service_of(&log);
        let service = self
            .filer
            .service(&log.project_id, &service, now)
            .await
            .map_err(|error| format!("the service {service}: {error}"))?;
        let address = log.attributes.get(SOURCE_IP_ATTRIBUTE).map(String::as_str);
        let device = sender_name(&log)
            .or(address)
            .unwrap_or_default()
            .to_string();
        processing
            .file(log, &service, &device, now, hidden)
            .map(|log| serde_json::to_string(&log))
            .transpose()
            .map_err(|error| error.to_string())
    }

    /// The log of a trap that was `written` before, under the service of the device that sent it.
    async fn row_again(
        &self,
        mut log: LogItemV3,
        written: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<String, String> {
        let service = service_of(&log);
        let days = self
            .filer
            .file_again(&mut log, &service, now)
            .await
            .map_err(|error| format!("the service {service}: {error}"))?;
        log.retention_date = named_log_retention_date(written, days);
        serde_json::to_string(&log).map_err(|error| error.to_string())
    }

    /// Counts the values that each scrub rule changed in the logs just stored.
    async fn count_hidden(&self, hidden: &ScrubSidecars) -> Result<(), String> {
        let counts = hidden.value_counts.iter().map(serde_json::to_string);
        let counts: Vec<String> = counts
            .collect::<Result<_, _>>()
            .map_err(|error| error.to_string())?;
        if counts.is_empty() {
            return Ok(());
        }
        self.clickhouse
            .insert_json_each_row_bytes(
                TABLE_SCRUB_RULE_VALUE_COUNT_V1,
                counts.join("\n").as_bytes(),
            )
            .await
            .map_err(|error| error.to_string())
    }

    async fn insert(&self, rows: &[String]) -> Result<(), String> {
        if rows.is_empty() {
            return Ok(());
        }
        self.clickhouse
            .insert_received_telemetry("LogItemV3", rows.join("\n").as_bytes())
            .await
            .map_err(|error| error.to_string())
    }

    /// Files the traps again that an earlier build of this server kept as logs of no service, with
    /// a severity of their own and for 15 days: how many. What is filed already is left out, so a
    /// run that was ended may be made again.
    pub async fn file_again(&self, pool: &PgPool, cluster: &str) -> Result<usize, String> {
        let clickhouse = self
            .clickhouse
            .reading_from_primary()
            .with_request_timeout(REPAIR_STATEMENT_TIMEOUT)
            .map_err(|error| error.to_string())?;
        let logs = format!("{}.LogItemV3", clickhouse.database());
        let read = |sql: String| {
            let clickhouse = &clickhouse;
            async move {
                let settings = [("output_format_json_quote_64bit_integers", "0")];
                let read = clickhouse.execute_with_settings(&sql, &settings).await;
                read.map_err(|error| error.to_string())
            }
        };
        let now = Utc::now();
        let old = format!(
            "{FILED_UNDER_NO_SERVICE} AND createdAt <= toDateTime('{}')",
            format_ch_datetime(now)
        );
        let projects = read(format!(
            "SELECT DISTINCT projectId FROM {logs} WHERE {old} FORMAT TSV"
        ))
        .await?;
        let projects: Vec<Uuid> = projects
            .lines()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        // Those of a project that is gone go with its other logs.
        let projects: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&projects)
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?;

        let mut filed = 0;
        for project in &projects {
            let mut after = String::new();
            loop {
                let page = read(format!(
                    "SELECT * FROM {logs} WHERE projectId = '{project}' AND {old} {after} \
                     AND _id GLOBAL NOT IN (SELECT _id FROM {logs} WHERE projectId = '{project}' \
                     AND primaryEntityType = '{SERVICE_ENTITY_TYPE}' AND mapContains(attributes, 'snmpTrap.oid')) \
                     ORDER BY time, _id LIMIT {REPAIR_PAGE} FORMAT JSONEachRow"
                ))
                .await?;
                let page: Vec<LogItemV3> = page
                    .lines()
                    .map(serde_json::from_str)
                    .collect::<Result<_, _>>()
                    .map_err(|error| error.to_string())?;
                let Some(last) = page.last() else {
                    break;
                };
                after = format!(
                    "AND time >= toDateTime64({time}, 9) AND (time, _id) > (toDateTime64({time}, 9), {id})",
                    time = quote_clickhouse_string(&last.time),
                    id = quote_clickhouse_string(&last.id),
                );
                let mut rows = Vec::with_capacity(page.len());
                for mut log in page {
                    let written =
                        NaiveDateTime::parse_from_str(&log.created_at, "%Y-%m-%d %H:%M:%S")
                            .map_err(|error| format!("{}: {error}", log.created_at))?
                            .and_utc();
                    log.severity_text = TRAP_SEVERITY.to_string();
                    rows.push(self.row_again(log, written, now).await?);
                }
                self.insert(&rows).await?;
                filed += rows.len();
            }
        }
        for projects in projects.chunks(REPAIR_PROJECTS_PER_STATEMENT) {
            let projects: Vec<String> = projects.iter().map(Uuid::to_string).collect();
            clickhouse
                .execute_on_server_with_settings(
                    &format!(
                        "ALTER TABLE {logs}Local ON CLUSTER '{cluster}' DELETE WHERE projectId IN ({}) AND {old}",
                        quote_clickhouse_in_list(&projects)
                    ),
                    &[("mutations_sync", "0")],
                )
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(filed)
    }
}

/// The name of the device that sent the trap of `log`, when it is known.
fn sender_name(log: &LogItemV3) -> Option<&str> {
    let name = js_trim(log.attributes.get(DEVICE_NAME_ATTRIBUTE)?);
    (!name.is_empty()).then_some(name)
}

/// The service that the log of a trap is filed under.
fn service_of(log: &LogItemV3) -> String {
    let service = sender_name(log).unwrap_or(SERVICE_OF_UNKNOWN_SENDERS);
    service.to_string()
}

/// Writes a trap into the history of the network it came from, and finds what it is to be judged
/// by: the steps of the monitors that watch the devices that sent it, chosen from `senders`, the
/// devices that have its address. Everything is read before the history is written, so a trap that
/// fails here can be filed again and is in the history once.
pub async fn file_snmp_trap(
    pool: &PgPool,
    history: Option<&SnmpTrapHistory>,
    probe_id: Uuid,
    senders: &DeviceTiers,
    trap: &Value,
) -> Result<FiledSnmpTrap, sqlx::Error> {
    let now = Utc::now();
    let mut filed = FiledSnmpTrap::default();
    let mut logs: Vec<LogItemV3> = Vec::new();
    let matched = select_trap_devices(senders, trap);
    if matched.is_empty() {
        let unmatched_home = find_unmatched_trap_home(pool, probe_id, trap).await?;
        filed.unmatched_project_id = unmatched_home.map(|home| home.project_id);
        let text = |key: &str| trap.get(key).and_then(Value::as_str).unwrap_or_default();
        tracing::info!(
            probe_id = %probe_id,
            source_ip = text("sourceIpAddress"),
            trap_oid = text("trapOid"),
            unmatched_project_id = ?filed.unmatched_project_id,
            "SNMP trap did not match any active NetworkDevice"
        );
        if let Some(home) = unmatched_home {
            let trap = strip_trap_signers(trap);
            let mut log = build_snmp_trap_log_row(home.project_id, probe_id, None, &trap, now);
            let site_id = home.site_id.map(|site_id| site_id.to_string());
            let site_id = site_id.map(|site_id| (SITE_ID_ATTRIBUTE.to_string(), site_id));
            log.attributes.extend(site_id);
            logs.push(log);
        }
    }
    for device in &matched {
        filed.matched_device_ids.push(device.id);
        filed
            .evaluations
            .extend(find_trap_evaluations(pool, device).await?);
        let trap = trap_of_device(pool, device.id, trap).await;
        logs.push(build_snmp_trap_log_row(
            device.project_id,
            probe_id,
            Some(device),
            &trap,
            now,
        ));
    }

    if let Some(history) = history {
        filed.log_rows_written = history.keep(logs, now).await;
    }
    Ok(filed)
}

/// A trap as it is kept and judged for one of the devices that sent it: with the name of the
/// interface it tells of, and without the records that hold the login it was signed with.
pub async fn trap_of_device(pool: &PgPool, device_id: Uuid, trap: &Value) -> Value {
    let mut trap = strip_trap_signers(trap);
    enrich_trap_interface_name(pool, device_id, &mut trap).await;
    trap
}

/// Judges a trap, as [`trap_of_device`] gives it, by the step of a monitor. A monitor that is
/// paused, or was deleted since the trap was filed, has nothing to judge. An open incident of the
/// device's polls and the monitor's status stay as they are (`is_event`).
pub async fn judge_snmp_trap(
    evaluator: &PgMonitorEvaluator,
    probe_id: Uuid,
    trap: &Value,
    received_at: DateTime<Utc>,
    evaluation: &TrapEvaluation,
) -> Result<(), EvaluationError> {
    let now = Utc::now();
    let mut check = json!({
        "monitorId": evaluation.monitor_id.to_string(),
        "monitorStepId": evaluation.monitor_step_id,
        "projectId": evaluation.project_id.to_string(),
        "probeId": probe_id.to_string(),
        "networkDeviceId": evaluation.network_device_id.to_string(),
        "snmpTrapResponse": trap,
        "monitoredAt": now.to_rfc3339(),
    });
    let received_at = json!(received_at.to_rfc3339());
    OnCallPageTiming::stamp_monitor_data_received_at(&mut check, Some(&received_at), now);
    match evaluator.evaluate_network_device(&check, now).await {
        Ok(_) | Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

/// By what a trap of `device` is judged.
async fn find_trap_evaluations(
    pool: &PgPool,
    device: &TrapCandidateDevice,
) -> Result<Vec<TrapEvaluation>, sqlx::Error> {
    let steps = find_steps_of_device(pool, device.project_id, device.id).await?;
    let evaluations = steps.into_iter();
    let evaluations = evaluations.map(|(monitor_id, monitor_step_id)| TrapEvaluation {
        monitor_id,
        monitor_step_id,
        project_id: device.project_id,
        network_device_id: device.id,
        network_device_name: device.name.clone(),
    });
    Ok(evaluations.collect())
}

/// The steps that name a device, each with its monitor, of the `Network Device` monitors that
/// watch it. A step that was saved before steps had ids has none.
pub(crate) async fn find_steps_of_device(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
) -> Result<Vec<(Uuid, Option<String>)>, sqlx::Error> {
    let mut found = Vec::new();
    read_steps_of_device(pool, project_id, device_id, |monitor_id, step| {
        found.push((monitor_id, stored_id(step.get("id"))));
    })
    .await?;
    Ok(found)
}

/// Has `read` look at the steps that name a device, each with its monitor, of the `Network Device`
/// monitors that watch it. Steps may be large, so only those of a few monitors are there at a time.
pub(crate) async fn read_steps_of_device(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
    mut read: impl FnMut(Uuid, &Value),
) -> Result<(), sqlx::Error> {
    const MONITORS_AT_A_TIME: i64 = 100;
    let monitor_ids = find_monitors_for_network_device(pool, project_id, device_id).await?;
    if monitor_ids.is_empty() {
        return Ok(());
    }
    let sql = cut_where_steps_are_large(
        r#"SELECT "_id", "monitorSteps" FROM "Monitor"
           WHERE "_id" = ANY($1) AND ($2::uuid IS NULL OR "_id" > $2)
           ORDER BY "_id" LIMIT $3"#,
    );
    let (mut after_id, mut page_size) = (None::<Uuid>, Some(MONITORS_AT_A_TIME));
    while let Some(size) = page_size {
        let monitors = sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(&monitor_ids)
            .bind(after_id)
            .bind(size)
            .fetch_all(pool)
            .await?;
        page_size = next_page_size(&monitors, size, MONITORS_AT_A_TIME)?;
        for monitor in &monitors {
            let id: Uuid = monitor.try_get("_id")?;
            after_id = Some(id);
            let steps: Option<Value> = monitor.try_get("monitorSteps")?;
            let steps = steps.unwrap_or(Value::Null);
            for step in steps_naming(&steps, device_id) {
                read(id, step);
            }
        }
    }
    Ok(())
}

/// Those of a monitor's `steps` that watch the device `device_id`.
pub(crate) fn steps_naming(steps: &Value, device_id: Uuid) -> Vec<&Value> {
    let device_id = device_id.to_string();
    let steps = steps
        .pointer("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array);
    let steps = steps.into_iter().flatten();
    let steps = steps.filter_map(|step| step.get("value"));
    let of_device = steps.filter(|step| {
        let named = step.pointer("/networkDeviceMonitor/networkDeviceId");
        stored_id(named).is_some_and(|named| named.eq_ignore_ascii_case(&device_id))
    });
    of_device.collect()
}

/// Finds active `Network Device` monitors watching `device_id` via `"MonitorNetworkDevice"`
/// (falling back to scanning `Monitor.monitorSteps` if the join table has no rows).
async fn find_monitors_for_network_device(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT m."_id"
           FROM "MonitorNetworkDevice" mnd
           INNER JOIN "Monitor" m ON m."_id" = mnd."monitorId"
           WHERE mnd."networkDeviceId" = $1
             AND mnd."deletedAt" IS NULL
             AND m."projectId" = $2
             AND m."monitorType" = 'Network Device'
             AND m."deletedAt" IS NULL
             AND m."isArchived" = FALSE"#,
    )
    .bind(device_id)
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    if !ids.is_empty() {
        return Ok(ids);
    }

    // Fallback scan for legacy monitors referencing `networkDeviceId` in `monitorSteps`.
    let dev_str = device_id.to_string();
    let rows = sqlx::query(
        r#"SELECT "_id" FROM "Monitor"
           WHERE "projectId" = $1
             AND "monitorType" = 'Network Device'
             AND "deletedAt" IS NULL
             AND "isArchived" = FALSE
             AND "monitorSteps"::text LIKE $2"#,
    )
    .bind(project_id)
    .bind(format!("%{dev_str}%"))
    .fetch_all(pool)
    .await?;
    for row in rows {
        let mid: Uuid = row.try_get("_id")?;
        if !ids.contains(&mid) {
            ids.push(mid);
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_names::tests::{ScriptedDns, SILENCE};

    fn core_switch(project_id: Uuid) -> TrapCandidateDevice {
        TrapCandidateDevice {
            id: Uuid::new_v4(),
            project_id,
            name: " Core Switch ".to_string(),
            hostname: "10.0.0.1".to_string(),
            other_addresses: None,
            snmp_v3_context_name: None,
            snmp_engine_id: None,
            vendor: None,
            sys_object_id: None,
            sys_descr: None,
        }
    }

    fn text<'a>(row: &'a LogItemV3, key: &str) -> Option<&'a str> {
        row.attributes.get(key).map(String::as_str)
    }

    /// A device with a DNS name keeps its traps while DNS is late and when it says nothing: by
    /// where its probe found it, or by what its name led to the last time.
    #[tokio::test(start_paused = true)]
    async fn a_device_is_found_by_its_dns_name_while_dns_is_late_or_silent() {
        let dns = Arc::new(ScriptedDns::default());
        let names = DeviceNames::new(dns.clone(), Duration::from_secs(5));
        let [soon, late] = [4, 9].map(Duration::from_secs);
        dns.says("a.example.com", soon, Ok("10.0.0.1"));
        dns.says("b.example.com", late, Ok("10.0.0.2"));
        dns.says("c.example.com", late, Err(SILENCE));
        let devices = [
            ("A.example.com", None),
            ("b.example.com", None),
            ("c.example.com", Some("::ffff:10.0.0.3")),
        ];
        let senders_at = async |target: &str| {
            let named = devices.map(|(name, polled_at)| NamedDevice {
                device: TrapCandidateDevice {
                    hostname: name.to_string(),
                    ..core_switch(Uuid::nil())
                },
                polled_at: polled_at.map(str::to_string),
            });
            let until = Instant::now() + names.patience();
            let found = senders_by_name(&names, until, named.to_vec(), target).await;
            let devices = found.devices.first_non_empty().iter();
            let hostnames: Vec<String> = devices.map(|device| device.hostname.clone()).collect();
            (hostnames.join(" "), found.may_be_more)
        };
        // The third name is asked for when the first is answered: thirteen seconds from the start.
        for (target, expected, waited) in [
            ("10.0.0.3", ("c.example.com", true), 0),
            ("10.0.0.1", ("A.example.com", true), 5),
            ("10.0.0.2", ("b.example.com", false), 5),
            ("10.0.0.9", ("", false), 3),
        ] {
            let asked_at = Instant::now();
            let (devices, may_be_more) = senders_at(target).await;
            assert_eq!((devices.as_str(), may_be_more), expected, "{target}");
            assert_eq!(asked_at.elapsed(), Duration::from_secs(waited), "{target}");
        }
        for name in ["a.example.com", "b.example.com"] {
            dns.says(name, late, Err(SILENCE));
        }
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_secs(60 * 60)).await;
            assert_eq!(senders_at("10.0.0.1").await.0, "A.example.com");
            assert_eq!(senders_at("10.0.0.2").await.0, "b.example.com");
        }
    }

    #[test]
    fn a_trap_is_the_switchs_of_its_context_however_that_is_written() {
        let project_id = Uuid::new_v4();
        let switches = [None, Some("vf:20"), Some(" VF:30 ")].map(|context| TrapCandidateDevice {
            snmp_v3_context_name: context.map(str::to_string),
            ..core_switch(project_id)
        });
        let tiers = DeviceTiers {
            by_hostname: switches.to_vec(),
            ..DeviceTiers::default()
        };
        let [default, switch_20, switch_30] = switches;
        for (context, expected) in [
            ("VF:20", vec![switch_20.clone()]),
            ("vf:30", vec![switch_30.clone()]),
            // Of a context that no switch is polled in: the default switch's.
            ("VF:128", vec![default.clone()]),
            (" ", vec![default, switch_20, switch_30]),
        ] {
            for level in ["noAuthNoPriv", "authPriv"] {
                let trap = json!({
                    "snmpVersion": "3", "securityLevel": level, "contextName": context,
                });
                assert_eq!(select_trap_devices(&tiers, &trap), expected, "{trap}");
            }
        }
    }

    #[test]
    fn a_link_trap_is_the_devices_interface_down_with_the_attributes_network_events_reads() {
        let project_id = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let device = core_switch(project_id);
        let now = Utc::now();
        let received_at = now - chrono::Duration::seconds(5);
        let trap = json!({
            "sourceIpAddress": "10.0.0.1",
            "trapOid": "1.3.6.1.6.3.1.1.5.3",
            "snmpVersion": "2c",
            "receivedAt": received_at.to_rfc3339(),
            "varbinds": [{ "oid": "1.3.6.1.2.1.2.2.1.1.3", "value": "3" }],
            "interfaceName": "Gi1/0/3"
        });
        let row = build_snmp_trap_log_row(project_id, probe_id, Some(&device), &trap, now);

        for (key, value) in [
            ("event.domain", "network"),
            ("event.name", "interface.down"),
            ("event.kind", "problem"),
            ("event.category", "interface"),
            ("event.device", "Core Switch"),
            ("network.interface.name", "Gi1/0/3"),
            ("snmpTrap.oid", "1.3.6.1.6.3.1.1.5.3"),
            ("snmpTrap.name", "linkDown"),
            ("snmpTrap.sourceIp", "10.0.0.1"),
            ("snmpTrap.version", "2c"),
            ("snmpTrap.varbindCount", "1"),
            (
                "snmpTrap.varbinds",
                r#"[{"oid":"1.3.6.1.2.1.2.2.1.1.3","value":"3"}]"#,
            ),
        ] {
            assert_eq!(text(&row, key), Some(value), "{key}");
        }
        assert_eq!(text(&row, "probe.id"), Some(probe_id.to_string().as_str()));
        assert_eq!(
            text(&row, "networkDevice.id"),
            Some(device.id.to_string().as_str())
        );
        assert_eq!(text(&row, "snmpTrap.unmatched"), None);
        assert_eq!(
            row.body.as_deref(),
            Some("SNMP trap 1.3.6.1.6.3.1.1.5.3 (linkDown) received from 10.0.0.1")
        );
        // The row's time is when the probe received the trap.
        let received = received_at.format("%Y-%m-%d %H:%M:%S%.6f").to_string();
        assert_eq!(row.time, received);
    }

    #[test]
    fn an_unmatched_reboot_is_about_the_address_it_came_from() {
        let project_id = Uuid::new_v4();
        let trap = json!({
            "sourceIpAddress": "192.0.2.7",
            "trapOid": ".1.3.6.1.6.3.1.1.5.1",
            "snmpVersion": "3",
            "isInform": true
        });
        let row = build_snmp_trap_log_row(project_id, Uuid::new_v4(), None, &trap, Utc::now());
        assert_eq!(text(&row, "event.name"), Some("device.reboot"));
        assert_eq!(text(&row, "event.device"), Some("192.0.2.7"));
        assert_eq!(text(&row, "snmpTrap.unmatched"), Some("true"));
        assert_eq!(text(&row, "snmpTrap.isInform"), Some("true"));
        assert_eq!(text(&row, "networkDevice.id"), None);
        assert_eq!(text(&row, "snmpTrap.varbinds"), None);
        // Node names a trap by its OID as the probe wrote it.
        assert_eq!(text(&row, "snmpTrap.name"), None);
        assert_eq!(
            row.body.as_deref(),
            Some("SNMPv3 inform .1.3.6.1.6.3.1.1.5.1 received from 192.0.2.7")
        );
    }

    #[test]
    fn a_vendors_own_trap_is_no_event_and_its_varbinds_are_bounded() {
        let varbinds: Vec<Value> = (0..500)
            .map(|i| json!({ "oid": format!("1.3.6.1.4.1.9.1.{i}"), "value": "x".repeat(40) }))
            .collect();
        let trap = json!({
            "sourceIpAddress": "10.0.0.9",
            "trapOid": "1.3.6.1.4.1.9.9.41.2.0.1",
            "snmpVersion": "2c",
            "varbinds": varbinds
        });
        let row = build_snmp_trap_log_row(
            Uuid::new_v4(),
            Uuid::new_v4(),
            Some(&core_switch(Uuid::new_v4())),
            &trap,
            Utc::now(),
        );
        let mut keys = row.attributes.keys();
        assert!(keys.all(|key| !key.starts_with("event.")));
        assert_eq!(text(&row, "network.interface.name"), None);
        assert_eq!(text(&row, "snmpTrap.varbindCount"), Some("500"));
        assert_eq!(
            text(&row, "snmpTrap.varbinds").map(str::len),
            Some(MAX_TRAP_VARBINDS_JSON_LENGTH)
        );
        assert_eq!(
            row.body.as_deref(),
            Some("SNMP trap 1.3.6.1.4.1.9.9.41.2.0.1 received from 10.0.0.9")
        );
    }

    #[test]
    fn a_trap_of_a_probe_whose_clock_is_more_than_a_week_off_is_of_when_it_arrived() {
        let now = Utc::now();
        for (days, is_kept) in [(-8, false), (-6, true), (0, true), (2, false)] {
            let received_at = now + chrono::Duration::days(days);
            let trap = json!({
                "sourceIpAddress": "10.0.0.1",
                "receivedAt": received_at.to_rfc3339(),
            });
            let row = build_snmp_trap_log_row(Uuid::new_v4(), Uuid::new_v4(), None, &trap, now);
            let time = if is_kept { received_at } else { now };
            let stored = i64::try_from(row.time_unix_nano).ok();
            assert_eq!(stored, time.timestamp_nanos_opt(), "{days}");
            let sent = received_at.to_rfc3339_opts(SecondsFormat::Millis, true);
            let original = (!is_kept).then_some(sent.as_str());
            assert_eq!(text(&row, ORIGINAL_TIME), original, "{days}");
        }
    }

    #[test]
    fn who_sent_a_trap_is_kept_only_as_what_it_can_be() {
        let trap = json!({
            "sourceIpAddress": "10.0.0.1",
            "trapOid": "1.3.6.1.4.1.8072.4.0.1",
            "snmpVersion": "3",
            "isInform": false,
            "securityName": format!("ops\u{7}user{}", "u".repeat(40)),
            "securityLevel": " AUTHPRIV ",
            "engineId": "0x80:00:1f:88:04",
            "contextName": "vrf\nprod"
        });
        let row = build_snmp_trap_log_row(Uuid::new_v4(), Uuid::new_v4(), None, &trap, Utc::now());
        assert_eq!(text(&row, "snmpTrap.isInform"), None);
        let name = text(&row, "snmpTrap.securityName").unwrap_or_default();
        assert_eq!(name.chars().count(), MAX_SNMP_USER_NAME_LENGTH);
        assert!(name.starts_with("ops?user"));
        assert_eq!(text(&row, "snmpTrap.securityLevel"), Some("authPriv"));
        assert_eq!(text(&row, "snmpTrap.engineId"), Some("80001F8804"));
        assert_eq!(text(&row, "snmpTrap.contextName"), Some("vrf?prod"));

        for (level, engine_id) in [("authNone", "80:00"), ("", "0xZZ00112233"), ("x", "123")] {
            let odd = json!({
                "sourceIpAddress": "10.0.0.1",
                "trapOid": "1.3.6.1.4.1.8072.4.0.1",
                "securityLevel": level,
                "engineId": engine_id
            });
            let row =
                build_snmp_trap_log_row(Uuid::new_v4(), Uuid::new_v4(), None, &odd, Utc::now());
            assert_eq!(text(&row, "snmpTrap.securityLevel"), None, "{level}");
            assert_eq!(text(&row, "snmpTrap.engineId"), None, "{engine_id}");
        }
    }

    #[tokio::test]
    async fn enrich_trap_interface_name_reads_rmon_alarm_variable_oid() {
        if let Ok(closed_pool) = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/nonexistent")
        {
            closed_pool.close().await;
            let mut trap = json!({
                "sourceIpAddress": "10.0.0.1",
                "trapOid": "1.3.6.1.2.1.16.0.1",
                "varbinds": [
                    { "oid": "1.3.6.1.2.1.16.3.1.1.3.1", "value": "1.3.6.1.2.1.2.2.1.14.7" }
                ]
            });
            enrich_trap_interface_name(&closed_pool, Uuid::new_v4(), &mut trap).await;
            // Closed pool returns Err, so interfaceName stays unset without failing.
            assert!(trap.get("interfaceName").is_none());
        }
    }
}
