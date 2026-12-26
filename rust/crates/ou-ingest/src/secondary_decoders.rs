//! Full wire-format decoders & ClickHouse row builders for secondary ingest protocols:
//! - Pyroscope (`pprof` protobuf + folded stacks -> `OtlpProfilesRequest`)
//! - AWS Firehose (OTLP 1.0 length-delimited metric streams, CloudWatch JSON metrics,
//!   CloudWatch Logs subscription batches)
//! - Probe Network Flows (`NetworkFlowV1`)

use crate::otlp_bridge::{datetime_to_unix_nano, format_ch_datetime, format_ch_datetime64, kv_str};
use crate::wire::{gunzip_bounded, is_gzip_magic, ProtoReader, WireCodecError};
use chrono::{DateTime, Utc};
use ou_db_ch::generate_time_ordered_id;
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, log_severity_number_from_text, AnyValue,
    InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord, OtlpLogsRequest,
    OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpProfile, OtlpProfileSample,
    OtlpProfilesRequest, OtlpResource, ProfileFunction, ProfileKeyValueAndUnit, ProfileLine,
    ProfileLocation, ProfileMapping, ProfileStack, ProfileValueType, ProfilesDictionary,
    ResourceLogs, ResourceMetrics, ResourceProfiles, ScopeLogs, ScopeMetrics, ScopeProfiles,
};
use ou_telemetry::unpacked::{Unpacked, UnpackedTooLarge};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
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
    /// Decompressed bytes exceeded the per-profile (32 MiB) or per-request (64 MiB) limit.
    #[error("{PYROSCOPE_TOO_LARGE_MESSAGE}")]
    TooLarge,
    /// The samples come to more than is accepted once they are read.
    #[error(transparent)]
    Unpacked(#[from] UnpackedTooLarge),
    /// Payload was empty, corrupt, or unparseable.
    #[error("{0}")]
    Invalid(String),
}

impl From<WireCodecError> for PyroscopeDecodeError {
    fn from(err: WireCodecError) -> Self {
        match err {
            WireCodecError::TooLarge { .. } => Self::TooLarge,
            WireCodecError::UnpackedTooLarge(err) => Self::Unpacked(err),
            other => Self::Invalid(other.to_string()),
        }
    }
}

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

    r.count_in(unpacked)?;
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

/// [`decompress_pyroscope_if_needed`] of the one profile of an upload, which must have one.
pub fn unpack_pyroscope_upload(
    raw: &[u8],
    max_profile_bytes: usize,
    remaining_request_budget: usize,
) -> Result<(Vec<u8>, usize), PyroscopeDecodeError> {
    if raw.is_empty() {
        return Err(PyroscopeDecodeError::Invalid(
            "Empty Pyroscope profile payload.".to_string(),
        ));
    }
    decompress_pyroscope_if_needed(raw, max_profile_bytes, remaining_request_budget)
}

/// Inputs for decoding a single Pyroscope profile.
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
    /// The profile, unpacked with [`decompress_pyroscope_if_needed`].
    pub profile: &'a [u8],
    /// Timestamp to stamp on the decoded OTLP profile.
    pub now: DateTime<Utc>,
}

/// Decodes an unpacked Pyroscope profile (pprof protobuf, or folded stack text) into a complete
/// [`OtlpProfilesRequest`]. What the profiles of the request take once they are read is counted in
/// `unpacked`.
pub fn decode_pyroscope_profile(
    input: &PyroscopeDecodeInput<'_>,
    unpacked: &mut Unpacked,
) -> Result<(OtlpProfilesRequest, usize), PyroscopeDecodeError> {
    let PyroscopeDecodeInput {
        service_name,
        spy_name,
        format_hint,
        extra_labels,
        profile,
        now,
    } = *input;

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

    let (req, samples) = if format_hint.eq_ignore_ascii_case("folded") || looks_like_folded(profile)
    {
        decode_pyroscope_folded(profile, spy_name, profile_id, res_attrs, now_ns, unpacked)
    } else {
        decode_pyroscope_pprof(profile, spy_name, profile_id, res_attrs, now_ns, unpacked)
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
    let (profile, _) = unpack_pyroscope_upload(raw, max_decoded_bytes, max_decoded_bytes)
        .map_err(|err| err.to_string())?;
    let input = PyroscopeDecodeInput {
        service_name,
        spy_name,
        format_hint,
        extra_labels,
        profile: &profile,
        now,
    };
    decode_pyroscope_profile(&input, &mut Unpacked::decoded()).map_err(|err| err.to_string())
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

/// The time that an epoch number is in nanoseconds: its size says whether it counts seconds, or
/// milli-, micro- or nanoseconds.
fn epoch_to_ns(num: f64) -> Option<u64> {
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
        .and_then(epoch_to_ns)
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
            .and_then(epoch_to_ns)
            .map(|ns| DateTime::from_timestamp_nanos(ns as i64))
            .unwrap_or(now),
        _ => now,
    }
}

// ============================================================================
// 5. Probe Network Flow (`NetworkFlowV1` full ClickHouse schema)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::ProtoWriter;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use serde_json::json;
    use std::io::Write as _;

    #[test]
    fn pyroscope_pprof_and_wrap_scope_logs_cover_edges() {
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

        // Epoch numbers, whose size says their unit
        assert_eq!(epoch_to_ns(-1.0), None);
        assert_eq!(epoch_to_ns(1e18), Some(1_000_000_000_000_000_000));
        assert_eq!(epoch_to_ns(1e15), Some(1_000_000_000_000_000_000));
        assert_eq!(epoch_to_ns(1e12), Some(1_000_000_000_000_000_000));
        assert_eq!(
            epoch_to_ns(1_700_000_000.0),
            Some(1_700_000_000_000_000_000)
        );
        assert!(wrap_scope_logs("s", None, Vec::new())
            .resource_logs
            .is_empty());

        // parse_event_time
        assert_ne!(
            parse_event_time(Some(&json!("2026-05-01T10:00:00Z")), now),
            now
        );
        assert_ne!(parse_event_time(Some(&json!(1_700_000_000)), now), now);
        assert_eq!(parse_event_time(Some(&json!("not-a-time")), now), now);
        assert_eq!(parse_event_time(None, now), now);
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
