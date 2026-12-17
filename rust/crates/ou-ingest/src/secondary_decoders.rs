//! Full wire-format decoders & ClickHouse row builders for secondary ingest protocols:
//! - Pyroscope (`pprof` protobuf + folded stacks -> `OtlpProfilesRequest`)
//! - MQTT (`MqttTelemetryMapper` 3 topic forms, resource `iot.fleet.name` + `service.name`,
//!   `device.id` datapoint labels, custom attributes & timestamps -> `OtlpMetricsRequest`)
//! - AWS Firehose (OTLP 1.0 length-delimited metric streams, CloudWatch JSON metrics,
//!   CloudWatch Logs subscription batches)
//! - Security Events (OCSF, Chronicle UDM, CrowdSec, NeuVector, generic -> `SecurityEventItemV1`)
//! - Kubernetes Cost (`KubernetesCostAllocationV1` + 4 `oneuptime.kubernetes.cost.*` metrics)
//! - Product Analytics (`RumProductAnalyticsEventV1` + custom `metrics[]`)
//! - Probe Network Flows (`NetworkFlowV1`)

use crate::otlp_bridge::{
    datetime_to_unix_nano, format_ch_datetime, format_ch_datetime64, format_ch_retention_date,
    kv_str, DEFAULT_TELEMETRY_RETENTION_DAYS,
};
use crate::wire::{gunzip_bounded, is_gzip_magic, ProtoReader, WireCodecError};
use chrono::{DateTime, Utc};
use ou_db_ch::generate_time_ordered_id;
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, decode_metrics_protobuf, log_severity_number_from_text,
    AnyValue, InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord,
    OtlpLogsRequest, OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpProfile,
    OtlpProfileSample, OtlpProfilesRequest, OtlpResource, ProfileFunction, ProfileKeyValueAndUnit,
    ProfileLine, ProfileLocation, ProfileMapping, ProfileStack, ProfileValueType,
    ProfilesDictionary, ResourceLogs, ResourceMetrics, ResourceProfiles, ScopeLogs, ScopeMetrics,
    ScopeProfiles,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

const MAX_K8S_STRING_LEN: usize = 512;
const MAX_K8S_LABELS: usize = 100;
const MQTT_MAX_METRICS_PER_PUBLISH: usize = 100;
const MQTT_MAX_ATTRIBUTES_PER_PUBLISH: usize = 20;
const MQTT_DEVICE_UP_METRIC: &str = "iot_device_up";

// ============================================================================
// 1. Pyroscope: Full pprof Protobuf & Folded Stacks -> OtlpProfilesRequest
// ============================================================================

#[derive(Debug, Default)]
struct PprofValueType {
    type_idx: i64,
    unit_idx: i64,
}

#[derive(Debug, Default)]
struct PprofLabel {
    key: i64,
    str_idx: i64,
    num: i64,
}

#[derive(Debug, Default)]
struct PprofSample {
    location_ids: Vec<u64>,
    values: Vec<i64>,
    labels: Vec<PprofLabel>,
}

#[derive(Debug, Default)]
struct PprofLine {
    function_id: u64,
    line: i64,
}

#[derive(Debug, Default)]
struct PprofLocation {
    id: u64,
    mapping_id: u64,
    address: u64,
    lines: Vec<PprofLine>,
}

#[derive(Debug, Default)]
struct PprofFunction {
    id: u64,
    name: i64,
    system_name: i64,
    filename: i64,
    start_line: i64,
}

#[derive(Debug, Default)]
struct PprofMapping {
    id: u64,
    memory_start: u64,
    memory_limit: u64,
    file_offset: u64,
    filename: i64,
}

#[derive(Debug, Default)]
struct ParsedPprof {
    sample_types: Vec<PprofValueType>,
    samples: Vec<PprofSample>,
    mappings: Vec<PprofMapping>,
    locations: Vec<PprofLocation>,
    functions: Vec<PprofFunction>,
    string_table: Vec<String>,
    time_nanos: i64,
    duration_nanos: i64,
    period_type: Option<PprofValueType>,
    period: i64,
    default_sample_type: i64,
}

fn parse_pprof_value_type(mut r: ProtoReader<'_>) -> Result<PprofValueType, WireCodecError> {
    let mut vt = PprofValueType::default();
    while r.has_remaining() {
        let (f, wt) = r.read_tag()?;
        match (f, wt) {
            (1, 0) => vt.type_idx = r.read_varint()? as i64,
            (2, 0) => vt.unit_idx = r.read_varint()? as i64,
            _ => r.skip_field(wt)?,
        }
    }
    Ok(vt)
}

fn parse_pprof_full(bytes: &[u8]) -> Result<ParsedPprof, WireCodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut prof = ParsedPprof::default();

    while r.has_remaining() {
        let (f, wt) = r.read_tag()?;
        match (f, wt) {
            (1, 2) => prof
                .sample_types
                .push(parse_pprof_value_type(r.read_submessage()?)?),
            (2, 2) => {
                let mut sr = r.read_submessage()?;
                let mut s = PprofSample::default();
                while sr.has_remaining() {
                    let (sf, swt) = sr.read_tag()?;
                    match (sf, swt) {
                        (1, 0) => s.location_ids.push(sr.read_varint()?),
                        (1, 2) => s.location_ids.extend(sr.read_packed_varints()?),
                        (2, 0) => s.values.push(sr.read_varint()? as i64),
                        (2, 2) => {
                            for v in sr.read_packed_varints()? {
                                s.values.push(v as i64);
                            }
                        }
                        (3, 2) => {
                            let mut lr = sr.read_submessage()?;
                            let mut lbl = PprofLabel::default();
                            while lr.has_remaining() {
                                let (lf, lwt) = lr.read_tag()?;
                                match (lf, lwt) {
                                    (1, 0) => lbl.key = lr.read_varint()? as i64,
                                    (2, 0) => lbl.str_idx = lr.read_varint()? as i64,
                                    (3, 0) => lbl.num = lr.read_varint()? as i64,
                                    _ => lr.skip_field(lwt)?,
                                }
                            }
                            s.labels.push(lbl);
                        }
                        _ => sr.skip_field(swt)?,
                    }
                }
                prof.samples.push(s);
            }
            (3, 2) => {
                let mut mr = r.read_submessage()?;
                let mut m = PprofMapping::default();
                while mr.has_remaining() {
                    let (mf, mwt) = mr.read_tag()?;
                    match (mf, mwt) {
                        (1, 0) => m.id = mr.read_varint()?,
                        (2, 0) => m.memory_start = mr.read_varint()?,
                        (3, 0) => m.memory_limit = mr.read_varint()?,
                        (4, 0) => m.file_offset = mr.read_varint()?,
                        (5, 0) => m.filename = mr.read_varint()? as i64,
                        _ => mr.skip_field(mwt)?,
                    }
                }
                prof.mappings.push(m);
            }
            (4, 2) => {
                let mut lr = r.read_submessage()?;
                let mut loc = PprofLocation::default();
                while lr.has_remaining() {
                    let (lf, lwt) = lr.read_tag()?;
                    match (lf, lwt) {
                        (1, 0) => loc.id = lr.read_varint()?,
                        (2, 0) => loc.mapping_id = lr.read_varint()?,
                        (3, 0) => loc.address = lr.read_varint()?,
                        (4, 2) => {
                            let mut liner = lr.read_submessage()?;
                            let mut line = PprofLine::default();
                            while liner.has_remaining() {
                                let (llf, llwt) = liner.read_tag()?;
                                match (llf, llwt) {
                                    (1, 0) => line.function_id = liner.read_varint()?,
                                    (2, 0) => line.line = liner.read_varint()? as i64,
                                    _ => liner.skip_field(llwt)?,
                                }
                            }
                            loc.lines.push(line);
                        }
                        _ => lr.skip_field(lwt)?,
                    }
                }
                prof.locations.push(loc);
            }
            (5, 2) => {
                let mut fr = r.read_submessage()?;
                let mut func = PprofFunction::default();
                while fr.has_remaining() {
                    let (ff, fwt) = fr.read_tag()?;
                    match (ff, fwt) {
                        (1, 0) => func.id = fr.read_varint()?,
                        (2, 0) => func.name = fr.read_varint()? as i64,
                        (3, 0) => func.system_name = fr.read_varint()? as i64,
                        (4, 0) => func.filename = fr.read_varint()? as i64,
                        (5, 0) => func.start_line = fr.read_varint()? as i64,
                        _ => fr.skip_field(fwt)?,
                    }
                }
                prof.functions.push(func);
            }
            (6, 2) => prof.string_table.push(r.read_string()?),
            (9, 0) => prof.time_nanos = r.read_varint()? as i64,
            (10, 0) => prof.duration_nanos = r.read_varint()? as i64,
            (11, 2) => prof.period_type = Some(parse_pprof_value_type(r.read_submessage()?)?),
            (12, 0) => prof.period = r.read_varint()? as i64,
            (15, 0) => prof.default_sample_type = r.read_varint()? as i64,
            _ => r.skip_field(wt)?,
        }
    }

    Ok(prof)
}

fn intern_str(table: &mut Vec<String>, map: &mut HashMap<String, i32>, s: &str) -> i32 {
    if let Some(&idx) = map.get(s) {
        return idx;
    }
    let idx = table.len() as i32;
    table.push(s.to_string());
    map.insert(s.to_string(), idx);
    idx
}

fn looks_like_folded(bytes: &[u8]) -> bool {
    let Ok(s) = std::str::from_utf8(bytes) else {
        return false;
    };
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .is_some_and(|first| {
            first
                .rsplit_once(' ')
                .is_some_and(|(stack, cnt)| !stack.is_empty() && cnt.trim().parse::<i64>().is_ok())
        })
}

/// Decodes a Pyroscope profile payload (gzipped or raw pprof protobuf, or folded stack text)
/// into a complete [`OtlpProfilesRequest`] with real function/location/stack dictionaries.
pub fn decode_pyroscope_payload_to_otlp(
    service_name: &str,
    spy_name: &str,
    format_hint: &str,
    extra_labels: &[(String, String)],
    raw: &[u8],
    max_decoded_bytes: usize,
    now: DateTime<Utc>,
) -> Result<(OtlpProfilesRequest, usize), String> {
    if raw.is_empty() {
        return Err("Empty Pyroscope profile payload.".to_string());
    }
    let inflated = if is_gzip_magic(raw) {
        gunzip_bounded(raw, max_decoded_bytes).map_err(|e| e.to_string())?
    } else {
        raw.to_vec()
    };

    let now_ns = datetime_to_unix_nano(now);
    let profile_id = Uuid::new_v4().simple().to_string();

    let mut res_attrs = vec![kv_str("service.name", service_name)];
    if !spy_name.trim().is_empty() {
        res_attrs.push(kv_str("pyroscope.spy", spy_name));
    }
    for (k, v) in extra_labels {
        if k != "service_name" && k != "app_name" && !k.is_empty() && !v.is_empty() {
            res_attrs.push(kv_str(k, v));
        }
    }

    // 1. Folded stack text: `root;mid;leaf 42`
    if format_hint.eq_ignore_ascii_case("folded") || looks_like_folded(&inflated) {
        let text = std::str::from_utf8(&inflated).map_err(|_| "invalid utf8 folded stack")?;
        let mut dict = ProfilesDictionary::default();
        let mut str_map = HashMap::new();
        intern_str(&mut dict.string_table, &mut str_map, "");
        // Index 0 sentinel entries per OTLP profiles spec
        dict.mapping_table.push(ProfileMapping::default());
        dict.function_table.push(ProfileFunction::default());
        dict.location_table.push(ProfileLocation::default());
        dict.stack_table.push(ProfileStack::default());

        let mut func_loc_map: HashMap<String, i32> = HashMap::new();
        let mut samples = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let Some((stack_str, count_str)) = line.rsplit_once(' ') else {
                continue;
            };
            let Ok(val) = count_str.trim().parse::<i64>() else {
                continue;
            };
            // Folded stacks are root-first; OTLP ProfileStack.location_indices is leaf-first.
            let mut loc_indices = Vec::new();
            for frame in stack_str
                .split(';')
                .map(str::trim)
                .filter(|f| !f.is_empty())
                .rev()
            {
                let loc_idx = if let Some(&existing) = func_loc_map.get(frame) {
                    existing
                } else {
                    let name_idx = intern_str(&mut dict.string_table, &mut str_map, frame);
                    let fn_idx = dict.function_table.len() as i32;
                    dict.function_table.push(ProfileFunction {
                        name_strindex: name_idx,
                        system_name_strindex: name_idx,
                        filename_strindex: 0,
                        start_line: 0,
                    });
                    let loc_idx = dict.location_table.len() as i32;
                    dict.location_table.push(ProfileLocation {
                        mapping_index: 0,
                        address: 0,
                        lines: vec![ProfileLine {
                            function_index: fn_idx,
                            line: 0,
                            column: 0,
                        }],
                        attribute_indices: Vec::new(),
                    });
                    func_loc_map.insert(frame.to_string(), loc_idx);
                    loc_idx
                };
                loc_indices.push(loc_idx);
            }
            let stack_idx = dict.stack_table.len() as i32;
            dict.stack_table.push(ProfileStack {
                location_indices: loc_indices,
            });
            samples.push(OtlpProfileSample {
                stack_index: stack_idx,
                attribute_indices: Vec::new(),
                link_index: 0,
                values: vec![val.max(0)],
                timestamps_unix_nano: vec![now_ns],
            });
        }
        if samples.is_empty() {
            return Err("Folded profile contained no valid stack samples.".to_string());
        }
        let type_idx = intern_str(
            &mut dict.string_table,
            &mut str_map,
            if spy_name.is_empty() { "cpu" } else { spy_name },
        );
        let unit_idx = intern_str(&mut dict.string_table, &mut str_map, "count");
        let sample_count = samples.len();
        let profile = OtlpProfile {
            sample_type: Some(ProfileValueType {
                type_strindex: type_idx,
                unit_strindex: unit_idx,
            }),
            samples,
            time_unix_nano: now_ns,
            duration_nano: 0,
            period_type: None,
            period: 0,
            profile_id,
            dropped_attributes_count: 0,
            original_payload_format: "folded".to_string(),
            attribute_indices: Vec::new(),
        };
        let req = OtlpProfilesRequest {
            resource_profiles: vec![ResourceProfiles {
                resource: Some(OtlpResource {
                    attributes: res_attrs,
                    dropped_attributes_count: 0,
                }),
                scope_profiles: vec![ScopeProfiles {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-pyroscope".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    profiles: vec![profile],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
            dictionary: dict,
        };
        return Ok((req, sample_count));
    }

    // 2. Full pprof protobuf translation
    let pprof = parse_pprof_full(&inflated)
        .map_err(|_| "Payload is neither folded text nor valid pprof protobuf.".to_string())?;
    let pprof_str = |idx: i64| -> &str {
        usize::try_from(idx)
            .ok()
            .and_then(|i| pprof.string_table.get(i))
            .map(String::as_str)
            .unwrap_or("")
    };

    let mut dict = ProfilesDictionary::default();
    let mut str_map = HashMap::new();
    intern_str(&mut dict.string_table, &mut str_map, "");
    dict.mapping_table.push(ProfileMapping::default());
    dict.function_table.push(ProfileFunction::default());
    dict.location_table.push(ProfileLocation::default());
    dict.stack_table.push(ProfileStack::default());

    let mut mapping_id_to_idx: HashMap<u64, i32> = HashMap::new();
    for m in &pprof.mappings {
        let idx = dict.mapping_table.len() as i32;
        let filename_idx = intern_str(&mut dict.string_table, &mut str_map, pprof_str(m.filename));
        dict.mapping_table.push(ProfileMapping {
            memory_start: m.memory_start,
            memory_limit: m.memory_limit,
            file_offset: m.file_offset,
            filename_strindex: filename_idx,
            attribute_indices: Vec::new(),
        });
        mapping_id_to_idx.insert(m.id, idx);
    }

    let mut func_id_to_idx: HashMap<u64, i32> = HashMap::new();
    for f in &pprof.functions {
        let idx = dict.function_table.len() as i32;
        let name_idx = intern_str(&mut dict.string_table, &mut str_map, pprof_str(f.name));
        let sys_idx = intern_str(
            &mut dict.string_table,
            &mut str_map,
            pprof_str(f.system_name),
        );
        let file_idx = intern_str(&mut dict.string_table, &mut str_map, pprof_str(f.filename));
        dict.function_table.push(ProfileFunction {
            name_strindex: name_idx,
            system_name_strindex: sys_idx,
            filename_strindex: file_idx,
            start_line: f.start_line,
        });
        func_id_to_idx.insert(f.id, idx);
    }

    let mut loc_id_to_idx: HashMap<u64, i32> = HashMap::new();
    for loc in &pprof.locations {
        let idx = dict.location_table.len() as i32;
        let mapping_idx = mapping_id_to_idx.get(&loc.mapping_id).copied().unwrap_or(0);
        let lines = loc
            .lines
            .iter()
            .map(|l| ProfileLine {
                function_index: func_id_to_idx.get(&l.function_id).copied().unwrap_or(0),
                line: l.line,
                column: 0,
            })
            .collect();
        dict.location_table.push(ProfileLocation {
            mapping_index: mapping_idx,
            address: loc.address,
            lines,
            attribute_indices: Vec::new(),
        });
        loc_id_to_idx.insert(loc.id, idx);
    }

    // Choose sample_type column index (default_sample_type if valid, else last sample_type)
    let value_col =
        if pprof.sample_types.is_empty() {
            0usize
        } else if let Some(pos) = pprof.sample_types.iter().position(|st| {
            st.type_idx == pprof.default_sample_type && pprof.default_sample_type != 0
        }) {
            pos
        } else {
            pprof.sample_types.len() - 1
        };

    let sample_type_vt = pprof
        .sample_types
        .get(value_col)
        .map(|st| ProfileValueType {
            type_strindex: intern_str(&mut dict.string_table, &mut str_map, pprof_str(st.type_idx)),
            unit_strindex: intern_str(&mut dict.string_table, &mut str_map, pprof_str(st.unit_idx)),
        })
        .unwrap_or_else(|| ProfileValueType {
            type_strindex: intern_str(
                &mut dict.string_table,
                &mut str_map,
                if spy_name.is_empty() { "cpu" } else { spy_name },
            ),
            unit_strindex: intern_str(&mut dict.string_table, &mut str_map, "nanoseconds"),
        });

    let period_type_vt = pprof.period_type.as_ref().map(|pt| ProfileValueType {
        type_strindex: intern_str(&mut dict.string_table, &mut str_map, pprof_str(pt.type_idx)),
        unit_strindex: intern_str(&mut dict.string_table, &mut str_map, pprof_str(pt.unit_idx)),
    });

    let time_ns = u64::try_from(pprof.time_nanos)
        .ok()
        .filter(|&t| t > 0)
        .unwrap_or(now_ns);
    let duration_ns = u64::try_from(pprof.duration_nanos).unwrap_or(0);

    let mut samples = Vec::with_capacity(pprof.samples.len());
    for s in &pprof.samples {
        let loc_indices: Vec<i32> = s
            .location_ids
            .iter()
            .filter_map(|id| loc_id_to_idx.get(id).copied())
            .collect();
        let stack_idx = dict.stack_table.len() as i32;
        dict.stack_table.push(ProfileStack {
            location_indices: loc_indices,
        });

        let mut attr_indices = Vec::new();
        for lbl in &s.labels {
            let key = pprof_str(lbl.key);
            if key.is_empty() {
                continue;
            }
            let key_idx = intern_str(&mut dict.string_table, &mut str_map, key);
            let val = if lbl.str_idx != 0 {
                AnyValue::String(pprof_str(lbl.str_idx).to_string())
            } else {
                AnyValue::Int(lbl.num)
            };
            let attr_idx = dict.attribute_table.len() as i32;
            dict.attribute_table.push(ProfileKeyValueAndUnit {
                key_strindex: key_idx,
                value: Some(val),
                unit_strindex: 0,
            });
            attr_indices.push(attr_idx);
        }

        let val = s
            .values
            .get(value_col)
            .or_else(|| s.values.first())
            .copied()
            .unwrap_or(0)
            .max(0);
        samples.push(OtlpProfileSample {
            stack_index: stack_idx,
            attribute_indices: attr_indices,
            link_index: 0,
            values: vec![val],
            timestamps_unix_nano: vec![time_ns],
        });
    }

    let sample_count = samples.len();
    let profile = OtlpProfile {
        sample_type: Some(sample_type_vt),
        samples,
        time_unix_nano: time_ns,
        duration_nano: duration_ns,
        period_type: period_type_vt,
        period: pprof.period,
        profile_id,
        dropped_attributes_count: 0,
        original_payload_format: "pprof".to_string(),
        attribute_indices: Vec::new(),
    };

    let req = OtlpProfilesRequest {
        resource_profiles: vec![ResourceProfiles {
            resource: Some(OtlpResource {
                attributes: res_attrs,
                dropped_attributes_count: 0,
            }),
            scope_profiles: vec![ScopeProfiles {
                scope: Some(InstrumentationScope {
                    name: "oneuptime-pyroscope".to_string(),
                    ..InstrumentationScope::default()
                }),
                profiles: vec![profile],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
        dictionary: dict,
    };
    Ok((req, sample_count))
}

// ============================================================================
// 2. MQTT Telemetry Mapper (`MqttTelemetryMapper.ts`) -> OtlpMetricsRequest
// ============================================================================

fn parse_mqtt_timestamp_ns(val: Option<&Value>, now_ns: u64) -> u64 {
    match val {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return datetime_to_unix_nano(dt.with_timezone(&Utc));
            }
            if let Ok(num) = trimmed.parse::<f64>() {
                return mqtt_epoch_to_ns(num).unwrap_or(now_ns);
            }
            now_ns
        }
        Some(Value::Number(n)) => n.as_f64().and_then(mqtt_epoch_to_ns).unwrap_or(now_ns),
        _ => now_ns,
    }
}

fn mqtt_epoch_to_ns(num: f64) -> Option<u64> {
    if !num.is_finite() || num <= 0.0 {
        return None;
    }
    if num >= 1e17 {
        Some(num as u64)
    } else if num >= 1e14 {
        Some((num * 1_000.0) as u64)
    } else if num >= 1e11 {
        Some((num * 1_000_000.0) as u64)
    } else {
        Some((num * 1_000_000_000.0) as u64)
    }
}

fn parse_mqtt_status_value(text: &str) -> Option<f64> {
    match text.trim().to_ascii_lowercase().as_str() {
        "online" | "1" | "true" | "up" | "connected" => Some(1.0),
        "offline" | "0" | "false" | "down" | "disconnected" => Some(0.0),
        _ => None,
    }
}

fn read_mqtt_custom_attributes(obj: &Map<String, Value>) -> Vec<KeyValue> {
    let mut out = Vec::new();
    let Some(attrs) = obj.get("attributes").and_then(Value::as_object) else {
        return out;
    };
    for (k, v) in attrs.iter().take(MQTT_MAX_ATTRIBUTES_PER_PUBLISH) {
        if k.trim().is_empty() {
            continue;
        }
        match v {
            Value::String(s) => out.push(kv_str(k, s)),
            Value::Bool(b) => out.push(kv_str(k, b.to_string())),
            Value::Number(n) => out.push(kv_str(k, n.to_string())),
            _ => {}
        }
    }
    out
}

/// Maps an MQTT publish `(topic, payload)` onto an [`OtlpMetricsRequest`] matching
/// Node's `MqttTelemetryMapper.ts`:
/// - `iot.fleet.name` and `service.name = "iot/<fleet>"` live on the **Resource**
/// - `device.id` and `mqtt.topic` live on each **DataPoint**
/// - Supports all 3 topic forms (`.../telemetry`, `.../metrics/<name>`, `.../status`)
///   plus legacy `oneuptime/<fleet>/<device>/<metricName>`, custom `attributes`,
///   `timestamp`, numeric/boolean/string-numeric values.
pub fn mqtt_payload_to_otlp_metrics(
    topic: &str,
    payload: &[u8],
    stored_fleet_name: Option<&str>,
    now: DateTime<Utc>,
) -> OtlpMetricsRequest {
    let Ok(text) = std::str::from_utf8(payload) else {
        return OtlpMetricsRequest::default();
    };
    let text = text.trim();
    if text.is_empty() {
        return OtlpMetricsRequest::default();
    }

    let now_ns = datetime_to_unix_nano(now);
    let parts: Vec<&str> = topic.split('/').collect();
    let (fleet_name, device_id) = if parts.len() >= 3 && parts[0] == "oneuptime" {
        (
            stored_fleet_name.unwrap_or(parts[1]).to_string(),
            parts[2].to_string(),
        )
    } else {
        (String::new(), String::new())
    };

    let mut base_attrs = vec![kv_str("mqtt.topic", topic)];
    if !device_id.is_empty() {
        base_attrs.push(kv_str("device.id", &device_id));
    }
    if !fleet_name.is_empty() {
        base_attrs.push(kv_str("iot.fleet", &fleet_name));
    }

    let mut time_ns = now_ns;
    let mut extra_attrs: Vec<KeyValue> = Vec::new();
    let mut points: Vec<(String, f64)> = Vec::new();

    if topic.ends_with("/status") {
        let up = parse_mqtt_status_value(text).or_else(|| {
            serde_json::from_str::<Value>(text).ok().and_then(|val| {
                let obj = val.as_object()?;
                time_ns = parse_mqtt_timestamp_ns(obj.get("timestamp"), now_ns);
                extra_attrs = read_mqtt_custom_attributes(obj);
                match obj.get("status") {
                    Some(Value::String(s)) => parse_mqtt_status_value(s),
                    Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
                    Some(Value::Number(n)) => n.as_f64().map(|v| if v != 0.0 { 1.0 } else { 0.0 }),
                    _ => None,
                }
            })
        });
        if let Some(v) = up {
            points.push((MQTT_DEVICE_UP_METRIC.to_string(), v));
        }
    } else if parts.len() >= 5 && parts[0] == "oneuptime" && parts[3] == "metrics" {
        let metric_name = parts[4..].join("/");
        if let Ok(num) = text.parse::<f64>() {
            if num.is_finite() {
                points.push((metric_name, num));
            }
        } else if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(text) {
            time_ns = parse_mqtt_timestamp_ns(obj.get("timestamp"), now_ns);
            extra_attrs = read_mqtt_custom_attributes(&obj);
            if let Some(num) = obj.get("value").and_then(json_to_finite_f64) {
                points.push((metric_name, num));
            }
        }
    } else if let Ok(num) = text.parse::<f64>() {
        if num.is_finite() {
            let metric_name = parts.last().copied().unwrap_or("mqtt_value").to_string();
            points.push((metric_name, num));
        }
    } else if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(text) {
        time_ns = parse_mqtt_timestamp_ns(obj.get("timestamp"), now_ns);
        extra_attrs = read_mqtt_custom_attributes(&obj);
        if let Some(metrics_obj) = obj.get("metrics").and_then(Value::as_object) {
            for (k, v) in metrics_obj.iter().take(MQTT_MAX_METRICS_PER_PUBLISH) {
                if let Some(num) = json_to_finite_f64(v) {
                    points.push((k.clone(), num));
                }
            }
        } else {
            for (k, v) in obj.iter().take(MQTT_MAX_METRICS_PER_PUBLISH) {
                if matches!(k.as_str(), "metrics" | "attributes" | "timestamp") {
                    continue;
                }
                if let Some(num) = json_to_finite_f64(v) {
                    points.push((k.clone(), num));
                }
            }
        }
    }

    if points.is_empty() {
        return OtlpMetricsRequest::default();
    }

    let mut point_attrs = base_attrs;
    point_attrs.extend(extra_attrs);

    let metrics: Vec<OtlpMetric> = points
        .into_iter()
        .map(|(name, value)| OtlpMetric {
            name,
            description: String::new(),
            unit: String::new(),
            data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                attributes: point_attrs.clone(),
                start_time_unix_nano: 0,
                time_unix_nano: time_ns,
                value: Some(NumberValue::Double(value)),
                exemplars: Vec::new(),
                flags: 0,
            }]),
        })
        .collect();

    let mut res_attrs = Vec::new();
    if !fleet_name.is_empty() {
        res_attrs.push(kv_str("iot.fleet.name", &fleet_name));
        res_attrs.push(kv_str("service.name", format!("iot/{fleet_name}")));
    }

    OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: (!res_attrs.is_empty()).then_some(OtlpResource {
                attributes: res_attrs,
                dropped_attributes_count: 0,
            }),
            scope_metrics: vec![ScopeMetrics {
                scope: Some(InstrumentationScope {
                    name: "oneuptime-mqtt-ingest".to_string(),
                    ..InstrumentationScope::default()
                }),
                metrics,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

fn json_to_finite_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

// ============================================================================
// 3. AWS Firehose OTLP 1.0 Length-Delimited Metric Streams & CloudWatch Logs
// ============================================================================

/// Attempts to decode an AWS CloudWatch Metric Streams `opentelemetry1.0` binary record
/// (sequence of varint-length-delimited `ExportMetricsServiceRequest` protobuf frames).
pub fn try_decode_firehose_otlp10_metrics(
    raw: &[u8],
) -> Option<(OtlpMetricsRequest, Vec<String>, String)> {
    if raw.is_empty()
        || matches!(
            raw.first(),
            Some(b'{' | b'[' | b' ' | b'\n' | b'\r' | b'\t')
        )
    {
        return None;
    }
    let mut pos = 0usize;
    let mut all_resource_metrics = Vec::new();
    let mut namespaces = Vec::new();
    let mut account_id = String::new();

    while pos < raw.len() {
        let mut r = ProtoReader::new(&raw[pos..]);
        let len_u64 = r.read_varint().ok()?;
        let len = usize::try_from(len_u64).ok()?;
        let header_bytes = raw.len() - pos;
        let remaining_after_varint = if r.has_remaining() {
            // Compute consumed varint length cleanly
            let mut shift_pos = pos;
            while shift_pos < raw.len() && (raw[shift_pos] & 0x80) != 0 {
                shift_pos += 1;
            }
            shift_pos + 1 - pos
        } else {
            header_bytes
        };
        pos = pos.checked_add(remaining_after_varint)?;
        let end = pos.checked_add(len)?;
        if end > raw.len() || len == 0 {
            return None;
        }
        let frame = &raw[pos..end];
        pos = end;

        let req = decode_metrics_protobuf(frame).ok()?;
        for rm in &req.resource_metrics {
            if let Some(ref res) = rm.resource {
                for kv in &res.attributes {
                    if kv.key == "cloud.account.id" && account_id.is_empty() {
                        account_id = kv.value.to_attr_string();
                    } else if kv.key == "aws.cloudwatch.namespace" {
                        let ns = kv.value.to_attr_string();
                        if !ns.is_empty() && !namespaces.iter().any(|n| n == &ns) {
                            namespaces.push(ns);
                        }
                    }
                }
            }
        }
        all_resource_metrics.extend(req.resource_metrics);
    }

    if all_resource_metrics.is_empty() {
        return None;
    }
    Some((
        OtlpMetricsRequest {
            resource_metrics: all_resource_metrics,
        },
        namespaces,
        account_id,
    ))
}

/// Translates a CloudWatch Metric Streams JSON line into an `OtlpMetric` preserving
/// `dimensions`, `value.{min,max,sum,count}`, `timestamp`, `namespace`, `account_id`, `region`, `unit`.
pub fn cloudwatch_json_metric_to_otlp(
    val: &Value,
    default_account_id: &str,
    default_region: &str,
    now_ns: u64,
) -> Option<OtlpMetric> {
    let obj = val.as_object()?;
    let name = obj
        .get("metric_name")
        .or_else(|| obj.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let val_obj = obj.get("value");
    let numeric = val_obj
        .and_then(|v| {
            v.as_f64()
                .or_else(|| {
                    let count = v.get("count").and_then(Value::as_f64).unwrap_or(0.0);
                    let sum = v.get("sum").and_then(Value::as_f64)?;
                    if count > 0.0 {
                        Some(sum / count)
                    } else {
                        Some(sum)
                    }
                })
                .or_else(|| v.get("max").and_then(Value::as_f64))
                .or_else(|| v.get("min").and_then(Value::as_f64))
        })
        .unwrap_or(0.0);
    if !numeric.is_finite() {
        return None;
    }
    let time_ns = obj
        .get("timestamp")
        .and_then(Value::as_f64)
        .and_then(mqtt_epoch_to_ns)
        .unwrap_or(now_ns);
    let mut attrs = vec![kv_str("cloud.provider", "aws")];
    if let Some(ns) = obj
        .get("namespace")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        attrs.push(kv_str("aws.cloudwatch.namespace", ns));
    }
    let acct = obj
        .get("account_id")
        .and_then(Value::as_str)
        .unwrap_or(default_account_id);
    if !acct.is_empty() {
        attrs.push(kv_str("cloud.account.id", acct));
    }
    let region = obj
        .get("region")
        .and_then(Value::as_str)
        .unwrap_or(default_region);
    if !region.is_empty() {
        attrs.push(kv_str("cloud.region", region));
    }
    if let Some(dims) = obj.get("dimensions").and_then(Value::as_object) {
        for (k, v) in dims {
            if let Some(s) = v.as_str() {
                attrs.push(kv_str(k, s));
            } else if !v.is_null() {
                attrs.push(kv_str(k, v.to_string()));
            }
        }
    }
    if let Some(vo) = val_obj.and_then(Value::as_object) {
        for stat in ["min", "max", "sum", "count"] {
            if let Some(n) = vo.get(stat).and_then(Value::as_f64) {
                attrs.push(kv_str(format!("aws.cloudwatch.{stat}"), n.to_string()));
            }
        }
    }
    let unit = obj
        .get("unit")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Some(OtlpMetric {
        name: name.to_string(),
        description: String::new(),
        unit,
        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
            attributes: attrs,
            start_time_unix_nano: 0,
            time_unix_nano: time_ns,
            value: Some(NumberValue::Double(numeric)),
            exemplars: Vec::new(),
            flags: 0,
        }]),
    })
}

/// Builds an `OtlpLogRecord` from a CloudWatch Logs subscription `logEvent`.
pub fn cloudwatch_log_event_to_otlp(
    ev: &Value,
    log_group: &str,
    log_stream: &str,
    account_id: &str,
    region: &str,
    now_ns: u64,
) -> OtlpLogRecord {
    let msg = ev
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let time_ns = ev
        .get("timestamp")
        .and_then(Value::as_f64)
        .and_then(mqtt_epoch_to_ns)
        .unwrap_or(now_ns);
    let first_tok = msg
        .trim_start()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or("");
    let sev_num = {
        let n = log_severity_number_from_text(first_tok);
        if n > 0 {
            n
        } else {
            9
        }
    };
    let mut attrs = vec![kv_str("cloud.provider", "aws")];
    if !log_group.is_empty() {
        attrs.push(kv_str("aws.log_group", log_group));
    }
    if !log_stream.is_empty() {
        attrs.push(kv_str("aws.log_stream", log_stream));
    }
    if !account_id.is_empty() {
        attrs.push(kv_str("cloud.account.id", account_id));
    }
    if !region.is_empty() {
        attrs.push(kv_str("cloud.region", region));
    }
    if let Some(id) = ev
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        attrs.push(kv_str("aws.log_event_id", id));
    }
    OtlpLogRecord {
        time_unix_nano: time_ns,
        observed_time_unix_nano: now_ns,
        severity_number: sev_num,
        severity_text: canonical_severity_text_for_number(sev_num).to_string(),
        body: Some(AnyValue::String(msg)),
        attributes: attrs,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id: String::new(),
        span_id: String::new(),
        event_name: String::new(),
    }
}

// ============================================================================
// 4. Security Events (`SecurityEventItemV1` full ClickHouse schema)
// ============================================================================

fn map_ocsf_severity(raw: &str) -> (i32, &'static str) {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fatal" | "6" => (6, "Fatal"),
        "critical" | "crit" | "5" => (5, "Critical"),
        "high" | "error" | "err" | "4" => (4, "High"),
        "medium" | "med" | "warn" | "warning" | "3" => (3, "Medium"),
        "low" | "2" => (2, "Low"),
        "informational" | "info" | "information" | "1" => (1, "Informational"),
        _ => (0, "Unknown"),
    }
}

fn ocsf_category_name(uid: i32) -> &'static str {
    match uid {
        1 => "System Activity",
        2 => "Findings",
        3 => "Identity & Access Management",
        4 => "Network Activity",
        5 => "Discovery",
        6 => "Application Activity",
        _ => "Uncategorized",
    }
}

fn parse_event_time(val: Option<&Value>, now: DateTime<Utc>) -> DateTime<Utc> {
    match val {
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s.trim())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or(now),
        Some(Value::Number(n)) => n
            .as_f64()
            .and_then(mqtt_epoch_to_ns)
            .map(|ns| DateTime::from_timestamp_nanos(ns as i64))
            .unwrap_or(now),
        _ => now,
    }
}

fn flatten_json_to_string_map(obj: &Map<String, Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        match v {
            Value::Null => {}
            Value::String(s) => {
                out.insert(k.clone(), s.clone());
            }
            Value::Bool(b) => {
                out.insert(k.clone(), b.to_string());
            }
            Value::Number(n) => {
                out.insert(k.clone(), n.to_string());
            }
            other => {
                out.insert(k.clone(), other.to_string());
            }
        }
    }
    out
}

/// Normalizes an OCSF, Google SecOps UDM, CrowdSec, NeuVector, or generic JSON security
/// event into a 100% schema-valid `SecurityEventItemV1` ClickHouse row.
pub fn build_security_event_row(
    project_id: &str,
    primary_entity_id: &str,
    ev: &Value,
    explicit_format: Option<&str>,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Option<Value> {
    let obj = ev.as_object()?;
    let dialect = explicit_format.unwrap_or_else(|| {
        if obj.contains_key("class_uid") && obj.contains_key("category_uid") {
            "ocsf"
        } else if obj
            .get("metadata")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key("event_type"))
        {
            "udm"
        } else if obj.contains_key("scenario") && obj.contains_key("decisions") {
            "crowdsec"
        } else if obj.contains_key("cluster_name") && obj.contains_key("workload_name") {
            "neuvector"
        } else {
            "generic"
        }
    });

    let event_time = parse_event_time(
        obj.get("time")
            .or_else(|| obj.get("timestamp"))
            .or_else(|| obj.get("metadata").and_then(|m| m.get("event_timestamp"))),
        now,
    );

    let mut attrs = flatten_json_to_string_map(obj);
    attrs.insert("security.dialect".to_string(), dialect.to_string());

    let (
        category_uid,
        class_uid,
        class_name,
        activity_name,
        severity_id,
        severity_name,
        status_name,
        message,
        vendor_name,
        product_name,
        rule_id,
        rule_name,
        principal_user,
        principal_host,
        principal_ip,
        target_user,
        target_host,
        target_ip,
        target_port,
        target_resource,
    ) = match dialect {
        "ocsf" => {
            let cat = obj.get("category_uid").and_then(Value::as_i64).unwrap_or(0) as i32;
            let cls = obj.get("class_uid").and_then(Value::as_i64).unwrap_or(1001) as i32;
            let cls_name = obj
                .get("class_name")
                .and_then(Value::as_str)
                .unwrap_or("OCSF Event")
                .to_string();
            let act = obj
                .get("activity_name")
                .and_then(Value::as_str)
                .unwrap_or("Unknown")
                .to_string();
            let (sev_id, sev_name) = if let Some(s) = obj.get("severity").and_then(Value::as_str) {
                map_ocsf_severity(s)
            } else if let Some(id) = obj.get("severity_id").and_then(Value::as_i64) {
                map_ocsf_severity(&id.to_string())
            } else {
                (3, "Medium")
            };
            let status = obj
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("Unknown")
                .to_string();
            let msg = obj
                .get("message")
                .or_else(|| obj.get("activity_name"))
                .and_then(Value::as_str)
                .unwrap_or("OCSF event")
                .to_string();
            let product = obj.get("metadata").and_then(|m| m.get("product"));
            let vendor = product
                .and_then(|p| p.get("vendor_name"))
                .and_then(Value::as_str)
                .unwrap_or("OCSF")
                .to_string();
            let prod = product
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("OCSF")
                .to_string();
            let p_user = obj
                .get("actor")
                .and_then(|a| a.get("user"))
                .and_then(|u| u.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let p_host = obj
                .get("device")
                .and_then(|d| d.get("hostname"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let p_ip = obj
                .get("src_endpoint")
                .and_then(|s| s.get("ip"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let t_ip = obj
                .get("dst_endpoint")
                .and_then(|d| d.get("ip"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let t_port = obj
                .get("dst_endpoint")
                .and_then(|d| d.get("port"))
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            (
                cat,
                cls,
                cls_name,
                act,
                sev_id,
                sev_name.to_string(),
                status,
                msg,
                vendor,
                prod,
                String::new(),
                String::new(),
                p_user,
                p_host,
                p_ip,
                String::new(),
                String::new(),
                t_ip,
                t_port,
                String::new(),
            )
        }
        "udm" => {
            let meta = obj.get("metadata");
            let ev_type = meta
                .and_then(|m| m.get("event_type"))
                .and_then(Value::as_str)
                .unwrap_or("GENERIC_EVENT")
                .to_string();
            let raw_sev = obj
                .get("security_result")
                .and_then(|r| {
                    r.get("severity").or_else(|| {
                        r.as_array()
                            .and_then(|a| a.first())
                            .and_then(|f| f.get("severity"))
                    })
                })
                .and_then(Value::as_str)
                .unwrap_or("MEDIUM");
            let (sev_id, sev_name) = map_ocsf_severity(raw_sev);
            let vendor = meta
                .and_then(|m| m.get("vendor_name"))
                .and_then(Value::as_str)
                .unwrap_or("Google")
                .to_string();
            let prod = meta
                .and_then(|m| m.get("product_name"))
                .and_then(Value::as_str)
                .unwrap_or("Chronicle UDM")
                .to_string();
            let p_user = obj
                .get("principal")
                .and_then(|p| p.get("user"))
                .and_then(|u| u.get("userid"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let p_host = obj
                .get("principal")
                .and_then(|p| p.get("hostname"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let p_ip = obj
                .get("principal")
                .and_then(|p| p.get("ip"))
                .and_then(|ip| {
                    ip.as_str().or_else(|| {
                        ip.as_array()
                            .and_then(|a| a.first())
                            .and_then(Value::as_str)
                    })
                })
                .unwrap_or("")
                .to_string();
            let t_user = obj
                .get("target")
                .and_then(|t| t.get("user"))
                .and_then(|u| u.get("userid"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let t_host = obj
                .get("target")
                .and_then(|t| t.get("hostname"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let t_ip = obj
                .get("target")
                .and_then(|t| t.get("ip"))
                .and_then(|ip| {
                    ip.as_str().or_else(|| {
                        ip.as_array()
                            .and_then(|a| a.first())
                            .and_then(Value::as_str)
                    })
                })
                .unwrap_or("")
                .to_string();
            let t_port = obj
                .get("target")
                .and_then(|t| t.get("port"))
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            (
                2,
                2004,
                "Detection Finding".to_string(),
                ev_type.clone(),
                sev_id,
                sev_name.to_string(),
                "Unknown".to_string(),
                ev_type,
                vendor,
                prod,
                String::new(),
                String::new(),
                p_user,
                p_host,
                p_ip,
                t_user,
                t_host,
                t_ip,
                t_port,
                String::new(),
            )
        }
        "crowdsec" => {
            let scenario = obj
                .get("scenario")
                .and_then(Value::as_str)
                .unwrap_or("crowdsec alert")
                .to_string();
            let src_ip = obj
                .get("source")
                .and_then(|s| s.get("ip"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            (
                2,
                2001,
                "Security Finding".to_string(),
                "Create".to_string(),
                4,
                "High".to_string(),
                "New".to_string(),
                scenario.clone(),
                "CrowdSec".to_string(),
                "CrowdSec".to_string(),
                scenario.clone(),
                scenario,
                String::new(),
                String::new(),
                src_ip,
                String::new(),
                String::new(),
                String::new(),
                0,
                String::new(),
            )
        }
        "neuvector" => {
            let name = obj
                .get("name")
                .or_else(|| obj.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("neuvector alert")
                .to_string();
            let raw_lvl = obj
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("Warning");
            let (sev_id, sev_name) = map_ocsf_severity(raw_lvl);
            let workload = obj
                .get("workload_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            (
                2,
                2001,
                "Security Finding".to_string(),
                "Create".to_string(),
                sev_id,
                sev_name.to_string(),
                "New".to_string(),
                name.clone(),
                "NeuVector".to_string(),
                "NeuVector".to_string(),
                String::new(),
                name,
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                workload.clone(),
                String::new(),
                0,
                workload,
            )
        }
        _ => {
            let title = obj
                .get("title")
                .or_else(|| obj.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("security event")
                .to_string();
            let raw_sev = obj
                .get("severity")
                .and_then(Value::as_str)
                .unwrap_or("Info");
            let (sev_id, sev_name) = map_ocsf_severity(raw_sev);
            (
                0,
                0,
                "Generic".to_string(),
                "Unknown".to_string(),
                sev_id,
                sev_name.to_string(),
                "Unknown".to_string(),
                title,
                obj.get("vendor")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                obj.get("product")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                obj.get("ruleId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                obj.get("ruleName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0,
                String::new(),
            )
        }
    };

    let event_uid = obj
        .get("event_uid")
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| generate_time_ordered_id(now));

    let attr_keys: Vec<String> = attrs.keys().cloned().collect();
    let mut observables: Vec<String> = Vec::new();
    for obs in [&principal_ip, &target_ip, &principal_user, &target_user] {
        if !obs.is_empty() && !observables.iter().any(|o| o == obs) {
            observables.push(obs.clone());
        }
    }

    let mut m = serde_json::Map::with_capacity(48);
    m.insert("_id".into(), Value::String(generate_time_ordered_id(now)));
    m.insert("createdAt".into(), Value::String(format_ch_datetime(now)));
    m.insert("projectId".into(), Value::String(project_id.to_string()));
    m.insert(
        "primaryEntityId".into(),
        Value::String(primary_entity_id.to_string()),
    );
    m.insert("primaryEntityType".into(), Value::String("Service".into()));
    m.insert(
        "time".into(),
        Value::String(format_ch_datetime64(event_time)),
    );
    m.insert("eventUid".into(), Value::String(event_uid));
    m.insert("categoryUid".into(), json!(category_uid));
    m.insert(
        "categoryName".into(),
        Value::String(ocsf_category_name(category_uid).to_string()),
    );
    m.insert("classUid".into(), json!(class_uid));
    m.insert("className".into(), Value::String(class_name));
    m.insert("activityName".into(), Value::String(activity_name));
    m.insert("severityId".into(), json!(severity_id));
    m.insert("severityName".into(), Value::String(severity_name));
    m.insert("statusName".into(), Value::String(status_name));
    m.insert("message".into(), Value::String(message));
    m.insert("vendorName".into(), Value::String(vendor_name));
    m.insert("productName".into(), Value::String(product_name));
    m.insert("ruleId".into(), Value::String(rule_id));
    m.insert("ruleName".into(), Value::String(rule_name));
    m.insert("mitreTactics".into(), Value::Array(Vec::new()));
    m.insert("mitreTechniques".into(), Value::Array(Vec::new()));
    m.insert("principalUser".into(), Value::String(principal_user));
    m.insert("principalHost".into(), Value::String(principal_host));
    m.insert("principalIp".into(), Value::String(principal_ip));
    m.insert("principalProcess".into(), Value::String(String::new()));
    m.insert("processName".into(), Value::String(String::new()));
    m.insert("processPath".into(), Value::String(String::new()));
    m.insert("processCommandLine".into(), Value::String(String::new()));
    m.insert("parentProcessName".into(), Value::String(String::new()));
    m.insert("parentProcessPath".into(), Value::String(String::new()));
    m.insert(
        "parentProcessCommandLine".into(),
        Value::String(String::new()),
    );
    m.insert("targetUser".into(), Value::String(target_user));
    m.insert("targetHost".into(), Value::String(target_host));
    m.insert("targetIp".into(), Value::String(target_ip));
    m.insert("targetPort".into(), json!(target_port));
    m.insert("targetResource".into(), Value::String(target_resource));
    m.insert("observables".into(), json!(observables));
    m.insert(
        "traceId".into(),
        Value::String(
            obj.get("traceId")
                .or_else(|| obj.get("trace_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        ),
    );
    m.insert(
        "spanId".into(),
        Value::String(
            obj.get("spanId")
                .or_else(|| obj.get("span_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        ),
    );
    m.insert(
        "sessionId".into(),
        Value::String(
            obj.get("sessionId")
                .or_else(|| obj.get("session_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        ),
    );
    m.insert("requestOutcome".into(), Value::String(String::new()));
    m.insert("attributes".into(), json!(attrs));
    m.insert("attributeKeys".into(), json!(attr_keys));
    m.insert(
        "retentionDate".into(),
        Value::String(format_ch_retention_date(now, retention_days)),
    );
    Some(Value::Object(m))
}

// ============================================================================
// 5. Kubernetes Cost (`KubernetesCostAllocationV1` + 4 `oneuptime.kubernetes.cost.*` metrics)
// ============================================================================

/// Resolves or creates a `KubernetesCluster` row in PostgreSQL for `(project_id, cluster_name)`,
/// returning its UUID string. Falls back cleanly to a deterministic UUIDv5 when no pool is configured.
pub async fn resolve_kubernetes_cluster_id(
    pool: Option<&PgPool>,
    project_id: &str,
    cluster_name: &str,
) -> String {
    if let Some(pool) = pool {
        let existing: Result<Option<Uuid>, _> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "KubernetesCluster"
               WHERE "projectId" = $1::uuid
                 AND LOWER("clusterIdentifier") = LOWER($2)
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(cluster_name)
        .fetch_optional(pool)
        .await;
        if let Ok(Some(id)) = existing {
            return id.to_string();
        }
        let new_id = Uuid::new_v4();
        let slug = format!(
            "{}-{}",
            cluster_name
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .take(40)
                .collect::<String>(),
            &new_id.simple().to_string()[..8]
        );
        let inserted = sqlx::query(
            r#"INSERT INTO "KubernetesCluster"
                 ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
               VALUES ($1, 1, $2::uuid, $3, $4, $3)
               ON CONFLICT DO NOTHING"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(cluster_name)
        .bind(&slug)
        .execute(pool)
        .await;
        if inserted.is_ok() {
            return new_id.to_string();
        }
    }
    let mut hasher = Sha256::new();
    hasher.update(
        format!(
            "k8s-cluster:{project_id}:{}",
            cluster_name.to_ascii_lowercase()
        )
        .as_bytes(),
    );
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes).to_string()
}

fn sanitize_k8s_str(val: Option<&Value>) -> String {
    val.and_then(Value::as_str)
        .map(|s| s.chars().take(MAX_K8S_STRING_LEN).collect())
        .unwrap_or_default()
}

fn sanitize_k8s_f64(val: Option<&Value>) -> f64 {
    val.and_then(json_to_finite_f64).unwrap_or(0.0)
}

fn is_sentinel_k8s_namespace(ns: &str) -> bool {
    ns == "__idle__" || ns == "__unallocated__"
}

fn k8s_workload_attr(controller_kind: &str) -> Option<&'static str> {
    match controller_kind.to_ascii_lowercase().as_str() {
        "deployment" => Some("resource.k8s.deployment.name"),
        "statefulset" => Some("resource.k8s.statefulset.name"),
        "daemonset" => Some("resource.k8s.daemonset.name"),
        "replicaset" => Some("resource.k8s.replicaset.name"),
        "job" => Some("resource.k8s.job.name"),
        "cronjob" => Some("resource.k8s.cronjob.name"),
        _ => None,
    }
}

/// Translates a `/kubernetes-cost/ingest` JSON payload into:
/// 1. Complete schema-valid `KubernetesCostAllocationV1` ClickHouse rows
/// 2. The 4 canonical `oneuptime.kubernetes.cost.{total,idle,workload,efficiency}` OTLP metrics
pub fn build_kubernetes_cost_rows_and_metrics(
    project_id: &str,
    kubernetes_cluster_id: &str,
    cluster_name: &str,
    payload: &Map<String, Value>,
    allocations: &[Value],
    now: DateTime<Utc>,
    retention_days: i64,
) -> (Vec<Value>, OtlpMetricsRequest) {
    let k8s_cluster_entity_key = format!(
        "k8s-cluster:{project_id}:{}",
        cluster_name.to_ascii_lowercase()
    );
    let currency = payload
        .get("currency")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase()))
        .unwrap_or("USD")
        .to_string();
    let shipment_id = sanitize_k8s_str(payload.get("shipmentId"));
    let shipment_chunk = payload
        .get("shipmentChunk")
        .and_then(Value::as_i64)
        .unwrap_or(0) as i32;
    let cost_engine_obj = payload.get("costEngine").and_then(Value::as_object);
    let cost_engine = sanitize_k8s_str(cost_engine_obj.and_then(|o| o.get("engine")));
    let cost_engine_service = sanitize_k8s_str(cost_engine_obj.and_then(|o| o.get("service")));
    let bundled_engine_unused = cost_engine_obj
        .and_then(|o| o.get("bundledEngineUnused"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pricing_source = sanitize_k8s_str(cost_engine_obj.and_then(|o| o.get("pricingSource")));
    let pricing_provider = sanitize_k8s_str(cost_engine_obj.and_then(|o| o.get("pricingProvider")));
    let memory_peaks_from =
        sanitize_k8s_str(cost_engine_obj.and_then(|o| o.get("memoryPeaksFrom")));
    let is_cost_adjustment = payload
        .get("isCostAdjustment")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    struct WindowAcc {
        window_start: DateTime<Utc>,
        total: f64,
        idle: f64,
        workloads: BTreeMap<Vec<(String, String)>, (f64, f64, f64)>, // (cost, weighted_eff, weight)
    }

    let mut windows: BTreeMap<(i64, i64), WindowAcc> = BTreeMap::new();
    let mut cost_rows = Vec::with_capacity(allocations.len());

    for alloc in allocations {
        let Some(obj) = alloc.as_object() else {
            continue;
        };
        let window_start = parse_event_time(obj.get("windowStart"), now);
        let window_end = parse_event_time(obj.get("windowEnd"), window_start);
        let namespace = {
            let ns = sanitize_k8s_str(obj.get("namespace"));
            if ns.is_empty() {
                "default".to_string()
            } else {
                ns
            }
        };
        let controller_kind = sanitize_k8s_str(obj.get("controllerKind")).to_ascii_lowercase();
        let controller_name = sanitize_k8s_str(obj.get("controllerName"));
        let pod_name = sanitize_k8s_str(obj.get("podName"));
        let container_name = sanitize_k8s_str(obj.get("containerName"));
        let node_name = sanitize_k8s_str(obj.get("nodeName"));
        let provider_id = sanitize_k8s_str(obj.get("providerId"));

        let mut labels = BTreeMap::new();
        if let Some(lmap) = obj.get("labels").and_then(Value::as_object) {
            for (k, v) in lmap.iter().take(MAX_K8S_LABELS) {
                if let Some(s) = v.as_str() {
                    labels.insert(
                        k.chars().take(MAX_K8S_STRING_LEN).collect::<String>(),
                        s.chars().take(MAX_K8S_STRING_LEN).collect::<String>(),
                    );
                }
            }
        }
        let label_keys: Vec<String> = labels.keys().cloned().collect();

        let cpu_cost = sanitize_k8s_f64(obj.get("cpuCost"));
        let ram_cost = sanitize_k8s_f64(obj.get("ramCost"));
        let gpu_cost = sanitize_k8s_f64(obj.get("gpuCost"));
        let pv_cost = sanitize_k8s_f64(obj.get("pvCost"));
        let network_cost = sanitize_k8s_f64(obj.get("networkCost"));
        let lb_cost = sanitize_k8s_f64(obj.get("loadBalancerCost"));
        let shared_cost = sanitize_k8s_f64(obj.get("sharedCost"));
        let external_cost = sanitize_k8s_f64(obj.get("externalCost"));
        let total_cost = obj.get("totalCost").and_then(json_to_finite_f64).unwrap_or(
            cpu_cost
                + ram_cost
                + gpu_cost
                + pv_cost
                + network_cost
                + lb_cost
                + shared_cost
                + external_cost,
        );
        let cpu_eff = sanitize_k8s_f64(obj.get("cpuEfficiency"));
        let ram_eff = sanitize_k8s_f64(obj.get("ramEfficiency"));
        let total_eff = sanitize_k8s_f64(obj.get("totalEfficiency"));

        let eff_weight = if is_sentinel_k8s_namespace(&namespace) {
            0.0
        } else {
            cpu_cost.max(0.0) + ram_cost.max(0.0)
        };
        let weighted_eff = if eff_weight > 0.0 {
            total_eff * eff_weight
        } else {
            0.0
        };

        let mut m = Map::with_capacity(56);
        m.insert("_id".into(), Value::String(generate_time_ordered_id(now)));
        m.insert("createdAt".into(), Value::String(format_ch_datetime(now)));
        m.insert("projectId".into(), Value::String(project_id.to_string()));
        m.insert(
            "kubernetesClusterId".into(),
            Value::String(kubernetes_cluster_id.to_string()),
        );
        m.insert(
            "clusterName".into(),
            Value::String(cluster_name.to_string()),
        );
        m.insert(
            "k8sClusterEntityKey".into(),
            Value::String(k8s_cluster_entity_key.to_string()),
        );
        m.insert(
            "windowStart".into(),
            Value::String(format_ch_datetime64(window_start)),
        );
        m.insert(
            "windowEnd".into(),
            Value::String(format_ch_datetime64(window_end)),
        );
        m.insert("namespace".into(), Value::String(namespace.clone()));
        m.insert(
            "controllerKind".into(),
            Value::String(controller_kind.clone()),
        );
        m.insert(
            "controllerName".into(),
            Value::String(controller_name.clone()),
        );
        m.insert("podName".into(), Value::String(pod_name.clone()));
        m.insert("containerName".into(), Value::String(container_name));
        m.insert("nodeName".into(), Value::String(node_name));
        m.insert("providerId".into(), Value::String(provider_id));
        m.insert("labels".into(), json!(labels));
        m.insert("labelKeys".into(), json!(label_keys));
        m.insert(
            "cpuCoreHours".into(),
            json!(sanitize_k8s_f64(obj.get("cpuCoreHours"))),
        );
        m.insert(
            "cpuCoreRequestAverage".into(),
            json!(sanitize_k8s_f64(obj.get("cpuCoreRequestAverage"))),
        );
        m.insert(
            "cpuCoreUsageAverage".into(),
            json!(sanitize_k8s_f64(obj.get("cpuCoreUsageAverage"))),
        );
        m.insert(
            "cpuCoreLimitAverage".into(),
            json!(sanitize_k8s_f64(obj.get("cpuCoreLimitAverage"))),
        );
        m.insert("cpuCost".into(), json!(cpu_cost));
        m.insert(
            "gpuHours".into(),
            json!(sanitize_k8s_f64(obj.get("gpuHours"))),
        );
        m.insert("gpuCost".into(), json!(gpu_cost));
        m.insert(
            "ramByteHours".into(),
            json!(sanitize_k8s_f64(obj.get("ramByteHours"))),
        );
        m.insert(
            "ramBytesRequestAverage".into(),
            json!(sanitize_k8s_f64(obj.get("ramBytesRequestAverage"))),
        );
        m.insert(
            "ramBytesUsageAverage".into(),
            json!(sanitize_k8s_f64(obj.get("ramBytesUsageAverage"))),
        );
        m.insert(
            "ramBytesLimitAverage".into(),
            json!(sanitize_k8s_f64(obj.get("ramBytesLimitAverage"))),
        );
        m.insert(
            "ramBytesUsageMax".into(),
            json!(sanitize_k8s_f64(obj.get("ramBytesUsageMax"))),
        );
        m.insert("ramCost".into(), json!(ram_cost));
        m.insert(
            "pvByteHours".into(),
            json!(sanitize_k8s_f64(obj.get("pvByteHours"))),
        );
        m.insert("pvCost".into(), json!(pv_cost));
        m.insert("networkCost".into(), json!(network_cost));
        m.insert("loadBalancerCost".into(), json!(lb_cost));
        m.insert("sharedCost".into(), json!(shared_cost));
        m.insert("externalCost".into(), json!(external_cost));
        m.insert("totalCost".into(), json!(total_cost));
        m.insert("cpuEfficiency".into(), json!(cpu_eff));
        m.insert("ramEfficiency".into(), json!(ram_eff));
        m.insert("totalEfficiency".into(), json!(total_eff));
        m.insert("efficiencyWeight".into(), json!(eff_weight));
        m.insert("weightedEfficiency".into(), json!(weighted_eff));
        m.insert("currency".into(), Value::String(currency.clone()));
        m.insert("shipmentId".into(), Value::String(shipment_id.clone()));
        m.insert("shipmentChunk".into(), json!(shipment_chunk));
        m.insert("costEngine".into(), Value::String(cost_engine.clone()));
        m.insert(
            "costEngineService".into(),
            Value::String(cost_engine_service.clone()),
        );
        m.insert("bundledEngineUnused".into(), json!(bundled_engine_unused));
        m.insert(
            "pricingSource".into(),
            Value::String(pricing_source.clone()),
        );
        m.insert(
            "pricingProvider".into(),
            Value::String(pricing_provider.clone()),
        );
        m.insert(
            "memoryPeaksFrom".into(),
            Value::String(memory_peaks_from.clone()),
        );
        m.insert("isCostAdjustment".into(), json!(is_cost_adjustment));
        m.insert(
            "retentionDate".into(),
            Value::String(format_ch_retention_date(window_start, retention_days)),
        );
        cost_rows.push(Value::Object(m));

        let win_key = (
            window_start.timestamp_millis(),
            window_end.timestamp_millis(),
        );
        let acc = windows.entry(win_key).or_insert_with(|| WindowAcc {
            window_start,
            total: 0.0,
            idle: 0.0,
            workloads: BTreeMap::new(),
        });
        acc.total += total_cost;
        if is_sentinel_k8s_namespace(&namespace) {
            acc.idle += total_cost;
        } else {
            let mut w_attrs = vec![
                (
                    "resource.k8s.cluster.name".to_string(),
                    cluster_name.to_string(),
                ),
                ("resource.k8s.namespace.name".to_string(), namespace.clone()),
            ];
            if !controller_name.is_empty() {
                if let Some(kind_attr) = k8s_workload_attr(&controller_kind) {
                    w_attrs.push((kind_attr.to_string(), controller_name.clone()));
                }
            } else if !pod_name.is_empty() {
                w_attrs.push(("resource.k8s.pod.name".to_string(), pod_name.clone()));
            }
            let entry = acc.workloads.entry(w_attrs).or_insert((0.0, 0.0, 0.0));
            entry.0 += total_cost;
            entry.1 += weighted_eff;
            entry.2 += eff_weight;
        }
    }

    // Build the 4 canonical `oneuptime.kubernetes.cost.*` metrics
    let mut total_pts = Vec::new();
    let mut idle_pts = Vec::new();
    let mut workload_pts = Vec::new();
    let mut efficiency_pts = Vec::new();

    for acc in windows.values() {
        let ts_ns = datetime_to_unix_nano(acc.window_start);
        let cluster_attrs = vec![kv_str("resource.k8s.cluster.name", cluster_name)];
        total_pts.push(NumberDataPoint {
            attributes: cluster_attrs.clone(),
            start_time_unix_nano: ts_ns,
            time_unix_nano: ts_ns,
            value: Some(NumberValue::Double(acc.total)),
            exemplars: Vec::new(),
            flags: 0,
        });
        idle_pts.push(NumberDataPoint {
            attributes: cluster_attrs,
            start_time_unix_nano: ts_ns,
            time_unix_nano: ts_ns,
            value: Some(NumberValue::Double(acc.idle)),
            exemplars: Vec::new(),
            flags: 0,
        });
        for (w_attrs, (cost, weighted_eff, weight)) in &acc.workloads {
            let attrs: Vec<KeyValue> = w_attrs.iter().map(|(k, v)| kv_str(k, v)).collect();
            workload_pts.push(NumberDataPoint {
                attributes: attrs.clone(),
                start_time_unix_nano: ts_ns,
                time_unix_nano: ts_ns,
                value: Some(NumberValue::Double(*cost)),
                exemplars: Vec::new(),
                flags: 0,
            });
            if *weight > 0.0 {
                let pct = (*weighted_eff / *weight) * 100.0;
                if pct.is_finite() {
                    efficiency_pts.push(NumberDataPoint {
                        attributes: attrs,
                        start_time_unix_nano: ts_ns,
                        time_unix_nano: ts_ns,
                        value: Some(NumberValue::Double(pct)),
                        exemplars: Vec::new(),
                        flags: 0,
                    });
                }
            }
        }
    }

    let mut metrics = Vec::new();
    if !total_pts.is_empty() {
        metrics.push(OtlpMetric {
            name: "oneuptime.kubernetes.cost.total".to_string(),
            description: "Total Kubernetes cluster cost for the window".to_string(),
            unit: currency.clone(),
            data: OtlpMetricData::Sum {
                data_points: total_pts,
                aggregation_temporality: 1, // Delta
                is_monotonic: false,
            },
        });
    }
    if !idle_pts.is_empty() {
        metrics.push(OtlpMetric {
            name: "oneuptime.kubernetes.cost.idle".to_string(),
            description: "Idle and unallocated Kubernetes cluster cost".to_string(),
            unit: currency.clone(),
            data: OtlpMetricData::Sum {
                data_points: idle_pts,
                aggregation_temporality: 1,
                is_monotonic: false,
            },
        });
    }
    if !workload_pts.is_empty() {
        metrics.push(OtlpMetric {
            name: "oneuptime.kubernetes.cost.workload".to_string(),
            description: "Kubernetes workload cost".to_string(),
            unit: currency,
            data: OtlpMetricData::Sum {
                data_points: workload_pts,
                aggregation_temporality: 1,
                is_monotonic: false,
            },
        });
    }
    if !efficiency_pts.is_empty() {
        metrics.push(OtlpMetric {
            name: "oneuptime.kubernetes.cost.efficiency".to_string(),
            description: "Cost-weighted Kubernetes workload resource efficiency".to_string(),
            unit: "%".to_string(),
            data: OtlpMetricData::Gauge(efficiency_pts),
        });
    }

    let metrics_req = if metrics.is_empty() {
        OtlpMetricsRequest::default()
    } else {
        OtlpMetricsRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![kv_str("k8s.cluster.name", cluster_name)],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-kubernetes-cost".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    metrics,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        }
    };

    (cost_rows, metrics_req)
}

// ============================================================================
// 6. Product Analytics (`RumProductAnalyticsEventV1` full ClickHouse schema)
// ============================================================================

/// Translates a `/session-replay/v1/events` batch into schema-valid
/// `RumProductAnalyticsEventV1` ClickHouse rows plus any custom `metrics[]`.
pub fn build_product_analytics_rows(
    project_id: &str,
    rum_application_id: &str,
    batch: &Map<String, Value>,
    now: DateTime<Utc>,
) -> (Vec<Value>, OtlpMetricsRequest) {
    let session_id = batch
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let visitor_id = batch
        .get("visitorId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let identified_user_key = batch
        .get("identifiedUserKey")
        .or_else(|| batch.get("userRef"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let device_type = batch
        .get("deviceType")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let browser_name = batch
        .get("browserName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let os_name = batch
        .get("osName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let country_code = batch
        .get("countryCode")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let app_version = batch
        .get("appVersion")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let batch_user_props = batch
        .get("userProperties")
        .and_then(Value::as_object)
        .map(flatten_json_to_string_map)
        .unwrap_or_default();

    let mut rows = Vec::new();
    if let Some(events) = batch.get("events").and_then(Value::as_array) {
        for ev in events {
            let Some(obj) = ev.as_object() else { continue };
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("event");
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("custom");
            let ev_time = parse_event_time(obj.get("time").or_else(|| obj.get("timestamp")), now);
            let props = obj
                .get("properties")
                .and_then(Value::as_object)
                .map(flatten_json_to_string_map)
                .unwrap_or_default();
            let user_props = obj
                .get("userProperties")
                .and_then(Value::as_object)
                .map(flatten_json_to_string_map)
                .unwrap_or_else(|| batch_user_props.clone());

            rows.push(json!({
                "projectId": project_id,
                "rumApplicationId": rum_application_id,
                "kind": kind,
                "name": name,
                "time": format_ch_datetime64(ev_time),
                "sessionId": obj.get("sessionId").and_then(Value::as_str).unwrap_or(&session_id),
                "visitorId": obj.get("visitorId").and_then(Value::as_str).unwrap_or(&visitor_id),
                "identifiedUserKey": obj.get("identifiedUserKey").and_then(Value::as_str).unwrap_or(&identified_user_key),
                "page": obj.get("page").and_then(Value::as_str).unwrap_or(""),
                "deviceType": obj.get("deviceType").and_then(Value::as_str).unwrap_or(&device_type),
                "browserName": obj.get("browserName").and_then(Value::as_str).unwrap_or(&browser_name),
                "osName": obj.get("osName").and_then(Value::as_str).unwrap_or(&os_name),
                "countryCode": obj.get("countryCode").and_then(Value::as_str).unwrap_or(&country_code),
                "appVersion": obj.get("appVersion").and_then(Value::as_str).unwrap_or(&app_version),
                "properties": props,
                "userProperties": user_props,
            }));
        }
    }

    // Optional `metrics[]` array in the product analytics batch
    let mut metrics = Vec::new();
    if let Some(m_list) = batch.get("metrics").and_then(Value::as_array) {
        for m in m_list {
            let Some(obj) = m.as_object() else { continue };
            let Some(name) = obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            let Some(val) = obj.get("value").and_then(json_to_finite_f64) else {
                continue;
            };
            let ts = parse_event_time(obj.get("time").or_else(|| obj.get("timestamp")), now);
            let mut attrs = vec![kv_str("rum.application.id", rum_application_id)];
            if let Some(props) = obj.get("properties").and_then(Value::as_object) {
                for (k, v) in flatten_json_to_string_map(props) {
                    attrs.push(kv_str(k, v));
                }
            }
            metrics.push(OtlpMetric {
                name: name.to_string(),
                description: String::new(),
                unit: obj
                    .get("unit")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                    attributes: attrs,
                    start_time_unix_nano: 0,
                    time_unix_nano: datetime_to_unix_nano(ts),
                    value: Some(NumberValue::Double(val)),
                    exemplars: Vec::new(),
                    flags: 0,
                }]),
            });
        }
    }

    let metrics_req = if metrics.is_empty() {
        OtlpMetricsRequest::default()
    } else {
        OtlpMetricsRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![kv_str("service.name", "RUM Application")],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-product-analytics".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    metrics,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        }
    };

    (rows, metrics_req)
}

// ============================================================================
// 7. Probe Network Flow (`NetworkFlowV1` full ClickHouse schema)
// ============================================================================

/// Translates probe `flowRecords` into schema-valid `NetworkFlowV1` ClickHouse rows
/// matching `NetworkFlowIngest.ts` and `baseline/schema.sql`.
pub fn build_network_flow_rows(
    project_id: &str,
    probe_id: &str,
    records: &[Value],
    address_names: Option<&Map<String, Value>>,
    now: DateTime<Utc>,
) -> Vec<Value> {
    let mut rows = Vec::with_capacity(records.len());
    let ingested_at_str = format_ch_datetime64(now);
    let created_at_str = format_ch_datetime(now);

    for rec in records {
        let Some(obj) = rec.as_object() else { continue };
        let exporter_ip = obj
            .get("exporterIpAddress")
            .or_else(|| obj.get("exporterIp"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let src_ip = obj
            .get("sourceIpAddress")
            .or_else(|| obj.get("srcIp"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let dst_ip = obj
            .get("destinationIpAddress")
            .or_else(|| obj.get("dstIp"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let src_port = obj
            .get("sourcePort")
            .or_else(|| obj.get("srcPort"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 65_535) as i32;
        let dst_port = obj
            .get("destinationPort")
            .or_else(|| obj.get("dstPort"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 65_535) as i32;
        let protocol = obj
            .get("protocolNumber")
            .or_else(|| obj.get("protocol"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 255) as i32;
        let octets = obj
            .get("octets")
            .or_else(|| obj.get("bytes"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let packets = obj.get("packets").and_then(Value::as_u64).unwrap_or(0);
        let flow_start = parse_event_time(obj.get("flowStartAt"), now);
        let flow_end = parse_event_time(obj.get("flowEndAt"), flow_start).max(flow_start);
        let input_if = obj
            .get("inputInterfaceIndex")
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32;
        let output_if = obj
            .get("outputInterfaceIndex")
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32;
        let flow_format = obj
            .get("flowFormat")
            .and_then(Value::as_str)
            .unwrap_or("NetFlowV9");
        let sampling_rate = obj
            .get("samplingRate")
            .and_then(Value::as_i64)
            .unwrap_or(1)
            .clamp(1, 16_777_216) as i32;
        let flow_count = obj
            .get("flowCount")
            .and_then(Value::as_i64)
            .unwrap_or(1)
            .clamp(1, 1_000_000_000) as i32;
        let device_id = obj
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let src_name = address_names
            .and_then(|m| m.get(src_ip))
            .and_then(Value::as_str)
            .unwrap_or("");
        let dst_name = address_names
            .and_then(|m| m.get(dst_ip))
            .and_then(Value::as_str)
            .unwrap_or("");

        rows.push(json!({
            "_id": generate_time_ordered_id(now),
            "createdAt": created_at_str,
            "projectId": project_id,
            "networkDeviceId": device_id,
            "exporterIp": exporter_ip,
            "srcIp": src_ip,
            "dstIp": dst_ip,
            "srcPort": src_port,
            "dstPort": dst_port,
            "protocol": protocol,
            "inputInterfaceIndex": input_if,
            "outputInterfaceIndex": output_if,
            "octets": octets,
            "packets": packets,
            "flowStartAt": format_ch_datetime64(flow_start),
            "flowEndAt": format_ch_datetime64(flow_end),
            "ingestedAt": ingested_at_str,
            "flowFormat": flow_format,
            "samplingRate": sampling_rate,
            "flowCount": flow_count,
            "probeId": probe_id,
            "srcName": src_name,
            "dstName": dst_name,
        }));
    }

    rows
}

/// Builds an `OtlpLogsRequest` from a single `OtlpLogRecord` slice under an optional service name.
pub fn wrap_scope_logs(
    scope_name: &str,
    service_name: Option<&str>,
    records: Vec<OtlpLogRecord>,
) -> OtlpLogsRequest {
    if records.is_empty() {
        return OtlpLogsRequest::default();
    }
    let resource = service_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| OtlpResource {
            attributes: vec![kv_str("service.name", s)],
            dropped_attributes_count: 0,
        });
    OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource,
            scope_logs: vec![ScopeLogs {
                scope: Some(InstrumentationScope {
                    name: scope_name.to_string(),
                    ..InstrumentationScope::default()
                }),
                log_records: records,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

/// Default retention days constant re-exported for secondary table row builders.
pub const DEFAULT_SECONDARY_RETENTION_DAYS: i64 = DEFAULT_TELEMETRY_RETENTION_DAYS;
