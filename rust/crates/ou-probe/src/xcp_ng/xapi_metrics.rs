//! XAPI records & RRD -> OpenMetrics metric builder (`xo-server-openmetrics` 1.9.4 parity)
//! (`packages/Probe/Utils/XcpNg/XapiOpenMetrics.ts` at `9d77202ce4e`).

use crate::xcp_ng::openmetrics::{OpenMetricsSample, OpenMetricsType};
use chrono::DateTime;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const MIB: f64 = 1_048_576.0;
const NULL_REF: &str = "OpaqueRef:NULL";

/// SR UUID truncation lengths indexed by `xo-server-openmetrics` (`SR_UUID_TRUNCATIONS`).
pub const SR_UUID_TRUNCATIONS: &[usize] = &[8, 12, 16, 20];

fn de_string_or_number_to_f64<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Value::deserialize(deserializer)?;
    match v {
        Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => Ok(s.trim().parse::<f64>().unwrap_or(0.0)),
        _ => Ok(0.0),
    }
}

fn de_opt_whole_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(deserializer)?;
    let Some(val) = v else { return Ok(None) };
    match val {
        Value::Number(n) => Ok(n.as_u64()),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                Ok(None)
            } else {
                Ok(t.parse::<u64>().ok())
            }
        }
        _ => Ok(None),
    }
}

/// XAPI `pool` record (`XapiPoolRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiPoolRecord {
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub name_label: String,
    #[serde(default)]
    pub master: String,
    #[serde(default)]
    pub ha_enabled: Option<bool>,
    #[serde(default, deserialize_with = "de_opt_whole_u64")]
    pub ha_host_failures_to_tolerate: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_whole_u64")]
    pub ha_plan_exists_for: Option<u64>,
    #[serde(default)]
    pub ha_overcommitted: Option<bool>,
}

/// XAPI `host` record (`XapiHostRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiHostRecord {
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub name_label: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub metrics: String,
    #[serde(default)]
    pub other_config: HashMap<String, String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub software_version: HashMap<String, String>,
}

/// XAPI `host_metrics` record (`XapiHostMetricsRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiHostMetricsRecord {
    #[serde(default)]
    pub live: bool,
}

/// XAPI `VM` record (`XapiVmRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiVmRecord {
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub name_label: String,
    #[serde(default)]
    pub power_state: String,
    #[serde(default)]
    pub is_control_domain: bool,
    #[serde(default)]
    pub is_a_template: bool,
    #[serde(default)]
    pub is_a_snapshot: bool,
    #[serde(default)]
    pub snapshot_of: String,
    #[serde(default)]
    pub resident_on: String,
    #[serde(default)]
    pub metrics: String,
    #[serde(
        rename = "VCPUs_max",
        default,
        deserialize_with = "de_string_or_number_to_f64"
    )]
    pub vcpus_max: f64,
    #[serde(
        rename = "VCPUs_at_startup",
        default,
        deserialize_with = "de_string_or_number_to_f64"
    )]
    pub vcpus_at_startup: f64,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// XAPI `VM_metrics` record (`XapiVmMetricsRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiVmMetricsRecord {
    #[serde(default)]
    pub start_time: String,
}

/// XAPI `SR` record (`XapiSrRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiSrRecord {
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub name_label: String,
    #[serde(rename = "type", default)]
    pub sr_type: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default, deserialize_with = "de_string_or_number_to_f64")]
    pub physical_size: f64,
    #[serde(default, deserialize_with = "de_string_or_number_to_f64")]
    pub physical_utilisation: f64,
    #[serde(default, deserialize_with = "de_string_or_number_to_f64")]
    pub virtual_allocation: f64,
    #[serde(default)]
    pub shared: bool,
    #[serde(rename = "PBDs", default)]
    pub pbds: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// XAPI `PBD` record (`XapiPbdRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiPbdRecord {
    #[serde(default)]
    pub host: String,
    #[serde(rename = "SR", default)]
    pub sr: String,
}

/// XAPI `VDI` record (`XapiVdiRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiVdiRecord {
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub name_label: String,
    #[serde(rename = "SR", default)]
    pub sr: String,
    #[serde(rename = "VBDs", default)]
    pub vbds: Vec<String>,
    #[serde(default, deserialize_with = "de_string_or_number_to_f64")]
    pub virtual_size: f64,
    #[serde(default, deserialize_with = "de_string_or_number_to_f64")]
    pub physical_utilisation: f64,
    #[serde(default)]
    pub is_a_snapshot: bool,
    #[serde(default)]
    pub snapshot_of: String,
    #[serde(default = "default_true")]
    pub managed: bool,
}

fn default_true() -> bool {
    true
}

/// XAPI `VBD` record (`XapiVbdRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiVbdRecord {
    #[serde(rename = "VM", default)]
    pub vm: String,
    #[serde(rename = "VDI", default)]
    pub vdi: String,
    #[serde(default)]
    pub device: String,
}

/// XAPI `VIF` record (`XapiVifRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiVifRecord {
    #[serde(rename = "VM", default)]
    pub vm: String,
    #[serde(default)]
    pub network: String,
    #[serde(default)]
    pub device: String,
}

/// XAPI `PIF` record (`XapiPifRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiPifRecord {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub network: String,
    #[serde(default)]
    pub device: String,
}

/// XAPI `network` record (`XapiNetworkRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct XapiNetworkRecord {
    #[serde(default)]
    pub name_label: String,
}

/// One host's raw `/rrd_updates` JSON body (`{ hostUuid, text }`).
#[derive(Debug, Clone)]
pub struct HostRrdText {
    /// Host XAPI UUID.
    pub host_uuid: String,
    /// Raw JSON (or pre-23.31 JSON-with-bare-NaN) body.
    pub text: String,
}

/// Complete pool records + host RRDs snapshot (`XapiPoolSnapshot`).
#[derive(Debug, Clone, Default)]
pub struct XapiPoolSnapshot {
    pub pools: BTreeMap<String, XapiPoolRecord>,
    pub hosts: BTreeMap<String, XapiHostRecord>,
    pub host_metrics: BTreeMap<String, XapiHostMetricsRecord>,
    pub vms: BTreeMap<String, XapiVmRecord>,
    pub vm_metrics: BTreeMap<String, XapiVmMetricsRecord>,
    pub srs: BTreeMap<String, XapiSrRecord>,
    pub pbds: BTreeMap<String, XapiPbdRecord>,
    pub vdis: BTreeMap<String, XapiVdiRecord>,
    pub vbds: BTreeMap<String, XapiVbdRecord>,
    pub vifs: BTreeMap<String, XapiVifRecord>,
    pub pifs: BTreeMap<String, XapiPifRecord>,
    pub networks: BTreeMap<String, XapiNetworkRecord>,
    pub rrds: Vec<HostRrdText>,
    pub now_seconds: i64,
}

/// One formatted OpenMetrics series (`FormattedMetric`).
#[derive(Debug, Clone)]
pub struct FormattedMetric {
    pub name: String,
    pub help: String,
    pub metric_type: OpenMetricsType,
    /// Ordered label pairs (preserving plugin insertion order).
    pub labels: Vec<(String, String)>,
    pub value: f64,
    pub timestamp: Option<f64>,
}

impl FormattedMetric {
    fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

fn set_label(labels: &mut Vec<(String, String)>, key: &str, value: String) {
    if let Some((_, existing)) = labels.iter_mut().find(|(k, _)| k == key) {
        *existing = value;
    } else {
        labels.push((key.to_string(), value));
    }
}

/// Parsed RRD legend `<CF>:<objectType>:<uuid>:<metricName>` (`ParsedLegend`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLegend {
    pub object_type: &'static str,
    pub uuid: String,
    pub metric_name: String,
}

/// Parses an RRD legend entry (`parseRrdLegend`).
pub fn parse_rrd_legend(legend: &str) -> Option<ParsedLegend> {
    let mut parts = legend.splitn(4, ':');
    let cf = parts.next()?;
    if cf.is_empty() || !cf.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let obj_type = match parts.next()? {
        "host" => "host",
        "vm" => "vm",
        "sr" => "sr",
        _ => return None,
    };
    let uuid = parts.next()?;
    let metric_name = parts.next()?;
    if uuid.is_empty() || metric_name.is_empty() {
        return None;
    }
    Some(ParsedLegend {
        object_type: obj_type,
        uuid: uuid.to_string(),
        metric_name: metric_name.to_string(),
    })
}

/// Parses an RRD value (`parseRrdNumber`: handles numbers and stringified numbers).
pub fn parse_rrd_number(value: &Value) -> Option<f64> {
    let num = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok()?
        }
        _ => return None,
    };
    num.is_finite().then_some(num)
}

/// Parsed RRD updates structure (`parseRrdText`).
#[derive(Debug, Clone)]
pub struct ParsedRrd {
    pub legend: Vec<String>,
    pub data: Vec<ParsedRrdRow>,
}

/// One row of `/rrd_updates` data.
#[derive(Debug, Clone)]
pub struct ParsedRrdRow {
    pub t: f64,
    pub values: Vec<Value>,
}

/// Quotes bare `NaN`, `Infinity`, and `-Infinity` tokens outside JSON strings (pre-XAPI 23.31).
fn quote_bare_non_finite_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut in_string = false;
    while i < bytes.len() {
        if in_string {
            let mut rest = text[i..].chars();
            let Some(ch) = rest.next() else {
                break;
            };
            // A quote after a backslash does not end the string.
            let escaped = if ch == '\\' { rest.next() } else { None };
            for copied in std::iter::once(ch).chain(escaped) {
                out.push(copied);
                i += copied.len_utf8();
            }
            in_string = ch != '"';
            continue;
        }
        if bytes[i] == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
            continue;
        }
        let rest = &text[i..];
        let matched = if rest.starts_with("-Infinity") {
            Some("-Infinity")
        } else if rest.starts_with("Infinity") {
            Some("Infinity")
        } else if rest.starts_with("NaN") {
            Some("NaN")
        } else {
            None
        };
        if let Some(tok) = matched {
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let next_idx = i + tok.len();
            let next_ok = next_idx >= bytes.len() || !bytes[next_idx].is_ascii_alphanumeric();
            if prev_ok && next_ok {
                out.push('"');
                out.push_str(tok);
                out.push('"');
                i += tok.len();
                continue;
            }
        }
        let ch_len = rest.chars().next().map_or(1, char::len_utf8);
        out.push_str(&text[i..i + ch_len]);
        i += ch_len;
    }
    out
}

/// Parses an `/rrd_updates` JSON payload, falling back to quoting bare `NaN`/`Infinity`.
pub fn parse_rrd_text(text: &str) -> Option<ParsedRrd> {
    let parsed: Value = serde_json::from_str(text)
        .or_else(|_| serde_json::from_str(&quote_bare_non_finite_json(text)))
        .ok()?;
    let obj = parsed.as_object()?;
    let legend: Vec<String> = obj
        .get("meta")
        .and_then(|m| m.get("legend"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|v| {
                    v.as_str()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| v.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let data: Vec<ParsedRrdRow> = obj
        .get("data")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let row_obj = row.as_object()?;
                    let t = parse_rrd_number(row_obj.get("t")?)?;
                    let values = row_obj
                        .get("values")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    Some(ParsedRrdRow { t, values })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(ParsedRrd { legend, data })
}

/// Indexes SR UUID prefix & suffix truncations (8, 12, 16, 20 chars); collisions resolve to `None`.
pub fn index_sr_uuid_truncations(uuid: &str, index: &mut HashMap<String, Option<String>>) {
    for &len in SR_UUID_TRUNCATIONS {
        if uuid.len() < len {
            continue;
        }
        let truncations = [uuid.get(..len), uuid.get(uuid.len() - len..)];
        for trunc in truncations.into_iter().flatten() {
            match index.get(trunc) {
                None => {
                    index.insert(trunc.to_string(), Some(uuid.to_string()));
                }
                Some(Some(existing)) if existing != uuid => {
                    index.insert(trunc.to_string(), None);
                }
                _ => {}
            }
        }
    }
}

/// Parses an XAPI DateTime (`"20261126T04:20:30Z"`, ISO-8601, or numeric seconds) into Unix seconds.
pub fn to_unix_seconds(value: Option<&str>) -> Option<i64> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(num) = text.parse::<f64>() {
        let secs = num.trunc() as i64;
        return (num.is_finite() && secs > 0).then_some(secs);
    }
    if let Some(dt) = parse_xapi_datetime_str(text) {
        let ts = dt.timestamp();
        return (ts > 0).then_some(ts);
    }
    None
}

/// Parses an XAPI compact (`"20261126T04:20:30Z"`) or ISO-8601 timestamp into UTC [`DateTime`].
pub fn parse_xapi_datetime_str(raw: &str) -> Option<DateTime<chrono::Utc>> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    // Try compact YYYYMMDDTHH:MM:SS[Z|±HH[:]MM]
    if text.len() >= 17 && text.as_bytes().get(8) == Some(&b'T') {
        let date_part = &text[..8];
        if date_part.bytes().all(|b| b.is_ascii_digit()) {
            let y = &date_part[0..4];
            let mo = &date_part[4..6];
            let d = &date_part[6..8];
            let time_and_zone = &text[9..];
            let iso = if time_and_zone.ends_with('Z') {
                format!("{y}-{mo}-{d}T{time_and_zone}")
            } else if let Some(sign_pos) = time_and_zone
                .rfind('+')
                .or_else(|| time_and_zone.rfind('-'))
            {
                let (t_part, z_part) = time_and_zone.split_at(sign_pos);
                let z_norm = match z_part.split_at_checked(3) {
                    Some((hours, minutes)) if minutes.len() == 2 && !z_part.contains(':') => {
                        format!("{hours}:{minutes}")
                    }
                    _ => z_part.to_string(),
                };
                format!("{y}-{mo}-{d}T{t_part}{z_norm}")
            } else {
                format!("{y}-{mo}-{d}T{time_and_zone}Z")
            };
            if let Ok(dt) = DateTime::parse_from_rfc3339(&iso) {
                let utc = dt.with_timezone(&chrono::Utc);
                return (utc.timestamp_millis() > 0).then_some(utc);
            }
        }
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.with_timezone(&chrono::Utc))
        .filter(|dt| dt.timestamp_millis() > 0)
}

/// Serializes unique non-empty sorted tags joined by `","` (`serializeTags`).
pub fn serialize_tags(tags: &[String]) -> String {
    let unique: BTreeSet<&str> = tags
        .iter()
        .map(String::as_str)
        .filter(|t| !t.trim().is_empty())
        .collect();
    unique.into_iter().collect::<Vec<_>>().join(",")
}

fn add_tags_label(labels: &mut Vec<(String, String)>, tags: &[String]) {
    let serialized = serialize_tags(tags);
    if !serialized.is_empty() {
        set_label(labels, "tags", serialized);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XoVmType {
    Vm,
    Controller,
    Template,
    Snapshot,
}

fn get_vm_type(vm: &XapiVmRecord, vms: &BTreeMap<String, XapiVmRecord>) -> XoVmType {
    if vm.is_control_domain {
        return XoVmType::Controller;
    }
    if vm.is_a_snapshot
        || (!vm.snapshot_of.is_empty()
            && vm.snapshot_of != NULL_REF
            && vms.contains_key(&vm.snapshot_of))
    {
        return XoVmType::Snapshot;
    }
    if vm.is_a_template {
        return XoVmType::Template;
    }
    XoVmType::Vm
}

fn is_plain_vdi(vdi: &XapiVdiRecord, vdis: &BTreeMap<String, XapiVdiRecord>) -> bool {
    if vdi.is_a_snapshot
        || (!vdi.snapshot_of.is_empty()
            && vdi.snapshot_of != NULL_REF
            && vdis.contains_key(&vdi.snapshot_of))
    {
        return false;
    }
    vdi.managed
}

/// Resolves the pool UUID and `xo-server`-compatible pool name (falling back to master name).
pub fn get_xo_pool_name(snapshot: &XapiPoolSnapshot) -> (String, String) {
    let Some(pool) = snapshot.pools.values().next() else {
        return (String::new(), String::new());
    };
    let master_name = snapshot
        .hosts
        .get(&pool.master)
        .map(|h| h.name_label.as_str())
        .unwrap_or("");
    let pool_name = if pool.name_label.is_empty() {
        master_name.to_string()
    } else {
        pool.name_label.clone()
    };
    (pool.uuid.clone(), pool_name)
}

fn get_host_power_state(
    host: &XapiHostRecord,
    host_metrics: &BTreeMap<String, XapiHostMetricsRecord>,
) -> &'static str {
    match host_metrics.get(&host.metrics) {
        None => "Unknown",
        Some(m) if m.live => "Running",
        Some(_) => "Halted",
    }
}

struct VmLabelInfo {
    name_label: String,
    is_control_domain: bool,
    vbd_device_to_vdi_name: HashMap<String, String>,
    vbd_device_to_vdi_uuid: HashMap<String, String>,
    vif_index_to_network_name: HashMap<String, String>,
    start_time: Option<i64>,
    power_state: String,
    vcpus: f64,
    pool_id: String,
    pool_name: String,
    tags: Vec<String>,
}

struct HostLabelInfo {
    name_label: String,
    pif_device_to_network_name: HashMap<String, String>,
    start_time: Option<i64>,
    tags: Vec<String>,
}

struct SrLabelInfo {
    name_label: String,
    sr_type: String,
}

struct LabelLookupData {
    vms: BTreeMap<String, VmLabelInfo>,
    hosts: HashMap<String, HostLabelInfo>,
    srs: HashMap<String, SrLabelInfo>,
    sr_truncated_to_uuid: HashMap<String, Option<String>>,
    vdi_uuid_to_sr_uuid: HashMap<String, String>,
}

fn build_label_lookups(
    snapshot: &XapiPoolSnapshot,
    pool_id: &str,
    pool_name: &str,
) -> LabelLookupData {
    let mut lookups = LabelLookupData {
        vms: BTreeMap::new(),
        hosts: HashMap::new(),
        srs: HashMap::new(),
        sr_truncated_to_uuid: HashMap::new(),
        vdi_uuid_to_sr_uuid: HashMap::new(),
    };

    let network_name_by_ref: HashMap<&str, &str> = snapshot
        .networks
        .iter()
        .map(|(r, n)| (r.as_str(), n.name_label.as_str()))
        .collect();

    let mut vdi_by_ref: HashMap<&str, (&str, &str)> = HashMap::new();
    for (r, vdi) in &snapshot.vdis {
        if !is_plain_vdi(vdi, &snapshot.vdis) {
            continue;
        }
        vdi_by_ref.insert(r.as_str(), (vdi.name_label.as_str(), vdi.uuid.as_str()));
        if let Some(sr) = snapshot.srs.get(&vdi.sr) {
            lookups
                .vdi_uuid_to_sr_uuid
                .insert(vdi.uuid.clone(), sr.uuid.clone());
        }
    }

    let mut vbd_map: HashMap<&str, HashMap<&str, (&str, &str)>> = HashMap::new();
    for vbd in snapshot.vbds.values() {
        if vbd.device.is_empty() || vbd.vdi.is_empty() || vbd.vdi == NULL_REF {
            continue;
        }
        if let Some(&vdi) = vdi_by_ref.get(vbd.vdi.as_str()) {
            vbd_map
                .entry(vbd.vm.as_str())
                .or_default()
                .insert(vbd.device.as_str(), vdi);
        }
    }

    let mut vif_map: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    for vif in snapshot.vifs.values() {
        if vif.vm.is_empty() || vif.vm == NULL_REF {
            continue;
        }
        if let Some(&net_name) = network_name_by_ref.get(vif.network.as_str()) {
            vif_map
                .entry(vif.vm.as_str())
                .or_default()
                .insert(vif.device.as_str(), net_name);
        }
    }

    let mut pif_map: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    for pif in snapshot.pifs.values() {
        if let Some(&net_name) = network_name_by_ref.get(pif.network.as_str()) {
            pif_map
                .entry(pif.host.as_str())
                .or_default()
                .insert(pif.device.as_str(), net_name);
        }
    }

    for (r, vm) in &snapshot.vms {
        let vm_type = get_vm_type(vm, &snapshot.vms);
        if !matches!(vm_type, XoVmType::Vm | XoVmType::Controller) {
            continue;
        }
        let mut vbd_name = HashMap::new();
        let mut vbd_uuid = HashMap::new();
        if let Some(devs) = vbd_map.get(r.as_str()) {
            for (&dev, &(name, uuid)) in devs {
                vbd_name.insert(dev.to_string(), name.to_string());
                vbd_uuid.insert(dev.to_string(), uuid.to_string());
            }
        }
        let mut vif_nets = HashMap::new();
        if let Some(vifs) = vif_map.get(r.as_str()) {
            for (&idx, &net_name) in vifs {
                vif_nets.insert(idx.to_string(), net_name.to_string());
            }
        }
        let start_time = snapshot
            .vm_metrics
            .get(&vm.metrics)
            .and_then(|m| to_unix_seconds(Some(&m.start_time)));
        let vcpus = if vm.vcpus_max > 0.0 {
            vm.vcpus_max
        } else if vm.vcpus_at_startup > 0.0 {
            vm.vcpus_at_startup
        } else {
            1.0
        };
        lookups.vms.insert(
            vm.uuid.clone(),
            VmLabelInfo {
                name_label: vm.name_label.clone(),
                is_control_domain: vm_type == XoVmType::Controller,
                vbd_device_to_vdi_name: vbd_name,
                vbd_device_to_vdi_uuid: vbd_uuid,
                vif_index_to_network_name: vif_nets,
                start_time,
                power_state: vm.power_state.clone(),
                vcpus,
                pool_id: pool_id.to_string(),
                pool_name: pool_name.to_string(),
                tags: vm.tags.clone(),
            },
        );
    }

    for (r, host) in &snapshot.hosts {
        let mut pif_nets = HashMap::new();
        if let Some(pifs) = pif_map.get(r.as_str()) {
            for (&dev, &net_name) in pifs {
                pif_nets.insert(dev.to_string(), net_name.to_string());
            }
        }
        lookups.hosts.insert(
            host.uuid.clone(),
            HostLabelInfo {
                name_label: host.name_label.clone(),
                pif_device_to_network_name: pif_nets,
                start_time: to_unix_seconds(host.other_config.get("boot_time").map(String::as_str)),
                tags: host.tags.clone(),
            },
        );
    }

    for sr in snapshot.srs.values() {
        lookups.srs.insert(
            sr.uuid.clone(),
            SrLabelInfo {
                name_label: sr.name_label.clone(),
                sr_type: sr.sr_type.clone(),
            },
        );
        index_sr_uuid_truncations(&sr.uuid, &mut lookups.sr_truncated_to_uuid);
    }

    lookups
}

struct MatchedMetric {
    open_metric_name: &'static str,
    metric_type: OpenMetricsType,
    help: &'static str,
    value: f64,
    extracted: Vec<(&'static str, String)>,
}

fn match_host_metric(name: &str, v: f64) -> Option<MatchedMetric> {
    let mk = |open_metric_name: &'static str,
              metric_type: OpenMetricsType,
              help: &'static str,
              value: f64,
              extracted: Vec<(&'static str, String)>| {
        Some(MatchedMetric {
            open_metric_name,
            metric_type,
            help,
            value,
            extracted,
        })
    };
    match name {
        "loadavg" => {
            return mk(
                "host_load_average",
                OpenMetricsType::Gauge,
                "Host load average",
                v,
                vec![],
            )
        }
        "memory_free_kib" => {
            return mk(
                "host_memory_free_bytes",
                OpenMetricsType::Gauge,
                "Host free memory in bytes",
                v * 1024.0,
                vec![],
            )
        }
        "memory_total_kib" => {
            return mk(
                "host_memory_total_bytes",
                OpenMetricsType::Gauge,
                "Host total memory in bytes",
                v * 1024.0,
                vec![],
            )
        }
        "cpu_avg" => {
            return mk(
                "host_cpu_average",
                OpenMetricsType::Gauge,
                "Host average CPU usage ratio",
                v,
                vec![],
            )
        }
        "pif_aggr_rx" => {
            return mk(
                "host_network_aggregated_receive_bytes",
                OpenMetricsType::Gauge,
                "Aggregated received bytes per second",
                v,
                vec![],
            )
        }
        "pif_aggr_tx" => {
            return mk(
                "host_network_aggregated_transmit_bytes",
                OpenMetricsType::Gauge,
                "Aggregated transmitted bytes per second",
                v,
                vec![],
            )
        }
        "DCMI-power-reading" => {
            return mk(
                "host_power_consumption_watts",
                OpenMetricsType::Gauge,
                "Host power consumption in watts (DCMI)",
                v,
                vec![],
            )
        }
        "hostload" => {
            return mk(
                "host_load",
                OpenMetricsType::Gauge,
                "Normalized host load",
                v,
                vec![],
            )
        }
        "memory_reclaimed" => {
            return mk(
                "host_memory_reclaimed_bytes",
                OpenMetricsType::Gauge,
                "Reclaimed host memory in bytes",
                v * 1024.0,
                vec![],
            )
        }
        "memory_reclaimed_max" => {
            return mk(
                "host_memory_reclaimed_max_bytes",
                OpenMetricsType::Gauge,
                "Maximum reclaimable host memory in bytes",
                v * 1024.0,
                vec![],
            )
        }
        "running_vcpus" => {
            return mk(
                "host_running_vcpus",
                OpenMetricsType::Gauge,
                "Total number of running vCPUs",
                v,
                vec![],
            )
        }
        _ => {}
    }

    if let Some(core) = name.strip_prefix("cpu") {
        if !core.is_empty() && core.bytes().all(|b| b.is_ascii_digit()) {
            return mk(
                "host_cpu_core_usage",
                OpenMetricsType::Gauge,
                "Host CPU core usage ratio",
                v,
                vec![("core", core.to_string())],
            );
        }
    }
    if let Some(mid) = name
        .strip_prefix("pif_")
        .and_then(|s| s.strip_suffix("_rx"))
    {
        if !mid.is_empty() {
            return mk(
                "host_network_receive_bytes_total",
                OpenMetricsType::Counter,
                "Host network interface received bytes",
                v,
                vec![("interface", mid.to_string())],
            );
        }
    }
    if let Some(mid) = name
        .strip_prefix("pif_")
        .and_then(|s| s.strip_suffix("_tx"))
    {
        if !mid.is_empty() {
            return mk(
                "host_network_transmit_bytes_total",
                OpenMetricsType::Counter,
                "Host network interface transmitted bytes",
                v,
                vec![("interface", mid.to_string())],
            );
        }
    }
    if let Some(sr) = name.strip_prefix("iops_read_").filter(|s| !s.is_empty()) {
        return mk(
            "host_disk_iops_read",
            OpenMetricsType::Gauge,
            "Host disk read IOPS",
            v,
            vec![("sr", sr.to_string())],
        );
    }
    if let Some(sr) = name.strip_prefix("iops_write_").filter(|s| !s.is_empty()) {
        return mk(
            "host_disk_iops_write",
            OpenMetricsType::Gauge,
            "Host disk write IOPS",
            v,
            vec![("sr", sr.to_string())],
        );
    }
    if let Some(sr) = name
        .strip_prefix("io_throughput_read_")
        .filter(|s| !s.is_empty())
    {
        return mk(
            "host_disk_throughput_read_bytes",
            OpenMetricsType::Gauge,
            "Host disk read throughput in bytes per second",
            v * MIB,
            vec![("sr", sr.to_string())],
        );
    }
    if let Some(sr) = name
        .strip_prefix("io_throughput_write_")
        .filter(|s| !s.is_empty())
    {
        return mk(
            "host_disk_throughput_write_bytes",
            OpenMetricsType::Gauge,
            "Host disk write throughput in bytes per second",
            v * MIB,
            vec![("sr", sr.to_string())],
        );
    }
    if let Some(sr) = name.strip_prefix("read_latency_").filter(|s| !s.is_empty()) {
        return mk(
            "host_disk_read_latency_seconds",
            OpenMetricsType::Gauge,
            "Host disk read latency in seconds",
            v / 1e6,
            vec![("sr", sr.to_string())],
        );
    }
    if let Some(sr) = name
        .strip_prefix("write_latency_")
        .filter(|s| !s.is_empty())
    {
        return mk(
            "host_disk_write_latency_seconds",
            OpenMetricsType::Gauge,
            "Host disk write latency in seconds",
            v / 1e6,
            vec![("sr", sr.to_string())],
        );
    }
    if let Some(sr) = name.strip_prefix("iowait_").filter(|s| !s.is_empty()) {
        return mk(
            "host_disk_iowait",
            OpenMetricsType::Gauge,
            "Host disk IO wait ratio",
            v,
            vec![("sr", sr.to_string())],
        );
    }
    if let Some(sr) = name.strip_prefix("iops_total_").filter(|s| !s.is_empty()) {
        return mk(
            "host_disk_iops_total",
            OpenMetricsType::Gauge,
            "Total IOPS (read + write) per SR",
            v,
            vec![("sr", sr.to_string())],
        );
    }
    if let Some(sr) = name
        .strip_prefix("io_throughput_total_")
        .filter(|s| !s.is_empty())
    {
        return mk(
            "host_disk_throughput_total_bytes",
            OpenMetricsType::Gauge,
            "Total I/O throughput per SR in bytes per second",
            v * MIB,
            vec![("sr", sr.to_string())],
        );
    }
    if let Some(sr) = name.strip_prefix("latency_").filter(|s| !s.is_empty()) {
        return mk(
            "host_disk_latency_seconds",
            OpenMetricsType::Gauge,
            "Combined I/O latency per SR in seconds",
            v / 1e6,
            vec![("sr", sr.to_string())],
        );
    }
    None
}

fn match_vm_metric(name: &str, v: f64) -> Option<MatchedMetric> {
    let mk = |open_metric_name: &'static str,
              metric_type: OpenMetricsType,
              help: &'static str,
              value: f64,
              extracted: Vec<(&'static str, String)>| {
        Some(MatchedMetric {
            open_metric_name,
            metric_type,
            help,
            value,
            extracted,
        })
    };

    // Order matches VM_METRICS table in XapiOpenMetrics.ts (first match wins).
    if name.ends_with("memory") {
        return mk(
            "vm_memory_bytes",
            OpenMetricsType::Gauge,
            "VM memory usage in bytes",
            v,
            vec![],
        );
    }
    match name {
        "memory_internal_free" => {
            return mk(
                "vm_memory_internal_free_bytes",
                OpenMetricsType::Gauge,
                "VM internal free memory in bytes",
                v * 1024.0,
                vec![],
            )
        }
        "memory_target" => {
            return mk(
                "vm_memory_target_bytes",
                OpenMetricsType::Gauge,
                "VM memory target in bytes",
                v,
                vec![],
            )
        }
        "cpu_usage" => {
            return mk(
                "vm_cpu_usage",
                OpenMetricsType::Gauge,
                "VM CPU usage ratio",
                v,
                vec![],
            )
        }
        "runstate_fullrun" => {
            return mk(
                "vm_runstate_fullrun",
                OpenMetricsType::Gauge,
                "VM runstate fullrun ratio",
                v,
                vec![],
            )
        }
        "runstate_full_contention" => {
            return mk(
                "vm_runstate_full_contention",
                OpenMetricsType::Gauge,
                "VM runstate full contention ratio",
                v,
                vec![],
            )
        }
        "runstate_partial_run" => {
            return mk(
                "vm_runstate_partial_run",
                OpenMetricsType::Gauge,
                "VM runstate partial run ratio",
                v,
                vec![],
            )
        }
        "runstate_partial_contention" => {
            return mk(
                "vm_runstate_partial_contention",
                OpenMetricsType::Gauge,
                "VM runstate partial contention ratio",
                v,
                vec![],
            )
        }
        "runstate_concurrency_hazard" => {
            return mk(
                "vm_runstate_concurrency_hazard",
                OpenMetricsType::Gauge,
                "VM runstate concurrency hazard ratio",
                v,
                vec![],
            )
        }
        "runstate_blocked" => {
            return mk(
                "vm_runstate_blocked",
                OpenMetricsType::Gauge,
                "VM runstate blocked ratio",
                v,
                vec![],
            )
        }
        _ => {}
    }

    if let Some(core) = name.strip_prefix("cpu") {
        if !core.is_empty() && core.bytes().all(|b| b.is_ascii_digit()) {
            return mk(
                "vm_cpu_core_usage",
                OpenMetricsType::Gauge,
                "VM CPU core usage ratio",
                v,
                vec![("core", core.to_string())],
            );
        }
    }
    if let Some(rest) = name.strip_prefix("vif_") {
        if let Some(idx) = rest
            .strip_suffix("_rx")
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            return mk(
                "vm_network_receive_bytes_total",
                OpenMetricsType::Counter,
                "VM network interface received bytes",
                v,
                vec![("vif", idx.to_string())],
            );
        }
        if let Some(idx) = rest
            .strip_suffix("_tx")
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            return mk(
                "vm_network_transmit_bytes_total",
                OpenMetricsType::Counter,
                "VM network interface transmitted bytes",
                v,
                vec![("vif", idx.to_string())],
            );
        }
        if let Some(idx) = rest
            .strip_suffix("_rx_errors")
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            return mk(
                "vm_network_receive_errors_total",
                OpenMetricsType::Counter,
                "VM network interface receive errors",
                v,
                vec![("vif", idx.to_string())],
            );
        }
        if let Some(idx) = rest
            .strip_suffix("_tx_errors")
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            return mk(
                "vm_network_transmit_errors_total",
                OpenMetricsType::Counter,
                "VM network interface transmit errors",
                v,
                vec![("vif", idx.to_string())],
            );
        }
    }
    if let Some(rest) = name.strip_prefix("vbd_xvd") {
        let mut chars = rest.chars();
        if let Some(letter) = chars.next() {
            let dev = format!("xvd{letter}");
            let suffix = chars.as_str();
            return match suffix {
                "_read" => mk(
                    "vm_disk_read_bytes_total",
                    OpenMetricsType::Counter,
                    "VM disk read bytes",
                    v,
                    vec![("device", dev)],
                ),
                "_write" => mk(
                    "vm_disk_write_bytes_total",
                    OpenMetricsType::Counter,
                    "VM disk write bytes",
                    v,
                    vec![("device", dev)],
                ),
                "_iops_read" => mk(
                    "vm_disk_iops_read",
                    OpenMetricsType::Gauge,
                    "VM disk read IOPS",
                    v,
                    vec![("device", dev)],
                ),
                "_iops_write" => mk(
                    "vm_disk_iops_write",
                    OpenMetricsType::Gauge,
                    "VM disk write IOPS",
                    v,
                    vec![("device", dev)],
                ),
                "_iops_total" => mk(
                    "vm_disk_iops_total",
                    OpenMetricsType::Gauge,
                    "VM disk total IOPS",
                    v,
                    vec![("device", dev)],
                ),
                "_read_latency" => mk(
                    "vm_disk_read_latency_seconds",
                    OpenMetricsType::Gauge,
                    "VM disk read latency in seconds",
                    v / 1e6,
                    vec![("device", dev)],
                ),
                "_write_latency" => mk(
                    "vm_disk_write_latency_seconds",
                    OpenMetricsType::Gauge,
                    "VM disk write latency in seconds",
                    v / 1e6,
                    vec![("device", dev)],
                ),
                "_io_throughput_read" => mk(
                    "vm_disk_throughput_read_bytes",
                    OpenMetricsType::Gauge,
                    "VM disk read throughput in bytes per second",
                    v * MIB,
                    vec![("device", dev)],
                ),
                "_io_throughput_write" => mk(
                    "vm_disk_throughput_write_bytes",
                    OpenMetricsType::Gauge,
                    "VM disk write throughput in bytes per second",
                    v * MIB,
                    vec![("device", dev)],
                ),
                "_io_throughput_total" => mk(
                    "vm_disk_throughput_total_bytes",
                    OpenMetricsType::Gauge,
                    "VM disk total throughput in bytes per second",
                    v * MIB,
                    vec![("device", dev)],
                ),
                "_latency" => mk(
                    "vm_disk_latency_seconds",
                    OpenMetricsType::Gauge,
                    "VM disk average IO latency in seconds",
                    v / 1e6,
                    vec![("device", dev)],
                ),
                "_iowait" => mk(
                    "vm_disk_iowait",
                    OpenMetricsType::Gauge,
                    "VM disk IO wait ratio",
                    v,
                    vec![("device", dev)],
                ),
                "_inflight" => mk(
                    "vm_disk_inflight",
                    OpenMetricsType::Gauge,
                    "VM disk inflight operations",
                    v,
                    vec![("device", dev)],
                ),
                "_avgqu_sz" => mk(
                    "vm_disk_queue_size",
                    OpenMetricsType::Gauge,
                    "VM disk average queue size",
                    v,
                    vec![("device", dev)],
                ),
                _ => None,
            };
        }
    }
    None
}

fn transform_rrd_metric(
    legend: &ParsedLegend,
    raw_value: f64,
    timestamp: f64,
    pool_id: &str,
    pool_label: &str,
    host_id: &str,
    lookups: &LabelLookupData,
) -> Option<FormattedMetric> {
    let matched = match legend.object_type {
        "host" => match_host_metric(&legend.metric_name, raw_value)?,
        "vm" => match_vm_metric(&legend.metric_name, raw_value)?,
        _ => return None,
    };

    let mut labels = vec![
        ("pool_id".to_string(), pool_id.to_string()),
        ("uuid".to_string(), legend.uuid.clone()),
        ("type".to_string(), legend.object_type.to_string()),
    ];
    if legend.object_type == "vm" && !host_id.is_empty() {
        set_label(&mut labels, "host_id", host_id.to_string());
    }
    if !pool_label.is_empty() {
        set_label(&mut labels, "pool_name", pool_label.to_string());
    }

    let extracted_val = |k: &str| -> Option<&str> {
        matched
            .extracted
            .iter()
            .find(|(ek, _)| *ek == k)
            .map(|(_, v)| v.as_str())
    };
    let mut object_tags: Option<&[String]> = None;

    if legend.object_type == "host" {
        if let Some(host_info) = lookups.hosts.get(&legend.uuid) {
            if !host_info.name_label.is_empty() {
                set_label(&mut labels, "host_name", host_info.name_label.clone());
            }
            object_tags = Some(&host_info.tags);
            if let Some(iface) = extracted_val("interface") {
                if let Some(net_name) = host_info.pif_device_to_network_name.get(iface) {
                    if !net_name.is_empty() {
                        set_label(&mut labels, "network_name", net_name.clone());
                    }
                }
            }
            if let Some(sr_trunc) = extracted_val("sr") {
                if let Some(Some(sr_uuid)) = lookups.sr_truncated_to_uuid.get(sr_trunc) {
                    set_label(&mut labels, "sr_uuid", sr_uuid.clone());
                    if let Some(sr_info) = lookups.srs.get(sr_uuid) {
                        if !sr_info.name_label.is_empty() {
                            set_label(&mut labels, "sr_name", sr_info.name_label.clone());
                        }
                        if !sr_info.sr_type.is_empty() {
                            set_label(&mut labels, "sr_type", sr_info.sr_type.clone());
                        }
                    }
                }
            }
        }
    }

    if legend.object_type == "vm" {
        if !host_id.is_empty() {
            if let Some(host_info) = lookups.hosts.get(host_id) {
                if !host_info.name_label.is_empty() {
                    set_label(&mut labels, "host_name", host_info.name_label.clone());
                }
            }
        }
        if let Some(vm_info) = lookups.vms.get(&legend.uuid) {
            if !vm_info.name_label.is_empty() {
                set_label(&mut labels, "vm_name", vm_info.name_label.clone());
            }
            set_label(
                &mut labels,
                "is_control_domain",
                if vm_info.is_control_domain {
                    "true".to_string()
                } else {
                    "false".to_string()
                },
            );
            object_tags = Some(&vm_info.tags);
            if let Some(dev) = extracted_val("device") {
                if let Some(vdi_name) = vm_info.vbd_device_to_vdi_name.get(dev) {
                    if !vdi_name.is_empty() {
                        set_label(&mut labels, "vdi_name", vdi_name.clone());
                    }
                }
                if let Some(vdi_uuid) = vm_info.vbd_device_to_vdi_uuid.get(dev) {
                    if let Some(sr_uuid) = lookups.vdi_uuid_to_sr_uuid.get(vdi_uuid) {
                        if let Some(sr_info) = lookups.srs.get(sr_uuid) {
                            if !sr_info.name_label.is_empty() {
                                set_label(&mut labels, "sr_name", sr_info.name_label.clone());
                            }
                            if !sr_info.sr_type.is_empty() {
                                set_label(&mut labels, "sr_type", sr_info.sr_type.clone());
                            }
                        }
                    }
                }
            }
            if let Some(vif) = extracted_val("vif") {
                if let Some(net_name) = vm_info.vif_index_to_network_name.get(vif) {
                    if !net_name.is_empty() {
                        set_label(&mut labels, "network_name", net_name.clone());
                    }
                }
            }
        }
    }

    for (k, v) in matched.extracted {
        set_label(&mut labels, k, v);
    }
    if let Some(tags) = object_tags {
        add_tags_label(&mut labels, tags);
    }

    Some(FormattedMetric {
        name: format!("xcp_{}", matched.open_metric_name),
        help: matched.help.to_string(),
        metric_type: matched.metric_type,
        labels,
        value: matched.value,
        timestamp: Some(timestamp),
    })
}

type CoreUsageSamples = BTreeMap<String, (f64, usize)>;
type VmCoreUsageByTimestamp = BTreeMap<i64, CoreUsageSamples>;

fn compute_vm_cpu_usage_fallback(metrics: &[FormattedMetric]) -> Vec<FormattedMetric> {
    let mut with_cpu_usage: HashSet<String> = HashSet::new();
    let mut cores: BTreeMap<String, VmCoreUsageByTimestamp> = BTreeMap::new();

    for (idx, metric) in metrics.iter().enumerate() {
        let Some(vm_uuid) = metric.label("uuid") else {
            continue;
        };
        if metric.label("type") != Some("vm") {
            continue;
        }
        if metric.name == "xcp_vm_cpu_usage" {
            with_cpu_usage.insert(vm_uuid.to_string());
        } else if metric.name == "xcp_vm_cpu_core_usage" {
            if let Some(core) = metric.label("core") {
                let ts = metric.timestamp.unwrap_or(0.0).round() as i64;
                cores
                    .entry(vm_uuid.to_string())
                    .or_default()
                    .entry(ts)
                    .or_default()
                    .insert(core.to_string(), (metric.value, idx));
            }
        }
    }

    let mut out = Vec::new();
    for (vm_uuid, by_time) in cores {
        if with_cpu_usage.contains(&vm_uuid) {
            continue;
        }
        for (ts, values) in by_time {
            if values.is_empty() {
                continue;
            }
            let sum: f64 = values.values().map(|(v, _)| *v).sum();
            let Some(&(_, sample_idx)) = values.values().next() else {
                continue;
            };
            let labels: Vec<(String, String)> = metrics[sample_idx]
                .labels
                .iter()
                .filter(|(k, _)| k != "core")
                .cloned()
                .collect();
            out.push(FormattedMetric {
                name: "xcp_vm_cpu_usage".to_string(),
                help: "VM CPU usage ratio (computed from per-core average)".to_string(),
                metric_type: OpenMetricsType::Gauge,
                labels,
                value: sum / (values.len() as f64),
                timestamp: Some(ts as f64),
            });
        }
    }
    out
}

const PER_RESOURCE_LABELS: &[&str] = &[
    "core",
    "device",
    "vdi_name",
    "sr_name",
    "sr_type",
    "vif",
    "network_name",
    "interface",
];

fn compute_vm_power_consumption(
    metrics: &[FormattedMetric],
    lookups: &LabelLookupData,
) -> Vec<FormattedMetric> {
    let mut host_power: BTreeMap<String, (f64, Option<f64>)> = BTreeMap::new();
    let mut guests_by_host: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    let mut cpu_by_vm: HashMap<String, (f64, Option<f64>)> = HashMap::new();

    for (idx, metric) in metrics.iter().enumerate() {
        let Some(uuid) = metric.label("uuid") else {
            continue;
        };
        if metric.label("type") == Some("host") && metric.name == "xcp_host_power_consumption_watts"
        {
            host_power.insert(uuid.to_string(), (metric.value, metric.timestamp));
            continue;
        }
        if metric.label("type") != Some("vm") {
            continue;
        }
        let Some(host_id) = metric.label("host_id").filter(|s| !s.is_empty()) else {
            continue;
        };
        if metric.label("is_control_domain") == Some("true") {
            continue;
        }
        guests_by_host
            .entry(host_id.to_string())
            .or_default()
            .entry(uuid.to_string())
            .or_insert(idx);
        if metric.name == "xcp_vm_cpu_usage" {
            cpu_by_vm.insert(uuid.to_string(), (metric.value, metric.timestamp));
        }
    }

    let mut out = Vec::new();
    for (host_id, (watts_total, power_ts)) in host_power {
        let Some(guests) = guests_by_host.get(&host_id) else {
            continue;
        };
        if guests.is_empty() {
            continue;
        }
        let mut loads: HashMap<&str, (f64, bool)> = HashMap::new();
        let mut total_load = 0.0_f64;
        for vm_uuid in guests.keys() {
            let cpu = cpu_by_vm.get(vm_uuid).map(|(v, _)| *v);
            let vcpus = lookups.vms.get(vm_uuid).map(|v| v.vcpus).unwrap_or(1.0);
            let load = cpu.unwrap_or(0.0) * vcpus;
            loads.insert(vm_uuid.as_str(), (load, cpu.is_some()));
            total_load += load;
        }
        let equal_split = total_load < 0.01;
        for (vm_uuid, &rep_idx) in guests {
            let (load, complete) = loads.get(vm_uuid.as_str()).copied().unwrap_or((0.0, false));
            let watts = if equal_split {
                watts_total / (guests.len() as f64)
            } else {
                (watts_total * load) / total_load
            };
            let mut labels: Vec<(String, String)> = metrics[rep_idx]
                .labels
                .iter()
                .filter(|(k, _)| !PER_RESOURCE_LABELS.contains(&k.as_str()))
                .cloned()
                .collect();
            set_label(&mut labels, "estimate", "true".to_string());
            if !complete {
                set_label(&mut labels, "data_complete", "false".to_string());
            }
            let ts = cpu_by_vm.get(vm_uuid).and_then(|(_, t)| *t).or(power_ts);
            out.push(FormattedMetric {
                name: "xcp_vm_power_consumption_watts".to_string(),
                help: "Estimated VM power consumption in watts (estimate, host power split by CPU load)".to_string(),
                metric_type: OpenMetricsType::Gauge,
                labels,
                value: watts,
                timestamp: ts,
            });
        }
    }
    out
}

/// Builds every OpenMetrics series matching `xo-server-openmetrics` (`buildXapiFormattedMetrics`).
pub fn build_xapi_formatted_metrics(snapshot: &XapiPoolSnapshot) -> Vec<FormattedMetric> {
    let (pool_id, pool_name) = get_xo_pool_name(snapshot);
    if pool_id.is_empty() {
        return Vec::new();
    }

    let lookups = build_label_lookups(snapshot, &pool_id, &pool_name);
    let now = snapshot.now_seconds as f64;
    let mut all = Vec::new();

    // xcp_pool_connected: served without a timestamp so staleness tracking applies on failed reads.
    all.push(FormattedMetric {
        name: "xcp_pool_connected".to_string(),
        help: "Indicates if a pool is connected (1) or not (0)".to_string(),
        metric_type: OpenMetricsType::Gauge,
        labels: vec![
            ("pool_id".to_string(), pool_id.clone()),
            ("pool_name".to_string(), pool_name.clone()),
        ],
        value: 1.0,
        timestamp: None,
    });

    // Host + VM RRD series.
    let mut rrd_metrics = Vec::new();
    for rrd in &snapshot.rrds {
        let Some(parsed) = parse_rrd_text(&rrd.text) else {
            continue;
        };
        let Some(latest) = parsed.data.last() else {
            continue;
        };
        for (idx, raw_legend) in parsed.legend.iter().enumerate() {
            let Some(legend) = parse_rrd_legend(raw_legend) else {
                continue;
            };
            let Some(val) = latest.values.get(idx).and_then(parse_rrd_number) else {
                continue;
            };
            if let Some(metric) = transform_rrd_metric(
                &legend,
                val,
                latest.t,
                &pool_id,
                &pool_name,
                &rrd.host_uuid,
                &lookups,
            ) {
                rrd_metrics.push(metric);
            }
        }
    }

    let cpu_fallback = compute_vm_cpu_usage_fallback(&rrd_metrics);
    rrd_metrics.extend(cpu_fallback);
    let vm_power = compute_vm_power_consumption(&rrd_metrics, &lookups);
    rrd_metrics.extend(vm_power);
    rrd_metrics.sort_by(|a, b| {
        a.name.cmp(&b.name).then_with(|| {
            let la = serde_json::to_string(&a.labels).unwrap_or_default();
            let lb = serde_json::to_string(&b.labels).unwrap_or_default();
            la.cmp(&lb)
        })
    });
    all.extend(rrd_metrics);

    // Storage repositories.
    let mut host_uuid_by_ref: HashMap<&str, &str> = HashMap::new();
    let mut host_name_by_uuid: HashMap<&str, &str> = HashMap::new();
    for (r, host) in &snapshot.hosts {
        host_uuid_by_ref.insert(r.as_str(), host.uuid.as_str());
        host_name_by_uuid.insert(host.uuid.as_str(), host.name_label.as_str());
    }

    for sr in snapshot.srs.values() {
        let mut labels = vec![
            ("pool_id".to_string(), pool_id.clone()),
            ("sr_uuid".to_string(), sr.uuid.clone()),
            ("sr_name".to_string(), sr.name_label.clone()),
        ];
        if !pool_name.is_empty() {
            set_label(&mut labels, "pool_name", pool_name.clone());
        }
        set_label(&mut labels, "content_type", sr.content_type.clone());
        if !sr.sr_type.is_empty() {
            set_label(&mut labels, "sr_type", sr.sr_type.clone());
        }
        if !sr.shared {
            if let Some(first_pbd) = sr.pbds.first().and_then(|r| snapshot.pbds.get(r)) {
                if let Some(&host_uuid) = host_uuid_by_ref.get(first_pbd.host.as_str()) {
                    set_label(&mut labels, "host_id", host_uuid.to_string());
                    if let Some(&host_name) = host_name_by_uuid.get(host_uuid) {
                        set_label(&mut labels, "host_name", host_name.to_string());
                    }
                }
            }
        }
        add_tags_label(&mut labels, &sr.tags);

        all.push(FormattedMetric {
            name: "xcp_sr_virtual_size_bytes".to_string(),
            help: "SR virtual allocated size in bytes".to_string(),
            metric_type: OpenMetricsType::Gauge,
            labels: labels.clone(),
            value: sr.virtual_allocation,
            timestamp: Some(now),
        });
        all.push(FormattedMetric {
            name: "xcp_sr_physical_size_bytes".to_string(),
            help: "SR physical size in bytes".to_string(),
            metric_type: OpenMetricsType::Gauge,
            labels: labels.clone(),
            value: sr.physical_size,
            timestamp: Some(now),
        });
        all.push(FormattedMetric {
            name: "xcp_sr_physical_usage_bytes".to_string(),
            help: "SR physical space used in bytes".to_string(),
            metric_type: OpenMetricsType::Gauge,
            labels,
            value: sr.physical_utilisation,
            timestamp: Some(now),
        });
    }

    // Plain VMs map for VDI attachment and VM status.
    let plain_vm_by_ref: BTreeMap<&str, &XapiVmRecord> = snapshot
        .vms
        .iter()
        .filter(|(_, vm)| get_vm_type(vm, &snapshot.vms) == XoVmType::Vm)
        .map(|(r, vm)| (r.as_str(), vm))
        .collect();

    // Virtual disks (plain VDIs).
    for vdi in snapshot.vdis.values() {
        if !is_plain_vdi(vdi, &snapshot.vdis) {
            continue;
        }
        let Some(sr) = snapshot.srs.get(&vdi.sr) else {
            continue;
        };
        let mut labels = vec![
            ("pool_id".to_string(), pool_id.clone()),
            ("sr_uuid".to_string(), sr.uuid.clone()),
            ("sr_name".to_string(), sr.name_label.clone()),
            ("vdi_uuid".to_string(), vdi.uuid.clone()),
            ("vdi_name".to_string(), vdi.name_label.clone()),
        ];
        if !pool_name.is_empty() {
            set_label(&mut labels, "pool_name", pool_name.clone());
        }
        if !sr.sr_type.is_empty() {
            set_label(&mut labels, "sr_type", sr.sr_type.clone());
        }
        for vbd_ref in &vdi.vbds {
            if let Some(vbd) = snapshot.vbds.get(vbd_ref) {
                if let Some(&vm) = plain_vm_by_ref.get(vbd.vm.as_str()) {
                    set_label(&mut labels, "vm_uuid", vm.uuid.clone());
                    set_label(&mut labels, "vm_name", vm.name_label.clone());
                    break;
                }
            }
        }
        all.push(FormattedMetric {
            name: "xcp_vdi_virtual_size_bytes".to_string(),
            help: "VDI virtual size in bytes".to_string(),
            metric_type: OpenMetricsType::Gauge,
            labels: labels.clone(),
            value: vdi.virtual_size,
            timestamp: Some(now),
        });
        all.push(FormattedMetric {
            name: "xcp_vdi_physical_usage_bytes".to_string(),
            help: "VDI physical space used in bytes (allocated on SR)".to_string(),
            metric_type: OpenMetricsType::Gauge,
            labels,
            value: vdi.physical_utilisation,
            timestamp: Some(now),
        });
    }

    // Host status.
    for host in snapshot.hosts.values() {
        let mut labels = vec![
            ("pool_id".to_string(), pool_id.clone()),
            ("uuid".to_string(), host.uuid.clone()),
            ("host_name".to_string(), host.name_label.clone()),
            (
                "power_state".to_string(),
                get_host_power_state(host, &snapshot.host_metrics).to_string(),
            ),
            ("enabled".to_string(), host.enabled.to_string()),
        ];
        if !pool_name.is_empty() {
            set_label(&mut labels, "pool_name", pool_name.clone());
        }
        add_tags_label(&mut labels, &host.tags);
        all.push(FormattedMetric {
            name: "xcp_host_status".to_string(),
            help: "Host status (1 = current state)".to_string(),
            metric_type: OpenMetricsType::Gauge,
            labels,
            value: 1.0,
            timestamp: Some(now),
        });
    }

    // Host uptime.
    for host in snapshot.hosts.values() {
        let Some(host_info) = lookups.hosts.get(&host.uuid) else {
            continue;
        };
        let Some(start_time) = host_info.start_time else {
            continue;
        };
        let mut labels = vec![
            ("pool_id".to_string(), pool_id.clone()),
            ("uuid".to_string(), host.uuid.clone()),
        ];
        if !pool_name.is_empty() {
            set_label(&mut labels, "pool_name", pool_name.clone());
        }
        if !host_info.name_label.is_empty() {
            set_label(&mut labels, "host_name", host_info.name_label.clone());
        }
        add_tags_label(&mut labels, &host_info.tags);
        all.push(FormattedMetric {
            name: "xcp_host_uptime_seconds".to_string(),
            help: "Host uptime in seconds since boot".to_string(),
            metric_type: OpenMetricsType::Gauge,
            labels,
            value: (snapshot.now_seconds - start_time) as f64,
            timestamp: Some(now),
        });
    }

    // VM status (excluding control domains, templates, snapshots).
    for vm in plain_vm_by_ref.values() {
        let mut labels = vec![
            ("pool_id".to_string(), pool_id.clone()),
            ("uuid".to_string(), vm.uuid.clone()),
            ("power_state".to_string(), vm.power_state.clone()),
        ];
        if !pool_name.is_empty() {
            set_label(&mut labels, "pool_name", pool_name.clone());
        }
        if !vm.name_label.is_empty() {
            set_label(&mut labels, "vm_name", vm.name_label.clone());
        }
        add_tags_label(&mut labels, &vm.tags);
        all.push(FormattedMetric {
            name: "xcp_vm_status".to_string(),
            help: "VM power state indicator (always 1; current state is carried by the power_state label)".to_string(),
            metric_type: OpenMetricsType::Gauge,
            labels,
            value: 1.0,
            timestamp: Some(now),
        });
    }

    // Running VM uptime.
    for (vm_uuid, vm_info) in &lookups.vms {
        if vm_info.is_control_domain || vm_info.power_state != "Running" {
            continue;
        }
        let Some(start_time) = vm_info.start_time else {
            continue;
        };
        let mut labels = vec![
            ("pool_id".to_string(), vm_info.pool_id.clone()),
            ("uuid".to_string(), vm_uuid.clone()),
        ];
        if !vm_info.pool_name.is_empty() {
            set_label(&mut labels, "pool_name", vm_info.pool_name.clone());
        }
        if !vm_info.name_label.is_empty() {
            set_label(&mut labels, "vm_name", vm_info.name_label.clone());
        }
        add_tags_label(&mut labels, &vm_info.tags);
        all.push(FormattedMetric {
            name: "xcp_vm_uptime_seconds".to_string(),
            help: "VM uptime in seconds since boot".to_string(),
            metric_type: OpenMetricsType::Gauge,
            labels,
            value: (snapshot.now_seconds - start_time).max(0) as f64,
            timestamp: Some(now),
        });
    }

    all
}

/// Converts [`FormattedMetric`] items into [`OpenMetricsSample`] entries (`toOpenMetricsSamples`).
pub fn to_openmetrics_samples(metrics: Vec<FormattedMetric>) -> Vec<OpenMetricsSample> {
    let mut families: HashMap<String, (String, OpenMetricsType)> = HashMap::new();
    for m in &metrics {
        families
            .entry(m.name.clone())
            .or_insert_with(|| (m.help.clone(), m.metric_type));
    }

    metrics
        .into_iter()
        .map(|m| {
            let (help, metric_type) = families
                .get(&m.name)
                .cloned()
                .unwrap_or((m.help, m.metric_type));
            let labels = m
                .labels
                .into_iter()
                .filter(|(_, v)| !v.is_empty())
                .collect();
            OpenMetricsSample {
                family: m.name.clone(),
                name: m.name,
                metric_type,
                help,
                labels,
                value: m.value,
                timestamp_seconds: m.timestamp,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pre_23_31_rrd_with_bare_nan_and_computes_vm_cpu_and_power() {
        let mut snap = XapiPoolSnapshot {
            now_seconds: 1_700_000_200,
            ..Default::default()
        };
        snap.pools.insert(
            "OpaqueRef:p1".to_string(),
            XapiPoolRecord {
                uuid: "pool-uuid-1".to_string(),
                name_label: String::new(), // falls back to master host name
                master: "OpaqueRef:h1".to_string(),
                ..Default::default()
            },
        );
        snap.hosts.insert(
            "OpaqueRef:h1".to_string(),
            XapiHostRecord {
                uuid: "host-uuid-1".to_string(),
                name_label: "xcp-host-01".to_string(),
                address: "10.0.0.10".to_string(),
                enabled: true,
                metrics: "OpaqueRef:hm1".to_string(),
                other_config: HashMap::from([("boot_time".to_string(), "1700000000".to_string())]),
                tags: vec!["prod".to_string()],
                ..Default::default()
            },
        );
        snap.host_metrics.insert(
            "OpaqueRef:hm1".to_string(),
            XapiHostMetricsRecord { live: true },
        );
        snap.vms.insert(
            "OpaqueRef:vm1".to_string(),
            XapiVmRecord {
                uuid: "vm-uuid-1".to_string(),
                name_label: "web-01".to_string(),
                power_state: "Running".to_string(),
                metrics: "OpaqueRef:vmm1".to_string(),
                vcpus_max: 2.0,
                ..Default::default()
            },
        );
        snap.vm_metrics.insert(
            "OpaqueRef:vmm1".to_string(),
            XapiVmMetricsRecord {
                start_time: "20231114T22:13:20Z".to_string(),
            },
        );
        snap.rrds.push(HostRrdText {
            host_uuid: "host-uuid-1".to_string(),
            text: r#"{
                "meta": {
                    "legend": [
                        "AVERAGE:host:host-uuid-1:memory_free_kib",
                        "AVERAGE:host:host-uuid-1:DCMI-power-reading",
                        "AVERAGE:vm:vm-uuid-1:cpu0",
                        "AVERAGE:vm:vm-uuid-1:cpu1",
                        "AVERAGE:vm:vm-uuid-1:memory_internal_free"
                    ]
                },
                "data": [
                    { "t": 1700000180, "values": [1024, 120.0, 0.2, 0.6, NaN] }
                ]
            }"#
            .to_string(),
        });

        let metrics = build_xapi_formatted_metrics(&snap);
        let mem = metrics
            .iter()
            .find(|m| m.name == "xcp_host_memory_free_bytes")
            .map(|m| m.value);
        assert_eq!(mem, Some(1_048_576.0));
        // Synthetic VM CPU average of 0.2 and 0.6 -> 0.4
        let cpu = metrics
            .iter()
            .find(|m| m.name == "xcp_vm_cpu_usage")
            .map(|m| m.value);
        assert!(cpu.is_some_and(|v| (v - 0.4).abs() < 1e-9));
        // Estimated VM power gets 100% of host 120W since it is the sole guest
        let pwr = metrics
            .iter()
            .find(|m| m.name == "xcp_vm_power_consumption_watts")
            .map(|m| m.value);
        assert!(pwr.is_some_and(|v| (v - 120.0).abs() < 1e-9));
        // Pool name fell back to master name "xcp-host-01"
        let conn = metrics.iter().find(|m| m.name == "xcp_pool_connected");
        assert_eq!(conn.and_then(|m| m.label("pool_name")), Some("xcp-host-01"));
    }

    #[test]
    fn xapi_vdi_record_deserializes_string_or_number_and_defaults_managed_true(
    ) -> Result<(), serde_json::Error> {
        let from_str: XapiVdiRecord = serde_json::from_value(serde_json::json!({
            "uuid": "vdi-1",
            "virtual_size": "4096",
            "physical_utilisation": 2048.5
        }))?;
        assert!((from_str.virtual_size - 4096.0).abs() < 1e-9);
        assert!((from_str.physical_utilisation - 2048.5).abs() < 1e-9);
        assert!(from_str.managed);

        let from_invalid: XapiVdiRecord = serde_json::from_value(serde_json::json!({
            "virtual_size": "not-a-number",
            "physical_utilisation": null,
            "managed": false
        }))?;
        assert!((from_invalid.virtual_size - 0.0).abs() < 1e-9);
        assert!((from_invalid.physical_utilisation - 0.0).abs() < 1e-9);
        assert!(!from_invalid.managed);
        Ok(())
    }
}
