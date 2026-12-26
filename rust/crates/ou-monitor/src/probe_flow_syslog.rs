//! Probe NetFlow / sFlow / IPFIX (`NetworkFlowV1`) and Syslog (`LogItemV3`) ClickHouse
//! row builders with 3-tier device attribution and ClickHouse-native timestamp/retention
//! formatting (`#14428` Finding 2, for wiring into `ou-ingest/src/probe_ingest.rs` and
//! `ou-ingest/src/secondary.rs`).

use crate::criteria::date_at;
use crate::device_names::DeviceNames;
use crate::probe_syslog_message::{
    resolve_log_time, syslog_code, syslog_code_byte, syslog_code_text, ProbeSyslogMessage,
    ReadProbeSyslogMessage, ResolvedLogTime,
};
use crate::snmp_trap_routing::{canonicalize_ip_or_host, SenderSearch, TrapCandidateDevice};
use crate::syslog_device_matcher::{
    attribute_from_source, project_device_index, HeardBy, ProjectDeviceIndex, SyslogDeviceMatchKind,
};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::ClickHouseClient;
use ou_network_events::syslog::message::syslog_structured_data_attribute_key;
use ou_network_events::syslog::normalizer::{
    normalize as normalize_syslog, NormalizedSyslogMessage,
};
use ou_network_events::{mark_network_event, NetworkEventAttribute};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use uuid::Uuid;

/// Default retention days for probe syslog rows when no project/service override is given.
pub const DEFAULT_SYSLOG_RETENTION_DAYS: i64 = 15;
/// Maximum allowed future skew before clamping flow timestamps to `ingested_at`.
const MAX_FLOW_FUTURE_SKEW_SECONDS: i64 = 300;
const MAX_SAMPLING_RATE: i32 = 16_777_216;
const MAX_FLOW_COUNT: i32 = 1_000_000_000;

/// Formats a UTC timestamp for ClickHouse `DateTime64(9)` (`YYYY-MM-DD HH:MM:SS.nnnnnnnnn`).
pub fn format_ch_datetime64(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

/// Formats a UTC timestamp for ClickHouse `DateTime` (`YYYY-MM-DD HH:MM:SS`).
pub fn format_ch_datetime(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Formats a ClickHouse `retentionDate` (`now + max(days, 1)`).
pub fn format_ch_retention_date(now: DateTime<Utc>, retention_days: i64) -> String {
    format_ch_datetime(ou_tz::later(
        now,
        ChronoDuration::try_days(retention_days.max(1)),
    ))
}

fn is_non_public_ip(ip_str: &str) -> bool {
    let Ok(ip) = ip_str.parse::<IpAddr>() else {
        return false;
    };
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn canonical_address_names(raw: Option<&Value>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(obj) = raw.and_then(Value::as_object) else {
        return map;
    };
    for (k, v) in obj {
        let key = canonicalize_ip_or_host(k);
        if let Some(name) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            if !key.is_empty() {
                map.insert(key, name.to_string());
            }
        }
    }
    map
}

/// Whose the flows of an exporter are, each as its project and its device
/// (`NetworkFlowDeviceMatcher.attribute`): every device of the probe at its address, as for a
/// trap. Else, on a project's own probe, that of the project which the probe hears at the address
/// ([`ProjectDeviceIndex::heard_at`]); else the project itself, whose Traffic page offers to add
/// the device. On a probe that all projects share they are nobody's then.
async fn flow_owners(
    pool: &PgPool,
    of_probe: &SenderSearch<'_>,
    heard_by: HeardBy,
    exporter_ip: &str,
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    let of_probe = of_probe.at(exporter_ip).await?.devices;
    let of_probe = of_probe.first_non_empty().iter();
    let mut owners: Vec<_> = of_probe
        .map(|device| (device.project_id, device.id))
        .collect();
    if let (true, Some(project_id)) = (owners.is_empty(), heard_by.project_id) {
        let of_project = project_device_index(pool, project_id).await?;
        let of_project = of_project.heard_at(exporter_ip, heard_by.probe_id);
        owners.extend(of_project.into_iter().map(|device| (project_id, device)));
        if owners.is_empty() {
            owners.push((project_id, project_id));
        }
    }
    Ok(owners)
}

/// Builds exact 23-column ClickHouse `NetworkFlowV1` JSON rows from a probe flow batch
/// (`NetworkFlowIngest.ts`): one row of each record for everyone whose flows its exporter's are
/// ([`flow_owners`]).
///
/// A look-up that fails fails the batch: an exporter that could not be looked up is not one
/// that is no device.
pub async fn build_network_flow_v1_rows(
    pool: &PgPool,
    probe_id: Uuid,
    probe_project_id: Option<Uuid>,
    records: &[Value],
    address_names: Option<&Value>,
    ingested_at: DateTime<Utc>,
    is_billing_enabled: bool,
) -> Result<Vec<Value>, sqlx::Error> {
    let addr_names = canonical_address_names(address_names);
    let is_global_probe = probe_project_id.is_none();
    let heard_by = HeardBy {
        probe_id,
        project_id: probe_project_id,
    };
    let of_probe = SenderSearch::new(pool, DeviceNames::of_this_server(), probe_id);
    let mut exporters: HashMap<String, Vec<(Uuid, Uuid)>> = HashMap::new();
    let mut out = Vec::with_capacity(records.len());

    let max_future = ingested_at + ChronoDuration::seconds(MAX_FLOW_FUTURE_SKEW_SECONDS);
    let ingested_str = format_ch_datetime64(ingested_at);
    let created_str = format_ch_datetime(ingested_at);

    for rec in records {
        let Some(obj) = rec.as_object() else {
            continue;
        };
        let exporter_raw = obj
            .get("exporterIpAddress")
            .or_else(|| obj.get("exporterIp"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let exporter_ip = canonicalize_ip_or_host(exporter_raw);
        let src_ip = canonicalize_ip_or_host(
            obj.get("sourceIpAddress")
                .or_else(|| obj.get("srcIp"))
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        let dst_ip = canonicalize_ip_or_host(
            obj.get("destinationIpAddress")
                .or_else(|| obj.get("dstIp"))
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        if exporter_ip.is_empty() || src_ip.is_empty() || dst_ip.is_empty() {
            continue;
        }

        let owners = match exporters.entry(exporter_ip.clone()) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => {
                new.insert(flow_owners(pool, &of_probe, heard_by, &exporter_ip).await?)
            }
        };

        let mut flow_start = date_at(obj.get("flowStartAt")).unwrap_or(ingested_at);
        if flow_start > max_future {
            flow_start = ingested_at;
        }
        let mut flow_end = date_at(obj.get("flowEndAt")).unwrap_or(flow_start);
        if flow_end > max_future {
            flow_end = ingested_at;
        }
        if flow_end < flow_start {
            flow_end = flow_start;
        }

        let i32_field = |k1: &str, k2: &str, default: i32| -> i32 {
            obj.get(k1)
                .or_else(|| obj.get(k2))
                .and_then(Value::as_i64)
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(default)
        };
        let u64_field = |k: &str| -> u64 {
            obj.get(k)
                .and_then(|v| v.as_u64().or_else(|| v.as_i64().map(|i| i.max(0) as u64)))
                .unwrap_or(0)
        };

        let src_port = i32_field("sourcePort", "srcPort", 0).clamp(0, 65535);
        let dst_port = i32_field("destinationPort", "dstPort", 0).clamp(0, 65535);
        let protocol = i32_field("protocolNumber", "protocol", 0).clamp(0, 255);
        let in_if = i32_field("inputInterfaceIndex", "inputInterfaceIndex", 0).max(0);
        let out_if = i32_field("outputInterfaceIndex", "outputInterfaceIndex", 0).max(0);
        let octets = u64_field("octets");
        let packets = u64_field("packets");
        let sampling_rate =
            i32_field("samplingRate", "samplingRate", 1).clamp(1, MAX_SAMPLING_RATE);
        let flow_count = i32_field("flowCount", "flowCount", 1).clamp(1, MAX_FLOW_COUNT);
        let flow_format = obj
            .get("flowFormat")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        let lookup_name = |ip: &str| -> String {
            if is_global_probe && is_billing_enabled && is_non_public_ip(ip) {
                return String::new();
            }
            addr_names.get(ip).cloned().unwrap_or_default()
        };

        for (project_id, network_device_id) in owners.iter() {
            out.push(json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": created_str,
                "projectId": project_id.to_string(),
                "networkDeviceId": network_device_id.to_string(),
                "exporterIp": exporter_ip,
                "srcIp": src_ip,
                "dstIp": dst_ip,
                "srcPort": src_port,
                "dstPort": dst_port,
                "protocol": protocol,
                "inputInterfaceIndex": in_if,
                "outputInterfaceIndex": out_if,
                "octets": octets,
                "packets": packets,
                "flowStartAt": format_ch_datetime64(flow_start),
                "flowEndAt": format_ch_datetime64(flow_end),
                "ingestedAt": ingested_str,
                "flowFormat": flow_format,
                "samplingRate": sampling_rate,
                "flowCount": flow_count,
                "probeId": probe_id.to_string(),
                "srcName": lookup_name(&src_ip),
                "dstName": lookup_name(&dst_ip),
            }));
        }
    }

    Ok(out)
}

/// Inserts built `NetworkFlowV1` rows into ClickHouse as JSONEachRow.
pub async fn insert_network_flows_clickhouse(
    clickhouse: &ClickHouseClient,
    rows: &[Value],
) -> Result<usize, String> {
    if rows.is_empty() {
        return Ok(0);
    }
    let ndjson = rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    clickhouse
        .insert_json_each_row_bytes("NetworkFlowV1", ndjson.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows.len())
}

/// Each syslog severity's name, 0 (emergency) to 7 (debug), as a log's `syslog.severity.name`
/// says it (Node's `SYSLOG_SEVERITY_LABELS`).
pub const SYSLOG_SEVERITY_LABELS: [&str; 8] = [
    "emergency",
    "alert",
    "critical",
    "error",
    "warning",
    "notice",
    "informational",
    "debug",
];

/// Each syslog facility's name, 0 to 23, as a log's `syslog.facility.name` says it (Node's
/// `SYSLOG_FACILITY_LABELS`).
pub const SYSLOG_FACILITY_LABELS: [&str; 24] = [
    "kernel",
    "user",
    "mail",
    "system",
    "security",
    "syslogd",
    "line_printer",
    "network_news",
    "uucp",
    "clock",
    "security2",
    "ftp",
    "ntp",
    "log_audit",
    "log_alert",
    "clock2",
    "local0",
    "local1",
    "local2",
    "local3",
    "local4",
    "local5",
    "local6",
    "local7",
];

/// A syslog severity's name (`getSyslogSeverityLabel`): `unknown` for none of 0 to 7.
pub fn syslog_severity_label(code: u16) -> &'static str {
    SYSLOG_SEVERITY_LABELS
        .get(usize::from(code))
        .copied()
        .unwrap_or("unknown")
}

/// A syslog facility's name (`getSyslogFacilityLabel`): `unknown` for none of 0 to 23.
pub fn syslog_facility_label(code: u16) -> &'static str {
    SYSLOG_FACILITY_LABELS
        .get(usize::from(code))
        .copied()
        .unwrap_or("unknown")
}

/// A syslog severity as `(name, log severity, log severity number)`, as Node stores it
/// (`SYSLOG_TO_OTEL_SEVERITY` and `mapSyslogSeverity`): each severity's keyword (`emerg` to
/// `debug`) read as a level word, so 0 is Fatal (21), 1 to 3 Error (19, 18, 17), 4 Warning
/// (13), 5 and 6 Information (10, 9) and 7 Debug (5). Alert asks for action; it is no crash.
/// Past 7 a severity names nothing: `unknown`, stored as Unspecified (0).
pub fn map_syslog_severity(code: u8) -> (&'static str, &'static str, i32) {
    let (text, number) = match code {
        0 => ("Fatal", 21),
        1 => ("Error", 19),
        2 => ("Error", 18),
        3 => ("Error", 17),
        4 => ("Warning", 13),
        5 => ("Information", 10),
        6 => ("Information", 9),
        7 => ("Debug", 5),
        _ => ("Unspecified", 0),
    };
    (syslog_severity_label(u16::from(code)), text, number)
}

/// A syslog facility's name (0..=23), `unknown` past them.
pub fn map_syslog_facility(code: u8) -> &'static str {
    syslog_facility_label(u16::from(code))
}

/// Builds a valid 26-column ClickHouse `LogItemV3` JSON row from a raw syslog message
/// (for wiring into `ou-ingest/src/secondary.rs::syslog_to_log_row` so HTTP/UDP/TCP syslog
/// writes valid `DateTime64(9)`, `createdAt`, `retentionDate`, `_id`, `timeUnixNano`, and
/// all entity key columns). The log is stored under `time`; it was created, and is kept for
/// `retention_days` from, `ingested_at`, as Node's syslog ingest kept it: a line a sender held
/// back for days is kept as long as any other.
#[allow(clippy::too_many_arguments)]
pub fn syslog_message_to_log_item_v3_row(
    project_id: Uuid,
    primary_entity_id: &str,
    primary_entity_type: &str,
    body: &str,
    facility: u8,
    severity: u8,
    mut attributes: Map<String, Value>,
    time: DateTime<Utc>,
    ingested_at: DateTime<Utc>,
    retention_days: i64,
) -> Value {
    let (sev_name, otel_text, otel_num) = map_syslog_severity(severity);
    attributes
        .entry("syslog.facility.code".to_string())
        .or_insert_with(|| Value::String(facility.to_string()));
    attributes
        .entry("syslog.facility.name".to_string())
        .or_insert_with(|| Value::String(map_syslog_facility(facility).to_string()));
    attributes
        .entry("syslog.severity.code".to_string())
        .or_insert_with(|| Value::String(severity.to_string()));
    attributes
        .entry("syslog.severity.name".to_string())
        .or_insert_with(|| Value::String(sev_name.to_string()));

    let attr_keys: Vec<String> = attributes.keys().cloned().collect();
    let time_ns = u64::try_from(time.timestamp_nanos_opt().unwrap_or(0).max(0)).unwrap_or(0);

    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_ch_datetime(ingested_at),
        "projectId": project_id.to_string(),
        "primaryEntityId": primary_entity_id,
        "primaryEntityType": primary_entity_type,
        "time": format_ch_datetime64(time),
        "timeUnixNano": time_ns,
        "severityText": otel_text,
        "severityNumber": otel_num,
        "attributes": attributes,
        "attributeKeys": attr_keys,
        "entityKeys": [],
        "serviceEntityKey": "",
        "hostEntityKey": "",
        "k8sPodEntityKey": "",
        "k8sNodeEntityKey": "",
        "k8sClusterEntityKey": "",
        "containerEntityKey": "",
        "traceId": "",
        "spanId": "",
        "sessionId": "",
        "body": body,
        "observedTimeUnixNano": time_ns,
        "droppedAttributesCount": 0,
        "flags": 0,
        "retentionDate": format_ch_retention_date(ingested_at, retention_days),
    })
}

/// The telemetry service a device with no name, and a message from no device, is filed under
/// (`DEFAULT_SERVICE_NAME`).
pub const DEFAULT_SYSLOG_SERVICE_NAME: &str = "network-devices";

/// One log of a message a probe forwarded: for one device the message is attributed to, or,
/// from no device, for the probe's project (Node's `ProbeSyslogTarget`). The ingest files it
/// under its telemetry service, which says the row's entity and how long it is kept, and runs
/// the project's drop filters, scrub rules and pipelines over it (`buildLogRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeSyslogLog {
    /// The project it is for: its device's, or the probe's.
    pub project_id: Uuid,
    /// The device it is attributed to: none for a message kept for the probe's project.
    pub device_id: Option<Uuid>,
    /// The telemetry service it is filed under: its device's name, else
    /// [`DEFAULT_SYSLOG_SERVICE_NAME`].
    pub service_name: String,
    /// Which device an event is about, in words: its name here, else the name it gives itself,
    /// else its address. An event a pipeline names is marked with it too.
    pub event_device: String,
    /// What it counts against its project's logs budget (`getCountedBytes`): the line as the
    /// device sent it, or the text of a message from a probe older than `raw`.
    pub counted_bytes: u64,
    /// The row: its time, severity, body and attributes, with no entity yet.
    pub row: Value,
}

/// Reads the syslog messages a probe posted into the logs to store
/// (`ProbeSyslogIngestService.processSyslogMessages` + `SyslogDeviceMatcher`).
///
/// Each message is rebuilt from what the probe posted, and what is no message is skipped
/// ([`ProbeSyslogMessage::from_json`]). The line the probe heard is read again with the reader
/// every syslog path shares ([`ReadProbeSyslogMessage::of`]): its structured data, process and
/// message ids, the text after its header for the vendor parsers, and whether it had a priority.
///
/// Each message is one log for each device it is attributed to ([`attribute_from_source`]):
/// every device of the probe its address is, or the device of their project the message names
/// instead, with the sender recorded as its relay (`syslog.relay.id`, `syslog.relay.name`) and
/// how it was found (`syslog.matchedBy`). A message no device claims is kept, unmatched, for the
/// probe's project, unless it is text with no priority that no vendor parser knows: an open port
/// hears more than syslog. On a global probe it is dropped. Each log is stored under the time
/// [`resolve_log_time`] gives, and was created `now`.
///
/// A look-up that fails fails the batch: a sender that could not be looked up is not one that is
/// no device.
pub async fn build_probe_syslog_logs(
    pool: &PgPool,
    probe_id: Uuid,
    probe_project_id: Option<Uuid>,
    messages: &[Value],
    now: DateTime<Utc>,
) -> Result<Vec<ProbeSyslogLog>, sqlx::Error> {
    let of_probe = SenderSearch::new(pool, DeviceNames::of_this_server(), probe_id);
    let mut source_cache: HashMap<String, Vec<TrapCandidateDevice>> = HashMap::new();
    let mut indexes: HashMap<Uuid, Arc<ProjectDeviceIndex>> = HashMap::new();
    let mut out = Vec::with_capacity(messages.len());

    for msg in messages {
        let Some(message) = ProbeSyslogMessage::from_json(msg, now) else {
            continue;
        };
        let read = ReadProbeSyslogMessage::of(&message);
        let counted_bytes = u64::try_from(
            message
                .raw
                .as_deref()
                .filter(|raw| !raw.is_empty())
                .unwrap_or(&message.message)
                .len(),
        )
        .unwrap_or(u64::MAX);
        let source_ip = canonicalize_ip_or_host(&read.source_ip_address);
        // The devices of this probe the address is, read once per address and batch.
        let source_devices = if source_ip.is_empty() {
            Vec::new()
        } else if let Some(cached) = source_cache.get(&source_ip) {
            cached.clone()
        } else {
            let tiers = of_probe.at(&source_ip).await?.devices;
            let found = tiers.first_non_empty().to_vec();
            source_cache.insert(source_ip.clone(), found.clone());
            found
        };

        // What the message says: its vendor's fields, the network event it is, and who it says
        // it is about (`SyslogEventNormalizer`).
        let input = read.parse_input();
        let normalized = normalize_syslog(&input, None);

        // Every project whose devices may claim it, read once per batch (and per minute).
        let mut projects: Vec<Uuid> = source_devices.iter().map(|d| d.project_id).collect();
        projects.extend(probe_project_id);
        for project_id in projects {
            if let Entry::Vacant(slot) = indexes.entry(project_id) {
                slot.insert(project_device_index(pool, project_id).await?);
            }
        }
        let attribution = attribute_from_source(
            &source_devices,
            HeardBy {
                probe_id,
                project_id: probe_project_id,
            },
            &source_ip,
            &normalized.identity,
            normalized.header_hostname.as_deref(),
            &|project_id| indexes.get(&project_id).cloned(),
        );
        let log_time = resolve_log_time(read.timestamp, read.received_at, read.header_format, now);
        let row = |project_id: Uuid,
                   normalized: &NormalizedSyslogMessage,
                   attributes: Map<String, Value>| {
            syslog_message_to_log_item_v3_row(
                project_id,
                "",
                "",
                &read.message,
                syslog_code_byte(read.facility),
                syslog_code_byte(read.effective_severity(normalized.severity)),
                attributes,
                log_time.time,
                now,
                DEFAULT_SYSLOG_RETENTION_DAYS,
            )
        };

        if attribution.devices.is_empty() {
            // Global probe & unmatched source -> drop.
            let Some(project_id) = attribution.unmatched_project_id else {
                continue;
            };
            // Text with no priority that no vendor parser knows, from an address that is no
            // device, has nothing that says it is a log: an open port hears more than syslog.
            if !read.has_priority && normalized.parser_id.is_none() {
                continue;
            }
            let mut attrs =
                probe_syslog_attributes(&read, &normalized, probe_id, &source_ip, &log_time);
            attrs.insert(
                "syslog.unmatched".to_string(),
                Value::String("true".to_string()),
            );
            // Which device an event is about, in words, before the device has been added: the
            // name it gives itself, else its address.
            let event_device = normalized
                .identity
                .hostname
                .clone()
                .or_else(|| normalized.header_hostname.clone())
                .unwrap_or_else(|| source_ip.clone());
            mark_network_event(&mut attrs, Some(&event_device));
            out.push(ProbeSyslogLog {
                project_id,
                device_id: None,
                service_name: DEFAULT_SYSLOG_SERVICE_NAME.to_string(),
                event_device,
                counted_bytes,
                row: row(project_id, &normalized, attrs),
            });
            continue;
        }

        for found in &attribution.devices {
            // A format with no mark of its own (RouterOS without topics, Cambium without its
            // mnemonic, AOS-Switch without the event number) is read again with the device, and
            // so who made it, known (Node's `normalizedForDevice`).
            let for_device;
            let normalized =
                if normalized.parser_id.is_none() && !found.device.vendor_text.is_empty() {
                    for_device = normalize_syslog(&input, Some(found.device.vendor_text.as_str()));
                    &for_device
                } else {
                    &normalized
                };
            let mut attrs =
                probe_syslog_attributes(&read, normalized, probe_id, &source_ip, &log_time);
            attrs.insert(
                "networkDevice.id".to_string(),
                Value::String(found.device.id.to_string()),
            );
            if !found.device.name.is_empty() {
                attrs.insert(
                    "networkDevice.name".to_string(),
                    Value::String(found.device.name.clone()),
                );
            }
            if found.matched_by != SyslogDeviceMatchKind::SourceAddress {
                attrs.insert(
                    "syslog.matchedBy".to_string(),
                    Value::String(found.matched_by.as_str().to_string()),
                );
            }
            if let Some(relay) = &found.relay {
                attrs.insert(
                    "syslog.relay.id".to_string(),
                    Value::String(relay.id.to_string()),
                );
                if !relay.name.is_empty() {
                    attrs.insert(
                        "syslog.relay.name".to_string(),
                        Value::String(relay.name.clone()),
                    );
                }
            }
            // Which device an event is about, in words: its name here, else the name it gives
            // itself, else its address.
            let device_name = Some(found.device.name.as_str()).filter(|name| !name.is_empty());
            let event_device = device_name
                .map(str::to_string)
                .or_else(|| normalized.identity.hostname.clone())
                .or_else(|| normalized.header_hostname.clone())
                .unwrap_or_else(|| source_ip.clone());
            mark_network_event(&mut attrs, Some(&event_device));
            out.push(ProbeSyslogLog {
                project_id: found.device.project_id,
                device_id: Some(found.device.id),
                service_name: device_name
                    .unwrap_or(DEFAULT_SYSLOG_SERVICE_NAME)
                    .to_string(),
                event_device,
                counted_bytes,
                row: row(found.device.project_id, normalized, attrs),
            });
        }
    }

    Ok(out)
}

/// What a forwarded message is stored with before ingest says whose it is (Node's
/// `buildAttributes`). What the message says goes in first, its structured data over it, and
/// what ingest knows over both: the address it came from, its facility and severity by code and
/// by name, the probe, what its header says, and the device's own time when the log is not
/// stored under it. Nothing a line carries can say which device it is from, how it was matched
/// or which device an event is about: ingest decides those.
fn probe_syslog_attributes(
    read: &ReadProbeSyslogMessage,
    normalized: &NormalizedSyslogMessage,
    probe_id: Uuid,
    source_ip: &str,
    log_time: &ResolvedLogTime,
) -> Map<String, Value> {
    let mut attrs = normalized.attributes.clone();
    let mut put = |key: String, value: String| {
        attrs.insert(key, Value::String(value));
    };
    if let Some(raw) = read
        .structured_data_raw
        .as_deref()
        .filter(|raw| !raw.is_empty())
    {
        put("syslog.structured.raw".to_string(), raw.to_string());
    }
    for (sd_id, params) in &read.structured_data {
        for (name, value) in params {
            put(
                syslog_structured_data_attribute_key(sd_id, name),
                value.clone(),
            );
        }
    }
    let severity = read.effective_severity(normalized.severity);
    put("syslog.sourceIp".to_string(), source_ip.to_string());
    put(
        "syslog.facility.code".to_string(),
        syslog_code_text(read.facility),
    );
    put(
        "syslog.facility.name".to_string(),
        syslog_code(read.facility)
            .map_or("unknown", syslog_facility_label)
            .to_string(),
    );
    put(
        "syslog.severity.code".to_string(),
        syslog_code_text(severity),
    );
    put(
        "syslog.severity.name".to_string(),
        syslog_code(severity)
            .map_or("unknown", syslog_severity_label)
            .to_string(),
    );
    put("probe.id".to_string(), probe_id.to_string());
    for (key, value) in [
        ("syslog.hostname", &read.hostname),
        ("syslog.appName", &read.app_name),
        ("syslog.processId", &read.proc_id),
        ("syslog.messageId", &read.msg_id),
    ] {
        if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
            put(key.to_string(), value.to_string());
        }
    }
    if let Some(device_time) = log_time.device_time {
        put(
            "syslog.deviceTime".to_string(),
            device_time.to_rfc3339_opts(SecondsFormat::Millis, true),
        );
    }
    for key in [
        "networkDevice.id",
        "networkDevice.name",
        NetworkEventAttribute::Device.key(),
        "syslog.matchedBy",
        "syslog.relay.id",
        "syslog.relay.name",
        "syslog.unmatched",
    ] {
        attrs.remove(key);
    }
    attrs
}

/// Inserts built syslog `LogItemV3` rows into ClickHouse as JSONEachRow.
pub async fn insert_syslog_rows_clickhouse(
    clickhouse: &ClickHouseClient,
    rows: &[Value],
) -> Result<usize, String> {
    if rows.is_empty() {
        return Ok(0);
    }
    let ndjson = rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    clickhouse
        .insert_received_telemetry("LogItemV3", ndjson.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn non_public_ip_and_canonical_address_names_cover_ipv4_ipv6_and_invalid() {
        assert!(!is_non_public_ip("not-an-ip"));
        assert!(!is_non_public_ip("8.8.8.8"));
        assert!(is_non_public_ip("10.0.0.1"));
        assert!(is_non_public_ip("127.0.0.1"));
        assert!(is_non_public_ip("169.254.1.1"));
        assert!(is_non_public_ip("0.0.0.0"));
        assert!(is_non_public_ip("255.255.255.255"));
        assert!(is_non_public_ip("224.0.0.1"));
        assert!(is_non_public_ip("::1"));
        assert!(is_non_public_ip("::"));
        assert!(is_non_public_ip("ff02::1"));
        assert!(is_non_public_ip("fc00::1"));
        assert!(is_non_public_ip("fe80::1"));
        assert!(!is_non_public_ip("2001:4860:4860::8888"));

        let names = canonical_address_names(Some(&json!({
            "10.0.0.1": "  core-sw  ",
            "": "ignored",
            "10.0.0.2": "   "
        })));
        assert_eq!(names.get("10.0.0.1").map(String::as_str), Some("core-sw"));
        assert_eq!(names.len(), 1);
        assert!(canonical_address_names(None).is_empty());
    }
}
