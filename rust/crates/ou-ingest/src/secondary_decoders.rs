//! Full wire-format decoders & ClickHouse row builders for secondary ingest protocols:
//! - Pyroscope (`pprof` protobuf + folded stacks -> `OtlpProfilesRequest`)
//! - MQTT (`MqttTelemetryMapper` 3 topic forms, resource `iot.fleet.name` + `service.name`,
//!   `device.id` datapoint labels, custom attributes & timestamps -> `OtlpMetricsRequest`)
//! - AWS Firehose (OTLP 1.0 length-delimited metric streams, CloudWatch JSON metrics,
//!   CloudWatch Logs subscription batches)
//! - Kubernetes Cost (`KubernetesCostAllocationV1` + 4 `oneuptime.kubernetes.cost.*` metrics)
//! - Probe Network Flows (`NetworkFlowV1`)

use crate::otlp_bridge::{
    datetime_to_unix_nano, format_ch_datetime, format_ch_datetime64, format_ch_retention_date,
    kv_str, DEFAULT_TELEMETRY_RETENTION_DAYS,
};
use crate::otlp_fields::name_of;
use crate::wire::{gunzip_bounded, is_gzip_magic, ProtoReader, WireCodecError};
use chrono::{DateTime, Utc};
use ou_config::{js, js_json};
use ou_db_ch::generate_time_ordered_id;
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, log_severity_number_from_text, AnyValue,
    InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord, OtlpLogsRequest,
    OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpProfile, OtlpProfileSample,
    OtlpProfilesRequest, OtlpResource, ProfileFunction, ProfileKeyValueAndUnit, ProfileLine,
    ProfileLocation, ProfileMapping, ProfileStack, ProfileValueType, ProfilesDictionary,
    ResourceLogs, ResourceMetrics, ResourceProfiles, ScopeLogs, ScopeMetrics, ScopeProfiles,
};
use ou_telemetry::otlp_http::ProjectPipelineConfig;
use ou_telemetry::retention_edition::RetentionOverrides;
use ou_telemetry::service_resolution::{resolve_telemetry_retention_days, TelemetryPillar};
use ou_telemetry::unpacked::{Unpacked, UnpackedTooLarge};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use thiserror::Error;
use uuid::Uuid;

/// Decompressed-payload ceiling for ONE Pyroscope gzip member (32 MiB, matching
/// Node's `MAX_DECOMPRESSED_PROFILE_BYTES` / GHSA-cp58-wc9q-qv53).
pub const MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES: usize = 32 * 1024 * 1024;

/// Aggregate decompressed-payload ceiling for an ENTIRE Pyroscope push request
/// (64 MiB, matching Node's `MAX_DECOMPRESSED_REQUEST_BYTES` / GHSA-cp58-wc9q-qv53).
pub const MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES: usize = 64 * 1024 * 1024;

/// Client-facing 413 message matching Node's `PYROSCOPE_TOO_LARGE_MESSAGE`
/// (deliberately reveals neither bytes received nor remaining budget).
pub const PYROSCOPE_TOO_LARGE_MESSAGE: &str =
    "Profile payload is too large once decompressed. Reduce the profile size or the number of samples per request.";

/// Typed error returned when decoding a Pyroscope profile payload so callers
/// distinguish `413 Payload Too Large` decompression bombs from `400 Bad Request`
/// malformed profiles.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PyroscopeDecodeError {
    /// Decompressed bytes exceeded the per-profile (32 MiB) or per-request (64 MiB) limit, or the
    /// texts written out for each sample or profile they belong to exceeded theirs.
    #[error("{PYROSCOPE_TOO_LARGE_MESSAGE}")]
    TooLarge,
    /// Payload was empty, corrupt, or unparseable.
    #[error("{0}")]
    Invalid(String),
}

impl From<WireCodecError> for PyroscopeDecodeError {
    fn from(err: WireCodecError) -> Self {
        match err {
            WireCodecError::TooLarge { .. } | WireCodecError::UnpackedTooLarge(_) => Self::TooLarge,
            other => Self::Invalid(other.to_string()),
        }
    }
}

impl From<UnpackedTooLarge> for PyroscopeDecodeError {
    fn from(_: UnpackedTooLarge) -> Self {
        Self::TooLarge
    }
}

const MAX_K8S_STRING_LEN: usize = 512;
const MAX_K8S_LABELS: usize = 100;
const MQTT_MAX_METRICS_PER_PUBLISH: usize = 100;
const MQTT_MAX_ATTRIBUTES_PER_PUBLISH: usize = 20;
/// How long the name and the value of an attribute can be.
const MQTT_MAX_ATTRIBUTE_LENGTH: usize = 256;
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

fn parse_pprof_full(bytes: &[u8], unpacked: &mut Unpacked) -> Result<ParsedPprof, WireCodecError> {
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

    unpacked.add(r.taken())?;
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

/// Inflates `raw` when it carries the gzip magic (`0x1f 0x8b`), enforcing BOTH
/// `max_profile_bytes` (per-profile ceiling) and `remaining_request_budget`
/// (aggregate per-request budget), returning `(bytes, decompressed_bytes_spent)`.
/// Identity (non-gzip) payloads pass through unchanged spending `0` budget.
pub fn decompress_pyroscope_if_needed(
    raw: &[u8],
    max_profile_bytes: usize,
    remaining_request_budget: usize,
) -> Result<(Vec<u8>, usize), PyroscopeDecodeError> {
    if is_gzip_magic(raw) {
        let ceiling = max_profile_bytes.min(remaining_request_budget);
        if ceiling == 0 {
            return Err(PyroscopeDecodeError::TooLarge);
        }
        let inflated = gunzip_bounded(raw, ceiling)?;
        let spent = inflated.len();
        return Ok((inflated, spent));
    }
    Ok((raw.to_vec(), 0))
}

/// Inputs for decoding a single Pyroscope profile payload under bounded decompression limits.
#[derive(Debug, Clone, Copy)]
pub struct PyroscopeDecodeInput<'a> {
    /// Service name to attach as `service.name`.
    pub service_name: &'a str,
    /// Pyroscope profiler/spy name (e.g. `gospy`, `pyroscope-push`).
    pub spy_name: &'a str,
    /// Optional format hint (e.g. `"folded"` or `""`).
    pub format_hint: &'a str,
    /// Additional resource labels extracted from the Pyroscope selector.
    pub extra_labels: &'a [(String, String)],
    /// Raw (possibly gzip-compressed) profile payload bytes.
    pub raw: &'a [u8],
    /// Maximum decompressed bytes permitted for this single profile.
    pub max_profile_bytes: usize,
    /// Timestamp to stamp on the decoded OTLP profile.
    pub now: DateTime<Utc>,
}

/// Decodes a Pyroscope profile payload (gzipped or raw pprof protobuf, or folded stack text)
/// into a complete [`OtlpProfilesRequest`], enforcing both per-profile and aggregate
/// per-request decompression budgets. Deducts inflated bytes from `remaining_request_budget`
/// immediately after decompression (even if subsequent pprof/folded parsing fails) so an
/// attacker cannot bypass the aggregate budget by sending unparseable zero-filled gzip bombs.
/// What the profiles of the request take once they are read is counted in `unpacked`.
pub fn decode_pyroscope_payload_to_otlp_bounded(
    input: &PyroscopeDecodeInput<'_>,
    remaining_request_budget: &mut usize,
    unpacked: &mut Unpacked,
) -> Result<(OtlpProfilesRequest, usize), PyroscopeDecodeError> {
    let PyroscopeDecodeInput {
        service_name,
        spy_name,
        format_hint,
        extra_labels,
        raw,
        max_profile_bytes,
        now,
    } = *input;
    if raw.is_empty() {
        return Err(PyroscopeDecodeError::Invalid(
            "Empty Pyroscope profile payload.".to_string(),
        ));
    }
    let (inflated, spent) =
        decompress_pyroscope_if_needed(raw, max_profile_bytes, *remaining_request_budget)?;
    *remaining_request_budget = remaining_request_budget.saturating_sub(spent);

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

    let (req, samples) =
        if format_hint.eq_ignore_ascii_case("folded") || looks_like_folded(&inflated) {
            decode_pyroscope_folded(&inflated, spy_name, profile_id, res_attrs, now_ns, unpacked)
        } else {
            decode_pyroscope_pprof(&inflated, spy_name, profile_id, res_attrs, now_ns, unpacked)
        }?;
    Ok((req, samples))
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
    let mut budget = max_decoded_bytes;
    decode_pyroscope_payload_to_otlp_bounded(
        &PyroscopeDecodeInput {
            service_name,
            spy_name,
            format_hint,
            extra_labels,
            raw,
            max_profile_bytes: max_decoded_bytes,
            now,
        },
        &mut budget,
        &mut Unpacked::decoded(),
    )
    .map_err(|err| err.to_string())
}

fn wrap_pyroscope_profile(
    res_attrs: Vec<KeyValue>,
    profile: OtlpProfile,
    dictionary: ProfilesDictionary,
) -> OtlpProfilesRequest {
    OtlpProfilesRequest {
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
        dictionary,
    }
}

/// What a line of folded text takes as a sample, and a function as an entry of each table, beside
/// the three copies of its name.
const FOLDED_SAMPLE_BYTES: usize = 256;
const FOLDED_FUNCTION_BYTES: usize = 512;

/// 1. Folded stack text: `root;mid;leaf 42`
fn decode_pyroscope_folded(
    inflated: &[u8],
    spy_name: &str,
    profile_id: String,
    res_attrs: Vec<KeyValue>,
    now_ns: u64,
    unpacked: &mut Unpacked,
) -> Result<(OtlpProfilesRequest, usize), PyroscopeDecodeError> {
    let text = std::str::from_utf8(inflated)
        .map_err(|_| PyroscopeDecodeError::Invalid("invalid utf8 folded stack".to_string()))?;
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
        unpacked.add(FOLDED_SAMPLE_BYTES)?;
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
                unpacked.add(FOLDED_FUNCTION_BYTES + 3 * frame.len())?;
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
        return Err(PyroscopeDecodeError::Invalid(
            "Folded profile contained no valid stack samples.".to_string(),
        ));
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
    Ok((
        wrap_pyroscope_profile(res_attrs, profile, dict),
        sample_count,
    ))
}

/// 2. Full pprof protobuf translation
fn decode_pyroscope_pprof(
    inflated: &[u8],
    spy_name: &str,
    profile_id: String,
    res_attrs: Vec<KeyValue>,
    now_ns: u64,
    unpacked: &mut Unpacked,
) -> Result<(OtlpProfilesRequest, usize), PyroscopeDecodeError> {
    let pprof = parse_pprof_full(inflated, unpacked).map_err(|err| match err {
        WireCodecError::UnpackedTooLarge(err) => err.into(),
        _ => PyroscopeDecodeError::Invalid(
            "Payload is neither folded text nor valid pprof protobuf.".to_string(),
        ),
    })?;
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
                AnyValue::String(unpacked.copy(pprof_str(lbl.str_idx))?)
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
    Ok((
        wrap_pyroscope_profile(res_attrs, profile, dict),
        sample_count,
    ))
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

/// The attributes that a payload gives its readings. Which device and which fleet a reading is of
/// is said by its topic alone, so what the payload says of that is left out.
fn read_mqtt_custom_attributes(obj: &Map<String, Value>) -> Vec<KeyValue> {
    let says_whose = |name: &str| {
        name == "device.id" || name.starts_with("resource.") || name.starts_with("scope.")
    };
    let given = obj.get("attributes").and_then(Value::as_object);
    given
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            let name = js::trim(name);
            if name.is_empty()
                || js::utf16_len(name) > MQTT_MAX_ATTRIBUTE_LENGTH
                || says_whose(name)
            {
                return None;
            }
            let value = match value {
                Value::Bool(flag) => flag.to_string(),
                _ => name_of(value)?,
            };
            Some(kv_str(
                name,
                js::utf16_prefix(&value, MQTT_MAX_ATTRIBUTE_LENGTH),
            ))
        })
        .take(MQTT_MAX_ATTRIBUTES_PER_PUBLISH)
        .collect()
}

/// Maps an MQTT publish `(topic, payload)` onto an [`OtlpMetricsRequest`] matching
/// Node's `MqttTelemetryMapper.ts`:
/// - `iot.fleet.name` and `service.name = "iot/<fleet>"` live on the **Resource**
/// - `device.id` lives on each **DataPoint**
/// - Supports all 3 topic forms (`.../telemetry`, `.../metrics/<name>`, `.../status`)
///   plus legacy `oneuptime/<fleet>/<device>/<metricName>`, custom `attributes`,
///   `timestamp`, numeric/boolean/string-numeric values.
/// - Readings also say that their device is up (`iot_device_up`), at their time and with their
///   attributes, unless they say themselves whether it is.
pub fn mqtt_payload_to_otlp_metrics(
    topic: &str,
    payload: &[u8],
    stored_fleet_name: Option<&str>,
    now: DateTime<Utc>,
) -> OtlpMetricsRequest {
    let text = String::from_utf8_lossy(payload);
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

    let mut time_ns = now_ns;
    let mut extra_attrs: Vec<KeyValue> = Vec::new();
    let mut points: Vec<(String, f64)> = Vec::new();

    if topic.ends_with("/status") {
        let up = parse_mqtt_status_value(text).or_else(|| {
            js_json::from_str::<Value>(text).ok().and_then(|val| {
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
        } else if let Ok(Value::Object(obj)) = js_json::from_str::<Value>(text) {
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
    } else if let Ok(Value::Object(obj)) = js_json::from_str::<Value>(text) {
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
    // A device that sends a reading is up. One that said it was online when it connected, and
    // sends readings since, would otherwise be missed as silent. What it says itself goes first.
    let says_itself = points
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case(MQTT_DEVICE_UP_METRIC));
    if !says_itself && !device_id.is_empty() {
        points.push((MQTT_DEVICE_UP_METRIC.to_string(), 1.0));
    }

    let mut point_attrs = extra_attrs;
    if !device_id.is_empty() {
        point_attrs.push(kv_str("device.id", &device_id));
    }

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
// 3. AWS Firehose CloudWatch Logs
// ============================================================================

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

/// An event's time: RFC 3339 text or an epoch number, `now` for anything else.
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
        match inserted {
            Ok(done) if done.rows_affected() > 0 => {
                let id = new_id.to_string();
                // Its feed says how it came, as `KubernetesClusterService` wrote it, and its
                // project's label and owner rules are applied (`onCreateSuccess`).
                write_discovered_line_in(pool, "KubernetesCluster", &id).await;
                apply_rules_to_discovered_resource(pool, "KubernetesCluster", project_id, &id)
                    .await;
                return id;
            }
            // Another request added it first: its row is the cluster.
            Ok(_) => {
                if let Ok(Some(id)) = sqlx::query_scalar::<_, Uuid>(
                    r#"SELECT "_id" FROM "KubernetesCluster"
                       WHERE "projectId" = $1::uuid
                         AND LOWER("clusterIdentifier") = LOWER($2)
                         AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(project_id)
                .bind(cluster_name)
                .fetch_optional(pool)
                .await
                {
                    return id.to_string();
                }
            }
            Err(_) => {}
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

/// How long a cluster's cost allocations and cost metrics are kept (`KubernetesCostIngestService`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KubernetesCostRetention {
    /// An allocation's days from the start of its window: the cluster's
    /// `retainTelemetryDataForDays`, else its project's (`dataRententionInDays`).
    pub allocation_days: i64,
    /// A cost metric's days from the start of its window: as long as the cluster's other metrics.
    pub metrics_days: i64,
}

/// [`KubernetesCostRetention`] of the cluster `cluster_id` of a project whose retention is
/// `project` (its pipeline configuration): the cluster's own settings count while the Enterprise
/// feature `telemetry-retention` is active, and both are held to the project's maximum. A cluster
/// that cannot be read keeps its project's retention.
pub async fn kubernetes_cost_retention(
    pool: Option<&PgPool>,
    project_id: &str,
    cluster_id: &str,
    project: &ProjectPipelineConfig,
) -> KubernetesCostRetention {
    let mut cluster: (Option<i64>, Option<Value>) = (None, None);
    if let (Some(pool), Ok(project_uuid), Ok(cluster_uuid)) = (
        pool,
        Uuid::parse_str(project_id),
        Uuid::parse_str(cluster_id),
    ) {
        // The cluster's own retention: its days and its telemetry retention config.
        type ClusterRetentionRow = (Option<i32>, Option<Value>);
        let read: Result<Option<ClusterRetentionRow>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "retainTelemetryDataForDays", "telemetryRetentionConfig"
               FROM "KubernetesCluster"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cluster_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await;
        match read {
            Ok(Some((days, config))) => {
                cluster = (
                    days.map(i64::from),
                    config.filter(|config| !config.is_null()),
                );
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "a cluster's retention could not be read"),
        }
    }
    let project_days = (project.retention_days > 0).then_some(project.retention_days);
    let max = project.max_retention_days.filter(|max| *max > 0);
    let held = |days: i64| max.map_or(days, |max| days.min(max));
    let counted = RetentionOverrides {
        resource_config: cluster.1.as_ref(),
        resource_days: cluster.0,
        project_config: project.project_retention_config.as_ref(),
    }
    .counted();
    // `retainTelemetryDataForDays || projectRetentionInDays`.
    let allocation_days = counted
        .resource_days
        .filter(|days| *days != 0)
        .or(project_days)
        .unwrap_or(DEFAULT_SECONDARY_RETENTION_DAYS);
    let metrics_days = resolve_telemetry_retention_days(
        TelemetryPillar::Metrics,
        None,
        cluster.1.as_ref(),
        cluster.0,
        project.project_retention_config.as_ref(),
        project_days,
        max,
    );
    KubernetesCostRetention {
        allocation_days: held(allocation_days),
        metrics_days,
    }
}

struct K8sCostWindowAcc {
    window_start: DateTime<Utc>,
    total: f64,
    idle: f64,
    workloads: BTreeMap<Vec<(String, String)>, (f64, f64, f64)>, // (cost, weighted_eff, weight)
}

struct K8sCostBatchContext<'a> {
    project_id: &'a str,
    kubernetes_cluster_id: &'a str,
    cluster_name: &'a str,
    k8s_cluster_entity_key: String,
    currency: String,
    shipment_id: String,
    shipment_chunk: i32,
    cost_engine: String,
    cost_engine_service: String,
    bundled_engine_unused: bool,
    pricing_source: String,
    pricing_provider: String,
    memory_peaks_from: String,
    is_cost_adjustment: bool,
    now: DateTime<Utc>,
    retention_days: i64,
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
    let cost_engine_obj = payload.get("costEngine").and_then(Value::as_object);
    let ctx = K8sCostBatchContext {
        project_id,
        kubernetes_cluster_id,
        cluster_name,
        k8s_cluster_entity_key: format!(
            "k8s-cluster:{project_id}:{}",
            cluster_name.to_ascii_lowercase()
        ),
        currency: payload
            .get("currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase()))
            .unwrap_or("USD")
            .to_string(),
        shipment_id: sanitize_k8s_str(payload.get("shipmentId")),
        shipment_chunk: payload
            .get("shipmentChunk")
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32,
        cost_engine: sanitize_k8s_str(cost_engine_obj.and_then(|o| o.get("engine"))),
        cost_engine_service: sanitize_k8s_str(cost_engine_obj.and_then(|o| o.get("service"))),
        bundled_engine_unused: cost_engine_obj
            .and_then(|o| o.get("bundledEngineUnused"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        pricing_source: sanitize_k8s_str(cost_engine_obj.and_then(|o| o.get("pricingSource"))),
        pricing_provider: sanitize_k8s_str(cost_engine_obj.and_then(|o| o.get("pricingProvider"))),
        memory_peaks_from: sanitize_k8s_str(cost_engine_obj.and_then(|o| o.get("memoryPeaksFrom"))),
        is_cost_adjustment: payload
            .get("isCostAdjustment")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        now,
        retention_days,
    };

    let mut windows: BTreeMap<(i64, i64), K8sCostWindowAcc> = BTreeMap::new();
    let mut cost_rows = Vec::with_capacity(allocations.len());

    for alloc in allocations {
        let Some(obj) = alloc.as_object() else {
            continue;
        };
        let row = build_k8s_cost_row(&ctx, obj, &mut windows);
        cost_rows.push(row);
    }

    let metrics_req = build_k8s_cost_otlp_metrics(cluster_name, &ctx.currency, &windows);
    (cost_rows, metrics_req)
}

fn build_k8s_cost_row(
    ctx: &K8sCostBatchContext<'_>,
    obj: &Map<String, Value>,
    windows: &mut BTreeMap<(i64, i64), K8sCostWindowAcc>,
) -> Value {
    let window_start = parse_event_time(obj.get("windowStart"), ctx.now);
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
    m.insert(
        "_id".into(),
        Value::String(generate_time_ordered_id(ctx.now)),
    );
    m.insert(
        "createdAt".into(),
        Value::String(format_ch_datetime(ctx.now)),
    );
    m.insert(
        "projectId".into(),
        Value::String(ctx.project_id.to_string()),
    );
    m.insert(
        "kubernetesClusterId".into(),
        Value::String(ctx.kubernetes_cluster_id.to_string()),
    );
    m.insert(
        "clusterName".into(),
        Value::String(ctx.cluster_name.to_string()),
    );
    m.insert(
        "k8sClusterEntityKey".into(),
        Value::String(ctx.k8s_cluster_entity_key.clone()),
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
    m.insert("currency".into(), Value::String(ctx.currency.clone()));
    m.insert("shipmentId".into(), Value::String(ctx.shipment_id.clone()));
    m.insert("shipmentChunk".into(), json!(ctx.shipment_chunk));
    m.insert("costEngine".into(), Value::String(ctx.cost_engine.clone()));
    m.insert(
        "costEngineService".into(),
        Value::String(ctx.cost_engine_service.clone()),
    );
    m.insert(
        "bundledEngineUnused".into(),
        json!(ctx.bundled_engine_unused),
    );
    m.insert(
        "pricingSource".into(),
        Value::String(ctx.pricing_source.clone()),
    );
    m.insert(
        "pricingProvider".into(),
        Value::String(ctx.pricing_provider.clone()),
    );
    m.insert(
        "memoryPeaksFrom".into(),
        Value::String(ctx.memory_peaks_from.clone()),
    );
    m.insert("isCostAdjustment".into(), json!(ctx.is_cost_adjustment));
    m.insert(
        "retentionDate".into(),
        Value::String(format_ch_retention_date(window_start, ctx.retention_days)),
    );

    let win_key = (
        window_start.timestamp_millis(),
        window_end.timestamp_millis(),
    );
    let acc = windows.entry(win_key).or_insert_with(|| K8sCostWindowAcc {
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
                ctx.cluster_name.to_string(),
            ),
            ("resource.k8s.namespace.name".to_string(), namespace),
        ];
        if !controller_name.is_empty() {
            if let Some(kind_attr) = k8s_workload_attr(&controller_kind) {
                w_attrs.push((kind_attr.to_string(), controller_name));
            }
        } else if !pod_name.is_empty() {
            w_attrs.push(("resource.k8s.pod.name".to_string(), pod_name));
        }
        let entry = acc.workloads.entry(w_attrs).or_insert((0.0, 0.0, 0.0));
        entry.0 += total_cost;
        entry.1 += weighted_eff;
        entry.2 += eff_weight;
    }

    Value::Object(m)
}

fn build_k8s_cost_otlp_metrics(
    cluster_name: &str,
    currency: &str,
    windows: &BTreeMap<(i64, i64), K8sCostWindowAcc>,
) -> OtlpMetricsRequest {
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
            unit: currency.to_string(),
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
            unit: currency.to_string(),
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
            unit: currency.to_string(),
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

    if metrics.is_empty() {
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
    }
}

// ============================================================================
// 6. Probe Network Flow (`NetworkFlowV1` full ClickHouse schema)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::ProtoWriter;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use serde_json::json;
    use std::io::Write as _;

    #[test]
    fn pyroscope_pprof_mqtt_mapper_and_wrap_scope_logs_cover_edges() {
        let now = Utc::now();
        assert!(decode_pyroscope_payload_to_otlp("svc", "gospy", "", &[], b"", 1024, now).is_err());

        // Build full pprof protobuf with mappings, functions, locations, labels (str & num), period_type, default_sample_type
        let mut pp = ProtoWriter::new();
        for s in [
            "",
            "cpu",
            "nanoseconds",
            "/bin/app",
            "main.work",
            "main_work",
            "main.go",
            "thread",
            "worker-1",
            "pid",
        ] {
            pp.write_string_field(6, s);
        }
        // sample_type (field 1): cpu / nanoseconds
        let mut st = ProtoWriter::new();
        st.write_varint_field(1, 1);
        st.write_varint_field(2, 2);
        st.write_varint_field(99, 0);
        pp.write_bytes_field(1, &st.into_bytes());
        // period_type (field 11)
        let mut pt = ProtoWriter::new();
        pt.write_varint_field(1, 1);
        pt.write_varint_field(2, 2);
        pp.write_bytes_field(11, &pt.into_bytes());
        pp.write_varint_field(9, 1_700_000_000_000_000_000);
        pp.write_varint_field(10, 10_000_000_000);
        pp.write_varint_field(12, 10_000_000);
        pp.write_varint_field(15, 1); // default_sample_type = "cpu" (index 1)
                                      // mapping (field 3)
        let mut m = ProtoWriter::new();
        m.write_varint_field(1, 1);
        m.write_varint_field(2, 0x1000);
        m.write_varint_field(3, 0x2000);
        m.write_varint_field(4, 0);
        m.write_varint_field(5, 3);
        m.write_varint_field(99, 0);
        pp.write_bytes_field(3, &m.into_bytes());
        // function (field 5)
        let mut f = ProtoWriter::new();
        f.write_varint_field(1, 1);
        f.write_varint_field(2, 4);
        f.write_varint_field(3, 5);
        f.write_varint_field(4, 6);
        f.write_varint_field(5, 42);
        f.write_varint_field(99, 0);
        pp.write_bytes_field(5, &f.into_bytes());
        // location (field 4)
        let mut loc = ProtoWriter::new();
        loc.write_varint_field(1, 10);
        loc.write_varint_field(2, 1);
        loc.write_varint_field(3, 0x1040);
        let mut line = ProtoWriter::new();
        line.write_varint_field(1, 1);
        line.write_varint_field(2, 44);
        line.write_varint_field(99, 0);
        loc.write_bytes_field(4, &line.into_bytes());
        loc.write_varint_field(99, 0);
        pp.write_bytes_field(4, &loc.into_bytes());
        // sample (field 2) with packed location_ids, packed values, string label, numeric label, empty-key label
        let mut samp = ProtoWriter::new();
        let mut loc_ids = ProtoWriter::new();
        loc_ids.write_raw_varint(10);
        samp.write_bytes_field(1, &loc_ids.into_bytes());
        let mut vals = ProtoWriter::new();
        vals.write_raw_varint(500);
        samp.write_bytes_field(2, &vals.into_bytes());
        let mut lbl_str = ProtoWriter::new();
        lbl_str.write_varint_field(1, 7);
        lbl_str.write_varint_field(2, 8);
        lbl_str.write_varint_field(99, 0);
        samp.write_bytes_field(3, &lbl_str.into_bytes());
        let mut lbl_num = ProtoWriter::new();
        lbl_num.write_varint_field(1, 9);
        lbl_num.write_varint_field(3, 1234);
        samp.write_bytes_field(3, &lbl_num.into_bytes());
        let mut lbl_empty = ProtoWriter::new();
        lbl_empty.write_varint_field(1, 0);
        samp.write_bytes_field(3, &lbl_empty.into_bytes());
        samp.write_varint_field(99, 0);
        pp.write_bytes_field(2, &samp.into_bytes());
        pp.write_varint_field(99, 0);

        let res = decode_pyroscope_payload_to_otlp(
            "billing",
            "gospy",
            "pprof",
            &[("env".to_string(), "prod".to_string())],
            &pp.into_bytes(),
            1024 * 1024,
            now,
        );
        assert!(res.is_ok());
        if let Ok((req, count)) = res {
            assert_eq!(count, 1);
            assert_eq!(req.resource_profiles.len(), 1);
        }

        // MQTT timestamp & status / attributes variants
        assert_eq!(mqtt_epoch_to_ns(-1.0), None);
        assert_eq!(mqtt_epoch_to_ns(1e18), Some(1_000_000_000_000_000_000));
        assert_eq!(mqtt_epoch_to_ns(1e15), Some(1_000_000_000_000_000_000));
        assert_eq!(mqtt_epoch_to_ns(1e12), Some(1_000_000_000_000_000_000));
        assert_eq!(
            mqtt_epoch_to_ns(1_700_000_000.0),
            Some(1_700_000_000_000_000_000)
        );
        assert!(parse_mqtt_timestamp_ns(Some(&json!("2026-01-01T00:00:00Z")), 1) > 1);
        assert!(parse_mqtt_timestamp_ns(Some(&json!("1700000000")), 1) > 1);
        assert_eq!(parse_mqtt_timestamp_ns(Some(&json!("bad")), 99), 99);

        let status_json = br#"{"status": true, "timestamp": 1700000000, "attributes": {"": "skip", "zone": "a", "active": true, "rank": 2, "arr": []}}"#;
        let m_status =
            mqtt_payload_to_otlp_metrics("oneuptime/fleet-a/dev-1/status", status_json, None, now);
        assert_eq!(m_status.resource_metrics.len(), 1);
        let m_num = mqtt_payload_to_otlp_metrics(
            "oneuptime/fleet-a/dev-1/status",
            br#"{"status": 0}"#,
            Some("stored-fleet"),
            now,
        );
        assert_eq!(m_num.resource_metrics.len(), 1);
        assert!(mqtt_payload_to_otlp_metrics("other", b"", None, now)
            .resource_metrics
            .is_empty());
        assert!(mqtt_payload_to_otlp_metrics("other", &[0xff], None, now)
            .resource_metrics
            .is_empty());
        assert!(wrap_scope_logs("s", None, Vec::new())
            .resource_logs
            .is_empty());

        // parse_event_time + Kubernetes cost helpers & workload kinds
        assert_ne!(
            parse_event_time(Some(&json!("2026-05-01T10:00:00Z")), now),
            now
        );
        assert_ne!(parse_event_time(Some(&json!(1_700_000_000)), now), now);
        assert_eq!(parse_event_time(Some(&json!("not-a-time")), now), now);
        assert_eq!(parse_event_time(None, now), now);
        for (kind, expected) in [
            ("Deployment", Some("resource.k8s.deployment.name")),
            ("StatefulSet", Some("resource.k8s.statefulset.name")),
            ("DaemonSet", Some("resource.k8s.daemonset.name")),
            ("ReplicaSet", Some("resource.k8s.replicaset.name")),
            ("Job", Some("resource.k8s.job.name")),
            ("CronJob", Some("resource.k8s.cronjob.name")),
            ("Unknown", None),
        ] {
            assert_eq!(k8s_workload_attr(kind), expected);
        }
        assert!(is_sentinel_k8s_namespace("__idle__"));
        assert!(is_sentinel_k8s_namespace("__unallocated__"));
        assert!(!is_sentinel_k8s_namespace("prod"));
        let k8s_allocs = vec![
            json!({
                "windowStart": "2026-05-01T10:00:00Z",
                "windowEnd": "2026-05-01T11:00:00Z",
                "namespace": "prod",
                "controllerKind": "StatefulSet",
                "controllerName": "db-sts",
                "podName": "db-0",
                "containerName": "postgres",
                "nodeName": "node-1",
                "providerId": "aws:///us-east-1a/i-1",
                "labels": { "app": "db", "ignored": 123 },
                "cpuCost": 1.2,
                "ramCost": 0.8,
                "gpuCost": 0.0,
                "pvCost": 0.5,
                "networkCost": 0.1,
                "loadBalancerCost": 0.2,
                "sharedCost": 0.05,
                "externalCost": 0.0,
                "cpuEfficiency": 0.6,
                "ramEfficiency": 0.7,
                "totalEfficiency": 0.65
            }),
            json!({
                "windowStart": 1_700_000_000,
                "windowEnd": 1_700_003_600,
                "namespace": "__idle__",
                "cpuCost": 0.4,
                "ramCost": 0.2
            }),
        ];
        let mut payload = Map::new();
        payload.insert("currency".to_string(), json!("USD"));
        let (alloc_rows, cost_metrics) = build_kubernetes_cost_rows_and_metrics(
            "00000000-0000-0000-0000-000000000001",
            "00000000-0000-0000-0000-0000000000aa",
            "prod-cluster",
            &payload,
            &k8s_allocs,
            now,
            30,
        );
        assert_eq!(alloc_rows.len(), 2);
        assert!(!cost_metrics.resource_metrics.is_empty());
    }

    #[test]
    fn pyroscope_decompression_ceiling_arithmetic_matches_ghsa_cp58_wc9q_qv53(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let gzip_bytes = |data: &[u8]| -> Result<Vec<u8>, std::io::Error> {
            let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(data)?;
            enc.finish()
        };

        assert_eq!(MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES, 32 * 1024 * 1024);
        assert_eq!(MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES, 64 * 1024 * 1024);

        // 1. Ample budget inflates normally and reports exact spent bytes.
        let gz_small = gzip_bytes(b"profile bytes")?;
        let (out, spent) = decompress_pyroscope_if_needed(
            &gz_small,
            MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
            MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES,
        )?;
        assert_eq!(out, b"profile bytes");
        assert_eq!(spent, 13);

        // 2. Payload exactly AT remaining budget is allowed; 1 byte over is refused as TooLarge.
        let gz_1024 = gzip_bytes(&vec![0_u8; 1024])?;
        let (exact, spent_exact) = decompress_pyroscope_if_needed(
            &gz_1024,
            MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
            1024,
        )?;
        assert_eq!(exact.len(), 1024);
        assert_eq!(spent_exact, 1024);

        let gz_1025 = gzip_bytes(&vec![0_u8; 1025])?;
        assert_eq!(
            decompress_pyroscope_if_needed(
                &gz_1025,
                MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
                1024,
            ),
            Err(PyroscopeDecodeError::TooLarge)
        );

        // 3. Per-profile ceiling still applies when remaining request budget is larger.
        assert_eq!(
            decompress_pyroscope_if_needed(&gz_1025, 1024, 64 * 1024),
            Err(PyroscopeDecodeError::TooLarge)
        );

        // 4. Exhausted (0) budget refuses gzip payloads immediately instead of treating 0 as unlimited.
        assert_eq!(
            decompress_pyroscope_if_needed(&gz_small, MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES, 0),
            Err(PyroscopeDecodeError::TooLarge)
        );

        // 5. Identity bytes pass through untouched spending 0 budget even when budget is 0.
        let (plain, plain_spent) = decompress_pyroscope_if_needed(b"not gzip", 1024, 0)?;
        assert_eq!(plain, b"not gzip");
        assert_eq!(plain_spent, 0);

        // 6. Corrupt gzip stream surfaces as Invalid (400), never TooLarge (413).
        let mut corrupt = vec![0x1f_u8, 0x8b];
        corrupt.extend_from_slice(b"garbage");
        assert!(matches!(
            decompress_pyroscope_if_needed(
                &corrupt,
                MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
                MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES,
            ),
            Err(PyroscopeDecodeError::Invalid(_))
        ));
        Ok(())
    }
}
